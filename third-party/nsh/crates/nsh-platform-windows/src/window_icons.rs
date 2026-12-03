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

//! An override shared by the top-level windows on this UI thread.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{HiDpi::GetSystemMetricsForDpi, WindowsAndMessaging::*},
    },
    core::Result,
};

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: created without LR_SHARED, and detached from every window before replacement.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

struct AlignedPng {
    words: Vec<u32>,
    len: usize,
}

impl AlignedPng {
    fn new(png: &[u8]) -> Self {
        // CreateIconFromResourceEx requires DWORD-aligned input even for PNG.
        let words = png
            .chunks(4)
            .map(|chunk| {
                let mut bytes = [0; 4];
                bytes[..chunk.len()].copy_from_slice(chunk);
                u32::from_ne_bytes(bytes)
            })
            .collect();
        Self {
            words,
            len: png.len(),
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: words contains all self.len initialized bytes for &self's lifetime.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.len) }
    }
}

type Handles = [HICON; 2];
struct Icons([OwnedIcon; 2]);

impl Icons {
    fn decode(png: &AlignedPng, dpi: u32) -> Result<Self> {
        // The RT_ICON payload is PNG. User32 handles resampling, BGRA and the transparency mask.
        let bytes = png.bytes();
        let load = |x, y| {
            // SAFETY: input is a live aligned buffer; metrics come from the window's DPI.
            unsafe {
                CreateIconFromResourceEx(
                    bytes,
                    true,
                    0x30000,
                    GetSystemMetricsForDpi(x, dpi),
                    GetSystemMetricsForDpi(y, dpi),
                    LR_DEFAULTCOLOR,
                )
                .map(OwnedIcon)
            }
        };
        Ok(Self([
            load(SM_CXICON, SM_CYICON)?,
            load(SM_CXSMICON, SM_CYSMICON)?,
        ]))
    }
    fn handles(&self) -> Handles {
        [self.0[0].0, self.0[1].0]
    }
}

struct Selected {
    png: AlignedPng,
    by_dpi: Vec<(u32, Icons)>,
}

impl Selected {
    fn new(png: &[u8]) -> Self {
        Self {
            png: AlignedPng::new(png),
            by_dpi: Vec::new(),
        }
    }

    fn handles_for(&mut self, dpi: u32) -> Result<Handles> {
        if let Some((_, icons)) = self.by_dpi.iter().find(|(cached, _)| *cached == dpi) {
            return Ok(icons.handles());
        }
        let icons = Icons::decode(&self.png, dpi)?;
        let handles = icons.handles();
        self.by_dpi.push((dpi, icons));
        Ok(handles)
    }
}

fn install(hwnd: HWND, handles: Handles) -> Handles {
    std::array::from_fn(|i| {
        // SAFETY: this thread owns the window. User32 borrows, rather than consumes, the icons.
        let old = unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM([ICON_BIG, ICON_SMALL][i] as usize)),
                Some(LPARAM(handles[i].0 as isize)),
            )
        };
        HICON(old.0 as _)
    })
}

struct Window {
    hwnd: HWND,
    // Null means inherit the class icon. The original handles are never ours to destroy.
    original: Cell<Option<Handles>>,
}

impl Window {
    fn select(&self, icons: Option<Handles>) {
        if let Some(icons) = icons {
            let previous = install(self.hwnd, icons);
            if self.original.get().is_none() {
                self.original.set(Some(previous));
            }
        } else if let Some(previous) = self.original.take() {
            install(self.hwnd, previous);
        }
    }
}

#[derive(Default)]
struct Windows {
    selected: Option<Selected>,
    open: Vec<Rc<Window>>,
}

thread_local! { static WINDOWS: RefCell<Windows> = RefCell::default(); }

pub(crate) fn opened(hwnd: HWND) {
    let window = Rc::new(Window {
        hwnd,
        original: Cell::default(),
    });
    let dpi = crate::window::dpi(hwnd);
    let icons = WINDOWS.with_borrow_mut(|s| {
        s.open.push(window.clone());
        s.selected
            .as_mut()
            .and_then(|selected| selected.handles_for(dpi).ok())
    });
    if icons.is_some() {
        window.select(icons);
    }
}

pub(crate) fn closed(hwnd: HWND) {
    WINDOWS.with_borrow_mut(|s| s.open.retain(|window| window.hwnd != hwnd));
}

pub(crate) fn dpi_changed(hwnd: HWND) {
    refresh_dpi(hwnd, crate::window::dpi(hwnd));
}

fn refresh_dpi(hwnd: HWND, dpi: u32) {
    let update = WINDOWS.with_borrow_mut(|s| {
        let window = s.open.iter().find(|window| window.hwnd == hwnd)?.clone();
        let handles = s.selected.as_mut()?.handles_for(dpi).ok()?;
        Some((window, handles))
    });
    if let Some((window, handles)) = update {
        window.select(Some(handles));
    }
}

