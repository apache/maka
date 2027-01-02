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
pub(super) use platform_linux::proc_fs::process_instance_id;
use platform_linux::{
    atspi,
    input::{
        self,
        interactive::{InteractiveInputConfig, InteractiveInputSession},
    },
    installed_apps::{self, InstalledApp},
    routes::{self, LinuxCapture, LinuxPointer},
    wayland::{self as wl, DesktopInputSpace},
    x11,
};
use x11rb::connection::Connection;

pub(super) fn session_block() -> Option<SessionBlock> {
    None
}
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
            generation: None,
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
        w.owner.pid == id.pid
            && w.owner.app == id.app
            && w.geometry.width > 0
            && w.geometry.height > 0,
        "Window replaced or unavailable"
    );
    Ok(w.geometry)
}
pub(super) fn front() -> Result<Option<u64>> {
    if let Some(reason) = wl::wayland_input_unavailable_reason() {
        bail!(reason);
    }
    if !wl::is_wayland() {
        return Ok(x11::active_window());
    }
    if wl::niri::is_session() {
        return Ok(wl::niri::list_windows()?
            .into_iter()
            .find(|w| w.focused)
            .map(|w| w.id));
    }
    if wl::hyprland::is_session() {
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
    if std::env::var_os("SWAYSOCK").is_some() {
        return Ok(
            wl::sway_ipc::focused(std::time::Instant::now() + Duration::from_secs(1))?
                .map(|(_, id)| id),
        );
    }
    Ok(None)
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
    let routes = routes::routes();
    if id.id == 0 {
        routes.capture_display()
    } else {
        routes.capture_window(id.id, Some(id.pid))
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
            // Only native AT-SPI nodes (with object_ref) provide an authoritative
            // action list; keep X11 fallback nodes and scrollable containers.
            let has_interactive_action =
                n.object_ref.is_none() || compact::linux_has_interactive_action(&n.actions);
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
                has_interactive_action,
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
        routes::routes().click_desktop(
            &DesktopInputSpace::current()?,
            (x, y),
            count as usize,
            button(b),
            &[],
        )
    } else {
        input::send_click_xtest_desktop(x, y, button(b), count as usize)
    }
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
            routes::routes().scroll_desktop(
                &DesktopInputSpace::current()?,
                (x, y),
                dir,
                ticks,
                ticks as usize,
            )?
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
pub(super) fn ensure_drag_start_visible(_window: u64, _point: Point) -> Result<()> {
    Ok(())
}
struct WaylandPointer {
    session: wl::VptrSession,
    space: DesktopInputSpace,
}
impl WaylandPointer {
    fn move_to(&mut self, [x, y]: Point) -> Result<()> {
        let (x, y) = self.space.input_layout(x, y)?;
        let (px, py) = self.session.abs(x, y);
        self.session.motion(px, py)
    }
    fn button(&mut self, button: u8, down: bool) -> Result<()> {
        let code = wl::evdev_pointer_button(button);
        if down {
            self.session.press(code)
        } else {
            self.session.release(code)
        }
    }
}

#[derive(Default)]
pub(super) struct Device {
    session: Option<(InteractiveInputSession, Geometry)>,
    wayland: Option<WaylandPointer>,
    point: Point,
}

impl Device {
    pub(super) fn release(&mut self, key: &str) -> Result<()> {
        self.edge(key, self.point, false)
    }
    pub(super) fn move_to(&mut self, point: Point) -> Result<()> {
        let [x, y] = point;
        if let Some(pointer) = &mut self.wayland {
            pointer.move_to(point)?;
        } else if wl::is_wayland() {
            routes::routes().move_cursor_desktop(&DesktopInputSpace::current()?, (x, y))?;
        } else if self.session.is_some() {
            self.x11(|g| pointer_event(g, point, PointerPhase::Move, None))?;
        } else {
            input::send_move_xtest_desktop(x, y)?;
        }
        self.point = point;
        Ok(())
    }
    pub(super) fn edge(&mut self, key: &str, point: Point, down: bool) -> Result<()> {
        let Some(name) = key.strip_prefix("mouse_") else {
            ensure!(
                !wl::is_wayland(),
                "Wayland does not support separate keyboard down/up events"
            );
            return self.x11(|_| Event::Key {
                key: key.into(),
                state: if down { KeyState::Down } else { KeyState::Up },
                modifiers: vec![],
                repeat: false,
            });
        };
        let b = match name {
            "left" => Button::Left,
            "right" => Button::Right,
            "middle" => Button::Middle,
            _ => bail!("Unknown mouse button"),
        };
        if wl::is_wayland() {
            // Hyprland's native address is not a foreign-toplevel handle. The desktop
            // already owns focus, so keep one untargeted pointer until release.
            let pointer = match &mut self.wayland {
                Some(pointer) => pointer,
                None => self.wayland.insert(WaylandPointer {
                    session: wl::open_vptr_session(None)?,
                    space: DesktopInputSpace::current()?,
                }),
            };
            if down {
                pointer.move_to(point)?;
            }
            pointer.button(button(b), down)?;
        } else {
            let button = match b {
                Button::Left => PointerButton::Left,
                Button::Right => PointerButton::Right,
                Button::Middle => PointerButton::Middle,
            };
            let phase = if down {
                PointerPhase::Down
            } else {
                PointerPhase::Up
            };
            self.x11(|g| pointer_event(g, point, phase, Some(button)))?;
        }
        self.point = point;
        Ok(())
    }

    fn x11(&mut self, event: impl FnOnce(Geometry) -> Event) -> Result<()> {
        let (session, g) = match &self.session {
            Some(s) => s,
            None => {
                let g = screen()?;
                let session = InteractiveInputSession::open(InteractiveInputConfig {
                    window: None,
                    region: Some((0, 0, g.width, g.height)),
                    delivery_mode: InteractiveDeliveryMode::PersistentForeground,
                })?;
                self.session.insert((session, g))
            }
        };
        session.dispatch(&InteractiveInputBatch {
            first_sequence: 1,
            events: vec![event(*g)],
        })?;
        Ok(())
    }
}

fn pointer_event(
    g: Geometry,
    point: Point,
    phase: PointerPhase,
    button: Option<PointerButton>,
) -> Event {
    Event::Pointer {
        phase,
        button,
        x_normalized: point[0] as f64 / (g.width - 1) as f64,
        y_normalized: point[1] as f64 / (g.height - 1) as f64,
        modifiers: vec![],
    }
}

#[cfg(test)]
#[tokio::test]
async fn x11_releases_an_open_drag_at_the_last_pixel() {
    use cua_driver_core::interactive_input::denormalize;
    tokio::task::spawn_blocking(|| {
        let g = Geometry {
            origin: [0, 0],
            width: 1920,
            height: 1080,
            scale: 1.,
        };
        let mut releases = vec![];
        drag_path(
            &[[20, 30], [32, 30], [32, 45]],
            &CancellationToken::new(),
            |event| {
                if let DragEvent::Up(point) = event {
                    let Event::Pointer {
                        x_normalized,
                        y_normalized,
                        ..
                    } = pointer_event(g, point, PointerPhase::Up, Some(PointerButton::Left))
                    else {
                        unreachable!()
                    };
                    releases.push([
                        denormalize(x_normalized, g.width),
                        denormalize(y_normalized, g.height),
                    ]);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(releases, [[32, 45]]);
    })
    .await
    .unwrap();
}
