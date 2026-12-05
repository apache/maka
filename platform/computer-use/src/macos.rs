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

//! Retained AX elements are the identity for macOS semantic operations. Cua's
//! bounded walker and exact-window checks supply the platform implementation.
pub(crate) mod controller;
pub(crate) mod focus;
pub(crate) mod keyboard;
pub(crate) mod mouse;
pub(crate) mod page_scroll;
pub(crate) mod pasteboard;
pub(crate) mod permission_subject;
pub(crate) mod tcc;
use crate::protocol::*;
use core_foundation::{
    base::{CFEqual, CFGetTypeID, CFRange, CFRelease, TCFType},
    string::CFString,
};
use cua_driver_core::{
    background_input::{
        BackgroundAction, BackgroundInputDecision, ExactWindowTarget, decide_background_input,
    },
    security_prompt::PromptInput,
    walk_budget::WalkBudget,
};
use maka_agent_facts::tools::{NativeToolError, ToolError};
use platform_macos::ax::{
    bindings::*,
    exact_target::{element_window_id, gather_background_facts},
    snapshot::RetainedElement,
    tree::{walk_retained_root, walk_tree_budgeted},
};
use std::collections::HashMap;

unsafe extern "C" {
    fn AXValueGetTypeID() -> core_foundation::base::CFTypeID;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> core_foundation::dictionary::CFDictionaryRef;
}

#[repr(C)]
struct ProcessSerialNumber {
    high_long_of_psn: u32,
    low_long_of_psn: u32,
}

const CURRENT_PROCESS: ProcessSerialNumber = ProcessSerialNumber {
    high_long_of_psn: 0,
    low_long_of_psn: 2, // kCurrentProcess
};
const PROCESS_TRANSFORM_TO_BACKGROUND_APPLICATION: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn TransformProcessType(psn: *const ProcessSerialNumber, transform_state: u32) -> i32;
}

static BACKGROUND_PROCESS_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Keep bundled non-GUI processes (`Maka.app/Contents/MacOS/maka`) out of the
/// macOS Dock before AppKit implicitly checks into LaunchServices.
///
/// Inside a packaged `Maka.app`, `maka` resolves its bundle to the foreground
/// `Maka.app` (`Info.plist` has no `LSUIElement`). Without transforming first,
/// AppKit calls such as `-[NSEvent CGEvent]` or `NSScreen::screens` promote
/// the headless Host to `Foreground`, showing a duplicate unclickable Dock icon.
pub(crate) fn ensure_background_process() {
    use std::sync::{Mutex, atomic::Ordering};

    static GUARD: Mutex<()> = Mutex::new(());
    if BACKGROUND_PROCESS_READY.load(Ordering::Acquire) {
        return;
    }
    let _guard = GUARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if BACKGROUND_PROCESS_READY.load(Ordering::Acquire) {
        return;
    }
    if !platform_macos::session::has_graphic_access() {
        return;
    }
    // SAFETY: `CURRENT_PROCESS` is a static `ProcessSerialNumber` constant
    // valid for the duration of the synchronous `TransformProcessType` call.
    let status = unsafe {
        TransformProcessType(
            &CURRENT_PROCESS,
            PROCESS_TRANSFORM_TO_BACKGROUND_APPLICATION,
        )
    };
    if status == 0 {
        BACKGROUND_PROCESS_READY.store(true, Ordering::Release);
    }
}

pub(crate) async fn ensure_background_process_async() {
    if BACKGROUND_PROCESS_READY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let _ = tokio::task::spawn_blocking(ensure_background_process).await;
}

pub(crate) async fn require_desktop() -> Result<(), ToolError> {
    tokio::task::spawn_blocking(require_desktop_blocking)
        .await
        .map_err(failed)?
}