/// Returns `hwnd`'s startup small icon without exposing an active override handle that
/// [`set_application_icon`] may later destroy.
pub(crate) fn startup_small_icon(hwnd: HWND) -> Option<HICON> {
    let tracked = WINDOWS.with_borrow(|s| {
        s.open
            .iter()
            .find(|window| window.hwnd == hwnd)
            .and_then(|window| window.original.get())
    });
    if let Some([_, small]) = tracked {
        return (!small.0.is_null()).then_some(small);
    }
    // SAFETY: no override is active on `hwnd`, so WM_GETICON returns its process-lived startup icon.
    let icon = unsafe { SendMessageW(hwnd, WM_GETICON, Some(WPARAM(ICON_SMALL as usize)), None) };
    (icon.0 != 0).then_some(HICON(icon.0 as _))
}

/// On the app's UI thread, change current and future windows' icons. None restores each
/// window's startup icon. The independently configured notification-area icon is unchanged.
pub fn set_application_icon(png: Option<&[u8]>) -> Result<()> {
    let windows = WINDOWS.with_borrow(|s| s.open.clone());
    let mut next = png.map(Selected::new);
    let mut plan = Vec::with_capacity(windows.len());
    if let Some(selected) = next.as_mut() {
        if windows.is_empty() {
            selected.handles_for(96)?;
        } else {
            for window in &windows {
                let handles = selected.handles_for(crate::window::dpi(window.hwnd))?;
                plan.push((window.clone(), Some(handles)));
            }
        }
    } else {
        for window in windows {
            plan.push((window, None));
        }
    }
    // Keep the old icons alive until detached. WM_SETICON dispatches synchronously;
    // never borrow the registry across window code.
    let old = WINDOWS.with_borrow_mut(|s| std::mem::replace(&mut s.selected, next));
    for (window, handles) in plan {
        window.select(handles);
    }
    drop(old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;

    fn window() -> Result<HWND> {
        // SAFETY: built-in class; the test owns the hidden window on this thread.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_OVERLAPPED,
                0,
                0,
                32,
                32,
                None,
                None,
                None,
                None,
            )
        }
    }

    #[test]
    fn replaces_both_icons_on_existing_and_later_windows_and_restores_defaults() -> Result<()> {
        let mut encoded = std::io::Cursor::new(Vec::new());
        ::image::RgbaImage::from_pixel(8, 8, ::image::Rgba([12, 34, 56, 128]))
            .write_to(&mut encoded, ::image::ImageFormat::Png)
            .expect("encode test icon");
        let png = encoded.get_ref();
        let mut rgb_encoded = std::io::Cursor::new(Vec::new());
        ::image::RgbImage::from_pixel(8, 8, ::image::Rgb([12, 34, 56]))
            .write_to(&mut rgb_encoded, ::image::ImageFormat::Png)
            .expect("encode rgb test icon");
        let rgb_png = rgb_encoded.get_ref();
        let first = window()?;
        let get = |hwnd| {
            [ICON_BIG, ICON_SMALL].map(|kind| {
                // SAFETY: the test owns hwnd.
                unsafe { SendMessageW(hwnd, WM_GETICON, Some(WPARAM(kind as usize)), None).0 }
            })
        };
        // SAFETY: LoadIconW returns a shared stock icon, which must survive replacement.
        let stock = unsafe { LoadIconW(None, IDI_APPLICATION)? };
        install(first, [stock; 2]);
        let default = get(first);
        opened(first);
        set_application_icon(Some(png))?;
        let custom = get(first);
        assert!(custom.iter().all(|h| *h != 0));
        assert_ne!(default, custom);
        assert_eq!(startup_small_icon(first), Some(stock));
        let second = window()?;
        let inherited = get(second);
        opened(second);
        assert_eq!(get(second), custom);
        assert_eq!(startup_small_icon(second), None);
        // DPI change decodes and caches scaled handles while keeping the original DPI alive.
        let initial_dpi = crate::window::dpi(first);
        let other_dpi = if initial_dpi == 192 { 96 } else { 192 };
        refresh_dpi(first, other_dpi);
        let scaled = get(first);
        assert!(scaled.iter().all(|h| *h != 0));
        assert_ne!(scaled, custom);
        assert_eq!(get(second), custom);
        refresh_dpi(first, initial_dpi);
        assert_eq!(get(first), custom);
        refresh_dpi(first, other_dpi);
        assert_eq!(get(first), scaled);
        assert!(set_application_icon(Some(b"not an icon")).is_err());
        assert_eq!(get(first), scaled);
        assert_eq!(get(second), custom);
        set_application_icon(Some(rgb_png))?;
        assert_ne!(get(second), custom);
        for old in custom.into_iter().chain(scaled) {
            // SAFETY: User32 validates the opaque handle; every replaced pair should be gone.
            assert!(unsafe { CopyIcon(HICON(old as _)) }.is_err());
        }
        set_application_icon(None)?;
        assert_eq!(get(first), default);
        assert_eq!(get(second), inherited);
        assert_eq!(startup_small_icon(first), Some(stock));
        for hwnd in [first, second] {
            closed(hwnd);
            // SAFETY: these are the test's windows, no longer tracked.
            unsafe {
                DestroyWindow(hwnd)?;
            }
        }
        Ok(())
    }
}
