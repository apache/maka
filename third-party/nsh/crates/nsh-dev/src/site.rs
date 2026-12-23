//! A static site served as a CDN would serve it: what `nsh package
//! --target web --run` opens in a browser.

use std::{io, net::SocketAddr, path::PathBuf, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
    serve::ListenerExt,
};

use crate::range::no_delay;

/// Serves the files of a directory over HTTP until dropped. Files with a
/// content digest in their names (`nsh.1a2b3c4d5e.wasm`) are cached for a
/// year; the others (`index.html`, `manifest.webmanifest`) are revalidated
/// on every load, so a new release shows on the next one. A file's
/// precompressed copy (`<file>.br`, `<file>.gz`, which `nsh package`
/// writes) is sent in its place when the browser accepts its encoding. A
/// request for one range of a file's bytes (`Range`, as browsers play
/// video) gets those bytes of the file itself, never of a precompressed
/// copy; files are read from disk as they are sent (`crate::range`). A
/// browser loading one of the app's own paths (`/sports/football`) gets
/// `index.html`, as a host's rewrite rule for single-page apps gives it.
pub struct SiteServer {
    addr: SocketAddr,
    _runtime: tokio::runtime::Runtime,
}

/// The site a [`SiteServer`] serves: its directory, under its base path.
struct Site {
    root: PathBuf,
    base: String,
}

/// `base` as a path from the root ending in `/`, without empty segments:
/// `/apps/counter/` for `apps/counter`, `/apps//counter` or
/// `/apps/counter/`, and `/` for an empty path or `//`.
fn mount_path(base: &str) -> String {
    let mut path = String::from("/");
    for segment in base.split('/').filter(|segment| !segment.is_empty()) {
        path.push_str(segment);
        path.push('/');
    }
    path
}

impl SiteServer {
    /// Serves `dir` on `addr` (`/` is `index.html`).
    pub fn start(addr: SocketAddr, dir: PathBuf) -> io::Result<SiteServer> {
        Self::start_at(addr, dir, "/")
    }

    /// Serves `dir` on `addr` under the path `base` (`/apps/counter/`, as a
    /// page with that `<base href>` is deployed): `<base>index.html` is
    /// `dir/index.html`, and `/` goes there. The path is taken from the
    /// root with a `/` at its end and no empty segments (`apps//counter`
    /// is `/apps/counter/`), the form the page's `<base href>` must have.
    /// Requests match it as browsers send paths, percent-encoded
    /// (`/%E5%BA%94%E7%94%A8/` for `/应用/`), the form `nsh.json`
    /// `web.base` takes.
    pub fn start_at(addr: SocketAddr, dir: PathBuf, base: &str) -> io::Result<SiteServer> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nsh-site-server")
            .enable_all()
            .build()?;
        let site = Arc::new(Site {
            root: dunce::canonicalize(dir)?,
            base: mount_path(base),
        });
        let listener = runtime.block_on(tokio::net::TcpListener::bind(addr))?;
        let addr = listener.local_addr()?;
        let app = Router::new().fallback(file).with_state(site);
        runtime.spawn(async move {
            if let Err(err) = axum::serve(listener.tap_io(no_delay), app).await {
                log::error!("site server stopped: {err}");
            }
        });
        Ok(SiteServer {
            addr,
            _runtime: runtime,
        })
    }

    /// The bound address (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

