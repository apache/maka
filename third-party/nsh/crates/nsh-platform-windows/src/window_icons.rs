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
        UI::WindowsAndMessaging::*,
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

type Handles = [HICON; 2];
struct Icons([OwnedIcon; 2]);

impl Icons {
    fn decode(png: &[u8]) -> Result<Self> {
        // The RT_ICON payload is PNG. User32 handles resampling, BGRA and the transparency mask;
        // CreateIconFromResourceEx requires DWORD-aligned input even for PNG.
        let words: Vec<u32> = png
            .chunks(4)
            .map(|chunk| {
                let mut bytes = [0; 4];
                bytes[..chunk.len()].copy_from_slice(chunk);
                u32::from_ne_bytes(bytes)
            })
            .collect();
        // SAFETY: words contains all png.len() initialized bytes and outlives both calls.
        let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), png.len()) };
        let load = |x, y| {
            // SAFETY: input is a live aligned buffer, dimensions are system icon metrics.
            unsafe {
                CreateIconFromResourceEx(
                    bytes,
                    true,
                    0x30000,
                    GetSystemMetrics(x),
                    GetSystemMetrics(y),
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
    selected: Option<Icons>,
    open: Vec<Rc<Window>>,
}

thread_local! { static WINDOWS: RefCell<Windows> = RefCell::default(); }

pub(crate) fn opened(hwnd: HWND) {
    let window = Rc::new(Window {
        hwnd,
        original: Cell::default(),
    });
    let icons = WINDOWS.with_borrow_mut(|s| {
        s.open.push(window.clone());
        s.selected.as_ref().map(Icons::handles)
    });
    window.select(icons);
}

pub(crate) fn closed(hwnd: HWND) {
    WINDOWS.with_borrow_mut(|s| s.open.retain(|window| window.hwnd != hwnd));
}

/// On the app's UI thread, change current and future windows' icons. None restores each
/// window's startup icon. The independently configured notification-area icon is unchanged.
pub fn set_application_icon(png: Option<&[u8]>) -> Result<()> {
    let next = png.map(Icons::decode).transpose()?;
    let handles = next.as_ref().map(Icons::handles);
    // Keep the old icons alive until detached. WM_SETICON dispatches synchronously;
    // never borrow the registry across window code.
    let (old, windows) =
        WINDOWS.with_borrow_mut(|s| (std::mem::replace(&mut s.selected, next), s.open.clone()));
    for window in windows {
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
        let second = window()?;
        let inherited = get(second);
        opened(second);
        assert_eq!(get(second), custom);
        assert!(set_application_icon(Some(b"not an icon")).is_err());
        assert_eq!(get(first), custom);
        set_application_icon(Some(png))?;
        assert_ne!(get(second), custom);
        for old in custom {
            // SAFETY: User32 validates the opaque handle; the replaced pair should be gone.
            assert!(unsafe { CopyIcon(HICON(old as _)) }.is_err());
        }
        set_application_icon(None)?;
        assert_eq!(get(first), default);
        assert_eq!(get(second), inherited);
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
