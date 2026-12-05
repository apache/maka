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

//! macOS AppKit implementation of multi-instance status items.
//!
//! All AppKit state lives in the main-thread `STORE` and is strictly isolated
//! from Maka's primary tray item (`nsh-platform-macos/src/tray.rs`).

use crate::status_items::{
    MAX_ITEMS_PER_OWNER, PreparedIcon, PreparedMenuItem, PreparedUpsert, Registry,
    StatusItemLength, UpsertError, UpsertOutcome, next_op_seq,
};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_engine::{HostCall, HostSender};
use nsh_platform_macos::objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBitmapFormat, NSBitmapImageRep, NSCellImagePosition,
    NSControlStateValueOff, NSControlStateValueOn, NSDeviceRGBColorSpace, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventPhase, NSEventType, NSImage, NSMenu, NSMenuItem, NSScreen,
    NSSquareStatusItemLength, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString};
use serde_json::json;
use std::{cell::RefCell, ptr::NonNull};

struct ButtonTargetIvars {
    owner: String,
    id: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MakaStatusItemButtonTarget"]
    #[ivars = ButtonTargetIvars]
    struct StatusItemButtonTarget;

    unsafe impl NSObjectProtocol for StatusItemButtonTarget {}

    impl StatusItemButtonTarget {
        #[unsafe(method(statusItemClicked:))]
        fn clicked(&self, _sender: Option<&NSObject>) {
            let mtm = self.mtm();
            let ivars = self.ivars();
            handle_button_click(mtm, &ivars.owner, &ivars.id);
        }
    }
);

impl StatusItemButtonTarget {
    fn new(mtm: MainThreadMarker, owner: String, id: String) -> Retained<Self> {
        let this = mtm
            .alloc::<Self>()
            .set_ivars(ButtonTargetIvars { owner, id });
        // SAFETY: `NSObject::init` on freshly allocated main-thread target.
        unsafe { msg_send![super(this), init] }
    }
}

struct MenuTargetIvars {
    owner: String,
    status_id: String,
    item_id: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MakaStatusItemMenuTarget"]
    #[ivars = MenuTargetIvars]
    struct StatusItemMenuTarget;

    unsafe impl NSObjectProtocol for StatusItemMenuTarget {}

    impl StatusItemMenuTarget {
        #[unsafe(method(statusMenuItemSelected:))]
        fn selected(&self, _sender: Option<&NSObject>) {
            let ivars = self.ivars();
            handle_menu_select(&ivars.owner, &ivars.status_id, &ivars.item_id);
        }
    }
);

impl StatusItemMenuTarget {
    fn new(
        mtm: MainThreadMarker,
        owner: String,
        status_id: String,
        item_id: String,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(MenuTargetIvars {
            owner,
            status_id,
            item_id,
        });
        // SAFETY: `NSObject::init` on freshly allocated main-thread target.
        unsafe { msg_send![super(this), init] }
    }
}

struct LiveItem {
    status: Retained<NSStatusItem>,
    button_target: Retained<StatusItemButtonTarget>,
    menu: Option<Retained<NSMenu>>,
    sender: HostSender,
    observe_click: bool,
    observe_scroll: bool,
    visible: bool,
}

impl Drop for LiveItem {
    fn drop(&mut self) {
        if let Some(mtm) = MainThreadMarker::new()
            && let Some(button) = self.status.button(mtm)
        {
            // SAFETY: clear weak target/action pointers before releasing the status item.
            unsafe {
                button.setTarget(None);
                button.setAction(None);
                button.setMenu(None);
            }
        }
        self.status.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}

struct Store {
    registry: Registry<LiveItem>,
    scroll_monitor: Option<Retained<AnyObject>>,
}

impl Store {
    fn new() -> Self {
        Self {
            registry: Registry::new(MAX_ITEMS_PER_OWNER),
            scroll_monitor: None,
        }
    }

