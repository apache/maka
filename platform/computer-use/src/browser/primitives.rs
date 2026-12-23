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
use cua_driver_core::browser::cdp_ws::CdpEvent;
use std::{collections::HashSet, sync::Mutex};
use tokio::sync::mpsc;

pub(super) struct Resources {
    pub(super) group: String,
    sessions: Mutex<HashSet<Option<String>>>,
    pub(super) mutated: std::sync::atomic::AtomicBool,
}
impl Resources {
    pub(super) fn new() -> Self {
        Self {
            group: format!("maka-browser-{}", uuid::Uuid::new_v4()),
            sessions: Mutex::new(HashSet::new()),
            mutated: std::sync::atomic::AtomicBool::new(false),
        }
    }
    pub(super) fn register(&self, frame: &frames::Frame) {
        self.sessions.lock().unwrap().insert(frame.session.clone());
    }
    pub(super) async fn cleanup(&self, tab: &Tab) {
        let sessions: Vec<_> = self.sessions.lock().unwrap().iter().cloned().collect();
        let release = futures_util::future::join_all(sessions.iter().map(|session| {
            tab.frame_request(
                session.as_deref(),
                "Runtime.releaseObjectGroup",
                json!({"objectGroup":self.group}),
            )
        }));
        // These are this read's debugger handles. Releasing them cannot replay
        // application input. Disconnect also releases any remaining handles.
        let _ = tokio::time::timeout(Duration::from_millis(500), release).await;
    }
}

pub(super) fn cdp_value(reply: Value) -> Result<Value, ToolError> {
    if let Some(exception) = reply.get("exceptionDetails") {
        return Err(failed(
            exception["exception"]["description"]
                .as_str()
                .or_else(|| exception["text"].as_str())
                .unwrap_or("Browser script failed"),
        ));
    }
    Ok(reply["result"].clone())
}
pub(super) struct Selected {
    pub(super) object: String,
    pub(super) frame: frames::Frame,
    pub(super) used: Vec<frames::Frame>,
}

pub(super) async fn cancellable_observation<T>(
    effect: ReadEffect,
    cancellation: &CancellationToken,
    future: impl std::future::Future<Output = Result<T, ToolError>>,
) -> Result<T, ToolError> {
    let mut polled = false;
    let result = {
        let mut future = std::pin::pin!(future);
        let tracked = std::future::poll_fn(|context| {
            polled = true;
            future.as_mut().poll(context)
        });
        tokio::select! { biased;
            ()=cancellation.cancelled()=>None,
            result=tracked=>Some(result),
        }
    };
    match result {
        Some(result) => result,
        None if polled => Err(effect.interrupted("Browser wait cancelled")),
        None => Err(failed("Browser wait cancelled")),
    }
}

impl Tab {
    pub(in crate::browser) fn wait_observation_branch(
        &self,
        frame_events: mpsc::UnboundedReceiver<CdpEvent>,
    ) -> Result<Self, ToolError> {
        let socket = self
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .clone();
        Ok(Self {
            provider: self.provider.clone(),
            generation: self.generation.clone(),
            info: self.info.clone(),
            frames: self.frames.observation_branch(frame_events),
            connection: Some(TabConnection::Prepared(socket)),
            observation: None,

            origin_proof: None,
            navigation_admission: None,
            frame: self.frame.clone(),
            refs: HashMap::new(),
            ax: ax::Projection::default(),

            navigation: None,
            cursor_epoch: self.cursor_epoch,
            cursor_owner: self.cursor_owner,
            cursor_host: self.cursor_host.clone(),
            cursor_spec: self.cursor_spec.clone(),
            last_turn: self.last_turn.clone(),
            last_execution: self.last_execution.clone(),
            dialogs: None,
            downloads: None,
            filechoosers: None,
            upload_staging: Vec::new(),

            clipboard_store: self.clipboard_store.clone(),
            clipboard_authorization: self.clipboard_authorization.clone(),
            attachment_settlement: self.attachment_settlement.clone(),
        })
    }

    pub(super) async fn browser_world(&self, frame: &frames::Frame) -> Result<u64, ToolError> {
        let world = self
            .frame_request(
                frame.session.as_deref(),
                "Page.createIsolatedWorld",
                json!({"frameId":frame.id,"worldName":"maka-browser"}),
            )
            .await?;
        world["executionContextId"]
            .as_u64()
            .ok_or_else(|| failed("Browser isolated world unavailable"))
    }

