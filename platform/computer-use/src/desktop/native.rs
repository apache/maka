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
use crate::{
    Decision, Evidence, Safety,
    preview::{self, PreviewKind, PreviewSubject},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_workspace_api::computer::{
    Button, DesktopObserve as Include, DesktopStep as Step, DesktopTarget, StageMode, Target,
};
use serde_json::json;
use std::{collections::HashMap, time::Duration};
use tokio::runtime::Handle;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;

#[cfg(windows)]
pub(super) fn enable_process_dpi_awareness() {
    os::enable_process_dpi_awareness();
}

type Point = [i32; 2];
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionBlock {
    SecureDesktop,
    Locked,
    Disconnected,
}
impl SessionBlock {
    fn reason(self) -> &'static str {
        match self {
            Self::SecureDesktop => "secure_desktop",
            Self::Locked => "session_locked",
            Self::Disconnected => "session_disconnected",
        }
    }
    fn message(self) -> &'static str {
        match self {
            Self::SecureDesktop => "Windows secure desktop is active",
            Self::Locked => "Windows session is locked",
            Self::Disconnected => "Windows session is disconnected",
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    origin: Point,
    width: u32,
    height: u32,
    scale: f64,
}
impl Geometry {
    fn local(self, [x, y]: Point) -> [f64; 2] {
        [
            (x - self.origin[0]) as f64 / self.scale,
            (y - self.origin[1]) as f64 / self.scale,
        ]
    }
    fn screen(self, [x, y]: [f64; 2]) -> Result<Point> {
        ensure!(
            x >= 0. && y >= 0. && x < self.width as f64 && y < self.height as f64,
            "Point outside frame"
        );
        Ok([
            self.origin[0] + (x * self.scale).round() as i32,
            self.origin[1] + (y * self.scale).round() as i32,
        ])
    }
    fn center(self) -> Point {
        self.screen([self.width as f64 / 2., self.height as f64 / 2.])
            .unwrap()
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Identity {
    id: u64,
    pid: u32,
    generation: Option<u64>,
    app: String,
}
struct Window {
    owner: Identity,
    title: String,
    visible: bool,
    geometry: Geometry,
}
struct Element {
    handle: Option<os::HandleId>,
    role: String,
    name: String,
    value: Option<String>,
    checked: Option<bool>,
    secure: bool,
    focused: bool,
    enabled: bool,
    has_interactive_action: bool,
    bounds: [i32; 4],
}
impl Element {
    fn center(&self) -> Point {
        let [x, y, w, h] = self.bounds;
        [x + w / 2, y + h / 2]
    }
    fn contains(&self, [px, py]: Point) -> bool {
        let [x, y, w, h] = self.bounds;
        px >= x && py >= y && px < x + w && py < y + h
    }
}
impl Identity {
    fn key(&self) -> String {
        if self.id == 0 {
            "screen".into()
        } else {
            format!("w{}", self.id)
        }
    }
    fn resolve(target: Option<DesktopTarget>, current: Option<&Self>) -> Result<Self> {
        let (app, id) = match target {
            None => {
                if let Some(id) = current {
                    return Ok(id.clone());
                }
                (None, os::front()?)
            }
            Some(DesktopTarget::Name(name)) if name == "screen" => {
                return Ok(Self {
                    id: 0,
                    pid: 0,
                    generation: None,
                    app: name,
                });
            }
            Some(DesktopTarget::Name(name)) => {
                match name.strip_prefix('w').and_then(|s| s.parse().ok()) {
                    Some(n) => (None, Some(n)),
                    None => (Some(name), None),
                }
            }
            Some(DesktopTarget::Window { app, window_id }) => (app, window_id.map(u64::from)),
        };
        let candidates = os::windows(None)?;
        let owner = candidates
            .iter()
            .find(|w| {
                id.map_or(w.visible, |id| w.owner.id == id)
                    && app
                        .as_ref()
                        .is_none_or(|a| a.eq_ignore_ascii_case(&w.owner.app))
            })
            .or_else(|| {
                let q = app.as_ref()?.to_lowercase();
                candidates.iter().find(|w| {
                    id.map_or(w.visible, |id| w.owner.id == id)
                        && w.title.to_lowercase().contains(&q)
                })
            })
            .context("No matching window")?
            .owner
            .clone();
        owner.bind()
    }
    fn bind(mut self) -> Result<Self> {
        self.check()?;
        self.generation = os::process_instance_id(self.pid);
        Ok(self)
    }
    fn observation_after_focus_change(&self, front: Option<Self>) -> Option<Self> {
        let generation = self.generation?;
        front.filter(|w| w.pid == self.pid && w.generation == Some(generation))
    }
    fn foreground(&self) -> Result<Option<Self>> {
        let Some(front) = os::front()? else {
            return Ok(None);
        };
        os::windows(Some(self.pid))?
            .into_iter()
            .find(|w| w.owner.id == front)
            .map(|w| w.owner.bind())
            .transpose()
    }
    fn check(&self) -> Result<()> {
        Ok(())
    }
    fn check_generation(&self) -> Result<()> {
        if let Some(generation) = self.generation {
            ensure!(
                os::process_instance_id(self.pid) == Some(generation),
                "Window owner changed"
            );
        }
        Ok(())
    }
    fn geometry(&self) -> Result<Geometry> {
        if self.id == 0 {
            return os::screen();
        }
        self.check_generation()?;
        os::geometry(self)
    }
    fn capture(&self, rect: Option<[u32; 4]>) -> Result<(Vec<u8>, Geometry, u32, u32)> {
        let g = self.geometry()?;
        let bytes = os::capture(self)?;
        ensure!(g == self.geometry()?, "Window changed during capture");
        let mut image = image::load_from_memory(&bytes)?;
        if image.width() != g.width || image.height() != g.height {
            image = image.resize_exact(g.width, g.height, image::imageops::FilterType::Triangle)
        }
        if let Some([x, y, w, h]) = rect {
            ensure!(
                w > 0
                    && h > 0
                    && x.checked_add(w).is_some_and(|a| a <= g.width)
                    && y.checked_add(h).is_some_and(|a| a <= g.height),
                "Crop outside frame"
            );
            image = image.crop_imm(x, y, w, h)
        }
        let mut jpeg = vec![];
        let rgb = image.into_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&rgb)?;
        Ok((jpeg, g, rgb.width(), rgb.height()))
    }
}
impl preview::Capture for Identity {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn same_source(&self, other: &dyn preview::Capture) -> bool {
        other.as_any().downcast_ref() == Some(self)
    }
    fn authorize(
        &self,
        a: Arc<dyn preview::PreviewAuthority>,
        stop: CancellationToken,
    ) -> crate::AuthorizationFuture {
        a.authorize(PreviewSubject::Native, stop)
    }
    fn capture(
        &self,
        a: Arc<dyn preview::PreviewAuthority>,
        stop: CancellationToken,
    ) -> preview::CaptureFuture {
        let id = self.clone();
        Box::pin(async move {
            a.authorize(PreviewSubject::Native, stop.clone()).await?;
            let (jpeg, ..) = tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                let _dpi = os::DpiAwarenessGuard::enter();
                id.capture(None)
            })
            .await
            .map_err(failed)?
            .map_err(failed)?;
            a.authorize(PreviewSubject::Native, stop).await?;
            preview::normalize(jpeg).await
        })
    }
    fn present(
        &self,
        a: Arc<dyn preview::ForegroundAuthority>,
        _: preview::PresentationArea,
        stop: CancellationToken,
    ) -> preview::PresentationFuture {
        let id = self.clone();
        Box::pin(async move {
            a.authorize(PreviewSubject::Native, stop.clone()).await?;
            tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                let _dpi = os::DpiAwarenessGuard::enter();
                #[cfg(windows)]
                {
                    if stop.is_cancelled() {
                        return Err(failed("Presentation cancelled"));
                    }
                    if id.id != 0 {
                        id.check_generation().map_err(failed)?;
                        os::activate(&id).map_err(failed)?;
                    }
                    id.geometry().map_err(failed)?;
                }
                #[cfg(not(windows))]
                {
                    id.geometry().map_err(failed)?;
                    if stop.is_cancelled() {
                        return Err(failed("Presentation cancelled"));
                    }
                    if id.id != 0 {
                        os::activate(&id).map_err(failed)?
                    }
                }
                Ok(preview::PresentationResult::Requested {
                    details: json!({"pid":id.pid}),
                })
            })
            .await
            .map_err(failed)?
        })
    }
}

