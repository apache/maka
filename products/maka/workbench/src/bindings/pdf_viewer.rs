/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Read-only, token-gated loopback server for offline bundled PDF.js viewer assets.
//! Never touches the local filesystem or serves PDF file bytes over HTTP: all PDF bytes
//! flow exclusively through the authorized `agent.readFileRange` RPC over the WebView bridge.

#[cfg(not(feature = "pdf-viewer-assets"))]
use tokio_util::sync::CancellationToken;

#[cfg(not(feature = "pdf-viewer-assets"))]
pub(super) struct LoopbackServer {
    pub(super) index_url: String,
}

#[cfg(not(feature = "pdf-viewer-assets"))]
impl LoopbackServer {
    pub(super) async fn bind() -> Result<Self, String> {
        Err("PDF viewer assets are not embedded in this build.".to_owned())
    }

    pub(super) async fn serve(self, _cancel: CancellationToken) {}
}

#[cfg(feature = "pdf-viewer-assets")]
mod server {
    use std::sync::{Arc, OnceLock};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    const PDF_VIEWER_CSP: &str = "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'";
    const MAX_REQUEST_HEAD_BYTES: usize = 8 * 1024;
    const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    const ACCEPT_ERROR_BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

    struct EmbeddedAssets {
        index_html: Vec<u8>,
        viewer_js: Vec<u8>,
        worker_mjs: Vec<u8>,
        viewer_css: Vec<u8>,
    }

    static ASSETS: OnceLock<Arc<EmbeddedAssets>> = OnceLock::new();

