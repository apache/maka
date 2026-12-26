//! `url.fileURLToPath`, shared by the native and browser standard modules.
use url::Url;

/// Node's `url.fileURLToPath`: drive letters and UNC hosts become Windows
/// paths when `windows` is set, and the path is percent-decoded. Encoded
/// separators are rejected so a decoded path cannot gain a component.
pub(super) fn file_url_to_path(
    input: &str,
    windows: bool,
) -> std::result::Result<String, &'static str> {
    let url = Url::parse(input).map_err(|_| "Invalid URL")?;
    if url.scheme() != "file" {
        return Err("The URL must be of scheme file");
    }
    let path = url.path();
    let lower = path.to_ascii_lowercase();
    if windows {
        if lower.contains("%2f") || lower.contains("%5c") {
            return Err("File URL path must not include encoded \\ or / characters");
        }
    } else if lower.contains("%2f") {
        return Err("File URL path must not include encoded / characters");
    }
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| "URI malformed")?;
    let host = url.host_str().unwrap_or_default();
    if !windows {
        if !host.is_empty() {
            return Err("File URL host must be \"localhost\" or empty on this platform");
        }
        return Ok(decoded.into_owned());
    }
    let decoded = decoded.replace('/', "\\");
    if !host.is_empty() {
        return Ok(format!(
            "\\\\{}{decoded}",
            url::quirks::domain_to_unicode(host)
        ));
    }
    let bytes = decoded.as_bytes();
    if bytes.len() < 3 || !bytes[1].is_ascii_alphabetic() || bytes[2] != b':' {
        return Err("File URL path must be absolute");
    }
    Ok(decoded[1..].to_owned())
}

#[cfg(test)]
mod tests;