pub(crate) fn require_desktop_blocking() -> Result<(), ToolError> {
    ensure_background_process();
    tcc::require(tcc::Grant::Accessibility)?;
    use core_foundation::{
        boolean::{CFBooleanGetTypeID, kCFBooleanTrue},
        dictionary::CFDictionaryGetValue,
    };
    // SAFETY: the copied session dictionary and its borrowed values retain
    // their CF types until the dictionary is released below.
    unsafe {
        let session = CGSessionCopyCurrentDictionary();
        if session.is_null() {
            return Err(failed("desktop_unavailable: no interactive macOS session"));
        }
        let key = CFString::new("CGSSessionScreenIsLocked");
        let value = CFDictionaryGetValue(session, key.as_concrete_TypeRef().cast());
        let locked = !value.is_null()
            && CFGetTypeID(value) == CFBooleanGetTypeID()
            && value == kCFBooleanTrue.cast();
        CFRelease(session.cast());
        if locked {
            return Err(failed(
                "desktop_locked: unlock the macOS desktop before native Computer Use",
            ));
        }
    }
    Ok(())
}

pub(crate) struct Target {
    pid: i32,
    window_id: u32,
    window: RetainedElement,
    elements: HashMap<u64, RetainedElement>,
    // Native AX references are confined to their CFRunLoop owner thread.
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Target {
    pub(crate) fn cursor_point(&self, index: u64) -> Result<[f64; 2], ToolError> {
        let element = self.element(index)?;
        let [x, y, width, height] = unsafe { element_screen_rect(element) }
            .ok_or_else(|| failed("cursor target geometry unavailable"))?;
        if width <= 0.0 || height <= 0.0 {
            return Err(failed("cursor target has no visible area"));
        }
        Ok([x + width / 2.0, y + height / 2.0])
    }
    pub(crate) fn geometry(&self) -> Result<cua_driver_contract::WindowBounds, ToolError> {
        let [x, y, width, height] =
            unsafe { element_screen_rect(self.window.as_ptr() as AXUIElementRef) }
                .ok_or_else(|| failed("AX window geometry unavailable"))?;
        Ok(cua_driver_contract::WindowBounds {
            x,
            y,
            width,
            height,
        })
    }
    pub(crate) fn paste(
        &self,
        text: &str,
        html: bool,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<bool, ToolError> {
        self.verify()?;
        let pointer = unsafe {
            platform_macos::ax::exact_target::focused_element_in_window(self.pid, self.window_id)
        }
        .ok_or_else(|| failed("paste requires a focused element in the bound window"))?;
        let element = unsafe {
            let retained = RetainedElement::retain(pointer as usize);
            CFRelease(pointer.cast());
            retained
        };
        let pointer = element.as_ptr() as AXUIElementRef;
        let before = unsafe { copy_string_attr(pointer, "AXValue") }.ok_or_else(|| {
            failed("paste requires an observable editable value; use supported element actions")
        })?;
        let selection = unsafe { read_range(pointer) }.ok_or_else(|| {
            failed("paste requires an observable selection; use typeText or browser tab input")
        })?;
        check_cancelled(cancellation)?;
        // Plain-text paste: try background AXSelectedText replacement first so
        // we neither steal foreground focus nor disturb the user's clipboard.
        if !html {
            let selected_before = unsafe { copy_string_attr(pointer, "AXSelectedText") };
            let ax_ok = unsafe {
                let attr = CFString::new("AXSelectedText");
                let value = CFString::new(text);
                AXUIElementSetAttributeValue(
                    pointer,
                    attr.as_concrete_TypeRef(),
                    value.as_concrete_TypeRef().cast(),
                ) == kAXErrorSuccess
            };
            if ax_ok {
                let changed = unsafe { copy_string_attr(pointer, "AXValue") }
                    .is_some_and(|after| after != before);
                if changed
                    || (text.is_empty() && selection.1 == 0)
                    || selected_before.as_deref() == Some(text)
                {
                    return Ok(true);
                }
            }
        }
        let restore = pasteboard::replace(text, html)?;
        if let Err(error) = check_cancelled(cancellation) {
            restore.restore()?;
            return Err(error);
        }
        // Try background Cmd+V to the exact window before stealing foreground.
        let mut consumed = false;
        if platform_macos::input::skylight::activate_without_raise_with(
            self.pid,
            self.window_id,
            false,
        ) {
            let _ = unsafe { write_range(pointer, selection) };
            if platform_macos::input::keyboard::press_key(self.pid, "v", &["cmd"]).is_ok() {
                let bg_deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
                while std::time::Instant::now() < bg_deadline {
                    if unsafe { copy_string_attr(pointer, "AXValue") }
                        .is_some_and(|after| after != before)
                    {
                        consumed = true;
                        break;
                    }
                    if check_cancelled(cancellation).is_err() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        if consumed {
            return restore.restore();
        }
        if let Err(error) = check_cancelled(cancellation) {
            restore.restore()?;
            return Err(error);
        }
        let posted = platform_macos::input::skylight::with_foreground_hid_activation(
            self.pid,
            self.window_id,
            || {
                // Activation can reset the first responder/selection. Reapply the
                // exact retained field and range inside the foreground interval.
                unsafe {
                    check_cancelled(cancellation)?;
                    if set_bool_attr_true(pointer, "AXFocused") != kAXErrorSuccess {
                        return Err(
                            std::io::Error::other("paste field could not be focused").into()
                        );
                    }
                    check_cancelled(cancellation)?;
                    write_range(pointer, selection)
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                }
                check_cancelled(cancellation)?;
                platform_macos::input::keyboard::press_key_global(
                    PromptInput::Refuse,
                    "v",
                    &["cmd"],
                )
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while posted.is_ok() && std::time::Instant::now() < deadline {
            if unsafe { copy_string_attr(pointer, "AXValue") }.is_some_and(|after| after != before)
            {
                consumed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let restored = restore.restore()?;
        posted.map_err(|error| {
            error
                .downcast::<ToolError>()
                .unwrap_or_else(|error| ToolError::OutcomeUnknown(error.to_string()))
        })?;
        if !consumed {
            return Err(ToolError::OutcomeUnknown("paste did not produce an observable change; inspect the UI before trying another action".into()));
        }
        Ok(restored)
    }
    pub(crate) fn bind(pid: u32, window_id: u64) -> Result<Self, ToolError> {
        let pid = i32::try_from(pid).map_err(failed)?;
        let window_id = u32::try_from(window_id).map_err(failed)?;
        // SAFETY: all copied AX references are released or transferred to an
        // owned RetainedElement. No reference is reconstructed from model data.
        unsafe {
            let app = AXUIElementCreateApplication(pid);
            if app.is_null() {
                return Err(failed("AX application unavailable"));
            }
            AXUIElementSetMessagingTimeout(app, 0.25);
            platform_macos::ax::enablement::ensure_chromium_ax_enabled(pid, app);
            let windows = copy_ax_windows_including(app, pid, window_id);
            CFRelease(app.cast());
            let mut selected = None;
            for window in windows {
                if ax_get_window_id(window) == Some(window_id) {
                    selected = Some(RetainedElement::retain(window as usize));
                }
                CFRelease(window.cast());
            }
            let window = selected.ok_or_else(|| {
                failed("AX window unavailable; the application may be busy or the window closed. Read getAXState again when it is responsive")
            })?;
            Ok(Self {
                pid,
                window_id,
                window,
                elements: HashMap::new(),
                _thread_bound: std::marker::PhantomData,
            })
        }
    }
    pub(crate) fn verify(&self) -> Result<(), ToolError> {
        let fresh = Self::bind(self.pid as u32, self.window_id as u64).map_err(|error| {
            let role = CFString::new("AXRole");
            let mut value = std::ptr::null();
            // SAFETY: this worker owns the retained AX window for the entire
            // read, and releases the copied attribute value before returning.
            let status = unsafe {
                AXUIElementCopyAttributeValue(
                    self.window.as_ptr() as AXUIElementRef,
                    role.as_concrete_TypeRef(),
                    &mut value,
                )
            };
            if !value.is_null() {
                unsafe { CFRelease(value) };
            }
            if status == kAXErrorInvalidUIElement {
                ToolError::Native(Box::new(NativeToolError {
                    name: "AXError".into(),
                    code: status,
                    error_name: "kAXErrorInvalidUIElement".into(),
                    message:
                        "stale_target: retained AX window is no longer valid; bind a current window"
                            .into(),
                }))
            } else {
                failed(format!("{error}; retained AXRole status: {status}"))
            }
        })?;
        // CF equality compares the remote AX identity, not the wrapper pointer.
        if unsafe { CFEqual(self.window.as_ptr() as _, fresh.window.as_ptr() as _) } == 0 {
            return Err(failed("stale_target: window was replaced; bind it again"));
        }
        Ok(())
    }
    pub(crate) fn clear(&mut self) {
        self.elements.clear();
    }
    pub(crate) fn observe(&mut self) -> Result<String, ToolError> {
        self.observe_root(None)
    }

    fn observe_root(&mut self, root: Option<&RetainedElement>) -> Result<String, ToolError> {
        self.elements.clear();
        self.verify()?;
        let tree = match root {
            Some(root) => walk_retained_root(root, None, 30, WalkBudget::new(1500, 2000)),
            None => walk_tree_budgeted(
                self.pid,
                Some(self.window_id),
                None,
                30,
                WalkBudget::new(1500, 2000),
            ),
        };
        if root.is_none()
            && !tree
                .window_scope
                .as_ref()
                .is_some_and(|scope| scope.is_matched())
        {
            return Err(failed("AX window did not resolve"));
        }
        let mut lines = Vec::new();
        for node in tree.nodes {
            let subrole = node.subrole;
            let focused = node.focused == Some(true);
            let index = if let Some(index) = node.element_index {
                // The Cua walker transfers a retained reference for indexed
                // nodes. Own one retain and release the transferred reference.
                unsafe {
                    let element = RetainedElement::retain(node.element_ptr);
                    CFRelease(node.element_ptr as _);
                    self.elements.insert(index as u64, element);
                }
                format!("{index} ")
            } else {
                String::new()
            };
            let name = node
                .title
                .filter(|s| !s.is_empty())
                .or(node.description)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| match subrole.as_deref() {
                    Some("AXCloseButton") => "close button".into(),
                    Some("AXZoomButton") => "zoom button".into(),
                    Some("AXFullScreenButton") => "full screen button".into(),
                    Some("AXMinimizeButton") => "minimize button".into(),
                    _ => String::new(),
                });
            let value = node.value_state.or(node.value).unwrap_or_default();
            lines.push(format!(
                "{}{}{} {:?}{}{}{}{}",
                "  ".repeat(node.depth.min(30)),
                index,
                node.role,
                name,
                if value.is_empty() {
                    String::new()
                } else {
                    format!(" value={value:?}")
                },
                if node.actions.is_empty() {
                    String::new()
                } else {
                    format!(" actions={:?}", node.actions)
                },
                if node.enabled == Some(false) {
                    " [disabled]"
                } else {
                    ""
                },
                if focused { " [focused]" } else { "" }
            ));
        }
        self.verify()?;
        if tree.truncated {
            lines.push("Accessibility tree is incomplete (walk budget reached).".into());
        }
        Ok(lines.join("\n"))
    }
    pub(crate) fn handles(action: &Action) -> bool {
        matches!(
            action,
            Action::SetValue { .. } | Action::SelectText { .. } | Action::Secondary { .. }
        )
    }
    pub(in crate::macos) fn retained_element(
        &self,
        index: u64,
    ) -> Result<RetainedElement, ToolError> {
        self.verify()?;
        let retained = self
            .elements
            .get(&index)
            .ok_or_else(|| failed("stale_element: read getAXState first"))?;
        let element = retained.as_ptr() as AXUIElementRef;
        if unsafe { element_window_id(element) }.is_none()
            && unsafe { in_application_menu(self.pid, element) }
        {
            if unsafe { copy_bool_attr(element, "AXEnabled") } == Some(false) {
                return Err(failed("element is disabled"));
            }
            return Ok(retained.clone());
        }
        // SAFETY: `elements` retains this AX object through the whole operation.
        let facts = gather_background_facts(self.pid, self.window_id, Some(element as usize));
        if let BackgroundInputDecision::Refuse(refusal) = decide_background_input(
            ExactWindowTarget {
                pid: self.pid,
                window_id: self.window_id,
            },
            &facts,
            BackgroundAction::AxSemantic,
        ) {
            return Err(failed(format!("{}: {}", refusal.code, refusal.reason)));
        }
        if !unsafe { element_window_id(element) }.is_some_and(|id| id.is(self.window_id)) {
            return Err(failed("element no longer belongs to this window"));
        }
        if unsafe { copy_bool_attr(element, "AXEnabled") } == Some(false) {
            return Err(failed("element is disabled"));
        }
        Ok(retained.clone())
    }
    fn element(&self, index: u64) -> Result<AXUIElementRef, ToolError> {
        self.retained_element(index)?;
        Ok(self.elements[&index].as_ptr() as AXUIElementRef)
    }
    pub(crate) fn action(
        &mut self,
        action: Action,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<(), ToolError> {
        self.action_inner(action, cancellation, None)
    }

    fn native_action(
        &mut self,
        action: Action,
        cancellation: &tokio_util::sync::CancellationToken,
        focus: &focus::Resource,
    ) -> Result<(), ToolError> {
        self.action_inner(action, cancellation, Some(focus))
    }

    fn action_inner(
        &mut self,
        action: Action,
        cancellation: &tokio_util::sync::CancellationToken,
        focus: Option<&focus::Resource>,
    ) -> Result<(), ToolError> {
        // SAFETY: each pointer comes from `element`, which rechecks the retained
        // target and ancestry; the Session serializes actions and retirement.
        unsafe {
            match action {
                Action::Secondary { index, action } => {
                    let element = self.element(index)?;
                    if let Some(focus) = focus {
                        self.prepare_native_menu(element)?;
                        check_cancelled(cancellation)?;
                        focus.enforce(self.focus_window())?;
                    } else {
                        self.prepare_menu(element, cancellation)?;
                    }
                    if !copy_action_names(element).contains(&action) {
                        return Err(failed(
                            "action_not_exposed: use an action listed in the current AX state",
                        ));
                    }
                    if cancellation.is_cancelled() {
                        return Err(failed(
                            "Computer Use cancelled before accessibility input dispatch",
                        ));
                    }
                    check(perform_action(element, &action))?;
                }
                Action::SetValue { index, value } => {
                    let element = self.element(index)?;
                    if !is_attribute_settable(element, "AXValue") {
                        return Err(failed(
                            "AXValue is not settable; use the element's input or selection actions",
                        ));
                    }
                    if copy_number_attr(element, "AXValue").is_some() {
                        let number: f64 = value.parse().map_err(failed)?;
                        if !number.is_finite() {
                            return Err(failed("value must be finite"));
                        }
                        check_cancelled(cancellation)?;
                        if let Some(focus) = focus {
                            focus.enforce(self.focus_window())?;
                        }
                        check(set_number_attr(element, "AXValue", number))?;
                        if copy_number_attr(element, "AXValue") != Some(number) {
                            return Err(failed("AX value read-back did not match"));
                        }
                    } else {
                        check_cancelled(cancellation)?;
                        if let Some(focus) = focus {
                            focus.enforce(self.focus_window())?;
                        }
                        check(set_string_attr(element, "AXValue", &value))?;
                        let secure = copy_string_attr(element, "AXSubrole").as_deref()
                            == Some("AXSecureTextField");
                        if !secure
                            && copy_string_attr(element, "AXValue").as_deref() != Some(&value)
                        {
                            return Err(failed("AX value read-back did not match"));
                        }
                    }
                }
                Action::SelectText {
                    index,
                    text,
                    options,
                } => {
                    let element = self.element(index)?;
                    if !is_attribute_settable(element, "AXSelectedTextRange") {
                        return Err(failed(
                            "text range selection is unavailable on this element",
                        ));
                    }
                    let value = copy_string_attr(element, "AXValue")
                        .ok_or_else(|| failed("editable text unavailable"))?;
                    let (start, length) = selection(&value, &text, &options)?;
                    let range = (start as isize, length as isize);
                    check_cancelled(cancellation)?;
                    if let Some(focus) = focus {
                        focus.enforce(self.focus_window())?;
                    }
                    write_range(element, range)?;
                    if read_range(element) != Some(range) {
                        return Err(failed("AX selection read-back failed"));
                    }
                }
                _ => return Err(failed("unsupported AX action")),
            }
        }
        Ok(())
    }
    fn focus_window(&self) -> Option<platform_macos::input::native_move::FocusActivationWindow> {
        activation_window(&self.window, self.window_id)
    }

    fn prepare_native_menu(&self, element: AXUIElementRef) -> Result<(), ToolError> {
        if unsafe { element_window_id(element) }.is_some() {
            return Ok(());
        }
        self.verify()?;
        if !unsafe { in_application_menu(self.pid, element) } {
            return Err(failed(
                "stale_element: read getAXState before using this menu",
            ));
        }
        Ok(())
    }

    fn prepare_menu(
        &self,
        element: AXUIElementRef,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<(), ToolError> {
        if unsafe { element_window_id(element) }.is_some() {
            return Ok(());
        }
        // Menu commands belong to the application, but their context is this
        // exact bound window. Keep that context active while a menu is open.
        let focused = || {
            platform_macos::ax::bindings::focused_window_id_of_pid(self.pid)
                .is_some_and(|id| id.is(self.window_id))
                && platform_macos::input::skylight::front_process_matches(self.pid, self.window_id)
                    == Some(true)
        };
        if !focused() {
            check_cancelled(cancellation)?;
            if !platform_macos::input::skylight::make_exact_window_key(self.pid, self.window_id) {
                return Err(failed("menu context could not activate the bound window"));
            }
            check_cancelled(cancellation)?;
            unsafe { check(perform_action(self.window.as_ptr() as _, "AXRaise"))? };
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            while !focused() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !focused() {
                return Err(failed("menu context did not become the bound window"));
            }
        }
        self.verify()?;
        if !unsafe { in_application_menu(self.pid, element) } {
            return Err(failed(
                "stale_element: read getAXState before using this menu",
            ));
        }
        Ok(())
    }
}

fn activation_window(
    window: &RetainedElement,
    window_id: u32,
) -> Option<platform_macos::input::native_move::FocusActivationWindow> {
    let pointer = window.as_ptr() as AXUIElementRef;
    let attribute = CFString::new("AXActivationPoint");
    let mut value = std::ptr::null();
    // SAFETY: the window is retained on this controller owner. Copy follows
    // the AX create rule and every nonnull value is released below.
    let status = unsafe {
        AXUIElementCopyAttributeValue(pointer, attribute.as_concrete_TypeRef(), &mut value)
    };
    let activation_point = if status != kAXErrorSuccess {
        None
    } else if value.is_null() {
        Some(None)
    } else {
        #[repr(C)]
        struct NativePoint {
            x: f64,
            y: f64,
        }
        let mut point = NativePoint { x: 0.0, y: 0.0 };
        let valid = unsafe {
            CFGetTypeID(value) == AXValueGetTypeID()
                && AXValueGetValue(
                    value as _,
                    kAXValueCGPointType,
                    (&mut point as *mut NativePoint).cast(),
                )
        };
        valid.then_some(Some([point.x, point.y]))
    };
    if !value.is_null() {
        unsafe { CFRelease(value) };
    }
    Some(platform_macos::input::native_move::FocusActivationWindow {
        window_id,
        bounds: unsafe { element_screen_rect(pointer) },
        activation_point,
    })
}

// A menu has application scope, never window scope. Compare its current
// retained ancestry with this process's menu bar rather than accepting any
// element that happens to have no AXWindow ancestor.
unsafe fn in_application_menu(pid: i32, element: AXUIElementRef) -> bool {
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        let menu = copy_element_attr(app, "AXMenuBar");
        CFRelease(app.cast());
        let Some(menu) = menu else {
            return false;
        };
        let mut current = RetainedElement::retain(element as usize);
        let mut matched = false;
        let mut ancestors = Vec::<RetainedElement>::new();
        loop {
            let pointer = current.as_ptr() as AXUIElementRef;
            if ancestors.iter().any(|ancestor| {
                CFEqual((ancestor.as_ptr() as AXUIElementRef).cast(), pointer.cast()) != 0
            }) {
                break;
            }
            ancestors.push(RetainedElement::retain(pointer as usize));
            if CFEqual(pointer.cast(), menu.cast()) != 0 {
                matched = true;
                break;
            }
            if copy_string_attr(pointer, "AXRole").as_deref() == Some("AXMenu")
                && !element_screen_rect(pointer).is_some_and(|[_, _, w, h]| w > 0.0 && h > 0.0)
            {
                break;
            }
            let Some(parent) = copy_element_attr(pointer, "AXParent") else {
                break;
            };
            current = RetainedElement::retain(parent as usize);
            CFRelease(parent.cast());
        }
        CFRelease(menu.cast());
        matched
    }
}
unsafe fn read_range(element: AXUIElementRef) -> Option<(isize, isize)> {
    let attribute = CFString::new("AXSelectedTextRange");
    let mut value = std::ptr::null();
    if unsafe {
        AXUIElementCopyAttributeValue(element, attribute.as_concrete_TypeRef(), &mut value)
    } != kAXErrorSuccess
        || value.is_null()
    {
        return None;
    }
    if unsafe { CFGetTypeID(value) != AXValueGetTypeID() } {
        unsafe { CFRelease(value) };
        return None;
    }
    let mut range = CFRange::init(0, 0);
    let valid = unsafe {
        AXValueGetValue(
            value as _,
            kAXValueCFRangeType,
            (&mut range as *mut CFRange).cast(),
        )
    };
    unsafe { CFRelease(value) };
    valid.then_some((range.location, range.length))
}
unsafe fn write_range(element: AXUIElementRef, range: (isize, isize)) -> Result<(), ToolError> {
    let range = CFRange::init(range.0, range.1);
    let value = unsafe { AXValueCreate(kAXValueCFRangeType, (&range as *const CFRange).cast()) };
    if value.is_null() {
        return Err(failed("AX range allocation failed"));
    }
    let attribute = CFString::new("AXSelectedTextRange");
    let result = unsafe {
        AXUIElementSetAttributeValue(element, attribute.as_concrete_TypeRef(), value.cast())
    };
    unsafe { CFRelease(value.cast()) };
    check(result)
}
fn selection(
    value: &str,
    text: &str,
    options: &SelectOptions,
) -> Result<(usize, usize), ToolError> {
    if text.is_empty() {
        return Err(failed("selectText requires nonempty text"));
    }
    let matches: Vec<_> = value
        .char_indices()
        .filter(|(at, _)| {
            value[*at..].starts_with(text)
                && options
                    .prefix
                    .as_ref()
                    .is_none_or(|p| value[..*at].ends_with(p))
                && options
                    .suffix
                    .as_ref()
                    .is_none_or(|s| value[*at + text.len()..].starts_with(s))
        })
        .map(|(at, _)| at)
        .collect();
    if matches.is_empty() {
        return Err(failed(
            "text_not_found: no match for text and prefix/suffix; read getAXState again because the content may have changed",
        ));
    }
    if matches.len() > 1 {
        return Err(failed(
            "ambiguous_text: multiple matches; provide prefix/suffix",
        ));
    }
    let start = value[..matches[0]].encode_utf16().count();
    let length = text.encode_utf16().count();
    Ok(match options.selection_type {
        None | Some(SelectionType::Text) => (start, length),
        Some(SelectionType::CursorBefore) => (start, 0),
        Some(SelectionType::CursorAfter) => (start + length, 0),
    })
}
fn check(status: i32) -> Result<(), ToolError> {
    if status == kAXErrorSuccess {
        Ok(())
    } else {
        Err(failed(format!("AX operation refused ({status})")))
    }
}
fn check_cancelled(cancellation: &tokio_util::sync::CancellationToken) -> Result<(), ToolError> {
    if cancellation.is_cancelled() {
        Err(failed(
            "Computer Use cancelled before accessibility input dispatch",
        ))
    } else {
        Ok(())
    }
}
fn server_error(description: impl std::fmt::Display) -> ToolError {
    ToolError::Native(Box::new(NativeToolError {
        name: "SkyComputerUseError".into(),
        code: -10005,
        error_name: "unknownError".into(),
        message: format!("Computer Use server error -10005: {description}"),
    }))
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_selection_disambiguates_overlaps_and_uses_utf16_offsets() {
        let options = SelectOptions {
            prefix: Some("😀 hello ".into()),
            suffix: None,
            selection_type: Some(SelectionType::Text),
        };
        assert_eq!(
            selection("😀 hello hello!", "hello", &options).unwrap(),
            (9, 5)
        );
        assert!(
            selection("aaa", "aa", &SelectOptions::default())
                .unwrap_err()
                .to_string()
                .contains("ambiguous_text")
        );
        assert!(
            selection("edited", "hello", &SelectOptions::default())
                .unwrap_err()
                .to_string()
                .contains("text_not_found")
        );
        assert!(selection("abc", "", &SelectOptions::default()).is_err());
    }

    #[test]
    fn bundled_process_stays_background_after_appkit_checkin() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::process::{Command, Stdio};

        const CHILD_ENV: &str = "MAKA_MACOS_BACKGROUND_PROCESS_CHILD";
        const READY_SENTINEL: &str = "__MAKA_BACKGROUND_PROCESS_READY__";
        const TEST_NAME: &str =
            "macos::tests::bundled_process_stays_background_after_appkit_checkin";

        if std::env::var_os(CHILD_ENV).is_some() {
            // Mirror Host usage: transform from a worker thread (as spawn_blocking does),
            // then trigger an AppKit LaunchServices check-in.
            std::thread::spawn(ensure_background_process)
                .join()
                .expect("background transform thread panicked");
            // SAFETY: NSScreen is linked through AppKit; +[NSScreen screens] is a
            // standard class method that checks into LaunchServices when uninitialized.
            unsafe {
                let class = objc2::runtime::AnyClass::get(c"NSScreen")
                    .expect("NSScreen class must be linked");
                let _: *mut objc2::runtime::AnyObject = objc2::msg_send![class, screens];
            }
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "\n{READY_SENTINEL}").unwrap();
            stdout.flush().unwrap();
            let mut buf = [0u8; 1];
            let _ = std::io::stdin().read(&mut buf);
            return;
        }

        if !platform_macos::session::has_graphic_access() {
            return;
        }

        let dir = tempfile::tempdir().expect("create temp bundle dir");
        let app = dir.path().join("TestMaka.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).expect("create MacOS dir");
        std::fs::write(
            app.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>maka-desktop-shell</string>
  <key>CFBundleIdentifier</key><string>org.apache.maka.test.background-process</string>
  <key>CFBundleName</key><string>TestMaka</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict>
</plist>
"#,
        )
        .expect("write foreground Info.plist");

        let bundled_exe = app.join("MacOS/maka");
        let current_exe = std::env::current_exe().expect("locate test binary");
        std::fs::copy(&current_exe, &bundled_exe).expect("copy test binary into bundle");

        struct ChildGuard(Option<std::process::Child>);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                if let Some(mut child) = self.0.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        let mut child = ChildGuard(Some(
            Command::new(&bundled_exe)
                .args(["--exact", TEST_NAME, "--nocapture"])
                .env(CHILD_ENV, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn bundled test child"),
        ));

        let stdout = child
            .0
            .as_mut()
            .unwrap()
            .stdout
            .take()
            .expect("child stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut ready = false;
        while reader.read_line(&mut line).expect("read child stdout") > 0 {
            if line.trim_end().ends_with(READY_SENTINEL) {
                ready = true;
                break;
            }
            line.clear();
        }
        assert!(ready, "bundled child exited before signaling READY");

        let pid = child.0.as_ref().unwrap().id().to_string();
        let inspect = Command::new("/usr/bin/lsappinfo")
            .args(["info", "-only", "ApplicationType", &pid])
            .output()
            .expect("run lsappinfo");

        let mut running = child.0.take().unwrap();
        drop(running.stdin.take());
        let status = running.wait().expect("wait for bundled child");
        assert!(status.success(), "bundled child failed: {status}");

        let output = String::from_utf8_lossy(&inspect.stdout);
        assert!(
            inspect.status.success(),
            "lsappinfo failed: {}",
            String::from_utf8_lossy(&inspect.stderr)
        );
        assert!(
            output.contains("BackgroundOnly") && !output.contains("Foreground"),
            "bundled non-GUI process must stay BackgroundOnly, got: {output}"
        );
    }
}
