//! Input as a user's hands give it, made in process (on the main thread):
//! pointers and wheels through the handlers the window's messages go
//! through ([`crate::input`]), keys and text ([`crate::text_input`], or
//! the focused web page's window), and pictures of the window. The agent
//! of `nsh test --target windows` acts with them ([`crate::agent`]).

use std::rc::Rc;

use nsh_core::{NodeId, ROOT_ID};
use windows::Win32::Foundation::HWND;

use crate::{
    input::{KeyEvent, Modifiers, PointerEvent, PointerKind},
    surface::Surface,
    view::NshView,
};

thread_local! {
    /// The modifier keys the agent holds down (`keyboard.down`): the
    /// pointer events it makes until they are let go carry them.
    static HELD: std::cell::Cell<Modifiers> = std::cell::Cell::new(Modifiers::default());
    /// The mouse buttons the agent's pointer holds down (bit `n` for
    /// button `n`), from its last pointer event.
    static BUTTONS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Whether the agent's pointer holds a button down: between a press's
/// down and up, and through a drag. The window then hears none of the
/// user's pointer messages ([`crate::window`]): the system's motionless
/// `WM_MOUSEMOVE` to a window raised over the resting pointer would move
/// the agent's pointer, which shares the mouse's key, and cancel the press.
pub(crate) fn agent_holds() -> bool {
    BUTTONS.with(|b| b.get() != 0)
}

/// Forgets what the agent's pointer holds: the user pressed the mouse
/// themselves. A press the agent never let go of (a session that ended
/// within a `dragAndHold`, or whose window closed before the up) must not
/// keep the user's mouse from the app.
pub(crate) fn release_agent() {
    BUTTONS.with(|b| b.set(0));
}

/// Holds the modifier keys `keys` (`mod+shift`) down or lets go of them.
pub(crate) fn hold(keys: Modifiers, down: bool) {
    HELD.with(|held| {
        let mut m = held.get();
        if keys.shift {
            m.shift = down;
        }
        if keys.ctrl {
            m.ctrl = down;
        }
        if keys.alt {
            m.alt = down;
        }
        if keys.meta {
            m.meta = down;
        }
        held.set(m);
    });
}

/// The modifier keys the agent holds.
pub(crate) fn held_keys() -> Modifiers {
    HELD.with(|held| held.get())
}

/// A pointer event of the mouse's `button` (0: primary, 3: back) at `x`,
/// `y` (points, root coordinates), with the buttons `held` after it (bit
/// `n` for button `n`, as a mouse message's `wparam` tells them).
pub(crate) fn pointer(
    surface: &Rc<Surface>,
    kind: PointerKind,
    x: f32,
    y: f32,
    button: u8,
    held: u8,
) {
    pointer_clicks(surface, kind, x, y, button, held, 1);
}

/// [`pointer`] for a press that is click `clicks` of a run at its place
/// (2: a double click), as the window counts real presses.
pub(crate) fn pointer_clicks(
    surface: &Rc<Surface>,
    kind: PointerKind,
    x: f32,
    y: f32,
    button: u8,
    held: u8,
    clicks: u32,
) {
    BUTTONS.with(|b| b.set(held));
    crate::input::pointer(
        surface,
        PointerEvent {
            kind,
            x,
            y,
            button,
            buttons: held,
            pointer: 1,
            touch: false,
            pen: false,
            time: surface.clock(),
            modifiers: held_keys(),
            clicks,
        },
    );
}

/// The window of another module that has the keyboard focus (a web view's
/// page), if any.
fn focused_child(surface: &Surface) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    // SAFETY: a plain query.
    let focus = unsafe { GetFocus() };
    // The app's own windows (the host's and those it opens) take keys
    // through their input root ([`crate::agent`]'s focused window).
    (!focus.is_invalid() && focus != surface.hwnd() && crate::window::surface_of(focus).is_none())
        .then_some(focus)
}

