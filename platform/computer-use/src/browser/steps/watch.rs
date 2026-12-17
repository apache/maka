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
use tokio::sync::mpsc::{UnboundedReceiver, error::TryRecvError};

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct View {
    pub width: f64,
    pub height: f64,
    pub x: f64,
    pub y: f64,
    scale: f64,
    dpr: f64,
    switches: u64,
    hidden: bool,
}

pub(in crate::browser) struct Observation {
    pub(super) id: String,
    pub(super) document: String,
    pub(super) view: View,
}

pub(super) struct Watch {
    events: UnboundedReceiver<CdpEvent>,
    pub world: u64,
    pub view: View,
    pub stop: Option<&'static str>,
    resized: bool,
}

impl Watch {
    pub async fn start(tab: &mut Tab) -> Result<Self, ToolError> {
        let events = tab
            .connection
            .as_ref()
            .unwrap()
            .socket()
            .connection
            .subscribe();
        tab.request("DOM.enable", json!({})).await?;
        let frame = tab.main_frame().await?;
        let world = tab.browser_world(&frame).await?;
        let mut view = Self::read(tab, world).await?;
        // Chromium suspends Input.dispatchMouseEvent on hidden background tabs;
        // focus emulation wakes the compositor without stealing the user's active tab.
        if view.hidden {
            let _ = tab
                .frame_request(
                    None,
                    "Emulation.setFocusEmulationEnabled",
                    json!({ "enabled": true }),
                )
                .await;
            view = Self::read(tab, world).await?;
        }
        Ok(Self {
            events,
            world,
            view,
            stop: None,
            resized: false,
        })
    }
    /// After a final click, watch briefly (250ms) for a triggered navigation.
    /// If none starts, return immediately; if navigation begins, wait up to 8s
    /// for load completion while exiting immediately on JS dialogs or cancellation.
    pub async fn wait_for_navigation(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), ToolError> {
        const CLASSIFY: Duration = Duration::from_millis(250);
        const LOAD_CAP: Duration = Duration::from_secs(8);
        let mut navigating = false;
        let classify_deadline = tokio::time::Instant::now() + CLASSIFY;
        let load_deadline = tokio::time::Instant::now() + LOAD_CAP;
        loop {
            let deadline = if navigating {
                load_deadline
            } else {
                classify_deadline
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                () = tokio::time::sleep_until(deadline) => return Ok(()),
                event = self.events.recv() => {
                    let Some(event) = event else {
                        self.stop = Some("tab_closed");
                        return Ok(());
                    };
                    match event.method.as_str() {
                        "Page.javascriptDialogOpening" => {
                            self.received(event);
                            return Ok(());
                        }
                        "Page.frameStartedLoading" => {
                            navigating = true;
                        }
                        "Page.frameNavigated" | "DOM.documentUpdated" => {
                            navigating = true;
                            self.received(event);
                        }
                        "Page.loadEventFired" | "Page.frameStoppedLoading" => {
                            if navigating {
                                return Ok(());
                            }
                        }
                        _ => {
                            self.received(event);
                            if self.stop.is_some() {
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
    }
    async fn read(tab: &Tab, world: u64) -> Result<View, ToolError> {
        let value=cdp_value(tab.frame_observation(None,"Runtime.evaluate",json!({
            "contextId":world,"returnByValue":true,
            "expression":r#"(() => {
                if (globalThis.makaSwitches === undefined) {
                    globalThis.makaSwitches = 0;
                    document.addEventListener('visibilitychange', () => ++globalThis.makaSwitches);
                }
                const v = visualViewport;
                return { width:v.width, height:v.height, x:v.pageLeft, y:v.pageTop,
                         scale:v.scale, dpr:devicePixelRatio, switches:globalThis.makaSwitches, hidden:document.hidden };
            })()"#
        })).await?)?;
        serde_json::from_value(value["value"].clone()).map_err(failed)
    }
    fn received(&mut self, event: CdpEvent) {
        let reason = match event.method.as_str() {
            "Page.frameNavigated" => "frame_navigated",
            "DOM.documentUpdated" => "document_updated",
            "Page.javascriptDialogOpening" => "dialog_opened",
            "Inspector.detached" | "Inspector.targetCrashed" => "tab_closed",
            "Page.frameResized" => {
                self.resized = true;
                return;
            }
            _ => return,
        };
        self.stop.get_or_insert(reason);
    }
    pub fn drain(&mut self) -> Result<(), ToolError> {
        while self.stop.is_none() {
            match self.events.try_recv() {
                Ok(event) => self.received(event),
                Err(TryRecvError::Disconnected) => self.stop = Some("tab_closed"),
                Err(TryRecvError::Empty) => break,
            }
        }
        match self.stop {
            Some(reason) => Err(failed(reason)),
            None => Ok(()),
        }
    }
    pub async fn pace(
        &mut self,
        began: tokio::time::Instant,
        cancel: &CancellationToken,
    ) -> Result<(), ToolError> {
        let remaining = Duration::from_millis(30).saturating_sub(began.elapsed());
        if remaining.is_zero() {
            return self.drain();
        }
        self.wait(remaining.as_millis() as u64, cancel).await
    }
    pub async fn wait(&mut self, ms: u64, cancel: &CancellationToken) -> Result<(), ToolError> {
        tokio::select! {biased;
            error=self.interrupted(cancel)=>Err(error),
            ()=tokio::time::sleep(Duration::from_millis(ms))=>self.drain()
        }
    }
    pub async fn interrupted(&mut self, cancel: &CancellationToken) -> ToolError {
        loop {
            if let Err(reason) = self.drain() {
                return reason;
            }
            tokio::select! {biased;
                ()=cancel.cancelled()=>return failed("Browser wait cancelled"),
                event=self.events.recv()=>match event{
                    Some(event)=>self.received(event),None=>self.stop=Some("tab_closed")
                }
            }
        }
    }
    pub async fn check(&mut self, tab: &Tab, coordinates: bool) -> Result<View, ToolError> {
        self.drain()?;
        let result = Self::read(tab, self.world).await;
        self.drain()?;
        let current = result?;
        if current.switches != self.view.switches || current.hidden != self.view.hidden {
            self.stop = Some("tab_switched");
        } else if coordinates && (self.resized || current != self.view) {
            self.stop = Some("geometry_changed");
        }
        self.drain()?;
        Ok(current)
    }
    pub fn reset_view(&mut self, view: View) {
        self.view = view;
        self.resized = false;
    }
}

impl Watch {
    pub async fn anchor(&self, tab: &Tab, points: &[&[f64; 2]]) -> Result<(), ToolError> {
        cdp_value(
            tab.frame_observation(
                None,
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":self.world,
                    "functionDeclaration":r#"function(points){
                const anchors = new Map();
                for (const point of points) {
                    const el = document.elementFromPoint(...point);
                    if (!el) continue;
                    anchors.set(String(point), [new WeakRef(el), el.getBoundingClientRect()]);
                }
                globalThis.makaPointCurrent = point => {
                    const anchor = anchors.get(String(point));
                    const el = document.elementFromPoint(...point);
                    if (!anchor) return !el;
                    if (!el || anchor[0].deref() !== el) return false;
                    const rect = el.getBoundingClientRect();
                    return ['x','y','width','height'].every(k => rect[k] === anchor[1][k]);
                };
            }"#,
                    "arguments":[{"value":points}],"returnByValue":true
                }),
            )
            .await?,
        )?;
        Ok(())
    }
    pub async fn check_point(&mut self, tab: &Tab, point: [f64; 2]) -> Result<(), ToolError> {
        let result=cdp_value(tab.frame_observation(None,"Runtime.callFunctionOn",json!({
            "executionContextId":self.world,
            "functionDeclaration":"function(point){return globalThis.makaPointCurrent(point);}",
            "arguments":[{"value":point}],"returnByValue":true
        })).await?)?;
        if result["value"] != true {
            self.stop = Some("geometry_changed");
        }
        self.drain()
    }
}
