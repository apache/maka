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
use platform_windows::{
    capture as pixels,
    input::{self, mouse},
    interruption::{InterruptionSink, PhysicalInput, WindowsInterruptionMonitor},
    uia,
    win32::{self, InstalledApp},
};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Ole::*,
        },
        UI::{
            Accessibility::{CUIAutomation, IAccessible, IUIAutomation, IUIAutomationElement},
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CreateMutexW, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        ReleaseMutex, WaitForSingleObject,
    },
};

pub(super) struct DeviceLock(OwnedHandle, std::marker::PhantomData<*mut ()>);

impl DeviceLock {
    pub(super) fn acquire(cancel: &CancellationToken) -> Result<Self> {
        // SAFETY: Default security, a static NUL-terminated name and no initial ownership.
        let raw = unsafe {
            CreateMutexW(
                std::ptr::null(),
                0,
                windows_sys::w!("Local\\MakaCuaDesktopDeviceLock"),
            )
        };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: CreateMutexW returned a new owned handle even if the mutex existed.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        loop {
            ensure!(!cancel.is_cancelled(), "Cancelled");
            // SAFETY: handle keeps the mutex live while waiting. Abandonment transfers ownership.
            match unsafe { WaitForSingleObject(raw, 25) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => {
                    return Ok(Self(handle, std::marker::PhantomData));
                }
                WAIT_TIMEOUT => continue,
                _ => return Err(std::io::Error::last_os_error().into()),
            }
        }
    }
}