fn inventory(apps: bool) -> Result<Value> {
    if apps {
        return Ok(Value::Array(
            os::apps()
                .into_iter()
                .map(|a| json!({"app":a.name,"id":a.bundle_id}))
                .collect(),
        ));
    }
    let windows = os::windows(None)?
        .into_iter()
        .filter(|w| w.visible || !w.title.is_empty())
        .map(|w| {
            json!({
                "app":w.owner.app, "title":w.title, "windowId":w.owner.id,
                "target":w.owner.key(), "visible":w.visible,
                "bounds":[w.geometry.origin[0], w.geometry.origin[1], w.geometry.width as i32, w.geometry.height as i32]
            })
        })
        .collect();
    Ok(Value::Array(windows))
}
struct ContextState {
    front: Option<u64>,
    siblings: Vec<u64>,
}
impl ContextState {
    fn read(id: &Identity) -> Result<Self> {
        Ok(Self {
            front: os::front()?,
            siblings: if id.id == 0 {
                vec![]
            } else {
                os::siblings(id.pid)
            },
        })
    }
    fn change(&self, new: &Self) -> Option<&'static str> {
        if new.siblings.iter().any(|w| !self.siblings.contains(w)) {
            Some("dialog_opened")
        } else if self.front != new.front {
            Some("front_window_changed")
        } else {
            None
        }
    }
}
#[derive(Default)]
pub(super) struct Desktop {
    current: Option<Identity>,
    observation: Option<String>,
    geometry: Option<Geometry>,
    refs: HashMap<u64, os::HandleId>,
    next: u64,
    cursor: crate::cursor::Host,
}
struct Input {
    evidence: Evidence,
    point: Point,
    path: Vec<Point>,
    geometry: Geometry,
}
impl Input {
    fn same_target(&self, other: &Self) -> bool {
        self.evidence == other.evidence
            && self.point == other.point
            && self.geometry == other.geometry
            && self.path == other.path
    }
}
impl Desktop {
    fn observe(
        &mut self,
        id: &Identity,
        include: Include,
        rect: Option<[u32; 4]>,
        reply: &mut Value,
    ) -> Result<()> {
        let g = if include != Include::Ax {
            let (jpeg, g, width, height) = id.capture(rect)?;
            reply["frame"] = json!({"width":width,"height":height,"image":STANDARD.encode(jpeg)});
            g
        } else {
            id.geometry()?
        };
        self.refs.clear();
        if include != Include::Screenshot && id.id != 0 {
            let raw = os::elements(id)?.into_iter().filter_map(|el| {
                let point = g.local(el.center());
                if !el.enabled || el.bounds[2] <= 0 || el.bounds[3] <= 0 || g.screen(point).is_err()
                {
                    return None;
                }
                Some(compact::RawElement {
                    handle: el.handle,
                    role: el.role,
                    name: el.name,
                    point,
                    value: el.value,
                    checked: el.checked,
                    focused: el.focused,
                    has_interactive_action: el.has_interactive_action,
                    bounds: [
                        ((el.bounds[0] - g.origin[0]) as f64 / g.scale).round() as i32,
                        ((el.bounds[1] - g.origin[1]) as f64 / g.scale).round() as i32,
                        (el.bounds[2] as f64 / g.scale).round() as i32,
                        (el.bounds[3] as f64 / g.scale).round() as i32,
                    ],
                })
            });
            let elements = compact::compact_elements(raw, |handle| {
                self.next += 1;
                self.refs.insert(self.next, handle);
                format!("@{}", self.next)
            });
            reply["elements"] = Value::Array(elements);
        }
        self.geometry = Some(g);
        self.observation = Some(uuid::Uuid::new_v4().to_string());
        reply["observation"] = json!(self.observation);
        Ok(())
    }
    fn prepare(&self, id: &Identity, g: Geometry, step: &Step, held: &[String]) -> Result<Input> {
        let (action, keys, target, extra): (&'static str, String, Option<&Target>, Vec<&Target>) =
            match step {
                Step::Move { target } => ("move", String::new(), Some(target), Vec::new()),
                Step::Click { target, .. } => ("click", String::new(), Some(target), Vec::new()),
                Step::Drag { from, to, path } => {
                    let mut all: Vec<&Target> = from
                        .iter()
                        .chain(path.iter().flatten())
                        .chain(to.iter())
                        .collect();
                    ensure!(
                        all.len() >= 2,
                        "Drag requires from+to or a path with at least two points"
                    );
                    let first = all.remove(0);
                    ("drag", String::new(), Some(first), all)
                }
                Step::Type { target, submit, .. } => (
                    if *submit { "submit" } else { "type" },
                    String::new(),
                    target.as_ref(),
                    Vec::new(),
                ),
                Step::Scroll { target, .. } => {
                    ("scroll", String::new(), target.as_ref(), Vec::new())
                }
                Step::Press { keys, .. } => (
                    "press",
                    if held.is_empty() {
                        keys.clone()
                    } else {
                        format!("{}+{keys}", held.join("+"))
                    },
                    None,
                    Vec::new(),
                ),
                Step::Hold { target, at } => {
                    let key = target.to_ascii_lowercase();
                    let action = match key.as_str() {
                        "mouse_left" | "mouse_right" | "mouse_middle" => "click",
                        "ctrl" | "control" | "shift" | "alt" | "option" | "cmd" | "win"
                        | "super" | "meta" => "modifier",
                        _ => bail!("Hold requires a modifier or mouse button"),
                    };
                    (action, key, at.as_ref(), Vec::new())
                }
                _ => unreachable!(),
            };
        let actual;
        let window = if id.id == 0 {
            let front = os::front()?;
            let hit = match target {
                Some(Target::Point(p)) => Some(g.screen(*p)?),
                _ if action == "click" || action == "scroll" => Some(g.center()),
                _ => None,
            };
            actual = os::windows(None)?
                .into_iter()
                .find(|w| {
                    w.visible
                        && hit.map_or(Some(w.owner.id) == front, |p| {
                            w.geometry.screen(w.geometry.local(p)).is_ok()
                        })
                })
                .context("No screen target")?
                .owner;
            actual.check()?;
            &actual
        } else {
            id
        };
        let tree = os::elements(window)?;
        let resolve = |t: &Target| -> Result<(Point, Option<&Element>)> {
            match t {
                Target::Point(p) => {
                    let point = g.screen(*p)?;
                    let el = tree.iter().rev().find(|el| el.contains(point));
                    Ok((point, el))
                }
                Target::Id(_) => {
                    let handle = t
                        .id()
                        .and_then(|i| self.refs.get(&i))
                        .context("Stale element")?;
                    let el = tree
                        .iter()
                        .find(|el| el.enabled && el.handle.as_ref() == Some(handle))
                        .context("Element unavailable")?;
                    let p = el.center();
                    g.screen(g.local(p))?;
                    Ok((p, Some(el)))
                }
            }
        };
        let (point, el) = match target {
            Some(t) => resolve(t)?,
            None if action == "click" || action == "scroll" => (
                g.center(),
                tree.iter().rev().find(|e| e.contains(g.center())),
            ),
            None => (g.center(), tree.iter().find(|e| e.focused)),
        };
        let evidence = Evidence {
            action,
            keys,
            application: window.app.clone(),
            anchor: None,
            role: el.map(|e| e.role.clone()).unwrap_or_default(),
            name: el.map(|e| e.name.clone()).unwrap_or_default(),
            secure: el.is_some_and(|e| e.secure),
        };
        let mut path = vec![point];
        for t in extra {
            path.push(resolve(t)?.0);
        }
        Ok(Input {
            evidence,
            point,
            path,
            geometry: g,
        })
    }
}

fn interrupted() -> anyhow::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "Cancelled").into()
}