/// Types `text` into the focused page (posted as `WM_CHAR`s to its window,
/// as the keyboard would), else into the focused field.
pub(crate) fn type_text(surface: &Rc<Surface>, text: &str) {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{PostMessageW, WM_CHAR},
    };
    let Some(hwnd) = focused_child(surface) else {
        if crate::system::dialog_shown(surface) {
            crate::system::char_input(surface, text);
            return;
        }
        if crate::text_input::focused_in(surface, surface.input_root().id()).is_none()
            && text.chars().any(|c| !c.is_control() && c != ' ')
        {
            crate::keyboard::focus_text_target(surface);
        }
        crate::text_input::char_input(surface, text);
        return;
    };
    for unit in text.encode_utf16() {
        // SAFETY: posting plain messages to a live window.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CHAR, WPARAM(unit as usize), LPARAM(1)) };
    }
}

/// Presses `vk` in the focused page; false when nsh has the focus.
fn press_in_child(surface: &Surface, vk: u16) -> bool {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP},
    };
    let Some(hwnd) = focused_child(surface) else {
        return false;
    };
    // SAFETY: posting plain messages to a live window.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1));
        if matches!(vk, 0x08 | 0x09 | 0x0D | 0x1B) {
            // What `TranslateMessage` adds for these keys.
            let _ = PostMessageW(Some(hwnd), WM_CHAR, WPARAM(vk as usize), LPARAM(1));
        }
        let _ = PostMessageW(
            Some(hwnd),
            WM_KEYUP,
            WPARAM(vk as usize),
            LPARAM((1 | (3 << 30)) as isize),
        );
    }
    true
}

/// Presses and releases the virtual key `vk` with `modifiers`.
pub(crate) fn press(surface: &Rc<Surface>, vk: u16, modifiers: Modifiers) {
    // The keys the agent holds (`keyboard.down`) too.
    let h = held_keys();
    let modifiers = Modifiers {
        shift: modifiers.shift || h.shift,
        ctrl: modifiers.ctrl || h.ctrl,
        alt: modifiers.alt || h.alt,
        meta: modifiers.meta || h.meta,
    };
    if modifiers == Modifiers::default() && press_in_child(surface, vk) {
        return;
    }
    for down in [true, false] {
        let window = surface.input_root().id();
        let was_input = crate::text_input::focused_in(surface, window).is_some();
        let handled = crate::input::key(
            surface,
            KeyEvent {
                vk,
                down,
                repeat: false,
                modifiers,
                scan: 0,
                extended: false,
                sys: false,
                translated: false,
                time: None,
            },
        );
        let moved_to_input = !was_input
            && !matches!(vk, 0x09 | 0x0D | 0x20)
            && crate::text_input::focused_in(surface, window).is_some();
        // Unhandled printable keys, and typing keys that `captureKeys="text"`
        // moved into an input, type their character as `TranslateMessage`
        // would.
        if down
            && (!handled || moved_to_input)
            && !modifiers.ctrl
            && !modifiers.alt
            && !modifiers.meta
        {
            let ch = match vk {
                0x20 => Some(' '),
                0x0D => Some('\r'),
                0x09 => Some('\t'),
                // The US layout's character, Shift's for `shift+8` (`*`).
                _ => match nsh_core::keymap::Key::from_virtual_key(vk) {
                    Some(nsh_core::keymap::Key::Char(c)) if modifiers.shift => {
                        Some(nsh_core::keymap::shifted(c))
                    }
                    Some(nsh_core::keymap::Key::Char(c)) => Some(c),
                    _ => None,
                },
            };
            if let Some(ch) = ch {
                crate::text_input::char_input(surface, &ch.to_string());
            }
        }
    }
}

/// The window of the app's own a desktop test step acts in, as the user
/// would: `target` (a window [`crate::agent`] was told to act in), else
/// the focused one, else the first open one (a background host focuses no
/// window: it stands in, as the headless model does). The host is never a
/// user window: `None` only when the app shows none.
pub(crate) fn user_window(surface: &Rc<Surface>, target: NodeId) -> Option<NodeId> {
    if target != nsh_core::ROOT_ID {
        return Some(target);
    }
    let ids = crate::app_window::ids(surface);
    crate::app_window::focused_hwnd(surface)
        .and_then(|hwnd| {
            ids.iter()
                .copied()
                .find(|&id| crate::app_window::hwnd_of(surface, id) == Some(hwnd))
        })
        .or_else(|| ids.first().copied())
}

