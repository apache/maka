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

//! Pointer lock for game / 3D / canvas views on macOS.
//!
//! Disassociates mouse movement from the on-screen cursor via
//! `CGAssociateMouseAndMouseCursorPosition` and hides the cursor while active,
//! streaming raw `NSEvent::deltaX` / `deltaY` to the locked view's
//! `EventKind::PointerDelta`.
//!
//! Pressing physical Escape (`keyCode == 53`), resigning window key focus, or
//! deleting the locked view immediately releases pointer lock and restores the
//! cursor.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use nsh_core::{EventKind, EventPayload, NodeId};
use objc2_app_kit::{NSCursor, NSEvent, NSEventType};

use crate::surface::Surface;

/// macOS hardware virtual key code for Escape (`kVK_Escape`).
const ESCAPE_KEY_CODE: u16 = 53;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
}

struct LockedTarget {
    surface: Weak<Surface>,
    surface_key: u64,
    node_id: NodeId,
}

#[derive(Default)]
struct PointerLockManager {
    active: Option<LockedTarget>,
    cursor_hidden: bool,
}

thread_local! {
    static LOCK: RefCell<PointerLockManager> = RefCell::default();
}

fn set_os_cursor_locked(manager: &mut PointerLockManager, locked: bool) {
    if locked && !manager.cursor_hidden {
        // SAFETY: CoreGraphics C API called on the AppKit main thread.
        unsafe {
            CGAssociateMouseAndMouseCursorPosition(0);
        }
        NSCursor::hide();
        manager.cursor_hidden = true;
    } else if !locked && manager.cursor_hidden {
        // SAFETY: CoreGraphics C API called on the AppKit main thread; paired with hide().
        unsafe {
            CGAssociateMouseAndMouseCursorPosition(1);
        }
        NSCursor::unhide();
        manager.cursor_hidden = false;
    }
}

fn emit_lock_state(surface: &Surface, id: NodeId, locked: bool) {
    surface.event(
        id,
        EventKind::PointerLockChange,
        EventPayload::Json(serde_json::json!({ "locked": locked })),
    );
}

/// Acquires or releases pointer lock on `(surface, id)`.
pub(crate) fn set(surface: &Rc<Surface>, id: NodeId, locked: bool) {
    let surface_key = surface.key();
    let prev = LOCK.with(|cell| {
        let mut mgr = cell.borrow_mut();
        if locked {
            if let Some(ref cur) = mgr.active
                && cur.surface_key == surface_key
                && cur.node_id == id
            {
                return (None, false);
            }
            let old = mgr.active.replace(LockedTarget {
                surface: Rc::downgrade(surface),
                surface_key,
                node_id: id,
            });
            set_os_cursor_locked(&mut mgr, true);
            (old, true)
        } else {
            let matches = mgr
                .active
                .as_ref()
                .is_some_and(|cur| cur.surface_key == surface_key && cur.node_id == id);
            if matches {
                let old = mgr.active.take();
                set_os_cursor_locked(&mut mgr, false);
                (old, false)
            } else {
                (None, false)
            }
        }
    });

    if let Some(old) = prev.0
        && let Some(old_surface) = old.surface.upgrade()
    {
        emit_lock_state(&old_surface, old.node_id, false);
    }
    if prev.1 {
        emit_lock_state(surface, id, true);
    }
}

/// Immediately releases any active pointer lock (called on Escape or window resign).
pub(crate) fn unlock_all() -> bool {
    let released = LOCK.with(|cell| {
        let mut mgr = cell.borrow_mut();
        let old = mgr.active.take();
        set_os_cursor_locked(&mut mgr, false);
        old
    });
    if let Some(old) = released {
        if let Some(surface) = old.surface.upgrade() {
            emit_lock_state(&surface, old.node_id, false);
        }
        true
    } else {
        false
    }
}

/// Releases pointer lock if `(surface, id)` is the currently locked node.
pub(crate) fn unlock_node(surface: &Surface, id: NodeId) {
    let surface_key = surface.key();
    let released = LOCK.with(|cell| {
        let mut mgr = cell.borrow_mut();
        let matches = mgr
            .active
            .as_ref()
            .is_some_and(|cur| cur.surface_key == surface_key && cur.node_id == id);
        if matches {
            let old = mgr.active.take();
            set_os_cursor_locked(&mut mgr, false);
            old
        } else {
            None
        }
    });
    if let Some(old) = released
        && let Some(surface) = old.surface.upgrade()
    {
        emit_lock_state(&surface, old.node_id, false);
    }
}

/// Releases pointer lock if any node belonging to `surface` is locked.
pub(crate) fn unlock_surface(surface: &Surface) {
    unlock_surface_key(surface.key());
}

/// Releases pointer lock for `surface_key` (used by `Surface::drop` and `Surface::stop`).
pub(crate) fn unlock_surface_key(surface_key: u64) {
    let released = LOCK.with(|cell| {
        let mut mgr = cell.borrow_mut();
        let matches = mgr
            .active
            .as_ref()
            .is_some_and(|cur| cur.surface_key == surface_key);
        if matches {
            let old = mgr.active.take();
            set_os_cursor_locked(&mut mgr, false);
            old
        } else {
            None
        }
    });
    if let Some(old) = released
        && let Some(surface) = old.surface.upgrade()
    {
        emit_lock_state(&surface, old.node_id, false);
    }
}

