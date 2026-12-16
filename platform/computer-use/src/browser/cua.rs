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
use owned_input::{Held, Sequence};

impl Tab {
    async fn target_center(
        &self,
        node: &DomCuaElement,
        resources: &Resources,
        scroll_if_needed: bool,
    ) -> Result<([f64; 2], bool), ToolError> {
        if !self.frame_scopes_current(&node.used).await? {
            return Err(failed("Element frame detached"));
        }
        let mut child: Option<&frames::Frame> = None;
        let mut point = None;
        let mut scrolled = false;
        for frame in node.used.iter().rev() {
            let session = frame.session.as_deref();
            let backend = if let Some(child) = child {
                self.frame_observation(session, "DOM.getFrameOwner", json!({"frameId":child.id}))
                    .await?["backendNodeId"]
                    .as_u64()
                    .ok_or_else(|| failed("Frame owner detached"))?
            } else {
                node.element.backend
            };
            let world = self.browser_world(frame).await?;
            resources.register(frame);
            let resolved=self.frame_observation(session,"DOM.resolveNode",json!({"backendNodeId":backend,"executionContextId":world,"objectGroup":resources.group})).await?;
            let object = resolved["object"]["objectId"]
                .as_str()
                .ok_or_else(|| failed("Element detached"))?;
            let mut reply=cdp_value(self.frame_observation(session,"Runtime.callFunctionOn",json!({
                "objectId":object,"functionDeclaration":include_str!("steps/target.js"),"arguments":[{"value":point}],"returnByValue":true
            })).await?)?;
            if reply["value"].is_null() && scroll_if_needed {
                scrolled = true;
                let _ = self
                    .frame_observation(
                        session,
                        "DOM.scrollIntoViewIfNeeded",
                        json!({"backendNodeId": backend}),
                    )
                    .await;
                reply = cdp_value(self.frame_observation(session,"Runtime.callFunctionOn",json!({
                    "objectId":object,"functionDeclaration":include_str!("steps/target.js"),"arguments":[{"value":point}],"returnByValue":true
                })).await?)?;
            }
            point = Some(
                serde_json::from_value::<[f64; 2]>(reply["value"].clone())
                    .map_err(|_| failed("Element detached, disabled or obscured"))?,
            );
            child = Some(frame);
        }
        point
            .map(|p| (p, scrolled))
            .ok_or_else(|| failed("Element frame detached"))
    }
}

impl Batch {
    pub(super) async fn input(
        &mut self,
        tab: &mut Tab,
        steps: Vec<Step>,
        call: BrowserCall<'_>,
        cursor: &crate::cursor::Spec,
    ) -> Result<(), ToolError> {
        let refs = steps
            .iter()
            .flat_map(Step::targets)
            .filter_map(Target::id)
            .filter_map(|id| tab.refs.get(&id).map(|r| (id, r.clone())))
            .collect();
        let watch = self.watch.take().unwrap();
        let safety = call.invocation.safety.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let language = call.language;
        let cursor = cursor.clone();
        let dialogs = &tab.dialogs.as_ref().unwrap().link.state;
        let (completed, mut confirmations) = tokio::sync::mpsc::unbounded_channel();
        let pending = tab.owned_input(
            call.cancellation,
            None,
            move |mut page, sequence, cancel| {
                Box::pin(async move {
                    page.refs = refs;
                    let mut input = Input {
                        page,
                        sequence,
                        cancel,
                        watch,
                        held: HashMap::new(),
                        pointer: None,
                        cursor,
                        language,
                        resources: Resources::new(),
                        dispatched: false,
                    };

                    let result = async {
                        let mut began = tokio::time::Instant::now();
                        let total = steps.len();
                        for (index, step) in steps.into_iter().enumerate() {
                            let is_final_click =
                                index + 1 == total && matches!(step, Step::Click { .. });
                            check_input(&input.cancel)?;
                            if index > 0 {
                                input.watch.pace(began, &input.cancel).await?;
                            }
                            began = tokio::time::Instant::now();
                            input.dispatched = false;
                            let coordinates = step
                                .targets()
                                .into_iter()
                                .any(|t| matches!(t, Target::Point(_)));
                            input.watch.check(&input.page, coordinates).await?;
                            if let Step::EvalJs { script } = step {
                                let value = input.page.eval_js(script, &input.cancel).await?;
                                completed.send(value).map_err(failed)?;
                                continue;
                            }
                            if let Some(policy) = &safety {
                                input.authorize(&step, policy.as_ref()).await?
                            }
                            let result = input.dispatch(step).await;
                            if input.dispatched
                                && let Err(ToolError::Failed(message)) = result
                            {
                                return Err(unknown(message));
                            }
                            result?;
                            if is_final_click {
                                input.watch.wait_for_navigation(&input.cancel).await?;
                            }
                            completed.send(Value::Null).map_err(failed)?;
                        }
                        Ok(())
                    }
                    .await;
                    input.resources.cleanup(&input.page).await;
                    let _ = tx.send((input.watch, result));
                    Ok(())
                })
            },
        );
        // A synchronous dialog can suspend the UP reply. Retained input custody
        // still owns that exact reply and the remaining releases.
        let result = tokio::select! {biased;
            result=pending=>result,
            _=dialogs.opened()=>{self.stop=Some("dialog_opened");Err(unknown("Input interrupted by a JavaScript dialog"))}
        };
        while let Ok(value) = confirmations.try_recv() {
            self.complete(value);
        }
        result?;
        let (watch, result) = rx.await.map_err(failed)?;
        self.watch = Some(watch);
        result
    }
}