/// The client size, in points, of the window the test acts on
/// ([`user_window`]): the targeted window, else the focused one, else the
/// first open one, else the host.
pub(crate) fn viewport(surface: &Rc<Surface>, target: NodeId) -> (f32, f32) {
    use windows::Win32::{Foundation::RECT, UI::WindowsAndMessaging::GetClientRect};
    if let Some(id) = user_window(surface, target) {
        if let Some(hwnd) = crate::app_window::hwnd_of(surface, id) {
            let mut rect = RECT::default();
            // SAFETY: plain query on a live window with a local out value.
            if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
                let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
                if w > 0 && h > 0 {
                    let scale = crate::window::dpi(hwnd) as f32 / 96.0;
                    return (w as f32 / scale, h as f32 / scale);
                }
            }
        }
        if let Some(root) = crate::app_window::root_view(surface, id) {
            let size = root.state().frame.size;
            return (size.width.0, size.height.0);
        }
    }
    surface.size()
}

/// Resizes the window the test acts on so that its client area is `w` x `h`
/// points: the targeted window, else the focused one, else the first open
/// one, else the host.
pub(crate) fn resize(surface: &Rc<Surface>, target: NodeId, w: f32, h: f32) {
    use windows::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
        },
    };
    let hwnd = user_window(surface, target)
        .and_then(|id| crate::app_window::hwnd_of(surface, id))
        .unwrap_or_else(|| surface.hwnd());
    let dpi = crate::window::dpi(hwnd);
    let s = dpi as f32 / 96.0;
    let (w, h) = ((w * s).round() as i32, (h * s).round() as i32);
    // SAFETY: plain calls on the surface's window, with local out values.
    unsafe {
        // The client area is `w` x `h`: the window grows by its frame as it
        // is now, which a window drawing its own title bar has none of at
        // the top (`AdjustWindowRectEx` would add the system's caption).
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        let _ = GetWindowRect(hwnd, &mut outer);
        let _ = GetClientRect(hwnd, &mut inner);
        let frame_w = (outer.right - outer.left) - (inner.right - inner.left);
        let frame_h = (outer.bottom - outer.top) - (inner.bottom - inner.top);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            w + frame_w,
            h + frame_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// A picture of what the window shows, as a PNG: captured as DWM composes
/// it, web views included, at the window's scale (`PrintWindow` with
/// `PW_RENDERFULLCONTENT`, whatever covers the window); drawn offscreen
/// at that scale when the window cannot be captured. The window is the one
/// the steps act in ([`user_window`]); the host's own (hidden) window only
/// while the app shows none.
pub(crate) fn screenshot(surface: &Rc<Surface>, target: NodeId) -> Result<Vec<u8>, String> {
    match user_window(surface, target) {
        Some(id) => window_screenshot(surface, id),
        None => picture(surface, surface.hwnd(), None),
    }
}

/// [`screenshot`] of the window of the app's own that shows dialog root
/// `window` (`ROOT_ID`: the main window).
pub(crate) fn window_screenshot(surface: &Rc<Surface>, window: NodeId) -> Result<Vec<u8>, String> {
    if window == ROOT_ID {
        return screenshot(surface, ROOT_ID);
    }
    let (Some(hwnd), Some(root)) = (
        crate::app_window::hwnd_of(surface, window),
        crate::app_window::root_view(surface, window),
    ) else {
        return Err(format!("no window \"{window}\" is open"));
    };
    picture(surface, hwnd, Some(&root))
}

/// A PNG of native window `hwnd`, which shows `root` (`None`: the main
/// window's tree).
fn picture(surface: &Rc<Surface>, hwnd: HWND, root: Option<&NshView>) -> Result<Vec<u8>, String> {
    let (rgba, w, h) = match capture(hwnd) {
        Ok((mut rgba, w, h)) => {
            // What shows over the window out of its own picture: the popups
            // of its overlays shown beyond it.
            overlays(surface, hwnd, &mut rgba, w, h);
            (rgba, w, h)
        }
        Err(err) => {
            log::debug!("windows: PrintWindow: {err}; drawing the window offscreen");
            drawn(surface, hwnd, root)?
        }
    };
    let image = image::RgbaImage::from_raw(w, h, rgba).ok_or("a picture of no size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

/// Into the picture of window `hwnd`'s client area (`rgba`: `w × h` pixels
/// of straight RGBA rows), what shows over it from outside the window: the
/// popups of its overlays shown beyond it ([`crate::popup`]), each as its
/// window shows it, over the part of it that lies over the window (the rest
/// is past the picture).
///
/// A captured picture is of the window alone ([`capture`]): the system
/// composes these popup windows over it on screen, and what it composes of
/// the window leaves them out. A picture drawn offscreen ([`drawn`]) has
/// them in it already, as it draws the whole tree.
fn overlays(surface: &Rc<Surface>, hwnd: HWND, rgba: &mut [u8], w: u32, h: u32) {
    let popups = crate::popup::shown_past(surface, hwnd);
    if popups.is_empty() {
        return;
    }
    let origin = crate::popup::client_origin(hwnd);
    for (over, rect) in popups {
        // The popup's top left in the picture's pixels.
        compose(rgba, w, h, &over, rect.left - origin.x, rect.top - origin.y);
    }
}

/// `over` (a popup's picture: premultiplied BGRA) over the picture `rgba`
/// (`w × h` pixels of straight RGBA rows), with its top left `dx` and `dy`
/// pixels from the picture's: as the system composes the popup's window over
/// the window the picture is of. What lies past the picture is left out.
fn compose(rgba: &mut [u8], w: u32, h: u32, over: &crate::render::Pixels, dx: i32, dy: i32) {
    let (pw, ph) = (over.width as i32, over.height as i32);
    let left = dx.max(0);
    let top = dy.max(0);
    let right = (dx + pw).min(w as i32);
    let bottom = (dy + ph).min(h as i32);
    for y in top..bottom {
        for x in left..right {
            let s = ((y - dy) as usize * pw as usize + (x - dx) as usize) * 4;
            let d = (y as usize * w as usize + x as usize) * 4;
            let clear = 255 - over.data[s + 3] as u32;
            // (Premultiplied BGRA over straight RGBA.)
            rgba[d] = (over.data[s + 2] as u32 + rgba[d] as u32 * clear / 255) as u8;
            rgba[d + 1] = (over.data[s + 1] as u32 + rgba[d + 1] as u32 * clear / 255) as u8;
            rgba[d + 2] = (over.data[s] as u32 + rgba[d + 2] as u32 * clear / 255) as u8;
        }
    }
}

/// The window's client area as DWM composes it: straight RGBA rows.
fn capture(hwnd: HWND) -> Result<(Vec<u8>, u32, u32), String> {
    use windows::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
        },
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        UI::WindowsAndMessaging::{GetClientRect, IsWindowVisible},
    };
    // PW_CLIENTONLY | PW_RENDERFULLCONTENT.
    const FLAGS: u32 = 0x1 | 0x2;
    let mut rect = RECT::default();
    // SAFETY: plain GDI calls on this thread's window and the objects made
    // here, released before returning; the DIB's bits are read while it is
    // alive.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return Err("the window is hidden".into());
        }
        GetClientRect(hwnd, &mut rect).map_err(|e| e.to_string())?;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 {
            return Err("the window has no client area".into());
        }
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Top-down rows.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match bitmap {
            Ok(bitmap) => {
                let old = SelectObject(dc, bitmap.into());
                let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(FLAGS)).as_bool();
                let mut rgba =
                    std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
                if printed {
                    for px in rgba.as_chunks_mut::<4>().0 {
                        px.swap(0, 2);
                        px[3] = 255;
                    }
                    Ok((rgba, w as u32, h as u32))
                } else {
                    Err("PrintWindow failed".into())
                }
            }
            Err(err) => Err(err.to_string()),
        };
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        result
    }
}

