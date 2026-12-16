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
use cua_driver_core::interactive_input::{
    InteractiveDeliveryMode, InteractiveInputBatch, InteractiveInputEvent as Event, KeyState,
    PointerButton, PointerPhase,
};
use platform_linux::{
    atspi,
    input::{
        self,
        interactive::{InteractiveInputConfig, InteractiveInputSession},
    },
    installed_apps::{self, InstalledApp},
    wayland::{self as wl, DesktopInputSpace},
    x11,
};
use x11rb::connection::Connection;

pub(super) fn apps() -> Vec<InstalledApp> {
    installed_apps::list_installed_apps()
}
pub(super) fn owns(app: &InstalledApp, owner: &Identity) -> bool {
    let name = &owner.app;
    app.owns_window_class(name) || app.name.eq_ignore_ascii_case(name)
}
pub(super) fn launch(app: &InstalledApp) -> Result<Option<u32>> {
    let status = std::process::Command::new("gtk-launch")
        .arg(&app.bundle_id)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()?;
    ensure!(status.success(), "Desktop launcher failed");
    Ok(None)
}
fn window(w: x11::WindowInfo) -> Option<Window> {
    let pid = w.pid?;
    Some(Window {
        owner: Identity {
            id: w.xid,
            pid,
            app: w.app_name,
        },
        title: w.title,
        visible: w.is_on_screen,
        geometry: Geometry {
            origin: [w.x, w.y],
            width: w.width,
            height: w.height,
            scale: 1.,
        },
    })
}
pub(super) fn windows(pid: Option<u32>) -> Result<Vec<Window>> {
    Ok(wl::list_windows_dispatch(pid)
        .into_iter()
        .filter_map(window)
        .collect())
}
pub(super) fn geometry(id: &Identity) -> Result<Geometry> {
    let w = if wl::is_wayland() {
        windows(Some(id.pid))?
            .into_iter()
            .find(|w| w.owner.id == id.id)
    } else {
        x11::window_info(id.id).and_then(window)
    }
    .context("Window closed")?;
    ensure!(
        w.owner == *id && w.geometry.width > 0 && w.geometry.height > 0,
        "Window replaced or unavailable"
    );
    Ok(w.geometry)
}
pub(super) fn front() -> Result<Option<u64>> {
    if wl::is_wayland() && wl::hyprland::is_session() {
        let output = std::process::Command::new("hyprctl")
            .args(["-j", "activewindow"])
            .output()?;
        ensure!(output.status.success(), "hyprctl activewindow failed");
        let active: Value = serde_json::from_slice(&output.stdout)?;
        return active["address"]
            .as_str()
            .map(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16))
            .transpose()
            .map_err(Into::into);
    }
    Ok(x11::active_window())
}
pub(super) fn activate(id: &Identity) -> Result<()> {
    if wl::is_wayland() {
        wl::activate_window(id.id, Some(id.pid))
    } else {
        input::x11_activate_window_persistent(id.id).map(|_| ())
    }
}
pub(super) fn screen() -> Result<Geometry> {
    let (width, height) = if wl::is_wayland() {
        let (w, h, _) = wl::hyprland::screen_size()?;
        (w, h)
    } else {
        let (conn, i) = x11rb::connect(None)?;
        let root = &conn.setup().roots[i];
        (root.width_in_pixels.into(), root.height_in_pixels.into())
    };
    Ok(Geometry {
        origin: [0, 0],
        width,
        height,
        scale: 1.,
    })
}
pub(super) fn capture(id: &Identity) -> Result<Vec<u8>> {
    if id.id == 0 {
        wl::screenshot_display_dispatch()
    } else {
        wl::screenshot_dispatch_with_pid(id.id, id.pid)
    }
}
pub(super) type HandleId = atspi::AtspiIdentity;
pub(super) fn siblings(pid: u32) -> Vec<u64> {
    wl::list_windows_dispatch(Some(pid))
        .into_iter()
        .filter(|w| w.is_on_screen)
        .map(|w| w.xid)
        .collect()
}
pub(super) fn elements(id: &Identity) -> Result<Vec<Element>> {
    let tree = atspi::walk_tree(id.pid, id.id, None);
    if !atspi::snapshot_binds_window(id.pid, id.id, tree.window_scoped, tree.trusted) {
        return Ok(vec![]);
    }
    let bounds: HashMap<_, _> = tree
        .bounds
        .into_iter()
        .map(|(i, x, y, w, h)| (i, [x, y, w as i32, h as i32]))
        .collect();
    Ok(tree
        .nodes
        .into_iter()
        .filter_map(|n| {
            let b = *bounds.get(&n.element_index?)?;
            let role_lc = n.role.to_ascii_lowercase();
            let name = n.name.or(n.description).unwrap_or_default();
            let value = n
                .value
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let checked = n.checked.or_else(|| {
                (role_lc.contains("check")
                    || role_lc.contains("radio")
                    || role_lc.contains("toggle"))
                .then_some(n.selected)
                .flatten()
            });
            let handle = n.identity;
            if handle.is_none()
                && !(matches!(
                    role_lc.as_str(),
                    "label" | "static" | "heading" | "status bar"
                ) && (value.is_some() || !name.is_empty()))
            {
                return None;
            }
            Some(Element {
                handle,
                bounds: b,
                secure: role_lc.contains("password"),
                role: n.role,
                name,
                value,
                checked,
                focused: n.focused == Some(true),
                enabled: n.enabled != Some(false),
            })
        })
        .collect())
}
fn button(b: Button) -> u8 {
    match b {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    }
}
pub(super) fn click([x, y]: Point, b: Button, count: u8) -> Result<()> {
    if wl::is_wayland() {
        wl::click_desktop(
            &DesktopInputSpace::current()?,
            x,
            y,
            count.into(),
            button(b),
        )
    } else {
        input::send_click_xtest_desktop(x, y, button(b), count as usize)
    }
}
pub(super) fn move_to([x, y]: Point) -> Result<()> {
    if wl::is_wayland() {
        wl::move_cursor_desktop(&DesktopInputSpace::current()?, x, y)
    } else {
        input::send_move_xtest_desktop(x, y)
    }
}
pub(super) fn drag_path(points: &[Point]) -> Result<()> {
    ensure!(points.len() >= 2, "Drag requires at least two points");
    if points.len() == 2 {
        let ([x, y], [a, b]) = (points[0], points[1]);
        return if wl::is_wayland() {
            wl::drag_desktop(&DesktopInputSpace::current()?, (x, y), (a, b), 12, 180, 1)
        } else {
            input::send_drag_xtest_desktop_with_modifiers((x, y), (a, b), 1, 180, 12, &[])
        };
    }
    let mut device = Device::default();
    move_to(points[0])?;
    std::thread::sleep(Duration::from_millis(8));
    device.edge("mouse_left", points[0], true)?;
    let result = (|| -> Result<()> {
        std::thread::sleep(Duration::from_millis(12));
        let segments = points.len() - 1;
        let max_per_seg = (120usize / segments).clamp(3, 18);
        for pair in points.windows(2) {
            let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
            let dist = (((x1 - x0) as f64).hypot((y1 - y0) as f64)).ceil() as usize;
            let steps = (dist / 12).clamp(3, max_per_seg);
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let px = x0 + ((x1 - x0) as f64 * t).round() as i32;
                let py = y0 + ((y1 - y0) as f64 * t).round() as i32;
                move_to([px, py])?;
                std::thread::sleep(Duration::from_millis(6));
            }
            // Pause briefly at each vertex so X11/Wayland motion coalescing does not clip corners.
            std::thread::sleep(Duration::from_millis(16));
        }
        Ok(())
    })();
    let release = device.edge("mouse_left", *points.last().unwrap(), false);
    result.and(release)
}
pub(super) fn scroll([x, y]: Point, dx: i32, dy: i32) -> Result<()> {
    for (d, dir) in [
        (dy, if dy > 0 { "down" } else { "up" }),
        (dx, if dx > 0 { "right" } else { "left" }),
    ] {
        if d == 0 {
            continue;
        }
        let ticks = d.unsigned_abs().div_ceil(40);
        if wl::is_wayland() {
            wl::scroll_desktop(&DesktopInputSpace::current()?, x, y, dir, ticks)?
        } else {
            input::send_scroll_xtest_desktop(x, y, dir, ticks as usize)?
        }
    }
    Ok(())
}
pub(super) fn type_text(text: &str) -> Result<()> {
    if wl::is_wayland() {
        wl::type_text_focused(text)
    } else {
        input::send_type_text_xtest(text)
    }
}
pub(super) fn press(keys: &str) -> Result<()> {
    if wl::is_wayland() {
        return wl::hotkey_focused(&keys.split('+').map(str::to_owned).collect::<Vec<_>>());
    }
    let keys = keys.to_ascii_lowercase();
    let mut parts: Vec<_> = keys.split('+').collect();
    let key = parts.pop().unwrap();
    input::send_key_xtest(key, &parts)
}
#[derive(Default)]
pub(super) struct Device {
    session: Option<InteractiveInputSession>,
    point: Point,
}
impl Device {
    pub(super) fn edge(&mut self, key: &str, point: Point, down: bool) -> Result<()> {
        let g = screen()?;
        let session = match &self.session {
            Some(s) => s,
            None => self
                .session
                .insert(InteractiveInputSession::open(InteractiveInputConfig {
                    window: None,
                    region: Some((0, 0, g.width, g.height)),
                    delivery_mode: InteractiveDeliveryMode::PersistentForeground,
                })?),
        };
        let event = if let Some(b) = key.strip_prefix("mouse_") {
            if down {
                self.point = point
            }
            Event::Pointer {
                phase: if down {
                    PointerPhase::Down
                } else {
                    PointerPhase::Up
                },
                button: Some(match b {
                    "left" => PointerButton::Left,
                    "right" => PointerButton::Right,
                    "middle" => PointerButton::Middle,
                    _ => bail!("Unknown mouse button"),
                }),
                x_normalized: self.point[0] as f64 / (g.width - 1) as f64,
                y_normalized: self.point[1] as f64 / (g.height - 1) as f64,
                modifiers: vec![],
            }
        } else {
            Event::Key {
                key: key.into(),
                state: if down { KeyState::Down } else { KeyState::Up },
                modifiers: vec![],
                repeat: false,
            }
        };
        session.dispatch(&InteractiveInputBatch {
            first_sequence: 1,
            events: vec![event],
        })?;
        Ok(())
    }
}
