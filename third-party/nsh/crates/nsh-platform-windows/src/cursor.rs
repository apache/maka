//! `cursor: vertical-text`: Windows has no system cursor for vertical text,
//! so the I-beam of the user's scheme is turned a quarter turn. Turning
//! theirs, rather than shipping an image, keeps the color they chose. The
//! system sizes its own cursors for each display and for the pointer size of
//! the accessibility settings but shows an app's as it was made, so it is
//! made at that size, from the image the system shows at that size. Made on
//! first use, then kept for the thread.

use std::{cell::RefCell, ffi::c_void};

use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC,
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetObjectW,
            HBITMAP, HGDIOBJ,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW},
        },
        UI::{
            HiDpi::GetSystemMetricsForDpi,
            WindowsAndMessaging::{
                CopyImage, CreateIconIndirect, DestroyCursor, GetIconInfo, HCURSOR, HICON,
                ICONINFO, IDC_IBEAM, IMAGE_CURSOR, LR_DEFAULTCOLOR, LR_LOADFROMFILE, LoadCursorW,
                LoadImageW, SM_CXCURSOR, SetCursor,
            },
        },
    },
    core::{PCWSTR, w},
};

/// What a cursor is made from.
#[derive(PartialEq)]
struct Source {
    /// The DPI of the window it is shown over.
    dpi: u32,
    /// The user's pointer size ([`base_size`]).
    base: u32,
    /// The user's I-beam ([`beam_file`]).
    file: Option<Vec<u16>>,
}

/// The turned I-beam of a thread.
struct Turned {
    /// `None` when it could not be made. Not made again until it is out of
    /// date: the window asks on every mouse move.
    cursor: Option<HCURSOR>,
    from: Source,
    /// The image in the user's file may have changed since. The cursor is
    /// kept until the next one replaces it: one on show must not be destroyed.
    stale: bool,
}

thread_local! {
    static TURNED: RefCell<Option<Turned>> = const { RefCell::new(None) };
}

/// Shows the I-beam for vertical text at `dpi`. False when it could not be
/// made.
pub(crate) fn set_vertical_text(dpi: u32) -> bool {
    // Read each time, which takes microseconds: Windows sends no
    // `WM_SETTINGCHANGE` when the pointer goes back to its default size or
    // to a scheme that comes with Windows.
    let from = Source {
        dpi,
        base: base_size(),
        file: beam_file(),
    };
    TURNED.with_borrow_mut(|last| {
        if let Some(kept) = last.as_ref().filter(|t| t.from == from && !t.stale) {
            if kept.cursor.is_some() {
                // SAFETY: a cursor of this thread's, destroyed only once replaced.
                unsafe { SetCursor(kept.cursor) };
            }
            return kept.cursor.is_some();
        }
        let cursor = make(&from);
        // SAFETY: as above. Without one the caller shows a system cursor
        // instead.
        unsafe { SetCursor(cursor) };
        let old = last.replace(Turned {
            cursor,
            from,
            stale: false,
        });
        if let Some(old) = old.and_then(|t| t.cursor) {
            // SAFETY: made by `turned`, and no longer on show.
            let _ = unsafe { DestroyCursor(old) };
        }
        cursor.is_some()
    })
}

/// The user's cursors may have changed (`WM_SETTINGCHANGE`), in the same file
/// too: the next [`set_vertical_text`] turns the I-beam again.
pub(crate) fn scheme_changed() {
    TURNED.with_borrow_mut(|turned| {
        if let Some(turned) = turned {
            turned.stale = true;
        }
    });
}

fn make(from: &Source) -> Option<HCURSOR> {
    beam(from.file.as_deref(), shown_size(from.base, from.dpi))
        .and_then(|beam| {
            let turned = turned(beam);
            // SAFETY: made above, never shown.
            let _ = unsafe { DestroyCursor(beam) };
            turned
        })
        .inspect_err(|e| log::warn!("the cursor for vertical text could not be made: {e}"))
        .ok()
}

