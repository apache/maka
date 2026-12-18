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

use super::{Tab, TabConnection, check_input, failed};
use maka_agent_facts::{language::Language, tools::ToolError};
use serde_json::{Value, json};
use std::time::Duration;

// This private realm only executes this fixed metadata getter. It is never a
// target for caller expressions or the locator/clipboard injected utilities.
const ORIGIN_WORLD: &str = "maka-browser-origin-metadata";
const CONTEXT_DEADLINE: Duration = Duration::from_secs(10);
const ORIGIN_GETTER: &str = r#"(() => {
    const prototype = Object.getOwnPropertyDescriptor(Window.prototype, 'origin');
    const own = Object.getOwnPropertyDescriptor(globalThis, 'origin');
    const getter = typeof prototype?.get === 'function' ? prototype.get : own?.get;
    if (typeof getter !== 'function') throw new Error('extension Window.origin getter unavailable');
    return Reflect.apply(getter, globalThis, []);
})()"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocumentIdentity {
    frame: String,
    loader: String,
    url: String,
}
impl DocumentIdentity {
    pub(super) fn frame_id(&self) -> &str {
        &self.frame
    }
    pub(super) fn loader_id(&self) -> &str {
        &self.loader
    }
    pub(super) fn url(&self) -> &str {
        &self.url
    }
    pub(super) fn frame_token(&self) -> String {
        format!("{}:{}", self.frame_id(), self.loader_id())
    }

    fn from_tree(tree: &Value) -> Result<Self, ToolError> {
        let frame = &tree["frameTree"]["frame"];
        let field = |name: &str| {
            frame[name]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| failed(format!("browser origin metadata lacks {name}")))
        };
        if frame.get("parentId").is_some() {
            return Err(failed(
                "browser origin metadata did not identify the main frame",
            ));
        }
        let mut url = field("url")?;
        if let Some(fragment) = frame.get("urlFragment") {
            let fragment = fragment
                .as_str()
                .ok_or_else(|| failed("browser origin metadata has an invalid URL fragment"))?;
            if !fragment.is_empty() && !fragment.starts_with('#') {
                return Err(failed(
                    "browser origin metadata has an invalid URL fragment",
                ));
            }
            url.push_str(fragment);
        }
        Ok(Self {
            frame: field("id")?,
            loader: field("loaderId")?,
            url,
        })
    }
}

