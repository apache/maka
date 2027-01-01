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

//! WindowServer geometry in global display points. Reading bounds requires no TCC grant.

#[cfg(target_os = "macos")]
use nsh_platform_macos::{
    objc2::{Message, rc::Retained, runtime::AnyObject},
    objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString},
};
#[cfg(target_os = "macos")]
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};

#[cfg(target_os = "macos")]
/// A window as the window server lists it, in global points.
#[derive(Clone, Copy)]
pub struct Window {
    pub pid: i32,
    pub bounds: CGRect,
}

#[cfg(target_os = "macos")]
type Info = NSDictionary<NSString, AnyObject>;

#[cfg(target_os = "macos")]
fn windows() -> Option<Retained<NSArray<Info>>> {
    let list = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    )?;
    // SAFETY: CFArray is toll-free bridged to NSArray, and the window server's entries are
    // dictionaries with string keys; `list` outlives the borrow.
    let list: &NSArray<Info> = unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    Some(list.retain())
}

#[cfg(target_os = "macos")]
fn number(info: &Info, key: &str) -> Option<f64> {
    info.objectForKey(&NSString::from_str(key))?
        .downcast::<NSNumber>()
        .ok()
        .map(|number| number.doubleValue())
}

#[cfg(target_os = "macos")]
pub(crate) fn shareable(pid: i32) -> Result<Vec<u32>, String> {
    let list = windows().ok_or("WindowServer did not return window sharing state")?;
    Ok(list
        .iter()
        .filter_map(|info| {
            if number(&info, "kCGWindowOwnerPID")? as i32 != pid
                || number(&info, "kCGWindowLayer")? != 0.0
                || number(&info, "kCGWindowSharingState")? == 0.0
            {
                return None;
            }
            Some(number(&info, "kCGWindowNumber")? as u32)
        })
        .collect())
}

#[cfg(target_os = "macos")]
/// The on-screen windows of the normal level, front to back.
pub fn on_screen(owner: Option<i32>) -> Vec<Window> {
    let Some(list) = windows() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|info| {
            if number(&info, "kCGWindowLayer")? != 0.0 || number(&info, "kCGWindowAlpha")? == 0.0 {
                return None;
            }
            let pid = number(&info, "kCGWindowOwnerPID")? as i32;
            if owner.is_some_and(|owner| owner != pid) {
                return None;
            }
            let bounds = info
                .objectForKey(&NSString::from_str("kCGWindowBounds"))?
                .downcast::<NSDictionary>()
                .ok()?;
            // SAFETY: the window server keys a window's bounds by string.
            let bounds: Retained<NSDictionary<NSString, AnyObject>> =
                unsafe { Retained::cast_unchecked(bounds) };
            Some(Window {
                pid,
                bounds: CGRect::new(
                    CGPoint::new(number(&bounds, "X")?, number(&bounds, "Y")?),
                    CGSize::new(number(&bounds, "Width")?, number(&bounds, "Height")?),
                ),
            })
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn cursor_point(point: CGPoint, primary_height: f64) -> CGPoint {
    CGPoint::new(point.x, primary_height - point.y)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn cursor_on_display_above_and_left_of_primary() {
    assert_eq!(
        cursor_point(CGPoint::new(-80., 1100.), 900.),
        CGPoint::new(-80., -200.)
    );
    assert_eq!(
        cursor_point(CGPoint::new(100., -20.), 900.),
        CGPoint::new(100., 920.)
    );
}

#[cfg(windows)]
fn cursor_position() -> Result<serde_json::Value, String> {
    use windows::Win32::{
        Foundation::{POINT, RECT},
        UI::WindowsAndMessaging::GetCursorPos,
    };

    let mut p = POINT::default();
    // SAFETY: p is writable for the duration of the call.
    unsafe { GetCursorPos(&mut p) }.map_err(|error| error.to_string())?;
    let (_, bounds) = nsh_platform_windows::screen_bounds(RECT {
        left: p.x,
        top: p.y,
        right: p.x + 1,
        bottom: p.y + 1,
    })
    .ok_or("No display at cursor")?;
    let point = bounds.origin;
    Ok(serde_json::json!({"x": point.x.0, "y": point.y.0}))
}

pub fn register(host: &nsh_engine::HostChannel, runtime: Option<tokio::runtime::Handle>) {
    #[cfg(target_os = "macos")]
    host.handle("desktop.cursorPosition", |call| {
        use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
        let height = CGDisplayBounds(CGMainDisplayID()).size.height;
        let point = cursor_point(objc2_app_kit::NSEvent::mouseLocation(), height);
        call.resolve(serde_json::json!({"x": point.x, "y": point.y}));
    });
    #[cfg(windows)]
    host.handle("desktop.cursorPosition", |call| {
        nsh_platform_windows::with_running_view(move |_| match cursor_position() {
            Ok(point) => call.resolve(point),
            Err(error) => call.reject(error),
        });
    });
    host.handle("desktop.windowBounds", move |call| {
        #[cfg(target_os = "macos")]
        {
            let Some(runtime) = &runtime else {
                call.reject("desktop.windowBounds requires an active runtime");
                return;
            };
            runtime.spawn_blocking(move || {
                let bounds = nsh_platform_macos::objc2::rc::autoreleasepool(|_| {
                    on_screen(None)
                        .into_iter()
                        .map(|window| {
                            let CGRect { origin, size } = window.bounds;
                            serde_json::json!({
                                "x": origin.x, "y": origin.y,
                                "width": size.width, "height": size.height,
                            })
                        })
                        .collect()
                });
                call.resolve(nsh_engine::JsonValue::Array(bounds));
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = &runtime;
        #[cfg(windows)]
        nsh_platform_windows::with_running_view(move |_| {
            use windows::Win32::{
                Foundation::RECT,
                UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect},
            };
            // SAFETY: GetForegroundWindow returns a borrowed handle. The RECT is writable.
            let window = unsafe { GetForegroundWindow() };
            let mut rect = RECT::default();
            if window.is_invalid() {
                call.resolve(serde_json::json!([]));
            } else if let Err(error) = unsafe { GetWindowRect(window, &mut rect) } {
                call.reject(error.to_string());
            } else if let Some((display, bounds)) = nsh_platform_windows::screen_bounds(rect) {
                call.resolve(serde_json::json!([{
                    "display": format!("{:016x}", display.0),
                    "x": bounds.origin.x.0, "y": bounds.origin.y.0,
                    "width": bounds.size.width.0, "height": bounds.size.height.0
                }]));
            } else {
                call.reject("No display for foreground window");
            }
        });
        #[cfg(not(any(windows, target_os = "macos")))]
        call.resolve(nsh_engine::JsonValue::Null);
    });
}