/// The user's I-beam as the system shows it `side` pixels wide and high. The
/// caller owns it.
///
/// `LoadCursorW` answers with the 32-pixel image only, and `CopyImage`
/// stretches that one, while the system shows the other images it has. So
/// they are loaded from where the system has them: `file`, the null-terminated
/// path of the user's own, else user32.
fn beam(file: Option<&[u16]>, side: i32) -> windows::core::Result<HCURSOR> {
    /// The I-beam's images in user32, which has no name for them. Without
    /// them the 32-pixel image is stretched.
    const IBEAM_IMAGES: PCWSTR = PCWSTR(101 as *const u16);

    // SAFETY: a valid path or a resource of a module that stays loaded.
    let loaded = unsafe {
        match file {
            Some(path) => LoadImageW(
                None,
                PCWSTR(path.as_ptr()),
                IMAGE_CURSOR,
                side,
                side,
                LR_LOADFROMFILE,
            ),
            None => GetModuleHandleW(w!("user32.dll")).and_then(|user32| {
                LoadImageW(
                    Some(user32.into()),
                    IBEAM_IMAGES,
                    IMAGE_CURSOR,
                    side,
                    side,
                    LR_DEFAULTCOLOR,
                )
            }),
        }
    };
    let image = loaded.or_else(|_| {
        // SAFETY: a shared system cursor, only read.
        unsafe {
            let shared = LoadCursorW(None, IDC_IBEAM)?;
            CopyImage(HANDLE(shared.0), IMAGE_CURSOR, side, side, LR_DEFAULTCOLOR)
        }
    })?;
    Ok(HCURSOR(image.0))
}

/// The null-terminated path of the I-beam in the user's scheme or pointer
/// settings, `None` for the system's.
fn beam_file() -> Option<Vec<u16>> {
    let mut path = [0u16; 1024];
    let mut bytes = size_of_val(&path) as u32;
    // SAFETY: valid strings; the output holds the `bytes` given.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Cursors"),
            w!("IBeam"),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    (read.is_ok() && path[0] != 0).then(|| path[..bytes as usize / 2].to_vec())
}

/// The side of the system's cursors at 100 %, in pixels: 32, or the size
/// chosen in the accessibility settings, which no documented call reports
/// (`SM_CXCURSOR` stays the same).
fn base_size() -> u32 {
    let mut size = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: valid strings; the output holds the `bytes` given.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Cursors"),
            w!("CursorBaseSize"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut size).cast()),
            Some(&mut bytes),
        )
    };
    // The settings offer 32 to 256.
    if read.is_ok() {
        size.clamp(32, 256)
    } else {
        32
    }
}

/// The side in pixels at which the system shows a cursor of `base` at `dpi`.
/// It grows in steps, not with the DPI: 32 pixels at 125 %, 64 at 250 %.
fn shown_size(base: u32, dpi: u32) -> i32 {
    // SAFETY: plain call.
    let side = unsafe { GetSystemMetricsForDpi(SM_CXCURSOR, dpi) };
    side * base as i32 / 32
}

/// A bitmap of ours, deleted with it.
struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: a bitmap this module owns, selected into no DC.
        let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
    }
}

/// The images of a cursor: `0x00RRGGBB` or BGRA pixels, from the top.
struct Images {
    width: usize,
    height: usize,
    /// What is kept of the screen (AND). Without `color`, the pixels that
    /// are drawn or inverted (XOR) follow below it.
    mask: Vec<u32>,
    color: Option<Vec<u32>>,
    hot_spot: (usize, usize),
}

/// `cursor` turned a quarter turn clockwise. The caller owns it.
fn turned(cursor: HCURSOR) -> windows::core::Result<HCURSOR> {
    let from = read(cursor)?;
    let turn = |pixels: &[u32]| quarter_turn(pixels, from.width, from.height);
    create(&Images {
        width: from.height,
        height: from.width,
        mask: from
            .mask
            .chunks_exact(from.width * from.height)
            .flat_map(turn)
            .collect(),
        color: from.color.as_deref().map(turn),
        hot_spot: (
            (from.height - 1).saturating_sub(from.hot_spot.1),
            from.hot_spot.0,
        ),
    })
}

/// `pixels` (`width` by `height`, by rows) turned clockwise.
fn quarter_turn(pixels: &[u32], width: usize, height: usize) -> Vec<u32> {
    (0..width)
        .flat_map(|x| (0..height).rev().map(move |y| pixels[y * width + x]))
        .collect()
}