fn wait(cancel: &CancellationToken, ms: u64) -> Result<()> {
    Handle::current().block_on(async {
        tokio::select! {biased;
            _=cancel.cancelled()=>Err(interrupted()),
            _=tokio::time::sleep(Duration::from_millis(ms))=>Ok(())
        }
    })
}
#[derive(Debug, PartialEq)]
enum DragEvent {
    Move(Point),
    Down(Point),
    Up(Point),
}

fn drag_path(
    points: &[Point],
    cancel: &CancellationToken,
    mut send: impl FnMut(DragEvent) -> Result<()>,
) -> Result<()> {
    let check = || -> Result<()> {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        Ok(())
    };
    let mut last = points[0];
    check()?;
    send(DragEvent::Move(last))?;
    wait(cancel, 8)?;
    check()?;
    send(DragEvent::Down(last))?;
    let result = (|| -> Result<()> {
        wait(cancel, 12)?;
        let segments = points.len() - 1;
        let max_steps = (120 / segments).clamp(3, 18);
        for pair in points.windows(2) {
            check()?;
            let ([x, y], [a, b]) = (pair[0], pair[1]);
            let dx = f64::from(a) - f64::from(x);
            let dy = f64::from(b) - f64::from(y);
            let steps = if segments == 1 {
                12
            } else {
                (dx.hypot(dy).ceil() as usize / 12).clamp(3, max_steps)
            };
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let next = [
                    (f64::from(x) + dx * t).round() as i32,
                    (f64::from(y) + dy * t).round() as i32,
                ];
                check()?;
                send(DragEvent::Move(next))?;
                last = next;
                wait(cancel, if segments == 1 { 15 } else { 6 })?;
            }
            // X11 and Win32 can coalesce motion across a corner.
            if segments > 1 {
                wait(cancel, 16)?;
            }
        }
        check()
    })();
    if let Err(e) = send(DragEvent::Up(last)) {
        let cause = match result {
            Ok(()) => format!("mouse_left UP: {e}"),
            Err(cause) => format!("{cause}; mouse_left UP: {e}"),
        };
        return Err(ToolError::CleanupUnconfirmed(cause).into());
    }
    result
}

