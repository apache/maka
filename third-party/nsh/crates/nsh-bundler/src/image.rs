//! Oriented pixel dimensions for imported bitmap assets.
//!
//! `imagesize` reads coded pixel dimensions from JPEG, PNG and WebP headers
//! without consulting EXIF orientation (tag `0x0112`). When orientation is
//! `5..=8` (a 90° or 270° rotation, with or without flip), every native
//! backend decodes the image upright with width and height swapped; emitting
//! unswapped dimensions in the bundled asset descriptor squishes the image
//! into the inverted aspect ratio and causes false density-variant mismatch
//! warnings.
//!
//! HEIF/HEIC is left as `imagesize` returns it: `imagesize` already applies
//! the ISOBMFF `irot` rotation property (90°/270°), which defines display
//! orientation in HEIF rather than an EXIF tag.

use std::{
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::Path,
};

use imagesize::{ImageResult, ImageType};

const EXIF_HEADER: &[u8; 6] = b"Exif\0\0";
const TAG_ORIENTATION: u16 = 0x0112;
/// Upper bound on bytes read from a single EXIF metadata payload.
///
/// JPEG APP1 segments are bounded by their 16-bit length (< 64 KiB). PNG
/// `eXIf` and WebP `EXIF` chunks can be larger when they carry an embedded
/// thumbnail, but IFD0 sits near the start of the TIFF block, so reading
/// the leading 64 KiB finds tag `0x0112` without unbounded allocations.
const MAX_EXIF_BYTES: usize = 64 * 1024;
/// Upper bound on consecutive `0xFF` fill bytes before a JPEG marker.
const MAX_JPEG_FILL_BYTES: usize = 1024;

/// Reads the display `(width, height)` in pixels of bitmap `path`, applying
/// EXIF orientation (`5..=8` swap width and height) for JPEG, PNG and WebP.
pub(crate) fn image_size(path: &Path) -> ImageResult<(usize, usize)> {
    let file = File::open(path)?;
    oriented_size(BufReader::new(file))
}

/// Reads the display `(width, height)` in pixels from `reader`, applying EXIF
/// orientation for formats whose coded dimensions `imagesize` leaves unrotated.
fn oriented_size<R: BufRead + Seek>(mut reader: R) -> ImageResult<(usize, usize)> {
    let kind = imagesize::reader_type(&mut reader)?;
    let dim = kind.reader_size(&mut reader)?;
    let orientation = match kind {
        ImageType::Jpeg => jpeg_exif_orientation(&mut reader),
        ImageType::Png => png_exif_orientation(&mut reader),
        ImageType::Webp => webp_exif_orientation(&mut reader),
        // HEIF/HEIC `irot` is already applied by `imagesize::container::heif`;
        // GIF and other formats have no EXIF orientation transform.
        _ => None,
    };
    if orientation.is_some_and(swaps_axes) {
        Ok((dim.height, dim.width))
    } else {
        Ok((dim.width, dim.height))
    }
}

/// Whether EXIF orientation `1..=8` rotates by 90° or 270° and swaps axes.
fn swaps_axes(orientation: u16) -> bool {
    matches!(orientation, 5..=8)
}

/// Strips a leading `Exif\0\0` prefix if present.
fn strip_exif_prefix(data: &[u8]) -> &[u8] {
    data.strip_prefix(EXIF_HEADER).unwrap_or(data)
}