impl Drop for DeviceLock {
    fn drop(&mut self) {
        // SAFETY: The guard is !Send and owns the mutex on this thread until release.
        if unsafe { ReleaseMutex(self.0.as_raw_handle()) } == 0 {
            tracing::error!(
                "Failed to release desktop mutex: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

fn process(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess returns a uniquely owned handle or null.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    // SAFETY: A successful OpenProcess transfers ownership to the caller.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub(super) fn process_instance_id(pid: u32) -> Option<u64> {
    let process = process(pid)?;
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: The process handle stays open and each FILETIME output is distinct.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

pub(super) fn apps() -> Vec<InstalledApp> {
    win32::list_installed_apps()
}
pub(super) fn owns(app: &InstalledApp, owner: &Identity) -> bool {
    use windows_sys::Win32::Storage::Packaging::Appx::{
        APPLICATION_USER_MODEL_ID_MAX_LENGTH, GetApplicationUserModelId,
    };
    let Some(aumid) = app.launch_path.strip_prefix("shell:appsFolder\\") else {
        return std::path::Path::new(&app.bundle_id)
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case(std::ffi::OsStr::new(&owner.app)));
    };
    // Packaged apps can hand off to a different process than ActivateApplication returned.
    let pid = win32::resolve_uwp_app_pid(owner.pid, owner.id).unwrap_or(owner.pid);
    let mut buffer = [0u16; APPLICATION_USER_MODEL_ID_MAX_LENGTH as usize + 1];
    let mut len = buffer.len() as u32;
    let Some(process) = process(pid) else {
        return false;
    };
    // SAFETY: The handle stays open and the supplied capacity counts UTF-16 units.
    unsafe {
        GetApplicationUserModelId(process.as_raw_handle(), &mut len, buffer.as_mut_ptr()) == 0
            && buffer[..len as usize]
                .iter()
                .copied()
                .eq(aumid.encode_utf16().chain([0]))
    }
}
pub(super) fn launch(app: &InstalledApp) -> Result<Option<u32>> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    if let Some(id) = app.launch_path.strip_prefix("shell:appsFolder\\") {
        return Ok(Some(platform_windows::launch_uwp::launch_uwp(id, "")?));
    }
    let mut command = Command::new(&app.bundle_id);
    if app.launch_path != app.bundle_id {
        let args = app
            .launch_path
            .trim_start_matches('"')
            .strip_prefix(&app.bundle_id)
            .context("Invalid launcher path")?;
        command.raw_arg(args.trim_start_matches('"').trim_start());
    }
    Ok(Some(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?
            .id(),
    ))
}
fn geometry_for(origin: Point, width: i32, height: i32, dpi: u32) -> Geometry {
    let scale = f64::from(dpi) / 96.;
    Geometry {
        origin,
        width: (width as f64 / scale).round() as u32,
        height: (height as f64 / scale).round() as u32,
        scale,
    }
}
pub(super) fn windows(pid: Option<u32>) -> Result<Vec<Window>> {
    let names: HashMap<_, _> = win32::list_processes()
        .into_iter()
        .map(|p| (p.pid, p.name))
        .collect();
    Ok(win32::list_windows(pid)
        .into_iter()
        .filter_map(|w| {
            // SAFETY: HWNDs are opaque handles. Windows returns zero for a retired window.
            let dpi = unsafe { GetDpiForWindow(HWND(w.hwnd as _)) };
            if dpi == 0 || w.width <= 0 || w.height <= 0 {
                return None;
            }
            let app = names.get(&w.pid)?.trim_end_matches(".exe").to_owned();
            Some(Window {
                owner: Identity {
                    id: w.hwnd,
                    pid: w.pid,
                    generation: None,
                    app,
                },
                title: w.title,
                visible: w.is_on_screen && !w.minimized,
                geometry: geometry_for([w.x, w.y], w.width, w.height, dpi),
            })
        })
        .collect())
}
pub(super) fn geometry(id: &Identity) -> Result<Geometry> {
    ensure!(
        win32::window_owner_pid(id.id) == Some(id.pid),
        "Window closed"
    );
    let hwnd = HWND(id.id as _);
    let mut frame = RECT::default();
    // SAFETY: DWM writes exactly one RECT for the extended frame attribute.
    let dpi = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )?;
        GetDpiForWindow(hwnd)
    };
    ensure!(
        dpi > 0 && frame.right > frame.left && frame.bottom > frame.top,
        "Window unavailable"
    );
    Ok(geometry_for(
        [frame.left, frame.top],
        frame.right - frame.left,
        frame.bottom - frame.top,
        dpi,
    ))
}
pub(super) fn screen() -> Result<Geometry> {
    // SAFETY: These metric queries accept only scalar arguments.
    unsafe {
        Ok(geometry_for(
            [0, 0],
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
            GetDpiForSystem(),
        ))
    }
}
pub(super) fn front() -> Result<Option<u64>> {
    // SAFETY: GetForegroundWindow has no pointer arguments.
    let hwnd = unsafe { GetForegroundWindow() }.0;
    Ok((!hwnd.is_null()).then_some(hwnd as u64))
}
pub(super) fn activate(id: &Identity) -> Result<()> {
    // SAFETY: Windows validates the opaque handle.
    ensure!(
        unsafe { SetForegroundWindow(HWND(id.id as _)) }.as_bool(),
        "Windows refused foreground activation"
    );
    Ok(())
}
pub(super) fn capture(id: &Identity) -> Result<Vec<u8>> {
    if id.id == 0 {
        pixels::screenshot_display_bytes()
    } else {
        pixels::screenshot_window_bytes(id.id)
    }
}
pub(super) type HandleId = Vec<i32>;
pub(super) fn siblings(pid: u32) -> Vec<u64> {
    win32::list_windows(Some(pid))
        .into_iter()
        .filter(|w| w.is_on_screen && !w.minimized)
        .map(|w| w.hwnd)
        .collect()
}
fn runtime_id(element: &IUIAutomationElement) -> windows::core::Result<Vec<i32>> {
    // SAFETY: UIA transfers a one-dimensional SAFEARRAY of 32-bit integers to the caller.
    unsafe {
        let array = element.GetRuntimeId()?;
        let result = (|| {
            let range = SafeArrayGetLBound(array, 1)?..=SafeArrayGetUBound(array, 1)?;
            range
                .map(|i| {
                    let mut v = 0i32;
                    SafeArrayGetElement(array, &i, (&mut v as *mut i32).cast())?;
                    Ok(v)
                })
                .collect()
        })();
        SafeArrayDestroy(array)?;
        result
    }
}
fn focused_runtime_id() -> Option<HandleId> {
    // SAFETY: `uia::walk_tree` initializes COM on this thread before returning UIA nodes.
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let focused = automation.GetFocusedElement().ok()?;
        runtime_id(&focused).ok()
    }
}
pub(super) fn elements(id: &Identity) -> Result<Vec<Element>> {
    let nodes = uia::walk_tree(id.id, None).nodes;
    let focused_id = (!nodes.is_empty()).then(focused_runtime_id).flatten();
    Ok(nodes
        .into_iter()
        .filter_map(|n| {
            if n.element_ptr == 0 {
                return None;
            }
            // SAFETY: `n.is_msaa` tags whether `element_ptr` owns an `IAccessible` or `IUIAutomationElement`.
            let element = unsafe {
                if n.is_msaa {
                    drop(IAccessible::from_raw(n.element_ptr as _));
                    return None;
                }
                IUIAutomationElement::from_raw(n.element_ptr as _)
            };
            let [x, y, r, b] = n.rect?.into();
            let role = n.control_type;
            let name = n.name.or(n.help_text).unwrap_or_default();
            let value = n
                .value
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let is_toggle = matches!(role.as_str(), "CheckBox" | "RadioButton");
            let checked = is_toggle.then_some(n.selected).flatten();
            let actionable = n.element_index.is_some();
            let handle = if actionable {
                Some(runtime_id(&element).ok()?)
            } else if matches!(role.as_str(), "Text" | "StatusBar")
                && (value.is_some() || !name.is_empty())
            {
                None
            } else {
                return None;
            };
            let focused = focused_id
                .as_ref()
                .is_some_and(|focused| handle.as_ref() == Some(focused));
            Some(Element {
                handle,
                bounds: [x, y, r - x, b - y],
                role,
                name,
                value,
                checked,
                secure: n.is_password == Some(true),
                enabled: n.enabled != Some(false),
                focused,
            })
        })
        .collect())
}
pub(super) fn click([x, y]: Point, b: Button, count: u8) -> Result<()> {
    input::send_click_synthesized_desktop_mods(
        mouse::foreground_window()?,
        x,
        y,
        count.into(),
        b.name(),
        &[],
    )
}
pub(super) fn ensure_drag_start_visible(window: u64, [x, y]: Point) -> Result<()> {
    input::ensure_target_visible_at_point(window, x, y)
}
pub(super) fn scroll([x, y]: Point, dx: i32, dy: i32) -> Result<()> {
    let r = mouse::send_pixel_wheel_synthesized(x, y, dx, dy)?;
    ensure!(r.inserted == r.requested, "Partial wheel input");
    Ok(())
}
pub(super) fn type_text(text: &str) -> Result<()> {
    input::send_text_synthesized_paced_after_focus(mouse::foreground_window()?, text, 0, || Ok(()))
}
pub(super) fn press(keys: &str) -> Result<()> {
    let keys = keys.to_ascii_lowercase();
    let mut parts: Vec<_> = keys.split('+').collect();
    let key = parts.pop().unwrap();
    input::send_key_synthesized_after_focus(mouse::foreground_window()?, key, &parts, || Ok(()))
}