async fn file(
    State(site): State<Arc<Site>>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(path) = uri.path().strip_prefix(&site.base) else {
        // The site's address without its base, or without its last slash.
        if uri.path() == "/" || format!("{}/", uri.path()) == site.base {
            return Redirect::temporary(&site.base).into_response();
        }
        return StatusCode::NOT_FOUND.into_response();
    };
    let root = &site.root;
    let path = if path.is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path.to_owned()
    };
    let mut decoded = percent_decode(&path);
    let file = match dunce::canonicalize(root.join(&decoded)) {
        Ok(file) if !file.starts_with(root) => return StatusCode::FORBIDDEN.into_response(),
        Ok(file) if file.is_file() => file,
        Ok(_) | Err(_) if crate::server::wants_page(&method, &uri, &headers) => {
            decoded = "index.html".to_owned();
            root.join(&decoded)
        }
        Ok(_) | Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let cache = if is_hashed(&decoded) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let content_type = nsh_core::platform::content_type(&file.to_string_lossy());
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    // A range counts bytes of the file itself: a precompressed copy's are
    // other bytes, so it answers only requests for the whole file.
    if range.is_none() {
        let accepted = headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        for encoding in ["br", "gzip"] {
            if !accepts(accepted, encoding) {
                continue;
            }
            let ext = if encoding == "br" { "br" } else { "gz" };
            let mut copy = file.clone().into_os_string();
            copy.push(".");
            copy.push(ext);
            if let Ok(bytes) = tokio::fs::read(&copy).await {
                return (
                    [
                        (header::CONTENT_TYPE, content_type),
                        (header::CACHE_CONTROL, cache),
                        (header::CONTENT_ENCODING, encoding),
                        (header::VARY, "Accept-Encoding"),
                    ],
                    bytes,
                )
                    .into_response();
            }
        }
    }
    let mut response = HeaderMap::new();
    response.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    crate::range::file_response(&file, range, response)
        .await
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// Whether an `Accept-Encoding` value accepts `encoding` (named, with a
/// weight above 0).
fn accepts(accepted: &str, encoding: &str) -> bool {
    accepted.split(',').any(|item| {
        let mut parts = item.split(';');
        let name = parts.next().unwrap_or_default().trim();
        let refused = parts.any(|p| {
            p.trim()
                .strip_prefix("q=")
                .and_then(|q| q.trim().parse::<f32>().ok())
                .is_some_and(|q| q <= 0.0)
        });
        name.eq_ignore_ascii_case(encoding) && !refused
    })
}

/// Whether a file's name holds a content digest: `<stem>.<hex>.<ext>`,
/// as `nsh package --target web` names everything but the pages.
fn is_hashed(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut parts = name.rsplit('.');
    let (Some(_ext), Some(digest), Some(_stem)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    digest.len() >= 8 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `%XX` escapes decoded (asset names with spaces or non-ASCII letters).
fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_files_with_a_digest_are_cached_for_good() {
        assert!(super::is_hashed("nsh.1a2b3c4d5e.wasm"));
        assert!(super::is_hashed("assets/img/a.0123456789.png"));
        assert!(!super::is_hashed("index.html"));
        assert!(!super::is_hashed("manifest.webmanifest"));
        assert!(!super::is_hashed("assets/logo.final.png"));
    }

    #[test]
    fn encodings_are_accepted_by_name_and_weight() {
        assert!(super::accepts("gzip, deflate, br, zstd", "br"));
        assert!(super::accepts("gzip;q=1.0, br;q=0.5", "br"));
        assert!(!super::accepts("gzip, br;q=0", "br"));
        assert!(!super::accepts("", "gzip"));
        assert!(!super::accepts("brotli", "br"));
    }

    #[test]
    fn the_base_is_one_path_from_the_root() {
        for (base, path) in [
            ("/", "/"),
            ("", "/"),
            ("//", "/"),
            ("/apps/counter/", "/apps/counter/"),
            ("apps/counter", "/apps/counter/"),
            ("/apps//counter", "/apps/counter/"),
            ("/apps///counter//", "/apps/counter/"),
        ] {
            assert_eq!(super::mount_path(base), path, "{base:?}");
        }
    }

    #[test]
    fn escapes_are_decoded() {
        assert_eq!(super::percent_decode("a%20b%E4%B8%AD.png"), "a b中.png");
        assert_eq!(super::percent_decode("100%"), "100%");
    }

    /// Files go out as a header write and then body chunks; without
    /// `TCP_NODELAY` Nagle holds the last small segment until the client's
    /// delayed ACK (~40 ms on Linux), once per response (#5236).
    #[test]
    fn keep_alive_responses_do_not_wait_for_delayed_acks() {
        use std::io::{BufRead, BufReader, Read, Write};
        let dir = std::env::temp_dir().join(format!("nsh-site-nodelay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Not a multiple of the stream's chunk size, so a short tail is left.
        std::fs::write(dir.join("font.ttf"), vec![7u8; 100_003]).unwrap();
        let server = super::SiteServer::start("127.0.0.1:0".parse().unwrap(), dir.clone()).unwrap();
        let stream = std::net::TcpStream::connect(server.local_addr()).unwrap();
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let started = std::time::Instant::now();
        let requests = 10;
        for _ in 0..requests {
            writer
                .write_all(b"GET /font.ttf HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    len = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(len, 100_003);
        }
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("{requests} keep-alive responses in {elapsed:?}");
        // 10 × ~40 ms stalls is ~400 ms; without them it is a few ms.
        assert!(
            elapsed < std::time::Duration::from_millis(200),
            "{elapsed:?}"
        );
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("nsh-site-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn send_request(addr: std::net::SocketAddr, request: &str) -> (u16, String, String) {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = headers
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, headers.to_owned(), body.to_owned())
    }

    #[test]
    fn directory_matching_spa_routes_fall_back_to_index_html() {
        let base = TempDir::new("spa-dir-fallback");
        let root = base.0.join("site");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "<!doctype html><p>app</p>").unwrap();
        std::fs::write(root.join("assets/logo.txt"), "logo-bytes").unwrap();
        std::fs::create_dir_all(base.0.join("outside-dir")).unwrap();
        std::fs::write(base.0.join("outside-secret.txt"), "secret").unwrap();

        let server = super::SiteServer::start("127.0.0.1:0".parse().unwrap(), root).unwrap();
        let addr = server.local_addr();

        // Directory-matching route without trailing slash serves index.html for browsers.
        let (status, headers, body) = send_request(
            addr,
            "GET /assets HTTP/1.1\r\nHost: localhost\r\nAccept: text/html,application/xhtml+xml,*/*;q=0.8\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("content-type: text/html"),
            "{headers}"
        );
        assert_eq!(body, "<!doctype html><p>app</p>");

        // HEAD for a directory-matching SPA route also succeeds with text/html headers.
        let (status, headers, body) = send_request(
            addr,
            "HEAD /assets HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("content-type: text/html"),
            "{headers}"
        );
        assert!(body.is_empty());

        // Trailing-slash directory route continues to fall back to index.html.
        let (status, _, body) = send_request(
            addr,
            "GET /assets/ HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert_eq!(body, "<!doctype html><p>app</p>");

        // Non-HTML and non-GET/HEAD requests for a directory still return 404.
        for request in [
            "GET /assets HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
            "GET /assets HTTP/1.1\r\nHost: localhost\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            "GET /assets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            "POST /assets HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        ] {
            let (status, _, _) = send_request(addr, request);
            assert_eq!(status, 404, "{request:?}");
        }

        // Existing files inside root are still served directly, including Range requests.
        let (status, _, body) = send_request(
            addr,
            "GET /assets/logo.txt HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert_eq!(body, "logo-bytes");

        let (status, _, body) = send_request(
            addr,
            "GET /assets/logo.txt HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 206);
        assert_eq!(body, "logo");

        // Path traversal outside root (both files and directories) remains 403 FORBIDDEN.
        for request in [
            "GET /../outside-secret.txt HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
            "GET /%2e%2e/outside-secret.txt HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
            "GET /../outside-dir HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
            "GET /%2e%2e/outside-dir HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        ] {
            let (status, _, _) = send_request(addr, request);
            assert_eq!(status, 403, "{request:?}");
        }
    }

    #[test]
    fn directory_matching_spa_route_returns_404_without_index_html() {
        let base = TempDir::new("spa-dir-no-index");
        let root = base.0.join("site");
        std::fs::create_dir_all(root.join("assets")).unwrap();

        let server = super::SiteServer::start("127.0.0.1:0".parse().unwrap(), root).unwrap();
        let (status, _, _) = send_request(
            server.local_addr(),
            "GET /assets HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 404);
    }
}