/// Scans JPEG markers before `SOS` (`0xDA`) / `EOI` (`0xD9`) for an `APP1`
/// (`0xE1`) EXIF segment and returns its orientation (`1..=8`), if any.
fn jpeg_exif_orientation<R: BufRead + Seek>(reader: &mut R) -> Option<u16> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut soi = [0u8; 2];
    reader.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }

    loop {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            return None;
        }
        let mut fill = 0usize;
        let marker = loop {
            reader.read_exact(&mut byte).ok()?;
            if byte[0] != 0xFF {
                break byte[0];
            }
            fill += 1;
            if fill > MAX_JPEG_FILL_BYTES {
                return None;
            }
        };

        match marker {
            // Stuffed byte outside entropy-coded scan: malformed header.
            0x00 => return None,
            // Start of Scan or End of Image: no EXIF metadata follows.
            0xDA | 0xD9 => return None,
            // Standalone markers with no length field (TEM, RST0..RST7, SOI).
            0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }

        let mut len_buf = [0u8; 2];
        reader.read_exact(&mut len_buf).ok()?;
        let seg_len = usize::from(u16::from_be_bytes(len_buf));
        if seg_len < 2 {
            return None;
        }
        let payload_len = seg_len - 2;

        if marker == 0xE1 && payload_len >= EXIF_HEADER.len() + 8 {
            let mut prefix = [0u8; 6];
            reader.read_exact(&mut prefix).ok()?;
            let rest = payload_len - EXIF_HEADER.len();
            if &prefix == EXIF_HEADER {
                let mut tiff = vec![0u8; rest];
                reader.read_exact(&mut tiff).ok()?;
                if let Some(orientation) = tiff_orientation(&tiff) {
                    return Some(orientation);
                }
            } else {
                reader.seek(SeekFrom::Current(rest as i64)).ok()?;
            }
        } else {
            reader.seek(SeekFrom::Current(payload_len as i64)).ok()?;
        }
    }
}

/// Scans PNG chunks (both before and after `IDAT`, skipping chunk payloads
/// with `seek`) for an `eXIf` chunk and returns its orientation (`1..=8`).
fn png_exif_orientation<R: BufRead + Seek>(reader: &mut R) -> Option<u16> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut sig = [0u8; 8];
    reader.read_exact(&mut sig).ok()?;
    if &sig != b"\x89PNG\r\n\x1a\n" {
        return None;
    }

    loop {
        let mut hdr = [0u8; 8];
        reader.read_exact(&mut hdr).ok()?;
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let kind = &hdr[4..8];

        if kind == b"eXIf" {
            let read_len = usize::try_from(len)
                .unwrap_or(usize::MAX)
                .min(MAX_EXIF_BYTES);
            let mut buf = vec![0u8; read_len];
            reader.read_exact(&mut buf).ok()?;
            if let Some(orientation) = tiff_orientation(strip_exif_prefix(&buf)) {
                return Some(orientation);
            }
            let remaining = i64::from(len) - read_len as i64 + 4;
            reader.seek(SeekFrom::Current(remaining)).ok()?;
        } else if kind == b"IEND" {
            return None;
        } else {
            reader.seek(SeekFrom::Current(i64::from(len) + 4)).ok()?;
        }
    }
}

/// Scans WebP RIFF chunks (respecting even-byte chunk padding) for an `EXIF`
/// chunk (raw TIFF or `Exif\0\0`-prefixed) and returns its orientation (`1..=8`).
fn webp_exif_orientation<R: BufRead + Seek>(reader: &mut R) -> Option<u16> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut riff = [0u8; 12];
    reader.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return None;
    }
    let riff_size = u32::from_le_bytes([riff[4], riff[5], riff[6], riff[7]]);
    let riff_end = (riff_size >= 4).then(|| 8u64.saturating_add(u64::from(riff_size)));
    let mut pos = 12u64;

    loop {
        if let Some(end) = riff_end
            && pos.saturating_add(8) > end
        {
            return None;
        }
        let mut hdr = [0u8; 8];
        reader.read_exact(&mut hdr).ok()?;
        pos = pos.saturating_add(8);
        let fourcc = &hdr[0..4];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        // RIFF chunks with an odd payload size are followed by one pad byte.
        let padded_len = i64::from(len) + i64::from(len & 1);

        if fourcc == b"EXIF" {
            let read_len = usize::try_from(len)
                .unwrap_or(usize::MAX)
                .min(MAX_EXIF_BYTES);
            let mut buf = vec![0u8; read_len];
            reader.read_exact(&mut buf).ok()?;
            if let Some(orientation) = tiff_orientation(strip_exif_prefix(&buf)) {
                return Some(orientation);
            }
            let remaining = padded_len - read_len as i64;
            reader.seek(SeekFrom::Current(remaining)).ok()?;
        } else {
            reader.seek(SeekFrom::Current(padded_len)).ok()?;
        }
        pos = pos.saturating_add(padded_len as u64);
    }
}

