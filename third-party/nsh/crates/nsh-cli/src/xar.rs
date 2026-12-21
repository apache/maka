//! Reading one file out of a xar archive, the format of macOS installer
//! packages (`productbuild`): a header, a zlib-compressed XML table of
//! contents, then the heap the table's `<data>` offsets point into. Only
//! top-level files are looked up, which is where `productbuild` puts its
//! `Distribution`.

use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, bail, ensure};
use flate2::read::ZlibDecoder;

const MAGIC: &[u8; 4] = b"xar!";
/// The largest table of contents or file read: packages keep both small,
/// the payload is not read.
const MAX_SIZE: u64 = 16 * 1024 * 1024;

/// Where a file's bytes are in the heap, and how they are encoded (a
/// file without an `<encoding>` is stored as it is).
#[derive(Debug, PartialEq)]
struct Entry {
    offset: u64,
    length: u64,
    size: u64,
    compressed: bool,
}

/// Unvalidated `<data>` fields collected for a top-level `<file>` entry until
/// its `<name>` matches the requested file.
#[derive(Default)]
struct RawEntry {
    offset: Option<String>,
    length: Option<String>,
    size: Option<String>,
    encoding: Option<String>,
}

impl RawEntry {
    fn into_entry(self, name: &str) -> anyhow::Result<Entry> {
        let compressed = match self.encoding.as_deref() {
            None | Some("application/octet-stream") => false,
            Some("application/x-gzip") => true,
            Some(other) => bail!("unsupported xar encoding {other}"),
        };
        let parse = |raw: Option<String>, field: &str| -> anyhow::Result<u64> {
            let raw = raw.with_context(|| format!("xar entry {name} is missing <{field}>"))?;
            raw.parse::<u64>()
                .with_context(|| format!("invalid xar <{field}> for {name}"))
        };
        Ok(Entry {
            offset: parse(self.offset, "offset")?,
            length: parse(self.length, "length")?,
            size: parse(self.size, "size")?,
            compressed,
        })
    }
}

/// The contents of top-level file `name` of the xar archive `file`.
pub(crate) fn read_file<R: Read + Seek>(file: &mut R, name: &str) -> anyhow::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; 28];
    file.read_exact(&mut header)
        .context("the file is too short for a xar archive")?;
    ensure!(&header[..4] == MAGIC, "not a xar archive");
    let header_size = u16::from_be_bytes([header[4], header[5]]) as u64;
    let toc_compressed = u64::from_be_bytes(header[8..16].try_into().expect("8 bytes"));
    let toc_size = u64::from_be_bytes(header[16..24].try_into().expect("8 bytes"));
    ensure!(header_size >= 28, "malformed xar header");
    ensure!(
        toc_compressed <= MAX_SIZE && toc_size <= MAX_SIZE,
        "the xar table of contents is too large"
    );
    file.seek(SeekFrom::Start(header_size))?;
    let mut compressed = vec![0u8; toc_compressed as usize];
    file.read_exact(&mut compressed)
        .context("read the xar table of contents")?;
    let mut toc = String::new();
    ZlibDecoder::new(compressed.as_slice())
        .take(toc_size)
        .read_to_string(&mut toc)
        .context("inflate the xar table of contents")?;
    let entry = find(&toc, name)?.with_context(|| format!("the archive has no file {name}"))?;
    ensure!(
        entry.length <= MAX_SIZE && entry.size <= MAX_SIZE,
        "{name} is too large"
    );
    let heap = header_size + toc_compressed;
    file.seek(SeekFrom::Start(
        heap.checked_add(entry.offset).context("bad xar offset")?,
    ))?;
    let mut data = vec![0u8; entry.length as usize];
    file.read_exact(&mut data)
        .with_context(|| format!("read {name}"))?;
    if !entry.compressed {
        return Ok(data);
    }
    let mut out = Vec::new();
    ZlibDecoder::new(data.as_slice())
        .take(entry.size)
        .read_to_end(&mut out)
        .with_context(|| format!("inflate {name}"))?;
    Ok(out)
}

