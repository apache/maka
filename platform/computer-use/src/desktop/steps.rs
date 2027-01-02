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
use crate::{Decision, Evidence, Safety, preview::PreviewKind};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use cua_driver_core::{
    security_prompt::PromptInput, snapshot_store::SnapshotPayload, walk_budget::WalkBudget,
};
use maka_workspace_api::computer::{
    Button, DesktopObserve as Include, DesktopStep as Step, DesktopTarget, StageMode, Target,
};
use platform_macos::{
    ax::{
        bindings as ax, exact_target,
        snapshot::{AxSnapshot, RetainedElement},
        tree::{DEFAULT_MAX_DEPTH, walk_tree_budgeted},
    },
    capture::stream::{FrameGeometry, FrameTarget},
    input::desktop::{
        DesktopBatch, DesktopInput, ElementAction, Route, Stop, TargetedDelivery, UnknownOutcome,
    },
    security_prompt,
    windows::{self, describe_window},
};
use serde_json::json;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::runtime::Handle;
mod frame;
use frame::Source;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct Identity {
    target: FrameTarget,
    pid: i32,
    generation: Option<String>,
    app: String,
}
fn process_generation(pid: i32) -> Option<String> {
    platform_macos::ax::enablement::process_start_stamp(pid)
        .map(|(seconds, micros)| format!("{pid}:{seconds}:{micros}"))
}