#[derive(Default)]
struct HeldState {
    device: os::Device,
    keys: Vec<String>,
}
impl HeldState {
    fn down(&mut self, key: &str, point: Point) -> Result<()> {
        ensure!(!self.keys.iter().any(|k| k == key), "Input already held");
        self.device.edge(key, point, true)?;
        self.keys.push(key.into());
        Ok(())
    }
    fn release(&mut self, key: &str) -> Result<()> {
        let index = self
            .keys
            .iter()
            .position(|k| k == key)
            .context("Input not held")?;
        self.device.release(key)?;
        self.keys.remove(index);
        Ok(())
    }
    fn clear(&mut self) -> Result<()> {
        let mut errors = vec![];
        for key in self.keys.drain(..).rev() {
            if let Err(e) = self.device.release(&key) {
                errors.push(e.to_string())
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join(", "));
        Ok(())
    }
    fn dispatch(&mut self, step: &Step, input: &Input, cancel: &CancellationToken) -> Result<()> {
        let p = input.point;
        match step {
            Step::Move { .. } => self.device.move_to(p),
            Step::Click { button, count, .. } => os::click(p, *button, count.unwrap_or(1)),
            Step::Type {
                text,
                clear,
                submit,
                target,
            } => {
                let front = os::front()?;
                let check = || -> Result<()> {
                    ensure!(!cancel.is_cancelled(), "Cancelled");
                    ensure!(os::front()? == front, "Foreground changed during typing");
                    Ok(())
                };
                if target.is_some() {
                    os::click(p, Button::Left, 1)?;
                    check()?;
                }
                if *clear {
                    os::press("ctrl+a")?;
                    check()?;
                    if text.is_empty() {
                        os::press("backspace")?
                    }
                }
                if !text.is_empty() {
                    os::type_text(text)?
                }
                if *submit {
                    check()?;
                    os::press("enter")?
                }
                Ok(())
            }
            Step::Press {
                keys,
                duration_ms: None,
            } => os::press(keys),
            Step::Press {
                keys,
                duration_ms: Some(ms),
            } => {
                let keys = keys.to_ascii_lowercase();
                ensure!(!keys.contains("mouse_"), "Press requires a keyboard key");
                for k in keys.split('+') {
                    self.down(k, p)?
                }
                wait(cancel, *ms)?;
                for k in keys.split('+').rev() {
                    self.release(k)?
                }
                Ok(())
            }
            Step::Hold { target, .. } => self.down(&target.to_ascii_lowercase(), p),
            Step::Scroll { dx, dy, .. } => os::scroll(p, *dx, *dy),
            Step::Drag { .. } => {
                ensure!(
                    !self.keys.iter().any(|k| k == "mouse_left"),
                    "Input already held"
                );
                drag_path(&input.path, cancel, |event| match event {
                    DragEvent::Move(point) => self.device.move_to(point),
                    DragEvent::Down(point) => self.device.edge("mouse_left", point, true),
                    DragEvent::Up(point) => self.device.edge("mouse_left", point, false),
                })
            }
            _ => unreachable!(),
        }
    }
}
impl Drop for HeldState {
    fn drop(&mut self) {
        if let Err(e) = self.clear() {
            tracing::error!("Failed to release input: {e}")
        }
    }
}

static DEVICE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
impl Desktop {
    pub(super) fn emergency_stopped(&self) -> bool {
        false
    }

