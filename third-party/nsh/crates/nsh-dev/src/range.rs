//! Files sent whole or by one byte range, read from disk as they go out:
//! the dev server's `/assets/` and [`crate::SiteServer`] answer with
//! [`file_response`]. Media players read media by ranges (AVFoundation's
//! and Safari's give up on a server that answers none), a video's often
//! several times over, so a request reads no more of a file than it sends.

use std::{io::SeekFrom, path::Path};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, Take},
};

/// How much of a file is read at a time as it goes out.
const CHUNK: usize = 64 * 1024;

/// The response to a request for `file` whose `Range` header is `range`:
/// without one, the whole file (200); with one range of its bytes
/// ([`byte_range`]), those bytes (206, with `Content-Range`); with one asking
/// for none of them, 416. Both successes say `Accept-Ranges: bytes` and carry
/// `headers` (the file's type, how to cache it); their body is read from disk
/// as it is sent, [`CHUNK`] bytes at a time. `None` when `file` does not open
/// as a file (missing, a directory).
pub(crate) async fn file_response(
    file: &Path,
    range: Option<&str>,
    mut headers: HeaderMap,
) -> Option<Response> {
    let mut opened = File::open(file).await.ok()?;
    let metadata = opened.metadata().await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let len = metadata.len();
    let (status, start, end) = match range.map(|range| byte_range(range, len)) {
        None => (StatusCode::OK, 0, len),
        Some(Some((first, last))) => {
            headers.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {first}-{last}/{len}")).ok()?,
            );
            (StatusCode::PARTIAL_CONTENT, first, last + 1)
        }
        Some(None) => {
            return Some(
                (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{len}"))],
                )
                    .into_response(),
            );
        }
    };
    if start > 0 {
        opened.seek(SeekFrom::Start(start)).await.ok()?;
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(end - start));
    let body = Body::from_stream(futures_util::stream::try_unfold(
        opened.take(end - start),
        next_chunk,
    ));
    Some((status, headers, body).into_response())
}

/// The next chunk of what `reader` has left of its file, and the reader;
/// `None` once it sent it all.
async fn next_chunk(mut reader: Take<File>) -> std::io::Result<Option<(Bytes, Take<File>)>> {
    let left = usize::try_from(reader.limit()).map_or(CHUNK, |left| left.min(CHUNK));
    if left == 0 {
        return Ok(None);
    }
    // Read into spare capacity: nothing is zeroed first.
    let mut chunk = Vec::with_capacity(left);
    if reader.read_buf(&mut chunk).await? == 0 {
        // Cut while it was being sent: shorter than the length it announced.
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((Bytes::from(chunk), reader)))
}

/// The bytes a `Range` header asks of a file of `len` bytes, first and last
/// included: one range (`bytes=0-1`, `bytes=100-`, `bytes=-500`); `None`
/// when it asks for none of them (or for several, which no media player
/// does).
pub(crate) fn byte_range(header: &str, len: u64) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let suffix: u64 = suffix.parse().ok()?;
            if suffix == 0 {
                return None;
            }
            (len.saturating_sub(suffix), len - 1)
        }
        (start, "") => (start.parse().ok()?, len - 1),
        (start, end) => (start.parse().ok()?, end.parse::<u64>().ok()?.min(len - 1)),
    };
    (start <= end && start < len).then_some((start, end))
}

/// Sends each write at once. Responses go out as a header write and then body
/// chunks, so with Nagle the last small segment of each one waited for the
/// client's delayed ACK, about 40 ms on Linux, per keep-alive response (#5236).
pub(crate) fn no_delay(stream: &mut tokio::net::TcpStream) {
    if let Err(err) = stream.set_nodelay(true) {
        log::debug!("TCP_NODELAY not set: {err}");
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, StatusCode, header};

    use super::{CHUNK, byte_range, file_response};

    #[test]
    fn ranges_of_a_file() {
        let range = |h| byte_range(h, 1000);
        assert_eq!(range("bytes=0-1"), Some((0, 1)));
        assert_eq!(range("bytes=100-"), Some((100, 999)));
        assert_eq!(range("bytes=-500"), Some((500, 999)));
        assert_eq!(range("bytes=900-5000"), Some((900, 999)));
        assert_eq!(range("bytes=1000-"), None);
        assert_eq!(range("bytes=5-1"), None);
        assert_eq!(range("bytes=0-1,5-6"), None);
        assert_eq!(range("items=0-1"), None);
        assert_eq!(byte_range("bytes=0-", 0), None);
    }

    /// What [`file_response`] answers for `file` and `range`: its status, headers
    /// and body.
    fn respond(
        file: &std::path::Path,
        range: Option<&str>,
    ) -> Option<(StatusCode, HeaderMap, Vec<u8>)> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, "video/mp4".parse().unwrap());
            let (parts, body) = file_response(file, range, headers).await?.into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            Some((parts.status, parts.headers, body.to_vec()))
        })
    }

    #[test]
    fn a_file_goes_out_whole_or_by_one_range() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-range-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        // Longer than a chunk: ranges cross chunks.
        let bytes: Vec<u8> = (0..CHUNK * 3 + 17).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &bytes).unwrap();
        let len = bytes.len();

        let (status, headers, body) = respond(&file, None).unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(headers[header::CONTENT_LENGTH], len.to_string().as_str());
        assert_eq!(body, bytes);

        let (first, last) = (CHUNK - 3, CHUNK * 2 + 5);
        let (status, headers, body) =
            respond(&file, Some(&format!("bytes={first}-{last}"))).unwrap();
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            headers[header::CONTENT_RANGE],
            format!("bytes {first}-{last}/{len}").as_str()
        );
        assert_eq!(
            headers[header::CONTENT_LENGTH],
            (last - first + 1).to_string().as_str()
        );
        assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(body, &bytes[first..=last]);

        let (status, _, body) = respond(&file, Some("bytes=-3")).unwrap();
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, &bytes[len - 3..]);

        let (status, headers, body) = respond(&file, Some(&format!("bytes={len}-"))).unwrap();
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            headers[header::CONTENT_RANGE],
            format!("bytes */{len}").as_str()
        );
        assert!(body.is_empty());

        // A directory and a missing file are no files.
        assert!(respond(&dir, None).is_none());
        assert!(respond(&dir.join("missing.mp4"), None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One range of a large file: as `/assets/` read it before (the whole
    /// file, the range copied out) and as [`file_response`] does. Run with
    /// `cargo test --release -p nsh-dev --lib range::tests::bench_range_reads -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures reads of a 64 MiB file"]
    fn bench_range_reads() {
        use std::time::Instant;

        let dir = std::env::temp_dir().join(format!("nsh-dev-range-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, vec![7u8; 64 << 20]).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for range in ["bytes=0-1", "bytes=1048576-2097151"] {
            for run in 0..3 {
                let start = Instant::now();
                let whole = runtime.block_on(async {
                    let bytes = tokio::fs::read(&file).await.unwrap();
                    let (first, last) = byte_range(range, bytes.len() as u64).unwrap();
                    bytes[first as usize..=last as usize].to_vec()
                });
                let read_whole = start.elapsed();
                let start = Instant::now();
                let (_, _, streamed) = respond(&file, Some(range)).unwrap();
                let read_streamed = start.elapsed();
                assert_eq!(whole, streamed);
                eprintln!(
                    "{range} run {run}: whole file read {read_whole:?}, streamed {read_streamed:?}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
