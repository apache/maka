//! A windowless RichEdit control: the text services of `msftedit.dll`
//! (`ITextServices2`, the editor Office and Windows' own windowless text
//! boxes are built on) behind a text host of ours (`ITextHost2`).
//!
//! The text services do everything a Windows text box does: editing,
//! caret stops and words as Windows has them (Uniscribe / DirectWrite
//! clusters, Ctrl+arrows, Ctrl+Backspace), selection by mouse and keys,
//! multilevel undo, the clipboard, the IME in place (IMM32 and Text
//! Services Framework: dictation, the emoji panel, the touch keyboard,
//! reconversion), spell checking, password masking and scrolling. They
//! draw with Direct2D and DirectWrite into the target the window draws
//! with (`TxDrawD2D`), so the field clips, transforms and fades with its
//! view and nothing covers it: no child window.
//!
//! The host answers the services' questions from [`Props`] (the client
//! rectangle, in the window's client pixels, the default character and
//! paragraph formats, the property bits, the maximum length, the password
//! character), records the caret they place ([`Caret`], drawn by the field,
//! which blinks it) and the notifications they send ([`Notes`], taken by
//! the field after each message it sends), and asks the field to draw again
//! when they invalidate. Timers the services set (autoscrolling a drag) are
//! thread timers.
//!
//! `ITextHost` is a C++ interface without a type library: its vtable is
//! written here, in its declared order (TextServ.h). Its IIDs, and the
//! services', are exported by `msftedit.dll`. On 32-bit x86 the interfaces
//! use `thiscall`; the backend is built for 64-bit Windows only.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::OnceLock,
};

use windows::{
    Win32::{
        Foundation::{
            COLORREF, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HWND, LPARAM, LRESULT, POINT, POINTL,
            RECT, RECTL, S_FALSE, S_OK, SIZE, WPARAM,
        },
        Graphics::Gdi::{
            ClientToScreen, GetDC, GetDeviceCaps, GetSysColor, HBITMAP, HDC, HPALETTE, HRGN,
            LOGPIXELSY, ReleaseDC, SYS_COLOR_INDEX, ScreenToClient,
        },
        System::{
            Com::CoIncrementMTAUsage,
            LibraryLoader::{GetProcAddress, LoadLibraryW},
        },
        UI::{
            Controls::RichEdit::{
                CHARFORMAT2W, CHARFORMATW, CHARRANGE, EM_EXGETSEL, EM_EXSETSEL, EM_GETSCROLLPOS,
                EM_SETSCROLLPOS, ITextServices2, PARAFORMAT, PARAFORMAT2, TXTBACK_TRANSPARENT,
                TXTBACKSTYLE, TXTBIT_CLIENTRECTCHANGE, TXTBIT_RICHTEXT, TXTNS_FITTOCONTENT,
                TXTVIEW_ACTIVE,
            },
            Input::Ime::{HIMC, ImmGetContext, ImmReleaseContext},
            WindowsAndMessaging::{
                HCURSOR, KillTimer, SetTimer, WM_CHAR, WM_IME_CHAR, WM_IME_ENDCOMPOSITION,
                WM_IME_STARTCOMPOSITION, WM_PASTE, WM_TIMER, WM_UNICHAR,
            },
        },
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, w},
};

use crate::geom::Mat4;

/// `EN_CHANGE`: the text changed.
const EN_CHANGE: u32 = 0x0300;
/// `EN_SELCHANGE`.
const EN_SELCHANGE: u32 = 0x0702;
/// `EN_STARTCOMPOSITION` (RichEdit 8).
const EN_STARTCOMPOSITION: u32 = 0x0713;
/// `EN_ENDCOMPOSITION` (RichEdit 8).
const EN_ENDCOMPOSITION: u32 = 0x0714;

/// What `msftedit.dll` gives: the factory and the interfaces' IIDs.
struct Lib {
    create: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    services2: GUID,
    host: GUID,
    host2: GUID,
}

// SAFETY: a function pointer and plain GUIDs, read only.
unsafe impl Sync for Lib {}
// SAFETY: as above.
unsafe impl Send for Lib {}

/// Loads `msftedit.dll` once (`None`: it is missing, which no supported
/// Windows is), and keeps COM up for the rest of the process: msftedit holds
/// COM objects, such as the spell checker, for the process, so the last
/// apartment ending must not unload their DLLs under it.
fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: loading a system library by name and reading its exports:
        // a function with CreateTextServices' signature and GUID data.
        let lib = unsafe {
            let module = LoadLibraryW(w!("msftedit.dll")).ok()?;
            let create = GetProcAddress(module, windows::core::s!("CreateTextServices"))?;
            let guid = |name: windows::core::PCSTR| {
                GetProcAddress(module, name).map(|p| *(p as *const GUID))
            };
            Some(Lib {
                create: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(
                        *mut c_void,
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> HRESULT,
                >(create),
                services2: guid(windows::core::s!("IID_ITextServices2"))?,
                // TextServ.h's values, should an export be missing.
                host: guid(windows::core::s!("IID_ITextHost"))
                    .unwrap_or(GUID::from_u128(0x13e670f4_1a5a_11cf_abeb_00aa00b65ea1)),
                host2: guid(windows::core::s!("IID_ITextHost2"))
                    .unwrap_or(GUID::from_u128(0x13e670f5_1a5a_11cf_abeb_00aa00b65ea1)),
            })
        };
        // SAFETY: a plain call; the usage is held for the process, like the
        // library.
        if let Err(error) = unsafe { CoIncrementMTAUsage() } {
            log::warn!(
                "COM may unload RichEdit's components: {:#010x}",
                error.code().0
            );
        }
        lib
    })
    .as_ref()
}

/// What the host tells the services when they ask.
pub(crate) struct Props {
    /// The client rectangle: where the text goes, in the window's client
    /// pixels.
    pub(crate) client: RECT,
    /// The default character format (the plain text's).
    pub(crate) char_format: CHARFORMAT2W,
    /// The default paragraph format.
    pub(crate) para_format: PARAFORMAT2,
    /// `TXTBIT_*`.
    pub(crate) bits: u32,
    /// The maximum length, in UTF-16 units.
    pub(crate) max_length: u32,
    /// Scroll-bar support and auto-scrolling flags. The host draws the indicators.
    pub(crate) scroll: u32,
    /// The character a password shows.
    pub(crate) password: u16,
    /// The selection's background and text, instead of the system's.
    pub(crate) highlight: Option<(COLORREF, COLORREF)>,
}

#[derive(Clone, Copy)]
pub(crate) struct LineMetrics {
    pub(crate) height: i32,
    pub(crate) ascent: i32,
}

impl Default for Props {
    fn default() -> Self {
        let mut char_format = CHARFORMAT2W::default();
        char_format.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        let mut para_format = PARAFORMAT2::default();
        para_format.Base.cbSize = size_of::<PARAFORMAT2>() as u32;
        Props {
            client: RECT::default(),
            char_format,
            para_format,
            bits: 0,
            max_length: i32::MAX as u32,
            scroll: 0,
            // Windows' own password boxes show a black circle.
            password: 0x25CF,
            highlight: None,
        }
    }
}

/// The caret the services placed (client pixels).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Caret {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    /// The services show it (it is hidden over a selection, while the
    /// field has no focus, ...).
    pub(crate) shown: bool,
}

/// Maps between RichEdit's unzoomed client pixels (whose origin is the
/// field's content-box top-left in window pixels at owner-window DPI
/// `scale`) and the owning window's client pixels after the view tree's full
/// 2D/projective transform (`view.to_window()`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum ClientTransform {
    /// Non-zoomed, non-rotated, non-skewed pure translation (1.0×): RichEdit's
    /// client pixels are already window client pixels bit-for-bit.
    #[default]
    Identity,
    /// General content-box DIP → window client DIP transform (`matrix`),
    /// paired with the RichEdit client-space origin, RichEdit's layout pixel
    /// scale (`client_scale`), and the owner window's DPI scale (`window_scale`).
    Matrix {
        matrix: Mat4,
        origin: (i32, i32),
        client_scale: f32,
        window_scale: f32,
    },
}

impl ClientTransform {
    /// Builds a client-to-window transform when RichEdit client space and the
    /// showing window share the same DPI `scale`.
    #[cfg(test)]
    pub(crate) fn from_matrix(
        content_to_window: Option<Mat4>,
        origin: (i32, i32),
        scale: f32,
    ) -> Self {
        Self::from_matrix_scales(content_to_window, origin, scale, scale)
    }

    /// Builds a client-to-window transform from `content_to_window` (content-box
    /// DIP → window client DIP), RichEdit's client-space `origin` (window pixels
    /// of the content-box top-left), RichEdit's client scale (`client_scale`),
    /// and the owner window's DPI scale (`window_scale`). Non-zoomed pure
    /// translations with matching scales collapse to [`Self::Identity`] so 1.0×
    /// coordinates stay bit-for-bit unchanged; non-finite inputs degrade safely
    /// to [`Self::Identity`].
    pub(crate) fn from_matrix_scales(
        content_to_window: Option<Mat4>,
        origin: (i32, i32),
        client_scale: f32,
        window_scale: f32,
    ) -> Self {
        let Some(matrix) = content_to_window else {
            return Self::Identity;
        };
        if !client_scale.is_finite() || !window_scale.is_finite() {
            return Self::Identity;
        }
        let client_scale = client_scale.max(0.01);
        let window_scale = window_scale.max(0.01);
        let m = &matrix.m;
        let finite = [
            m[0][0], m[0][1], m[0][3], m[1][0], m[1][1], m[1][3], m[3][0], m[3][1], m[3][3],
        ]
        .into_iter()
        .all(f32::is_finite);
        if !finite {
            return Self::Identity;
        }
        let is_identity_linear = client_scale == window_scale
            && matrix.is_affine()
            && m[0][0] == 1.0
            && m[0][1] == 0.0
            && m[1][0] == 0.0
            && m[1][1] == 1.0;
        let origin_matches = (m[3][0] * window_scale).round() as i32 == origin.0
            && (m[3][1] * window_scale).round() as i32 == origin.1;
        if is_identity_linear && origin_matches {
            return Self::Identity;
        }
        Self::Matrix {
            matrix,
            origin,
            client_scale,
            window_scale,
        }
    }

    /// Maps a point in RichEdit's client pixels to the showing window's client
    /// pixels (`None` when the point is behind a projective camera or non-finite).
    pub(crate) fn client_to_window(&self, pt: POINT) -> Option<POINT> {
        match *self {
            Self::Identity => Some(pt),
            Self::Matrix {
                matrix,
                origin,
                client_scale,
                window_scale,
            } => {
                let dx = (pt.x as i64 - origin.0 as i64) as f32 / client_scale;
                let dy = (pt.y as i64 - origin.1 as i64) as f32 / client_scale;
                if !dx.is_finite() || !dy.is_finite() {
                    return None;
                }
                let (wx, wy) = matrix.map(dx, dy)?;
                let px = wx * window_scale;
                let py = wy * window_scale;
                if !px.is_finite() || !py.is_finite() {
                    return None;
                }
                Some(POINT {
                    x: px.round() as i32,
                    y: py.round() as i32,
                })
            }
        }
    }

    /// Maps a point in the showing window's client pixels back to RichEdit's
    /// client pixels (`None` when the transform is singular or non-invertible).
    pub(crate) fn window_to_client(&self, pt: POINT) -> Option<POINT> {
        match *self {
            Self::Identity => Some(pt),
            Self::Matrix {
                matrix,
                origin,
                client_scale,
                window_scale,
            } => {
                let wx = pt.x as f32 / window_scale;
                let wy = pt.y as f32 / window_scale;
                if !wx.is_finite() || !wy.is_finite() {
                    return None;
                }
                let (dx, dy) = matrix.unproject(wx, wy)?;
                if !dx.is_finite() || !dy.is_finite() {
                    return None;
                }
                let sx = dx * client_scale;
                let sy = dy * client_scale;
                if !sx.is_finite() || !sy.is_finite() {
                    return None;
                }
                Some(POINT {
                    x: origin.0.saturating_add(sx.round() as i32),
                    y: origin.1.saturating_add(sy.round() as i32),
                })
            }
        }
    }
}