    #[cfg(test)]
    pub(super) fn seed_observed_window_for_test(&mut self, window: u32, app: &str, obs: &str) {
        self.current = Some(Identity {
            id: u64::from(window),
            pid: 42,
            generation: None,
            app: app.into(),
        });
        self.observation = Some(obs.into());
    }

    pub(super) fn run(
        &mut self,
        mut request: DesktopRequest,
        safety: Arc<dyn Safety>,
        cancel: CancellationToken,
        preview: PreviewRegistry,
        epoch: NativeEpochId,
        cursor: &crate::cursor::Spec,
    ) -> Result<Value, ToolError> {
        #[cfg(windows)]
        let _dpi = os::DpiAwarenessGuard::enter();
        if let Some(block) = os::session_block() {
            return Ok(json!({
                "executed": 0,
                "results": [],
                "elements": [],
                "unknownStep": null,
                "stop": {"reason": block.reason(), "nextStep": 0},
                "error": block.message(),
            }));
        }
        let rt = Handle::current();
        let cancel = cancel.child_token();
        let mut results = vec![];
        let mut stop = None;
        let mut unknown = None;
        let mut error = None;
        let mut include = request.observe;
        let mut rect = None;
        let mut lock = None;
        let mut held = HeldState::default();
        let mut pre_approved: std::collections::VecDeque<Option<Input>> = Default::default();
        #[cfg(windows)]
        let mut monitor = None;
        let mut state = None;
        let mut initial_geometry = None;
        let mut target = None;
        let mut sent = false;
        let work = (|| -> Result<()> {
            while let Some(step) = request.steps.pop_front() {
                let expected = pre_approved.pop_front().flatten();
                if cancel.is_cancelled() {
                    stop = Some("cancelled");
                    break;
                }
                if matches!(step, Step::Apps | Step::Windows) {
                    results.push(inventory(matches!(step, Step::Apps))?);
                    continue;
                }
                if let Step::Open { app } = step {
                    if target.is_some() {
                        stop = Some("open_requires_new_batch");
                        break;
                    }
                    let info = os::apps()
                        .into_iter()
                        .find(|a| a.name.eq_ignore_ascii_case(&app) || a.bundle_id == app)
                        .context("Unknown application")?;
                    let evidence = Evidence {
                        action: "open",
                        anchor: None,
                        application: info.name.clone(),
                        role: String::new(),
                        name: String::new(),
                        keys: String::new(),
                        secure: false,
                    };
                    match rt.block_on(safety.assess(&evidence))? {
                        Decision::Allow => {}
                        Decision::Confirm if rt.block_on(safety.confirm(&evidence))? => {}
                        Decision::HandOver => {
                            stop = Some("hand_over");
                            break;
                        }
                        Decision::Confirm | Decision::Deny => {
                            stop = Some("denied");
                            break;
                        }
                    }
                    ensure!(!cancel.is_cancelled(), "Cancelled");
                    sent = true;
                    let pid = os::launch(&info)?;
                    sent = false;
                    results.push(json!({"pid":pid,"app":info.name}));
                    let deadline = std::time::Instant::now() + Duration::from_secs(8);
                    loop {
                        let window = os::windows(None)?.into_iter().find(|w| {
                            w.visible && (Some(w.owner.pid) == pid || os::owns(&info, &w.owner))
                        });
                        if let Some(w) = window {
                            results.last_mut().unwrap()["pid"] = json!(w.owner.pid);
                            target = Some(w.owner.bind()?);
                            stop = Some("window_changed");
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            stop = Some("window_unavailable");
                            break;
                        }
                        wait(&cancel, 100)?;
                    }
                    break;
                }
                if target.is_none() {
                    let id = Identity::resolve(request.target.take(), self.current.as_ref())?;
                    let same_target = self.current.as_ref() == Some(&id);
                    if super::is_stale_observation(
                        request.observation.as_deref(),
                        same_target,
                        self.observation.as_deref(),
                        std::iter::once(&step).chain(request.steps.iter()),
                    ) {
                        target = Some(id);
                        stop = Some("stale_observation");
                        break;
                    }
                    state = Some(ContextState::read(&id)?);
                    target = Some(id);
                }
                let id = target.as_ref().unwrap();
                let context = state.as_mut().unwrap();
                let g = match id.geometry() {
                    Ok(g) => g,
                    Err(e) => {
                        stop = Some("window_closed");
                        return Err(e);
                    }
                };
                let coords = match &step {
                    Step::Inspect { .. } => true,
                    Step::Move { target } | Step::Click { target, .. } => {
                        matches!(target, Target::Point(_))
                    }
                    Step::Type { target, .. } | Step::Scroll { target, .. } => {
                        matches!(target, Some(Target::Point(_)))
                    }
                    Step::Hold { at, .. } => matches!(at, Some(Target::Point(_))),
                    Step::Drag { from, to, path } => from
                        .iter()
                        .chain(path.iter().flatten())
                        .chain(to.iter())
                        .any(|t| matches!(t, Target::Point(_))),
                    _ => false,
                };
                let initial = initial_geometry.get_or_insert_with(|| {
                    if self.current.as_ref() == Some(id) {
                        self.geometry.unwrap_or(g)
                    } else {
                        g
                    }
                });
                if coords && *initial != g {
                    stop = Some("geometry_changed");
                    break;
                }
                match step {
                    Step::Observe { include: i } => {
                        include = i;
                        rect = None;
                    }
                    Step::Inspect { rect: r } => {
                        include = Include::Screenshot;
                        rect = Some(r)
                    }
                    Step::Wait { ms } => wait(&cancel, ms)?,
                    Step::Release { ref target } => held.release(&target.to_ascii_lowercase())?,
                    _ => {
                        if self.current.as_ref() != Some(id) {
                            self.refs.clear()
                        }
                        let input = match self.prepare(id, g, &step, &held.keys) {
                            Ok(v) => v,
                            Err(e) => {
                                stop = Some("element_unavailable");
                                return Err(e);
                            }
                        };
                        let recheck = if let Some(expected) = expected {
                            if !input.same_target(&expected) {
                                stop = Some("target_changed");
                                break;
                            }
                            false
                        } else {
                            match rt.block_on(safety.assess(&input.evidence))? {
                                Decision::Deny => {
                                    stop = Some("denied");
                                    break;
                                }
                                Decision::HandOver => {
                                    stop = Some("hand_over");
                                    break;
                                }
                                Decision::Confirm => {
                                    if !held.keys.is_empty() {
                                        stop = Some("confirmation_requires_separate_step");
                                        break;
                                    }
                                    if !rt.block_on(safety.confirm(&input.evidence))? {
                                        stop = Some("denied");
                                        break;
                                    }
                                }
                                Decision::Allow => {}
                            }
                            if lock.is_none()
                                && let Step::Hold {
                                    target: ref key, ..
                                } = step
                            {
                                let mut sim_held = vec![key.to_ascii_lowercase()];
                                for upcoming in &request.steps {
                                    if sim_held.is_empty() {
                                        break;
                                    }
                                    match upcoming {
                                        Step::Apps
                                        | Step::Windows
                                        | Step::Observe { .. }
                                        | Step::Inspect { .. }
                                        | Step::Wait { .. } => pre_approved.push_back(None),
                                        Step::Release { target: rel } => {
                                            let rel = rel.to_ascii_lowercase();
                                            sim_held.retain(|k| k != &rel);
                                            pre_approved.push_back(None);
                                        }
                                        Step::Open { .. } => break,
                                        _ => {
                                            let next_input =
                                                match self.prepare(id, g, upcoming, &sim_held) {
                                                    Ok(v) => v,
                                                    Err(e) => {
                                                        stop = Some("element_unavailable");
                                                        return Err(e);
                                                    }
                                                };
                                            match rt
                                                .block_on(safety.assess(&next_input.evidence))?
                                            {
                                                Decision::Allow => {}
                                                Decision::Deny => {
                                                    stop = Some("denied");
                                                    break;
                                                }
                                                Decision::HandOver => {
                                                    stop = Some("hand_over");
                                                    break;
                                                }
                                                Decision::Confirm => {
                                                    stop =
                                                        Some("confirmation_requires_separate_step");
                                                    break;
                                                }
                                            }
                                            if let Step::Hold {
                                                target: next_key, ..
                                            } = upcoming
                                            {
                                                let next_key = next_key.to_ascii_lowercase();
                                                if !sim_held.iter().any(|k| k == &next_key) {
                                                    sim_held.push(next_key);
                                                }
                                            }
                                            pre_approved.push_back(Some(next_input));
                                        }
                                    }
                                }
                                if stop.is_some() {
                                    pre_approved.clear();
                                    break;
                                }
                            }
                            true
                        };
                        if lock.is_none() {
                            let local = rt.block_on(async {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => bail!("Cancelled"),
                                    guard = DEVICE.lock() => Ok(guard),
                                }
                            })?;
                            lock = Some((
                                #[cfg(windows)]
                                os::DeviceLock::acquire(&cancel)?,
                                local,
                            ));
                            #[cfg(windows)]
                            if monitor.is_none() {
                                monitor = Some(PhysicalStopMonitor::start(cancel.clone())?);
                            }
                        }
                        use cursor_overlay::CursorAction as Cue;
                        let action = match step {
                            Step::Click { .. } => Cue::Click,
                            Step::Type { .. } => Cue::Text,
                            Step::Drag { .. } => Cue::Drag,
                            Step::Scroll { .. } => Cue::Scroll,
                            _ => Cue::Key,
                        };
                        if let Err(e) = rt.block_on(self.cursor.update(
                            cursor,
                            Some(input.point.map(f64::from)),
                            action,
                            (id.id != 0).then_some(id.id),
                        )) {
                            tracing::warn!("Cursor unavailable: {e}")
                        }
                        if let Some(reason) = context.change(&ContextState::read(id)?) {
                            stop = Some(reason);
                            break;
                        }
                        ensure!(!cancel.is_cancelled(), "Cancelled");
                        if id.id != 0 && context.front != Some(id.id) {
                            os::activate(id)?;
                            context.front = Some(id.id);
                        }
                        if os::front()? != context.front {
                            stop = Some("front_window_changed");
                            break;
                        }
                        if id.geometry()? != g {
                            stop = Some("geometry_changed");
                            break;
                        }
                        if recheck {
                            let now = match self.prepare(id, g, &step, &held.keys) {
                                Ok(v) => v,
                                Err(e) => {
                                    stop = Some("element_unavailable");
                                    return Err(e);
                                }
                            };
                            if !now.same_target(&input) {
                                stop = Some("target_changed");
                                break;
                            }
                        }
                        if let Some(block) = os::session_block() {
                            stop = Some(block.reason());
                            error = Some(block.message().to_string());
                            break;
                        }
                        ensure!(!cancel.is_cancelled(), "Cancelled");
                        if matches!(step, Step::Drag { .. }) {
                            os::ensure_drag_start_visible(id.id, input.path[0])?;
                        }
                        sent = true;
                        held.dispatch(&step, &input, &cancel)?;
                        sent = false;
                    }
                }
                results.push(Value::Null);
                if held.keys.is_empty() {
                    held.device = Default::default();
                    lock.take();
                }
                if matches!(
                    step,
                    Step::Click { .. } | Step::Press { .. } | Step::Type { .. } | Step::Drag { .. }
                ) {
                    wait(&cancel, 35)?
                }
                if let Some(reason) = context.change(&ContextState::read(id)?) {
                    stop = Some(reason);
                    break;
                }
            }
            if target.is_none() && results.is_empty() && stop.is_none() {
                target = Some(Identity::resolve(
                    request.target.take(),
                    self.current.as_ref(),
                )?);
            }
            Ok(())
        })();
        let releases = held.clear();
        drop(held);
        drop(lock);
        #[cfg(windows)]
        let stopped = monitor.map(PhysicalStopMonitor::close).transpose();
        if let Err(e) = rt.block_on(self.cursor.remove(&cursor.id)) {
            tracing::warn!("Cursor cleanup failed: {e}")
        }
        releases.map_err(|e| ToolError::CleanupUnconfirmed(e.to_string()))?;
        #[cfg(windows)]
        let physical_stop = stopped
            .map_err(|e| ToolError::CleanupUnconfirmed(e.to_string()))?
            .flatten();
        #[cfg(windows)]
        let interrupt_stop = super::cancel_stop_reason(physical_stop, cancel.is_cancelled());
        #[cfg(not(windows))]
        let interrupt_stop = cancel.is_cancelled().then_some("cancelled");
        if let Err(e) = work {
            if let Some(cleanup @ ToolError::CleanupUnconfirmed(_)) = e.downcast_ref::<ToolError>()
            {
                return Err(cleanup.clone());
            }
            error = Some(e.to_string());
            unknown = sent.then_some(results.len());
            stop.get_or_insert(if let Some(reason) = interrupt_stop {
                reason
            } else if target.is_none() {
                "window_unavailable"
            } else {
                "input_failed"
            });
        }
        if let Some(reason) = interrupt_stop {
            stop = Some(reason);
        }
        let executed = results.len();
        let mut reply =
            json!({"executed":executed,"results":results,"elements":[],"unknownStep":unknown});
        if matches!(stop, Some("dialog_opened" | "front_window_changed")) {
            let id = target.as_ref().unwrap();
            if id.id != 0
                && let Err(e) = id.geometry()
            {
                stop = Some("window_closed");
                error = Some(e.to_string());
            } else {
                target = match id.foreground() {
                    Ok(front) => id.observation_after_focus_change(front),
                    Err(e) => {
                        error = Some(e.to_string());
                        None
                    }
                };
                rect = None;
            }
        }
        if let Some(id) = target {
            let key = id.key();
            reply["target"] = json!(key);
            if stop == Some("stale_observation") {
                if self.current.as_ref() == Some(&id) {
                    reply["observation"] = json!(self.observation);
                }
            } else {
                let closed = stop == Some("window_closed");
                if closed || self.current.as_ref() != Some(&id) {
                    self.refs.clear();
                    self.geometry = None;
                    self.observation = None;
                }
                if closed {
                    preview.remove(epoch, &key);
                    self.current = None;
                } else if !matches!(
                    stop,
                    Some("emergency" | "user_input" | "cancelled" | "denied" | "hand_over")
                ) {
                    preview.register(
                        epoch,
                        key,
                        PreviewKind::App,
                        id.app.clone(),
                        Arc::new(id.clone()),
                    );
                    preview.mode(StageMode::Drive);
                    if include != Include::None
                        && let Err(e) = self.observe(&id, include, rect, &mut reply)
                    {
                        stop.get_or_insert("observation_failed");
                        error = Some(match error {
                            Some(cause) => format!("{cause}; observation: {e}"),
                            None => e.to_string(),
                        })
                    }
                    self.current = Some(id)
                }
            }
        }
        if stop == Some("window_unavailable") {
            let summaries = os::windows(None)
                .map(|ws| {
                    compact::summarize_windows(
                        ws.into_iter()
                            .filter(|w| w.visible)
                            .map(|w| (w.owner.id, w.owner.app, w.title)),
                    )
                })
                .unwrap_or_default();
            reply["windows"] = json!(summaries);
        }
        reply["stop"] = json!(stop.map(
            |reason| json!({"reason":reason,"nextStep":executed+usize::from(unknown.is_some())})
        ));
        reply["error"] = json!(error);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_polyline_releases_at_its_last_vertex() {
        tokio::task::spawn_blocking(|| {
            let mut events = vec![];
            drag_path(
                &[[10, 20], [40, 20], [40, 80]],
                &CancellationToken::new(),
                |event| {
                    events.push(event);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(events[1], DragEvent::Down([10, 20]));
            assert!(events.contains(&DragEvent::Move([40, 20])));
            assert_eq!(events.pop(), Some(DragEvent::Up([40, 80])));
            assert_eq!(events.pop(), Some(DragEvent::Move([40, 80])));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn interrupted_drag_releases_without_another_motion() {
        tokio::task::spawn_blocking(|| {
            let cancel = CancellationToken::new();
            let mut events = vec![];
            let error = drag_path(&[[0, 3], [36, 3], [36, 39]], &cancel, |event| {
                if event == DragEvent::Move([12, 3]) {
                    cancel.cancel();
                }
                events.push(event);
                Ok(())
            })
            .unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::Interrupted
            );
            assert_eq!(
                events,
                [
                    DragEvent::Move([0, 3]),
                    DragEvent::Down([0, 3]),
                    DragEvent::Move([12, 3]),
                    DragEvent::Up([12, 3]),
                ]
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn drag_release_failure_takes_precedence_over_cancellation() {
        tokio::task::spawn_blocking(|| {
            let cancel = CancellationToken::new();
            let error = drag_path(&[[1, 2], [33, 2], [33, 24]], &cancel, |event| {
                match event {
                    DragEvent::Down(_) => cancel.cancel(),
                    DragEvent::Up(_) => bail!("release rejected"),
                    _ => {}
                }
                Ok(())
            })
            .unwrap_err();
            assert!(matches!(error.downcast_ref::<ToolError>(),
                Some(ToolError::CleanupUnconfirmed(cause)) if cause.contains("release rejected")));
        })
        .await
        .unwrap();
    }

    #[test]
    fn focus_change_only_exposes_a_frame_target_from_the_bound_process() {
        let window = |id, pid, generation| Identity {
            id,
            pid,
            generation,
            app: "Editor".into(),
        };
        let original = window(11, 42, Some(100));
        let target = |front| {
            original
                .observation_after_focus_change(Some(front))
                .map(|id| id.key())
        };
        assert_eq!(target(window(12, 42, Some(100))).as_deref(), Some("w12"));
        assert_eq!(target(window(13, 43, Some(100))), None);
        assert_eq!(target(window(14, 42, Some(101))), None);
        assert_eq!(target(window(15, 42, None)), None);
    }

    struct DenySafety;
    impl Safety for DenySafety {
        fn assess<'a>(
            &'a self,
            _evidence: &'a Evidence,
        ) -> futures_util::future::BoxFuture<'a, Result<Decision, ToolError>> {
            Box::pin(async { Ok(Decision::Deny) })
        }
        fn confirm<'a>(
            &'a self,
            _evidence: &'a Evidence,
        ) -> futures_util::future::BoxFuture<'a, Result<bool, ToolError>> {
            Box::pin(async { Ok(false) })
        }
    }

    #[tokio::test]
    async fn stale_observation_preserves_state_and_allows_empty_observe() {
        tokio::task::spawn_blocking(|| {
            let screen = Identity {
                id: 0,
                pid: 0,
                generation: None,
                app: "screen".into(),
            };
            let mut desktop = Desktop {
                current: Some(screen.clone()),
                observation: Some("obs-current".into()),
                ..Default::default()
            };
            let safety: Arc<dyn Safety> = Arc::new(DenySafety);
            let preview = PreviewRegistry::default();
            let epoch = NativeEpochId::new();
            let cursor = crate::cursor::Spec::default();

            // Repeated stale mutating requests must abort without rotating observation.
            for stale in ["obs-stale-1", "obs-stale-2"] {
                let req: DesktopRequest = serde_json::from_value(json!({
                    "target": "screen",
                    "observation": stale,
                    "steps": [{"op": "click", "target": [10, 20]}]
                }))
                .unwrap();
                let reply = desktop
                    .run(
                        req,
                        safety.clone(),
                        CancellationToken::new(),
                        preview.clone(),
                        epoch,
                        &cursor,
                    )
                    .unwrap();
                assert_eq!(reply["executed"], 0);
                assert_eq!(reply["stop"]["reason"], "stale_observation");
                assert_eq!(reply["stop"]["nextStep"], 0);
                assert_eq!(reply["observation"], "obs-current");
                assert_eq!(desktop.observation.as_deref(), Some("obs-current"));
                assert!(desktop.current.as_ref() == Some(&screen));
            }

            // A stale click targeting another window must not clobber the active target or observation.
            let other = Identity {
                id: 42,
                pid: 100,
                generation: Some(1),
                app: "Editor".into(),
            };
            desktop.current = Some(other.clone());
            let cross_target_req: DesktopRequest = serde_json::from_value(json!({
                "target": "screen",
                "observation": "obs-current",
                "steps": [{"op": "click", "target": [10, 20]}]
            }))
            .unwrap();
            let reply = desktop
                .run(
                    cross_target_req,
                    safety.clone(),
                    CancellationToken::new(),
                    preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert_eq!(reply["executed"], 0);
            assert_eq!(reply["stop"]["reason"], "stale_observation");
            assert!(reply.get("observation").is_none_or(Value::is_null));
            assert!(desktop.current.as_ref() == Some(&other));
            assert_eq!(desktop.observation.as_deref(), Some("obs-current"));

            // Empty-step observation request with a stale observation must not be blocked.
            desktop.current = Some(screen);
            let bare_observe: DesktopRequest = serde_json::from_value(json!({
                "target": "screen",
                "observation": "obs-stale",
                "observe": "none"
            }))
            .unwrap();
            let reply = desktop
                .run(
                    bare_observe,
                    safety,
                    CancellationToken::new(),
                    preview,
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert!(reply["stop"].is_null(), "unexpected stop: {reply}");
            assert_eq!(reply["target"], "screen");
        })
        .await
        .unwrap();
    }
}