struct Input {
    page: Tab,
    sequence: Sequence,
    cancel: CancellationToken,
    watch: Watch,
    held: HashMap<String, (Held, u32)>,
    pointer: Option<([f64; 2], Button, Held)>,
    #[allow(dead_code)]
    cursor: crate::cursor::Spec,
    language: Language,
    resources: Resources,
    dispatched: bool,
}

impl Input {
    async fn evidence(
        &mut self,
        step: &Step,
    ) -> Result<(crate::Evidence, Option<[f64; 2]>), ToolError> {
        let (action, target, mut keys) = match step {
            Step::Move { target } => ("move", Some(target), String::new()),
            Step::Click { target, .. } => ("click", Some(target), String::new()),
            Step::Drag { from, path, .. } => (
                "drag",
                from.as_ref()
                    .or_else(|| path.as_ref().and_then(|p| p.first())),
                String::new(),
            ),
            Step::Type { target, submit, .. } => (
                if *submit { "submit" } else { "type" },
                target.as_ref(),
                String::new(),
            ),
            Step::Press { keys, .. } => ("press", None, keys.clone()),
            Step::Hold { at, .. } => ("click", at.as_ref(), String::new()),
            _ => unreachable!(),
        };
        if action == "press" {
            for key in self.held.keys() {
                keys = format!("{key}+{keys}")
            }
        }
        let point = if let Some(t) = target {
            Some(self.point(t).await?)
        } else if matches!(step, Step::Hold { .. }) {
            Some(self.center())
        } else {
            None
        };
        let mut frame = self.page.main_frame().await?;
        let mut local = point;
        if point.is_none() {
            frame = self.page.cua_focused_scope(&self.resources).await?.frame
        } else if let Some(ElementRef::DomCua(node)) = target
            .and_then(Target::id)
            .and_then(|i| self.page.refs.get(&i))
            && node.used.len() > 1
        {
            frame = node
                .element
                .frame
                .clone()
                .ok_or_else(|| failed("Element frame missing"))?;
            let world = self.page.browser_world(&frame).await?;
            let object=self.page.frame_observation(frame.session.as_deref(),"DOM.resolveNode",json!({"backendNodeId":node.element.backend,"executionContextId":world,"objectGroup":self.resources.group})).await?;
            let reply=cdp_value(self.page.frame_observation(frame.session.as_deref(),"Runtime.callFunctionOn",json!({"objectId":object["object"]["objectId"],"functionDeclaration":include_str!("steps/target.js"),"arguments":[{"value":null}],"returnByValue":true})).await?)?;
            local = Some(serde_json::from_value(reply["value"].clone()).map_err(failed)?);
        }
        let world = self.page.browser_world(&frame).await?;
        let value=cdp_value(self.page.frame_observation(frame.session.as_deref(),"Runtime.callFunctionOn",json!({"executionContextId":world,"functionDeclaration":include_str!("steps/hit.js"),"arguments":[{"value":local}],"returnByValue":true})).await?)?;
        let hit = &value["value"];
        let role = hit["role"].as_str().unwrap_or_default().to_owned();
        let secure = hit["secure"] == true || matches!(role.as_str(), "iframe" | "frame");
        Ok((
            crate::Evidence {
                action,
                keys,
                application: self
                    .page
                    .origin_proof
                    .as_ref()
                    .ok_or_else(|| failed("Missing browser origin"))?
                    .access()
                    .origin()?
                    .unwrap_or_else(|| "Browser".into()),
                role,
                anchor: serde_json::from_value(hit["anchor"].clone()).map_err(failed)?,
                name: hit["name"].as_str().unwrap_or_default().to_owned(),
                secure,
            },
            point,
        ))
    }
    async fn authorize(
        &mut self,
        step: &Step,
        policy: &dyn crate::Safety,
    ) -> Result<(), ToolError> {
        if matches!(
            step,
            Step::Wait { .. } | Step::Release { .. } | Step::Scroll { .. } | Step::Move { .. }
        ) || matches!(step, Step::Hold { target, .. } if !target.starts_with("mouse_"))
        {
            return Ok(());
        }
        let proof = self.evidence(step).await?;
        let decision = policy.assess(&proof.0).await?;
        let reason = match decision {
            crate::Decision::Allow => return Ok(()),
            crate::Decision::Deny => "denied",
            crate::Decision::HandOver => "hand_over",
            crate::Decision::Confirm => {
                let held = !self.held.is_empty();
                for (_, (h, _)) in self.held.drain() {
                    self.sequence.release_aborted(h).await?
                }
                self.pointer = None;
                if held {
                    "confirmation_requires_separate_step"
                } else if !policy.confirm(&proof.0).await? {
                    "confirmation_cancelled"
                } else {
                    self.watch.check(&self.page, proof.1.is_some()).await?;
                    if self.evidence(step).await? == proof {
                        return Ok(());
                    }
                    "target_changed"
                }
            }
        };
        self.watch.stop = Some(reason);
        Err(failed(reason))
    }
    fn modifiers(&self) -> u32 {
        self.held.values().fold(0, |bits, (_, mask)| bits | mask)
    }