    pub(super) async fn eval_js(
        &self,
        script: String,
        cancel: &CancellationToken,
    ) -> Result<Value, ToolError> {
        let socket = self.connection.as_ref().unwrap().socket().clone();
        let link = socket.dialogs.clone().unwrap();
        let mut rpc = Box::pin(async move {
            socket.request("Runtime.evaluate",json!({
                "expression":script,"returnByValue":true,"awaitPromise":true,"userGesture":true
            })).await
        });
        let reply = tokio::select! {biased;
            result=&mut rpc=>Some(result?),
            _=link.state.opened()=>None,
            _=cancel.cancelled()=>None,
        };
        let Some(reply) = reply else {
            // Chromium suspends synchronous alert() until another call handles it.
            // Keep the original Required request alive without repeating the script.
            let pending: crate::CheckedSettlementFuture = Box::pin(async move {
                match rpc.await {
                    Ok(_) | Err(ToolError::Failed(_)) => Ok(()),
                    Err(error) => Err(error),
                }
            });
            match &self.attachment_settlement {
                Some(host) => {
                    if let Err((error, pending)) = host.retain_checked(pending) {
                        pending.await?;
                        return Err(error);
                    }
                }
                None => pending.await?,
            }
            return Err(unknown("Browser evaluation interrupted after dispatch"));
        };
        let mut result = cdp_value(reply)?;
        Ok(if result.get("unserializableValue").is_some() {
            result["unserializableValue"].take()
        } else {
            result["value"].take()
        })
    }

    pub(super) async fn cua_focused_scope(
        &mut self,
        resources: &Resources,
    ) -> Result<Selected, ToolError> {
        let mut frame = self.main_frame().await?;
        let mut used = vec![frame.clone()];
        loop {
            resources.register(&frame);
            let world = self.browser_world(&frame).await?;
            let focused=cdp_value(self.frame_observation(frame.session.as_deref(),"Runtime.callFunctionOn",json!({
                "executionContextId":world,"functionDeclaration":r#"function(){
                    const local=Object.getOwnPropertyDescriptor(Element.prototype,'localName')?.get;
                    const namespace=Object.getOwnPropertyDescriptor(Element.prototype,'namespaceURI')?.get;
                    if(!local||!namespace)throw Error('Focused frame inspection requires native DOM getters');
                    let element=document.activeElement;
                    while(element?.shadowRoot?.activeElement)element=element.shadowRoot.activeElement;
                    if(!element||namespace.call(element)!=='http://www.w3.org/1999/xhtml')return null;
                    return ['iframe','frame'].includes(local.call(element))?element:null;
                }"#,
                "returnByValue":false,"objectGroup":resources.group,
            })).await?)?;
            let Some(object) = focused["objectId"].as_str() else {
                return self.cua_root_scope(frame, used, resources).await;
            };
            let described = self
                .frame_observation(
                    frame.session.as_deref(),
                    "DOM.describeNode",
                    json!({"objectId":object}),
                )
                .await?;
            let backend = described["node"]["backendNodeId"]
                .as_u64()
                .ok_or_else(|| failed("focused frame owner has no backend node"))?;
            let catalog = self.frame_catalog().await?;
            let child = self
                .resolve_frame(
                    &frame,
                    backend,
                    described["node"]["frameId"].as_str(),
                    &catalog,
                )
                .await?;
            if used.contains(&child) {
                return Err(failed("Browser Use encountered a focused frame cycle"));
            }
            frame = child;
            used.push(frame.clone());
        }
    }
    pub(super) async fn cua_root_scope(
        &self,
        frame: frames::Frame,
        used: Vec<frames::Frame>,
        resources: &Resources,
    ) -> Result<Selected, ToolError> {
        resources.register(&frame);
        let world = self.browser_world(&frame).await?;
        let root=cdp_value(self.frame_observation(frame.session.as_deref(),"Runtime.callFunctionOn",json!({
            "executionContextId":world,"functionDeclaration":"function(){return document.documentElement;}",
            "returnByValue":false,"objectGroup":resources.group,
        })).await?)?;
        let object = root["objectId"]
            .as_str()
            .ok_or_else(|| failed("current browser document is unavailable"))?
            .to_owned();
        Ok(Selected {
            object,
            frame,
            used,
        })
    }
}
pub(super) fn check_cancelled(
    cancellation: &CancellationToken,
    dispatched: bool,
) -> Result<(), ToolError> {
    if cancellation.is_cancelled() && dispatched {
        return Err(ToolError::OutcomeUnknown(
            "Browser mutation cancelled after a page effect; do not replay".into(),
        ));
    }
    check_input(cancellation)
}

impl Tab {
    pub(super) async fn browser_target_macos(
        &self,
        selected: &Selected,
        resources: &Resources,
    ) -> Result<bool, ToolError> {
        let reply=self.frame_observation(selected.frame.session.as_deref(),"Runtime.callFunctionOn",json!({
            "objectId":selected.object,"functionDeclaration":"function(){return navigator.userAgentData?.platform ?? navigator.platform;}",
            "returnByValue":true,"objectGroup":resources.group,
        })).await?;
        let value = cdp_value(reply)?;
        let platform = value["value"]
            .as_str()
            .ok_or_else(|| failed("browser platform is unavailable"))?;
        Ok(platform == "macOS" || platform.starts_with("Mac"))
    }