pub(super) struct NavigationAdmission {
    url: String,
    source: DocumentIdentity,
}
impl NavigationAdmission {
    pub(super) fn new(url: &str, source: DocumentIdentity) -> Self {
        Self {
            url: url.to_owned(),
            source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocumentOrigin {
    document: crate::BrowserDocument,
    identity: DocumentIdentity,
    origin: crate::BrowserAttachmentOrigin,
    context: String,
}
impl DocumentOrigin {
    pub(super) fn document_identity(&self) -> &DocumentIdentity {
        &self.identity
    }

    pub(super) fn access(&self) -> crate::BrowserAccess {
        crate::BrowserAccess::ReadDocument {
            document: self.document.clone(),
            origin: self.origin.clone(),
        }
    }
    pub(super) fn origin(&self) -> crate::BrowserAttachmentOrigin {
        self.origin.clone()
    }
    pub(super) async fn check_cdp_current(
        &self,
        cdp: &super::Cdp,
        current: &crate::BrowserDocument,
    ) -> Result<(), ToolError> {
        if current != &self.document || document_identity(cdp).await? != self.identity {
            return Err(failed(
                "document changed during browser origin authorization; retry the operation",
            ));
        }
        Ok(())
    }

    pub(super) async fn check_current(&self, tab: &mut Tab) -> Result<(), ToolError> {
        self.check_cdp_current(
            tab.connection
                .as_ref()
                .map(TabConnection::socket)
                .ok_or_else(|| failed("tab connection unavailable"))?,
            &tab.document(),
        )
        .await
    }
}

fn serialized_origin(value: &Value) -> Result<crate::BrowserAttachmentOrigin, ToolError> {
    if value.get("exceptionDetails").is_some() {
        return Err(failed("fixed browser origin getter did not complete"));
    }
    let raw = value["result"]["value"]
        .as_str()
        .ok_or_else(|| failed("fixed browser origin getter returned no string"))?;
    if raw == "null" {
        return Ok(crate::BrowserAttachmentOrigin::Opaque);
    }
    let url = reqwest::Url::parse(raw)
        .map_err(|_| failed("browser origin getter returned an unsupported origin"))?;
    if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != raw {
        return Err(failed(
            "browser origin getter returned an unsupported origin",
        ));
    }
    Ok(crate::BrowserAttachmentOrigin::Site(raw.to_owned()))
}

fn is_chrome_error_url(url: &str) -> bool {
    url.starts_with("chrome-error://")
}

fn strip_empty_fragment(url: &str) -> &str {
    url.strip_suffix('#').unwrap_or(url)
}

fn urls_match_document(frame_url: &str, tab_url: &str) -> bool {
    strip_empty_fragment(frame_url) == strip_empty_fragment(tab_url)
}

/// Resolve the same fixed origin getter using an existing owned CDP route.
/// The caller admits metadata first and supplies freshly observed tab metadata;
/// this function grants no authority and cannot run caller-provided expressions.
pub(super) async fn resolve_document_origin(
    cdp: &super::Cdp,
    document: crate::BrowserDocument,
    previous: Option<&DocumentOrigin>,
) -> Result<DocumentOrigin, ToolError> {
    let before = document_identity(cdp).await?;
    if is_chrome_error_url(before.url()) {
        // Chrome keeps the failed navigation URL in chrome.tabs while the frame
        // commits an opaque chrome-error:// document. Admit it as Opaque so the
        // agent can observe the error page or navigate away without deadlocking.
        return Ok(DocumentOrigin {
            document,
            identity: before,
            origin: crate::BrowserAttachmentOrigin::Opaque,
            context: String::new(),
        });
    }
    if !urls_match_document(before.url(), &document.url) {
        return Err(failed(format!(
            "browser tab metadata ({}) and current document ({}) differ; retry the operation",
            document.url,
            before.url()
        )));
    }
    let reusable = previous
        .filter(|proof| {
            !proof.context.is_empty() && proof.document == document && proof.identity == before
        })
        .map(|proof| proof.context.clone());
    let context = match reusable {
        Some(context) => context,
        None => {
            let name = format!("{ORIGIN_WORLD}-{}", uuid::Uuid::new_v4());
            let mut events = cdp.connection.subscribe();
            cdp.request_in(None, "Runtime.enable", json!({})).await?;
            let world = cdp
                .request_in(
                    None,
                    "Page.createIsolatedWorld",
                    json!({
                        "frameId": before.frame, "worldName": name,
                        "grantUniveralAccess": false,
                    }),
                )
                .await?;
            let id = world["executionContextId"]
                .as_u64()
                .ok_or_else(|| failed("browser origin isolated context was not returned"))?;
            let deadline = tokio::time::Instant::now() + CONTEXT_DEADLINE;
            loop {
                let event = tokio::time::timeout_at(deadline, events.recv())
                    .await
                    .map_err(|_| failed("browser origin context identity was not observed"))?
                    .ok_or_else(|| failed("browser origin context event stream ended"))?;
                if event.session_id.is_some() || event.method != "Runtime.executionContextCreated" {
                    continue;
                }
                let candidate = &event.params["context"];
                if candidate["id"].as_u64() != Some(id) {
                    continue;
                }
                if candidate["name"].as_str() != Some(name.as_str())
                    || candidate["auxData"]["frameId"].as_str() != Some(before.frame.as_str())
                    || candidate["auxData"]["isDefault"] != false
                {
                    return Err(failed(
                        "browser origin context does not belong to the selected isolated main frame",
                    ));
                }
                break candidate["uniqueId"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| failed("browser origin context lacks its unique identity"))?
                    .to_owned();
            }
        }
    };
    if document_identity(cdp).await? != before {
        return Err(failed(
            "document changed while creating the browser origin context",
        ));
    }
    let result = cdp
        .observe_in(
            None,
            "Runtime.evaluate",
            json!({
                "uniqueContextId": context, "expression": ORIGIN_GETTER, "returnByValue": true,
            }),
        )
        .await?;
    let after = document_identity(cdp).await?;
    if before != after {
        return Err(failed(
            "document changed during fixed browser origin observation",
        ));
    }
    let proof = DocumentOrigin {
        document,
        identity: before,
        origin: serialized_origin(&result)?,
        context,
    };
    Ok(proof)
}

async fn document_identity(cdp: &super::Cdp) -> Result<DocumentIdentity, ToolError> {
    DocumentIdentity::from_tree(&cdp.request_in(None, "Page.getFrameTree", json!({})).await?)
}

impl Tab {
    pub(super) async fn document_identity(&mut self) -> Result<DocumentIdentity, ToolError> {
        DocumentIdentity::from_tree(&self.request("Page.getFrameTree", json!({})).await?)
    }

    pub(super) async fn check_navigation(&mut self, url: &str) -> Result<(), ToolError> {
        let admission = self
            .navigation_admission
            .take()
            .ok_or_else(|| failed("browser navigation lacks current destination admission"))?;
        if admission.url != url || self.document_identity().await? != admission.source {
            return Err(failed(
                "document changed before navigation dispatch; retry the operation",
            ));
        }
        Ok(())
    }

    pub(super) async fn document_origin(&mut self) -> Result<DocumentOrigin, ToolError> {
        let document = self.document();
        let proof = resolve_document_origin(
            self.connection
                .as_ref()
                .map(TabConnection::socket)
                .ok_or_else(|| failed("tab connection unavailable"))?,
            document.clone(),
            self.origin_proof.as_ref(),
        )
        .await?;
        if self.document() != document {
            return Err(failed(
                "document changed during fixed browser origin observation",
            ));
        }
        self.origin_proof = Some(proof.clone());
        Ok(proof)
    }

    pub(super) async fn prepare_origin_transport(
        &mut self,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        self.prepare_metadata(invocation, cancellation, language)
            .await
    }

    /// Open only the existing transport and fixed metadata path. Content hooks,
    /// focus emulation, headers, overlays and descendant attachment stay out.
    pub(super) async fn prepare_metadata(
        &mut self,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        self.prepare_metadata_with_budget(invocation, cancellation, language, &mut None)
            .await
    }

    pub(super) async fn prepare_metadata_with_budget(
        &mut self,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
        budget: &mut Option<super::ReadBudget>,
    ) -> Result<(), ToolError> {
        super::read_step(
            budget,
            cancellation,
            self.refresh_info(super::BrowserCall::new(invocation, cancellation, language)),
        )
        .await?;
        let document = self.document();
        invocation
            .authorize_browser(
                crate::BrowserAccess::Metadata {
                    document: document.clone(),
                },
                cancellation,
            )
            .await?;
        super::read_step(
            budget,
            cancellation,
            self.refresh_info(super::BrowserCall::new(invocation, cancellation, language)),
        )
        .await?;
        if self.document() != document {
            return Err(failed("document changed during browser metadata admission"));
        }
        check_input(cancellation)?;
        super::read_step(budget, cancellation, self.connect_metadata()).await?;
        check_input(cancellation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_error_url_is_recognized_separately_from_regular_urls() {
        assert!(is_chrome_error_url("chrome-error://chromewebdata/"));
        assert!(!is_chrome_error_url("https://releases.apache.org/auth"));
        assert!(!is_chrome_error_url("about:blank"));
    }

    #[test]
    fn url_match_ignores_trailing_empty_fragment_only() {
        assert!(urls_match_document(
            "https://example.com/page",
            "https://example.com/page#"
        ));
        assert!(urls_match_document(
            "https://example.com/page#",
            "https://example.com/page"
        ));
        assert!(!urls_match_document(
            "https://example.com/page#a",
            "https://example.com/page#b"
        ));
        assert!(!urls_match_document(
            "https://example.com/a",
            "https://example.com/b"
        ));
    }

    #[tokio::test]
    async fn resolve_document_origin_admits_chrome_error_page_as_opaque_and_reports_url_diff() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        async fn serve_frame_url(frame_url: &'static str) -> (String, tokio::task::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req["id"].as_u64().unwrap();
                    let method = req["method"].as_str().unwrap();
                    assert_eq!(method, "Page.getFrameTree");
                    let reply = json!({
                        "id": id,
                        "result": {
                            "frameTree": {
                                "frame": {
                                    "id": "main",
                                    "loaderId": "loader-1",
                                    "url": frame_url
                                }
                            }
                        }
                    });
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            });
            (format!("ws://{addr}"), handle)
        }

        let doc = |url: &str| crate::BrowserDocument {
            browser_id: "chrome".into(),
            generation: "gen-1".into(),
            tab_id: "tab-1".into(),
            url: url.into(),
        };

        async fn connect_cdp(ws_url: &str) -> super::super::Cdp {
            let conn = cua_driver_core::browser::cdp_ws::CdpConnection::connect_bounded(
                ws_url,
                usize::MAX,
            )
            .await
            .unwrap();
            super::super::Cdp {
                connection: std::sync::Arc::new(conn),
                dialogs: None,
            }
        }

        let (ws_url, server) = serve_frame_url("chrome-error://chromewebdata/").await;
        let cdp = connect_cdp(&ws_url).await;
        let proof = resolve_document_origin(
            &cdp,
            doc("https://releases.apache.org/auth?state=abc&code=xyz"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(proof.origin(), crate::BrowserAttachmentOrigin::Opaque);
        assert_eq!(
            proof.document_identity().url(),
            "chrome-error://chromewebdata/"
        );
        drop(cdp);
        server.abort();

        let (ws_url, server) = serve_frame_url("https://other.example/next").await;
        let cdp = connect_cdp(&ws_url).await;
        let err = resolve_document_origin(&cdp, doc("https://releases.apache.org/auth"), None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("https://releases.apache.org/auth"), "{err}");
        assert!(err.contains("https://other.example/next"), "{err}");
        drop(cdp);
        server.abort();
    }
}