    async fn point(&mut self, target: &Target) -> Result<[f64; 2], ToolError> {
        self.point_with_scroll(target, true).await.map(|(p, _)| p)
    }

    async fn point_with_scroll(
        &mut self,
        target: &Target,
        scroll_if_needed: bool,
    ) -> Result<([f64; 2], bool), ToolError> {
        if let Target::Point(point) = target {
            self.watch.check_point(&self.page, *point).await?;
            return self
                .page
                .point(*point, self.language)
                .await
                .map(|p| (p, false));
        }
        let Some(ElementRef::DomCua(node)) = target.id().and_then(|id| self.page.refs.get(&id))
        else {
            self.watch.stop = Some("element_unavailable");
            return Err(failed("Unknown or stale browser element"));
        };
        let result = self
            .page
            .target_center(node, &self.resources, scroll_if_needed)
            .await;
        if result.is_err() {
            self.watch.stop = Some("element_unavailable");
        }
        result
    }

    async fn guard(&mut self) -> Result<(), ToolError> {
        check_input(&self.cancel)?;
        self.watch.drain()?;
        self.page.before_input(&self.cancel, self.language).await?;
        self.watch.drain()
    }

    async fn move_to(&mut self, point: [f64; 2]) -> Result<(), ToolError> {
        self.guard().await?;
        let (button, buttons) = if let Some((p, button, held)) = &mut self.pointer {
            self.sequence.mouse_position(*held, point);
            *p = point;
            (button.name(), button.buttons())
        } else {
            ("none", 0)
        };
        self.page.frame_request(None,"Input.dispatchMouseEvent",json!({
            "type":"mouseMoved","button":button,"buttons":buttons,"x":point[0],"y":point[1],"modifiers":self.modifiers()
        })).await?;
        Ok(())
    }

    async fn down(
        &mut self,
        point: [f64; 2],
        button: Button,
        count: u8,
    ) -> Result<Held, ToolError> {
        if self.pointer.is_some() {
            return Err(failed("A mouse button is already held"));
        }
        self.guard().await?;
        let held = self
            .sequence
            .mouse_down(
                None,
                json!({
                    "type":"mousePressed","button":button.name(),"buttons":button.buttons(),
                    "x":point[0],"y":point[1],"clickCount":count,"modifiers":self.modifiers()
                }),
            )
            .await?;
        self.dispatched = true;
        Ok(held)
    }