impl Identity {
    fn window(id: u32) -> Result<Self> {
        let w = describe_window(id).context("Window closed")?;
        Ok(Self {
            target: FrameTarget::Window(id),
            pid: w.pid,
            generation: process_generation(w.pid),
            app: w.app_name,
        })
    }
    fn check(&self) -> Result<()> {
        if let FrameTarget::Window(id) = self.target {
            ensure!(&Self::window(id)? == self, "Window was replaced")
        }
        Ok(())
    }
    fn key(&self) -> String {
        match self.target {
            FrameTarget::Display(_) => "screen".into(),
            FrameTarget::Window(id) => format!("w{id}"),
        }
    }
    fn resolve(target: Option<DesktopTarget>, current: Option<&Self>) -> Result<Self> {
        let (name, window) = match target {
            None => {
                if let Some(id) = current {
                    id.check()?;
                    return Ok(id.clone());
                }
                (None, None)
            }
            Some(DesktopTarget::Name(name)) if name == "screen" => {
                // SAFETY: CoreGraphics returns a display identifier without taking pointers.
                return Ok(Self {
                    target: FrameTarget::Display(unsafe { CGMainDisplayID() }),
                    pid: 0,
                    generation: None,
                    app: name,
                });
            }
            Some(DesktopTarget::Name(name)) => {
                match name.strip_prefix('w').and_then(|id| id.parse::<u32>().ok()) {
                    Some(id) => (None, Some(id)),
                    None => (Some(name), None),
                }
            }
            Some(DesktopTarget::Window { app, window_id }) => (app, window_id),
        };
        let resolved_app = name.as_deref().and_then(|a| {
            let info = platform_macos::apps::resolve_app_info(a).ok()?;
            let pids: Vec<i32> = info
                .bundle_id
                .as_deref()
                .map(|bundle| {
                    platform_macos::apps::list_running_apps()
                        .into_iter()
                        .filter(|r| r.bundle_id.as_deref() == Some(bundle))
                        .map(|r| r.pid)
                        .collect()
                })
                .unwrap_or_default();
            Some((info.name, pids))
        });
        let matches_app = |app_name: &str, pid: i32| -> bool {
            let Some(query) = name.as_deref() else {
                return true;
            };
            if app_name.eq_ignore_ascii_case(query) {
                return true;
            }
            resolved_app.as_ref().is_some_and(|(resolved_name, pids)| {
                app_name.eq_ignore_ascii_case(resolved_name) || pids.contains(&pid)
            })
        };
        let mut matched_by_title = false;
        let id = if let Some(id) = window {
            id
        } else {
            let visible = windows::visible_windows();
            if let Some(w) = visible
                .iter()
                .find(|w| w.layer == 0 && matches_app(&w.app_name, w.pid))
            {
                w.window_id
            } else if let Some(q) = name.as_deref() {
                let q_lc = q.to_lowercase();
                matched_by_title = true;
                visible
                    .iter()
                    .find(|w| w.layer == 0 && w.title.to_lowercase().contains(&q_lc))
                    .context("No matching window")?
                    .window_id
            } else {
                bail!("No matching window");
            }
        };
        let result = Self::window(id)?;
        if !matched_by_title {
            ensure!(matches_app(&result.app, result.pid), "Window owner changed");
        }
        Ok(result)
    }
}
#[derive(PartialEq, Debug)]
struct ContextState {
    front: Option<(i32, Option<u32>)>,
    focused: Option<(u32, Option<u32>, bool)>,
    modal: Vec<u32>,
}
impl ContextState {
    fn read(id: &Identity) -> Self {
        let active = platform_macos::apps::frontmost_pid();
        let focused = (id.pid != 0)
            .then(|| ax::focused_window_id_of_pid(id.pid))
            .flatten()
            .map(|w| (w.root(), w.own(), w.is_sheet()));
        let front = active.map(|pid| {
            let window = if pid == id.pid {
                focused.map(|f| f.1.unwrap_or(f.0))
            } else {
                ax::focused_window_id_of_pid(pid).map(|w| w.own().unwrap_or(w.root()))
            };
            (pid, window)
        });
        let mut modal = Vec::new();
        if id.pid != 0 {
            // SAFETY: AX create/copy returns owned references. Each is released after its last read.
            unsafe {
                let app = ax::AXUIElementCreateApplication(id.pid);
                if !app.is_null() {
                    let _ = ax::AXUIElementSetMessagingTimeout(app, 0.35);
                    for window in ax::copy_ax_windows(app) {
                        let _ = ax::AXUIElementSetMessagingTimeout(window, 0.35);
                        if (ax::copy_bool_attr(window, "AXModal") == Some(true)
                            || ax::copy_string_attr(window, "AXRole").as_deref() == Some("AXSheet"))
                            && let Some(id) = ax::ax_get_window_id(window)
                        {
                            modal.push(id)
                        }
                        core_foundation::base::CFRelease(window.cast());
                    }
                    core_foundation::base::CFRelease(app.cast());
                }
            }
        }
        Self {
            front,
            focused,
            modal,
        }
    }
    fn change(&self, other: &Self) -> Option<&'static str> {
        if other.modal.iter().any(|w| !self.modal.contains(w)) {
            return Some("dialog_opened");
        }
        if other.focused.is_some() && self.focused.is_some() && self.focused != other.focused
            || other.focused.is_some_and(|w| w.2) && other.focused != self.focused
        {
            return Some("window_changed");
        }
        if let (Some((p, w)), Some((next_pid, next_id))) = (self.front, other.front)
            && (p != next_pid || (w.is_some() && next_id.is_some() && w != next_id))
        {
            return Some("front_window_changed");
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Desktop {
    input: Option<DesktopInput>,
    source: Option<Arc<Source>>,
    observation: Option<String>,
    geometry: Option<FrameGeometry>,
    refs: HashMap<u64, RetainedElement>,
    next: u64,
    pub(super) cursor: Arc<crate::cursor::Host>,
}
impl Desktop {
    pub(super) fn emergency_stopped(&self) -> bool {
        self.input.as_ref().is_some_and(DesktopInput::stopped)
    }

    #[cfg(test)]
    pub(super) fn seed_observed_window_for_test(&mut self, window: u32, app: &str, obs: &str) {
        self.source = Some(Source::for_target(Identity {
            target: FrameTarget::Window(window),
            pid: 42,
            generation: None,
            app: app.into(),
        }));
        self.observation = Some(obs.into());
    }
}
fn visible_window_summaries() -> Vec<maka_workspace_api::computer::ComputerWindowSummary> {
    compact::summarize_windows(
        windows::visible_windows()
            .into_iter()
            .filter(|w| w.layer == 0 && w.bounds.width > 0. && w.bounds.height > 0.)
            .map(|w| (u64::from(w.window_id), w.app_name, w.title)),
    )
}

fn inventory(apps: bool) -> Value {
    if apps {
        let apps = platform_macos::apps::list_running_apps();
        return Value::Array(
            apps.into_iter()
                .map(|app| {
                    json!({
                        "app":app.name,"pid":app.pid,"bundleId":app.bundle_id,"active":app.active
                    })
                })
                .collect(),
        );
    }
    let windows = windows::all_windows();
    Value::Array(
        windows
            .into_iter()
            .filter(|w| w.layer == 0 && (w.is_on_screen || !w.title.is_empty()))
            .map(|w| {
                json!({
                    "windowId":w.window_id,"app":w.app_name,"title":w.title,
                    "target":format!("w{}",w.window_id),"visible":w.is_on_screen,
                    "bounds":[w.bounds.x.round() as i32,w.bounds.y.round() as i32,w.bounds.width.round() as i32,w.bounds.height.round() as i32]
                })
            })
            .collect(),
    )
}
impl Desktop {
    fn elements(&mut self, id: &Identity, g: &FrameGeometry) -> Vec<Value> {
        self.refs.clear();
        let FrameTarget::Window(window) = id.target else {
            return vec![];
        };
        let mut tree_pid = id.pid;
        let mut tree = walk_tree_budgeted(
            id.pid,
            Some(window),
            None,
            DEFAULT_MAX_DEPTH,
            WalkBudget::new(450, 800),
        );
        // macOS XPC file dialogs (Open and Save Panel Service) render controls in an
        // out-of-process window overlapping the host app's empty sheet shell.
        if tree.nodes.is_empty()
            && let Some(xpc) = windows::all_windows().into_iter().find(|w| {
                w.pid != id.pid
                    && w.app_name
                        .eq_ignore_ascii_case("Open and Save Panel Service")
                    && w.bounds.width > 0.
                    && w.bounds.height > 0.
                    && w.bounds.x < g.bounds.x + g.bounds.width
                    && w.bounds.x + w.bounds.width > g.bounds.x
                    && w.bounds.y < g.bounds.y + g.bounds.height
                    && w.bounds.y + w.bounds.height > g.bounds.y
            })
        {
            tree_pid = xpc.pid;
            tree = walk_tree_budgeted(
                xpc.pid,
                Some(xpc.window_id),
                None,
                DEFAULT_MAX_DEPTH,
                WalkBudget::new(450, 800),
            );
        }
        struct FocusedGuard(Option<ax::AXUIElementRef>);
        impl Drop for FocusedGuard {
            fn drop(&mut self) {
                if let Some(el) = self.0 {
                    // SAFETY: focused_element_of_pid returns a retained AXUIElementRef.
                    unsafe {
                        core_foundation::base::CFRelease(el as core_foundation::base::CFTypeRef)
                    };
                }
            }
        }
        // SAFETY: focused_element_of_pid returns an owned AXUIElementRef released by FocusedGuard.
        let focused_el = FocusedGuard(unsafe { ax::focused_element_of_pid(tree_pid) });
        let snapshot = AxSnapshot::from_nodes(&tree.nodes);
        let raw = tree.nodes.into_iter().filter_map(|node| {
            let [x, y, w, h] = node.frame?;
            if node.enabled == Some(false) || w <= 0. || h <= 0. {
                return None;
            }
            let point = [x + w / 2. - g.bounds.x, y + h / 2. - g.bounds.y];
            if g.screen_point(point).is_err() {
                return None;
            }
            let bounds = [
                (x - g.bounds.x).round() as i32,
                (y - g.bounds.y).round() as i32,
                w.round() as i32,
                h.round() as i32,
            ];
            let name = node
                .title
                .or(node.description)
                .or(node.placeholder)
                .unwrap_or_default();
            let raw_val = node
                .value_description
                .or(node.value)
                .or(node.value_state)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let checked = if node.element_index.is_some() {
                match node.role.as_str() {
                    "AXCheckBox" | "AXRadioButton" | "AXSwitch" => raw_val
                        .as_deref()
                        .and_then(|v| match v {
                            "1" | "true" => Some(true),
                            "0" | "false" => Some(false),
                            _ => None,
                        })
                        .or(node.selected),
                    _ => None,
                }
            } else {
                None
            };
            let value = if checked.is_some() { None } else { raw_val };
            let focused = node.element_index.is_some()
                && focused_el.0.is_some_and(|focused| {
                    node.element_ptr != 0
                        // SAFETY: focused is retained by FocusedGuard and node.element_ptr is retained by snapshot.
                        && unsafe {
                            core_foundation::base::CFEqual(
                                focused as core_foundation::base::CFTypeRef,
                                node.element_ptr as core_foundation::base::CFTypeRef,
                            )
                        } != 0
                });
            // Only AXShowMenu is passive context-menu chrome; any other standard
            // action (including AXScroll* and AXPress) or custom action makes even
            // an unnamed container genuinely interactive and must be preserved.
            let has_interactive_action = compact::macos_has_interactive_action(
                &node.actions,
                !node.custom_actions.is_empty(),
            );
            Some(compact::RawElement {
                handle: node.element_index,
                role: node.role,
                name,
                point,
                value,
                checked,
                focused,
                has_interactive_action,
                bounds,
            })
        });
        compact::compact_elements(raw, |index| {
            self.next += 1;
            self.refs.insert(
                self.next,
                snapshot.retain(index).expect("AX snapshot index"),
            );
            format!("@{}", self.next)
        })
    }
}
struct Hit<'a> {
    point: [f64; 2],
    element: Option<&'a RetainedElement>,
}
fn locate<'a>(
    refs: &'a HashMap<u64, RetainedElement>,
    target: &Target,
    g: &FrameGeometry,
    id: &Identity,
) -> Result<Hit<'a>> {
    match target {
        Target::Point(p) => {
            g.screen_point(*p).with_context(|| {
                format!(
                    "Point [{}, {}] outside frame {}x{}",
                    p[0],
                    p[1],
                    g.bounds.width.round() as u32,
                    g.bounds.height.round() as u32
                )
            })?;
            Ok(Hit {
                point: *p,
                element: None,
            })
        }
        Target::Id(_) => {
            let element = target
                .id()
                .and_then(|i| refs.get(&i))
                .context("Stale element")?;
            ensure!(element.observed_identity_is_current(), "Element changed");
            let ptr = element.as_ptr() as ax::AXUIElementRef;
            // SAFETY: the retained snapshot owns ptr through both reads.
            let (x, y) = unsafe {
                ensure!(
                    ax::copy_bool_attr(ptr, "AXEnabled") != Some(false),
                    "Disabled element"
                );
                ensure!(
                    matches!(id.target,FrameTarget::Window(w) if exact_target::element_window_id(ptr).is_some_and(|v|v.is(w))),
                    "Element moved to another window"
                );
                ax::element_screen_center(ptr).context("No element bounds")?
            };
            let point = [x - g.bounds.x, y - g.bounds.y];
            g.screen_point(point)?;
            Ok(Hit {
                point,
                element: Some(element),
            })
        }
    }
}
fn targets(step: &Step) -> Vec<&Target> {
    match step {
        Step::Move { target } | Step::Click { target, .. } => vec![target],
        Step::Type { target, .. } | Step::Scroll { target, .. } => target.iter().collect(),
        Step::Hold { at, .. } => at.iter().collect(),
        Step::Drag { from, to, path } => from
            .iter()
            .chain(path.iter().flatten())
            .chain(to.iter())
            .collect(),
        _ => Vec::new(),
    }
}
fn action_element<'a>(step: &Step, hits: &[Hit<'a>]) -> Option<&'a RetainedElement> {
    match step {
        Step::Click {
            button: Button::Left,
            count: None | Some(1),
            ..
        }
        | Step::Type { .. } => hits.first()?.element,
        _ => None,
    }
}
fn evidence(
    step: &Step,
    id: &Identity,
    point: Option<[f64; 2]>,
    element: Option<&RetainedElement>,
) -> Result<Evidence> {
    let (action, keys) = match step {
        Step::Move { .. } => ("move", String::new()),
        Step::Press { keys, .. } => ("press", keys.clone()),
        Step::Type { submit: true, .. } => ("submit", String::new()),
        Step::Type { .. } => ("type", String::new()),
        Step::Click { .. } => ("click", String::new()),
        Step::Drag { .. } => ("drag", String::new()),
        Step::Scroll { .. } => ("scroll", String::new()),
        Step::Hold { target, .. } if target.starts_with("mouse") => ("click", target.clone()),
        _ => ("modifier", String::new()),
    };
    let actual;
    let window = if matches!(id.target, FrameTarget::Display(_)) {
        let w = windows::visible_windows()
            .into_iter()
            .find(|w| {
                w.layer == 0
                    && match point {
                        Some([x, y]) => {
                            x >= w.bounds.x
                                && y >= w.bounds.y
                                && x < w.bounds.x + w.bounds.width
                                && y < w.bounds.y + w.bounds.height
                        }
                        None => true,
                    }
            })
            .context("No screen input target")?;
        actual = Identity::window(w.window_id)?;
        &actual
    } else {
        id
    };
    let pid = window.pid;
    let secure = security_prompt::refuse_pid(PromptInput::Refuse, pid).is_err()
        || match point {
            Some([x, y]) => security_prompt::refuse_point(PromptInput::Refuse, x, y).is_err(),
            None => security_prompt::refuse_frontmost_keys(PromptInput::Refuse).is_err(),
        };
    let mut e = Evidence {
        action,
        keys,
        application: window.app.clone(),
        anchor: point,
        role: String::new(),
        name: String::new(),
        secure,
    };
    // SAFETY: the snapshot owns the borrowed element. Only AX copy results need releasing.
    unsafe {
        let mut read = |ptr| {
            e.role = ax::copy_string_attr(ptr, "AXRole").unwrap_or_default();
            e.secure |=
                ax::copy_string_attr(ptr, "AXSubrole").as_deref() == Some("AXSecureTextField");
            e.name = ax::copy_string_attr(ptr, "AXTitle")
                .or_else(|| ax::copy_string_attr(ptr, "AXDescription"))
                .unwrap_or_default();
        };
        if let Some(element) = element {
            read(element.as_ptr() as ax::AXUIElementRef);
        } else if let Some(ptr) = match point {
            Some([x, y]) => ax::element_at_screen_position(pid, x, y),
            None => ax::focused_element_of_pid(pid),
        } {
            read(ptr);
            core_foundation::base::CFRelease(ptr.cast());
        }
    }
    Ok(e)
}