/// The surface drawn offscreen at the window's scale: straight RGBA rows
/// (no web views: the system composes their pages).
fn drawn(
    surface: &Rc<Surface>,
    hwnd: HWND,
    root: Option<&NshView>,
) -> Result<(Vec<u8>, u32, u32), String> {
    let scale = crate::window::dpi(hwnd) as f32 / 96.0;
    let pixels = crate::render::snapshot(surface, scale, root).map_err(|e| e.to_string())?;
    let mut rgba = pixels.data;
    for px in rgba.as_chunks_mut::<4>().0 {
        // Premultiplied BGRA to straight RGBA.
        let a = px[3];
        let un = |c: u8| {
            if a == 0 {
                0
            } else {
                ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
            }
        };
        let (b, g, r) = (un(px[0]), un(px[1]), un(px[2]));
        px[0] = r;
        px[1] = g;
        px[2] = b;
    }
    Ok((rgba, pixels.width, pixels.height))
}

#[cfg(test)]
mod tests {
    use super::compose;
    use crate::render::Pixels;

    fn pixels(w: u32, h: u32, data: Vec<u8>) -> Pixels {
        Pixels {
            width: w,
            height: h,
            data,
        }
    }

    /// A 2 × 2 picture of opaque red, straight RGBA.
    fn red() -> Vec<u8> {
        (0..4).flat_map(|_| [255u8, 0, 0, 255]).collect()
    }