/// Notifications since the field last took them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Notes {
    /// The text changed (`EN_CHANGE`).
    pub(crate) changed: bool,
    /// The selection changed (`EN_SELCHANGE`).
    pub(crate) selection: bool,
    /// A composition started and has not ended yet, with the selection
    /// (UTF-16) and the text's length at that moment. When
    /// [`Self::composition_end`] is also set, this composition started after
    /// the prior one ended.
    pub(crate) composition_start: Option<(u32, u32, u32)>,
    /// A composition the field already knew about ended.
    pub(crate) composition_end: bool,
    /// A composition started and ended unseen before `take_notes()` ran, so
    /// `NOTES_LATER` still wakes `process()` to flush any deferred updates
    /// (`pending` values or `pending_gdi` font switches) without emitting
    /// spurious composition events.
    composition_ended_unseen: bool,
    /// Native UTF-16 range inserted or replaced by non-composing edit messages
    /// (`WM_CHAR`, `WM_UNICHAR`, `WM_IME_CHAR`, `WM_PASTE`, `EM_REPLACESEL`)
    /// since the last `take_notes()`, computed in O(1) from pre/post `EM_EXGETSEL`.
    pub(crate) inserted: Option<(u32, u32)>,
}

impl Notes {
    /// Nothing was noted.
    fn is_empty(&self) -> bool {
        !self.changed
            && !self.selection
            && self.composition_start.is_none()
            && !self.composition_end
            && !self.composition_ended_unseen
    }
}

/// The services' id of the timer that hands the field the notifications
/// they sent outside its messages ([`notes_later`]); their own ids are
/// small.
const NOTES_LATER: u32 = u32::MAX;

/// Our `ITextHost2`.
#[repr(C)]
struct Host {
    vtbl: *const HostVtbl,
    refs: Cell<u32>,
    /// The window the text services were created on: `TxGetWindow` stays here,
    /// while the IME input context is queried from `shown_in`. `update_ime`
    /// keeps this window's IMC attached alongside `shown_in` whenever any
    /// window's field takes IME input.
    hwnd: HWND,
    /// The window the field shows in (`hwnd`'s, or one of the app's own):
    /// where its client points are on the screen.
    shown_in: Cell<HWND>,
    /// Transforms between RichEdit's client pixels and `shown_in`'s client
    /// pixels so IME candidate/caret geometry follows zoomed/transformed views.
    client_transform: Cell<ClientTransform>,
    props: RefCell<Props>,
    caret: Cell<Caret>,
    notes: Cell<Notes>,
    /// Set synchronously on `EN_STARTCOMPOSITION` and cleared on
    /// `EN_ENDCOMPOSITION`, before the deferred `NOTES_LATER` timer reaches
    /// `InputState::process`.
    en_composing: Cell<bool>,
    /// UTF-16 start offset recorded synchronously on `EN_STARTCOMPOSITION`
    /// and consumed on `EN_ENDCOMPOSITION` to capture the exact committed span
    /// even when compositions coalesce or end before `take_notes()`.
    active_comp_start: Cell<Option<u32>>,
    /// Set synchronously while an IMM32 composition message sequence
    /// (`WM_IME_STARTCOMPOSITION` .. `WM_IME_ENDCOMPOSITION`) is active.
    ime_composing: Cell<bool>,
    /// The services (not counted: they hold the host), for timers and the
    /// queries notifications make. Null once they are released.
    services: Cell<*mut c_void>,
    /// Set while `TxDrawD2D` runs: the services invalidate themselves as
    /// they draw, inside the window's `WM_PAINT`, where asking for another
    /// paint would be lost (`EndPaint` validates the window) and would
    /// leave the surface waiting for a paint that never comes.
    drawing: Cell<bool>,
    /// True when the control's rendered pixels (text, selection, formatting,
    /// scroll, size, or focus) may have changed since the last recording.
    visual_dirty: Cell<bool>,
    /// Cached `text_units().is_empty()`, cleared when text may have changed.
    text_empty: Cell<Option<bool>>,
    /// Monotonic revision bumped whenever the control's text may have changed,
    /// used by UI Automation to reuse cached UTF-16 text across range queries.
    text_revision: Cell<u64>,
    /// Asks the field to draw again.
    invalidate: Box<dyn Fn()>,
    /// Called after a timer's message, which may have changed the
    /// selection (a drag scrolling), and once the services noted a change
    /// outside the field's messages ([`notes_later`]).
    after_timer: Box<dyn Fn()>,
    /// Test-only one-shot failure hooks for transactional migration tests.
    #[cfg(test)]
    fail_next_get_text: Cell<bool>,
    #[cfg(test)]
    fail_next_get_sel: Cell<bool>,
    /// Test-only probe set to `true` when `Host` is dropped.
    #[cfg(test)]
    drop_probe: RefCell<Option<std::rc::Rc<Cell<bool>>>>,
}

impl Host {
    fn bump_text(&self) {
        self.text_empty.set(None);
        self.text_revision
            .set(self.text_revision.get().wrapping_add(1));
    }
}

#[cfg(test)]
impl Drop for Host {
    fn drop(&mut self) {
        if let Some(flag) = self.drop_probe.borrow().as_ref() {
            flag.set(true);
        }
    }
}

thread_local! {
    /// The services' timers: the thread timer's id → the host and the
    /// services' own id.
    static TIMERS: RefCell<Vec<(usize, *const Host, u32)>> = const { RefCell::new(Vec::new()) };
    /// Test-only one-shot failure hooks for destination editors created during migration.
    #[cfg(test)]
    static FAIL_NEXT_SET_TEXT: Cell<bool> = const { Cell::new(false) };
    #[cfg(test)]
    static FAIL_NEXT_SET_SEL: Cell<bool> = const { Cell::new(false) };
}

/// Causes the next [`Editor::try_set_text`] call on this thread to fail once.
#[cfg(test)]
pub(crate) fn fail_next_set_text() {
    FAIL_NEXT_SET_TEXT.with(|f| f.set(true));
}

/// Causes the next [`Editor::try_set_selection`] call on this thread to fail once.
#[cfg(test)]
pub(crate) fn fail_next_set_selection() {
    FAIL_NEXT_SET_SEL.with(|f| f.set(true));
}

/// While a field is drawn ([`Editor::drawing`]).
pub(crate) struct Drawing<'a>(&'a Cell<bool>, bool);

impl Drop for Drawing<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

/// A windowless RichEdit control.
pub(crate) struct Editor {
    /// Released in `drop`, before the host.
    services: std::mem::ManuallyDrop<ITextServices2>,
    host: *const Host,
}

impl Editor {
    /// Text services for window `hwnd`, with `props`; `None` when
    /// `msftedit.dll` cannot make them.
    pub(crate) fn new(
        hwnd: HWND,
        props: Props,
        invalidate: Box<dyn Fn()>,
        after_timer: Box<dyn Fn()>,
    ) -> Option<Editor> {
        let lib = lib()?;
        let host = Box::into_raw(Box::new(Host {
            vtbl: &HOST_VTBL,
            refs: Cell::new(1),
            hwnd,
            shown_in: Cell::new(hwnd),
            client_transform: Cell::new(ClientTransform::Identity),
            props: RefCell::new(props),
            caret: Cell::new(Caret::default()),
            notes: Cell::new(Notes::default()),
            en_composing: Cell::new(false),
            active_comp_start: Cell::new(None),
            ime_composing: Cell::new(false),
            services: Cell::new(std::ptr::null_mut()),
            drawing: Cell::new(false),
            visual_dirty: Cell::new(true),
            text_empty: Cell::new(Some(true)),
            text_revision: Cell::new(1),
            invalidate,
            after_timer,
            #[cfg(test)]
            fail_next_get_text: Cell::new(false),
            #[cfg(test)]
            fail_next_get_sel: Cell::new(false),
            #[cfg(test)]
            drop_probe: RefCell::new(None),
        }));
        let mut unknown: *mut c_void = std::ptr::null_mut();
        // SAFETY: the factory takes no outer object, our host (a valid
        // ITextHost2 with a count of its own) and an out pointer.
        let hr = unsafe { (lib.create)(std::ptr::null_mut(), host.cast(), &mut unknown) };
        if hr.is_err() || unknown.is_null() {
            log::error!("CreateTextServices failed: {hr:?}");
            // SAFETY: our own reference.
            unsafe { release(host.cast()) };
            return None;
        }
        // SAFETY: an owned IUnknown from the factory.
        let unknown = unsafe { IUnknown::from_raw(unknown) };
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: QueryInterface with the exported IID and an out pointer.
        let hr = unsafe { unknown.query(&lib.services2, &mut raw) };
        if hr.is_err() || raw.is_null() {
            log::error!("text services without ITextServices2: {hr:?}");
            drop(unknown);
            // SAFETY: as above.
            unsafe { release(host.cast()) };
            return None;
        }
        // SAFETY: an owned ITextServices2 pointer from QueryInterface (the
        // binding's IID is not used for calls).
        let services = unsafe { ITextServices2::from_raw(raw) };
        drop(unknown);
        // SAFETY: the host lives as long as the editor.
        unsafe { (*host).services.set(services.as_raw()) };
        let editor = Editor {
            services: std::mem::ManuallyDrop::new(services),
            host,
        };
        let mut client = editor.props().client;
        // SAFETY: in-place activation with the client rectangle.
        let _ = unsafe { editor.services.OnTxInPlaceActivate(&mut client) };
        Some(editor)
    }

    fn host(&self) -> &Host {
        // SAFETY: the editor holds a reference to the host.
        unsafe { &*self.host }
    }

    /// The field shows in window `hwnd`: the IME's candidates go by it.
    pub(crate) fn show_in(&self, hwnd: HWND) {
        self.host().shown_in.set(hwnd);
    }

    /// The window the field currently shows in (where its IME context lives).
    pub(crate) fn shown_in(&self) -> HWND {
        self.host().shown_in.get()
    }

    /// Sets how RichEdit's client pixels map to the showing window's client
    /// pixels for transformed/zoomed views. Returns `true` when changed.
    pub(crate) fn set_client_transform(&self, transform: ClientTransform) -> bool {
        self.host().client_transform.replace(transform) != transform
    }

    /// True while the RichEdit host has synchronously observed an active
    /// composition (`EN_STARTCOMPOSITION` or `WM_IME_STARTCOMPOSITION`), even
    /// before the deferred notification timer delivers it to `InputState`.
    pub(crate) fn is_composing(&self) -> bool {
        let host = self.host();
        host.en_composing.get() || host.ime_composing.get()
    }

    /// True while the RichEdit host holds undelivered edit or composition
    /// notifications (`EN_CHANGE`, `EN_STARTCOMPOSITION`, `EN_ENDCOMPOSITION`)
    /// that `text_input::process()` has not yet read and reported to the app.
    pub(crate) fn has_pending_edit_notes(&self) -> bool {
        let notes = self.host().notes.get();
        notes.changed
            || notes.composition_start.is_some()
            || notes.composition_end
            || notes.composition_ended_unseen
    }

    #[cfg(test)]
    pub(crate) fn client_transform(&self) -> ClientTransform {
        self.host().client_transform.get()
    }

    #[cfg(test)]
    pub(crate) fn host_ptr(&self) -> usize {
        self.host as usize
    }

    #[cfg(test)]
    pub(crate) fn set_drop_probe(&self, flag: std::rc::Rc<Cell<bool>>) {
        *self.host().drop_probe.borrow_mut() = Some(flag);
    }

    #[cfg(test)]
    pub(crate) fn host_client_to_screen(&self, mut pt: POINT) -> Option<POINT> {
        // SAFETY: `self.host` is a live `Host` for the lifetime of `self`.
        let ok = unsafe { tx_client_to_screen(self.host.cast_mut().cast(), &mut pt) };
        ok.as_bool().then_some(pt)
    }

    #[cfg(test)]
    pub(crate) fn host_screen_to_client(&self, mut pt: POINT) -> Option<POINT> {
        // SAFETY: `self.host` is a live `Host` for the lifetime of `self`.
        let ok = unsafe { tx_screen_to_client(self.host.cast_mut().cast(), &mut pt) };
        ok.as_bool().then_some(pt)
    }

    #[cfg(test)]
    pub(crate) fn fail_next_get_text(&self) {
        self.host().fail_next_get_text.set(true);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_get_selection(&self) {
        self.host().fail_next_get_sel.set(true);
    }

    /// The host's properties, to read.
    pub(crate) fn props(&self) -> std::cell::Ref<'_, Props> {
        self.host().props.borrow()
    }

    /// Changes the host's properties, then tells the services which
    /// (`TXTBIT_*CHANGE`, and bits whose value changed).
    pub(crate) fn update(&self, f: impl FnOnce(&mut Props), changes: u32) {
        let old = self.host().props.borrow().bits;
        let new = {
            let mut props = self.host().props.borrow_mut();
            f(&mut props);
            props.bits
        };
        let mask = changes | (old ^ new);
        if mask != 0 {
            if (mask & !TXTBIT_CLIENTRECTCHANGE) != 0 {
                self.host().visual_dirty.set(true);
            }
            // Formatting / client-rect property updates do not edit text;
            // do not let a synchronous `EN_CHANGE` from RichEdit look like an
            // undelivered user edit blocking pending backend migration.
            self.not_an_edit(|| {
                // SAFETY: a plain call; the services read the props again.
                let _ = unsafe { self.services.OnTxPropertyBitsChange(mask, new | changes) };
            });
        }
    }

