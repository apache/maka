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
