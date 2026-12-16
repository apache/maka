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

use super::*;

const CLIPBOARD: &str = include_str!("clipboard.js");

impl Tab {
    pub(super) async fn clipboard_script(
        &self,
        selected: &Selected,
        request: Value,
        prepared: Option<&str>,
        resources: &Resources,
        cancellation: &CancellationToken,
    ) -> Result<Value, ToolError> {
        let prepared = prepared
            .map(|object| json!({"objectId":object}))
            .unwrap_or_else(|| json!({"value":null}));
        if !self.frame_scopes_current(&selected.used).await? {
            return Err(failed("frame changed before clipboard effect"));
        }
        check_input(cancellation)?;
        resources
            .mutated
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let reply = self
            .frame_request(
                selected.frame.session.as_deref(),
                "Runtime.callFunctionOn",
                json!({
                    "objectId":selected.object,"functionDeclaration":CLIPBOARD,
                    "arguments":[{"objectId":selected.object},{"value":request},prepared],
                    "awaitPromise":true,"returnByValue":false,"objectGroup":resources.group,
                }),
            )
            .await?;
        cdp_value(reply)
    }

    pub(super) async fn apply_clipboard_shortcut(
        &self,
        selected: &Selected,
        operation: shortcut::ClipboardShortcut,
        current_active: bool,
        items: &mut Vec<ClipboardItem>,
        resources: &Resources,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        match operation {
            shortcut::ClipboardShortcut::Paste { plain_text_only } => {
                if items.is_empty() {
                    return Err(failed("Browser Use virtual clipboard has no data to paste"));
                }
                self.clipboard_script(
                    selected,
                    json!({"kind":"paste","items":&*items,"plainTextOnly":plain_text_only,"currentActiveElement":current_active}),
                    None,
                    resources,cancellation,
                )
                .await?;
            }
            shortcut::ClipboardShortcut::Copy | shortcut::ClipboardShortcut::Cut => {
                let cut = matches!(operation, shortcut::ClipboardShortcut::Cut);
                let prepared = self
                    .clipboard_script(
                        selected,
                        json!({"kind":if cut {"cut"}else{"copy"},"currentActiveElement":current_active}),
                        None,
                        resources,cancellation,
                    )
                    .await?;
                let object = prepared["objectId"]
                    .as_str()
                    .ok_or_else(|| failed("virtual clipboard preparation is unavailable"))?;
                let reply = self.frame_observation(selected.frame.session.as_deref(),"Runtime.callFunctionOn",json!({
                    "objectId":object,"functionDeclaration":"function(){return {items:this.items??null,hasCut:!!this.cut};}",
                    "returnByValue":true,"objectGroup":resources.group,
                })).await?;
                let capture = cdp_value(reply)?["value"].clone();
                let replacement = capture["items"].clone();
                if !replacement.is_null() {
                    let replacement: ClipboardItems =
                        serde_json::from_value(replacement).map_err(failed)?;
                    check_cancelled(cancellation, true)?;
                    *items = replacement.into_vec();
                    if cut && capture["hasCut"] == true {
                        // The record belongs to this invocation's object group.
                        // Commit never re-resolves a selector or another target.
                        self.clipboard_script(
                            selected,
                            json!({"kind":"commitCut"}),
                            Some(object),
                            resources,
                            cancellation,
                        )
                        .await?;
                    }
                }
            }
            shortcut::ClipboardShortcut::Refuse => unreachable!("refused before clipboard access"),
        }
        Ok(())
    }
}

use crate::browser_clipboard::Store;
use std::sync::Arc;
pub(super) struct Backend {
    pub provider: Provider,
    pub generation: String,
    pub store: Arc<Store>,
}

impl Backend {
    pub fn new(provider: Provider, generation: String) -> Self {
        Self {
            provider,
            generation,
            store: Arc::default(),
        }
    }
}