    /// Runs `f`, which changes properties or formatting but not the text.
    /// RichEdit raises `EN_CHANGE` for a format change too, synchronously:
    /// that note goes again unless an edit was noted before, or the field
    /// would take it for an edit still to report (`has_notes`) after
    /// `process` took the real ones and then set a run's face or locale.
    fn not_an_edit(&self, f: impl FnOnce()) {
        let prev_changed = self.host().notes.get().changed;
        f();
        if !prev_changed {
            let mut notes = self.host().notes.get();
            if notes.changed {
                notes.changed = false;
                self.host().notes.set(notes);
            }
        }
    }

    /// Runs `f`, which adjusts RichEdit's internal selection without being a
    /// new user selection change: drops the synchronous `EN_SELCHANGE` it
    /// raises unless a selection change was already noted.
    fn not_a_selection_note(&self, f: impl FnOnce()) {
        let prev_selection = self.host().notes.get().selection;
        f();
        if !prev_selection {
            let mut notes = self.host().notes.get();
            if notes.selection {
                notes.selection = false;
                self.host().notes.set(notes);
            }
        }
    }

    /// The selection's background and text it draws with (`TxGetSysColor`'s
    /// `COLOR_HIGHLIGHT` and `COLOR_HIGHLIGHTTEXT`), `None` for the system's.
    pub(crate) fn highlight(&self) -> Option<(COLORREF, COLORREF)> {
        self.host().props.borrow().highlight
    }

    /// True when the control's rendered content needs re-recording.
    pub(crate) fn is_visual_dirty(&self) -> bool {
        self.host().visual_dirty.get()
    }

    /// Marks the control's rendered content dirty so the next draw re-records it.
    pub(crate) fn mark_visual_dirty(&self) {
        self.host().visual_dirty.set(true);
    }

    /// Clears the visual-dirty flag after a successful recording.
    pub(crate) fn clear_visual_dirty(&self) {
        self.host().visual_dirty.set(false);
    }

    /// Marks the cached emptiness unknown (e.g. after editing notifications).
    pub(crate) fn invalidate_empty(&self) {
        self.host().bump_text();
    }

    /// Monotonic revision bumped whenever the control's text may have changed.
    pub(crate) fn text_revision(&self) -> u64 {
        self.host().text_revision.get()
    }

    /// Whether the control currently holds no text (cached across frames).
    /// Returns `false` without caching when RichEdit cannot answer so a failed
    /// COM query never causes a non-empty field to display its placeholder.
    pub(crate) fn is_empty(&self) -> bool {
        if let Some(empty) = self.host().text_empty.get() {
            return empty;
        }
        let Some(units) = try_text_of(&self.services, self.host().props.borrow().bits) else {
            return false;
        };
        let empty = units.is_empty();
        self.host().text_empty.set(Some(empty));
        empty
    }

    /// Runs `f` with RichEdit's undo recording suspended (`tomSuspend` /
    /// `tomResume`) so programmatic format updates do not push spurious undo
    /// entries onto the user's undo stack.
    pub(crate) fn without_undo(&self, f: impl FnOnce()) {
        use windows::{
            Win32::UI::Controls::RichEdit::{ITextDocument, tomResume, tomSuspend},
            core::Interface,
        };
        let doc = self.services.cast::<ITextDocument>().ok();
        if let Some(doc) = &doc {
            // SAFETY: valid COM interface queried from live `self.services`.
            let _ = unsafe { doc.Undo(tomSuspend.0) };
        }
        f();
        if let Some(doc) = &doc {
            // SAFETY: pairs with `tomSuspend` above.
            let _ = unsafe { doc.Undo(tomResume.0) };
        }
    }

    /// Sets `CFM_LCID` on only the UTF-16 range `start..end` via TOM without
    /// touching selection, keyboard layout, or the user's undo stack.
    pub(crate) fn set_range_lcid(&self, start: u32, end: u32, lcid: u32) {
        use windows::{Win32::UI::Controls::RichEdit::ITextDocument, core::Interface};
        if start >= end {
            return;
        }
        let Ok(doc) = self.services.cast::<ITextDocument>() else {
            return;
        };
        self.not_an_edit(|| {
            self.without_undo(|| {
                // SAFETY: valid live COM interface queried from `self.services`.
                if let Ok(range) = unsafe { doc.Range(start as i32, end as i32) }
                    && let Ok(font) = unsafe { range.GetFont() }
                {
                    let _ = unsafe { font.SetLanguageID(lcid as i32) };
                }
            });
        });
    }

    /// Sets the face of the UTF-16 range `start..end` via TOM without
    /// touching selection or the user's undo stack.
    pub(crate) fn set_range_face(&self, start: u32, end: u32, face: &str, reset: bool) {
        use windows::{
            Win32::UI::Controls::RichEdit::{
                ITextDocument, ITextRange2, tomBIG5, tomDefaultCharRep, tomGB2312, tomHangul,
                tomShiftJIS,
            },
            core::{BSTR, Interface},
        };
        if start >= end {
            return;
        }
        let Ok(doc) = self.services.cast::<ITextDocument>() else {
            return;
        };
        let name = BSTR::from(face);
        self.not_an_edit(|| {
            self.without_undo(|| {
                // SAFETY: valid live COM interface queried from `self.services`.
                let Ok(range) = (unsafe { doc.Range(start as i32, end as i32) }) else {
                    return;
                };
                let Ok(font) = (unsafe { range.cast::<ITextRange2>().and_then(|r| r.GetFont2()) })
                else {
                    return;
                };
                let took = || unsafe { font.GetName() }.is_ok_and(|n| n == face);
                if reset {
                    // SAFETY: as above. Undo an earlier repertoire move: let
                    // RichEdit bind the run from its text again.
                    let _ = unsafe { font.SetCharRep(tomDefaultCharRep.0) };
                }
                let _ = unsafe { font.SetName(&name) };
                if took() || reset {
                    return;
                }
                // RichEdit's font binding keeps a CJK run in a face that covers
                // the run's character repertoire (e.g. Shift JIS for a Japanese
                // face) and ignores the new name. Move the run to a repertoire
                // the fallback face covers, then set the name again.
                // SAFETY: as above.
                let original = unsafe { font.GetCharRep() }.unwrap_or(tomDefaultCharRep.0);
                for rep in [tomGB2312, tomBIG5, tomShiftJIS, tomHangul] {
                    // SAFETY: as above.
                    unsafe {
                        let _ = font.SetCharRep(rep.0);
                        let _ = font.SetName(&name);
                    }
                    if took() {
                        return;
                    }
                }
                // No repertoire took the face: leave the run as it was.
                // SAFETY: as above.
                let _ = unsafe { font.SetCharRep(original) };
            });
        });
    }

    /// Current RichEdit selection as raw UTF-16 offsets via `EM_EXGETSEL`,
    /// without reading the document text.
    pub(crate) fn raw_selection(&self) -> (u32, u32) {
        let mut range = CHARRANGE::default();
        let mut result = LRESULT(0);
        // SAFETY: valid `CHARRANGE` out-pointer for `EM_EXGETSEL`.
        let hr = unsafe {
            (Interface::vtable(&*self.services).base__.TxSendMessage)(
                self.services.as_raw(),
                EM_EXGETSEL,
                WPARAM(0),
                LPARAM(&mut range as *mut CHARRANGE as isize),
                &mut result,
            )
        };
        if hr == S_OK {
            (range.cpMin.max(0) as u32, range.cpMax.max(0) as u32)
        } else {
            (0, 0)
        }
    }

    /// Sends the services a message: its result, and whether they handled
    /// it (else the window's default handling applies).
    pub(crate) fn send(&self, msg: u32, wparam: usize, lparam: isize) -> (LRESULT, bool) {
        const EM_REPLACESEL: u32 = 0x00C2;
        if msg == WM_IME_STARTCOMPOSITION {
            self.host().ime_composing.set(true);
        }
        let track_insert = matches!(
            msg,
            WM_CHAR | WM_UNICHAR | WM_IME_CHAR | WM_PASTE | EM_REPLACESEL
        ) && !self.is_composing();
        let before = track_insert.then(|| self.raw_selection());
        let mut result = LRESULT(0);
        // SAFETY: the vtable's call with an out value; S_FALSE (not
        // handled) is a success the binding would hide.
        let hr = unsafe {
            (Interface::vtable(&*self.services).base__.TxSendMessage)(
                self.services.as_raw(),
                msg,
                WPARAM(wparam),
                LPARAM(lparam),
                &mut result,
            )
        };
        if msg == WM_IME_ENDCOMPOSITION {
            self.host().ime_composing.set(false);
        }
        if let Some((start, _)) = before
            && !self.is_composing()
        {
            let (_, end) = self.raw_selection();
            if end > start {
                let mut notes = self.host().notes.get();
                notes.inserted = Some(match notes.inserted {
                    Some((s, e)) => (s.min(start), e.max(end)),
                    None => (start, end),
                });
                self.host().notes.set(notes);
            }
        }
        (result, hr == S_OK)
    }

    /// Whether RichEdit has notifications waiting to be delivered (`NOTES_LATER`).
    pub(crate) fn has_notes(&self) -> bool {
        !self.host().notes.get().is_empty()
    }

    /// Takes the notifications since the last time.
    pub(crate) fn take_notes(&self) -> Notes {
        self.host().notes.take()
    }

    /// Delivers `EN_STARTCOMPOSITION` through `tx_notify`, for tests that
    /// exercise composition transitions without an IME (and the test
    /// agent's `compose`).
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn start_composition(&self) {
        // SAFETY: `self.host` is a live `Host` for the lifetime of `self`.
        unsafe {
            let _ = tx_notify(
                self.host.cast_mut().cast(),
                EN_STARTCOMPOSITION,
                std::ptr::null_mut(),
            );
        }
    }

    /// Delivers `EN_ENDCOMPOSITION` through `tx_notify`.
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn end_composition(&self) {
        // SAFETY: `self.host` is a live `Host` for the lifetime of `self`.
        unsafe {
            let _ = tx_notify(
                self.host.cast_mut().cast(),
                EN_ENDCOMPOSITION,
                std::ptr::null_mut(),
            );
        }
    }

    /// The caret the services placed.
    pub(crate) fn caret(&self) -> Caret {
        self.host().caret.get()
    }