/// Parses a TIFF header (`II\x2A\0` or `MM\0\x2A`) and walks IFD0 for EXIF tag
/// `0x0112` (Orientation), returning `Some(1..=8)` when present and valid.
fn tiff_orientation(data: &[u8]) -> Option<u16> {
    if data.len() < 8 {
        return None;
    }
    let little_endian = match &data[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };

    if read_u16(2)? != 0x002A {
        return None;
    }
    let ifd_offset = usize::try_from(read_u32(4)?).ok()?;
    if ifd_offset < 8 {
        return None;
    }
    let count = usize::from(read_u16(ifd_offset)?);
    let entries_start = ifd_offset.checked_add(2)?;

    for i in 0..count {
        let entry = entries_start.checked_add(i.checked_mul(12)?)?;
        if entry.checked_add(12)? > data.len() {
            break;
        }
        if read_u16(entry)? != TAG_ORIENTATION {
            continue;
        }
        let field_type = read_u16(entry + 2)?;
        let value_count = read_u32(entry + 4)?;
        if value_count == 0 {
            return None;
        }
        let elem_size: u32 = match field_type {
            1 | 6 => 1, // BYTE, SBYTE
            3 | 8 => 2, // SHORT, SSHORT
            4 | 9 => 4, // LONG, SLONG
            _ => return None,
        };
        let total_bytes = elem_size.checked_mul(value_count)?;
        let value_offset = if total_bytes <= 4 {
            entry + 8
        } else {
            usize::try_from(read_u32(entry + 8)?).ok()?
        };
        let orientation = match field_type {
            1 => u16::from(*data.get(value_offset)?),
            6 => u16::try_from(*data.get(value_offset)? as i8).ok()?,
            3 => read_u16(value_offset)?,
            8 => u16::try_from(read_u16(value_offset)? as i16).ok()?,
            4 => u16::try_from(read_u32(value_offset)?).ok()?,
            9 => u16::try_from(read_u32(value_offset)? as i32).ok()?,
            _ => return None,
        };
        return (1..=8).contains(&orientation).then_some(orientation);
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// Builds a minimal TIFF payload with IFD0 carrying tag `0x0112`
    /// (`orientation`) encoded as `field_type` (1=BYTE, 3=SHORT, 4=LONG,
    /// 6=SBYTE, 8=SSHORT, 9=SLONG) in little- or big-endian byte order.
    fn tiff_with_orientation(orientation: u16, field_type: u16, big_endian: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let push_u16 = |buf: &mut Vec<u8>, v: u16| {
            if big_endian {
                buf.extend_from_slice(&v.to_be_bytes());
            } else {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        };
        let push_u32 = |buf: &mut Vec<u8>, v: u32| {
            if big_endian {
                buf.extend_from_slice(&v.to_be_bytes());
            } else {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        };

        out.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        push_u16(&mut out, 0x002A);
        push_u32(&mut out, 8); // IFD0 offset

        // Two entries: an unrelated tag before Orientation so walking is tested.
        push_u16(&mut out, 2);
        // Entry 0: Make / dummy tag 0x010F (SHORT, count 1, value 0).
        push_u16(&mut out, 0x010F);
        push_u16(&mut out, 3);
        push_u32(&mut out, 1);
        push_u32(&mut out, 0);

        // Entry 1: Orientation 0x0112.
        push_u16(&mut out, TAG_ORIENTATION);
        push_u16(&mut out, field_type);
        push_u32(&mut out, 1);
        match field_type {
            1 | 6 => out.extend_from_slice(&[orientation as u8, 0, 0, 0]),
            3 | 8 => {
                push_u16(&mut out, orientation);
                out.extend_from_slice(&[0, 0]);
            }
            4 | 9 => push_u32(&mut out, u32::from(orientation)),
            _ => push_u32(&mut out, 0),
        }

        push_u32(&mut out, 0); // Next IFD offset
        out
    }

    fn jpeg_segment(out: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        out.extend_from_slice(&[0xFF, marker]);
        let len = u16::try_from(payload.len() + 2).unwrap();
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
    }

    /// Builds a minimal JPEG with coded dimensions `w`×`h` and the given
    /// segments placed before SOF0.
    fn jpeg_with_segments(w: u16, h: u16, before_sof: &[(u8, &[u8])]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        for (marker, payload) in before_sof {
            jpeg_segment(&mut out, *marker, payload);
        }
        // SOF0 (baseline DCT): precision=8, height, width, 1 component.
        let mut sof = vec![8];
        sof.extend_from_slice(&h.to_be_bytes());
        sof.extend_from_slice(&w.to_be_bytes());
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
        jpeg_segment(&mut out, 0xC0, &sof);
        // SOS + EOI.
        jpeg_segment(&mut out, 0xDA, &[1, 1, 0, 0, 63, 0]);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn jpeg_with_exif(w: u16, h: u16, orientation: u16, big_endian: bool) -> Vec<u8> {
        let mut app1 = EXIF_HEADER.to_vec();
        app1.extend_from_slice(&tiff_with_orientation(orientation, 3, big_endian));
        jpeg_with_segments(w, h, &[(0xE1, &app1)])
    }

    fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        let len = u32::try_from(payload.len()).unwrap();
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out.extend_from_slice(&[0, 0, 0, 0]); // CRC
    }

    fn png_with_exif(w: u32, h: u32, exif: Option<&[u8]>, after_idat: bool) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        png_chunk(&mut out, b"IHDR", &ihdr);
        if !after_idat && let Some(exif) = exif {
            png_chunk(&mut out, b"eXIf", exif);
        }
        png_chunk(&mut out, b"IDAT", &[0u8; 64]);
        if after_idat && let Some(exif) = exif {
            png_chunk(&mut out, b"eXIf", exif);
        }
        png_chunk(&mut out, b"IEND", &[]);
        out
    }

    fn webp_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(fourcc);
        let len = u32::try_from(payload.len()).unwrap();
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() & 1 != 0 {
            out.push(0);
        }
    }

    fn webp_with_chunks(w: u32, h: u32, extra_chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
        // VP8X: flags (EXIF bit 0x08), 3 reserved bytes, width-1 (u24 LE), height-1 (u24 LE).
        let wm1 = (w - 1).to_le_bytes();
        let hm1 = (h - 1).to_le_bytes();
        let vp8x = [
            0x08, 0, 0, 0, wm1[0], wm1[1], wm1[2], hm1[0], hm1[1], hm1[2],
        ];
        webp_chunk(&mut out, b"VP8X", &vp8x);
        for (fourcc, payload) in extra_chunks {
            webp_chunk(&mut out, fourcc, payload);
        }
        let riff_size = u32::try_from(out.len() - 8).unwrap();
        out[4..8].copy_from_slice(&riff_size.to_le_bytes());
        out
    }

    /// Builds a minimal HEIC container with `ispe` (`w`×`h`) and `irot` (`rot`).
    fn heic_with_irot(w: u32, h: u32, rot: u8) -> Vec<u8> {
        let box_bytes = |tag: &[u8; 4], body: &[u8]| -> Vec<u8> {
            let mut b = Vec::with_capacity(8 + body.len());
            let size = u32::try_from(8 + body.len()).unwrap();
            b.extend_from_slice(&size.to_be_bytes());
            b.extend_from_slice(tag);
            b.extend_from_slice(body);
            b
        };

        let mut ispe_body = vec![0, 0, 0, 0];
        ispe_body.extend_from_slice(&w.to_be_bytes());
        ispe_body.extend_from_slice(&h.to_be_bytes());
        let ispe = box_bytes(b"ispe", &ispe_body);
        let irot = box_bytes(b"irot", &[rot]);

        let mut ipco_body = Vec::new();
        ipco_body.extend_from_slice(&ispe);
        ipco_body.extend_from_slice(&irot);
        let ipco = box_bytes(b"ipco", &ipco_body);
        let iprp = box_bytes(b"iprp", &ipco);

        let mut meta_body = vec![0, 0, 0, 0]; // version + flags
        meta_body.extend_from_slice(&iprp);
        let meta = box_bytes(b"meta", &meta_body);

        let mut ftyp_body = b"heic".to_vec();
        ftyp_body.extend_from_slice(&[0, 0, 0, 0]);
        ftyp_body.extend_from_slice(b"heic");
        let ftyp = box_bytes(b"ftyp", &ftyp_body);

        let mut out = ftyp;
        out.extend_from_slice(&meta);
        out
    }

    #[test]
    fn jpeg_exif_orientations_one_through_eight_in_both_endiannesses() {
        for big_endian in [false, true] {
            for orientation in 1..=8u16 {
                let bytes = jpeg_with_exif(120, 240, orientation, big_endian);
                let expected = if (5..=8).contains(&orientation) {
                    (240, 120)
                } else {
                    (120, 240)
                };
                assert_eq!(
                    oriented_size(Cursor::new(&bytes)).unwrap(),
                    expected,
                    "orientation={orientation}, big_endian={big_endian}"
                );
            }
        }
    }

    #[test]
    fn jpeg_skips_non_exif_app1_before_exif_app1() {
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>";
        let mut exif = EXIF_HEADER.to_vec();
        exif.extend_from_slice(&tiff_with_orientation(6, 3, false));
        let bytes = jpeg_with_segments(120, 240, &[(0xE0, b"JFIF\0"), (0xE1, xmp), (0xE1, &exif)]);
        assert_eq!(oriented_size(Cursor::new(&bytes)).unwrap(), (240, 120));
    }

    #[test]
    fn jpeg_handles_fill_bytes_and_standalone_markers_before_exif() {
        let mut exif = EXIF_HEADER.to_vec();
        exif.extend_from_slice(&tiff_with_orientation(8, 3, true));
        // Place SOF0 first (so `imagesize` reads coded dimensions), then a
        // standalone RST0 marker and extra 0xFF fill bytes before APP1 EXIF.
        let mut bytes = vec![0xFF, 0xD8];
        let mut sof = vec![8];
        sof.extend_from_slice(&240u16.to_be_bytes());
        sof.extend_from_slice(&120u16.to_be_bytes());
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
        jpeg_segment(&mut bytes, 0xC0, &sof);
        bytes.extend_from_slice(&[0xFF, 0xD0]); // RST0 (standalone, no length)
        bytes.extend_from_slice(&[0xFF, 0xFF]); // fill bytes before APP1
        jpeg_segment(&mut bytes, 0xE1, &exif);
        jpeg_segment(&mut bytes, 0xDA, &[1, 1, 0, 0, 63, 0]);
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(oriented_size(Cursor::new(&bytes)).unwrap(), (240, 120));
    }

    #[test]
    fn jpeg_without_exif_or_with_malformed_exif_keeps_coded_size() {
        let plain = jpeg_with_segments(120, 240, &[]);
        assert_eq!(oriented_size(Cursor::new(&plain)).unwrap(), (120, 240));

        // Short APP1, bogus TIFF magic, truncated IFD, out-of-range orientation.
        let malformed_payloads: &[&[u8]] = &[
            b"short",
            b"Exif\0\0NOT_TIFF_HEADER",
            b"Exif\0\0II\x2A\0\x08\0\0\0\xFF\xFF", // huge entry count, truncated
            b"Exif\0\0II\x2A\0\x04\0\0\0",         // IFD offset < 8
        ];
        for payload in malformed_payloads {
            let bytes = jpeg_with_segments(120, 240, &[(0xE1, payload)]);
            assert_eq!(oriented_size(Cursor::new(&bytes)).unwrap(), (120, 240));
        }

        // Out-of-range orientation values (0 and 9) fall back to unswapped.
        for bad in [0u16, 9] {
            let bytes = jpeg_with_exif(120, 240, bad, false);
            assert_eq!(oriented_size(Cursor::new(&bytes)).unwrap(), (120, 240));
        }
    }

    #[test]
    fn tiff_accepts_byte_short_long_and_out_of_line_values() {
        for big_endian in [false, true] {
            for field_type in [1u16, 3, 4, 6, 8, 9] {
                let tiff = tiff_with_orientation(6, field_type, big_endian);
                assert_eq!(
                    tiff_orientation(&tiff),
                    Some(6),
                    "field_type={field_type}, big_endian={big_endian}"
                );
            }
        }

        // Out-of-line SHORT array (count = 3 -> 6 bytes > 4, stored at offset 26).
        let mut ool = b"II\x2A\0\x08\0\0\0".to_vec();
        ool.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        ool.extend_from_slice(&TAG_ORIENTATION.to_le_bytes());
        ool.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        ool.extend_from_slice(&3u32.to_le_bytes()); // count = 3 (> 4 bytes)
        ool.extend_from_slice(&26u32.to_le_bytes()); // value offset = 8 + 2 + 12 + 4
        ool.extend_from_slice(&0u32.to_le_bytes()); // next IFD
        ool.extend_from_slice(&8u16.to_le_bytes()); // orientation = 8
        ool.extend_from_slice(&0u16.to_le_bytes());
        ool.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(tiff_orientation(&ool), Some(8));
    }

    #[test]
    fn png_exif_before_and_after_idat() {
        let tiff_6 = tiff_with_orientation(6, 3, false);
        let tiff_1 = tiff_with_orientation(1, 3, false);
        let tiff_3 = tiff_with_orientation(3, 3, true);

        let before = png_with_exif(120, 240, Some(&tiff_6), false);
        assert_eq!(oriented_size(Cursor::new(&before)).unwrap(), (240, 120));

        let after = png_with_exif(120, 240, Some(&tiff_6), true);
        assert_eq!(oriented_size(Cursor::new(&after)).unwrap(), (240, 120));

        let upright = png_with_exif(120, 240, Some(&tiff_1), false);
        assert_eq!(oriented_size(Cursor::new(&upright)).unwrap(), (120, 240));

        let rot180 = png_with_exif(120, 240, Some(&tiff_3), true);
        assert_eq!(oriented_size(Cursor::new(&rot180)).unwrap(), (120, 240));

        let no_exif = png_with_exif(120, 240, None, false);
        assert_eq!(oriented_size(Cursor::new(&no_exif)).unwrap(), (120, 240));
    }

    #[test]
    fn webp_exif_raw_and_prefixed_with_odd_chunk_padding() {
        let raw_tiff_6 = tiff_with_orientation(6, 3, false);
        let mut prefixed_8 = EXIF_HEADER.to_vec();
        prefixed_8.extend_from_slice(&tiff_with_orientation(8, 3, true));
        let raw_tiff_1 = tiff_with_orientation(1, 3, false);

        // Odd-length VP8 chunk (5 bytes + 1 pad byte) precedes EXIF.
        let webp_raw = webp_with_chunks(120, 240, &[(b"VP8 ", b"12345"), (b"EXIF", &raw_tiff_6)]);
        assert_eq!(oriented_size(Cursor::new(&webp_raw)).unwrap(), (240, 120));

        let webp_prefixed =
            webp_with_chunks(120, 240, &[(b"VP8 ", b"12345"), (b"EXIF", &prefixed_8)]);
        assert_eq!(
            oriented_size(Cursor::new(&webp_prefixed)).unwrap(),
            (240, 120)
        );

        let webp_upright =
            webp_with_chunks(120, 240, &[(b"VP8 ", b"12345"), (b"EXIF", &raw_tiff_1)]);
        assert_eq!(
            oriented_size(Cursor::new(&webp_upright)).unwrap(),
            (120, 240)
        );

        let webp_none = webp_with_chunks(120, 240, &[(b"VP8 ", b"12345")]);
        assert_eq!(oriented_size(Cursor::new(&webp_none)).unwrap(), (120, 240));
    }

    #[test]
    fn heic_irot_is_not_double_swapped() {
        // `imagesize` already applies ISOBMFF `irot` (1 = 90° CCW, 3 = 270° CCW).
        let rot90 = heic_with_irot(120, 240, 1);
        assert_eq!(oriented_size(Cursor::new(&rot90)).unwrap(), (240, 120));

        let upright = heic_with_irot(120, 240, 0);
        assert_eq!(oriented_size(Cursor::new(&upright)).unwrap(), (120, 240));
    }
}