    async fn click(&mut self, target: &Target, button: Button, count: u8) -> Result<(), ToolError> {
        if !(1..=3).contains(&count) {
            return Err(failed("click count must be 1, 2 or 3"));
        }
        let point = self.point(target).await?;
        self.move_to(point).await?;
        for index in 1..=count {
            if matches!(target, Target::Id(_)) && self.point(target).await? != point {
                self.watch.stop = Some("geometry_changed");
                return Err(failed("Target moved during pointer preparation"));
            }
            if let Target::Point(point) = target {
                self.watch.check_point(&self.page, *point).await?;
            }
            self.watch
                .check(&self.page, matches!(target, Target::Point(_)))
                .await?;
            let held = self.down(point, button, index).await?;
            self.sequence.release(held).await?;
        }
        Ok(())
    }

    async fn press(&mut self, keys: &str, duration: u64) -> Result<(), ToolError> {
        let selected = self.page.cua_focused_scope(&self.resources).await?;
        let mac = self
            .page
            .browser_target_macos(&selected, &self.resources)
            .await?;
        let mut chord = Tab::browser_chord(keys, mac)?;
        let mut modifiers = self.modifiers();
        chord.mask |= modifiers;
        if chord.mask & 8 != 0 {
            chord.key = keyboard::chord(&chord.key.code)?.key;
        }
        chord.key = chord.key.for_modifiers(chord.mask);
        for name in ["Control", "Meta", "Shift", "Alt"] {
            let key = keyboard::chord(name)?.key;
            if modifiers & key.modifier_mask() != 0 {
                chord.modifiers.insert(0, key);
            }
        }
        if let Some(operation) = shortcut::clipboard(&chord, mac) {
            if operation == shortcut::ClipboardShortcut::Refuse {
                return Err(failed("Unsupported clipboard chord"));
            }
            let store = self.page.clipboard_store.clone();
            let mut items = loop {
                if let Some(items) = store.try_access() {
                    break items;
                }
                tokio::select! {
                    _=self.cancel.cancelled()=>return Err(failed("Clipboard cancelled")),
                    _=store.wait_available()=>{}
                }
            };
            self.guard().await?;
            return self
                .page
                .apply_clipboard_shortcut(
                    &selected,
                    operation,
                    true,
                    &mut items,
                    &self.resources,
                    &self.cancel,
                )
                .await;
        }
        let mut pressed = vec![];
        for key in chord.modifiers.iter().chain(std::iter::once(&chord.key)) {
            if key.modifier_mask() & modifiers != 0 {
                continue;
            }
            self.guard().await?;
            modifiers |= key.modifier_mask();
            pressed.push(
                self.sequence
                    .press_key(key, modifiers, false, Some(mac))
                    .await?,
            );
            self.dispatched = true;
        }
        if duration > 0 {
            self.watch.wait(duration, &self.cancel).await?;
        }
        for held in pressed.into_iter().rev() {
            self.sequence.release(held).await?;
        }
        Ok(())
    }

    async fn hold(&mut self, target: String, at: Option<Target>) -> Result<(), ToolError> {
        if self.held.contains_key(&target) {
            return Err(failed("Input is already held"));
        }
        let button = match target.as_str() {
            "mouse_left" => Some(Button::Left),
            "mouse_middle" => Some(Button::Middle),
            "mouse_right" => Some(Button::Right),
            _ => None,
        };
        let entry = if let Some(button) = button {
            let point = match at {
                Some(t) => self.point(&t).await?,
                None => self.center(),
            };
            self.move_to(point).await?;
            let held = self.down(point, button, 1).await?;
            self.pointer = Some((point, button, held));
            (held, 0)
        } else {
            let chord = keyboard::chord(&shortcut::normalize(&target))?;
            let mask = chord.key.modifier_mask();
            if mask == 0 || mask & self.modifiers() != 0 || !chord.modifiers.is_empty() {
                return Err(failed("hold requires an unheld modifier or mouse button"));
            }
            self.guard().await?;
            (
                self.sequence
                    .press_key(&chord.key, self.modifiers() | mask, false, None)
                    .await?,
                mask,
            )
        };
        self.held.insert(target, entry);
        Ok(())
    }
    fn center(&self) -> [f64; 2] {
        [self.watch.view.width / 2., self.watch.view.height / 2.]
    }