    pub(crate) fn line_metrics(
        &self,
        mut width: i32,
        mut height: i32,
    ) -> windows::core::Result<LineMetrics> {
        let hwnd = self.host().hwnd;
        let mut ascent = 0;
        // SAFETY: the window DC is released after the call; the live services
        // receive a valid HIMETRIC extent and writable pixel outputs.
        unsafe {
            let dc = GetDC(Some(hwnd));
            if dc.is_invalid() {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "GetDC failed for the RichEdit line measurement",
                ));
            }
            let dpi = f64::from(vertical_dpi(dc));
            let himetric = |px: i32| (px as f64 * 2540.0 / dpi).round() as i32;
            let extent = SIZE {
                cx: himetric(width),
                cy: himetric(height),
            };
            let result = self.services.TxGetNaturalSize2(
                1,
                dc,
                HDC::default(),
                std::ptr::null_mut(),
                TXTNS_FITTOCONTENT.0 as u32,
                &extent,
                &mut width,
                &mut height,
                &mut ascent,
            );
            ReleaseDC(Some(hwnd), dc);
            result?;
        }
        Ok(LineMetrics { height, ascent })
    }

    /// Shifts the cached caret with a moved client rectangle.
    ///
    /// RichEdit does not re-issue `TxSetCaretPos` when `TXTBIT_CLIENTRECTCHANGE`
    /// translates its client rectangle (nor on draw when the old caret still
    /// lies inside the moved rectangle). Translating the cached caret keeps it
    /// in the new client frame until RichEdit places it anew.
    pub(crate) fn shift_caret(&self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let mut c = self.host().caret.get();
        if c.height > 0 {
            c.x += dx;
            c.y += dy;
            self.host().caret.set(c);
        }
    }

    /// The text (plain, lines broken by `\r`, as the services keep it), or
    /// `None` if `TxGetText` fails.
    pub(crate) fn try_text_units(&self) -> Option<Vec<u16>> {
        #[cfg(test)]
        if self.host().fail_next_get_text.replace(false) {
            return None;
        }
        try_text_of(&self.services, self.host().props.borrow().bits)
    }

    /// The text (plain, lines broken by `\r`, as the services keep it).
    pub(crate) fn text_units(&self) -> Vec<u16> {
        self.try_text_units().unwrap_or_default()
    }

    /// Replaces the text (no undo, no notification but `EN_CHANGE`), returning
    /// `true` iff `TxSetText` succeeded.
    pub(crate) fn try_set_text(&self, text: &str) -> bool {
        #[cfg(test)]
        if FAIL_NEXT_SET_TEXT.with(|f| f.replace(false)) {
            return false;
        }
        self.host().visual_dirty.set(true);
        self.host().bump_text();
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated string that outlives the call.
        let ok = unsafe { self.services.TxSetText(PCWSTR(wide.as_ptr())) }.is_ok();
        if ok {
            self.host().text_empty.set(Some(text.is_empty()));
        }
        ok
    }

    /// Replaces the text (no undo, no notification but `EN_CHANGE`).
    pub(crate) fn set_text(&self, text: &str) {
        let _ = self.try_set_text(text);
    }

    /// The selection, in UTF-16 units (start ≤ end), clamped to `utf16_len`
    /// when rich text is active (leaving out the final paragraph mark without
    /// a redundant `TxGetText`), or `None` if `EM_EXGETSEL` fails or is not
    /// handled.
    pub(crate) fn try_selection(&self, utf16_len: usize) -> Option<(u32, u32)> {
        #[cfg(test)]
        if self.host().fail_next_get_sel.replace(false) {
            return None;
        }
        let mut range = CHARRANGE::default();
        let (_, handled) = self.send(EM_EXGETSEL, 0, &mut range as *mut _ as isize);
        if !handled {
            return None;
        }
        let (start, end) = (range.cpMin.max(0) as u32, range.cpMax.max(0) as u32);
        if self.host().props.borrow().bits & TXTBIT_RICHTEXT == 0 {
            return Some((start, end));
        }
        let len = utf16_len.min(u32::MAX as usize) as u32;
        Some((start.min(len), end.min(len)))
    }

    /// Sets the selection, in UTF-16 units, returning `true` iff `EM_EXSETSEL`
    /// was handled with a non-negative selection result.
    pub(crate) fn try_set_selection(&self, start: u32, end: u32) -> bool {
        #[cfg(test)]
        if FAIL_NEXT_SET_SEL.with(|f| f.replace(false)) {
            return false;
        }
        let mut range = CHARRANGE {
            cpMin: start.min(i32::MAX as u32) as i32,
            cpMax: end.min(i32::MAX as u32) as i32,
        };
        let (result, handled) = self.send(EM_EXSETSEL, 0, &mut range as *mut _ as isize);
        handled && result.0 >= 0
    }

    /// The selection, in UTF-16 units (start ≤ end), within the text: rich
    /// text's final paragraph mark ([`text_of`]), which selecting all
    /// takes in, is left out.
    pub(crate) fn selection(&self) -> (u32, u32) {
        let len = if self.host().props.borrow().bits & TXTBIT_RICHTEXT != 0 {
            self.text_units().len()
        } else {
            0
        };
        self.try_selection(len).unwrap_or((0, 0))
    }

    /// Selects the whole document text without rich text's implicit trailing
    /// paragraph mark.
    pub(crate) fn select_all(&self) {
        let len = if self.host().props.borrow().bits & TXTBIT_RICHTEXT != 0 {
            self.text_units().len().min(i32::MAX as usize) as u32
        } else {
            // Plain text has no trailing paragraph mark; `EM_EXSETSEL(0, -1)`
            // selects the entire buffer.
            let mut range = CHARRANGE {
                cpMin: 0,
                cpMax: -1,
            };
            let _ = self.send(EM_EXSETSEL, 0, &mut range as *mut _ as isize);
            return;
        };
        let _ = self.try_set_selection(0, len);
    }

    /// Keeps RichEdit's internal selection within the document's UTF-16 text
    /// (`0..=len`), leaving out rich text's implicit trailing paragraph mark
    /// (`\r` at offset `len`). Returns `true` when the selection was clamped.
    ///
    /// Without clamping, selecting all, double-clicking, dragging, or extending
    /// with Shift past the end leaves RichEdit selecting `(0, 1)` on an empty
    /// field (or `(start, len + 1)` on a non-empty field), which paints a
    /// phantom selection highlight (over an empty field's placeholder) and
    /// hides the caret.
    pub(crate) fn clamp_selection(&self) -> bool {
        if self.host().props.borrow().bits & TXTBIT_RICHTEXT == 0 {
            return false;
        }
        let (raw_start, raw_end) = self.raw_selection();
        if raw_end == 0 {
            return false;
        }
        let Some(units) = self.try_text_units() else {
            return false;
        };
        let len = units.len().min(i32::MAX as usize) as u32;
        let start = raw_start.min(len);
        let end = raw_end.min(len);
        if start == raw_start && end == raw_end {
            return false;
        }
        self.not_a_selection_note(|| {
            if !self.set_selection_preserving_active_end(start, end) {
                let _ = self.try_set_selection(start, end);
            }
        });
        true
    }

    /// Sets the selection to `start..end` via TOM while keeping a backward
    /// selection's active start (`tomSelStartActive`) intact.
    fn set_selection_preserving_active_end(&self, start: u32, end: u32) -> bool {
        use windows::Win32::UI::Controls::RichEdit::{ITextDocument, tomSelStartActive};
        if start == end {
            return self.try_set_selection(start, end);
        }
        let Ok(doc) = self.services.cast::<ITextDocument>() else {
            return false;
        };
        // SAFETY: valid live COM interface queried from `self.services`.
        let Ok(sel) = (unsafe { doc.GetSelection() }) else {
            return false;
        };
        // SAFETY: valid live `ITextSelection` returned by `GetSelection`.
        let start_active =
            unsafe { sel.GetFlags() }.is_ok_and(|flags| (flags & tomSelStartActive.0) != 0);
        let (anchor, active) = if start_active {
            (end as i32, start as i32)
        } else {
            (start as i32, end as i32)
        };
        // SAFETY: valid live `ITextSelection`; `SetRange(cpanchor, cpactive)`
        // keeps the active end on the same side as before.
        unsafe { sel.SetRange(anchor, active) }.is_ok()
    }

    /// The vertical scroll: minimum, maximum, position and page (pixels).
    pub(crate) fn vscroll(&self) -> (i32, i32, i32, i32) {
        let (mut min, mut max, mut pos, mut page) = (0, 0, 0, 0);
        let mut enabled = BOOL(0);
        // SAFETY: local out values.
        let _ = unsafe {
            self.services
                .TxGetVScroll(&mut min, &mut max, &mut pos, &mut page, &mut enabled)
        };
        (min, max, pos, page)
    }

    /// The top left of the character at `at` (UTF-16; the text's length:
    /// its end), in client pixels.
    pub(crate) fn position(&self, at: u32) -> POINT {
        let mut p = POINTL::default();
        self.send(
            windows::Win32::UI::Controls::EM_POSFROMCHAR,
            &mut p as *mut _ as usize,
            at as isize,
        );
        POINT { x: p.x, y: p.y }
    }

    /// Scrolls the text sideways so the character at `at` is at the client
    /// rectangle's left edge, as near as the text lets it.
    pub(crate) fn scroll_to_left_edge(&self, at: u32) {
        let dx = self.position(at).x - self.props().client.left;
        if dx == 0 {
            return;
        }
        let mut scroll = POINT::default();
        self.send(EM_GETSCROLLPOS, 0, &mut scroll as *mut _ as isize);
        scroll.x = (scroll.x + dx).max(0);
        self.send(EM_SETSCROLLPOS, 0, &mut scroll as *mut _ as isize);
    }

    /// The farthest the text scrolls down (pixels): the last line at the
    /// client rectangle's bottom. From the services' own scroll range, the
    /// one `EM_SETSCROLLPOS` clamps to, so it holds at any display scale
    /// (a measurement through the screen's DC fell short at HiDPI, #3200).
    pub(crate) fn scroll_limit(&self) -> i32 {
        let (min, max, _, page) = self.vscroll();
        let page = if page > 0 {
            page
        } else {
            let c = self.props().client;
            c.bottom - c.top
        };
        (max - page).max(min).max(0)
    }

    /// Draws the text into `target` (an `ID2D1RenderTarget` whose
    /// transform maps client pixels), in `bounds`. False when the services
    /// would not draw: while an input method's edit holds the text (the
    /// commit of a composition), drawing fails and nothing is drawn.
    pub(crate) fn draw(&self, target: *mut c_void, bounds: RECT) -> bool {
        let mut rc = RECTL {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        };
        let _drawing = self.drawing();
        // SAFETY: the vtable's call with a live render target and
        // rectangle; a null update rectangle draws everything.
        let hr = unsafe {
            (Interface::vtable(&*self.services).TxDrawD2D)(
                self.services.as_raw(),
                target,
                &mut rc,
                std::ptr::null_mut(),
                TXTVIEW_ACTIVE.0,
            )
        };
        if hr.is_err() {
            log::debug!("TxDrawD2D failed: {hr:?}");
        }
        hr.is_ok()
    }

    /// Draws the text with GDI (`ITextServices::TxDraw`) into a top-down
    /// 32-bit premultiplied BGRA pixel buffer covering `bounds` (width × height
    /// pixels). Used only when the input renders an app-registered custom font,
    /// because windowless RichEdit's `TXTBIT_D2DDWRITE` path only sees
    /// DirectWrite's system font collection, whereas GDI resolves
    /// process-private fonts registered via `AddFontMemResourceEx`.
    ///
    /// Dual-pass black/white alpha matting recovers per-pixel alpha for
    /// transparent backgrounds, antialiased glyphs of any color, and opaque
    /// selection highlights without ClearType color fringing.
    pub(crate) fn draw_gdi_bgra(&self, bounds: RECT) -> Option<Vec<u8>> {
        use windows::Win32::Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject, SetViewportOrgEx,
        };
        let w = (bounds.right - bounds.left).max(0);
        let h = (bounds.bottom - bounds.top).max(0);
        if w == 0 || h == 0 {
            return None;
        }
        let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let _drawing = self.drawing();
        // SAFETY: GDI DC and DIB section are created and cleaned up within
        // this scope; `bits_ptr` points to `byte_len` valid bytes while `dib`
        // is alive; `TxDraw` receives a live DC and `RECTL`.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let Ok(dib) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits_ptr.is_null() {
                let _ = DeleteObject(dib.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, dib.into());
            let _ = SetViewportOrgEx(dc, -bounds.left, -bounds.top, None);
            let pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), byte_len);

            let draw_pass = |bg: u8, pixels: &mut [u8]| -> bool {
                pixels.fill(bg);
                let mut rc = RECTL {
                    left: bounds.left,
                    top: bounds.top,
                    right: bounds.right,
                    bottom: bounds.bottom,
                };
                self.services
                    .TxDraw(
                        windows::Win32::System::Com::DVASPECT_CONTENT,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        dc,
                        HDC::default(),
                        &mut rc,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                        0,
                        TXTVIEW_ACTIVE.0,
                    )
                    .is_ok()
            };

            let result = if draw_pass(0x00, pixels) {
                let mut black = pixels.to_vec();
                if draw_pass(0xFF, pixels) {
                    for (b_px, w_px) in black
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(pixels.as_chunks::<4>().0)
                    {
                        let ab = 255u32.saturating_sub(u32::from(w_px[0].saturating_sub(b_px[0])));
                        let ag = 255u32.saturating_sub(u32::from(w_px[1].saturating_sub(b_px[1])));
                        let ar = 255u32.saturating_sub(u32::from(w_px[2].saturating_sub(b_px[2])));
                        let alpha = ((ab + ag + ar + 1) / 3).min(255);
                        if alpha == 0 {
                            *b_px = [0, 0, 0, 0];
                        } else {
                            let premul = |c: u8, ac: u32| -> u8 {
                                (u32::from(c) * alpha)
                                    .checked_div(ac)
                                    .map_or(0, |v| v.min(alpha) as u8)
                            };
                            b_px[0] = premul(b_px[0], ab);
                            b_px[1] = premul(b_px[1], ag);
                            b_px[2] = premul(b_px[2], ar);
                            b_px[3] = alpha as u8;
                        }
                    }
                    Some(black)
                } else {
                    None
                }
            } else {
                None
            };

            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(dc);
            result
        }
    }

    /// Marks the field as being drawn until the guard drops: what the
    /// services invalidate meanwhile is what is being drawn.
    pub(crate) fn drawing(&self) -> Drawing<'_> {
        // SAFETY: the host lives as long as the editor.
        let host = unsafe { &*self.host };
        Drawing(&host.drawing, host.drawing.replace(true))
    }

    /// The services gained or lost the focus (UI activation and the
    /// focus message, as a window would get them).
    pub(crate) fn set_focus(&self, focused: bool) {
        self.host().visual_dirty.set(true);
        // SAFETY: plain calls.
        unsafe {
            if focused {
                let _ = self.services.OnTxUIActivate();
                self.send(windows::Win32::UI::WindowsAndMessaging::WM_SETFOCUS, 0, 0);
            } else {
                self.send(windows::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS, 0, 0);
                let _ = self.services.OnTxUIDeactivate();
                self.host().ime_composing.set(false);
            }
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let host = self.host;
        // `try_with`: an editor dropped during thread teardown, after the
        // timers' list, must not abort the process (#1767); the thread's
        // timers go with it.
        let _ = TIMERS.try_with(|t| {
            t.borrow_mut().retain(|&(id, h, _)| {
                if h == host {
                    // SAFETY: a thread timer we set.
                    let _ = unsafe { KillTimer(None, id) };
                    false
                } else {
                    true
                }
            })
        });
        self.host().services.set(std::ptr::null_mut());
        // SAFETY: plain call before the services go.
        let _ = unsafe { self.services.OnTxInPlaceDeactivate() };
        // SAFETY: dropped once, here; nothing uses the services after.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.services) };
        // SAFETY: the reference `new` gave the editor.
        unsafe { release(host as *mut c_void) };
    }
}