/// Unconditionally releases pointer lock when Escape is pressed.
/// Returns `true` if a lock was released so the caller can treat Escape as handled.
pub(crate) fn release_on_escape(event: &NSEvent) -> bool {
    if event.r#type() == NSEventType::KeyDown && event.keyCode() == ESCAPE_KEY_CODE {
        unlock_all()
    } else {
        false
    }
}

/// Routes raw `deltaX` / `deltaY` from a mouse motion or drag event while pointer lock is active.
/// Returns `true` if pointer lock consumed the event.
pub(crate) fn dispatch_delta(event: &NSEvent) -> bool {
    let target = LOCK.with(|cell| {
        let mgr = cell.borrow();
        mgr.active
            .as_ref()
            .and_then(|t| t.surface.upgrade().map(|s| (s, t.node_id)))
    });
    let Some((surface, node_id)) = target else {
        return false;
    };
    let dx = event.deltaX();
    let dy = event.deltaY();
    if dx != 0.0 || dy != 0.0 {
        surface.event(
            node_id,
            EventKind::PointerDelta,
            EventPayload::Json(serde_json::json!({
                "deltaX": dx,
                "deltaY": dy,
            })),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    /// Headless state machine mirroring `PointerLockManager` transitions without AppKit cursor calls.
    #[derive(Default)]
    struct LockModel {
        active: Option<(usize, u32)>,
        cursor_hidden: bool,
        events: Vec<(u32, bool)>,
    }

    impl LockModel {
        fn lock(&mut self, surface: usize, node: u32) {
            if self.active == Some((surface, node)) {
                return;
            }
            if let Some((_, prev)) = self.active.replace((surface, node)) {
                self.events.push((prev, false));
            }
            self.cursor_hidden = true;
            self.events.push((node, true));
        }

        fn unlock_escape(&mut self, key_code: u16) -> bool {
            if key_code == super::ESCAPE_KEY_CODE
                && let Some((_, prev)) = self.active.take()
            {
                self.cursor_hidden = false;
                self.events.push((prev, false));
                return true;
            }
            false
        }

        fn unlock_node(&mut self, surface: usize, node: u32) {
            if self.active == Some((surface, node)) {
                self.active = None;
                self.cursor_hidden = false;
                self.events.push((node, false));
            }
        }

        fn unlock_surface(&mut self, surface: usize) {
            if let Some((s, node)) = self.active
                && s == surface
            {
                self.active = None;
                self.cursor_hidden = false;
                self.events.push((node, false));
            }
        }

        fn unlock_all(&mut self) {
            if let Some((_, node)) = self.active.take() {
                self.cursor_hidden = false;
                self.events.push((node, false));
            }
        }
    }

    #[test]
    fn escape_always_releases_pointer_lock_and_restores_cursor() {
        let mut model = LockModel::default();
        model.lock(1, 42);
        assert!(model.cursor_hidden);
        assert_eq!(model.events, vec![(42, true)]);

        // Non-escape key must not unlock.
        assert!(!model.unlock_escape(0));
        assert!(model.cursor_hidden);

        // Escape always unlocks immediately.
        assert!(model.unlock_escape(super::ESCAPE_KEY_CODE));
        assert!(!model.cursor_hidden);
        assert_eq!(model.active, None);
        assert_eq!(model.events, vec![(42, true), (42, false)]);

        // Repeated Escape is an idempotent no-op.
        assert!(!model.unlock_escape(super::ESCAPE_KEY_CODE));
        assert!(!model.cursor_hidden);
    }

    #[test]
    fn switching_lock_and_deleting_node_cleanly_unlocks() {
        let mut model = LockModel::default();
        model.lock(1, 10);
        model.lock(1, 10); // idempotent
        model.lock(1, 20);
        assert_eq!(model.events, vec![(10, true), (10, false), (20, true)]);
        model.unlock_node(1, 20);
        assert!(!model.cursor_hidden);
        assert_eq!(
            model.events,
            vec![(10, true), (10, false), (20, true), (20, false)]
        );
    }

    #[test]
    fn stopping_plugin_surface_or_resigning_secondary_window_releases_pointer_lock() {
        let mut model = LockModel::default();
        // Child PluginSurface (surface 2) holds lock on node 7.
        model.lock(2, 7);
        assert!(model.cursor_hidden);
        // Unrelated surface stop does not release surface 2's lock.
        model.unlock_surface(1);
        assert!(model.cursor_hidden);
        // Stopping / dropping surface 2 releases lock and restores cursor immediately.
        model.unlock_surface(2);
        assert!(!model.cursor_hidden);
        assert_eq!(model.active, None);
        assert_eq!(model.events, vec![(7, true), (7, false)]);

        // Re-lock and verify secondary window resign releases via unlock_all().
        model.lock(3, 9);
        assert!(model.cursor_hidden);
        model.unlock_all();
        assert!(!model.cursor_hidden);
        assert_eq!(model.active, None);
        assert_eq!(
            model.events,
            vec![(7, true), (7, false), (9, true), (9, false)]
        );
    }
}