    fn take_removed_scroll_monitor_if_unused(&mut self) -> Option<Retained<AnyObject>> {
        let need_monitor = self.registry.values().any(|item| item.observe_scroll);
        if !need_monitor {
            return self.scroll_monitor.take();
        }
        None
    }

    fn needs_scroll_monitor_install(&self) -> bool {
        self.scroll_monitor.is_none() && self.registry.values().any(|item| item.observe_scroll)
    }
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::new());
}

pub(crate) fn upsert_async(
    generation: u64,
    op_seq: u64,
    prepared: PreparedUpsert,
    sender: HostSender,
    call: HostCall,
) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            call.reject("statusItems.upsert must execute on AppKit main thread");
            return;
        };
        if sender.is_closed() {
            call.reject("the engine is closing");
            return;
        }
        let item_id = prepared.id.clone();
        match upsert_on_main(mtm, generation, op_seq, prepared, sender) {
            Ok(outcome) => call.resolve(json!({
                "supported": true,
                "id": item_id,
                "created": matches!(outcome, UpsertOutcome::Created),
            })),
            Err(error) => call.reject(error),
        }
    });
}

pub(crate) fn remove_async(op_seq: u64, owner: String, id: String, call: HostCall) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("statusItems.remove must execute on AppKit main thread");
            return;
        }
        let (removed_item, removed_monitor) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            let item = store.registry.remove(&owner, &id, op_seq);
            let monitor = store.take_removed_scroll_monitor_if_unused();
            (item, monitor)
        });
        let removed = removed_item.is_some();
        drop(removed_item);
        remove_monitor(removed_monitor);
        call.resolve(json!({
            "supported": true,
            "removed": removed,
        }));
    });
}

pub(crate) fn clear_owner_async(op_seq: u64, owner: String, call: HostCall) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("statusItems.clear must execute on AppKit main thread");
            return;
        }
        let (removed_items, removed_monitor) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            let items = store.registry.clear_owner(&owner, op_seq);
            let monitor = store.take_removed_scroll_monitor_if_unused();
            (items, monitor)
        });
        let count = removed_items.len();
        drop(removed_items);
        remove_monitor(removed_monitor);
        call.resolve(json!({
            "supported": true,
            "removed": count,
        }));
    });
}

pub(crate) fn clear_generation_async(generation: u64) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let (removed_items, removed_monitor) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            let items = store.registry.clear_generation(generation);
            let monitor = store.take_removed_scroll_monitor_if_unused();
            (items, monitor)
        });
        drop(removed_items);
        remove_monitor(removed_monitor);
    });
}

/// Immediately removes every status item and any scroll monitor on the main
/// thread. Called during AppKit shutdown and disconnect/reconnect barriers.
pub(crate) fn clear_all() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let op_seq = next_op_seq();
    let (removed_items, removed_monitor) = STORE.with(|store| {
        let mut store = store.borrow_mut();
        let items = store.registry.clear_all(op_seq);
        let monitor = store.scroll_monitor.take();
        (items, monitor)
    });
    drop(removed_items);
    remove_monitor(removed_monitor);
}