// --- The host's vtable ---------------------------------------------------------

type This = *mut c_void;

#[repr(C)]
struct HostVtbl {
    query_interface: unsafe extern "system" fn(This, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    // ITextHost
    tx_get_dc: unsafe extern "system" fn(This) -> HDC,
    tx_release_dc: unsafe extern "system" fn(This, HDC) -> i32,
    tx_show_scroll_bar: unsafe extern "system" fn(This, i32, BOOL) -> BOOL,
    tx_enable_scroll_bar: unsafe extern "system" fn(This, i32, i32) -> BOOL,
    tx_set_scroll_range: unsafe extern "system" fn(This, i32, i32, i32, BOOL) -> BOOL,
    tx_set_scroll_pos: unsafe extern "system" fn(This, i32, i32, BOOL) -> BOOL,
    tx_invalidate_rect: unsafe extern "system" fn(This, *const RECT, BOOL),
    tx_view_change: unsafe extern "system" fn(This, BOOL),
    tx_create_caret: unsafe extern "system" fn(This, HBITMAP, i32, i32) -> BOOL,
    tx_show_caret: unsafe extern "system" fn(This, BOOL) -> BOOL,
    tx_set_caret_pos: unsafe extern "system" fn(This, i32, i32) -> BOOL,
    tx_set_timer: unsafe extern "system" fn(This, u32, u32) -> BOOL,
    tx_kill_timer: unsafe extern "system" fn(This, u32),
    tx_scroll_window_ex:
        unsafe extern "system" fn(This, i32, i32, *const RECT, *const RECT, HRGN, *mut RECT, u32),
    tx_set_capture: unsafe extern "system" fn(This, BOOL),
    tx_set_focus: unsafe extern "system" fn(This),
    tx_set_cursor: unsafe extern "system" fn(This, HCURSOR, BOOL),
    tx_screen_to_client: unsafe extern "system" fn(This, *mut POINT) -> BOOL,
    tx_client_to_screen: unsafe extern "system" fn(This, *mut POINT) -> BOOL,
    tx_activate: unsafe extern "system" fn(This, *mut i32) -> HRESULT,
    tx_deactivate: unsafe extern "system" fn(This, i32) -> HRESULT,
    tx_get_client_rect: unsafe extern "system" fn(This, *mut RECT) -> HRESULT,
    tx_get_view_inset: unsafe extern "system" fn(This, *mut RECT) -> HRESULT,
    tx_get_char_format: unsafe extern "system" fn(This, *mut *const CHARFORMATW) -> HRESULT,
    tx_get_para_format: unsafe extern "system" fn(This, *mut *const PARAFORMAT) -> HRESULT,
    tx_get_sys_color: unsafe extern "system" fn(This, i32) -> COLORREF,
    tx_get_back_style: unsafe extern "system" fn(This, *mut TXTBACKSTYLE) -> HRESULT,
    tx_get_max_length: unsafe extern "system" fn(This, *mut u32) -> HRESULT,
    tx_get_scroll_bars: unsafe extern "system" fn(This, *mut u32) -> HRESULT,
    tx_get_password_char: unsafe extern "system" fn(This, *mut u16) -> HRESULT,
    tx_get_accelerator_pos: unsafe extern "system" fn(This, *mut i32) -> HRESULT,
    tx_get_extent: unsafe extern "system" fn(This, *mut SIZE) -> HRESULT,
    on_tx_char_format_change: unsafe extern "system" fn(This, *const CHARFORMATW) -> HRESULT,
    on_tx_para_format_change: unsafe extern "system" fn(This, *const PARAFORMAT) -> HRESULT,
    tx_get_property_bits: unsafe extern "system" fn(This, u32, *mut u32) -> HRESULT,
    tx_notify: unsafe extern "system" fn(This, u32, *mut c_void) -> HRESULT,
    tx_imm_get_context: unsafe extern "system" fn(This) -> HIMC,
    tx_imm_release_context: unsafe extern "system" fn(This, HIMC),
    tx_get_selection_bar_width: unsafe extern "system" fn(This, *mut i32) -> HRESULT,
    // ITextHost2
    tx_is_double_click_pending: unsafe extern "system" fn(This) -> BOOL,
    tx_get_window: unsafe extern "system" fn(This, *mut HWND) -> HRESULT,
    tx_set_foreground_window: unsafe extern "system" fn(This) -> HRESULT,
    tx_get_palette: unsafe extern "system" fn(This) -> HPALETTE,
    tx_get_east_asian_flags: unsafe extern "system" fn(This, *mut i32) -> HRESULT,
    tx_set_cursor2: unsafe extern "system" fn(This, HCURSOR, BOOL) -> HCURSOR,
    tx_free_text_services_notification: unsafe extern "system" fn(This),
    tx_get_edit_style: unsafe extern "system" fn(This, u32, *mut u32) -> HRESULT,
    tx_get_window_styles: unsafe extern "system" fn(This, *mut u32, *mut u32) -> HRESULT,
    tx_show_drop_caret: unsafe extern "system" fn(This, BOOL, HDC, *mut RECT) -> HRESULT,
    tx_destroy_caret: unsafe extern "system" fn(This) -> HRESULT,
    tx_get_horz_extent: unsafe extern "system" fn(This, *mut i32) -> HRESULT,
}

static HOST_VTBL: HostVtbl = HostVtbl {
    query_interface,
    add_ref,
    release,
    tx_get_dc,
    tx_release_dc,
    tx_show_scroll_bar,
    tx_enable_scroll_bar,
    tx_set_scroll_range,
    tx_set_scroll_pos,
    tx_invalidate_rect,
    tx_view_change,
    tx_create_caret,
    tx_show_caret,
    tx_set_caret_pos,
    tx_set_timer,
    tx_kill_timer,
    tx_scroll_window_ex,
    tx_set_capture,
    tx_set_focus,
    tx_set_cursor,
    tx_screen_to_client,
    tx_client_to_screen,
    tx_activate,
    tx_deactivate,
    tx_get_client_rect,
    tx_get_view_inset,
    tx_get_char_format,
    tx_get_para_format,
    tx_get_sys_color,
    tx_get_back_style,
    tx_get_max_length,
    tx_get_scroll_bars,
    tx_get_password_char,
    tx_get_accelerator_pos,
    tx_get_extent,
    on_tx_char_format_change,
    on_tx_para_format_change,
    tx_get_property_bits,
    tx_notify,
    tx_imm_get_context,
    tx_imm_release_context,
    tx_get_selection_bar_width,
    tx_is_double_click_pending,
    tx_get_window,
    tx_set_foreground_window,
    tx_get_palette,
    tx_get_east_asian_flags,
    tx_set_cursor2,
    tx_free_text_services_notification,
    tx_get_edit_style,
    tx_get_window_styles,
    tx_show_drop_caret,
    tx_destroy_caret,
    tx_get_horz_extent,
};

/// The host behind `this`.
///
/// # Safety
///
/// `this` is a host made by [`Editor::new`] with a live reference.
unsafe fn host<'a>(this: This) -> &'a Host {
    // SAFETY: as the caller promises.
    unsafe { &*(this as *const Host) }
}

unsafe extern "system" fn query_interface(
    this: This,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: valid pointers from the caller.
    unsafe {
        let iid = &*iid;
        let known =
            *iid == IUnknown::IID || lib().is_some_and(|l| *iid == l.host || *iid == l.host2);
        if known {
            add_ref(this);
            *out = this;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(this: This) -> u32 {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let n = host.refs.get() + 1;
    host.refs.set(n);
    n
}

/// Releases a reference to a host; the last one frees it.
///
/// # Safety
///
/// `this` holds a reference.
unsafe extern "system" fn release(this: This) -> u32 {
    // SAFETY: a live host.
    let n = unsafe { host(this) }.refs.get() - 1;
    if n == 0 {
        // SAFETY: the last reference: the box `Editor::new` leaked.
        drop(unsafe { Box::from_raw(this as *mut Host) });
    } else {
        // SAFETY: still live.
        unsafe { host(this) }.refs.set(n);
    }
    n
}

unsafe extern "system" fn tx_get_dc(this: This) -> HDC {
    // SAFETY: the host's window.
    unsafe { GetDC(Some(host(this).hwnd)) }
}

unsafe extern "system" fn tx_release_dc(this: This, hdc: HDC) -> i32 {
    // SAFETY: a DC from `tx_get_dc`.
    unsafe { ReleaseDC(Some(host(this).hwnd), hdc) }
}

unsafe extern "system" fn tx_show_scroll_bar(_: This, _: i32, _: BOOL) -> BOOL {
    BOOL(1)
}

unsafe extern "system" fn tx_enable_scroll_bar(_: This, _: i32, _: i32) -> BOOL {
    BOOL(1)
}

unsafe extern "system" fn tx_set_scroll_range(_: This, _: i32, _: i32, _: i32, _: BOOL) -> BOOL {
    BOOL(1)
}

unsafe extern "system" fn tx_set_scroll_pos(this: This, _: i32, _: i32, _: BOOL) -> BOOL {
    // The text scrolled: drawn again (and the field reports it).
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    host.visual_dirty.set(true);
    if !host.drawing.get() {
        (host.invalidate)();
    }
    BOOL(1)
}

unsafe extern "system" fn tx_invalidate_rect(this: This, _: *const RECT, _: BOOL) {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    if !host.drawing.get() {
        host.visual_dirty.set(true);
        (host.invalidate)();
    }
}

unsafe extern "system" fn tx_view_change(this: This, _: BOOL) {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    if !host.drawing.get() {
        host.visual_dirty.set(true);
        (host.invalidate)();
    }
}

unsafe extern "system" fn tx_create_caret(this: This, _: HBITMAP, width: i32, height: i32) -> BOOL {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let mut c = host.caret.get();
    c.width = width.max(1);
    c.height = height;
    host.caret.set(c);
    BOOL(1)
}

unsafe extern "system" fn tx_show_caret(this: This, show: BOOL) -> BOOL {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let mut c = host.caret.get();
    if c.shown != show.as_bool() {
        c.shown = show.as_bool();
        host.caret.set(c);
        if !host.drawing.get() {
            (host.invalidate)();
        }
    }
    BOOL(1)
}

unsafe extern "system" fn tx_set_caret_pos(this: This, x: i32, y: i32) -> BOOL {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let mut c = host.caret.get();
    if (c.x, c.y) != (x, y) {
        c.x = x;
        c.y = y;
        host.caret.set(c);
        if !host.drawing.get() {
            (host.invalidate)();
        }
    }
    BOOL(1)
}

/// Owns a COM reference to a [`Host`] across a callback so dropping the
/// [`Editor`] (and releasing `ITextServices2`) inside `after_timer` cannot
/// free the running closure's `Box<Host>` before the call returns.
struct HostRef(*const Host);

impl HostRef {
    /// # Safety
    /// `host` must point to a live COM `Host` on this thread with refcount >= 1.
    unsafe fn retain(host: *const Host) -> Self {
        // SAFETY: caller guarantees `host` is live on this thread.
        unsafe { add_ref(host as *mut c_void) };
        Self(host)
    }
}

impl Drop for HostRef {
    fn drop(&mut self) {
        // SAFETY: balances the `add_ref` in `retain`.
        unsafe { release(self.0 as *mut c_void) };
    }
}

#[cfg(test)]
pub(crate) fn fire_notes_timer_for_host(host_ptr: usize) -> bool {
    let sys_id = TIMERS
        .try_with(|t| {
            t.borrow()
                .iter()
                .find(|&&(_, h, re)| h as usize == host_ptr && re == NOTES_LATER)
                .map(|&(sys, _, _)| sys)
        })
        .ok()
        .flatten();
    let Some(sys_id) = sys_id else {
        return false;
    };
    // SAFETY: dispatches the real registered `NOTES_LATER` timer callback.
    unsafe { timer_proc(HWND::default(), WM_TIMER, sys_id, 0) };
    true
}

unsafe extern "system" fn timer_proc(_: HWND, _: u32, id: usize, _: u32) {
    let Some((host_ptr, re_id)) = TIMERS
        .try_with(|t| t.borrow().iter().find(|e| e.0 == id).map(|e| (e.1, e.2)))
        .ok()
        .flatten()
    else {
        return;
    };
    // SAFETY: timers are killed before their host's editor goes, so `host_ptr`
    // is live; `_keep_alive` retains an owning COM reference across dispatch so
    // `Box<Host>` and `host.after_timer` stay alive even if the callback swaps
    // and drops the owning `Editor` before returning.
    unsafe {
        let _keep_alive = HostRef::retain(host_ptr);
        let host = &*host_ptr;
        let services = host.services.get();
        if re_id == NOTES_LATER {
            // Once: the notes are the field's to take from here.
            let _ = TIMERS.try_with(|t| t.borrow_mut().retain(|e| e.0 != id));
            let _ = KillTimer(None, id);
            // Nothing left when the field took them after a message of its
            // own meanwhile.
            if !services.is_null() && !host.notes.get().is_empty() {
                (host.after_timer)();
            }
            return;
        }
        if services.is_null() {
            return;
        }
        let services = ITextServices2::from_raw_borrowed(&services)
            .expect("services")
            .clone();
        let mut result = LRESULT(0);
        let _ = services.TxSendMessage(WM_TIMER, WPARAM(re_id as usize), LPARAM(0), &mut result);
        (host.after_timer)();
    }
}

unsafe extern "system" fn tx_set_timer(this: This, id: u32, ms: u32) -> BOOL {
    let host = this as *const Host;
    // An existing timer of that id is replaced.
    // SAFETY: as in `tx_kill_timer`.
    unsafe { tx_kill_timer(this, id) };
    // SAFETY: a thread timer with a TIMERPROC that lives for the program.
    let sys = unsafe { SetTimer(None, 0, ms, Some(timer_proc)) };
    if sys == 0 {
        return BOOL(0);
    }
    if TIMERS
        .try_with(|t| t.borrow_mut().push((sys, host, id)))
        .is_err()
    {
        // SAFETY: thread teardown after `TIMERS` dropped (#1767).
        let _ = unsafe { KillTimer(None, sys) };
        return BOOL(0);
    }
    BOOL(1)
}

/// Hands the field `host`'s notes once the thread is back in its message
/// loop, unless it took them by then. The field takes them after each
/// message it sends the services, but an input method that writes through
/// Text Services Framework (Microsoft Pinyin, the other built-in ones)
/// edits their text from the thread's message loop, in no message of the
/// field's: its composition, and the text it commits, waited for the next
/// key the field sent (a commit showed only once another key was typed).
fn notes_later(host: *const Host) {
    // `try_with`: none during thread teardown (#1767).
    let pending = TIMERS.try_with(|t| {
        t.borrow()
            .iter()
            .any(|&(_, h, re)| h == host && re == NOTES_LATER)
    });
    if !matches!(pending, Ok(false)) {
        return;
    }
    // SAFETY: a thread timer with a TIMERPROC that lives for the program;
    // `Editor`'s drop kills it with the services' timers.
    let sys = unsafe { SetTimer(None, 0, 0, Some(timer_proc)) };
    if sys != 0 {
        let _ = TIMERS.try_with(|t| t.borrow_mut().push((sys, host, NOTES_LATER)));
    }
}

unsafe extern "system" fn tx_kill_timer(this: This, id: u32) {
    let host = this as *const Host;
    let _ = TIMERS.try_with(|t| {
        t.borrow_mut().retain(|&(sys, h, re)| {
            if h == host && re == id {
                // SAFETY: a thread timer we set.
                let _ = unsafe { KillTimer(None, sys) };
                false
            } else {
                true
            }
        })
    });
}

unsafe extern "system" fn tx_scroll_window_ex(
    this: This,
    _: i32,
    _: i32,
    _: *const RECT,
    _: *const RECT,
    _: HRGN,
    _: *mut RECT,
    _: u32,
) {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    host.visual_dirty.set(true);
    if !host.drawing.get() {
        (host.invalidate)();
    }
}

unsafe extern "system" fn tx_set_capture(_: This, _: BOOL) {
    // The window's pointer handling keeps sending a pressed field the
    // mouse until it is released.
}

unsafe extern "system" fn tx_set_focus(_: This) {
    // The field takes the focus itself (`text_input::set_focus`).
}

unsafe extern "system" fn tx_set_cursor(_: This, _: HCURSOR, _: BOOL) {
    // The window sets the cursor (the field's is the I-beam).
}

unsafe extern "system" fn tx_screen_to_client(this: This, pt: *mut POINT) -> BOOL {
    if pt.is_null() {
        return BOOL(0);
    }
    // SAFETY: a live host and a non-null writable point from the caller.
    let host = unsafe { host(this) };
    let mut window_pt = unsafe { *pt };
    if !unsafe { ScreenToClient(host.shown_in.get(), &mut window_pt) }.as_bool() {
        return BOOL(0);
    }
    let Some(client_pt) = host.client_transform.get().window_to_client(window_pt) else {
        return BOOL(0);
    };
    // SAFETY: `pt` is non-null and writable per the COM contract.
    unsafe { *pt = client_pt };
    BOOL(1)
}

unsafe extern "system" fn tx_client_to_screen(this: This, pt: *mut POINT) -> BOOL {
    if pt.is_null() {
        return BOOL(0);
    }
    // SAFETY: a live host and a non-null writable point from the caller.
    let host = unsafe { host(this) };
    let Some(mut window_pt) = host.client_transform.get().client_to_window(unsafe { *pt }) else {
        return BOOL(0);
    };
    if !unsafe { ClientToScreen(host.shown_in.get(), &mut window_pt) }.as_bool() {
        return BOOL(0);
    }
    // SAFETY: `pt` is non-null and writable per the COM contract.
    unsafe { *pt = window_pt };
    BOOL(1)
}

unsafe extern "system" fn tx_activate(_: This, old: *mut i32) -> HRESULT {
    if !old.is_null() {
        // SAFETY: an out value.
        unsafe { *old = 0 };
    }
    S_OK
}

unsafe extern "system" fn tx_deactivate(_: This, _: i32) -> HRESULT {
    S_OK
}

unsafe extern "system" fn tx_get_client_rect(this: This, rect: *mut RECT) -> HRESULT {
    // SAFETY: a live host and an out value.
    unsafe { *rect = host(this).props.borrow().client };
    S_OK
}

unsafe extern "system" fn tx_get_view_inset(_: This, rect: *mut RECT) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *rect = RECT::default() };
    S_OK
}

unsafe extern "system" fn tx_get_char_format(this: This, out: *mut *const CHARFORMATW) -> HRESULT {
    // SAFETY: the host outlives the services, and its props stay where
    // they are (boxed); the services read the format before it changes
    // (the change is announced after it is made).
    unsafe { *out = &host(this).props.borrow().char_format as *const CHARFORMAT2W as *const _ };
    S_OK
}

unsafe extern "system" fn tx_get_para_format(this: This, out: *mut *const PARAFORMAT) -> HRESULT {
    // SAFETY: as above.
    unsafe { *out = &host(this).props.borrow().para_format as *const PARAFORMAT2 as *const _ };
    S_OK
}

unsafe extern "system" fn tx_get_sys_color(this: This, index: i32) -> COLORREF {
    // COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT.
    // SAFETY: a live host.
    if let Some((back, text)) = unsafe { host(this) }.props.borrow().highlight {
        match index {
            13 => return back,
            14 => return text,
            _ => {}
        }
    }
    // SAFETY: a plain query.
    COLORREF(unsafe { GetSysColor(SYS_COLOR_INDEX(index)) })
}

unsafe extern "system" fn tx_get_back_style(_: This, style: *mut TXTBACKSTYLE) -> HRESULT {
    // The view draws the field's background.
    // SAFETY: an out value.
    unsafe { *style = TXTBACK_TRANSPARENT };
    S_OK
}

/// The text of `services`, whose host's property bits are `bits`: rich
/// text always ends with a paragraph mark of its own, which is not the
/// field's text and is left out. Returns `None` when `TxGetText` fails.
fn try_text_of(services: &ITextServices2, bits: u32) -> Option<Vec<u16>> {
    let mut bstr = windows::core::BSTR::new();
    // SAFETY: an out BSTR we own.
    unsafe { services.TxGetText(&mut bstr) }.ok()?;
    let mut units = bstr.to_vec();
    if bits & TXTBIT_RICHTEXT != 0 && units.last() == Some(&u16::from(b'\r')) {
        units.pop();
    }
    Some(units)
}

fn text_of(services: &ITextServices2, bits: u32) -> Vec<u16> {
    try_text_of(services, bits).unwrap_or_default()
}

unsafe extern "system" fn tx_get_max_length(this: This, out: *mut u32) -> HRESULT {
    // SAFETY: a live host and an out value.
    unsafe { *out = host(this).props.borrow().max_length };
    S_OK
}

unsafe extern "system" fn tx_get_scroll_bars(this: This, out: *mut u32) -> HRESULT {
    // SAFETY: as above.
    unsafe { *out = host(this).props.borrow().scroll };
    S_OK
}

unsafe extern "system" fn tx_get_password_char(this: This, out: *mut u16) -> HRESULT {
    // SAFETY: as above.
    unsafe { *out = host(this).props.borrow().password };
    S_OK
}

unsafe extern "system" fn tx_get_accelerator_pos(_: This, out: *mut i32) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *out = -1 };
    S_OK
}

