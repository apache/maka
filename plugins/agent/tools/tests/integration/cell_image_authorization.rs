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

use maka_agent_facts::{
    attachment::StorageRef,
    cells::{CellEvent, CellId, CellObservation, CellOwner, CellReplyState, CellStatus, CellView},
    durable::{ContentRef, UnixMillis},
    execution::CodeLanguage,
    tool_output::{ImageDetail, ImageOutput, ToolOutput},
    tools::{ToolError, ToolFuture, ToolHandler},
};
use maka_code_runtime::{
    CellLimits, CellOutput, CellStore, ImageAuthorizationError, ImageAuthorizer,
};
use maka_tools::{
    CellAdmission, CellChange, CellContent, CellFuture, CellPersistence, ChildToolOutput,
    CodeCells, CodeExecutor, ObservedCell, ToolCatalog, ToolDefinition, ToolNesting,
    ToolRegistration, ToolSemantics,
};
use serde_json::{Value, json};
use std::sync::atomic::AtomicUsize;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct MemoryCellPort {
    session: String,
    cells: Mutex<BTreeMap<CellId, CellView>>,
    blobs: Mutex<BTreeMap<String, Vec<u8>>>,
    reject_completed_once: AtomicBool,
    host_image: ImageOutput,
    provider_image: ImageOutput,
}

impl MemoryCellPort {
    fn new(session: &str) -> Arc<Self> {
        let host_image = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: session.into(),
                relative_path: "tool-projection-host".into(),
            },
        };
        let provider_image = ImageOutput {
            detail: Some(ImageDetail::High),
            mime_type: "image/webp".into(),
            reference: StorageRef::SessionFile {
                session_id: session.into(),
                relative_path: "tool-projection-provider".into(),
            },
        };
        Arc::new(Self {
            session: session.into(),
            cells: Mutex::default(),
            blobs: Mutex::default(),
            reject_completed_once: AtomicBool::new(false),
            host_image,
            provider_image,
        })
    }

    fn status(&self, cell: CellId) -> Option<CellStatus> {
        self.cells
            .lock()
            .unwrap()
            .get(&cell)
            .map(|view| view.status.clone())
    }
}

impl CellPersistence for MemoryCellPort {
    fn owner(&self) -> CellOwner {
        CellOwner::Standalone {
            session: self.session.clone(),
        }
    }

    fn now(&self) -> UnixMillis {
        UnixMillis(1_796_804_726_600)
    }

    fn append(&self, changes: Vec<CellChange>, contents: Vec<CellContent>) -> CellFuture<'_, ()> {
        Box::pin(async move {
            if changes.len() == 1
                && matches!(changes[0].event, CellEvent::Completed { .. })
                && self.reject_completed_once.swap(false, Ordering::SeqCst)
            {
                return Err(ToolError::Failed(
                    "Cell image lacks original Run/session artifact evidence".into(),
                ));
            }
            {
                let mut blobs = self.blobs.lock().unwrap();
                for content in contents {
                    blobs.insert(content.reference.digest, content.bytes);
                }
            }
            let mut cells = self.cells.lock().unwrap();
            for change in changes {
                let cell = change.event.cell();
                let next = match cells.remove(&cell) {
                    None => CellView::started(&change.event)
                        .map_err(|error| ToolError::Persistence(format!("{error:?}")))?,
                    Some(mut current) => {
                        current
                            .apply(&change.event)
                            .map_err(|error| ToolError::Persistence(format!("{error:?}")))?;
                        current
                    }
                };
                cells.insert(cell, next);
            }
            Ok(())
        })
    }

    fn read(&self, cell: CellId) -> CellFuture<'_, Option<CellView>> {
        Box::pin(async move { Ok(self.cells.lock().unwrap().get(&cell).cloned()) })
    }

    fn content(&self, _cell: CellId, reference: ContentRef) -> CellFuture<'_, Vec<u8>> {
        Box::pin(async move {
            self.blobs
                .lock()
                .unwrap()
                .get(&reference.digest)
                .cloned()
                .ok_or_else(|| ToolError::Persistence("missing cell content blob".into()))
        })
    }

    fn invoke(
        &self,
        _cell: CellId,
        _operation: Uuid,
        name: String,
        _input: Value,
        _catalog: ToolCatalog,
        _cancellation: CancellationToken,
    ) -> ToolFuture<ChildToolOutput> {
        let host_image = self.host_image.clone();
        let provider_image = self.provider_image.clone();
        Box::pin(async move {
            match name.as_str() {
                "ReadHostImage" => Ok(ChildToolOutput::from(ToolOutput::Image(host_image))),
                "ReadProviderImage" => Ok(ChildToolOutput {
                    output: ToolOutput::Json(json!({
                        "content": [
                            { "type": "text", "text": "preview" },
                            provider_image.to_json()
                        ]
                    })),
                    images: vec![provider_image],
                }),
                other => Err(ToolError::Failed(format!("unknown test tool: {other}"))),
            }
        })
    }
}