    async fn dispatch(&mut self, step: Step) -> Result<(), ToolError> {
        match step {
            Step::Wait { ms } => self.watch.wait(ms, &self.cancel).await?,
            Step::Move { target } => {
                let point = self.point(&target).await?;
                self.move_to(point).await?;
            }
            Step::Hold { target, at } => self.hold(target, at).await?,
            Step::Release { target } => {
                let (held, mask) = self
                    .held
                    .remove(&target)
                    .ok_or_else(|| failed("Input was not held"))?;
                if mask == 0 {
                    self.pointer = None;
                }
                self.sequence.release(held).await?;
            }
            Step::Click {
                target,
                button,
                count,
            } => self.click(&target, button, count.unwrap_or(1)).await?,
            Step::Press { keys, duration_ms } => {
                self.press(&keys, duration_ms.unwrap_or(0)).await?
            }
            Step::Type {
                text,
                target,
                clear,
                submit,
            } => {
                if let Some(target) = target {
                    self.click(&target, Button::Left, 1).await?;
                }
                if clear {
                    self.press("ControlOrMeta+a", 0).await?;
                    self.press("Backspace", 0).await?;
                }
                self.guard().await?;
                self.page
                    .frame_request(None, "Input.insertText", json!({"text":text}))
                    .await?;
                self.dispatched = true;
                if submit {
                    self.press("Enter", 0).await?;
                }
            }
            Step::Scroll { target, dx, dy } => {
                let point = if let Some(target) = target {
                    self.point(&target).await?
                } else {
                    self.center()
                };
                self.move_to(point).await?;
                self.guard().await?;
                self.page.frame_request(None,"Input.dispatchMouseEvent",json!({
                    "type":"mouseWheel","x":point[0],"y":point[1],"deltaX":dx,"deltaY":dy,"modifiers":self.modifiers()
                })).await?;
            }
            Step::Drag { from, to, path } => {
                let mut targets = Vec::new();
                if let Some(t) = from {
                    targets.push(t);
                }
                if let Some(waypoints) = path {
                    targets.extend(waypoints);
                }
                if let Some(t) = to {
                    targets.push(t);
                }
                if targets.len() < 2 {
                    return Err(failed(
                        "Drag requires from+to or a path with at least two points",
                    ));
                }
                let mut points = Vec::with_capacity(targets.len());
                let mut any_later_scroll = false;
                for (idx, t) in targets.iter().enumerate() {
                    let (pt, scrolled) = self.point_with_scroll(t, true).await?;
                    if scrolled && idx > 0 {
                        any_later_scroll = true;
                    }
                    points.push(pt);
                }
                if any_later_scroll {
                    points.clear();
                    for t in &targets {
                        let (pt, _) = self.point_with_scroll(t, false).await?;
                        points.push(pt);
                    }
                }
                let start = points[0];
                self.move_to(start).await?;
                let owned = if self.pointer.is_some() {
                    None
                } else {
                    let held = self.down(start, Button::Left, 1).await?;
                    self.pointer = Some((start, Button::Left, held));
                    Some(held)
                };
                let segments = points.len() - 1;
                let max_per_seg = (80usize / segments).clamp(1, 12);
                let mut move_err = Ok(());
                'stroke: for pair in points.windows(2) {
                    let [x0, y0] = pair[0];
                    let [x1, y1] = pair[1];
                    let dist = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                    let steps = ((dist / 24.0).ceil() as usize).clamp(1, max_per_seg);
                    for i in 1..=steps {
                        let t = i as f64 / steps as f64;
                        if let Err(e) = self.move_to([x0 + (x1 - x0) * t, y0 + (y1 - y0) * t]).await
                        {
                            move_err = Err(e);
                            break 'stroke;
                        }
                    }
                }
                if move_err.is_ok() {
                    move_err = check_input(&self.cancel);
                }
                if let Some(held) = owned {
                    self.pointer = None;
                    let rel = if move_err.is_err() {
                        self.sequence.release_aborted(held).await
                    } else {
                        self.sequence.release(held).await
                    };
                    move_err?;
                    rel?;
                } else {
                    move_err?;
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