unsafe extern "system" fn tx_get_extent(_: This, _: *mut SIZE) -> HRESULT {
    // No zoom: the services lay out in the client rectangle's pixels.
    E_NOTIMPL
}

unsafe extern "system" fn on_tx_char_format_change(_: This, _: *const CHARFORMATW) -> HRESULT {
    S_OK
}

unsafe extern "system" fn on_tx_para_format_change(_: This, _: *const PARAFORMAT) -> HRESULT {
    S_OK
}

unsafe extern "system" fn tx_get_property_bits(this: This, mask: u32, out: *mut u32) -> HRESULT {
    // SAFETY: a live host and an out value.
    unsafe { *out = host(this).props.borrow().bits & mask };
    S_OK
}

unsafe extern "system" fn tx_notify(this: This, code: u32, _: *mut c_void) -> HRESULT {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let mut notes = host.notes.get();
    match code {
        EN_CHANGE => {
            notes.changed = true;
            host.visual_dirty.set(true);
            host.bump_text();
        }
        EN_SELCHANGE => {
            notes.selection = true;
            host.visual_dirty.set(true);
        }
        EN_STARTCOMPOSITION => {
            host.visual_dirty.set(true);
            host.bump_text();
            let services = host.services.get();
            if !services.is_null() {
                host.en_composing.set(true);
                // SAFETY: queries the services answer from a notification
                // (the selection and the length; nothing changes).
                unsafe {
                    let services = ITextServices2::from_raw_borrowed(&services).expect("services");
                    let mut range = CHARRANGE::default();
                    let mut r = LRESULT(0);
                    let _ = services.TxSendMessage(
                        EM_EXGETSEL,
                        WPARAM(0),
                        LPARAM(&mut range as *mut _ as isize),
                        &mut r,
                    );
                    let len = text_of(services, host.props.borrow().bits).len() as u32;
                    let at = |cp: i32| (cp.max(0) as u32).min(len);
                    let start = at(range.cpMin);
                    host.active_comp_start.set(Some(start));
                    notes.composition_start = Some((start, at(range.cpMax), len));
                }
            }
        }
        EN_ENDCOMPOSITION => {
            host.en_composing.set(false);
            host.visual_dirty.set(true);
            host.bump_text();
            if let Some(start) = host.active_comp_start.take() {
                let services = host.services.get();
                if !services.is_null() {
                    let mut range = CHARRANGE::default();
                    let mut r = LRESULT(0);
                    // SAFETY: queries the selection at the exact end of the
                    // composition, before any subsequent composition starts.
                    unsafe {
                        let services =
                            ITextServices2::from_raw_borrowed(&services).expect("services");
                        let _ = services.TxSendMessage(
                            EM_EXGETSEL,
                            WPARAM(0),
                            LPARAM(&mut range as *mut _ as isize),
                            &mut r,
                        );
                    }
                    let end = range.cpMax.max(0) as u32;
                    if end > start {
                        notes.inserted = Some(match notes.inserted {
                            Some((s, e)) => (s.min(start), e.max(end)),
                            None => (start, end),
                        });
                    }
                }
            }
            // A composition that started since the field last looked ended
            // unseen: its commit stays in the text as a plain edit.
            if notes.composition_start.take().is_none() {
                notes.composition_end = true;
            } else {
                notes.composition_ended_unseen = true;
            }
        }
        _ => return S_OK,
    }
    host.notes.set(notes);
    // Not while drawing, nor once the editor is going (its timers are
    // killed before the services are deactivated, which may notify).
    if !host.drawing.get() && !host.services.get().is_null() {
        notes_later(host);
    }
    S_OK
}

