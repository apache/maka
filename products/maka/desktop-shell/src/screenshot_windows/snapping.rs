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

//! Frozen top-level windows in front-to-back order, in physical desktop pixels.

use super::area::{Area, Pixel};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    UI::WindowsAndMessaging::*,
};

pub(super) fn on_screen() -> Vec<Area> {
    let mut windows = Vec::new();
    // SAFETY: EnumWindows synchronously passes this exclusive borrow to collect.
    unsafe { EnumWindows(Some(collect), (&raw mut windows) as LPARAM) };
    windows
}

fn eligible(visible: bool, iconic: bool, style: u32) -> bool {
    // NSH popup windows (including the screenshot stages) are tool windows.
    visible && !iconic && style & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT) == 0
}

fn is_desktop_shell_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("WorkerW") || class.eq_ignore_ascii_case("Progman")
}

fn fully_transparent(flags: u32, alpha: u8) -> bool {
    flags & LWA_ALPHA != 0 && alpha == 0
}

fn is_cloaked(status: i32, flags: u32) -> bool {
    status >= 0 && flags != 0
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
    // SAFETY: EnumWindows supplies hwnd and the live Vec from on_screen. Both
    // DWM output buffers match the type and size required by their attributes.
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if hwnd == GetShellWindow()
            || !eligible(IsWindowVisible(hwnd) != 0, IsIconic(hwnd) != 0, style)
        {
            return 1;
        }
        if style & WS_EX_LAYERED != 0 {
            let mut alpha = 255;
            let mut flags = 0;
            if GetLayeredWindowAttributes(hwnd, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
                && fully_transparent(flags, alpha)
            {
                return 1;
            }
        }
        // Explorer can host the desktop on a WorkerW distinct from GetShellWindow().
        let mut class = [0u16; 256];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        if is_desktop_shell_class(&String::from_utf16_lossy(&class[..len as usize])) {
            return 1;
        }
        let mut cloaked = 0u32;
        let status = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if is_cloaked(status, cloaked) {
            return 1;
        }
        let mut rect = RECT::default();
        let extended = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        );
        if let Some(area) = visible_frame((extended >= 0).then_some(rect), || {
            (GetWindowRect(hwnd, &mut rect) != 0).then_some(rect)
        }) {
            (*(data as *mut Vec<Area>)).push(area);
        }
    }
    1
}

fn visible_frame(extended: Option<RECT>, fallback: impl FnOnce() -> Option<RECT>) -> Option<Area> {
    extended.or_else(fallback).and_then(bounds)
}

fn bounds(rect: RECT) -> Option<Area> {
    (rect.right > rect.left && rect.bottom > rect.top).then(|| Area {
        x: rect.left.into(),
        y: rect.top.into(),
        width: i64::from(rect.right) - i64::from(rect.left),
        height: i64::from(rect.bottom) - i64::from(rect.top),
    })
}

pub(super) fn on_display(windows: &[Area], display: Area, smallest: i64) -> Vec<Area> {
    windows
        .iter()
        .filter_map(|area| {
            let clipped = area.intersection(display)?;
            (clipped.width >= smallest && clipped.height >= smallest).then_some(Area {
                x: clipped.x - display.x,
                y: clipped.y - display.y,
                ..clipped
            })
        })
        .collect()
}