fn upsert_on_main(
    mtm: MainThreadMarker,
    generation: u64,
    op_seq: u64,
    prepared: PreparedUpsert,
    sender: HostSender,
) -> Result<UpsertOutcome, String> {
    if STORE.with(|store| {
        store
            .borrow()
            .registry
            .is_stale_upsert(&prepared.owner, &prepared.id, op_seq)
    }) {
        return Ok(UpsertOutcome::Stale);
    }

    // Build icon image before mutating registry so invalid icons (e.g., unknown
    // SF Symbol names) fail without creating or corrupting a status item.
    let image = match prepared.icon.as_ref() {
        Some(icon) => Some(build_image(icon)?),
        None => None,
    };

    let owner = prepared.owner.clone();
    let id = prepared.id.clone();

    let (result, removed_monitor, needs_install) = STORE.with(|store| {
        let mut store = store.borrow_mut();
        let result = store.registry.upsert_with(
            owner.clone(),
            id.clone(),
            generation,
            op_seq,
            || {
                let status = NSStatusBar::systemStatusBar()
                    .statusItemWithLength(status_length(prepared.length));
                let button_target = StatusItemButtonTarget::new(mtm, owner.clone(), id.clone());
                let mut live = LiveItem {
                    status,
                    button_target,
                    menu: None,
                    sender: sender.clone(),
                    observe_click: prepared.observe_click,
                    observe_scroll: prepared.observe_scroll,
                    visible: prepared.visible,
                };
                apply_item(mtm, &mut live, &prepared, image.as_deref());
                Ok::<LiveItem, String>(live)
            },
            |existing| {
                existing.sender = sender.clone();
                apply_item(mtm, existing, &prepared, image.as_deref());
                Ok(())
            },
        );
        let removed_monitor = store.take_removed_scroll_monitor_if_unused();
        let needs_install = store.needs_scroll_monitor_install();
        (result, removed_monitor, needs_install)
    });

    remove_monitor(removed_monitor);
    if needs_install {
        install_scroll_monitor();
    }

    match result {
        Ok(outcome) => Ok(outcome),
        Err(UpsertError::LimitExceeded { owner, max }) => Err(format!(
            "statusItems owner '{owner}' exceeded maximum of {max} active items"
        )),
        Err(UpsertError::Create(error)) => Err(error),
    }
}

fn status_length(length: StatusItemLength) -> f64 {
    match length {
        StatusItemLength::Variable => NSVariableStatusItemLength,
        StatusItemLength::Square => NSSquareStatusItemLength,
        StatusItemLength::Fixed { points } => points,
    }
}

fn apply_item(
    mtm: MainThreadMarker,
    item: &mut LiveItem,
    spec: &PreparedUpsert,
    image: Option<&NSImage>,
) {
    item.status.setLength(status_length(spec.length));
    item.status.setVisible(spec.visible);
    item.visible = spec.visible;
    item.observe_click = spec.observe_click;
    item.observe_scroll = spec.observe_scroll;

    item.menu = (!spec.menu.is_empty()).then(|| build_menu(mtm, &spec.owner, &spec.id, &spec.menu));

    if let Some(button) = item.status.button(mtm) {
        let title_str = spec.title.as_deref().unwrap_or("");
        button.setTitle(&NSString::from_str(title_str));
        button.setImage(image);
        let image_position = match (image.is_some(), title_str.is_empty()) {
            (true, true) => NSCellImagePosition::ImageOnly,
            (true, false) => NSCellImagePosition::ImageLeft,
            (false, _) => NSCellImagePosition::NoImage,
        };
        button.setImagePosition(image_position);
        let tooltip = spec.tooltip.as_deref().map(NSString::from_str);
        button.setToolTip(tooltip.as_deref());
        let label = spec.accessibility_label.as_deref().map(NSString::from_str);
        button.setAccessibilityLabel(label.as_deref());

        let direct_menu = item.menu.is_some() && !item.observe_click;
        if direct_menu {
            item.status.setMenu(item.menu.as_deref());
            // SAFETY: clearing target/action lets AppKit open the attached status menu directly.
            unsafe {
                button.setMenu(None);
                button.setTarget(None);
                button.setAction(None);
            }
        } else {
            item.status.setMenu(None);
            // SAFETY: button_target and menu are retained on `item` for at least as long as `status`.
            unsafe {
                button.setMenu(item.menu.as_deref());
                button.setTarget(Some(&item.button_target));
                button.setAction(Some(sel!(statusItemClicked:)));
            }
            let _ = button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        }
    }
}