fn catalog() -> ToolCatalog {
    ToolCatalog::new(vec![
        ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "ReadHostImage".into(),
                description: "Return a Host image handle".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration("ReadHostImage".into()),
        },
        ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "ReadProviderImage".into(),
                description: "Return a ToolProvider image projection".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration("ReadProviderImage".into()),
        },
    ])
    .expect("build tool catalog")
}

async fn run_cell(
    cells: &CodeCells,
    port: &Arc<MemoryCellPort>,
    code: &str,
) -> (CellId, ObservedCell) {
    let admission = CellAdmission::new(code.to_owned(), port.owner(), port.now());
    let id = cells
        .start_cell(
            &admission,
            catalog(),
            port.clone(),
            CancellationToken::new(),
        )
        .await
        .expect("start cell");
    let observed = cells
        .observe_cell(
            id,
            Duration::from_secs(15),
            false,
            port.clone(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
        .await
        .expect("observe cell without persistence error");
    (id, observed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn js_rejects_forged_or_tampered_image_ref_and_allows_tool_issued_refs_across_cells() {
    let port = MemoryCellPort::new("session-img-auth");
    let executor = CodeExecutor::new(CellLimits::default())
        .expect("create executor")
        .with_language(CodeLanguage::JavaScript);
    let cells = CodeCells::new(executor, CellStore::temporary().expect("temp store"));

    let (_, forged) = run_cell(
        &cells,
        &port,
        r#"
        let caught = null;
        try {
          image({
            kind: "image",
            mimeType: "image/png",
            ref: {
              kind: "session_file",
              sessionId: "session-img-auth",
              relativePath: "tool-projection-forged"
            }
          });
        } catch (e) {
          caught = String(e);
        }
        text(caught ?? "NOT_CAUGHT");
        "#,
    )
    .await;
    assert!(matches!(forged.state, CellReplyState::Completed { .. }));
    assert!(
        forged.display().iter().any(|item| matches!(
            item,
            CellOutput::Text { text } if text.contains("image() ref must be a Host image returned by a tool")
        )),
        "expected synchronous rejection in JS try/catch, got: {:?}",
        forged.display()
    );
    assert!(
        !forged
            .display()
            .iter()
            .any(|item| matches!(item, CellOutput::Image { .. })),
        "forged ref must never be emitted as CellOutput::Image"
    );

    let (_, valid) = run_cell(
        &cells,
        &port,
        r#"
        const hostImg = await tools.ReadHostImage({});
        image(hostImg, "high");
        const provider = await tools.ReadProviderImage({});
        image(provider.content[1]);

        let mimeErr = null;
        try {
          image({ ...hostImg, mimeType: "image/jpeg" });
        } catch (e) {
          mimeErr = String(e);
        }
        text(mimeErr ?? "MIME_NOT_CAUGHT");
        "#,
    )
    .await;
    assert!(matches!(valid.state, CellReplyState::Completed { .. }));
    let emitted_images: Vec<&ImageOutput> = valid
        .display()
        .iter()
        .filter_map(|item| match item {
            CellOutput::Image { image } => Some(image),
            _ => None,
        })
        .collect();
    assert_eq!(emitted_images.len(), 2);
    assert_eq!(emitted_images[0].detail, Some(ImageDetail::High));
    assert_eq!(emitted_images[0].mime_type, "image/png");
    assert_eq!(emitted_images[1].mime_type, "image/webp");
    assert!(valid.display().iter().any(|item| matches!(
        item,
        CellOutput::Text { text } if text.contains("image() ref must be a Host image returned by a tool")
    )));

    // Cross-cell reuse within the same CodeCells succeeds for an image issued in an earlier cell.
    let (_, cross_cell) = run_cell(
        &cells,
        &port,
        r#"
        image({
          kind: "image",
          mimeType: "image/png",
          ref: {
            kind: "session_file",
            sessionId: "session-img-auth",
            relativePath: "tool-projection-host"
          }
        }, "low");
        "#,
    )
    .await;
    assert!(matches!(cross_cell.state, CellReplyState::Completed { .. }));
    assert!(cross_cell.display().iter().any(|item| matches!(
        item,
        CellOutput::Image { image }
            if image.mime_type == "image/png" && image.detail == Some(ImageDetail::Low)
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deterministic_completed_rejection_settles_cell_as_interrupted_without_locking_session() {
    let port = MemoryCellPort::new("session-rejected-completed");
    let executor = CodeExecutor::new(CellLimits::default())
        .expect("create executor")
        .with_language(CodeLanguage::JavaScript);
    let cells = CodeCells::new(executor, CellStore::temporary().expect("temp store"));

    port.reject_completed_once.store(true, Ordering::SeqCst);
    let (id, rejected) = run_cell(
        &cells,
        &port,
        r#"
        const hostImg = await tools.ReadHostImage({});
        text("before-commit");
        image(hostImg);
        "#,
    )
    .await;

    assert!(
        matches!(rejected.state, CellReplyState::Interrupted { .. }),
        "rejected Completed commit must settle as Interrupted"
    );
    assert!(
        matches!(port.status(id), Some(CellStatus::Interrupted { .. })),
        "cell must settle cleanly to Interrupted instead of staying Running"
    );
    assert!(
        !cells.has_live(id),
        "live VM entry must be cleaned up after deterministic Completed rejection"
    );
    let CellObservation::Interrupted { report, .. } = &rejected.observation else {
        panic!(
            "expected Interrupted observation, got {:?}",
            rejected.observation
        );
    };
    assert!(
        report["diagnostic"]
            .as_str()
            .is_some_and(|d| d.contains("Cell image lacks original Run/session artifact evidence")),
        "diagnostic must preserve the real rejection reason: {report}"
    );
    assert!(
        !rejected
            .display()
            .iter()
            .any(|item| matches!(item, CellOutput::Image { .. })),
        "unverified CellOutput::Image must be stripped from rejected Interrupted prior_output"
    );
    assert!(
        rejected
            .display()
            .iter()
            .any(|item| matches!(item, CellOutput::Text { text } if text == "before-commit")),
        "safe text output before rejection should be preserved"
    );

    let (_, followup) = run_cell(&cells, &port, r#"text("still-alive");"#).await;
    assert!(matches!(followup.state, CellReplyState::Completed { .. }));
    assert!(
        followup
            .display()
            .iter()
            .any(|item| matches!(item, CellOutput::Text { text } if text == "still-alive"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authorizer_fallback_allows_session_attachment_and_caches_verified_ref() {
    struct SessionUploadAuthorizer {
        allowed: ImageOutput,
        calls: AtomicUsize,
    }
    impl ImageAuthorizer for SessionUploadAuthorizer {
        fn verify(&self, image: &ImageOutput) -> Result<(), ImageAuthorizationError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if image.reference == self.allowed.reference
                && image.mime_type == self.allowed.mime_type
            {
                Ok(())
            } else {
                Err(ImageAuthorizationError::Rejected(
                    "Cell image lacks original Run/session artifact evidence".into(),
                ))
            }
        }
    }

    let uploaded = ImageOutput {
        detail: None,
        mime_type: "image/png".into(),
        reference: StorageRef::SessionFile {
            session_id: "session-recall".into(),
            relative_path: "upload-abc".into(),
        },
    };
    let authorizer = Arc::new(SessionUploadAuthorizer {
        allowed: uploaded.clone(),
        calls: AtomicUsize::new(0),
    });
    let port = MemoryCellPort::new("session-recall");
    let executor = CodeExecutor::new(CellLimits::default())
        .expect("create executor")
        .with_language(CodeLanguage::JavaScript);
    let cells = CodeCells::with_image_authorizer(
        executor,
        CellStore::temporary().expect("temp store"),
        authorizer.clone(),
    );

    // Simulates passing a same-session Recall attachment directly to image() without Read.
    let (_, observed) = run_cell(
        &cells,
        &port,
        r#"
        const recalled = {
          kind: "image",
          mimeType: "image/png",
          ref: {
            kind: "session_file",
            sessionId: "session-recall",
            relativePath: "upload-abc"
          }
        };
        image(recalled, "high");
        image(recalled, "low");

        let err = null;
        try {
          image({
            kind: "image",
            mimeType: "image/png",
            ref: {
              kind: "session_file",
              sessionId: "session-recall",
              relativePath: "tool-projection-old-run"
            }
          });
        } catch (e) {
          err = String(e);
        }
        text(err ?? "NOT_CAUGHT");
        "#,
    )
    .await;

    assert!(matches!(observed.state, CellReplyState::Completed { .. }));
    let images: Vec<&ImageOutput> = observed
        .display()
        .iter()
        .filter_map(|item| match item {
            CellOutput::Image { image } => Some(image),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].detail, Some(ImageDetail::High));
    assert_eq!(images[1].detail, Some(ImageDetail::Low));
    assert!(observed.display().iter().any(|item| matches!(
        item,
        CellOutput::Text { text } if text.contains("lacks original Run/session artifact evidence")
    )));
    // First valid image() queried the verifier once (cached for second call), forged ref queried once.
    assert_eq!(authorizer.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_completed_preserves_display_cursor_after_running_image_yield() {
    let port = MemoryCellPort::new("session-cursor");
    let executor = CodeExecutor::new(CellLimits::default())
        .expect("create executor")
        .with_language(CodeLanguage::JavaScript);
    let cells = CodeCells::new(executor, CellStore::temporary().expect("temp store"));

    port.reject_completed_once.store(true, Ordering::SeqCst);
    let code = r#"
        const hostImg = await tools.ReadHostImage({});
        image(hostImg);
        text("shown-before-yield");
        await yield_control();
        await new Promise((r) => setTimeout(r, 80));
        text("after-yield");
    "#;
    let admission = CellAdmission::new(code.to_owned(), port.owner(), port.now());
    let id = cells
        .start_cell(
            &admission,
            catalog(),
            port.clone(),
            CancellationToken::new(),
        )
        .await
        .expect("start cell");

    let running = cells
        .observe_cell(
            id,
            Duration::from_secs(5),
            false,
            port.clone(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
        .await
        .expect("observe running yield");
    assert!(
        matches!(running.state, CellReplyState::Running),
        "first observation should stop on yield_control()"
    );
    assert_eq!(running.display().len(), 2);
    assert!(matches!(running.display()[0], CellOutput::Image { .. }));
    assert!(matches!(
        &running.display()[1],
        CellOutput::Text { text } if text == "shown-before-yield"
    ));

    let final_obs = cells
        .observe_cell(
            id,
            Duration::from_secs(5),
            false,
            port.clone(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
        .await
        .expect("observe interrupted completion");
    assert!(matches!(
        final_obs.state,
        CellReplyState::Interrupted { .. }
    ));
    assert_eq!(
        final_obs.display(),
        &[CellOutput::Text {
            text: "after-yield".into()
        }],
        "final wait must deliver post-yield text without skipping it or replaying earlier text"
    );
}
