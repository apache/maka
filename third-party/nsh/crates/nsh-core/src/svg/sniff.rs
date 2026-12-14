//! The SVG sniffer, which needs none of the renderer (`svg` off as well).

pub(super) fn sniff_text(bytes: &[u8]) -> bool {
    let mut rest = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    loop {
        rest = rest.trim_ascii_start();
        let skipped = if rest.starts_with(b"<?") {
            after(rest, b"?>")
        } else if rest.starts_with(b"<!--") {
            after(rest, b"-->")
        } else if rest.starts_with(b"<!") {
            after_doctype(rest)
        } else {
            break;
        };
        match skipped {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.starts_with(b"<svg")
        && matches!(
            rest.get(4),
            Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
        )
}

/// What follows the doctype `rest` starts with: past its `>`, which an
/// internal subset (`[ ... ]`) may hold declarations and comments with
/// `>` and `]` in their quoted values and text before.
fn after_doctype(rest: &[u8]) -> Option<&[u8]> {
    let mut rest = &rest[b"<!".len()..];
    let mut subset = false;
    loop {
        let at = rest
            .iter()
            .position(|b| matches!(b, b'"' | b'\'' | b'[' | b']' | b'>' | b'<'))?;
        let byte = rest[at];
        rest = &rest[at + 1..];
        match byte {
            // A quoted literal: its text is no markup.
            b'"' | b'\'' => rest = &rest[rest.iter().position(|&b| b == byte)? + 1..],
            b'[' => subset = true,
            b']' => subset = false,
            b'>' if !subset => return Some(rest),
            b'<' if subset && rest.starts_with(b"!--") => rest = after(rest, b"-->")?,
            b'<' if subset && rest.starts_with(b"?") => rest = after(rest, b"?>")?,
            _ => {}
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn after<'a>(haystack: &'a [u8], needle: &[u8]) -> Option<&'a [u8]> {
    find(haystack, needle).map(|i| &haystack[i + needle.len()..])
}
