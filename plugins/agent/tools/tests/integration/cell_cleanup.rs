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
    cells::{CellEvent, CellId, CellOwner, CellStatus, CellView},
    durable::{ContentRef, UnixMillis},
    tool_output::ToolOutput,
    tools::{ToolError, ToolFuture, ToolHandler},
};
use maka_code_runtime::{CellLimits, CellStore};
use maka_tools::{
    CellAdmission, CellChange, CellContent, CellFuture, CellPersistence, ChildToolOutput,
    CodeCells, CodeExecutor, ToolCatalog, ToolDefinition, ToolNesting, ToolRegistration,
    ToolSemantics,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct TestCellPort {
    session: String,
    cells: Mutex<BTreeMap<CellId, CellView>>,
    blobs: Mutex<BTreeMap<String, Vec<u8>>>,
    vm_bound: Arc<Notify>,
    stuck_entered: Arc<Notify>,
    stuck_release: Mutex<Option<oneshot::Receiver<Result<ToolOutput, ToolError>>>>,
}

impl TestCellPort {
    fn new(
        session: &str,
        stuck_release: Option<oneshot::Receiver<Result<ToolOutput, ToolError>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            session: session.into(),
            cells: Mutex::default(),
            blobs: Mutex::default(),
            vm_bound: Arc::new(Notify::new()),
            stuck_entered: Arc::new(Notify::new()),
            stuck_release: Mutex::new(stuck_release),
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

impl CellPersistence for TestCellPort {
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
            {
                let mut blobs = self.blobs.lock().unwrap();
                for content in contents {
                    blobs.insert(content.reference.digest, content.bytes);
                }
            }
            let mut bound = false;
            {
                let mut cells = self.cells.lock().unwrap();
                for change in changes {
                    if matches!(change.event, CellEvent::VmBound { .. }) {
                        bound = true;
                    }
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
            }
            if bound {
                self.vm_bound.notify_waiters();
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
                .ok_or_else(|| ToolError::Persistence("missing cell blob".into()))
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
        if name == "StuckExternal" {
            let entered = self.stuck_entered.clone();
            let release = self.stuck_release.lock().unwrap().take();
            return Box::pin(async move {
                entered.notify_waiters();
                let rx = release.expect("stuck tool receiver");
                match rx.await {
                    Ok(Ok(output)) => Ok(output.into()),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(ToolError::Failed("stuck test sender dropped".into())),
                }
            });
        }
        Box::pin(async move { Err(ToolError::Failed(format!("unexpected tool {name}"))) })
    }
}

fn test_catalog() -> ToolCatalog {
    ToolCatalog::new(vec![ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: "StuckExternal".into(),
            description: "Test tool that ignores cancellation until released".into(),
            input_schema: json!({"type": "object", "properties": {}}),
            freeform: None,
            output_schema: None,
        },
        nesting: ToolNesting::Nestable,
        semantics: ToolSemantics::Parallel,
        handler: ToolHandler::Declaration("StuckExternal".into()),
    }])
    .expect("build tool catalog")
}

#[tokio::test]
async fn join_local_teardown_drains_active_js_cell_without_race() {
    let port = TestCellPort::new("cell-teardown-clean", None);
    let coordinator = CodeCells::new(
        CodeExecutor::new(CellLimits::default()).expect("js executor"),
        CellStore::temporary().expect("temporary cell store"),
    );
    let admission = CellAdmission::new(
        "await new Promise(resolve => setTimeout(resolve, 60000));".into(),
        port.owner(),
        port.now(),
    );
    let bound = port.vm_bound.notified();
    let id = coordinator
        .start_cell(
            &admission,
            test_catalog(),
            port.clone(),
            CancellationToken::new(),
        )
        .await
        .expect("start active JS cell");
    tokio::time::timeout(Duration::from_secs(10), bound)
        .await
        .expect("JS VM must bind before teardown");
    assert!(!coordinator.is_idle());

    tokio::time::timeout(Duration::from_secs(10), coordinator.join_local_teardown())
        .await
        .expect("local JS teardown must converge promptly");
    assert!(
        coordinator.is_idle(),
        "coordinator must be idle after local teardown"
    );
    assert!(
        matches!(port.status(id), Some(CellStatus::Interrupted { .. })),
        "cancelled JS cell must persist Interrupted status: {:?}",
        port.status(id)
    );
    coordinator.shutdown().await.expect("shutdown after idle");
}

#[tokio::test]
async fn join_local_teardown_never_blocks_on_stuck_nested_tool_and_wakes_on_late_completion() {
    let (release_tx, release_rx) = oneshot::channel();
    let port = TestCellPort::new("cell-teardown-stuck", Some(release_rx));
    let coordinator = CodeCells::new(
        CodeExecutor::new(CellLimits::default()).expect("js executor"),
        CellStore::temporary().expect("temporary cell store"),
    );
    let admission = CellAdmission::new(
        "await tools.StuckExternal({});".into(),
        port.owner(),
        port.now(),
    );
    let entered = port.stuck_entered.notified();
    let id = coordinator
        .start_cell(
            &admission,
            test_catalog(),
            port.clone(),
            CancellationToken::new(),
        )
        .await
        .expect("start JS cell with stuck nested tool");
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .expect("nested tool must enter before teardown");

    let mut changes = coordinator.physical_changes();
    tokio::time::timeout(Duration::from_secs(2), coordinator.join_local_teardown())
        .await
        .expect("join_local_teardown must not hang on a stuck external nested tool");
    assert!(coordinator.has_active_nested_tools());
    assert!(!coordinator.is_idle());
    changes.borrow_and_update();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), changes.changed())
            .await
            .is_err(),
        "physical_changes must stay quiet while stuck nested tool is active"
    );

    release_tx
        .send(Ok(ToolOutput::Text("late-return".into())))
        .expect("release stuck nested tool");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            changes.borrow_and_update();
            if coordinator.is_idle() {
                break;
            }
            changes
                .changed()
                .await
                .expect("physical_changes channel open");
        }
    })
    .await
    .expect("physical_changes must wake once stuck nested tool finishes");
    assert!(
        coordinator.is_idle(),
        "coordinator must be idle after late completion"
    );
    assert!(!coordinator.has_active_nested_tools());
    assert!(matches!(
        port.status(id),
        Some(CellStatus::Interrupted { .. })
    ));
    coordinator
        .shutdown()
        .await
        .expect("shutdown after late completion");
}