pub(super) fn target(windows: &[Area], boxes: &[Area], at: Pixel) -> Option<Area> {
    let front = windows.iter().copied().find(|area| area.contains(at));
    boxes
        .iter()
        .copied()
        .find(|area| {
            area.contains(at)
                && front.is_none_or(|window| {
                    window.intersection(*area) == Some(*area)
                        && !window.near(*area, super::area::NEAR)
                })
        })
        .or(front)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_hidden_minimized_and_overlay_windows() {
        assert!(eligible(true, false, WS_EX_APPWINDOW));
        for (visible, iconic, style) in [
            (false, false, 0),
            (true, true, 0),
            (true, false, WS_EX_TOOLWINDOW),
            (true, false, WS_EX_LAYERED | WS_EX_TRANSPARENT),
        ] {
            assert!(!eligible(visible, iconic, style));
        }
    }

    #[test]
    fn exclude_desktop_hosts_but_not_application_classes() {
        for class in ["Progman", "WorkerW"] {
            assert!(is_desktop_shell_class(class));
        }
        for class in ["", "WorkerWindow", "CabinetWClass"] {
            assert!(!is_desktop_shell_class(class));
        }
    }

    #[test]
    fn only_successful_dwm_cloak_flags_exclude_a_window() {
        assert!(is_cloaked(0, 2));
        assert!(!is_cloaked(0, 0));
        assert!(!is_cloaked(-1, 2));
    }

    #[test]
    fn layered_windows_need_uniform_zero_alpha_to_be_invisible() {
        assert!(fully_transparent(LWA_ALPHA, 0));
        assert!(fully_transparent(LWA_COLORKEY | LWA_ALPHA, 0));
        assert!(!fully_transparent(LWA_ALPHA, 1));
        assert!(!fully_transparent(LWA_COLORKEY, 0));
    }

    #[test]
    fn apply_minimum_to_both_clipped_sides_at_display_scale() {
        let display = Area::spanning((0, 0), (99, 99));
        let exact = Area::spanning((4, 4), (15, 15));
        let tiny = Area::spanning((10, 10), (13, 13));
        let horizontal = Area::spanning((0, -70), (40, 10));
        let vertical = Area::spanning((96, 0), (220, 85));
        assert_eq!(
            on_display(&[tiny, vertical, exact, horizontal], display, 12),
            [exact]
        );
    }

    #[test]
    fn prefer_front_geometry_without_hiding_targets_in_exposed_back_window() {
        let front = Area::spanning((10, 10), (39, 39));
        let back = Area::spanning((0, 0), (99, 99));
        let windows = [front, back];
        let inner = Area::spanning((50, 50), (65, 65));
        assert_eq!(target(&windows, &[inner], (60, 60)), Some(inner));
        assert_eq!(target(&windows, &[inner], (70, 70)), Some(back));
        let near = Area::spanning((12, 12), (37, 37));
        let crossing = Area::spanning((20, 20), (45, 35));
        assert_eq!(target(&windows, &[near], (25, 25)), Some(front));
        assert_eq!(target(&windows, &[crossing], (25, 25)), Some(front));
    }

    #[test]
    fn prefer_visible_edges_to_invisible_resize_margins() {
        let frame = RECT {
            left: 10,
            top: 8,
            right: 100,
            bottom: 80,
        };
        let outer = RECT {
            left: 3,
            top: 8,
            right: 107,
            bottom: 87,
        };
        assert_eq!(
            visible_frame(Some(frame), || Some(outer)),
            Some(Area::spanning((10, 8), (99, 79)))
        );
        assert_eq!(
            visible_frame(None, || Some(outer)),
            Some(Area::spanning((3, 8), (106, 86)))
        );
        assert_eq!(visible_frame(Some(RECT::default()), || Some(outer)), None);
    }

    #[test]
    fn visible_frame_is_half_open_and_clipped_in_physical_pixels() {
        let rect = RECT {
            left: -150,
            top: -20,
            right: 30,
            bottom: 81,
        };
        let window = bounds(rect).unwrap();
        let left = Area::spanning((-200, -100), (-1, 99));
        let right = Area::spanning((0, 0), (99, 99));
        assert_eq!(
            on_display(&[window], left, 8),
            [Area::spanning((50, 80), (199, 180))]
        );
        assert_eq!(
            on_display(&[window], right, 8),
            [Area::spanning((0, 0), (29, 80))]
        );
        assert_eq!(
            bounds(RECT {
                right: rect.left,
                ..rect
            }),
            None
        );
        assert_eq!(
            bounds(RECT {
                bottom: rect.top - 1,
                ..rect
            }),
            None
        );
        assert!(on_display(&[right], left, 8).is_empty());
    }

    #[test]
    fn hit_only_the_front_window_or_its_contained_picture_boxes() {
        let front = Area::spanning((10, 10), (80, 80));
        let back = Area::spanning((0, 0), (40, 40));
        let inner = Area::spanning((12, 12), (25, 25));
        let windows = [front, back];
        assert_eq!(target(&windows, &[back], (15, 15)), Some(front));
        assert_eq!(target(&windows, &[inner, back], (15, 15)), Some(inner));
        assert_eq!(target(&windows, &[], (0, 0)), Some(back));
        assert_eq!(target(&[], &[inner], (15, 15)), Some(inner));
        assert_eq!(target(&windows, &[], (100, 100)), None);
    }
}