    #[test]
    fn a_popup_covers_the_window_where_it_is_opaque_and_shows_it_where_it_is_clear() {
        // A 2 × 2 picture of red, and a popup of two pixels: blue, and clear.
        let mut rgba = red();
        let over = pixels(2, 1, vec![255, 0, 0, 255, 0, 0, 0, 0]);
        compose(&mut rgba, 2, 2, &over, 0, 0);
        assert_eq!(
            rgba,
            vec![
                0, 0, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255
            ]
        );
    }

    #[test]
    fn a_half_clear_popup_blends_with_what_is_under_it() {
        // Half blue over red, straight RGBA: (127, 0, 128).
        let mut rgba = red();
        let over = pixels(1, 1, vec![128, 0, 0, 128]);
        compose(&mut rgba, 2, 2, &over, 1, 1);
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 127, 0, 128, 255
            ]
        );
    }

    #[test]
    fn what_lies_past_the_picture_is_left_out() {
        // Two opaque blue pixels a row down and a column left: only their second lies over the
        // picture, on its bottom left.
        let over = pixels(2, 1, vec![255, 0, 0, 255, 255, 0, 0, 255]);
        let mut rgba = red();
        compose(&mut rgba, 2, 2, &over, -1, 1);
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255
            ]
        );
        // One wholly past it, on any side, changes nothing.
        let mut rgba = red();
        compose(&mut rgba, 2, 2, &over, -2, 0);
        compose(&mut rgba, 2, 2, &over, 2, 0);
        compose(&mut rgba, 2, 2, &over, 0, -1);
        compose(&mut rgba, 2, 2, &over, 0, 2);
        assert_eq!(rgba, red());
    }

    #[test]
    fn press_with_meta_does_not_type_into_focused_input() {
        use nsh_core::{InputConfig, MountItem, ROOT_ID, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        use crate::input::Modifiers;

        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            {
                let mut m = surface.mounter.borrow_mut();
                for item in [
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ] {
                    m.apply(surface, &item);
                }
                m.end_batch(surface);
            }
            let input = surface.view(2).unwrap();
            crate::text_input::config(surface, &input, &InputConfig::default());
            crate::text_input::focus(&input);

            const VK_A: u16 = 0x41;
            super::press(
                surface,
                VK_A,
                Modifiers {
                    meta: true,
                    ..Modifiers::default()
                },
            );
            assert_eq!(crate::text_input::current_text(&input).as_deref(), Some(""));

            // Held Meta modifier must also suppress character insertion.
            super::hold(
                Modifiers {
                    meta: true,
                    ..Modifiers::default()
                },
                true,
            );
            super::press(surface, VK_A, Modifiers::default());
            super::hold(
                Modifiers {
                    meta: true,
                    ..Modifiers::default()
                },
                false,
            );
            assert_eq!(crate::text_input::current_text(&input).as_deref(), Some(""));

            // Plain key still inserts its character.
            super::press(surface, VK_A, Modifiers::default());
            assert_eq!(
                crate::text_input::current_text(&input).as_deref(),
                Some("a")
            );

            crate::text_input::stopped(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }
}