struct Prepared<'a> {
    evidence: Option<Evidence>,
    geometry: FrameGeometry,
    hits: Vec<Hit<'a>>,
    center: [f64; 2],
}

impl Prepared<'_> {
    fn same_target(&self, other: &Self) -> bool {
        self.evidence == other.evidence
            && self.geometry == other.geometry
            && self
                .hits
                .iter()
                .map(|h| h.point)
                .eq(other.hits.iter().map(|h| h.point))
    }
}

fn dispatch(
    batch: &mut DesktopBatch<'_>,
    step: &Step,
    hits: &[Hit<'_>],
    center: [f64; 2],
) -> Result<()> {
    let hit = hits.first();
    let element = action_element(step, hits);
    match step {
        Step::Move { .. } => batch.move_to(hit.unwrap().point),
        Step::Click { button, count, .. } => {
            let hit = hit.unwrap();
            if let Some(el) = element {
                return batch.element(el, ElementAction::Press);
            }
            use platform_macos::input::desktop::Button as B;
            batch.click(
                hit.point,
                match button {
                    Button::Left => B::Left,
                    Button::Middle => B::Middle,
                    Button::Right => B::Right,
                },
                count.unwrap_or(1),
            )
        }
        Step::Type {
            text,
            clear,
            submit,
            ..
        } => {
            if let Some(el) = element
                && *clear
            {
                batch.element(el, ElementAction::SetValue(text.clone()))?;
                if *submit {
                    batch.element(el, ElementAction::Focus)?
                }
            } else {
                if let Some(hit) = hit {
                    if let Some(el) = element {
                        batch.element(el, ElementAction::Focus)?
                    } else {
                        batch.click(hit.point, platform_macos::input::desktop::Button::Left, 1)?
                    }
                }
                if *clear {
                    batch.press("cmd+a", None)?;
                    if text.is_empty() {
                        batch.press("backspace", None)?
                    }
                }
                if !text.is_empty() {
                    batch.type_text(text)?
                }
            }
            if *submit {
                batch.press("Enter", None)?
            }
            Ok(())
        }
        Step::Press { keys, duration_ms } => batch.press(keys, *duration_ms),
        Step::Hold { target, .. } => {
            let point = target
                .starts_with("mouse_")
                .then(|| hit.map_or(center, |h| h.point));
            batch.hold_at(target, point)
        }
        Step::Release { target } => batch.release(target),
        Step::Scroll { dx, dy, .. } => batch.scroll(hit.map_or(center, |h| h.point), *dx, *dy),
        Step::Drag { .. } => {
            let points: Vec<[f64; 2]> = hits.iter().map(|h| h.point).collect();
            ensure!(
                points.len() >= 2,
                "Drag requires from+to or a path with at least two points"
            );
            batch.drag_path(&points)
        }
        Step::Wait { ms } => batch.wait(Duration::from_millis(*ms)),
        _ => unreachable!(),
    }
}
fn track_held(held: &mut Vec<String>, step: &Step) {
    match step {
        Step::Hold { target, .. } => held.push(target.clone()),
        Step::Release { target } => held.retain(|h| h != target),
        _ => {}
    }
}
static DEVICE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
impl Desktop {
    pub fn run(
        &mut self,
        mut request: DesktopRequest,
        safety: Arc<dyn Safety>,
        cancel: CancellationToken,
        preview: PreviewRegistry,
        epoch: NativeEpochId,
        cursor: &crate::cursor::Spec,
    ) -> Result<Value, ToolError> {
        crate::macos::ensure_background_process();
        let rt = Handle::current();

        let authorize = |ev: &Evidence| -> Result<Option<&'static str>, ToolError> {
            Ok(match rt.block_on(safety.assess(ev))? {
                Decision::Allow => None,
                Decision::HandOver => Some("hand_over"),
                Decision::Deny => Some("denied"),
                Decision::Confirm => {
                    if let Err(e) = rt.block_on(self.cursor.remove(&cursor.id)) {
                        tracing::warn!("Cursor retirement failed: {e}")
                    }
                    (!rt.block_on(safety.confirm(ev))?).then_some("denied")
                }
            })
        };
        let mut results = vec![];
        let mut stop = None;
        let mut error = None;
        let mut unknown = None;
        let mut include = request.observe;
        let mut rect = None;
        let mut pure_inventory = true;
        while let Some(step) = request.steps.front() {
            match step {
                Step::Apps | Step::Windows => results.push(inventory(matches!(step, Step::Apps))),
                Step::Open { app } => {
                    pure_inventory = false;
                    let info = platform_macos::apps::resolve_app_info(app).map_err(failed)?;
                    let launch = Evidence {
                        action: "open",
                        anchor: None,
                        application: info.name.clone(),
                        name: String::new(),
                        role: String::new(),
                        keys: String::new(),
                        secure: false,
                    };
                    if let Some(reason) = authorize(&launch)? {
                        return Ok(
                            json!({"executed":results.len(),"stop":{"reason":reason,"nextStep":results.len()},"results":results,"elements":[]}),
                        );
                    }

                    if cancel.is_cancelled() {
                        return Err(failed("App launch cancelled"));
                    }
                    let bundle = info
                        .bundle_id
                        .context("Application bundle is missing")
                        .map_err(failed)?;
                    let pid = platform_macos::apps::launch_app(&bundle).map_err(failed)?;
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                    let window_id = loop {
                        match windows::resolve_main_window_id(pid) {
                            Ok(w) => break Ok(Some(w)),
                            Err(e) => {
                                if cancel.is_cancelled() {
                                    return Err(failed("App launch cancelled"));
                                }
                                if tokio::time::Instant::now() >= deadline {
                                    break Err(e);
                                }
                                rt.block_on(async {
                                    tokio::select! {
                                        _ = cancel.cancelled() => {}
                                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                                    }
                                });
                            }
                        }
                    };
                    let window_id = match window_id {
                        Ok(w) => w,
                        Err(e) => {
                            results.push(json!({"pid":pid,"app":info.name}));
                            return Ok(compact::window_unavailable_reply(
                                results,
                                e.to_string(),
                                visible_window_summaries(),
                            ));
                        }
                    };
                    let target_key = window_id.map(|w| format!("w{w}"));
                    results.push(json!({"pid":pid,"app":info.name,"target":target_key}));
                    request.target = Some(DesktopTarget::Window {
                        app: Some(info.name),
                        window_id,
                    });
                    request.steps.pop_front();
                    if let Some(Step::Observe { include: i }) = request.steps.front() {
                        include = *i;
                        results.push(Value::Null);
                        request.steps.pop_front();
                    }
                    if !request.steps.is_empty() {
                        stop = Some("window_changed");
                    }
                    break;
                }
                _ => {
                    pure_inventory = false;
                    break;
                }
            }
            request.steps.pop_front();
        }
        if pure_inventory && !results.is_empty() && request.steps.is_empty() && stop.is_none() {
            return Ok(json!({"executed":results.len(),"results":results,"elements":[]}));
        }
        let mut id = match Identity::resolve(request.target, self.source.as_ref().map(|s| &s.id)) {
            Ok(id) => id,
            Err(e) => {
                return Ok(compact::window_unavailable_reply(
                    results,
                    e.to_string(),
                    visible_window_summaries(),
                ));
            }
        };
        let mut key = id.key();
        let same_target = self.source.as_ref().is_some_and(|s| s.id == id);
        if stop.is_none()
            && super::is_stale_observation(
                request.observation.as_deref(),
                same_target,
                self.observation.as_deref(),
                request.steps.iter(),
            )
        {
            let executed = results.len();
            let current_observation = same_target.then(|| self.observation.clone()).flatten();
            return Ok(json!({
                "target": key,
                "executed": executed,
                "results": results,
                "stop": { "reason": "stale_observation", "nextStep": executed },
                "unknownStep": Value::Null,
                "observation": current_observation,
                "frame": Value::Null,
                "elements": [],
                "error": Value::Null,
            }));
        }
        let mut source = Source::for_target(id.clone());
        if !same_target {
            self.refs.clear();
            self.observation = None;
            self.geometry = None
        }
        self.source = Some(source.clone());
        preview.register(
            epoch,
            key.clone(),
            PreviewKind::App,
            id.app.clone(),
            Arc::new(frame::Window(source.clone())),
        );
        let pixels = !matches!(include, Include::Ax | Include::None)
            || request.steps.iter().any(|s| {
                matches!(
                    s,
                    Step::Inspect { .. }
                        | Step::Observe {
                            include: Include::Auto | Include::Both | Include::Screenshot
                        }
                )
            });
        let mut stream = if pixels { source.subscribe() } else { None };
        let mut geometry = FrameGeometry {
            bounds: id.target.bounds().map_err(failed)?,
            display_scale: self.geometry.as_ref().map_or(1., |g| g.display_scale),
        };
        if stream.is_some()
            && let Some(f) = rt
                .block_on(source.latest(&mut stream, &cancel, None))
                .map_err(failed)?
        {
            geometry = f.geometry.clone()
        }
        let mut state = ContextState::read(&id);
        let mut mode = match id.target {
            FrameTarget::Display(_) => StageMode::Drive,
            FrameTarget::Window(_) => StageMode::Background,
        };
        preview.mode(mode);
        let mut last_action = None;
        while stop.is_none() && !request.steps.is_empty() {
            if cancel.is_cancelled() {
                stop = Some("cancelled");
                break;
            }
            match request.steps.front().unwrap() {
                Step::Observe { include: i } => {
                    include = *i;
                    rect = None;
                    self.refs.clear();
                }
                Step::Inspect { rect: r } => {
                    if self.geometry.as_ref().is_some_and(|g| g != &geometry) {
                        stop = Some("geometry_changed");
                        break;
                    }
                    rect = Some(*r);
                    include = Include::Screenshot;
                }
                Step::Apps | Step::Windows => {
                    results.push(inventory(matches!(request.steps.front(), Some(Step::Apps))));
                    request.steps.pop_front();
                    continue;
                }
                Step::Open { .. } => {
                    stop = Some("open_requires_new_batch");
                    break;
                }
                Step::Wait { ms } => {
                    rt.block_on(async{tokio::select!{_=cancel.cancelled()=>stop=Some("cancelled"),_=tokio::time::sleep(Duration::from_millis(*ms))=>{}}});
                    if stop.is_some() {
                        break;
                    }
                    stop = state.change(&ContextState::read(&id));
                }
                _ => {
                    let prepare = |step: &Step,
                                   held: &[String],
                                   stop: &mut Option<&'static str>|
                     -> Result<_> {
                        let step_targets = targets(step);
                        if matches!(step, Step::Drag { .. }) && step_targets.len() < 2 {
                            bail!("Drag requires from+to or a path with at least two points");
                        }
                        let now = FrameGeometry {
                            bounds: id.target.bounds()?,
                            display_scale: stream
                                .as_ref()
                                .map(|s| s.latest())
                                .transpose()?
                                .flatten()
                                .map_or(geometry.display_scale, |f| f.geometry.display_scale),
                        };
                        if step_targets.iter().any(|t| matches!(t, Target::Point(_)))
                            && self.geometry.as_ref().unwrap_or(&geometry) != &now
                        {
                            *stop = Some("geometry_changed");
                            bail!("Target geometry changed");
                        }
                        let hits = step_targets
                            .iter()
                            .map(|t| locate(&self.refs, t, &now, &id))
                            .collect::<Result<Vec<_>>>()
                            .inspect_err(|_| *stop = Some("element_unavailable"))?;
                        let center = [now.bounds.width / 2., now.bounds.height / 2.];
                        let point = hits.first().map(|h| h.point).or_else(|| {
                                matches!(step, Step::Hold { target, .. } if target.starts_with("mouse_"))
                                    .then_some(center)
                            });
                        let screen = point.map(|p| now.screen_point(p)).transpose()?;
                        let evidence = if !matches!(step, Step::Wait { .. } | Step::Release { .. })
                        {
                            let mut ev = evidence(step, &id, screen, action_element(step, &hits))?;
                            if ev.anchor.is_none() {
                                ev.anchor = Some(now.screen_point(center)?);
                            }
                            if ev.action == "press" && !held.is_empty() {
                                ev.keys = format!("{}+{}", held.join("+"), ev.keys)
                            }

                            Some(ev)
                        } else {
                            None
                        };
                        Ok(Prepared {
                            evidence,
                            geometry: now,
                            hits,
                            center,
                        })
                    };
                    let mut sent = false;
                    let mut run = || -> Result<()> {
                        let mut held = Vec::new();
                        let mut approved = Vec::new();
                        for step in &request.steps {
                            if matches!(
                                step,
                                Step::Apps
                                    | Step::Windows
                                    | Step::Observe { .. }
                                    | Step::Inspect { .. }
                                    | Step::Open { .. }
                            ) {
                                break;
                            }
                            ensure!(!cancel.is_cancelled(), "Cancelled");
                            let proof = prepare(step, &held, &mut stop)?;
                            if let Some(ev) = &proof.evidence
                                && let Some(reason) = authorize(ev)?
                            {
                                stop = Some(reason);
                                return Ok(());
                            }
                            approved.push(proof);
                            track_held(&mut held, step);
                            if held.is_empty() {
                                break;
                            }
                        }
                        held.clear();
                        let input = match &mut self.input {
                            Some(i) => i,
                            None => self.input.insert(DesktopInput::listen().context(
                                "macOS desktop input requires Input Monitoring or Accessibility permission",
                            )?),
                        };
                        let Some(_device) = rt.block_on(async {
                            tokio::select! {biased;_=cancel.cancelled()=>None,g=DEVICE.lock()=>Some(g)}
                        }) else {
                            stop = Some("cancelled");
                            return Ok(());
                        };
                        let work = |batch: &mut DesktopBatch<'_>| -> Result<()> {
                            let token = batch.cancellation();
                            let cancelled = cancel.clone();
                            let guard = rt.spawn(async move {
                                cancelled.cancelled().await;
                                token.cancel();
                            });
                            let _guard = tokio_util::task::AbortOnDropHandle::new(guard);

                            for previous in approved {
                                let step = request.steps.front().unwrap();
                                batch.check()?;
                                ensure!(!cancel.is_cancelled(), "Cancelled");
                                if let Some(ev) = &previous.evidence {
                                    use cursor_overlay::CursorAction as Cue;
                                    let action = match step {
                                        Step::Click { .. } => Cue::Click,
                                        Step::Drag { .. } => Cue::Drag,
                                        Step::Type { .. } => Cue::Text,
                                        Step::Scroll { .. } => Cue::Scroll,
                                        _ => Cue::Key,
                                    };
                                    let window = match id.target {
                                        FrameTarget::Window(w) => Some(w as u64),
                                        _ => None,
                                    };
                                    if let Err(e) = rt.block_on(
                                        self.cursor.update(cursor, ev.anchor, action, window),
                                    ) {
                                        tracing::warn!("Cursor unavailable: {e}")
                                    }
                                }

                                if id.check().is_err() {
                                    stop = Some("window_closed");
                                    break;
                                }
                                let current = prepare(step, &held, &mut stop)?;
                                if !current.same_target(&previous) {
                                    stop = Some("target_changed");
                                    break;
                                }
                                batch.check()?;
                                if let Some(reason) = state.change(&ContextState::read(&id)) {
                                    stop = Some(reason);
                                    break;
                                }
                                ensure!(!cancel.is_cancelled(), "Cancelled");
                                let route = batch.route()?;
                                sent = true;
                                dispatch(batch, step, &current.hits, current.center)?;
                                sent = false;
                                if !matches!(step, Step::Wait { .. }) {
                                    last_action = Some(Instant::now());
                                }

                                track_held(&mut held, step);
                                results.push(Value::Null);
                                request.steps.pop_front();
                                let actual = batch.route()?;
                                mode = match actual {
                                    Route::Drive => StageMode::Drive,
                                    Route::Background(_) => StageMode::Background,
                                };
                                preview.mode(mode);
                                if actual == Route::Drive && route != Route::Drive {
                                    let active = ContextState::read(&id);
                                    if matches!(id.target,FrameTarget::Window(w) if active.front==Some((id.pid,Some(w))))
                                    {
                                        state.front = active.front
                                    }
                                }
                                if !request.steps.is_empty()
                                    && !matches!(request.steps.front(), Some(Step::Wait { .. }))
                                {
                                    batch.pace()?
                                }
                                if id.check().is_err() {
                                    stop = Some("window_closed");
                                    break;
                                }
                                if let Some(reason) = state.change(&ContextState::read(&id)) {
                                    stop = Some(reason);
                                    break;
                                }
                            }
                            Ok(())
                        };
                        input.batch(id.target, &geometry, TargetedDelivery::Auto, work)
                    };
                    if let Err(e) = run() {
                        if e.downcast_ref::<UnknownOutcome>().is_some() || sent {
                            unknown = Some(results.len())
                        }
                        stop.get_or_insert(match e.downcast_ref::<Stop>() {
                            Some(Stop::Emergency) => "emergency",
                            Some(Stop::UserInput) => "user_input",
                            Some(Stop::Cancelled) => "cancelled",
                            None if unknown.is_some() => "outcome_unknown",
                            None if cancel.is_cancelled() => "cancelled",
                            None => "step_failed",
                        });
                        error = Some(e.to_string());
                        break;
                    }
                    continue;
                }
            }
            results.push(Value::Null);
            request.steps.pop_front();
        }
        if let Err(e) = rt.block_on(self.cursor.remove(&cursor.id)) {
            tracing::warn!("Cursor retirement failed: {e}")
        }
        if matches!(
            stop,
            Some("window_changed" | "front_window_changed" | "dialog_opened")
        ) && id.pid != 0
        {
            let current = ContextState::read(&id);
            let replacement = current
                .modal
                .iter()
                .find(|w| !state.modal.contains(w))
                .copied()
                .or_else(|| {
                    current
                        .focused
                        .filter(|w| Some(*w) != state.focused)
                        .and_then(|w| w.1)
                })
                .or_else(|| {
                    current
                        .front
                        .filter(|(pid, _)| *pid == id.pid)
                        .and_then(|(_, w)| w)
                });
            if let Some(window) = replacement
                && id.target != FrameTarget::Window(window)
                && let Some(actual) = describe_window(window)
                && actual.pid == id.pid
                && process_generation(actual.pid) == id.generation
            {
                id.target = FrameTarget::Window(window);
                key = id.key();
                source = Source::for_target(id.clone());
                self.source = Some(source.clone());
                self.observation = None;
                self.geometry = None;
                self.refs.clear();
                stream = if pixels { source.subscribe() } else { None };
                preview.register(
                    epoch,
                    key.clone(),
                    PreviewKind::App,
                    id.app.clone(),
                    Arc::new(frame::Window(source.clone())),
                );
                preview.mode(mode);
            }
        }
        if stop == Some("window_closed") {
            preview.remove(epoch, &key);
            self.source = None;
            self.refs.clear();
            self.geometry = None;
            self.observation = None;
        }
        let mut elements = vec![];
        let mut frame = Value::Null;
        let mut observation = None;
        if !cancel.is_cancelled()
            && !matches!(
                stop,
                Some("window_closed" | "emergency" | "user_input" | "denied" | "hand_over")
            )
            && include != Include::None
        {
            let capture = (|| -> Result<()> {
                geometry.bounds = id.target.bounds()?;
                if include != Include::Ax {
                    let latest = rt.block_on(source.latest(&mut stream, &cancel, last_action))?;
                    if let Some(f) = &latest {
                        geometry = f.geometry.clone()
                    }
                    let (bytes, w, h) = source.encode(latest, rect)?;
                    frame = json!({"width":w,"height":h,"image":base64::engine::general_purpose::STANDARD.encode(bytes)});
                }
                if include != Include::Screenshot {
                    elements = self.elements(&id, &geometry)
                }
                observation = Some(uuid::Uuid::new_v4().to_string());
                self.observation = observation.clone();
                self.geometry = Some(geometry);
                Ok(())
            })();
            if let Err(e) = capture {
                stop.get_or_insert("observation_failed");
                error = Some(match error {
                    Some(cause) => format!("{cause}; observation: {e}"),
                    None => e.to_string(),
                })
            }
        }
        let executed = results.len();
        Ok(
            json!({"target":key,"executed":executed,"results":results,"stop":stop.map(|reason|json!({"reason":reason,"nextStep":executed+usize::from(unknown.is_some())})),"unknownStep":unknown,"observation":observation,"frame":frame,"elements":elements,"error":error}),
        )
    }
}