unsafe extern "system" fn tx_imm_get_context(this: This) -> HIMC {
    // The context of the window the field shows in, which has the keys
    // (one of the app's own windows has its own): where the services
    // place the composition and the candidates, in its client pixels.
    // SAFETY: the host's window.
    unsafe { ImmGetContext(host(this).shown_in.get()) }
}

unsafe extern "system" fn tx_imm_release_context(this: This, himc: HIMC) {
    // SAFETY: a context from `tx_imm_get_context`.
    let _ = unsafe { ImmReleaseContext(host(this).shown_in.get(), himc) };
}

unsafe extern "system" fn tx_get_selection_bar_width(_: This, out: *mut i32) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *out = 0 };
    S_OK
}

unsafe extern "system" fn tx_is_double_click_pending(_: This) -> BOOL {
    BOOL(0)
}

unsafe extern "system" fn tx_get_window(this: This, out: *mut HWND) -> HRESULT {
    // SAFETY: a live host and an out value.
    unsafe { *out = host(this).hwnd };
    S_OK
}

unsafe extern "system" fn tx_set_foreground_window(_: This) -> HRESULT {
    S_OK
}

unsafe extern "system" fn tx_get_palette(_: This) -> HPALETTE {
    HPALETTE::default()
}

unsafe extern "system" fn tx_get_east_asian_flags(_: This, out: *mut i32) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *out = 0 };
    S_OK
}

unsafe extern "system" fn tx_set_cursor2(_: This, _: HCURSOR, _: BOOL) -> HCURSOR {
    HCURSOR::default()
}

unsafe extern "system" fn tx_free_text_services_notification(_: This) {}

unsafe extern "system" fn tx_get_edit_style(_: This, _: u32, out: *mut u32) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *out = 0 };
    S_OK
}

unsafe extern "system" fn tx_get_window_styles(_: This, style: *mut u32, ex: *mut u32) -> HRESULT {
    // SAFETY: out values.
    unsafe {
        *style = 0;
        *ex = 0;
    }
    S_OK
}

unsafe extern "system" fn tx_show_drop_caret(_: This, _: BOOL, _: HDC, _: *mut RECT) -> HRESULT {
    S_OK
}

unsafe extern "system" fn tx_destroy_caret(this: This) -> HRESULT {
    // SAFETY: a live host.
    let host = unsafe { host(this) };
    let mut c = host.caret.get();
    if c.shown {
        c.shown = false;
        host.caret.set(c);
        (host.invalidate)();
    }
    S_OK
}

unsafe extern "system" fn tx_get_horz_extent(_: This, out: *mut i32) -> HRESULT {
    // SAFETY: an out value.
    unsafe { *out = 0 };
    S_FALSE
}

/// How much the services' drawing is scaled into a target of `scale`:
/// they turn client pixels into the target's units by GDI's DPI
/// ([`dpi`]), whatever the target's own DPI is. 1 on a monitor at the
/// system's scale; on any other the text would be drawn `scale` over GDI's
/// scale times too large, from the target's origin.
pub(crate) fn target_scale(hwnd: HWND, scale: f32) -> f32 {
    dpi(hwnd) / (96.0 * scale.max(0.01))
}

/// The window's vertical DPI as GDI reports it, which the services convert
/// twips to pixels with, and client pixels to a Direct2D target's units.
pub(crate) fn dpi(hwnd: HWND) -> f32 {
    // SAFETY: a DC of the window, released after the query.
    unsafe {
        let dc = GetDC(Some(hwnd));
        if dc.is_invalid() {
            return 96.0;
        }
        let dpi = vertical_dpi(dc);
        ReleaseDC(Some(hwnd), dc);
        dpi
    }
}