    fn embedded_assets() -> Arc<EmbeddedAssets> {
        ASSETS
            .get_or_init(|| {
                let decode = |bytes: &[u8]| {
                    zstd::decode_all(bytes).expect("decompress bundled PDF viewer asset")
                };
                Arc::new(EmbeddedAssets {
                    index_html: decode(include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/pdf-viewer/index.html.zst"
                    ))),
                    viewer_js: decode(include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/pdf-viewer/viewer.js.zst"
                    ))),
                    worker_mjs: decode(include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/pdf-viewer/pdf.worker.mjs.zst"
                    ))),
                    viewer_css: decode(include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/pdf-viewer/viewer.css.zst"
                    ))),
                })
            })
            .clone()
    }

    pub(crate) struct LoopbackServer {
        pub(crate) index_url: String,
        listener: TcpListener,
        token: String,
    }

    impl LoopbackServer {
        pub(crate) async fn bind() -> Result<Self, String> {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|err| format!("Could not start PDF viewer server: {err}"))?;
            let port = listener
                .local_addr()
                .map_err(|err| format!("Could not resolve PDF viewer port: {err}"))?
                .port();
            let token = Uuid::new_v4().simple().to_string();
            let index_url = format!("http://127.0.0.1:{port}/v/{token}/index.html");
            Ok(Self {
                index_url,
                listener,
                token,
            })
        }

        pub(crate) async fn serve(self, cancel: CancellationToken) {
            // Offload first-use zstd decompression (~2 MiB) off Tokio async worker threads.
            let Ok(assets) = tokio::task::spawn_blocking(embedded_assets).await else {
                return;
            };
            let prefix = Arc::<str>::from(format!("/v/{}/", self.token));
            loop {
                let accepted = tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = self.listener.accept() => res,
                };
                let Ok((stream, _peer)) = accepted else {
                    // Avoid a 100% CPU spin on transient EMFILE/ENFILE exhaustion.
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                    }
                };
                let assets = assets.clone();
                let prefix = prefix.clone();
                let conn_cancel = cancel.clone();
                tokio::spawn(async move {
                    let _ = tokio::select! {
                        _ = conn_cancel.cancelled() => Ok(()),
                        res = tokio::time::timeout(
                            REQUEST_TIMEOUT,
                            handle_connection(stream, &prefix, &assets),
                        ) => res.unwrap_or(Ok(())),
                    };
                });
            }
        }
    }

    async fn handle_connection(
        mut stream: TcpStream,
        prefix: &str,
        assets: &EmbeddedAssets,
    ) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0_u8; 1024];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() >= MAX_REQUEST_HEAD_BYTES {
                return write_response(
                    &mut stream,
                    "431 Request Header Fields Too Large",
                    "text/plain; charset=utf-8",
                    b"Header too large",
                    false,
                )
                .await;
            }
        }

        let Ok(head) = std::str::from_utf8(&buf) else {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Bad request",
                false,
            )
            .await;
        };
        let Some(request_line) = head.lines().next() else {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Bad request",
                false,
            )
            .await;
        };
        let mut parts = request_line.split_whitespace();
        let Some(method) = parts.next() else {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Bad request",
                false,
            )
            .await;
        };
        let Some(raw_target) = parts.next() else {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Bad request",
                false,
            )
            .await;
        };

        if method != "GET" && method != "HEAD" {
            return write_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                b"Method not allowed",
                false,
            )
            .await;
        }

        let path = raw_target.split('?').next().unwrap_or("");
        let Some(asset_name) = path.strip_prefix(prefix) else {
            return write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not found",
                method == "HEAD",
            )
            .await;
        };

        let Some((content_type, body)) = (match asset_name {
            "index.html" => Some(("text/html; charset=utf-8", assets.index_html.as_slice())),
            "viewer.js" => Some((
                "text/javascript; charset=utf-8",
                assets.viewer_js.as_slice(),
            )),
            "pdf.worker.mjs" => Some((
                "text/javascript; charset=utf-8",
                assets.worker_mjs.as_slice(),
            )),
            "viewer.css" => Some(("text/css; charset=utf-8", assets.viewer_css.as_slice())),
            _ => None,
        }) else {
            return write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not found",
                method == "HEAD",
            )
            .await;
        };

        write_response(&mut stream, "200 OK", content_type, body, method == "HEAD").await
    }

    async fn write_response(
        stream: &mut TcpStream,
        status: &str,
        content_type: &str,
        body: &[u8],
        head_only: bool,
    ) -> std::io::Result<()> {
        let header = format!(
            concat!(
                "HTTP/1.1 {status}\r\n",
                "Content-Type: {content_type}\r\n",
                "Content-Length: {len}\r\n",
                "Content-Security-Policy: {csp}\r\n",
                "X-Content-Type-Options: nosniff\r\n",
                "Referrer-Policy: no-referrer\r\n",
                "Cache-Control: no-store\r\n",
                "Connection: close\r\n\r\n",
            ),
            status = status,
            content_type = content_type,
            len = body.len(),
            csp = PDF_VIEWER_CSP,
        );
        stream.write_all(header.as_bytes()).await?;
        if !head_only {
            stream.write_all(body).await?;
        }
        stream.shutdown().await
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn loopback_server_enforces_token_csp_and_clean_shutdown() {
            let server = LoopbackServer::bind().await.unwrap();
            let url = server.index_url.clone();
            let cancel = CancellationToken::new();
            let handle = tokio::spawn(server.serve(cancel.clone()));

            let parsed = url::Url::parse(&url).unwrap();
            let port = parsed.port().unwrap();
            let token_path = parsed.path().to_owned();

            let client = reqwest::Client::new();

            let ok = client.get(&url).send().await.unwrap();
            assert_eq!(ok.status(), reqwest::StatusCode::OK);
            let csp = ok
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            assert!(csp.contains("default-src 'none'"));
            assert!(csp.contains("connect-src 'none'"));
            assert!(csp.contains("worker-src 'self'"));
            assert!(csp.contains("object-src 'none'"));
            assert!(!csp.contains("wasm-unsafe-eval"));
            let html = ok.text().await.unwrap();
            assert!(html.contains("./viewer.js"));

            let worker_url = url.replace("index.html", "pdf.worker.mjs");
            let worker = client.get(&worker_url).send().await.unwrap();
            assert_eq!(worker.status(), reqwest::StatusCode::OK);
            assert_eq!(
                worker.headers().get("content-type").unwrap(),
                "text/javascript; charset=utf-8"
            );
            assert!(worker.bytes().await.unwrap().len() > 10_000);

            let bad_token = client
                .get(format!("http://127.0.0.1:{port}/v/wrongtoken/index.html"))
                .send()
                .await
                .unwrap();
            assert_eq!(bad_token.status(), reqwest::StatusCode::NOT_FOUND);

            let traversal = client
                .get(format!(
                    "http://127.0.0.1:{port}{}",
                    token_path.replace("index.html", "../etc/passwd")
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(traversal.status(), reqwest::StatusCode::NOT_FOUND);

            let post = client.post(&url).send().await.unwrap();
            assert_eq!(post.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);

            cancel.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(2), handle)
                .await
                .expect("server stopped promptly")
                .unwrap();
        }
    }
}

#[cfg(feature = "pdf-viewer-assets")]
pub(super) use server::LoopbackServer;