/// The `<data>` of the top-level `<file>` named `name` in table of
/// contents `toc`.
fn find(toc: &str, name: &str) -> anyhow::Result<Option<Entry>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(toc);
    // The open elements, so that only `xar/toc/file` entries count.
    let mut path: Vec<String> = Vec::new();
    let mut current: Option<(String, RawEntry)> = None;
    let mut found: Option<RawEntry> = None;
    let mut text = String::new();
    loop {
        match reader
            .read_event()
            .context("read the xar table of contents")?
        {
            Event::Start(e) => {
                let tag = e.name().as_ref().to_owned();
                encoding(&e, &path, current.as_mut())?;
                if tag == "file" && path == ["xar", "toc"] {
                    current = Some((String::new(), RawEntry::default()));
                }
                path.push(tag);
                text.clear();
            }
            Event::Empty(e) => encoding(&e, &path, current.as_mut())?,
            Event::Text(t) => text.push_str(&t.xml10_content()),
            Event::End(_) => {
                let tag = path.pop().unwrap_or_default();
                let depth = path.len();
                if let Some((file_name, entry)) = current.as_mut() {
                    // The file's own name and its `<data>`'s fields, not an
                    // extended attribute's (`<ea>`), which has the same.
                    let in_data = depth == 4 && path[3] == "data";
                    match (depth, tag.as_str()) {
                        (3, "name") => *file_name = text.trim().to_owned(),
                        (4, "offset") if in_data => entry.offset = Some(text.trim().to_owned()),
                        (4, "length") if in_data => entry.length = Some(text.trim().to_owned()),
                        (4, "size") if in_data => entry.size = Some(text.trim().to_owned()),
                        _ => {}
                    }
                }
                if depth == 2
                    && tag == "file"
                    && let Some((file_name, entry)) = current.take()
                    && file_name == name
                {
                    found = Some(entry);
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    found.map(|entry| entry.into_entry(name)).transpose()
}

/// Records `<encoding style="…">` of the top-level file's `<data>` (open
/// elements `path`) on the entry being read, deferring validation until
/// the entry matches the requested file.
fn encoding(
    element: &quick_xml::events::BytesStart<'_>,
    path: &[String],
    current: Option<&mut (String, RawEntry)>,
) -> anyhow::Result<()> {
    if element.name().as_ref() != "encoding" || path.len() != 4 || path[3] != "data" {
        return Ok(());
    }
    let (Some((_, entry)), Some(style)) = (current, element.try_get_attribute("style")?) else {
        return Ok(());
    };
    let style = style.normalized_value(quick_xml::XmlVersion::Implicit1_0)?;
    entry.encoding = Some(style.into_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use flate2::{Compression, write::ZlibEncoder};

    use super::*;

    fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn archive_with_toc(toc: &str, heap: &[u8]) -> Vec<u8> {
        let toc = zlib(toc.as_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&28u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        out.extend_from_slice(&(10_000u64).to_be_bytes());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&toc);
        out.extend_from_slice(heap);
        out
    }

    /// A xar archive as `productbuild` lays one out: a package directory
    /// with a nested file of the same name, then `Distribution`, with an
    /// extended attribute before its data.
    fn archive(distribution: &[u8]) -> Vec<u8> {
        let nested = b"nested";
        let stored = zlib(distribution);
        let toc = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc><checksum style="sha1"><offset>0</offset><size>20</size></checksum>
<file id="1"><name>app.pkg</name><type>directory</type>
 <file id="2"><name>Distribution</name><type>file</type><data>
  <encoding style="application/octet-stream"/><size>6</size><offset>20</offset><length>6</length></data></file>
</file>
<file id="3"><name>Distribution</name><type>file</type>
<ea id="0"><name>com.apple.quarantine</name><offset>9999</offset><size>1</size><length>1</length>
 <encoding style="application/octet-stream"/></ea>
<data>
 <archived-checksum style="sha1">00</archived-checksum>
 <encoding style="application/x-gzip"></encoding><size>{}</size><offset>26</offset><length>{}</length></data></file>
</toc></xar>"#,
            distribution.len(),
            stored.len()
        );
        let mut heap = Vec::new();
        heap.extend_from_slice(&[0u8; 20]); // the checksum
        heap.extend_from_slice(nested);
        heap.extend_from_slice(&stored);
        archive_with_toc(&toc, &heap)
    }

    #[test]
    fn reads_a_top_level_file() {
        let bytes = archive(b"<installer-gui-script/>");
        let read = read_file(&mut Cursor::new(bytes), "Distribution").unwrap();
        assert_eq!(read, b"<installer-gui-script/>");
    }

    #[test]
    fn refuses_what_is_not_a_xar_archive_or_lacks_the_file() {
        assert!(read_file(&mut Cursor::new(b"PK\x03\x04".to_vec()), "Distribution").is_err());
        let bytes = archive(b"x");
        let error = read_file(&mut Cursor::new(bytes), "PackageInfo").unwrap_err();
        assert_eq!(error.to_string(), "the archive has no file PackageInfo");
    }

    #[test]
    fn ignores_unrelated_entries_with_unsupported_encodings_or_invalid_numbers() {
        let distribution = b"<installer-gui-script/>";
        let stored = zlib(distribution);
        let toc = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc><checksum style="sha1"><offset>0</offset><size>20</size></checksum>
<file id="1">
 <data>
  <encoding style="application/x-bzip2"/>
  <offset>not-a-number</offset><length>bad</length><size>-1</size>
 </data>
 <name>Payload.bz2</name>
</file>
<file id="2">
 <name>Extra.lzma</name>
 <data>
  <encoding style="application/x-lzma"></encoding>
  <offset>99999999999999999999999999999</offset>
 </data>
</file>
<file id="3">
 <type>directory</type>
 <file id="4">
  <name>Distribution</name>
  <data><encoding style="application/x-bzip2"/><offset>bad</offset><length>bad</length><size>bad</size></data>
 </file>
 <name>app.pkg</name>
</file>
<file id="5">
 <data>
  <encoding style="application/x-gzip"/>
  <offset>20</offset><length>{}</length><size>{}</size>
 </data>
 <name>Distribution</name>
</file>
</toc></xar>"#,
            stored.len(),
            distribution.len(),
        );
        let mut heap = vec![0u8; 20];
        heap.extend_from_slice(&stored);
        let bytes = archive_with_toc(&toc, &heap);

        let read = read_file(&mut Cursor::new(bytes), "Distribution").unwrap();
        assert_eq!(read, distribution);
    }

    #[test]
    fn rejects_requested_file_with_unsupported_encoding() {
        for encoding_tag in [
            r#"<encoding style="application/x-bzip2"/>"#,
            r#"<encoding style="application/x-bzip2"></encoding>"#,
        ] {
            let toc = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc>
<file id="1">
 <name>Distribution</name>
 <data>{encoding_tag}<offset>0</offset><length>1</length><size>1</size></data>
</file>
</toc></xar>"#
            );
            let bytes = archive_with_toc(&toc, b"x");
            let error = read_file(&mut Cursor::new(bytes), "Distribution").unwrap_err();
            assert_eq!(
                error.to_string(),
                "unsupported xar encoding application/x-bzip2"
            );
        }
    }

    #[test]
    fn rejects_requested_file_with_malformed_or_missing_numeric_fields() {
        let cases = [
            // Malformed offset / length / size
            "<offset>bad</offset><length>1</length><size>1</size>",
            "<offset>0</offset><length>bad</length><size>1</size>",
            "<offset>0</offset><length>1</length><size>bad</size>",
            // Missing offset / length / size
            "<length>1</length><size>1</size>",
            "<offset>0</offset><size>1</size>",
            "<offset>0</offset><length>1</length>",
        ];
        for data_body in cases {
            let toc = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc>
<file id="1">
 <name>Distribution</name>
 <data><encoding style="application/octet-stream"/>{data_body}</data>
</file>
</toc></xar>"#
            );
            let bytes = archive_with_toc(&toc, b"x");
            assert!(
                read_file(&mut Cursor::new(bytes), "Distribution").is_err(),
                "expected error for data body: {data_body}"
            );
        }

        // Directory entry has no `<data>` at all.
        let bytes = archive(b"x");
        assert!(read_file(&mut Cursor::new(bytes), "app.pkg").is_err());
    }

    #[test]
    fn nested_file_does_not_override_outer_entry_or_match_top_level() {
        let toc = r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc>
<file id="1">
 <name>app.pkg</name>
 <type>directory</type>
 <file id="2">
  <name>Distribution</name>
  <data><encoding style="application/octet-stream"/><offset>0</offset><length>1</length><size>1</size></data>
 </file>
</file>
</toc></xar>"#;
        let bytes = archive_with_toc(toc, b"x");
        let error = read_file(&mut Cursor::new(bytes), "Distribution").unwrap_err();
        assert_eq!(error.to_string(), "the archive has no file Distribution");

        // A nested `<file>` cannot overwrite the outer top-level entry's name
        // or `<data>` fields, and entries without `<encoding>` read raw bytes.
        let toc = r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc>
<file id="1">
 <name>Distribution</name>
 <data><offset>0</offset><length>5</length><size>5</size></data>
 <file id="2">
  <name>Other</name>
  <data><encoding style="application/x-bzip2"/><offset>99</offset><length>99</length><size>99</size></data>
 </file>
</file>
</toc></xar>"#;
        let bytes = archive_with_toc(toc, b"plain");
        assert_eq!(
            read_file(&mut Cursor::new(bytes), "Distribution").unwrap(),
            b"plain"
        );
    }
}