fn vertical_dpi(dc: HDC) -> f32 {
    // SAFETY: callers hold the DC until this query returns.
    let dpi = unsafe { GetDeviceCaps(Some(dc), LOGPIXELSY) };
    if dpi > 0 { dpi as f32 } else { 96.0 }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use windows::Win32::UI::{
        Controls::RichEdit::{EM_SETEVENTMASK, ENM_CHANGE, ENM_SELCHANGE},
        WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW},
    };

    use super::*;

    /// `EM_REPLACESEL`.
    const EM_REPLACESEL: u32 = 0x00C2;

    /// Runs the thread's message loop for `ms`.
    fn pump(ms: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            let mut msg = MSG::default();
            // SAFETY: the thread's own queue.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// An editor that counts the times it hands its notes on, with no
    /// notes left.
    fn editor() -> (Editor, Rc<Cell<u32>>) {
        let handed = Rc::new(Cell::new(0));
        let count = handed.clone();
        let e = Editor::new(
            HWND::default(),
            Props::default(),
            Box::new(|| {}),
            Box::new(move || count.set(count.get() + 1)),
        )
        .expect("RichEdit");
        e.send(EM_SETEVENTMASK, 0, (ENM_CHANGE | ENM_SELCHANGE) as isize);
        pump(30);
        e.take_notes();
        handed.set(0);
        (e, handed)
    }

    fn type_in(e: &Editor, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        e.send(EM_REPLACESEL, 1, wide.as_ptr() as isize);
    }

    /// COM stays up once an editor's thread has ended: a thread that never
    /// initialized it is in the process's multithreaded apartment. It runs in
    /// a process of its own, where no other test's thread holds COM up.
    #[test]
    fn com_outlives_the_threads_that_made_editors() {
        const ALONE: &str = "NSH_COM_LIFETIME_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let alone = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "richedit::tests::com_outlives_the_threads_that_made_editors",
                ])
                .env(ALONE, "1")
                .output()
                .expect("the test's own process");
            let report = String::from_utf8_lossy(&alone.stdout);
            assert!(
                alone.status.success() && report.contains(" 1 passed;"),
                "alone: {}\n{report}",
                alone.status
            );
            return;
        }
        use windows::Win32::System::Com::{
            APTTYPE, APTTYPE_MTA, APTTYPEQUALIFIER, APTTYPEQUALIFIER_IMPLICIT_MTA,
            CoGetApartmentType,
        };
        std::thread::spawn(|| drop(editor()))
            .join()
            .expect("editor thread");
        let apartment = std::thread::spawn(|| {
            let (mut kind, mut qualifier) = (APTTYPE::default(), APTTYPEQUALIFIER::default());
            // SAFETY: both outputs are writable.
            unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| (kind, qualifier))
        })
        .join()
        .expect("probe thread");
        assert_eq!(apartment, Ok((APTTYPE_MTA, APTTYPEQUALIFIER_IMPLICIT_MTA)));
    }

    /// Where the ink of "MMMM" lands (pixels: left, top, right, bottom),
    /// drawn in the client rectangle (200, 100)–(600, 200) through a target
    /// of `scale` with the transform scaled by `k`.
    fn ink(scale: f32, k: f32) -> Option<(u32, u32, u32, u32)> {
        let dpi = 96.0 * scale;
        use windows::Win32::{
            Graphics::{
                Direct2D::{
                    Common::{
                        D2D_POINT_2U, D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED,
                        D2D1_PIXEL_FORMAT,
                    },
                    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
                    D2D1_BITMAP_PROPERTIES1, D2D1_MAP_OPTIONS_READ,
                },
                Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            },
            UI::Controls::RichEdit::{CFM_COLOR, CFM_FACE, CFM_SIZE, TXTBIT_D2DDWRITE},
        };
        use windows_numerics::Matrix3x2;
        let gfx = crate::gfx::get().unwrap();
        let mut p = Props {
            client: RECT {
                left: 200,
                top: 100,
                right: 600,
                bottom: 200,
            },
            bits: TXTBIT_D2DDWRITE,
            ..Props::default()
        };
        p.char_format.Base.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR;
        p.char_format.Base.yHeight = (40.0 * 1440.0 / super::dpi(HWND::default())) as i32;
        for (i, u) in "Segoe UI".encode_utf16().enumerate() {
            p.char_format.Base.szFaceName[i] = u;
        }
        let client = p.client;
        let e = Editor::new(HWND::default(), p, Box::new(|| {}), Box::new(|| {})).unwrap();
        e.set_text("MMMM");
        let (w, h) = (1600u32, 600u32);
        let props = |options: D2D1_BITMAP_OPTIONS| D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        // SAFETY: COM calls on live objects; the mapped memory is read
        // before `Unmap`.
        unsafe {
            let dc = &gfx.dc;
            let target = dc
                .CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_TARGET))
                .unwrap();
            dc.SetTarget(&target);
            dc.SetDpi(dpi, dpi);
            dc.BeginDraw();
            dc.Clear(None);
            dc.SetTransform(&Matrix3x2 {
                M11: k,
                M12: 0.0,
                M21: 0.0,
                M22: k,
                M31: 0.0,
                M32: 0.0,
            });
            assert!(e.draw(dc.as_raw(), client));
            dc.SetTransform(&Matrix3x2::identity());
            dc.EndDraw(None, None).unwrap();
            dc.SetTarget(None);
            dc.SetDpi(96.0, 96.0);
            let read = dc
                .CreateBitmap(
                    size,
                    None,
                    0,
                    &props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
                )
                .unwrap();
            read.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &target,
                Some(&D2D_RECT_U {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                }),
            )
            .unwrap();
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).unwrap();
            let mut b: Option<(u32, u32, u32, u32)> = None;
            for y in 0..h {
                let row = std::slice::from_raw_parts(
                    mapped.bits.add((y * mapped.pitch) as usize),
                    (w * 4) as usize,
                );
                for x in 0..w {
                    if row[(x * 4 + 3) as usize] > 40 {
                        b = Some(match b {
                            None => (x, y, x, y),
                            Some((l, t, r, bt)) => (l.min(x), t.min(y), r.max(x), bt.max(y)),
                        });
                    }
                }
            }
            read.Unmap().unwrap();
            b
        }
    }

    /// A window on a monitor of another scale than the system's (GDI's
    /// DPI stays the system's there): the text is drawn where the client
    /// rectangle is, at its size, whatever the target's scale.
    #[test]
    fn text_lands_in_the_client_rectangle_at_any_target_scale() {
        let hwnd = HWND::default();
        let system = ink(dpi(hwnd) / 96.0, 1.0).expect("text at the system's scale");
        assert!(system.0 >= 200 && system.1 >= 100 && system.2 < 600 && system.3 < 200);
        for scale in [1.0, 1.25, 1.5, 2.5] {
            let at = ink(scale, target_scale(hwnd, scale)).expect("text");
            for (a, b) in [
                (at.0, system.0),
                (at.1, system.1),
                (at.2, system.2),
                (at.3, system.3),
            ] {
                assert!(a.abs_diff(b) <= 2, "at {scale}: {at:?}, not {system:?}");
            }
        }
    }

    #[test]
    fn notes_left_untaken_reach_the_field_from_the_loop() {
        // As an input method's commit through Text Services Framework,
        // which is in no message of the field's.
        let (e, handed) = editor();
        type_in(&e, "你好");
        assert_eq!(handed.get(), 0, "not from inside the services");
        pump(60);
        assert_eq!(handed.get(), 1, "handed on once");
        assert!(e.take_notes().changed, "the notes stay for the field");
    }

    #[test]
    fn notes_the_field_took_are_not_handed_again() {
        let (e, handed) = editor();
        type_in(&e, "a");
        assert!(e.take_notes().changed);
        pump(60);
        assert_eq!(handed.get(), 0);
    }

    #[test]
    fn a_gone_editor_hands_nothing_on() {
        let (e, handed) = editor();
        type_in(&e, "a");
        drop(e);
        pump(60);
        assert_eq!(handed.get(), 0);
        assert!(TIMERS.with(|t| t.borrow().is_empty()));
    }

    #[test]
    fn client_transform_maps_zoomed_points_and_round_trips() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
        };

        // Non-zoomed (1.0×) pure translation collapses to Identity (bit-for-bit).
        let translate = Mat4::new().translate(20.0, 40.0);
        let identity = ClientTransform::from_matrix(Some(translate), (20, 40), 1.0);
        assert_eq!(identity, ClientTransform::Identity);
        let p = POINT { x: 70, y: 55 };
        assert_eq!(identity.client_to_window(p), Some(p));
        assert_eq!(identity.window_to_client(p), Some(p));

        // 2× scale at 96 DPI: caret 50 DIP from field origin (20, 40) maps to 100 px
        // away (120, 40) and round-trips cleanly.
        let zoom2 = Mat4::new().translate(20.0, 40.0).scale(2.0, 2.0);
        let tx = ClientTransform::from_matrix(Some(zoom2), (20, 40), 1.0);
        let caret_re = POINT { x: 70, y: 40 };
        let caret_win = tx.client_to_window(caret_re).expect("forward 2x");
        assert_eq!(caret_win, POINT { x: 120, y: 40 });
        assert_eq!(tx.window_to_client(caret_win), Some(caret_re));

        // 2× scale at 144 DPI (1.5×): 50 DIP offset = 75 px in RichEdit -> 150 px in window.
        let tx_hidpi = ClientTransform::from_matrix(Some(zoom2), (30, 60), 1.5);
        let caret_hidpi = POINT { x: 105, y: 60 };
        let win_hidpi = tx_hidpi
            .client_to_window(caret_hidpi)
            .expect("forward 2x hidpi");
        assert_eq!(win_hidpi, POINT { x: 180, y: 60 });
        assert_eq!(tx_hidpi.window_to_client(win_hidpi), Some(caret_hidpi));

        // 90° clockwise rotation round-trips cleanly.
        let rot = Mat4::new().translate(100.0, 50.0).rotate(90.0);
        let tx_rot = ClientTransform::from_matrix(Some(rot), (100, 50), 1.0);
        let rot_in = POINT { x: 150, y: 50 };
        let rot_win = tx_rot.client_to_window(rot_in).expect("forward rot");
        assert_eq!(rot_win, POINT { x: 100, y: 100 });
        assert_eq!(tx_rot.window_to_client(rot_win), Some(rot_in));

        // Singular / zero-scale and non-finite transforms degrade safely without NaN/div0.
        let zero = Mat4::new().translate(20.0, 40.0).scale(0.0, 0.0);
        let tx_zero = ClientTransform::from_matrix(Some(zero), (20, 40), 1.0);
        assert_eq!(
            tx_zero.client_to_window(caret_re),
            Some(POINT { x: 20, y: 40 })
        );
        assert_eq!(tx_zero.window_to_client(POINT { x: 20, y: 40 }), None);

        let rank1 = Mat4::new().translate(20.0, 40.0).scale(0.0, 2.0);
        let tx_rank1 = ClientTransform::from_matrix(Some(rank1), (20, 40), 1.0);
        assert_eq!(
            tx_rank1.client_to_window(POINT { x: 70, y: 55 }),
            Some(POINT { x: 20, y: 70 })
        );
        assert_eq!(tx_rank1.window_to_client(POINT { x: 20, y: 70 }), None);

        let mut nan_mat = Mat4::new();
        nan_mat.m[0][0] = f32::NAN;
        assert_eq!(
            ClientTransform::from_matrix(Some(nan_mat), (0, 0), 1.0),
            ClientTransform::Identity
        );
        assert_eq!(
            ClientTransform::from_matrix(Some(zoom2), (20, 40), f32::NAN),
            ClientTransform::Identity
        );

        // Verify the real `tx_client_to_screen` and `tx_screen_to_client` COM callbacks
        // against a live Win32 HWND at a non-zero screen position.
        // SAFETY: creates and destroys a hidden popup window on this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                120,
                80,
                400,
                300,
                None,
                None,
                None,
                None,
            )
            .expect("test hwnd")
        };
        let mut origin_scr = POINT::default();
        // SAFETY: live window handle and valid out point.
        assert!(unsafe { ClientToScreen(hwnd, &mut origin_scr) }.as_bool());

        let (e, _) = editor();
        e.show_in(hwnd);
        e.set_client_transform(tx);
        let scr = e
            .host_client_to_screen(caret_re)
            .expect("tx_client_to_screen 2x");
        assert_eq!(
            scr,
            POINT {
                x: origin_scr.x + 120,
                y: origin_scr.y + 40,
            }
        );
        assert_eq!(e.host_screen_to_client(scr), Some(caret_re));

        // Singular transform returns `None` (`FALSE`) from `tx_screen_to_client` safely.
        e.set_client_transform(tx_zero);
        assert_eq!(
            e.host_client_to_screen(caret_re),
            Some(POINT {
                x: origin_scr.x + 20,
                y: origin_scr.y + 40,
            })
        );
        assert_eq!(e.host_screen_to_client(scr), None);

        drop(e);
        // SAFETY: destroys the test window we created above.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn host_tracks_synchronous_composition_state() {
        let (e, handed) = editor();
        assert!(!e.is_composing());

        // `EN_STARTCOMPOSITION` marks host composing synchronously before `take_notes`/timer.
        e.start_composition();
        assert!(e.is_composing());
        let notes = e.take_notes();
        assert!(notes.composition_start.is_some());
        // Still composing after `take_notes()` until `EN_ENDCOMPOSITION` arrives.
        assert!(e.is_composing());
        e.end_composition();
        assert!(!e.is_composing());
        assert!(e.take_notes().composition_end);

        // `WM_IME_STARTCOMPOSITION` / `WM_IME_ENDCOMPOSITION` also update host state synchronously.
        e.send(WM_IME_STARTCOMPOSITION, 0, 0);
        assert!(e.is_composing());
        e.send(WM_IME_ENDCOMPOSITION, 0, 0);
        assert!(!e.is_composing());
        e.take_notes();
        handed.set(0);

        // A composition that starts and ends unseen before `take_notes` still wakes
        // `after_timer` once so deferred updates (`pending` / `pending_gdi`) flush.
        e.start_composition();
        assert!(e.is_composing());
        e.end_composition();
        assert!(!e.is_composing());
        pump(60);
        assert_eq!(handed.get(), 1);
    }

    #[test]
    fn try_selection_and_try_set_selection_match_richedit_semantics() {
        use windows::Win32::UI::Controls::RichEdit::{
            EM_SETTEXTMODE, TM_MULTICODEPAGE, TM_MULTILEVELUNDO, TM_RICHTEXT, TXTBIT_D2DDWRITE,
            TXTBIT_MULTILINE,
        };

        for bits in [
            TXTBIT_RICHTEXT | TXTBIT_MULTILINE | TXTBIT_D2DDWRITE,
            TXTBIT_RICHTEXT | TXTBIT_MULTILINE,
        ] {
            let e = Editor::new(
                HWND::default(),
                Props {
                    bits,
                    ..Props::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            e.send(
                EM_SETTEXTMODE,
                (TM_RICHTEXT.0 | TM_MULTILEVELUNDO.0 | TM_MULTICODEPAGE.0) as usize,
                0,
            );

            // Empty text: `0..0` succeeds cleanly.
            assert!(e.try_set_selection(0, 0));
            assert_eq!(e.try_selection(0), Some((0, 0)));

            // Non-empty ASCII text, surrogate pair, and multiline `\r`.
            for (text, sel) in [
                ("hello world", (2u32, 7u32)),
                ("hello world", (11, 11)),
                ("a😀b", (1, 3)),
                ("ab\ncd\nef", (1, 5)),
            ] {
                assert!(e.try_set_text(text));
                let units = e.try_text_units().expect("units");
                assert!(e.try_set_selection(sel.0, sel.1));
                // Prove `try_selection` reuses `units.len()` without calling `TxGetText`.
                e.fail_next_get_text();
                assert_eq!(e.try_selection(units.len()), Some(sel));
                // Confirm the armed `fail_next_get_text` was NOT consumed by `try_selection`.
                assert_eq!(e.try_text_units(), None);
            }
        }
    }

    #[test]
    fn notes_timer_retains_host_until_callback_returns() {
        use std::rc::Rc;

        let holder: Rc<RefCell<Option<Editor>>> = Rc::new(RefCell::new(None));
        let host_dropped = Rc::new(Cell::new(false));
        let alive_after_editor_drop = Rc::new(Cell::new(false));

        let holder_cb = holder.clone();
        let dropped_cb = host_dropped.clone();
        let alive_cb = alive_after_editor_drop.clone();

        let e = Editor::new(
            HWND::default(),
            Props {
                bits: TXTBIT_RICHTEXT,
                ..Props::default()
            },
            Box::new(|| {}),
            Box::new(move || {
                // Drop the owning `Editor` from inside `after_timer` (just like
                // `InputState::ensure_editor_mode` swapping editors).
                holder_cb.borrow_mut().take();
                // `HostRef` inside `timer_proc` MUST keep `Box<Host>` and this
                // running closure alive until `after_timer` returns!
                alive_cb.set(!dropped_cb.get());
            }),
        )
        .expect("RichEdit");
        e.set_drop_probe(host_dropped.clone());
        let host_ptr = e.host_ptr();
        *holder.borrow_mut() = Some(e);

        // Trigger a composition edit that schedules `NOTES_LATER`.
        {
            let guard = holder.borrow();
            let ed = guard.as_ref().expect("editor");
            ed.start_composition();
            ed.end_composition();
        }

        // Dispatch via the real `timer_proc` entry.
        assert!(fire_notes_timer_for_host(host_ptr));
        assert!(holder.borrow().is_none(), "callback dropped the Editor");
        assert!(
            alive_after_editor_drop.get(),
            "Host (and running after_timer closure) must stay alive until callback returns"
        );
        assert!(
            host_dropped.get(),
            "Host must be released immediately once timer_proc drops HostRef"
        );
    }

    #[test]
    fn clamp_selection_excludes_trailing_paragraph_mark_and_preserves_direction() {
        use windows::Win32::UI::Controls::RichEdit::{
            EM_SETTEXTMODE, ITextDocument, TM_MULTICODEPAGE, TM_MULTILEVELUNDO, TM_RICHTEXT,
            TXTBIT_D2DDWRITE, TXTBIT_MULTILINE, tomSelStartActive,
        };
        const EM_SETSEL: u32 = 0x00B1;

        for bits in [
            TXTBIT_RICHTEXT | TXTBIT_D2DDWRITE,
            TXTBIT_RICHTEXT | TXTBIT_MULTILINE | TXTBIT_D2DDWRITE,
        ] {
            let e = Editor::new(
                HWND::default(),
                Props {
                    client: RECT {
                        right: 400,
                        bottom: 120,
                        ..Default::default()
                    },
                    bits,
                    ..Default::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            let mode = (TM_RICHTEXT.0 | TM_MULTILEVELUNDO.0 | TM_MULTICODEPAGE.0) as usize;
            e.send(EM_SETTEXTMODE, mode, 0);
            e.take_notes();

            // Empty document: `EM_SETSEL(0, -1)` selects the implicit trailing `\r` `(0, 1)`.
            e.send(EM_SETSEL, 0, -1);
            assert_eq!(e.raw_selection(), (0, 1));
            e.take_notes();
            assert!(e.clamp_selection());
            assert_eq!(e.raw_selection(), (0, 0));
            assert!(
                !e.has_notes(),
                "clamping must not leave a pending selection note"
            );
            assert!(!e.clamp_selection(), "second clamp must be a no-op");

            // `select_all` on empty keeps raw selection at `(0, 0)`.
            e.select_all();
            assert_eq!(e.raw_selection(), (0, 0));

            // Non-empty document: clamping removes only the trailing `\r`.
            e.set_text("hello");
            e.send(EM_SETSEL, 0, -1);
            assert_eq!(e.raw_selection(), (0, 6));
            e.take_notes();
            assert!(e.clamp_selection());
            assert_eq!(e.raw_selection(), (0, 5));
            assert!(!e.has_notes());

            // Backward selection extending into the trailing `\r` keeps `tomSelStartActive`.
            let doc = e.services.cast::<ITextDocument>().expect("ITextDocument");
            // SAFETY: valid live COM interface queried from `e.services`.
            let sel = unsafe { doc.GetSelection() }.expect("ITextSelection");
            // SAFETY: `SetRange(cpanchor = 6, cpactive = 2)` makes the start active.
            unsafe { sel.SetRange(6, 2) }.expect("SetRange");
            assert_eq!(e.raw_selection(), (2, 6));
            // SAFETY: valid live `ITextSelection`.
            assert_ne!(
                unsafe { sel.GetFlags() }.expect("flags") & tomSelStartActive.0,
                0
            );
            e.take_notes();
            assert!(e.clamp_selection());
            assert_eq!(e.raw_selection(), (2, 5));
            assert!(!e.has_notes());
            // SAFETY: valid live `ITextSelection`.
            assert_ne!(
                unsafe { sel.GetFlags() }.expect("flags after clamp") & tomSelStartActive.0,
                0,
                "clamping must preserve a backward selection's active start"
            );

            // Real trailing newline in multiline text stays selectable; only the implicit EOP is excluded.
            if bits & TXTBIT_MULTILINE != 0 {
                e.set_text("a\r");
                e.select_all();
                assert_eq!(e.raw_selection(), (0, 2));
            }
        }
    }
}