fn read(cursor: HCURSOR) -> windows::core::Result<Images> {
    let mut info = ICONINFO::default();
    // SAFETY: a live cursor; the bitmaps it answers with are ours.
    unsafe { GetIconInfo(HICON(cursor.0), &mut info) }?;
    let mask = Bitmap(info.hbmMask);
    let color = (!info.hbmColor.is_invalid()).then(|| Bitmap(info.hbmColor));
    let (width, rows, mask) = pixels(&mask)?;
    let (height, color) = match &color {
        Some(color) => (rows, Some(pixels(color)?.2)),
        None => (rows / 2, None),
    };
    Ok(Images {
        width,
        height,
        mask,
        color,
        hot_spot: (info.xHotspot as usize, info.yHotspot as usize),
    })
}

/// A 32-bit bitmap's format, its rows from the top.
fn format(width: usize, height: usize) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The width, height and pixels of `bitmap`.
fn pixels(bitmap: &Bitmap) -> windows::core::Result<(usize, usize, Vec<u32>)> {
    let mut size = BITMAP::default();
    // SAFETY: a live bitmap; the output has the size given.
    let read = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut size).cast()),
        )
    };
    if read == 0 || size.bmWidth <= 0 || size.bmHeight <= 0 {
        return Err(windows::core::Error::from_thread());
    }
    let (width, height) = (size.bmWidth as usize, size.bmHeight as usize);
    let mut pixels = vec![0u32; width * height];
    // SAFETY: `pixels` holds the rows `format` describes; the DC is
    // released here.
    let rows = unsafe {
        let dc = CreateCompatibleDC(None);
        let rows = GetDIBits(
            dc,
            bitmap.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut format(width, height),
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        rows
    };
    if rows as usize != height {
        return Err(windows::core::Error::from_thread());
    }
    Ok((width, height, pixels))
}