fn build_menu(
    mtm: MainThreadMarker,
    owner: &str,
    status_id: &str,
    items: &[PreparedMenuItem],
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::new());
    menu.setAutoenablesItems(false);
    for item in items {
        match item {
            PreparedMenuItem::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            PreparedMenuItem::Item {
                id,
                label,
                enabled,
                checked,
                submenu,
            } => {
                if !submenu.is_empty() {
                    // SAFETY: creating a submenu holder item with no action selector.
                    let holder = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(label),
                            None,
                            &NSString::new(),
                        )
                    };
                    holder.setEnabled(*enabled);
                    let child = build_menu(mtm, owner, status_id, submenu);
                    holder.setSubmenu(Some(&child));
                    menu.addItem(&holder);
                } else {
                    let target = StatusItemMenuTarget::new(
                        mtm,
                        owner.to_owned(),
                        status_id.to_owned(),
                        id.clone(),
                    );
                    // SAFETY: `statusMenuItemSelected:` is implemented by `StatusItemMenuTarget`,
                    // which is strongly retained by `menu_item` via `setRepresentedObject:`
                    // (acyclic: target holds only Rust Strings) so an open menu remains
                    // interactive even if `upsert` replaces `LiveItem.menu` mid-tracking.
                    let menu_item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(label),
                            Some(sel!(statusMenuItemSelected:)),
                            &NSString::new(),
                        )
                    };
                    // SAFETY: `menu_item` strongly retains `target` as its `representedObject`,
                    // keeping the weak `target` pointer valid for the lifetime of `menu_item`.
                    unsafe {
                        menu_item.setRepresentedObject(Some(&target));
                        menu_item.setTarget(Some(&target));
                    }
                    menu_item.setEnabled(*enabled);
                    menu_item.setState(if *checked {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                    menu.addItem(&menu_item);
                }
            }
        }
    }
    menu
}

fn build_image(icon: &PreparedIcon) -> Result<Retained<NSImage>, String> {
    match icon {
        PreparedIcon::Rgba {
            width,
            height,
            pixels,
            point_width,
            point_height,
            template,
        } => {
            let expected = (*width as usize)
                .checked_mul(*height as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or("icon raster dimensions overflowed")?;
            if pixels.len() != expected {
                return Err("icon raster buffer length mismatch".into());
            }
            let bytes_per_row = (*width as isize)
                .checked_mul(4)
                .ok_or("icon raster stride overflowed")?;
            // SAFETY: passing null planes asks AppKit to allocate its own bitmap
            // backing store with premultiplied 8-bit RGBA format.
            let rep = unsafe {
                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    std::ptr::null_mut(),
                    *width as isize,
                    *height as isize,
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    NSBitmapFormat::empty(),
                    bytes_per_row,
                    32,
                )
            }
            .ok_or("failed to allocate NSBitmapImageRep for SVG icon")?;

            let src_stride = (*width as usize)
                .checked_mul(4)
                .ok_or("icon raster stride overflowed")?;
            let actual_bytes_per_row = rep.bytesPerRow();
            let dst_stride = usize::try_from(actual_bytes_per_row)
                .map_err(|_| "NSBitmapImageRep reported negative bytesPerRow")?;
            if dst_stride < src_stride {
                return Err("NSBitmapImageRep bytesPerRow is smaller than RGBA row width".into());
            }
            let dst = rep.bitmapData();
            if dst.is_null() {
                return Err("NSBitmapImageRep returned a null bitmap buffer".into());
            }
            if actual_bytes_per_row == bytes_per_row {
                // SAFETY: `rep` owns an allocated buffer of `bytes_per_row * height == pixels.len()` bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(pixels.as_ptr(), dst, pixels.len());
                }
            } else {
                for row in 0..(*height as usize) {
                    // SAFETY: `row < height`, `src_stride <= dst_stride`, and `rep` owns
                    // `dst_stride * height` bytes while `pixels` holds `src_stride * height` bytes.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            pixels.as_ptr().add(row * src_stride),
                            dst.add(row * dst_stride),
                            src_stride,
                        );
                    }
                }
            }

            let image =
                NSImage::initWithSize(NSImage::alloc(), NSSize::new(*point_width, *point_height));
            image.addRepresentation(&rep);
            image.setTemplate(*template);
            Ok(image)
        }
        PreparedIcon::Png {
            bytes,
            point_width,
            point_height,
            template,
        } => {
            let data = NSData::with_bytes(bytes);
            let rep = NSBitmapImageRep::imageRepWithData(&data)
                .ok_or("failed to decode PNG icon bytes")?;
            let size = NSSize::new(*point_width, *point_height);
            let image = NSImage::initWithSize(NSImage::alloc(), size);
            image.addRepresentation(&rep);
            image.setTemplate(*template);
            Ok(image)
        }
        PreparedIcon::Symbol {
            name,
            accessibility_description,
            template,
        } => {
            let description = accessibility_description.as_deref().map(NSString::from_str);
            let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(name),
                description.as_deref(),
            )
            .ok_or_else(|| format!("unknown SF Symbol: '{name}'"))?;
            image.setTemplate(*template);
            Ok(image)
        }
    }
}