fn vk(key: &str) -> Result<VIRTUAL_KEY> {
    Ok(match key {
        "ctrl" | "control" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" | "option" => VK_MENU,
        "cmd" | "win" | "meta" | "super" => VK_LWIN,
        "space" => VK_SPACE,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "delete" => VK_DELETE,
        "backspace" => VK_BACK,
        "left" | "arrowleft" => VK_LEFT,
        "right" | "arrowright" => VK_RIGHT,
        "up" | "arrowup" => VK_UP,
        "down" | "arrowdown" => VK_DOWN,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "insert" => VK_INSERT,
        _ if key.len() == 1 && key.is_ascii() => {
            // SAFETY: VkKeyScanW accepts a single UTF-16 code unit.
            let code = unsafe { VkKeyScanW(key.as_bytes()[0].into()) };
            ensure!((0..=255).contains(&code), "Key requires a modifier");
            VIRTUAL_KEY(code as u16)
        }
        _ if let Some(n) = key
            .strip_prefix('f')
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|v| (1..=24).contains(v)) =>
        {
            VIRTUAL_KEY(VK_F1.0 + n - 1)
        }
        _ => bail!("Unknown key {key}"),
    })
}
#[derive(Default)]
pub(super) struct Device;
impl Device {
    pub(super) fn move_to(&mut self, [x, y]: Point) -> Result<()> {
        mouse::move_cursor_desktop(x, y)
    }
    pub(super) fn release(&mut self, key: &str) -> Result<()> {
        self.edge(key, [0, 0], false)
    }
    pub(super) fn edge(&mut self, key: &str, [x, y]: Point, down: bool) -> Result<()> {
        let event = if let Some(button) = key.strip_prefix("mouse_") {
            let (press, release) = match button {
                "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
                _ => bail!("Unknown mouse button"),
            };
            if down {
                mouse::move_cursor_desktop(x, y)?
            }
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: if down { press } else { release },
                        ..Default::default()
                    },
                },
            }
        } else {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk(key)?,
                        dwFlags: if down {
                            KEYBD_EVENT_FLAGS(0)
                        } else {
                            KEYEVENTF_KEYUP
                        },
                        ..Default::default()
                    },
                },
            }
        };
        // SAFETY: The union arm matches the input tag and the slice remains live during SendInput.
        ensure!(
            unsafe { SendInput(&[event], size_of::<INPUT>() as i32) } == 1,
            "Windows refused input"
        );
        Ok(())
    }
}
struct Interrupt {
    cancel: CancellationToken,
    state: Arc<super::super::InterruptState>,
}
impl InterruptionSink for Interrupt {
    fn notify(&self, input: PhysicalInput) -> std::result::Result<(), String> {
        self.state.record(match input {
            PhysicalInput::Escape => super::super::PhysicalStop::Escape,
            PhysicalInput::Activity => super::super::PhysicalStop::Activity,
        });
        self.cancel.cancel();
        Ok(())
    }
}
pub(super) fn listen(
    cancel: CancellationToken,
) -> Result<(
    WindowsInterruptionMonitor,
    Arc<super::super::InterruptState>,
)> {
    let state = Arc::new(super::super::InterruptState::default());
    let monitor = WindowsInterruptionMonitor::start(Arc::new(Interrupt {
        cancel,
        state: Arc::clone(&state),
    }))
    .map_err(anyhow::Error::msg)?;
    Ok((monitor, state))
}