#[test]
#[ignore = "requires an interactive macOS desktop with Input Monitoring and Accessibility"]
fn background_input_survives_the_same_motion_that_stops_drive() -> Result<()> {
    use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton};

    let window = windows::visible_windows()
        .into_iter()
        .find(|w| w.layer == 0)
        .context("requires a visible window")?;
    let mut input = DesktopInput::listen()?;
    let mut exercise = |target: FrameTarget, expected| {
        let geometry = FrameGeometry {
            bounds: target.bounds()?,
            display_scale: 1.,
        };
        input.batch(target, &geometry, TargetedDelivery::Auto, |batch| {
            assert_eq!(batch.route()?, expected);
            for _ in 0..4 {
                let point = CGEvent::location(CGEvent::new(None).as_deref());
                let event = CGEvent::new_mouse_event(
                    None,
                    CGEventType::MouseMoved,
                    point,
                    CGMouseButton::Left,
                )
                .context("create mouse motion")?;
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
                batch.wait(Duration::from_millis(35))?;
            }
            batch.wait(Duration::from_millis(100))
        })
    };
    exercise(
        FrameTarget::Window(window.window_id),
        Route::Background(window.pid),
    )?;
    // SAFETY: CoreGraphics returns the main display ID by value.
    let display = FrameTarget::Display(unsafe { CGMainDisplayID() });
    let stop = exercise(display, Route::Drive).unwrap_err();
    assert_eq!(stop.downcast_ref::<Stop>(), Some(&Stop::UserInput));
    assert!(!input.stopped());
    Ok(())
}