    pub(super) fn browser_chord(
        value: &str,
        target_macos: bool,
    ) -> Result<keyboard::Chord, ToolError> {
        let value = shortcut::normalize(value);
        let replacement = if target_macos { "Meta" } else { "Control" };
        let value = value
            .split('+')
            .map(|part| {
                if part == "ControlOrMeta" {
                    replacement
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join("+");
        keyboard::chord(&value)
    }

    pub(super) fn browser_key_params(
        key: &keyboard::KeyDescription,
        down: bool,
        modifiers: u32,
        repeat: bool,
        commands: &[&str],
    ) -> Value {
        let mut event = json!({
            "type":if down && key.text.is_empty() {"rawKeyDown"}else if down {"keyDown"}else{"keyUp"},
            "key":key.key,"code":key.code,"windowsVirtualKeyCode":key.key_code,
            "modifiers":modifiers,"location":key.location,"isKeypad":key.location==3,"autoRepeat":repeat,
        });
        if down {
            event["text"] = json!(key.text);
            event["unmodifiedText"] = json!(key.text);
            if !commands.is_empty() {
                event["commands"] = json!(commands);
            }
        }
        event
    }
}
impl owned_input::Sequence {
    pub(super) async fn press_key(
        &self,
        key: &keyboard::KeyDescription,
        modifiers: u32,
        repeat: bool,
        target_macos: Option<bool>,
    ) -> Result<owned_input::Held, ToolError> {
        let commands = target_macos
            .map(|mac| {
                shortcut::edit_commands(
                    &keyboard::Chord {
                        modifiers: Vec::new(),
                        key: key.clone(),
                        mask: modifiers,
                    },
                    mac,
                )
            })
            .unwrap_or_default();
        let release_key = key.clone();
        self.key_down(
            Tab::browser_key_params(key, true, modifiers, repeat, &commands),
            key.modifier_mask(),
            move |mask| {
                Tab::browser_key_params(&release_key.for_modifiers(mask), false, mask, false, &[])
            },
        )
        .await
    }
}

pub(super) use maka_workspace_api::computer::Button;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn eval_js_reports_script_exceptions_as_step_failed_not_outcome_unknown() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).unwrap();
                let id = req["id"].as_u64().unwrap();
                let reply = match req["method"].as_str().unwrap() {
                    "Runtime.evaluate" => json!({
                        "id": id,
                        "result": {
                            "result": {"type": "object", "subtype": "error"},
                            "exceptionDetails": {
                                "text": "Uncaught",
                                "exception": {"description": "TypeError: Failed to fetch"}
                            }
                        }
                    }),
                    _ => json!({"id": id, "result": {}}),
                };
                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let conn = cua_driver_core::browser::cdp_ws::CdpConnection::connect_bounded(
            &format!("ws://{addr}"),
            usize::MAX,
        )
        .await
        .unwrap();
        let mut socket = Cdp {
            connection: std::sync::Arc::new(conn),
            dialogs: None,
        };
        let dialogs = dialogs::Controller::start(socket.clone());
        socket.dialogs = Some(dialogs.link.clone());
        let tab = Tab {
            provider: Provider::Cdp(BrowserConnection {
                id: "test".into(),
                endpoint: format!("http://{addr}"),
            }),
            generation: "gen-1".into(),
            info: TabInfo {
                id: "tab-1".into(),
                url: "https://example.org/".into(),
                title: "Example".into(),
                kind: "page".into(),
                websocket: Some(format!("ws://{addr}")),
                extension: None,
            },
            connection: Some(TabConnection::Prepared(socket)),
            observation: None,
            origin_proof: None,
            navigation_admission: None,
            frame: None,
            refs: HashMap::new(),
            ax: ax::Projection::default(),
            frames: frames::Frames::default(),
            navigation: None,
            cursor_epoch: crate::desktop::NativeEpochId::new(),
            cursor_owner: uuid::Uuid::new_v4(),
            cursor_host: std::sync::Arc::new(tokio::sync::Mutex::new(Host::default())),
            cursor_spec: None,
            last_turn: String::new(),
            last_execution: crate::ExecutionCorrelation::new("test").unwrap(),
            dialogs: Some(dialogs),
            downloads: None,
            filechoosers: None,
            upload_staging: Vec::new(),
            clipboard_store: std::sync::Arc::new(crate::browser_clipboard::Store::default()),
            clipboard_authorization: None,
            attachment_settlement: None,
        };

        let cancel = CancellationToken::new();
        let err = tab
            .eval_js("throw new TypeError('Failed to fetch')".into(), &cancel)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ToolError::Failed(ref msg) if msg.contains("TypeError: Failed to fetch")),
            "expected ToolError::Failed for JS exception, got {err:?}"
        );

        drop(tab);
        server.abort();
    }
}