fn handle_button_click(mtm: MainThreadMarker, owner: &str, id: &str) {
    let event = NSApplication::sharedApplication(mtm).currentEvent();
    let flags = event
        .as_ref()
        .map(|e| e.modifierFlags())
        .unwrap_or_else(NSEventModifierFlags::empty);
    let secondary = event.as_ref().is_some_and(|e| {
        matches!(
            e.r#type(),
            NSEventType::RightMouseUp | NSEventType::RightMouseDown
        ) || flags.contains(NSEventModifierFlags::Control)
    });

    let snapshot = STORE.with(|store| {
        let store = store.borrow();
        let item = store.registry.get(owner, id)?;
        Some((
            item.sender.clone(),
            item.status.clone(),
            item.menu.clone(),
            item.observe_click,
        ))
    });
    let Some((sender, status, menu, observe_click)) = snapshot else {
        return;
    };

    if secondary && let Some(menu) = menu {
        // Temporarily attach the menu to the status item so AppKit tracks and
        // highlights it natively, then restore according to current state.
        status.setMenu(Some(&menu));
        if let Some(button) = status.button(mtm) {
            // SAFETY: synthetic click with no sender; returns once the menu closes.
            unsafe { button.performClick(None) };
        }
        STORE.with(|store| {
            let store = store.borrow();
            let direct_menu = store
                .registry
                .get(owner, id)
                .filter(|item| std::ptr::eq(&*item.status, &*status) && !item.observe_click)
                .and_then(|item| item.menu.as_deref());
            status.setMenu(direct_menu);
        });
        return;
    }

    if !observe_click {
        return;
    }

    let bounds = item_bounds(&status, mtm);
    let _ = sender.send(
        "statusItems.click",
        json!({
            "owner": owner,
            "id": id,
            "button": if secondary { "right" } else { "left" },
            "modifiers": {
                "shift": flags.contains(NSEventModifierFlags::Shift),
                "control": flags.contains(NSEventModifierFlags::Control),
                "option": flags.contains(NSEventModifierFlags::Option),
                "command": flags.contains(NSEventModifierFlags::Command),
            },
            "bounds": bounds,
        }),
    );
}

fn handle_menu_select(owner: &str, status_id: &str, item_id: &str) {
    let sender = STORE.with(|store| {
        store
            .borrow()
            .registry
            .get(owner, status_id)
            .map(|item| item.sender.clone())
    });
    if let Some(sender) = sender {
        let _ = sender.send(
            "statusItems.menuSelect",
            json!({
                "owner": owner,
                "id": status_id,
                "itemId": item_id,
            }),
        );
    }
}

