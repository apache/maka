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
use cua_driver_core::browser::cdp_ws::{CdpEvent, CdpMetadataRead};
use tokio::sync::mpsc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NodeIdentity {
    pub backend_node_id: Option<u64>,

    pub frame_id: Option<String>,
}

#[derive(Deserialize)]
struct NodeDescription {
    node: NodeIdentity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PropertyValue {
    pub object_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct PropertyHandle {
    pub name: String,
    pub value: Option<PropertyValue>,
}

#[derive(Deserialize)]
struct PropertyHandles {
    result: Vec<PropertyHandle>,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
pub(super) struct Frame {
    pub id: String,
    pub loader: String,
    pub session: Option<String>,
    pub parent: Option<String>,
}

#[derive(Clone)]
struct Child {
    session: String,
    parent: Option<String>,
}

#[derive(Default)]
pub(super) struct Frames {
    enabled: bool,
    pending: std::collections::HashSet<String>,
    events: Option<mpsc::UnboundedReceiver<CdpEvent>>,
    children: HashMap<String, Child>,
}

pub(super) struct Catalog {
    pub tree: Value,
    children: HashMap<String, String>,
}

impl Catalog {
    pub(super) fn main(&self) -> Result<Frame, ToolError> {
        tree_frames(&self.tree, None)
            .into_iter()
            .find(|frame| frame.parent.is_none())
            .ok_or_else(|| failed("main frame identity unavailable"))
    }
}

fn tree_frames(tree: &Value, session: Option<&str>) -> Vec<Frame> {
    let mut frames = Vec::new();
    let _ = collect_frames(tree, session, &mut frames);
    frames
}
fn parent_link(tree: &Value, parent: &str, child: &str) -> bool {
    let mut pending = vec![tree];
    while let Some(node) = pending.pop() {
        if node["frame"]["id"] == child && node["frame"]["parentId"] == parent {
            return true;
        }
        if let Some(children) = node["childFrames"].as_array() {
            if node["frame"]["id"] == parent
                && children.iter().any(|node| node["frame"]["id"] == child)
            {
                return true;
            }
            pending.extend(children);
        }
    }
    false
}

fn scopes_match(used: &[Frame], current: &HashMap<Option<String>, Value>) -> bool {
    for frame in used {
        let Some(tree) = current.get(&frame.session) else {
            return false;
        };
        let Some(candidate) = tree_frames(tree, frame.session.as_deref())
            .into_iter()
            .find(|candidate| candidate.id == frame.id && candidate.loader == frame.loader)
        else {
            return false;
        };
        if let Some(parent) = frame.parent.as_deref() {
            let Some(parent_frame) = used.iter().find(|candidate| candidate.id == parent) else {
                return false;
            };
            // An OOPIF can be absent from its parent's renderer-local tree.
            // Its own current root still reports the actual parentId. Keep
            // that direct edge proof instead of discarding it; an explicit
            // different parent must fail even if another tree is older.
            if let Some(actual) = candidate.parent.as_deref() {
                if actual != parent {
                    return false;
                }
            } else if !current
                .get(&parent_frame.session)
                .is_some_and(|tree| parent_link(tree, parent, &frame.id))
            {
                return false;
            }
        }
    }
    true
}

impl Frames {
    pub(super) fn observation_branch(&self, events: mpsc::UnboundedReceiver<CdpEvent>) -> Self {
        Self {
            enabled: self.enabled,
            pending: self.pending.clone(),
            events: Some(events),
            children: self.children.clone(),
        }
    }
}

impl Tab {
    pub(super) async fn frame_node_identity(
        &self,
        session: Option<&str>,
        params: Value,
    ) -> Result<NodeIdentity, ToolError> {
        let json = self
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .observe_metadata_in(session, CdpMetadataRead::DescribeNode, params)
            .await?;
        serde_json::from_str::<NodeDescription>(&json)
            .map(|described| described.node)
            .map_err(failed)
    }

    pub(super) async fn frame_property_handles(
        &self,
        session: Option<&str>,
        params: Value,
    ) -> Result<Vec<PropertyHandle>, ToolError> {
        let json = self
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .observe_metadata_in(session, CdpMetadataRead::GetProperties, params)
            .await?;
        serde_json::from_str::<PropertyHandles>(&json)
            .map(|properties| properties.result)
            .map_err(failed)
    }

    pub(super) async fn frame_observation(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, ToolError> {
        self.connection
            .as_ref()
            .map(TabConnection::socket)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .observe_in(session, method, params)
            .await
    }
    pub(super) async fn frame_request(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, ToolError> {
        self.connection
            .as_ref()
            .map(TabConnection::socket)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .request_in(session, method, params)
            .await
    }

    pub(super) async fn attach_frames(&mut self) -> Result<(), ToolError> {
        if self.frames.events.is_none() {
            let connection = &self
                .connection
                .as_ref()
                .map(TabConnection::socket)
                .unwrap()
                .connection;
            self.frames.events = Some(connection.subscribe());
        }
        if !self.frames.enabled {
            self.frame_request(
                None,
                "Target.setAutoAttach",
                json!({
                    "autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true
                }),
            )
            .await?;
            self.frames.enabled = true;
        }
        // Only exact descendants announced on this bound page socket are
        // admitted. Popups, workers and unrelated target inventories never do.
        let mut attached = std::collections::HashSet::new();
        loop {
            while let Ok(event) = self.frames.events.as_mut().unwrap().try_recv() {
                let parent_known = event.session_id.is_none()
                    || self
                        .frames
                        .children
                        .values()
                        .any(|child| Some(&child.session) == event.session_id.as_ref());
                if !parent_known {
                    continue;
                }
                if event.method == "Target.detachedFromTarget" {
                    if let Some(session) = event.params["sessionId"].as_str() {
                        self.frames
                            .children
                            .retain(|_, child| child.session != session);
                        loop {
                            let live: std::collections::HashSet<_> = self
                                .frames
                                .children
                                .values()
                                .map(|child| child.session.clone())
                                .collect();
                            let before = self.frames.children.len();
                            self.frames.children.retain(|_, child| {
                                child
                                    .parent
                                    .as_ref()
                                    .is_none_or(|parent| live.contains(parent))
                            });
                            if before == self.frames.children.len() {
                                break;
                            }
                        }
                    }
                } else if event.method == "Target.attachedToTarget"
                    && event.params["targetInfo"]["type"] == "iframe"
                {
                    let (Some(target), Some(session)) = (
                        event.params["targetInfo"]["targetId"].as_str(),
                        event.params["sessionId"].as_str(),
                    ) else {
                        continue;
                    };
                    if self
                        .frames
                        .children
                        .get(target)
                        .is_none_or(|child| child.session != session)
                    {
                        self.frames.children.insert(
                            target.to_owned(),
                            Child {
                                session: session.to_owned(),
                                parent: event.session_id.clone(),
                            },
                        );
                        self.frames.pending.insert(session.to_owned());
                    }
                }
            }
            let live: std::collections::HashSet<_> = self
                .frames
                .children
                .values()
                .map(|child| child.session.clone())
                .collect();
            self.frames.pending.retain(|session| live.contains(session));
            let mut pending: Vec<_> = self.frames.pending.iter().cloned().collect();
            pending.sort();
            if pending.is_empty() {
                break;
            }
            for session in pending {
                if !attached.insert(session.clone()) {
                    return Err(failed("iframe attachment did not settle"));
                }
                if !self
                    .frames
                    .children
                    .values()
                    .any(|child| child.session == session)
                {
                    continue;
                }
                self.frame_request(
                    Some(&session),
                    "Target.setAutoAttach",
                    json!({
                        "autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true
                    }),
                )
                .await?;
                self.frame_request(Some(&session), "Page.enable", json!({}))
                    .await?;
                self.frames.pending.remove(&session);
            }
        }
        Ok(())
    }

    pub(super) async fn frame_catalog(&mut self) -> Result<Catalog, ToolError> {
        self.attach_frames().await?;
        let tree = self
            .frame_request(None, "Page.getFrameTree", json!({}))
            .await?["frameTree"]
            .clone();
        Ok(Catalog {
            tree,
            children: self
                .frames
                .children
                .iter()
                .map(|(target, child)| (target.clone(), child.session.clone()))
                .collect(),
        })
    }

    pub(super) async fn main_frame(&self) -> Result<Frame, ToolError> {
        let tree = self
            .frame_request(None, "Page.getFrameTree", json!({}))
            .await?;
        tree_frames(&tree["frameTree"], None)
            .into_iter()
            .find(|frame| frame.parent.is_none())
            .ok_or_else(|| failed("main frame identity unavailable"))
    }

    pub(super) async fn resolve_frame(
        &self,
        parent: &Frame,
        backend: u64,
        hint: Option<&str>,
        catalog: &Catalog,
    ) -> Result<Frame, ToolError> {
        let tree = if parent.session.is_none() {
            catalog.tree.clone()
        } else {
            self.frame_request(parent.session.as_deref(), "Page.getFrameTree", json!({}))
                .await?["frameTree"]
                .clone()
        };
        let local = tree_frames(&tree, parent.session.as_deref());
        if !local
            .iter()
            .any(|frame| frame.id == parent.id && frame.loader == parent.loader)
        {
            return Err(failed(
                "parent frame changed while resolving a frame locator",
            ));
        }
        let mut candidates = Vec::new();
        if let Some(hint) = hint {
            candidates.push(hint.to_owned());
        }
        candidates.extend(
            local
                .iter()
                .filter(|frame| frame.parent.as_deref() == Some(parent.id.as_str()))
                .map(|frame| frame.id.clone()),
        );
        candidates.extend(catalog.children.keys().cloned());
        let mut seen = std::collections::HashSet::new();
        for id in candidates {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(owner) = self
                .frame_request(
                    parent.session.as_deref(),
                    "DOM.getFrameOwner",
                    json!({"frameId":id}),
                )
                .await
            else {
                continue;
            };
            if owner["backendNodeId"].as_u64() != Some(backend) {
                continue;
            }
            if let Some(session) = catalog.children.get(&id) {
                let root = self
                    .frame_request(Some(session), "Page.getFrameTree", json!({}))
                    .await?;
                let mut frame = tree_frames(&root["frameTree"], Some(session))
                    .into_iter()
                    .find(|frame| frame.id == id)
                    .ok_or_else(|| failed("iframe target identity changed"))?;
                if frame
                    .parent
                    .as_deref()
                    .is_some_and(|actual| actual != parent.id)
                {
                    return Err(failed("iframe parent changed"));
                }
                frame.parent = Some(parent.id.clone());
                return Ok(frame);
            }
            if let Some(frame) = local
                .iter()
                .find(|frame| frame.id == id && frame.parent.as_deref() == Some(parent.id.as_str()))
            {
                return Ok(frame.clone());
            }
            return Err(failed("iframe renderer is not attached"));
        }
        Err(failed(
            "frame target is not available for this iframe selector",
        ))
    }

    pub(super) async fn frame_scopes_current(&self, used: &[Frame]) -> Result<bool, ToolError> {
        let mut sessions = Vec::new();
        for frame in used {
            if !sessions.contains(&frame.session) {
                sessions.push(frame.session.clone());
            }
        }
        let trees =
            futures_util::future::join_all(sessions.iter().map(|session| {
                self.frame_request(session.as_deref(), "Page.getFrameTree", json!({}))
            }))
            .await;
        let mut current = HashMap::new();
        for (session, tree) in sessions.into_iter().zip(trees) {
            current.insert(session, tree?["frameTree"].clone());
        }
        Ok(scopes_match(used, &current))
    }
}
fn collect_frames(
    tree: &Value,
    session: Option<&str>,
    frames: &mut Vec<Frame>,
) -> Result<(), ToolError> {
    let mut pending = vec![tree];
    while let Some(tree) = pending.pop() {
        let raw = &tree["frame"];
        if let (Some(id), Some(loader)) = (raw["id"].as_str(), raw["loaderId"].as_str()) {
            frames.push(Frame {
                id: id.into(),
                loader: loader.into(),
                session: session.map(str::to_owned),
                parent: raw["parentId"].as_str().map(str::to_owned),
            });
        }
        if let Some(children) = tree["childFrames"].as_array() {
            pending.extend(children.iter().rev());
        }
    }
    Ok(())
}