#[cfg(test)]
mod stale_observation_tests {
    use super::*;
    use maka_workspace_api::computer::DesktopRequest as Request;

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
    async fn stale_observation_does_not_rotate_and_read_only_observe_always_passes() {
        tokio::task::spawn_blocking(|| {
            let mut desktop = Desktop::default();
            let preview = PreviewRegistry::default();
            let epoch = NativeEpochId::new();
            let cursor = crate::cursor::Spec::default();

            let safety: Arc<dyn Safety> = Arc::new(DenySafety);
            let initial_req: Request = serde_json::from_value(json!({
                "target": "screen",
                "observe": "ax"
            }))
            .unwrap();
            let initial = desktop
                .run(
                    initial_req,
                    safety.clone(),
                    CancellationToken::new(),
                    preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert!(
                initial["stop"].is_null(),
                "initial observe failed: {initial}"
            );
            let obs_1 = initial["observation"]
                .as_str()
                .expect("initial observation ID")
                .to_string();
            assert_eq!(desktop.observation.as_deref(), Some(obs_1.as_str()));

            // Repeated stale mutating calls must reject without rotating self.observation.
            for stale in ["obs-stale-1", "obs-stale-2"] {
                let stale_click: Request = serde_json::from_value(json!({
                    "target": "screen",
                    "observation": stale,
                    "steps": [{"op": "click", "target": [10, 20]}]
                }))
                .unwrap();
                let reply = desktop
                    .run(
                        stale_click,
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
                assert_eq!(reply["observation"], obs_1);
                assert!(reply["frame"].is_null());
                assert_eq!(desktop.observation.as_deref(), Some(obs_1.as_str()));
            }

            // Mixed [observe, click] with a stale observation still aborts before any step runs.
            let mixed_req: Request = serde_json::from_value(json!({
                "target": "screen",
                "observation": "obs-stale-mixed",
                "steps": [
                    {"op": "observe", "include": "ax"},
                    {"op": "click", "target": [10, 20]}
                ]
            }))
            .unwrap();
            let mixed_reply = desktop
                .run(
                    mixed_req,
                    safety.clone(),
                    CancellationToken::new(),
                    preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert_eq!(mixed_reply["executed"], 0);
            assert_eq!(mixed_reply["stop"]["reason"], "stale_observation");
            assert_eq!(desktop.observation.as_deref(), Some(obs_1.as_str()));

            // Pure read-only requests with a stale observation must never be blocked.
            let bare_observe: Request = serde_json::from_value(json!({
                "target": "screen",
                "observation": "obs-stale-bare",
                "observe": "ax"
            }))
            .unwrap();
            let bare_reply = desktop
                .run(
                    bare_observe,
                    safety.clone(),
                    CancellationToken::new(),
                    preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert!(
                bare_reply["stop"].is_null(),
                "bare observe blocked: {bare_reply}"
            );
            let obs_2 = bare_reply["observation"]
                .as_str()
                .expect("fresh observation from bare observe")
                .to_string();
            assert_ne!(obs_2, obs_1);

            let explicit_observe: Request = serde_json::from_value(json!({
                "target": "screen",
                "observation": "obs-stale-explicit",
                "steps": [{"op": "windows"}, {"op": "observe", "include": "ax"}]
            }))
            .unwrap();
            let explicit_reply = desktop
                .run(
                    explicit_observe,
                    safety.clone(),
                    CancellationToken::new(),
                    preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert!(
                explicit_reply["stop"].is_null(),
                "windows+observe blocked: {explicit_reply}"
            );
            assert_eq!(explicit_reply["executed"], 2);
            let obs_3 = explicit_reply["observation"]
                .as_str()
                .expect("fresh observation from explicit observe")
                .to_string();
            assert_ne!(obs_3, obs_2);

            // Cross-target stale click must not clobber the active source or observation.
            let other_id = Identity {
                target: FrameTarget::Window(999_999),
                pid: 42,
                generation: None,
                app: "Other".into(),
            };
            desktop.source = Some(Source::for_target(other_id.clone()));
            let cross_target_req: Request = serde_json::from_value(json!({
                "target": "screen",
                "observation": obs_3,
                "steps": [{"op": "click", "target": [10, 20]}]
            }))
            .unwrap();
            let cross_reply = desktop
                .run(
                    cross_target_req,
                    safety,
                    CancellationToken::new(),
                    preview,
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert_eq!(cross_reply["executed"], 0);
            assert_eq!(cross_reply["stop"]["reason"], "stale_observation");
            assert!(cross_reply["observation"].is_null());
            assert!(desktop.source.as_ref().is_some_and(|s| s.id == other_id));
            assert_eq!(desktop.observation.as_deref(), Some(obs_3.as_str()));
        })
        .await
        .unwrap();
    }
}
