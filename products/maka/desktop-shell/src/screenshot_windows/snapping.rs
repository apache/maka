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
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    },
    UI::WindowsAndMessaging::*,
};

pub(super) fn on_screen() -> Vec<Area> {
    let mut windows = Vec::new();
    // SAFETY: EnumWindows synchronously passes this exclusive borrow to collect.
    unsafe { EnumWindows(Some(collect), (&raw mut windows) as LPARAM) };
    windows
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
    // SAFETY: EnumWindows supplies hwnd and the live Vec from on_screen. Both
    // DWM output buffers match the type and size required by their attributes.
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if hwnd == GetShellWindow()
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || style & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT) != 0
        {
            return 1;
        }
        if style & WS_EX_LAYERED != 0 {
            let mut alpha = 255;
            let mut flags = 0;
            if GetLayeredWindowAttributes(hwnd, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
                && flags & LWA_ALPHA != 0
                && alpha == 0
            {
                return 1;
            }
        }
        // Explorer can host the desktop on a WorkerW distinct from GetShellWindow().
        let mut class = [0u16; 256];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        let class = String::from_utf16_lossy(&class[..len as usize]);
        if class.eq_ignore_ascii_case("WorkerW") || class.eq_ignore_ascii_case("Progman") {
            return 1;
        }
        let mut cloaked = 0u32;
        let status = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if status >= 0 && cloaked != 0 {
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
        })
        .and_then(|frame| zoomed_bounds(hwnd, frame))
        {
            (*(data as *mut Vec<Area>)).push(area);
        }
    }
    1
}

fn zoomed_bounds(hwnd: HWND, frame: Area) -> Option<Area> {
    // SAFETY: hwnd comes from EnumWindows; all out parameters are live local values.
    unsafe {
        if IsZoomed(hwnd) == 0 {
            return Some(frame);
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
            return Some(frame);
        }
        let monitor = bounds(info.rcMonitor)?;
        let mut client = RECT::default();
        let mut origin = POINT::default();
        let client = if frame != monitor
            && frame.intersection(monitor) == Some(monitor)
            && GetClientRect(hwnd, &mut client) != 0
            && ClientToScreen(hwnd, &mut origin) != 0
        {
            bounds(client).map(|size| Area {
                x: origin.x.into(),
                y: origin.y.into(),
                ..size
            })
        } else {
            None
        };
        maximized_frame(frame, monitor, bounds(info.rcWork)?, client)
    }
}

fn maximized_frame(frame: Area, monitor: Area, work: Area, client: Option<Area>) -> Option<Area> {
    // An oversized resize frame can span the monitor when the taskbar auto-hides.
    // Only treat its overhang as fullscreen if the client also covers the monitor.
    if frame == monitor || client.is_some_and(|area| area.intersection(monitor) == Some(monitor)) {
        Some(monitor)
    } else {
        frame.intersection(work)
    }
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
    fn maximized_frames_stop_at_work_edges_but_fullscreen_keeps_the_taskbar_pixels() {
        let monitor = Area::spanning((-1920, 0), (-1, 1079));
        let work = Area::spanning((-1920, 0), (-1, 1031));
        let outer = Area::spanning((-1928, -8), (7, 1039));
        let clipped = maximized_frame(outer, monitor, work, None).unwrap();
        assert_eq!(clipped, work);
        let neighbor = Area::spanning((0, 0), (1919, 1079));
        assert!(on_display(&[clipped], neighbor, 8).is_empty());
        assert_eq!(maximized_frame(monitor, monitor, work, None), Some(monitor));
        let over = Area::spanning((-1928, -8), (7, 1087));
        let auto_hide = Area::spanning((-1920, 0), (-1, 1077));
        assert_eq!(
            maximized_frame(over, monitor, auto_hide, Some(auto_hide)),
            Some(auto_hide)
        );
        assert_eq!(
            maximized_frame(over, monitor, work, Some(monitor)),
            Some(monitor)
        );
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
        assert_eq!(target(&[], &[inner], (60, 60)), Some(inner));
        assert_eq!(target(&windows, &[], (100, 100)), None);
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
}