fn create(images: &Images) -> windows::core::Result<HCURSOR> {
    let mask = {
        // One bit a pixel, each row filling whole 16-bit words.
        let stride = images.width.div_ceil(16) * 2;
        let rows = images.mask.len() / images.width;
        let mut bits = vec![0u8; stride * rows];
        for (i, pixel) in images.mask.iter().enumerate() {
            if pixel & 0x00FF_FFFF != 0 {
                let (x, y) = (i % images.width, i / images.width);
                bits[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        // SAFETY: `bits` has `rows` rows of the stride GDI expects.
        Bitmap(unsafe {
            CreateBitmap(
                images.width as i32,
                rows as i32,
                1,
                1,
                Some(bits.as_ptr().cast()),
            )
        })
    };
    let color = match &images.color {
        Some(pixels) => {
            let mut bits: *mut c_void = std::ptr::null_mut();
            // SAFETY: the section has the `width * height` pixels `pixels`
            // does, and nothing else uses it yet.
            unsafe {
                let bitmap = Bitmap(CreateDIBSection(
                    None,
                    &format(images.width, images.height),
                    DIB_RGB_COLORS,
                    &mut bits,
                    None,
                    0,
                )?);
                bits.cast::<u32>()
                    .copy_from_nonoverlapping(pixels.as_ptr(), pixels.len());
                Some(bitmap)
            }
        }
        None => None,
    };
    // SAFETY: live bitmaps, which the cursor copies.
    let icon = unsafe {
        CreateIconIndirect(&ICONINFO {
            fIcon: false.into(),
            xHotspot: images.hot_spot.0 as u32,
            yHotspot: images.hot_spot.1 as u32,
            hbmMask: mask.0,
            hbmColor: color.as_ref().map(|b| b.0).unwrap_or_default(),
        })
    }?;
    Ok(HCURSOR(icon.0))
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::GetCursor;

    use super::*;

    /// Asserts that `to` shows `from` turned clockwise, hot spot included.
    fn assert_turned(from: &Images, to: &Images) {
        assert_eq!((to.width, to.height), (from.height, from.width));
        assert_eq!(to.mask.len(), from.mask.len());
        assert_eq!(to.color.is_some(), from.color.is_some());
        let area = from.width * from.height;
        for y in 0..from.height {
            for x in 0..from.width {
                let old = y * from.width + x;
                let new = x * to.width + (to.width - 1 - y);
                for half in (0..from.mask.len()).step_by(area) {
                    assert_eq!(to.mask[half + new], from.mask[half + old], "mask {x}, {y}");
                }
                if let (Some(to), Some(from)) = (&to.color, &from.color) {
                    assert_eq!(to[new], from[old], "color {x}, {y}");
                }
            }
        }
        assert_eq!(
            to.hot_spot,
            (from.height - 1 - from.hot_spot.1, from.hot_spot.0)
        );
    }

    #[test]
    fn turns_clockwise() {
        // 1 2 3      4 1
        // 4 5 6  to  5 2
        //            6 3
        assert_eq!(quarter_turn(&[1, 2, 3, 4, 5, 6], 3, 2), [4, 1, 5, 2, 6, 3]);
    }

    #[test]
    fn vertical_text_is_the_system_beam_turned() {
        for side in [32, 48, 64, 72, 128] {
            let beam = beam(beam_file().as_deref(), side).unwrap();
            let cursor = turned(beam).unwrap();
            let images = read(cursor).unwrap();
            assert_turned(&read(beam).unwrap(), &images);
            assert_eq!(
                (images.width, images.height),
                (side as usize, side as usize)
            );
            for cursor in [beam, cursor] {
                // SAFETY: cursors made here, not on show.
                unsafe { DestroyCursor(cursor) }.unwrap();
            }
        }
    }

    #[test]
    fn sizes_follow_the_display_and_the_settings() {
        // What Windows 11 showed for its own I-beam.
        let sizes = [96, 120, 144, 168, 192, 240, 288].map(|dpi| shown_size(32, dpi));
        assert_eq!(sizes, [32, 32, 48, 48, 64, 64, 96]);
        assert_eq!(shown_size(48, 144), 72);
        assert_eq!(shown_size(64, 96), 64);
        assert_eq!(shown_size(64, 192), 128);
    }

    #[test]
    fn colored_beams_keep_their_colors() {
        // An accessibility scheme's cursors are colored, with alpha.
        let size = 32;
        let at = |x: usize, y: usize| (14..17).contains(&x) && (4..25).contains(&y);
        let points = || (0..size * size).map(|i| (i % size, i / size));
        let from = create(&Images {
            width: size,
            height: size,
            mask: points()
                .map(|(x, y)| if at(x, y) { 0 } else { 0x00FF_FFFF })
                .collect(),
            color: Some(
                points()
                    .map(|(x, y)| if at(x, y) { 0xFFFF_0000 | y as u32 } else { 0 })
                    .collect(),
            ),
            hot_spot: (15, 9),
        })
        .unwrap();
        let to = turned(from).unwrap();
        let images = read(to).unwrap();
        assert_turned(&read(from).unwrap(), &images);
        assert_eq!(images.hot_spot, (22, 15));
        assert_eq!(images.color.unwrap()[15 * size + (31 - 9)], 0xFFFF_0009);
        for cursor in [from, to] {
            // SAFETY: cursors made here, not on show.
            unsafe { DestroyCursor(cursor) }.unwrap();
        }
    }

    #[test]
    fn made_once_for_a_display_until_the_settings_change() {
        // SAFETY: reads this thread's cursor.
        let shown = || unsafe { GetCursor() };
        let width = |cursor| read(cursor).unwrap().width as i32;
        // SAFETY: a handle of this thread's, only queried.
        let gone = |cursor: HCURSOR| unsafe {
            GetIconInfo(HICON(cursor.0), &mut ICONINFO::default()).is_err()
        };
        assert!(set_vertical_text(96));
        let first = shown();
        assert!(set_vertical_text(96));
        assert_eq!(shown(), first);
        assert_eq!(width(first), shown_size(base_size(), 96));

        // Onto a display at 200 %.
        assert!(set_vertical_text(192));
        let second = shown();
        assert_eq!(width(second), shown_size(base_size(), 192));
        assert!(gone(first), "the replaced cursor leaked");

        scheme_changed();
        assert_eq!(shown(), second, "the one on show stays until replaced");
        assert!(set_vertical_text(192));
        assert!(TURNED.with_borrow(|t| {
            t.as_ref()
                .is_some_and(|t| !t.stale && t.cursor == Some(shown()))
        }));
        assert!(gone(second), "the replaced cursor leaked");

        // Another size or scheme, which Windows may not tell.
        TURNED.with_borrow_mut(|t| t.as_mut().unwrap().from.base += 16);
        let third = shown();
        assert!(set_vertical_text(192));
        assert!(gone(third), "kept for the old size");
    }
}