fn install_scroll_monitor() {
    let block = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit supplies a live event for the duration of the monitor callback.
        let ev = unsafe { event.as_ref() };
        if let Some(mtm) = MainThreadMarker::new() {
            dispatch_scroll_event(mtm, ev);
        }
        event.as_ptr()
    });
    // SAFETY: monitor passes every event through unchanged and is removed when
    // the last scroll observer unregisters or on clear_all.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &block)
    };
    if let Some(monitor) = monitor {
        let replaced = STORE.with(|store| store.borrow_mut().scroll_monitor.replace(monitor));
        remove_monitor(replaced);
    }
}

fn remove_monitor(monitor: Option<Retained<AnyObject>>) {
    if let Some(monitor) = monitor {
        // SAFETY: `monitor` was created by `NSEvent::addLocalMonitorForEventsMatchingMask_handler`.
        unsafe { NSEvent::removeMonitor(&monitor) };
    }
}

fn dispatch_scroll_event(mtm: MainThreadMarker, event: &NSEvent) {
    let event_window = event.window(mtm);
    let hit = STORE.with(|store| {
        let store = store.borrow();
        if let Some(ev_win) = event_window.as_deref() {
            // Short-circuit when AppKit targets a concrete window (e.g. Maka's
            // main window during 120Hz scrolling) that is not one of our
            // registered scroll-observing status items, avoiding mouseLocation
            // queries and full button-frame scans on every scroll frame.
            for (key, item) in store.registry.iter() {
                if !item.observe_scroll || !item.visible {
                    continue;
                }
                if let Some(win) = item.status.button(mtm).and_then(|b| b.window())
                    && std::ptr::eq(&*win, ev_win)
                {
                    return Some((
                        item.sender.clone(),
                        key.owner.clone(),
                        key.id.clone(),
                        item_bounds(&item.status, mtm),
                    ));
                }
            }
            return None;
        }

        // Only fall back to screen-frame hit-testing when the event carries no window.
        let mouse_location = NSEvent::mouseLocation();
        for (key, item) in store.registry.iter() {
            if !item.observe_scroll || !item.visible {
                continue;
            }
            if let Some(win) = item.status.button(mtm).and_then(|b| b.window())
                && rect_contains(win.frame(), mouse_location)
            {
                return Some((
                    item.sender.clone(),
                    key.owner.clone(),
                    key.id.clone(),
                    item_bounds(&item.status, mtm),
                ));
            }
        }
        None
    });

    let Some((sender, owner, id, bounds)) = hit else {
        return;
    };

    let phase = scroll_phase_name(event.phase());
    let _ = sender.send(
        "statusItems.scroll",
        json!({
            "owner": owner,
            "id": id,
            "deltaX": event.scrollingDeltaX(),
            "deltaY": event.scrollingDeltaY(),
            "precise": event.hasPreciseScrollingDeltas(),
            "phase": phase,
            "bounds": bounds,
        }),
    );
}

fn rect_contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x <= rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y <= rect.origin.y + rect.size.height
}

fn scroll_phase_name(phase: NSEventPhase) -> &'static str {
    if phase.contains(NSEventPhase::Began) {
        "began"
    } else if phase.contains(NSEventPhase::Changed) {
        "changed"
    } else if phase.contains(NSEventPhase::Ended) {
        "ended"
    } else if phase.contains(NSEventPhase::Cancelled) {
        "cancelled"
    } else if phase.contains(NSEventPhase::MayBegin) {
        "mayBegin"
    } else {
        "none"
    }
}

fn item_bounds(status: &NSStatusItem, mtm: MainThreadMarker) -> Option<serde_json::Value> {
    let frame = status.button(mtm)?.window()?.frame();
    let primary_height = NSScreen::screens(mtm)
        .firstObject()
        .map(|screen| screen.frame().size.height)
        .unwrap_or(0.0);
    let y = if primary_height > 0.0 {
        primary_height - (frame.origin.y + frame.size.height)
    } else {
        frame.origin.y
    };
    Some(json!({
        "x": frame.origin.x,
        "y": y,
        "width": frame.size.width,
        "height": frame.size.height,
    }))
}
