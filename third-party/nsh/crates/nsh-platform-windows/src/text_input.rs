// Modified by Apache Maka (Incubating) from upstream longbridge/nsh; see third-party/nsh/SOURCE.md.

//! Text inputs: Windows' own text box, a windowless RichEdit control
//! ([`crate::richedit`]), hosted in the input's view at the content box the
//! core laid out (inside padding and border) and drawn with Direct2D into
//! the window's target. There are no child windows here, so the field
//! clips, transforms and fades with its view and nothing ever covers it.
//!
//! RichEdit does the editing as every Windows text box does it: caret
//! stops, words and lines, the keys (Ctrl+arrows, Ctrl+Backspace,
//! Shift+Delete, ...), selection by mouse (double and triple clicks,
//! drags that scroll), multilevel undo, the clipboard, the IME in place
//! with its candidate window at the caret, Text Services Framework input
//! (dictation, the emoji panel, the touch keyboard, reconversion), spell
//! checking (`autoCorrect`), password masking and scrolling. The text
//! keeps one character and paragraph format, RichEdit's defaults, which the
//! field makes from the config's font, color, alignment and line height.
//!
//! The view draws the decoration (background, border, corners) from the
//! core's style like any other view; the field ([`InputState`], a
//! [`Hosted`] item) draws the placeholder while the text is empty, has
//! RichEdit draw the text and selection, and draws the caret RichEdit
//! places, which blinks at the system's rate on a thread timer, not on the
//! frame ticker, so a focused field costs no frames.
//!
//! RichEdit's coordinates are the window's client pixels: its client
//! rectangle is the content box mapped to the window (followed as the field
//! is drawn, pressed, focused or typed in), so the IME it places and the
//! pointer it is sent agree with the screen. A new size is a new extent
//! too: RichEdit wraps its lines again only for that, so keys and presses
//! between a layout and the next frame find the lines where they show.
//! Drawing maps them back to the view's coordinates through the current
//! transform. A multiline field's lines are exactly the line pitch the
//! core measures it with apart (the font's natural one without a line
//! height), never RichEdit's own, which grows with fallback fonts.
//!
//! Every user edit increments the input's edit count and reports
//! `onChangeText` with it (always, as the engine keeps the text); a value
//! from JS based on an older count is stale and dropped, with a selection
//! JS set in its batch, so fast typing is never overwritten. Programmatic changes (JS values) report nothing but
//! the selection. Lengths and offsets JS sees are UTF-16 units, as
//! RichEdit's.
//!
//! While the IME composes, RichEdit keeps the composition in its text;
//! the field reports it with `onCompositionChange` (the text between what
//! was before and after the selection the composition started at) and
//! reports `onChangeText` only for what is committed, when it ends (before
//! the composition's end). A `value` JS sets meanwhile is held and applied
//! when the composition ends, unless the user's commit made it stale.
//!
//! Focus is one field per surface. The window's focus is followed apart
//! from it, as on Linux: an inactive window keeps its focused field (with
//! no caret) and gets it back when activated. The IME is enabled only
//! while an editable, non-secure field has the focus
//! (`ImmAssociateContextEx`), so typing elsewhere never opens a
//! composition with nowhere to go.
//!
//! Return follows the config's `submit()`: a single line submits; a
//! multiline input whose return submits does so on a plain return (or
//! Ctrl+Return), while Shift+Return and Alt+Return still insert a line
//! break. The IME takes the keys it uses while it composes (they come as
//! `VK_PROCESSKEY`), so a return that commits a composition (CJK input
//! methods) submits nothing. Tab moves between fields, never into the text.
//! RichEdit's formatting shortcuts (Ctrl+B, Ctrl+E, ...) are never sent:
//! the text keeps one format, and the app's shortcuts get those keys.
//!
//! Pastes go through the field (`onPaste`, `pasteBehavior`, line breaks of
//! a single line turned into spaces), then into RichEdit as a replacement
//! of the selection that undo takes back.
//!
//! `onKeyPress` reports what typing inserts and deletes, as UIKit does
//! (nothing for pasted text, no Backspace for a selection typed over), and
//! Escape, as on macOS and Linux.
//!
//! Input accessory views (`inputAccessoryViewID`) belong over a software
//! keyboard and have no meaning on the desktop: they are never shown.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::Arc,
};

use nsh_core::{
    Bounds, Color, EventKind, EventPayload, InputConfig, NodeId, PayloadValue, Points,
    SubmitBehavior, TextAlign,
    geometry::{Point, Size},
    tailwind::state,
    text_edit::{clip_chars, key_of, pasted},
};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                ID2D1CommandList,
            },
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT, DWRITE_LINE_METRICS, DWRITE_LINE_SPACING_METHOD_UNIFORM,
                DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_JUSTIFIED, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
                DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteTextFormat, IDWriteTextFormat1,
                IDWriteTextLayout,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::ANSI_CHARSET,
        },
        UI::{
            Controls::RichEdit::{
                CFE_ITALIC, CFM_CHARSET, CFM_COLOR, CFM_FACE, CFM_ITALIC, CFM_LCID, CFM_SIZE,
                CFM_SPACING, CFM_WEIGHT, CHARFORMAT2W, EM_CANREDO, EM_EXSETSEL, EM_GETLANGOPTIONS,
                EM_GETSCROLLPOS, EM_REDO, EM_SETCHARFORMAT, EM_SETEDITSTYLE, EM_SETEDITSTYLEEX,
                EM_SETEVENTMASK, EM_SETLANGOPTIONS, EM_SETSCROLLPOS, EM_SETTEXTMODE,
                EM_SETTYPOGRAPHYOPTIONS, EM_STOPGROUPTYPING, ENM_CHANGE, ENM_ENDCOMPOSITION,
                ENM_SELCHANGE, ENM_STARTCOMPOSITION, IMF_DUALFONT, IMF_IMEALWAYSSENDNOTIFY,
                IMF_SPELLCHECKING, IMF_TKBPREDICTION, PFA_CENTER, PFA_JUSTIFY, PFA_LEFT, PFA_RIGHT,
                PFM_ALIGNMENT, PFM_LINESPACING, PFM_RTLPARA, SCF_ALL, SCF_DEFAULT,
                SES_EX_NOACETATESELECTION, SES_USECTF, TM_MULTICODEPAGE, TM_MULTILEVELUNDO,
                TM_RICHTEXT, TO_ADVANCEDTYPOGRAPHY, TXTBIT_CHARFORMATCHANGE,
                TXTBIT_CLIENTRECTCHANGE, TXTBIT_D2DDWRITE, TXTBIT_DISABLEDRAG, TXTBIT_EXTENTCHANGE,
                TXTBIT_HIDESELECTION, TXTBIT_MAXLENGTHCHANGE, TXTBIT_MULTILINE,
                TXTBIT_PARAFORMATCHANGE, TXTBIT_READONLY, TXTBIT_RICHTEXT, TXTBIT_SCROLLBARCHANGE,
                TXTBIT_USEPASSWORD, TXTBIT_WORDWRAP,
            },
            Input::{
                Ime::{
                    CPS_CANCEL, CPS_COMPLETE, HIMC, IACE_DEFAULT, ISC_SHOWUICOMPOSITIONWINDOW,
                    ImmAssociateContextEx, ImmGetContext, ImmNotifyIME, ImmReleaseContext,
                    NI_COMPOSITIONSTR, NOTIFY_IME_INDEX,
                },
                KeyboardAndMouse::{
                    GetKeyboardState, MAPVK_VK_TO_VSC, MapVirtualKeyW, SetKeyboardState, VK_BACK,
                    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT,
                    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
                },
            },
            WindowsAndMessaging::{
                DefWindowProcW, GetCaretBlinkTime, KillTimer, SetTimer, WM_CHAR, WM_CLEAR, WM_COPY,
                WM_CUT, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
                WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MOUSEMOVE, WS_VSCROLL,
            },
        },
    },
    core::{HSTRING, Interface},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{
    input::{KeyEvent, Modifiers, PointerKind},
    render::{DrawCx, rect_f},
    richedit::{self, Editor, Props},
    surface::Surface,
    view::{Hosted, ItemPointer, NshView, WeakView},
};

/// `EM_SETSEL`.
const EM_SETSEL: u32 = 0x00B1;
/// `EM_CANUNDO`.
const EM_CANUNDO: u32 = 0x00C6;
/// `EM_UNDO`.
const EM_UNDO: u32 = 0x00C7;
/// `EM_REPLACESEL`.
const EM_REPLACESEL: u32 = 0x00C2;
/// `ES_AUTOVSCROLL`, `ES_AUTOHSCROLL`: how RichEdit scrolls its text.
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_AUTOHSCROLL: u32 = 0x0080;
/// `MK_LBUTTON`, `MK_SHIFT`, `MK_CONTROL`.
const MK_LBUTTON: usize = 0x0001;
const MK_SHIFT: usize = 0x0004;
const MK_CONTROL: usize = 0x0008;

/// The text input `view` holds now (`None`: it is no input).
#[cfg(any(feature = "dev", test))]
pub(crate) fn current_text(view: &crate::view::NshView) -> Option<String> {
    let input = view.state().input.clone()?;
    Some(input.text())
}

/// Inputs that invalidate a cached RichEdit command-list recording.
///
/// Maintenance invariant: `tx_invalidate_rect` and `tx_view_change` skip
/// setting `visual_dirty` while `host.drawing` is true so self-invalidations
/// fired during `TxDrawD2D` do not defeat the cache. Any new in-draw RichEdit
/// state mutation must therefore either be represented in `DrawnKey` or
/// explicitly call `Editor::mark_visual_dirty()`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DrawnKey {
    gfx_gen: u64,
    font_gen: u64,
    params_gen: u64,
    /// Pointer identity of the monitor's DirectWrite `IDWriteRenderingParams`
    /// so moving a window across equal-DPI monitors with different ClearType
    /// calibration re-records with the destination monitor's parameters.
    text_params_ptr: usize,
    scale_bits: u32,
    size_px: (i32, i32),
    inset_y_px: i32,
    use_gdi: bool,
    secure: bool,
    /// Tracked while focused so an outer scroll re-runs RichEdit at the new
    /// client origin and keeps caret / IME positions exact.
    focused_origin: Option<(i32, i32)>,
}

/// A cached RichEdit recording and the key it was recorded for.
struct CachedDrawn {
    key: DrawnKey,
    list: ID2D1CommandList,
}

#[derive(Clone, Copy)]
enum NativeLine {
    Fresh(richedit::LineMetrics),
    Stale(Option<richedit::LineMetrics>),
}

impl NativeLine {
    fn last(self) -> Option<richedit::LineMetrics> {
        match self {
            Self::Fresh(line) => Some(line),
            Self::Stale(last) => last,
        }
    }
}

/// The native side of an input view ([`crate::view::ViewState::input`]),
/// and the RichEdit control it hosts.
/// Cached UTF-16 text for UI Automation (`ITextProvider` / `ITextRangeProvider`).
#[derive(Default)]
enum AccessibleUtf16Cache {
    #[default]
    Empty,
    /// Cached from an editor keyboard sink's `Arc<str>` document.
    Editor { utf8: Arc<str>, utf16: Arc<[u16]> },
    /// Cached from RichEdit's own text at `Editor::text_revision()`.
    Plain { revision: u64, utf16: Arc<[u16]> },
}

pub(crate) struct InputState {
    /// The surface's key ([`Surface::by_key`]): `focus()` and `blur()`
    /// come with the view only.
    surface: u64,
    /// The input view's node (`EngineControl::input_scroll`).
    id: NodeId,
    /// Weak references back to the view and self, used when recreating
    /// RichEdit to switch between DirectWrite and GDI custom-font rendering.
    view: WeakView,
    me: std::rc::Weak<InputState>,
    /// The control (`None` when RichEdit could not be made).
    editor: RefCell<Option<Editor>>,
    /// True while RichEdit runs in GDI mode (`TXTBIT_D2DDWRITE` cleared) so it
    /// can render an app-registered memory font loaded via `AddFontMemResourceEx`.
    use_gdi: Cell<bool>,
    /// A deferred D2D↔GDI backend switch requested while an IME composition was
    /// active, applied once composition ends even if `font_generation` did not change.
    pending_gdi: Cell<Option<bool>>,
    config: RefCell<InputConfig>,
    /// A configuration was applied (auto focus happens on the first).
    configured: Cell<bool>,
    #[cfg(feature = "terminal")]
    terminal_replaced: RefCell<Option<String>>,
    /// Content box; the whole view until the core sends one.
    content: Cell<Option<Bounds<Points>>>,
    /// The size the field was hosted (and last drawn) at.
    size: Cell<(f32, f32)>,
    /// The content box's top left in the window's client pixels, the
    /// client-to-window transform for zoomed/transformed views, and the scale
    /// the formats were made at.
    origin: Cell<(i32, i32)>,
    client_transform: Cell<richedit::ClientTransform>,
    scale: Cell<f32>,
    /// User edits reported to the engine.
    count: Cell<u32>,
    /// The text as last reported to the engine (or set by it).
    reported_text: RefCell<String>,
    /// Selection as last reported (UTF-16).
    reported: Cell<(u32, u32)>,
    /// The caret as last reported, in the view.
    reported_caret: Cell<Bounds<Points>>,
    /// While the IME composes: the UTF-16 lengths of the text before and
    /// after the composition.
    composing: Cell<Option<(u32, u32)>>,
    /// The composition as last reported (`onCompositionChange`): its text
    /// while one is in progress.
    composed: RefCell<Option<String>>,
    /// A value from JS (text, count) that arrived while the IME composed,
    /// applied when the composition ends: replacing the text under a
    /// composition would drop it without the IME knowing.
    pending: RefCell<Option<(String, u32)>>,
    /// Changes RichEdit reports are the field's own (a JS value).
    programmatic: Cell<bool>,
    /// The animated text color, if a native animation sets one.
    anim_color: Cell<Option<Color>>,
    /// The window's background as the last full frame drew it, which a
    /// translucent selection color is blended over where no view behind
    /// the field has an opaque background ([`backdrop`]).
    window_background: Cell<Option<Color>>,
    /// It has the surface's focus.
    focused: Cell<bool>,
    /// The surface's window is active (the caret shows).
    active: Cell<bool>,
    /// The blinking caret's phase.
    caret_on: Cell<bool>,
    /// The scroll of several lines as last reported to a bar of the app's
    /// (`InputConfig::report_scroll`): offset, text height, width, viewport
    /// height. `None` until reported (again).
    reported_scroll: Cell<Option<(f32, f32, f32, f32)>>,
    /// A press is selecting.
    dragging: Cell<bool>,
    /// The press that focused the field selects all its text when it ends
    /// (`selectTextOnFocus`), unless it made a selection itself.
    select_on_up: Cell<bool>,
    /// The text's format (the placeholder's and the line's height), made
    /// from the config's font at the recorded custom-font generation.
    format: RefCell<Option<(u64, IDWriteTextFormat)>>,
    font_line: Cell<Option<(u64, DWRITE_LINE_METRICS)>>,
    native_line: Cell<NativeLine>,
    /// The custom-font generation last applied to RichEdit's character format.
    font_generation: Cell<u64>,
    /// The `LCID` last published to the current RichEdit editor (`None` when
    /// none was set or the editor was just created/recreated).
    applied_lcid: Cell<Option<u32>>,
    /// Committed UTF-16 range waiting for `set_range_lcid` until no IME
    /// composition is active (e.g. a commit coalesced with the next composition).
    pending_inserted: Cell<Option<(u32, u32)>>,
    /// The runs last given a fallback face (`crate::text::fallback_faces`):
    /// characters the field's font has no glyph for (#6452).
    fallback_faces: RefCell<Vec<(u32, u32, String)>>,
    /// The UTF-16 length of the text `fallback_faces` was applied to.
    fallback_len: Cell<u32>,
    /// The placeholder, laid out, with its measured height (points).
    placeholder: RefCell<Option<(IDWriteTextLayout, f32)>>,
    /// What RichEdit drew last (in the content box's points), reused across
    /// unchanged frames and shown again when it cannot draw.
    drawn: RefCell<Option<CachedDrawn>>,
    /// Cached UTF-16 units for UI Automation range queries.
    accessible_utf16: RefCell<AccessibleUtf16Cache>,
    /// Bounded retry count when `record()` fails outside an IME composition.
    record_retries: Cell<u8>,
    /// A composition the test agent opened (`app.compose`), with no IME
    /// behind it: what would ask the IME to finish or drop it ends it here.
    #[cfg(feature = "dev")]
    test_composing: Cell<bool>,
    /// Number of times `record()` re-recorded RichEdit into a command list.
    #[cfg(test)]
    record_count: Cell<u32>,
}

/// Creates and configures a windowless RichEdit control with `bits`.
fn make_editor(
    hwnd: HWND,
    id: NodeId,
    view: WeakView,
    weak: std::rc::Weak<InputState>,
    bits: u32,
) -> Option<Editor> {
    let redraw = {
        let view = view.clone();
        move || {
            if let Some(view) = view.upgrade() {
                view.changed();
            }
        }
    };
    let after_timer = move || {
        if let (Some(view), Some(input)) = (view.upgrade(), weak.upgrade())
            && let Some(surface) = Surface::by_key(input.surface)
        {
            process(&surface, &view, &input);
        }
    };
    let editor = Editor::new(
        hwnd,
        Props {
            bits,
            ..Props::default()
        },
        Box::new(redraw),
        Box::new(after_timer),
    );
    if let Some(e) = &editor {
        // The text mode (only while empty), the notifications the
        // field follows, DirectWrite's shaping.
        e.send(EM_SETTEXTMODE, TEXT_MODE as usize, 0);
        let mask = ENM_CHANGE | ENM_SELCHANGE | ENM_STARTCOMPOSITION | ENM_ENDCOMPOSITION;
        e.send(EM_SETEVENTMASK, 0, mask as isize);
        // Text Services Framework input: dictation, the emoji
        // panel, the touch keyboard, reconversion, spelling.
        e.send(EM_SETEDITSTYLE, SES_USECTF as usize, SES_USECTF as isize);
        // Without `IMF_IMEALWAYSSENDNOTIFY`, RichEdit suppresses `EN_CHANGE`
        // and `EN_SELCHANGE` while an IME composes undetermined text, leaving
        // `onCompositionChange` (and a rich editor's inline preedit) empty
        // until commit. Clear `IMF_DUALFONT` (while keeping `IMF_AUTOFONT`
        // so CJK fallback still binds its charset) so RichEdit does not split
        // typed ASCII digits and letters into a separate Latin face/size.
        let (lang, _) = e.send(EM_GETLANGOPTIONS, 0, 0);
        e.send(
            EM_SETLANGOPTIONS,
            0,
            ((lang.0 as u32 | IMF_IMEALWAYSSENDNOTIFY) & !IMF_DUALFONT) as isize,
        );
        e.send(
            EM_SETTYPOGRAPHYOPTIONS,
            TO_ADVANCEDTYPOGRAPHY as usize,
            TO_ADVANCEDTYPOGRAPHY as isize,
        );
        e.take_notes();
    } else {
        log::error!("no RichEdit for input {id}");
    }
    editor
}

impl InputState {
    fn new(surface: &Surface, view: &NshView) -> Rc<Self> {
        Rc::new_cyclic(|weak: &std::rc::Weak<InputState>| {
            let weak_view = view.downgrade();
            let editor = make_editor(
                surface.display_hwnd(),
                view.id(),
                weak_view.clone(),
                weak.clone(),
                base_bits(&InputConfig::default()),
            );
            InputState {
                surface: surface.key(),
                id: view.id(),
                view: weak_view,
                me: weak.clone(),
                editor: RefCell::new(editor),
                use_gdi: Cell::new(false),
                pending_gdi: Cell::new(None),
                config: RefCell::default(),
                configured: Cell::new(false),
                #[cfg(feature = "terminal")]
                terminal_replaced: RefCell::new(None),
                content: Cell::new(None),
                size: Cell::new((0.0, 0.0)),
                origin: Cell::new((0, 0)),
                client_transform: Cell::new(richedit::ClientTransform::Identity),
                scale: Cell::new(0.0),
                count: Cell::new(0),
                reported_text: RefCell::default(),
                reported: Cell::new((0, 0)),
                reported_caret: Cell::new(Bounds::default()),
                composing: Cell::new(None),
                composed: RefCell::new(None),
                pending: RefCell::new(None),
                programmatic: Cell::new(false),
                anim_color: Cell::new(None),
                window_background: Cell::new(None),
                focused: Cell::new(false),
                active: Cell::new(true),
                caret_on: Cell::new(true),
                reported_scroll: Cell::new(None),
                dragging: Cell::new(false),
                select_on_up: Cell::new(false),
                format: RefCell::new(None),
                font_line: Cell::new(None),
                native_line: Cell::new(NativeLine::Stale(None)),
                font_generation: Cell::new(crate::text::font_generation()),
                applied_lcid: Cell::new(None),
                pending_inserted: Cell::new(None),
                fallback_faces: RefCell::new(Vec::new()),
                fallback_len: Cell::new(0),
                placeholder: RefCell::new(None),
                drawn: RefCell::new(None),
                accessible_utf16: RefCell::new(AccessibleUtf16Cache::Empty),
                record_retries: Cell::new(0),
                #[cfg(feature = "dev")]
                test_composing: Cell::new(false),
                #[cfg(test)]
                record_count: Cell::new(0),
            }
        })
    }

    pub(crate) fn editable(&self) -> bool {
        self.config.borrow().editable
    }

    fn multiline(&self) -> bool {
        self.config.borrow().multiline
    }

    fn with_editor<R>(&self, f: impl FnOnce(&Editor) -> R) -> Option<R> {
        let editor = self.editor.borrow();
        editor.as_ref().map(f)
    }

    /// True while either `InputState` has processed an active IME composition
    /// or the RichEdit host has synchronously observed one (`EN_STARTCOMPOSITION`
    /// or `WM_IME_STARTCOMPOSITION`) not yet delivered to `process()`.
    fn is_composing(&self) -> bool {
        self.composing.get().is_some() || self.with_editor(Editor::is_composing).unwrap_or(false)
    }

    /// True while migrating to a replacement RichEdit control must wait: either
    /// a composition is active or the live source editor still holds
    /// undelivered edit/composition notes that `process()` has not yet reported
    /// (preventing a pre-timer paint from dropping a committed `ChangeText`).
    fn migration_blocked(&self) -> bool {
        self.is_composing()
            || self
                .with_editor(Editor::has_pending_edit_notes)
                .unwrap_or(false)
    }

    /// Sends RichEdit a message (nothing without a control).
    fn send(&self, msg: u32, wparam: usize, lparam: isize) -> (LRESULT, bool) {
        self.with_editor(|e| e.send(msg, wparam, lparam))
            .unwrap_or((LRESULT(0), false))
    }

    /// The text, its line breaks `\n`, in UTF-16 units.
    fn units(&self) -> Vec<u16> {
        let Some(mut units) = self.with_editor(Editor::text_units) else {
            return Vec::new();
        };
        // RichEdit ends paragraphs with `\r`, one unit as `\n` is.
        for u in &mut units {
            if *u == u16::from(b'\r') {
                *u = u16::from(b'\n');
            }
        }
        units
    }

    fn text(&self) -> String {
        String::from_utf16_lossy(&self.units())
    }

    /// The text outside any composition in progress (all of it when none).
    fn committed_text(&self) -> String {
        let units = self.units();
        let Some((before, after)) = self.composing.get() else {
            return String::from_utf16_lossy(&units);
        };
        let Some(end) = units.len().checked_sub(after as usize) else {
            return String::from_utf16_lossy(&units);
        };
        let start = (before as usize).min(end);
        let mut committed = Vec::with_capacity(start + (units.len() - end));
        committed.extend_from_slice(&units[..start]);
        committed.extend_from_slice(&units[end..]);
        String::from_utf16_lossy(&committed)
    }

    fn selection(&self) -> (u32, u32) {
        self.with_editor(Editor::selection).unwrap_or((0, 0))
    }

    fn select_all(&self) {
        self.with_editor(Editor::select_all);
    }

    /// What of `text` may replace the selection: cut to what `maxLength`
    /// (characters, Unicode scalar values) leaves room for.
    fn fit<'a>(&self, text: &'a str) -> &'a str {
        let Some(max) = self.config.borrow().max_length else {
            return text;
        };
        let units = self.units();
        let (a, b) = self.selection();
        let start = (a.min(b) as usize).min(units.len());
        let end = (a.max(b) as usize).min(units.len());
        let kept = char_count(&units[..start]) + char_count(&units[end..]);
        clip_chars(text, (max as usize).saturating_sub(kept))
    }

    /// RichEdit's limit (`TxGetMaxLength`) for `maxLength`. RichEdit counts
    /// UTF-16 units, `maxLength` characters: the limit is the units the
    /// text has plus one per character of room left, set again after each
    /// edit, so what RichEdit inserts by itself (an input method's
    /// composition and commit, the emoji panel, a drop) stays within
    /// `maxLength` characters. A character of one unit leaves the limit as
    /// it was; one of two (an emoji) raises it by one, though RichEdit
    /// takes such a character by itself only while two characters of room
    /// are left. The field's own insertions (typing, pastes, `insertText`)
    /// cut their text by characters first ([`InputState::fit`]) and lift
    /// the limit ([`uncut`]), so they fill the room exactly.
    fn limit(&self) -> u32 {
        let Some(max) = self.config.borrow().max_length else {
            return i32::MAX as u32;
        };
        let units = self.units();
        let room = (max as usize).saturating_sub(char_count(&units));
        (units.len() + room).min(i32::MAX as usize) as u32
    }

    fn set_limit(&self, units: u32) {
        self.with_editor(|e| {
            if e.props().max_length != units {
                e.update(|p| p.max_length = units, TXTBIT_MAXLENGTHCHANGE);
            }
        });
    }

    /// Sets RichEdit's limit for the text it holds now
    /// ([`InputState::limit`]).
    fn follow_limit(&self) {
        if self.config.borrow().max_length.is_some() {
            self.set_limit(self.limit());
        }
    }

    /// The text being composed, while there is any.
    fn composed_text(&self) -> Option<String> {
        let (before, after) = self.composing.get()?;
        let units = self.units();
        let end = units.len().checked_sub(after as usize)?;
        let start = (before as usize).min(end);
        let text = String::from_utf16_lossy(&units[start..end]);
        (!text.is_empty()).then_some(text)
    }

    fn set_size(&self, size: (f32, f32)) {
        if self.size.replace(size) != size {
            self.placeholder.borrow_mut().take();
            self.invalidate_native_line();
        }
    }

    fn invalidate_native_line(&self) {
        self.native_line
            .set(NativeLine::Stale(self.native_line.get().last()));
    }

    /// Several lines too narrow for a character: the rich editor's sink, a
    /// point wide at its caret, which takes the typing and the input
    /// methods of an editor that draws its own text. Wrapped, RichEdit
    /// puts every character on a line of its own there, and input methods
    /// open their candidates by what they compose, which would go down a
    /// line with every character typed. Such a field keeps its text
    /// unwrapped and its caret at its left edge
    /// ([`InputState::keep_left`]).
    fn narrow(&self) -> bool {
        let width = self.size.get().0;
        let config = self.config.borrow();
        config.multiline && width > 0.0 && width < config.style.font_size.0
    }

    /// The property bits: the config's, unwrapped while the field is
    /// narrow, and without `TXTBIT_D2DDWRITE` while rendering a GDI-loaded
    /// custom memory font.
    fn bits(&self) -> u32 {
        let mut bits = base_bits(&self.config.borrow());
        if self.narrow() {
            bits &= !TXTBIT_WORDWRAP;
        }
        if self.use_gdi.get() {
            bits &= !TXTBIT_D2DDWRITE;
        }
        bits
    }

    /// A narrow field scrolls the start of what an input method composes,
    /// else the caret, to its left edge, which is where the field is: a
    /// composition starts there and runs on along the line, as in a field
    /// of any width, whatever the input method places its candidates by
    /// (the composition's start, its box or the caret). RichEdit scrolls
    /// several lines sideways only when told to (no `ES_AUTOHSCROLL`), so
    /// the composition stays put as it grows; it keeps the caret's line in
    /// view itself.
    fn keep_left(&self) {
        if !self.narrow() {
            return;
        }
        let at = match self.composing.get() {
            Some((before, _)) => before,
            None => self.selection().1,
        };
        self.with_editor(|e| e.scroll_to_left_edge(at));
    }

    fn keep_left_on(&self, e: &Editor) {
        if !self.narrow() {
            return;
        }
        let at = match self.composing.get() {
            Some((before, _)) => before,
            None => e.selection().1,
        };
        e.scroll_to_left_edge(at);
    }

    /// The text format of the config's font.
    fn format(&self) -> Option<IDWriteTextFormat> {
        let generation = crate::text::font_generation();
        if let Some((saved, f)) = &*self.format.borrow()
            && *saved == generation
        {
            return Some(f.clone());
        }
        let config = self.config.borrow();
        let s = &config.style;
        let resolved = crate::text::resolve_family(
            s.font_family.map(|f| f.name()).as_deref(),
            s.font_weight,
            s.italic,
        );
        let locale_name = config
            .locale
            .map(|locale| HSTRING::from(locale.as_str()))
            .unwrap_or_default();
        // SAFETY: COM calls with valid strings and live objects.
        let format = unsafe {
            crate::gfx::dwrite()
                .CreateTextFormat(
                    &resolved.name,
                    resolved.collection.as_ref(),
                    DWRITE_FONT_WEIGHT(s.font_weight as i32),
                    if s.italic {
                        DWRITE_FONT_STYLE_ITALIC
                    } else {
                        DWRITE_FONT_STYLE_NORMAL
                    },
                    DWRITE_FONT_STRETCH_NORMAL,
                    s.font_size.0.max(1.0),
                    &locale_name,
                )
                .ok()?
        };
        if let Some(fallback) = &resolved.fallback
            && let Ok(format1) = format.cast::<IDWriteTextFormat1>()
        {
            // SAFETY: COM call on the new format with a live fallback object.
            let _ = unsafe { format1.SetFontFallback(fallback) };
        }
        if config.multiline && s.line_height.0 > 0.0 {
            // SAFETY: a COM call on the new format.
            let _ = unsafe {
                format.SetLineSpacing(
                    DWRITE_LINE_SPACING_METHOD_UNIFORM,
                    s.line_height.0,
                    s.line_height.0 * 0.8,
                )
            };
        }
        *self.format.borrow_mut() = Some((generation, format.clone()));
        Some(format)
    }

    /// A layout of `text` in the field's width.
    fn make_layout(
        &self,
        text: &[u16],
        align: DWRITE_TEXT_ALIGNMENT,
        multiline: bool,
    ) -> Option<IDWriteTextLayout> {
        let format = self.format()?;
        let width = self.size.get().0.max(1.0);
        // SAFETY: COM calls on the new layout.
        unsafe {
            let layout = crate::gfx::dwrite()
                .CreateTextLayout(text, &format, if multiline { width } else { 1.0e6 }, 1.0e6)
                .ok()?;
            let _ = layout.SetWordWrapping(if multiline {
                DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let _ = layout.SetTextAlignment(align);
            Some(layout)
        }
    }

    fn font_line(&self) -> DWRITE_LINE_METRICS {
        let generation = crate::text::font_generation();
        if let Some((saved, line)) = self.font_line.get()
            && saved == generation
        {
            return line;
        }
        let mut line = DWRITE_LINE_METRICS::default();
        let mut count = 0;
        if let Some(layout) = self.make_layout(&[], DWRITE_TEXT_ALIGNMENT_LEADING, false) {
            // SAFETY: the layout is live and the slice and line count are valid out parameters.
            if let Err(err) =
                unsafe { layout.GetLineMetrics(Some(std::slice::from_mut(&mut line)), &mut count) }
            {
                log::warn!("could not measure the input font line: {err}");
            }
        }
        if count == 0 {
            let size = self.config.borrow().style.font_size.0;
            line.height = size * 1.3;
            line.baseline = size;
        }
        self.font_line.set(Some((generation, line)));
        line
    }

    /// The placeholder, laid out (trimmed with an ellipsis on one line),
    /// paired with its measured height (points).
    fn placeholder_layout(&self) -> Option<(IDWriteTextLayout, f32)> {
        if let Some((l, h)) = &*self.placeholder.borrow() {
            return Some((l.clone(), *h));
        }
        let (text, align, multiline, style) = {
            let c = self.config.borrow();
            if c.placeholder.is_empty() {
                return None;
            }
            let text: Vec<u16> = c.placeholder.encode_utf16().collect();
            (text, dwrite_align(&c), c.multiline, c.style)
        };
        let layout = self.make_layout(&text, align, multiline)?;
        crate::text::apply_placeholder_typography(&layout, &style, text.len() as u32);
        let family = style.font_family.map(|f| f.name());
        crate::text::apply_variation_selectors_for_family(
            &layout,
            &text,
            family.as_deref(),
            style.font_weight,
            style.italic,
        );
        if !multiline {
            let width = self.size.get().0.max(1.0);
            // SAFETY: COM calls on the new layout.
            unsafe {
                let _ = layout.SetMaxWidth(width);
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                if let Ok(sign) = crate::gfx::dwrite().CreateEllipsisTrimmingSign(&layout) {
                    let _ = layout.SetTrimming(&trimming, &sign);
                }
            }
        }
        let height = metrics(&layout).height;
        *self.placeholder.borrow_mut() = Some((layout.clone(), height));
        Some((layout, height))
    }

    /// A multiline field's vertical scroll in pixels: where it is and the
    /// farthest it goes (the last line at the content box's bottom).
    /// Clamp the wheel to the text's height rather than scrolling past its end.
    fn text_scroll(&self) -> Option<(i32, i32)> {
        self.with_editor(|e| {
            let mut at = windows::Win32::Foundation::POINT::default();
            e.send(EM_GETSCROLLPOS, 0, &mut at as *mut _ as isize);
            (at.y, e.scroll_limit())
        })
    }

    /// RichEdit's client rectangle: the content box in the window's client
    /// pixels (one line centered).
    fn client(&self) -> RECT {
        let (ox, oy) = self.origin.get();
        let s = self.scale.get().max(0.01);
        let (w, h) = self.size.get();
        let height = (h * s).round() as i32;
        let (top, extent) = if self.multiline() {
            (oy, height)
        } else {
            let font = self.font_line();
            let center = (h - font.height) / 2.0;
            let top = oy + (center * s).round() as i32;
            if let Some(native) = self.native_line.get().last() {
                // RichEdit may enlarge the line ascent after a password mode change.
                // Align the actual baseline to the same centered font box as the placeholder.
                let baseline = (font.baseline * s).round() as i32;
                (top + baseline - native.ascent, height.max(native.height))
            } else {
                (top, height)
            }
        };
        RECT {
            left: ox,
            top,
            right: ox + (w * s).round() as i32,
            bottom: top + extent,
        }
    }

    fn geometry_of_scales(
        surface: &Surface,
        view: &NshView,
        content: Bounds<Points>,
        client_scale: f32,
        window_scale: f32,
    ) -> ((i32, i32), richedit::ClientTransform) {
        let client_scale = if client_scale.is_finite() {
            client_scale.max(0.01)
        } else {
            1.0
        };
        let window_scale = if window_scale.is_finite() {
            window_scale.max(0.01)
        } else {
            1.0
        };
        let content_to_window = view.to_window().map(|m| {
            let m = if let Some(at) = surface.portal.get().and_then(|portal| portal.placement()) {
                let t = at.matrix;
                let mut outer = crate::geom::Mat4::new();
                outer.m[0][0] = t.M11;
                outer.m[0][1] = t.M12;
                outer.m[1][0] = t.M21;
                outer.m[1][1] = t.M22;
                outer.m[3][0] = t.M31 / window_scale;
                outer.m[3][1] = t.M32 / window_scale;
                m.then(&outer)
            } else {
                m
            };
            crate::geom::Mat4::new()
                .translate(content.origin.x.0, content.origin.y.0)
                .then(&m)
        });
        let origin = content_to_window
            .and_then(|m| m.map(0.0, 0.0))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map_or((0, 0), |(x, y)| {
                (
                    (x * window_scale).round() as i32,
                    (y * window_scale).round() as i32,
                )
            });
        let transform = richedit::ClientTransform::from_matrix_scales(
            content_to_window,
            origin,
            client_scale,
            window_scale,
        );
        (origin, transform)
    }

    /// Moves RichEdit's client rectangle to where the content box of
    /// `view` is in the window now (it moves with scrolling, zoom, and layout).
    fn follow(&self, view: &NshView) {
        let Some(surface) = Surface::by_key(self.surface) else {
            return;
        };
        let shown = crate::app_window::hwnd_showing(&surface, view);
        let s = if shown.is_invalid() {
            surface.scale()
        } else {
            crate::window::dpi(shown) as f32 / 96.0
        };
        let content = content_rect(view, self);
        let (origin, transform) = Self::geometry_of_scales(&surface, view, content, s, s);
        self.set_size((content.size.width.0, content.size.height.0));
        let scale_changed = self.scale.replace(s) != s;
        self.origin.set(origin);
        self.client_transform.set(transform);
        self.with_editor(|e| e.show_in(shown));
        if scale_changed {
            self.apply_formats();
        }
        self.with_editor(|e| {
            let _drawing = e.drawing();
            self.update_client_on(e);
        });
    }

    /// Tells RichEdit its client rectangle and transform if either changed, and
    /// whether the text wraps, which changes as the field becomes narrow or
    /// stops being narrow.
    fn update_client_on(&self, e: &Editor) {
        let transform_changed = e.set_client_transform(self.client_transform.get());
        let bits = self.bits();
        let bits_changed = e.props().bits != bits;
        if bits_changed {
            e.update(|p| p.bits = bits, 0);
            self.invalidate_native_line();
        }
        let (w, h) = self.size.get();
        // RichEdit cannot safely measure a line while its IME owns the edit.
        if matches!(self.native_line.get(), NativeLine::Stale(_))
            && !self.multiline()
            && self.composing.get().is_none()
            && !e.is_composing()
        {
            let s = self.scale.get().max(0.01);
            let (width, height) = ((w * s).round() as i32, (h * s).round() as i32);
            if width > 0 && height > 0 {
                match e.line_metrics(width, height) {
                    Ok(line) if line.height > 0 => self.native_line.set(NativeLine::Fresh(line)),
                    Ok(_) => {}
                    Err(err) => log::warn!("could not measure the RichEdit line: {err}"),
                }
            }
        }
        let client = self.client();
        let old = e.props().client;
        if old != client {
            // A new size is a new extent too: RichEdit lays its lines out
            // again only for that, never for a client rectangle that only
            // changed (its lines kept the width they were first laid out
            // at until it next drew).
            let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
            let resized = if size(old) != size(client) {
                TXTBIT_EXTENTCHANGE
            } else {
                0
            };
            if old != RECT::default() {
                e.shift_caret(client.left - old.left, client.top - old.top);
            }
            e.update(|p| p.client = client, TXTBIT_CLIENTRECTCHANGE | resized);
        } else if transform_changed {
            // The client rectangle stayed put (e.g. a zoom around the field's
            // origin), but client-to-screen mapping changed for TSF/IME.
            e.update(|_| {}, TXTBIT_CLIENTRECTCHANGE);
        }
        if bits_changed {
            self.keep_left_on(e);
        }
    }

    /// Switches RichEdit between DirectWrite (`TXTBIT_D2DDWRITE`) and GDI
    /// (`TxDraw`) when the resolved font changes between system fonts and
    /// app-registered custom fonts. RichEdit commits to its rendering backend
    /// at `CreateTextServices` time, so changing the mode recreates the
    /// control while preserving its text, selection, scroll position and focus.
    /// Defers while an IME composition is active (either processed or observed
    /// synchronously by the RichEdit host) so preedit state is never discarded
    /// mid-composition, and populates both text and selection on the replacement
    /// before swapping `self.editor` so any read/write error keeps the previous
    /// editor intact and preserves `pending_gdi` for retry at the next safe point.
    fn ensure_editor_mode(&self, use_gdi: bool) {
        if self.use_gdi.get() == use_gdi {
            self.pending_gdi.set(None);
            return;
        }
        self.pending_gdi.set(Some(use_gdi));
        if self.migration_blocked() {
            return;
        }
        let Some(surface) = Surface::by_key(self.surface) else {
            return;
        };
        let state = self.with_editor(|e| {
            let units = e.try_text_units()?;
            let sel = e.try_selection(units.len())?;
            let mut scroll = windows::Win32::Foundation::POINT::default();
            e.send(EM_GETSCROLLPOS, 0, &mut scroll as *mut _ as isize);
            Some((units, sel, scroll))
        });
        let Some(state) = state else {
            self.use_gdi.set(use_gdi);
            self.pending_gdi.set(None);
            return;
        };
        let Some((mut units, sel, scroll_pos)) = state else {
            // `TxGetText` or `EM_EXGETSEL` failed: keep the live editor intact
            // and leave `pending_gdi` set so the next safe point retries.
            return;
        };
        for u in &mut units {
            if *u == u16::from(b'\r') {
                *u = u16::from(b'\n');
            }
        }
        let text = String::from_utf16_lossy(&units);
        let shown_in = self.view.upgrade().map_or(surface.display_hwnd(), |v| {
            crate::app_window::hwnd_showing(&surface, &v)
        });
        let mut bits = base_bits(&self.config.borrow());
        if self.narrow() {
            bits &= !TXTBIT_WORDWRAP;
        }
        if use_gdi {
            bits &= !TXTBIT_D2DDWRITE;
        }
        let Some(new_editor) = make_editor(
            surface.display_hwnd(),
            self.id,
            self.view.clone(),
            self.me.clone(),
            bits,
        ) else {
            return;
        };
        new_editor.show_in(shown_in);
        new_editor.set_client_transform(self.client_transform.get());
        {
            // Suppress invalidation / timer scheduling while populating the
            // candidate replacement so a failed migration during `draw()` never
            // triggers an unbounded repaint spin.
            let _drawing = new_editor.drawing();
            if !text.is_empty() {
                self.programmatic.set(true);
                let ok = new_editor.try_set_text(&text);
                self.programmatic.set(false);
                if !ok {
                    return;
                }
            }
            if !new_editor.try_set_selection(sel.0, sel.1) {
                return;
            }
            if scroll_pos.x != 0 || scroll_pos.y != 0 {
                let mut pt = scroll_pos;
                new_editor.send(EM_SETSCROLLPOS, 0, &mut pt as *mut _ as isize);
            }
            if self.focused.get() && self.active.get() {
                new_editor.set_focus(true);
            }
            new_editor.take_notes();
        }
        self.use_gdi.set(use_gdi);
        self.pending_gdi.set(None);
        self.applied_lcid.set(None);
        self.pending_inserted.set(None);
        self.composing.set(None);
        self.record_retries.set(0);
        self.drawn.borrow_mut().take();
        *self.accessible_utf16.borrow_mut() = AccessibleUtf16Cache::Empty;
        // Swap only after the replacement is fully populated so any failure
        // above keeps the previous editor, its text, and its selection intact.
        *self.editor.borrow_mut() = Some(new_editor);
    }

    fn resolve_font(&self) -> (u64, crate::text::ResolvedFamily) {
        let generation = crate::text::font_generation();
        let config = self.config.borrow();
        let style = &config.style;
        let resolved = crate::text::resolve_family(
            style.font_family.map(|f| f.name()).as_deref(),
            style.font_weight,
            style.italic,
        );
        (generation, resolved)
    }

    /// Makes RichEdit's formats and properties from the config at the
    /// current scale.
    fn apply_formats(&self) {
        let (generation, resolved) = self.resolve_font();
        self.ensure_editor_mode(resolved.gdi_custom);
        self.with_editor(|e| self.apply_formats_to(e, &resolved, generation));
        // The default format may have reset every run's face.
        self.fallback_faces.borrow_mut().clear();
        self.apply_fallback_faces_with(&resolved);
    }

    /// Gives the characters the field's font has no glyph for the font
    /// DirectWrite falls back to, as Text draws them: RichEdit keeps one
    /// face, and a Japanese face first showed boxes for Simplified Chinese
    /// (#6452). Not while composing: the IME owns those runs.
    fn apply_fallback_faces(&self) {
        let ascii = self.text().bytes().all(|b| b < 0x80);
        if ascii && self.fallback_faces.borrow().is_empty() {
            return;
        }
        let (_, resolved) = self.resolve_font();
        self.apply_fallback_faces_with(&resolved);
    }

    fn apply_fallback_faces_with(&self, resolved: &crate::text::ResolvedFamily) {
        if self.is_composing() || self.editor.borrow().is_none() {
            return;
        }
        let text: Vec<u16> = self.text().encode_utf16().collect();
        let runs = {
            let config = self.config.borrow();
            let locale = config
                .locale
                .map(|l| l.as_str().to_owned())
                .unwrap_or_default();
            crate::text::fallback_faces(
                &text,
                resolved,
                config.style.font_weight,
                config.style.italic,
                &locale,
            )
        };
        let len = text.len() as u32;
        let mut applied = self.fallback_faces.borrow_mut();
        // Same runs over a longer or shorter text still need the reset:
        // a character typed after a fallback run takes that run's face.
        let same_len = self.fallback_len.replace(len) == len;
        if *applied == runs && same_len {
            return;
        }
        self.with_editor(|e| {
            // Typed text takes the face before it: start from the field's.
            if !applied.is_empty() {
                e.set_range_face(0, len, &resolved.gdi_name, true);
            }
            for (start, n, face) in &runs {
                e.set_range_face(*start, start + n, face, false);
            }
        });
        *applied = runs;
    }

    fn apply_formats_to(
        &self,
        e: &Editor,
        resolved: &crate::text::ResolvedFamily,
        generation: u64,
    ) {
        let Some(surface) = Surface::by_key(self.surface) else {
            return;
        };
        let s = self.scale.get().max(0.01);
        // Points → pixels → the twips RichEdit converts back at GDI's DPI.
        let twips = 1440.0 / richedit::dpi(surface.display_hwnd());
        let config = self.config.borrow();
        let style = &config.style;
        let color = self.anim_color.get().unwrap_or(style.color);
        let bits = self.bits();
        let limit = self.limit_of(e);
        let target_lcid = locale_to_lcid(config.locale);
        let composing = self.is_composing();
        // Keep the previously published LCID while an IME composition is
        // active so neither TXTBIT_CHARFORMATCHANGE nor EM_SETCHARFORMAT
        // publishes a new locale until the composition settles.
        let effective_lcid = if composing {
            self.applied_lcid.get()
        } else {
            target_lcid
        };
        let highlight = self.highlight(color);
        self.invalidate_native_line();
        e.update(
            |p| {
                let cf = &mut p.char_format;
                // The character set too: without it RichEdit takes the
                // system message font's, and when a tool has set that to
                // GB2312 (noMeiryoUI with a Chinese UI font), GDI maps a
                // Latin-only face (Consolas, Cascadia Mono) to a font with
                // GB2312 glyphs instead (#3956). And ANSI, not
                // `DEFAULT_CHARSET`: under a Chinese keyboard layout RichEdit
                // gives each typed ASCII character its own Latin font
                // (Calibri) unless the run is ANSI already. Chinese text
                // still falls back per run, to the face itself when it has
                // the glyphs.
                cf.Base.dwMask = CFM_FACE
                    | CFM_CHARSET
                    | CFM_SIZE
                    | CFM_WEIGHT
                    | CFM_ITALIC
                    | CFM_COLOR
                    | CFM_SPACING
                    | CFM_LCID;
                cf.Base.yHeight = (style.font_size.0 * s * twips).round() as i32;
                // The weight alone: with CFM_BOLD in the mask too, RichEdit
                // takes the bold effect over wWeight, and no CFE_BOLD meant
                // every weight drew at 400 (#4715).
                cf.wWeight = style.font_weight;
                cf.Base.dwEffects = if style.italic {
                    CFE_ITALIC
                } else {
                    Default::default()
                };
                cf.Base.crTextColor = colorref(color);
                cf.sSpacing = (style.letter_spacing.0 * s * twips).round() as i16;
                copy_face_name(&mut cf.Base.szFaceName, &resolved.gdi_name);
                cf.Base.bCharSet = ANSI_CHARSET;
                cf.lcid = effective_lcid.unwrap_or(0);
                let pf = &mut p.para_format;
                pf.Base.dwMask = PFM_ALIGNMENT | PFM_LINESPACING | PFM_RTLPARA;
                pf.Base.wAlignment = match config.align {
                    TextAlign::Justify if config.multiline => PFA_JUSTIFY,
                    _ => match xalign(&config) {
                        a if a > 0.75 => PFA_RIGHT,
                        a if a > 0.25 => PFA_CENTER,
                        _ => PFA_LEFT,
                    },
                };
                pf.Base.Anonymous.wEffects = if config.rtl { 0x0001 } else { 0 };
                // Exactly one line height. Several lines: the one the core
                // measures the field with ([`line_pitch`]). RichEdit would
                // make a line as tall as the tallest font in it (a fallback
                // for Chinese is taller than the UI font), and the text
                // would no longer fit the height the field was measured at.
                // One line: the font box [`InputState::client`] centers. RichEdit's
                // own is taller for some fonts (Maple Mono NF CN), which put
                // the text and the caret below the center, cut off at the
                // bottom, while the placeholder drawn here stayed centered.
                let line = if config.multiline {
                    line_pitch(style)
                } else {
                    self.font_line().height
                };
                pf.bLineSpacingRule = 4;
                pf.dyLineSpacing = (line * s * twips).round() as i32;
                p.bits = bits;
                p.max_length = limit;
                p.scroll = scroll_flags(&config);
                p.highlight = highlight;
            },
            TXTBIT_CHARFORMATCHANGE
                | TXTBIT_PARAFORMATCHANGE
                | TXTBIT_MAXLENGTHCHANGE
                | TXTBIT_SCROLLBARCHANGE,
        );
        if self.use_gdi.get() == resolved.gdi_custom {
            self.font_generation.set(generation);
        }
        // RichEdit blends an acetate selection (its default) from
        // COLOR_HIGHLIGHT, so an explicit `selectionColor` would never show
        // as set: turn acetate off for it, and restore it when the color
        // goes away or is transparent (fields that draw their own
        // selection, such as OTP boxes, set a transparent color).
        let acetate_off = config.selection_color.is_some_and(|c| alpha(c) > 0.0);
        e.send(
            EM_SETEDITSTYLEEX,
            if acetate_off {
                SES_EX_NOACETATESELECTION as usize
            } else {
                0
            },
            SES_EX_NOACETATESELECTION as isize,
        );
        // Spelling (and the touch keyboard's suggestions) where the app
        // wants corrections: never in a password, shown or not.
        let spell =
            config.auto_correct && !config.secure && !config.visible_password() && config.editable;
        drop(config);
        if !composing && self.applied_lcid.get() != target_lcid {
            apply_lcid_to(e, target_lcid.unwrap_or(0));
            self.applied_lcid.set(target_lcid);
            self.pending_inserted.set(None);
        }
        let (options, _) = e.send(EM_GETLANGOPTIONS, 0, 0);
        let flags = IMF_SPELLCHECKING | IMF_TKBPREDICTION;
        let want = if spell {
            options.0 as u32 | flags
        } else {
            options.0 as u32 & !flags
        };
        if want != options.0 as u32 {
            e.send(EM_SETLANGOPTIONS, 0, want as isize);
        }
        self.update_client_on(e);
    }

    /// The selection's background and text RichEdit draws with
    /// (`TxGetSysColor`) for `selectionColor`, with the text in `text`:
    /// `None` for RichEdit's own acetate selection (no color, or a
    /// transparent one). RichEdit fills the selection with an opaque color,
    /// so the highlight every platform draws
    /// (`nsh_core::selection::highlight_color`: a translucent color as
    /// written, an opaque one at 30%) is blended over what is behind the
    /// field first ([`backdrop`]), and the text keeps its color, as an
    /// acetate selection keeps it.
    fn highlight(&self, text: Color) -> Option<(COLORREF, COLORREF)> {
        let selection = self
            .config
            .borrow()
            .selection_color
            .filter(|c| alpha(*c) > 0.0)?;
        let window = self.window_background.get().unwrap_or_else(|| {
            Surface::by_key(self.surface)
                .map_or(Color::TRANSPARENT, |s| crate::system::window_background(&s))
        });
        let under = match self.view.upgrade() {
            Some(view) => backdrop(&view, window),
            None => over(window, system_window()),
        };
        Some((colorref(selection_back(selection, under)), colorref(text)))
    }

    fn limit_of(&self, e: &Editor) -> u32 {
        let Some(max) = self.config.borrow().max_length else {
            return i32::MAX as u32;
        };
        let mut units = e.text_units();
        for u in &mut units {
            if *u == u16::from(b'\r') {
                *u = u16::from(b'\n');
            }
        }
        let room = (max as usize).saturating_sub(char_count(&units));
        (units.len() + room).min(i32::MAX as usize) as u32
    }

    /// Reports how far several lines scrolled, the text's height and the
    /// viewport's to a bar of the app's that follows them
    /// (`InputConfig::report_scroll`), when any of them changed since
    /// last reported.
    fn report_scroll(&self) {
        self.with_editor(|e| self.report_scroll_on(e));
    }

    fn report_scroll_on(&self, e: &Editor) {
        {
            let config = self.config.borrow();
            if !config.report_scroll || !config.multiline {
                return;
            }
        }
        let (w, h) = self.size.get();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.scale.get().max(0.01);
        let (min, max, pos, _) = e.vscroll();
        let content = ((max - min) as f32 / s).max(h);
        let now = (pos as f32 / s, content, w, h);
        if self.reported_scroll.replace(Some(now)) == Some(now) {
            return;
        }
        let Some(surface) = Surface::by_key(self.surface) else {
            return;
        };
        surface.control(|c| {
            c.input_scroll(
                self.id,
                Point::new(Points::ZERO, Points(now.0)),
                Size::new(Points(w), Points(content)),
                Size::new(Points(w), Points(h)),
            );
        });
    }

    /// The caret shows (again) for a whole blink: typing and moving never
    /// leave it hidden.
    fn wake_caret(&self) {
        self.caret_on.set(true);
        blink::restart();
    }

    /// The caret in the content box (points: x, y, width, height).
    fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.with_editor(|e| self.caret_rect_on(e))
    }

    fn caret_rect_on(&self, e: &Editor) -> (f32, f32, f32, f32) {
        let caret = e.caret();
        let (ox, oy) = self.origin.get();
        let s = self.scale.get().max(0.01);
        (
            (caret.x - ox) as f32 / s,
            (caret.y - oy) as f32 / s,
            caret.width as f32 / s,
            caret.height as f32 / s,
        )
    }

    /// Records what RichEdit draws, in the content box's points, as
    /// `drawn`. While an input method's edit holds the text (committing a
    /// composition) RichEdit draws nothing: the last drawing stays, or the
    /// field would flash empty for a frame. Recorded with a context of
    /// its own, then drawn in the window's pass.
    fn record(&self, cx: &DrawCx<'_>, e: &Editor, bounds: RECT, key: DrawnKey) {
        let (ox, oy) = self.origin.get();
        let s = cx.scale.max(0.01);
        if self.use_gdi.get() {
            let bw = (bounds.right - bounds.left).max(0) as u32;
            let bh = (bounds.bottom - bounds.top).max(0) as u32;
            let Some(bgra) = e.draw_gdi_bgra(bounds) else {
                return;
            };
            let list = crate::decor::layer::with_context(cx.gfx, |dc| {
                // SAFETY: COM calls on a context nobody else draws with;
                // `bgra` holds `bw * 4 * bh` bytes and outlives `CreateBitmap`.
                unsafe {
                    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0 * s,
                        dpiY: 96.0 * s,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    let bmp = dc
                        .CreateBitmap(
                            D2D_SIZE_U {
                                width: bw,
                                height: bh,
                            },
                            Some(bgra.as_ptr().cast()),
                            bw * 4,
                            &bmp_props,
                        )
                        .ok()?;
                    let list = dc.CreateCommandList().ok()?;
                    dc.SetTarget(&list);
                    dc.SetDpi(96.0 * s, 96.0 * s);
                    dc.BeginDraw();
                    dc.SetTransform(&Matrix3x2::identity());
                    let dest = rect_f(
                        (bounds.left - ox) as f32 / s,
                        (bounds.top - oy) as f32 / s,
                        bw as f32 / s,
                        bh as f32 / s,
                    );
                    dc.DrawBitmap(
                        &bmp,
                        Some(&dest),
                        1.0,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        None,
                        None,
                    );
                    let ended = dc.EndDraw(None, None);
                    dc.SetTarget(None);
                    (ended.is_ok() && list.Close().is_ok()).then_some(list)
                }
            })
            .flatten();
            if let Some(list) = list {
                self.drawn.replace(Some(CachedDrawn { key, list }));
                e.clear_visual_dirty();
                #[cfg(test)]
                self.record_count.set(self.record_count.get() + 1);
            }
            return;
        }
        let list = crate::decor::layer::with_context(cx.gfx, |dc| {
            // SAFETY: COM calls on a context nobody else draws with;
            // `EndDraw` follows `BeginDraw`, the list is closed before use.
            unsafe {
                let list = dc.CreateCommandList().ok()?;
                dc.SetTarget(&list);
                dc.SetDpi(96.0 * s, 96.0 * s);
                let params = cx.dc.GetTextRenderingParams().ok();
                dc.SetTextRenderingParams(params.as_ref());
                dc.BeginDraw();
                // RichEdit draws its client pixels in units of GDI's DPI,
                // not the target's: scaled to the target's (nothing on a
                // monitor at the system's scale), then the origin comes
                // back to the view's points.
                let k = Surface::by_key(self.surface).map_or(1.0, |surface| {
                    richedit::target_scale(surface.display_hwnd(), s)
                });
                dc.SetTransform(&Matrix3x2 {
                    M11: k,
                    M12: 0.0,
                    M21: 0.0,
                    M22: k,
                    M31: -ox as f32 / s,
                    M32: -oy as f32 / s,
                });
                let drawn = e.draw(dc.as_raw(), bounds);
                let ended = dc.EndDraw(None, None);
                dc.SetTarget(None);
                (drawn && ended.is_ok() && list.Close().is_ok()).then_some(list)
            }
        })
        .flatten();
        if let Some(list) = list {
            self.drawn.replace(Some(CachedDrawn { key, list }));
            e.clear_visual_dirty();
            #[cfg(test)]
            self.record_count.set(self.record_count.get() + 1);
        }
    }
}

impl Hosted for InputState {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        // Compute updated origin and host window before borrowing the editor,
        // deferring RichEdit's `update_client_on` until inside `e.drawing()`
        // so `OnTxPropertyBitsChange(TXTBIT_CLIENTRECTCHANGE)` does not fire
        // `TxInvalidateRect` -> `view.changed()` and trigger a duplicate paint
        // on every scroll frame.
        let mut shown = None;
        if let Some(view) = self.view.upgrade()
            && let Some(surface) = Surface::by_key(self.surface)
        {
            let hwnd = crate::app_window::hwnd_showing(&surface, &view);
            let window_scale = if cx.window.is_some() {
                cx.scale
            } else if hwnd.is_invalid() {
                surface.scale()
            } else {
                crate::window::dpi(hwnd) as f32 / 96.0
            };
            let content = content_rect(&view, self);
            let (origin, transform) =
                Self::geometry_of_scales(&surface, &view, content, cx.scale, window_scale);
            self.origin.set(origin);
            self.client_transform.set(transform);
            shown = Some(hwnd);
        }
        self.set_size(size);
        let fonts_changed = self.font_generation.get() != crate::text::font_generation();
        let scale_changed = self.scale.get() != cx.scale;
        let mode_pending = self.pending_gdi.get().is_some() && !self.migration_blocked();
        let resolved = if fonts_changed || scale_changed || mode_pending {
            if fonts_changed {
                self.format.borrow_mut().take();
                self.font_line.set(None);
                self.placeholder.borrow_mut().take();
            }
            let (generation, resolved) = self.resolve_font();
            self.ensure_editor_mode(resolved.gdi_custom);
            Some((generation, resolved))
        } else {
            None
        };
        let editor = self.editor.borrow();
        let Some(e) = editor.as_ref() else { return };
        // Inside the window's paint: what RichEdit invalidates while it
        // is told its size/origin and drawn is drawn now (asking for another
        // paint here would schedule a duplicate frame).
        let _drawing = e.drawing();
        if let Some(shown) = shown {
            e.show_in(shown);
        }
        if let Some((generation, resolved)) = resolved {
            self.scale.set(cx.scale);
            self.apply_formats_to(e, &resolved, generation);
        }
        self.update_client_on(e);
        // The highlight is blended over what is behind the field, which
        // changes without a new config (a background set or animated
        // behind it, the window's appearance).
        if cx.window_background.is_some() {
            self.window_background.set(cx.window_background);
        }
        let text = self
            .anim_color
            .get()
            .unwrap_or(self.config.borrow().style.color);
        let highlight = self.highlight(text);
        if e.highlight() != highlight {
            e.update(|p| p.highlight = highlight, TXTBIT_CHARFORMATCHANGE);
        }
        let bounds = self.client();
        let secure = self.config.borrow().secure;
        let key = DrawnKey {
            gfx_gen: crate::gfx::generation(),
            font_gen: self.font_generation.get(),
            params_gen: crate::text::rendering_params_generation(),
            text_params_ptr: cx.text_params.as_ref().map_or(0, |p| p.as_raw() as usize),
            scale_bits: cx.scale.to_bits(),
            size_px: (
                (bounds.right - bounds.left).max(0),
                (bounds.bottom - bounds.top).max(0),
            ),
            inset_y_px: bounds.top - self.origin.get().1,
            use_gdi: self.use_gdi.get(),
            secure,
            focused_origin: self.focused.get().then(|| self.origin.get()),
        };
        // Never retain a recording across a graphics-device loss, security-mode
        // transition, or backend switch even if re-recording fails below.
        {
            let mut drawn = self.drawn.borrow_mut();
            if drawn.as_ref().is_some_and(|d| {
                d.key.gfx_gen != key.gfx_gen
                    || d.key.secure != key.secure
                    || d.key.use_gdi != key.use_gdi
            }) {
                *drawn = None;
            }
        }
        let needs_record =
            e.is_visual_dirty() || self.drawn.borrow().as_ref().is_none_or(|d| d.key != key);
        if needs_record {
            self.record(cx, e, bounds, key);
            if self.drawn.borrow().as_ref().is_some_and(|d| d.key == key) && !e.is_visual_dirty() {
                self.record_retries.set(0);
            } else if !self.is_composing()
                && bounds.right > bounds.left
                && bounds.bottom > bounds.top
                && self.record_retries.get() < 2
                && let Some(view) = self.view.upgrade()
            {
                self.record_retries.set(self.record_retries.get() + 1);
                view.changed();
            }
        } else {
            self.record_retries.set(0);
        }
        let (w, h) = size;
        let multiline = self.multiline();
        if multiline {
            cx.push_clip_rect(0.0, 0.0, w, h);
        } else {
            // One line may be taller than its box: it stays centered and the
            // view's bounds clip it.
            cx.push_clip_rect(0.0, -1.0e4, w, 2.0e4);
        }
        // Every change of the scroll, the text or the size draws again, so
        // a built-in bar hears of each here.
        self.report_scroll_on(e);
        let config = self.config.borrow();
        let color = self.anim_color.get().unwrap_or(config.style.color);
        let empty = e.is_empty();

        if empty && let Some((placeholder, placeholder_height)) = self.placeholder_layout() {
            let tint = config
                .placeholder_color
                .unwrap_or_else(|| color.with_alpha(0.5));
            let y = if multiline {
                0.0
            } else {
                (h - placeholder_height) / 2.0
            };
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.DrawTextLayout(
                    Vector2 { X: 0.0, Y: y },
                    &placeholder,
                    cx.solid(tint),
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
        }
        // RichEdit lays the text out (and sizes its caret from the field's
        // format) only when it draws: an empty field is drawn too (nothing
        // shows, the background is transparent), or its first caret keeps
        // the height of the default font. The recording is in the content
        // box's points, as this item draws.
        // RichEdit takes the text color as a COLORREF, which has no alpha
        // (`colorref`): it would draw a transparent or translucent color
        // opaque. The color's alpha is applied to its drawing here instead,
        // so a field whose text is transparent (`OtpInput`'s, over its
        // cells) shows nothing of its text.
        let text_alpha = alpha(color);
        if text_alpha > 0.0
            && let Some(drawn) = &*self.drawn.borrow()
        {
            let faded = text_alpha < 1.0;
            if faded {
                cx.push_opacity(text_alpha);
            }
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.DrawImage(
                    &drawn.list,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
            if faded {
                cx.pop();
            }
        }

        let caret = e.caret();
        let caret_shown = self.focused.get()
            && self.active.get()
            && self.caret_on.get()
            && caret.shown
            && config.editable
            && !config.caret_hidden;
        if caret_shown {
            let (x, y, cw, ch) = self.caret_rect_on(e);
            // On whole pixels, so that the caret stays sharp.
            let snap = |v: f32| (v * cx.scale).round() / cx.scale;
            let tint = config.caret_color.unwrap_or(color);
            // SAFETY: as above.
            unsafe {
                cx.dc.FillRectangle(
                    &rect_f(snap(x), y, cw.max(1.0 / cx.scale), ch),
                    cx.solid(tint),
                );
            }
        }
        let indicator = multiline && config.scrollbar_visible;
        drop(config);
        if indicator {
            // RichEdit has no window of its own: the `WS_VSCROLL` bar it
            // keeps the range of is never drawn, so the field draws the
            // platform's indicator over its text, as a scroll view does.
            let (min, max, pos, page) = e.vscroll();
            if let Some((x, y, bw, bh)) = indicator_thumb((w, h), min, max, pos, page, cx.scale) {
                crate::scroll::draw_knob(cx, x, y, bw, bh, 1.0);
            }
        }
        cx.pop();
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        // The pointer goes to the input's view ([`pointer`]), padding
        // included, so that a press anywhere in the field places the caret.
        false
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<crate::input::Cursor> {
        Some(crate::input::Cursor::Text)
    }

    fn clips_to_bounds(&self) -> bool {
        true
    }
}

/// RichEdit's text mode: rich text with many undo levels. Plain text mode
/// would suit the field's single format, but it ignores the paragraph
/// format's line spacing, which then drew lines at the font's height
/// instead of the line height the field is laid out with (#2655). The text
/// still keeps one format: the field never forwards the formatting
/// shortcuts, pastes insert plain text and RichEdit's drag and drop is off.
const TEXT_MODE: i32 = TM_RICHTEXT.0 | TM_MULTILEVELUNDO.0 | TM_MULTICODEPAGE.0;

/// The property bits of a config (DirectWrite drawing, rich text as
/// [`TEXT_MODE`] says, lines, read-only, password); RichEdit's own drag and
/// drop stays off (the window is the drop target of files).
fn base_bits(config: &InputConfig) -> u32 {
    // The selection shows only while the field has the keys, as on the
    // other platforms. No `TXTBIT_AUTOWORDSEL`: a drag selects by
    // characters as in Windows' plain text boxes and the other platforms;
    // with it a drag snapped to whole words, so one CJK character could not
    // be selected (a segmented word is often two).
    let mut bits = TXTBIT_D2DDWRITE | TXTBIT_RICHTEXT | TXTBIT_DISABLEDRAG | TXTBIT_HIDESELECTION;
    if config.multiline {
        bits |= TXTBIT_MULTILINE | TXTBIT_WORDWRAP;
    }
    if !config.editable {
        bits |= TXTBIT_READONLY;
    }
    if config.secure {
        bits |= TXTBIT_USEPASSWORD;
    }
    bits
}

/// The opaque color a selection in `selection` (`selectionColor`) fills
/// with over `under`: the highlight every platform draws
/// (`nsh_core::selection::highlight_color`, a translucent color as written,
/// an opaque one at 30%, the desktops' tint), blended over it.
fn selection_back(selection: Color, under: Color) -> Color {
    over(
        nsh_core::selection::highlight_color(selection, nsh_core::geometry::percentage(0.3)),
        under,
    )
}

/// What shows behind `view`'s content: its background and those of the
/// views around it, from the nearest opaque one (or the window's
/// `window` background, over the system's window color) up. Gradients,
/// images and opacities are left out: a selection is blended over the
/// colors a field's views are set on.
fn backdrop(view: &NshView, window: Color) -> Color {
    let mut layers = Vec::new();
    let mut at = Some(view.clone());
    let mut base = None;
    while let Some(v) = at {
        let background = v.state().background();
        if alpha(background) >= 1.0 {
            base = Some(background);
            break;
        }
        if alpha(background) > 0.0 {
            layers.push(background);
        }
        at = v.parent_view();
    }
    let base = base.unwrap_or_else(|| over(window, system_window()));
    layers
        .into_iter()
        .rev()
        .fold(base, |under, top| over(top, under))
}

/// The system's window color, which RichEdit's acetate selection blends
/// over too.
fn system_window() -> Color {
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColor};
    // SAFETY: a plain query.
    let c = unsafe { GetSysColor(COLOR_WINDOW) };
    Color::rgba(c as u8, (c >> 8) as u8, (c >> 16) as u8, 255)
}

/// `top` drawn over the opaque `under` (source over), opaque.
fn over(top: Color, under: Color) -> Color {
    let a = alpha(top);
    let channel = |shift: u32| {
        let t = ((top.0 >> shift) & 0xff) as f32;
        let u = ((under.0 >> shift) & 0xff) as f32;
        (t * a + u * (1.0 - a)).round() as u8
    };
    Color::rgba(channel(24), channel(16), channel(8), 255)
}

/// The alpha of a color, 0 to 1: what [`colorref`] leaves out.
fn alpha(c: Color) -> f32 {
    (c.0 & 0xff) as f32 / 255.0
}

fn colorref(c: Color) -> COLORREF {
    let v = c.0;
    let (r, g, b) = ((v >> 24) & 0xff, (v >> 16) & 0xff, (v >> 8) & 0xff);
    COLORREF(r | (g << 8) | (b << 16))
}

fn metrics(layout: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: a local out value.
    let _ = unsafe { layout.GetMetrics(&mut m) };
    m
}

/// Applies `CFM_LCID` to both RichEdit's default format and existing runs
/// without triggering keyboard-layout auto-switching (`SCF_NOKBUPDATE`) or
/// polluting the user's undo stack. Keeps `ANSI_CHARSET` on `SCF_DEFAULT` so
/// RichEdit does not rewrite a CJK-capable UI face's default charset (e.g.
/// `Microsoft YaHei UI` -> `GB2312_CHARSET`) and substitute `Calibri` for
/// typed ASCII runs under `IMF_DUALFONT`, while leaving existing runs' bound
/// charsets intact on `SCF_ALL`.
fn apply_lcid_to(e: &Editor, lcid: u32) {
    const SCF_NOKBUPDATE: usize = 0x0020;
    let mut def = CHARFORMAT2W::default();
    def.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
    def.Base.dwMask = CFM_LCID | CFM_CHARSET;
    def.Base.bCharSet = ANSI_CHARSET;
    def.lcid = lcid;
    let mut all = CHARFORMAT2W::default();
    all.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
    all.Base.dwMask = CFM_LCID;
    all.lcid = lcid;
    let def_ptr = &def as *const CHARFORMAT2W as isize;
    let all_ptr = &all as *const CHARFORMAT2W as isize;
    e.without_undo(|| {
        e.send(EM_SETCHARFORMAT, SCF_ALL as usize | SCF_NOKBUPDATE, all_ptr);
        e.send(
            EM_SETCHARFORMAT,
            SCF_DEFAULT as usize | SCF_NOKBUPDATE,
            def_ptr,
        );
    });
}

/// Maps a BCP 47 locale tag to a concrete Win32 `LCID` for RichEdit's
/// `CHARFORMAT2W::lcid`, resolving neutral tags (e.g. `"ja"` -> `"ja-JP"`)
/// so RichEdit receives a specific LCID rather than `LOCALE_CUSTOM_UNSPECIFIED`.
fn locale_to_lcid(locale: Option<nsh_core::platform::Locale>) -> Option<u32> {
    use windows::{
        Win32::Globalization::{LocaleNameToLCID, ResolveLocaleName},
        core::PCWSTR,
    };
    const LOCALE_CUSTOM_UNSPECIFIED: u32 = 0x1000;
    let locale = locale?;
    let name = HSTRING::from(locale.as_str());
    let mut resolved = [0u16; 85];
    // SAFETY: `name` is NUL-terminated; `resolved` is a valid writable UTF-16 buffer.
    let len = unsafe { ResolveLocaleName(&name, Some(&mut resolved)) };
    let lcid = if len > 0 {
        let wide = PCWSTR::from_raw(resolved.as_ptr());
        // SAFETY: `ResolveLocaleName` wrote a NUL-terminated locale name into `resolved`.
        unsafe { LocaleNameToLCID(wide, 0) }
    } else {
        // SAFETY: `name` is NUL-terminated.
        unsafe { LocaleNameToLCID(&name, 0) }
    };
    (lcid != 0 && lcid != LOCALE_CUSTOM_UNSPECIFIED).then_some(lcid)
}

/// Copies `face` into RichEdit's 32-unit `szFaceName` buffer, keeping a
/// trailing NUL and never splitting a UTF-16 surrogate pair.
fn copy_face_name(dst: &mut [u16; 32], face: &str) {
    *dst = [0; 32];
    let limit = dst.len() - 1;
    let mut pos = 0;
    for ch in face.chars() {
        let n = ch.len_utf16();
        if pos + n > limit {
            break;
        }
        ch.encode_utf16(&mut dst[pos..pos + n]);
        pos += n;
    }
}

/// The resolved face name of a `fontFamily` list at regular weight.
#[cfg(test)]
fn family(name: Option<&str>) -> String {
    crate::text::resolve_family(name, 400, false).gdi_name
}

/// Where a multiline field of `size` points draws its scroll indicator's
/// thumb, from RichEdit's vertical range (`min..max`, position `pos` and
/// page `page`, in pixels at `scale`); `None` when all the text fits.
fn indicator_thumb(
    size: (f32, f32),
    min: i32,
    max: i32,
    pos: i32,
    page: i32,
    scale: f32,
) -> Option<(f32, f32, f32, f32)> {
    use nsh_core::scroll::INDICATOR_THICK;
    const MARGIN: f32 = 2.0;
    const MIN_THUMB: f32 = 20.0;
    let (w, h) = size;
    let s = scale.max(0.01);
    let content = (max - min) as f32 / s;
    let viewport = if page > 0 { page as f32 / s } else { h };
    if content <= viewport + 0.5 || h <= 2.0 * MARGIN {
        return None;
    }
    let track = h - 2.0 * MARGIN;
    let thumb = (track * viewport / content).clamp(MIN_THUMB.min(track), track);
    let travel = (content - viewport).max(1.0);
    let at = ((pos - min) as f32 / s / travel).clamp(0.0, 1.0);
    let thick = INDICATOR_THICK.0;
    Some((
        w - thick - MARGIN,
        MARGIN + (track - thumb) * at,
        thick,
        thumb,
    ))
}

/// The distance between lines of several lines in `style`, as the core
/// measures the field ([`crate::text::DWriteTextEngine`]): its line height,
/// else its font's natural one.
fn line_pitch(style: &nsh_core::ResolvedTextStyle) -> f32 {
    thread_local! {
        static ENGINE: crate::text::DWriteTextEngine = crate::text::DWriteTextEngine::default();
    }
    if style.line_height.0 > 0.0 {
        return style.line_height.0;
    }
    ENGINE.with(|e| e.natural_line_height(style))
}

fn scroll_flags(config: &InputConfig) -> u32 {
    if !config.multiline {
        return ES_AUTOHSCROLL;
    }
    ES_AUTOVSCROLL | WS_VSCROLL.0
}

/// The horizontal alignment of the text (0: left, 1: right).
fn xalign(config: &InputConfig) -> f32 {
    match config.align {
        TextAlign::Center => 0.5,
        TextAlign::Right => 1.0,
        TextAlign::Left | TextAlign::Justify => 0.0,
        TextAlign::Auto if config.rtl => 1.0,
        TextAlign::Auto => 0.0,
    }
}

fn dwrite_align(config: &InputConfig) -> DWRITE_TEXT_ALIGNMENT {
    match config.align {
        TextAlign::Justify => DWRITE_TEXT_ALIGNMENT_JUSTIFIED,
        _ => match xalign(config) {
            a if a > 0.75 => DWRITE_TEXT_ALIGNMENT_TRAILING,
            a if a > 0.25 => DWRITE_TEXT_ALIGNMENT_CENTER,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        },
    }
}

// --- Focus -------------------------------------------------------------------

enum Held {
    Char {
        window: NodeId,
        text: String,
    },
    Key {
        window: NodeId,
        event: KeyEvent,
    },
    #[cfg(feature = "terminal")]
    Paste(nsh_core::PasteEvent),
    #[cfg(feature = "terminal")]
    TerminalComposition {
        expected: (u32, u64),
        commit: String,
        preedit: String,
        selection: Option<std::ops::Range<usize>>,
        active: bool,
    },
}

/// Which window of a surface currently has the Win32 keyboard focus for
/// text-input caret and editor activation.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ActiveWindow {
    /// Before any `WM_SETFOCUS` / `WM_KILLFOCUS` is delivered (e.g. unit tests
    /// that focus a field directly without pumping Win32 focus messages).
    #[default]
    Any,
    /// `window` last received `WM_SETFOCUS`.
    Window(NodeId),
    /// The previously active window lost keyboard focus (`WM_KILLFOCUS`).
    None,
}

impl ActiveWindow {
    fn allows(self, window: NodeId) -> bool {
        match self {
            Self::Any => true,
            Self::Window(active) => active == window,
            Self::None => false,
        }
    }
}

/// A surface's focused field, and which of its windows currently has the
/// keyboard focus.
#[derive(Default)]
struct Focus {
    view: Option<NshView>,
    active: ActiveWindow,
    auto_focus: Option<NshView>,
    pending: VecDeque<Held>,
    armed: bool,
    after: u64,
    changing: bool,
    replaying: bool,
}

thread_local! {
    /// The focus of each surface of this thread, by surface key.
    static FOCUS: RefCell<FxHashMap<u64, Focus>> = RefCell::default();
}

/// An engine reload releases its old editor but keeps the window's activation state.
pub(crate) fn stopped(surface: &Surface) {
    let view = FOCUS.with(|focus| {
        focus
            .borrow_mut()
            .get_mut(&surface.key())
            .and_then(|focus| {
                focus.auto_focus = None;
                focus.pending.clear();
                focus.armed = false;
                focus.after = 0;
                focus.changing = false;
                focus.replaying = false;
                focus.view.take()
            })
    });
    if let Some(input) = view.as_ref().and_then(input_of) {
        input.focused.set(false);
        input.active.set(false);
        input.composing.set(None);
        input.with_editor(|e| e.set_focus(false));
    }
    blink::update();
}

/// Do not retain an editor after its owning native surface has gone away.
pub(crate) fn disposed(key: u64) {
    let _ = FOCUS.try_with(|focus| focus.borrow_mut().remove(&key));
}

/// The input of a view: a function, so that the view's state is not
/// borrowed through an `if let` block (focusing borrows it mutably).
fn input_of(view: &NshView) -> Option<Rc<InputState>> {
    view.state().input.clone()
}

/// The field's text, whether it is read-only and whether it is secure, for
/// UI Automation's Value pattern ([`crate::access`]).
#[allow(dead_code)] // For `crate::access`'s Value pattern.
pub(crate) fn accessible_value(view: &NshView) -> Option<crate::access::FieldValue> {
    let input = input_of(view)?;
    let config = input.config.borrow();
    // An editor's keyboard sink reads as the document it stands for.
    if let Some((text, selection)) = crate::access::editor_text(&view.state()) {
        return Some(crate::access::FieldValue {
            text: text.to_string(),
            read_only: !config.editable,
            password: false,
            selection,
        });
    }
    Some(crate::access::FieldValue {
        text: if config.secure {
            String::new()
        } else {
            input.text()
        },
        read_only: !config.editable,
        password: config.secure,
        selection: input.selection(),
    })
}

/// Cached UTF-16 text and clamped selection for UI Automation's Text and
/// Value patterns (`crate::access::uia`), avoiding a full document clone
/// and UTF-8 → UTF-16 re-encode on every `ITextRangeProvider` call.
/// Cached UTF-16 code units and clamped `(start, end)` selection for UIA.
pub(crate) type AccessibleUtf16 = (Arc<[u16]>, (u32, u32));

#[allow(dead_code)] // For `crate::access::uia`.
pub(crate) fn accessible_utf16(view: &NshView) -> Option<AccessibleUtf16> {
    let input = input_of(view)?;
    let editor_doc = crate::access::editor_raw_text(&view.state());
    if let Some((doc, (a, b))) = editor_doc {
        let units = {
            let mut cache = input.accessible_utf16.borrow_mut();
            match &*cache {
                AccessibleUtf16Cache::Editor { utf8, utf16 } if Arc::ptr_eq(utf8, &doc) => {
                    Arc::clone(utf16)
                }
                _ => {
                    let utf16: Arc<[u16]> = doc.encode_utf16().collect::<Vec<u16>>().into();
                    *cache = AccessibleUtf16Cache::Editor {
                        utf8: doc,
                        utf16: Arc::clone(&utf16),
                    };
                    utf16
                }
            }
        };
        let len = units.len() as u32;
        return Some((units, (a.min(len), b.min(len))));
    }
    if input.config.borrow().secure {
        return Some((Arc::from([]), (0, 0)));
    }
    let revision = input.with_editor(Editor::text_revision);
    let units = {
        let mut cache = input.accessible_utf16.borrow_mut();
        match (&*cache, revision) {
            (
                AccessibleUtf16Cache::Plain {
                    revision: cached,
                    utf16,
                },
                Some(rev),
            ) if *cached == rev => Arc::clone(utf16),
            _ => {
                let utf16: Arc<[u16]> = input.units().into();
                if let Some(rev) = revision {
                    *cache = AccessibleUtf16Cache::Plain {
                        revision: rev,
                        utf16: Arc::clone(&utf16),
                    };
                } else {
                    *cache = AccessibleUtf16Cache::Empty;
                }
                utf16
            }
        }
    };
    let len = units.len() as u32;
    let (a, b) = input.selection();
    Some((units, (a.min(len), b.min(len))))
}

/// `(read_only, password)` of an input for UI Automation properties that
/// do not need the field's text.
#[allow(dead_code)] // For `crate::access::uia`.
pub(crate) fn accessible_flags(view: &NshView) -> Option<(bool, bool)> {
    let input = input_of(view)?;
    let config = input.config.borrow();
    let password = !crate::access::is_editor_sink(&view.state()) && config.secure;
    Some((!config.editable, password))
}

/// Replaces the field's text as typing it would (UI Automation's
/// `SetValue`): `maxLength` applies, undo takes it back and the change is
/// reported. False when it cannot (read-only).
#[allow(dead_code)] // For `crate::access`'s Value pattern.
pub(crate) fn set_accessible_value(surface: &Rc<Surface>, view: &NshView, text: &str) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    // An editor's sink holds the keyboard's context, not the document:
    // replacing it would not set the document.
    if !input.config.borrow().editable || crate::access::is_editor_sink(&view.state()) {
        return false;
    }
    let text = pasted(text, input.multiline());
    input.send(EM_SETSEL, 0, -1);
    replace_selection(&input, &text);
    process(surface, view, &input);
    true
}

/// `InputRef.insertText`: replaces the selection with `text` as a paste
/// would (`maxLength` applies, line breaks become spaces in a single-line
/// field, undo takes it back as one step and the change is reported), for
/// an app that took a paste over (`pasteBehavior: "report"`). Nothing
/// happens in a read-only field or during an IME composition.
pub(crate) fn insert_text(view: &NshView, text: &str) {
    let Some(input) = input_of(view) else {
        return;
    };
    if !input.config.borrow().editable || input.is_composing() {
        return;
    }
    let text = pasted(text, input.multiline());
    let (start, end) = input.selection();
    if text.is_empty() && start == end {
        return;
    }
    // A step of its own in the undo history, apart from typing around it.
    input.send(EM_STOPGROUPTYPING, 0, 0);
    replace_selection(&input, &text.replace('\n', "\r"));
    if let Some(surface) = surface_of(view) {
        process(&surface, view, &input);
    }
    view.changed();
}

/// The field that has the keyboard focus.
pub(crate) fn focused(surface: &Surface) -> Option<NshView> {
    focused_view(surface).filter(|view| view.state().input.is_some())
}

/// The focused field belonging to `window` (for example `surface.input_root().id()`).
pub(crate) fn focused_in(surface: &Surface, window: NodeId) -> Option<NshView> {
    focused(surface).filter(|view| crate::app_window::window_of(surface, view) == window)
}

pub(crate) fn focused_has_selection(surface: &Surface) -> bool {
    focused(surface)
        .and_then(|view| input_of(&view))
        .is_some_and(|input| {
            let (start, end) = input.selection();
            start != end
        })
}

pub(crate) fn composing(view: &NshView) -> bool {
    input_of(view).is_some_and(|input| input.is_composing())
}

fn composing_view(surface: &Surface, view: &NshView) -> bool {
    if !is_replaying(surface) {
        #[cfg(feature = "terminal")]
        let expected = (view.id(), surface.terminal_focus_generation.get());
        if let Some(active) = FOCUS.with(|f| {
            f.borrow().get(&surface.key()).and_then(|focus| {
                focus.pending.iter().rev().find_map(|held| match held {
                    #[cfg(feature = "terminal")]
                    Held::TerminalComposition {
                        expected: item_expected,
                        active,
                        ..
                    } if *item_expected == expected => Some(*active),
                    _ => None,
                })
            })
        }) {
            return active;
        }
    }
    composing(view)
}

/// Whether the focused field in `window` is a secure text field
/// (`secureTextEntry`).
pub(crate) fn secure_focused_in(surface: &Surface, window: NodeId) -> bool {
    focused_in(surface, window)
        .and_then(|view| input_of(&view))
        .is_some_and(|input| input.config.borrow().secure)
}

/// Flushes pending RichEdit notifications (`NOTES_LATER`) on the focused field
/// in `window` so deferred text, selection, or composition updates are emitted
/// before a subsequent `KeyCommand`.
pub(crate) fn flush_focused_in(surface: &Surface, window: NodeId) {
    if let Some(view) = focused_in(surface, window)
        && let Some(input) = input_of(&view)
        && input.with_editor(Editor::has_notes).unwrap_or(false)
    {
        process(surface, &view, &input);
    }
}

/// Whether the focused field currently has an active IME composition.
#[cfg(any(test, feature = "terminal"))]
pub(crate) fn composing_focused(surface: &Surface) -> bool {
    focused(surface).is_some_and(|view| composing_view(surface, &view))
}

pub(crate) fn composing_focused_in(surface: &Surface, window: NodeId) -> bool {
    focused_in(surface, window).is_some_and(|view| composing_view(surface, &view))
}

pub(crate) fn wants_text(surface: &Surface) -> bool {
    focused(surface)
        .and_then(|view| input_of(&view))
        .is_some_and(|input| input.config.borrow().editable)
}

fn wants_text_in(surface: &Surface, window: NodeId) -> bool {
    focused_in(surface, window)
        .and_then(|view| input_of(&view))
        .is_some_and(|input| input.config.borrow().editable)
}

fn can_hold_focus(surface: &Surface, view: &NshView) -> bool {
    if !view.attached() || !crate::navigation::in_focus_scope(surface, view) {
        return false;
    }
    let mut current = Some(view.clone());
    while let Some(node) = current {
        let state = node.state();
        if state.style.hidden
            || state.concealed
            || (node.kind() != nsh_core::ViewKind::Input
                && state.props.pointer_events == nsh_core::PointerEvents::None)
        {
            return false;
        }
        drop(state);
        current = node.parent_view();
    }
    true
}

pub(crate) fn focused_view(surface: &Surface) -> Option<NshView> {
    let view = FOCUS.with(|f| f.borrow().get(&surface.key()).and_then(|f| f.view.clone()))?;
    if can_hold_focus(surface, &view) {
        return Some(view);
    }
    drop_quietly(surface, &view);
    None
}

#[cfg(test)]
pub(crate) fn is_active_for_test(view: &NshView) -> bool {
    input_of(view).is_some_and(|input| input.active.get())
}

#[cfg(test)]
pub(crate) fn blinks_caret_for_test(view: &NshView) -> bool {
    blink::carets().iter().any(|v| v == view)
}

#[cfg(test)]
pub(crate) fn text_for_test(view: &NshView) -> String {
    input_of(view).map(|input| input.text()).unwrap_or_default()
}

/// Updates RichEdit's client origin and IME placement when the surface's
/// focused field lies inside `ancestor` (used on motion-cache hits where
/// descendant `draw` calls are skipped).
pub(crate) fn follow_focused_in(surface_key: u64, ancestor: &NshView) {
    let field = FOCUS.with(|f| f.borrow().get(&surface_key).and_then(|f| f.view.clone()));
    let Some(field) = field else {
        return;
    };
    if field.attached()
        && crate::input::holds(ancestor, &field)
        && let Some(input) = input_of(&field)
    {
        input.follow(&field);
    }
}

/// Whether `view`'s input is multiline (false for a view with none).
pub(crate) fn multiline(view: &NshView) -> bool {
    input_of(view).is_some_and(|i| i.multiline())
}

/// True while `view` hosts a text input with an active IME composition.
pub(crate) fn is_composing(view: &NshView) -> bool {
    input_of(view).is_some_and(|i| i.is_composing())
}

/// Toggles the blinking caret phase on `view` and invalidates it (shared
/// between the system blink timer and unit tests).
fn toggle_caret_phase(view: &NshView) {
    if let Some(input) = input_of(view) {
        input.caret_on.set(!input.caret_on.get());
        view.changed();
    }
}

/// Triggers one caret blink toggle on `view` through the production blink
/// invalidation path (unit tests only).
#[cfg(test)]
pub(crate) fn blink_caret_for_test(view: &NshView) {
    toggle_caret_phase(view);
}

/// `view` was removed ([`crate::input::removed`]): a field in it loses the
/// focus without a blur, its `FOCUSED` state cleared.
pub(crate) fn removed(surface: &Surface, view: &NshView) {
    let field = FOCUS.with(|f| f.borrow().get(&surface.key()).and_then(|f| f.view.clone()));
    if let Some(field) = field
        && crate::input::holds(view, &field)
    {
        drop_quietly(surface, &field);
    }
}

/// The focused `field` loses the focus without a word.
fn drop_quietly(surface: &Surface, field: &NshView) {
    surface.terminal_focus_generation.set(
        surface
            .terminal_focus_generation
            .get()
            .checked_add(1)
            .expect("native focus generation exhausted"),
    );
    // Clear FOCUS before either ImmNotifyIME or RichEdit's WM_KILLFOCUS can
    // synchronously re-enter text_input::ime().
    FOCUS.with(|f| {
        if let Some(f) = f.borrow_mut().get_mut(&surface.key()) {
            f.view = None;
        }
    });
    let input = input_of(field);
    let was_composing = if let Some(input) = &input {
        let composing = input.is_composing();
        input.focused.set(false);
        input.dragging.set(false);
        #[cfg(feature = "terminal")]
        cancel_terminal_preedit(input);
        input.composing.set(None);
        composing
    } else {
        false
    };
    crate::input::set_state(surface, field, state::FOCUSED, false);
    if was_composing {
        // Cancel before RichEdit's WM_KILLFOCUS can commit via CPS_COMPLETE,
        // while keeping the IMC attached until update_ime() detaches it below.
        notify_composition(surface, field, CPS_CANCEL);
    }
    if let Some(input) = &input {
        input.with_editor(|e| e.set_focus(false));
    }
    update_ime(surface);
    blink::update();
}

/// The surface's window was destroyed: forgets its focus entirely.
pub(crate) fn destroyed(surface: &Surface) {
    stopped(surface);
    FOCUS.with(|f| f.borrow_mut().remove(&surface.key()));
}

pub(crate) fn window_active_in(surface: &Surface, window: NodeId) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_none_or(|f| f.active.allows(window))
    })
}

/// True when another window of `surface` is known to hold keyboard focus.
pub(crate) fn another_window_active(surface: &Surface, window: NodeId) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|f| matches!(f.active, ActiveWindow::Window(w) if w != window))
    })
}

/// Moves the surface's focus to `view` (or nowhere), reporting the blur of
/// the field that had it, then the focus of the new one.
fn set_focus(surface: &Rc<Surface>, view: Option<&NshView>) {
    if let Some(target) = view
        && !can_hold_focus(surface, target)
    {
        return;
    }
    if let Some(view) = view {
        // A custom view of this window gives its keyboard focus to the
        // field, as the field's gives way to the view's
        // (`crate::keyboard`).
        crate::keyboard::blur_window(surface, crate::app_window::window_of(surface, view));
    }
    if view.is_some() {
        FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().auto_focus = None);
    }
    let old = focused_view(surface);
    set_changing(surface, true);
    if old.as_ref() != view {
        let moved_to = view.is_some();
        move_focus(surface, old, view);
        if wants_text(surface) && surface.events_handled() < surface.events_sent() {
            arm(surface);
        } else if moved_to && !behind(surface) && !has_pending(surface) {
            disarm(surface);
        }
    } else if let Some(target) = view {
        crate::native::take_keyboard(surface, crate::app_window::window_of(surface, target));
    }
    set_changing(surface, false);
    flush_pending(surface);
}

fn set_changing(surface: &Surface, changing: bool) {
    FOCUS.with(|f| {
        f.borrow_mut().entry(surface.key()).or_default().changing = changing;
    });
}

fn move_focus(surface: &Rc<Surface>, old: Option<NshView>, view: Option<&NshView>) {
    surface.terminal_focus_generation.set(
        surface
            .terminal_focus_generation
            .get()
            .checked_add(1)
            .expect("native focus generation exhausted"),
    );
    surface.chrome.context_area.take();
    if let Some(old) = &old {
        if let Some(input) = input_of(old) {
            #[cfg(feature = "terminal")]
            cancel_terminal_preedit(&input);
            if input.is_composing() {
                // What is composed stays, where it was typed.
                notify_composition(surface, old, CPS_COMPLETE);
            }
            input.focused.set(false);
            input.dragging.set(false);
            input.composing.set(None);
            input.select_on_up.set(false);
            input.with_editor(|e| e.set_focus(false));
            process(surface, old, &input);
            report_composition(surface, old, &input);
        }
        FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().view = None);
        crate::input::set_state(surface, old, state::FOCUSED, false);
        send(surface, old, EventKind::Blur, || EventPayload::None);
        old.changed();
    }
    if let Some(view) = view {
        let window = crate::app_window::window_of(surface, view);
        // SetFocus sends WM_SETFOCUS synchronously. Let it update the active
        // window before it can see the new field and activate its editor.
        crate::native::take_keyboard(surface, window);
        FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().view = Some(view.clone()));
        if let Some(input) = input_of(view) {
            input.focused.set(true);
            input.record_retries.set(0);
            input.active.set(window_active_in(surface, window));
            input.wake_caret();
            input.follow(view);
            update_ime(surface);
            if input.active.get() {
                input.with_editor(|e| e.set_focus(true));
            }
            process(surface, view, &input);
        }
        crate::input::set_state(surface, view, state::FOCUSED, true);
        send(surface, view, EventKind::Focus, || EventPayload::None);
        // The scroll views around bring the field into view.
        crate::scroll::reveal(surface, view);
        crate::access::focus_changed(surface, view);
        view.changed();
    }
    update_ime(surface);
    blink::update();
}

pub(crate) fn arm(surface: &Surface) {
    let after = surface.events_sent();
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.armed = true;
        focus.after = after;
    });
}

fn behind(surface: &Surface) -> bool {
    let after = FOCUS.with(|f| f.borrow().get(&surface.key()).map_or(0, |f| f.after));
    surface.events_handled() < after
}

#[cfg(test)]
pub(crate) fn arm_behind_for_test(surface: &Surface) {
    let after = surface.events_handled() + 1;
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.armed = true;
        focus.after = after;
    });
}

#[cfg(test)]
pub(crate) fn clear_behind_for_test(surface: &Surface) {
    let handled = surface.events_handled();
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.after = handled;
        }
    });
}

pub(crate) fn engine_caught_up(surface: &Rc<Surface>) {
    if is_armed(surface) && !behind(surface) {
        flush_pending(surface);
        let has_auto = FOCUS.with(|f| {
            f.borrow()
                .get(&surface.key())
                .is_some_and(|focus| focus.auto_focus.is_some() || focus.changing)
        });
        if !behind(surface) && !has_pending(surface) && !has_auto {
            disarm(surface);
        }
    }
}

pub(crate) fn hold_key(surface: &Surface, event: &KeyEvent) -> bool {
    let vk = event.vk;
    let edits = matches!(
        vk,
        x if x == VK_RETURN.0
            || x == VK_BACK.0
            || x == VK_DELETE.0
            || x == 0x09
            || x == VK_LEFT.0
            || x == VK_RIGHT.0
            || x == VK_UP.0
            || x == VK_DOWN.0
            || x == VK_HOME.0
            || x == VK_END.0
            || x == VK_PRIOR.0
            || x == VK_NEXT.0
            || (0x70..=0x87).contains(&x)
    );
    let chord = crate::keyboard::holds_shortcut(event) && !crate::input::is_modifier(vk);
    if is_replaying(surface) || (event.down && !(edits || chord)) || !is_armed(surface) {
        return false;
    }
    let waiting_for_engine = behind(surface);
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let Some(focus) = map.get_mut(&surface.key()) else {
            return false;
        };
        if focus.pending.is_empty()
            && !waiting_for_engine
            && focus.auto_focus.is_none()
            && !focus.changing
        {
            return false;
        }
        let window = surface.input_root().id();
        if !event.down
            && !focus
                .pending
                .iter()
                .rev()
                .find_map(|held| match held {
                    Held::Key {
                        window: held_window,
                        event: key,
                    } if *held_window == window && key.vk == vk => Some(key.down),
                    _ => None,
                })
                .unwrap_or(false)
        {
            return false;
        }
        // `input::key` drops the translated `WM_CHAR` once when holding a key
        // down; clear `translated` so replaying through `keymap::key` does not
        // pop an unrelated `WM_CHAR` from the Win32 queue a second time.
        let mut held = *event;
        if held.down {
            held.translated = false;
        }
        focus.pending.push_back(Held::Key {
            window,
            event: held,
        });
        true
    })
}

/// Drops any queued input and active-window state belonging to a closed or
/// removed window `window`.
pub(crate) fn forget_window(surface: &Surface, window: NodeId) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.pending.retain(|held| match held {
                Held::Char { window: w, .. } | Held::Key { window: w, .. } => *w != window,
                #[cfg(feature = "terminal")]
                Held::Paste(_) | Held::TerminalComposition { .. } => true,
            });
            if focus.active == ActiveWindow::Window(window) {
                focus.active = ActiveWindow::None;
            }
        }
    });
}

pub(crate) fn removing(surface: &Rc<Surface>, view: &NshView) {
    if crate::app_window::is_window(surface, view.id()) {
        forget_window(surface, view.id());
    }
    let inside = |candidate: &NshView| {
        let mut at = Some(candidate.clone());
        while let Some(node) = at {
            if node == *view {
                return true;
            }
            at = node.parent_view();
        }
        false
    };
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key())
            && focus.auto_focus.as_ref().is_some_and(inside)
        {
            focus.auto_focus = None;
        }
    });
    if let Some(old) = FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .and_then(|focus| focus.view.clone())
            .filter(inside)
    }) {
        set_changing(surface, true);
        move_focus(surface, Some(old), None);
        arm(surface);
        set_changing(surface, false);
    }
}

pub(crate) fn disarm(surface: &Surface) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.pending.clear();
            focus.armed = false;
        }
    });
}

pub(crate) fn is_armed(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.changing || focus.armed)
    })
}

pub(crate) fn has_pending(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| !focus.pending.is_empty())
    })
}

pub(crate) fn has_pending_auto_focus(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.auto_focus.is_some())
    })
}

pub(crate) fn is_replaying(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.replaying)
    })
}

fn with_replaying(surface: &Surface, run: impl FnOnce()) {
    let prev = FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        std::mem::replace(&mut focus.replaying, true)
    });
    run();
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.replaying = prev;
        }
    });
}

fn queue_if_unsettled(surface: &Surface, operation: impl FnOnce() -> Held) -> bool {
    if is_replaying(surface) || !is_armed(surface) {
        return false;
    }
    let (changing, waits, has_auto) = FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .map_or((false, false, false), |focus| {
                (
                    focus.changing,
                    !focus.pending.is_empty(),
                    focus.auto_focus.is_some(),
                )
            })
    });
    if !changing && !waits && !has_auto && !behind(surface) {
        disarm(surface);
        return false;
    }
    FOCUS.with(|f| {
        f.borrow_mut()
            .entry(surface.key())
            .or_default()
            .pending
            .push_back(operation());
    });
    true
}

fn flush_pending(surface: &Rc<Surface>) {
    if !is_armed(surface) && !wants_text(surface) {
        disarm(surface);
    }
    let mut taken = false;
    loop {
        if behind(surface) {
            return;
        }
        let next = FOCUS.with(|f| {
            f.borrow_mut()
                .get_mut(&surface.key())
                .and_then(|focus| focus.pending.pop_front())
        });
        let Some(next) = next else {
            break;
        };
        let (ready, drop_stale) = match &next {
            Held::Char { window, .. } => {
                if wants_text_in(surface, *window) {
                    (true, false)
                } else {
                    let window_gone = *window != nsh_core::ROOT_ID
                        && crate::app_window::root_view(surface, *window).is_none();
                    let focused_elsewhere = match FOCUS
                        .with(|f| f.borrow().get(&surface.key()).map(|focus| focus.active))
                    {
                        Some(ActiveWindow::Window(active)) => active != *window,
                        Some(ActiveWindow::None) => false,
                        Some(ActiveWindow::Any) | None => wants_text(surface),
                    };
                    (false, window_gone || focused_elsewhere)
                }
            }
            #[cfg(feature = "terminal")]
            Held::Paste(_) | Held::TerminalComposition { .. } => (wants_text(surface), false),
            Held::Key { window, .. } => {
                let window_gone = *window != nsh_core::ROOT_ID
                    && crate::app_window::root_view(surface, *window).is_none();
                (!window_gone, window_gone)
            }
        };
        if !ready {
            if drop_stale {
                taken = true;
                continue;
            }
            if is_armed(surface) {
                FOCUS.with(|f| {
                    f.borrow_mut()
                        .entry(surface.key())
                        .or_default()
                        .pending
                        .push_front(next);
                });
            }
            return;
        }
        with_replaying(surface, || match next {
            Held::Char { window, text } => {
                with_input_window(surface, window, || char_input_now(surface, &text));
            }
            Held::Key { window, event } => {
                with_input_window(surface, window, || {
                    crate::input::key_now(surface, event);
                });
            }
            #[cfg(feature = "terminal")]
            Held::Paste(content) => terminal_paste_now(surface, content),
            #[cfg(feature = "terminal")]
            Held::TerminalComposition {
                expected,
                commit,
                preedit,
                selection,
                active,
            } => {
                if focused(surface).map(|v| v.id()) == Some(expected.0)
                    && surface.terminal_focus_generation.get() == expected.1
                {
                    terminal_composition_now(surface, &commit, &preedit, selection, active);
                }
            }
        });
        taken = true;
    }
    if taken && !behind(surface) && !has_pending_auto_focus(surface) {
        disarm(surface);
    }
}

fn with_input_window(surface: &Surface, window: NodeId, run: impl FnOnce()) {
    if surface.input_root().id() == window {
        run();
        return;
    }
    if window == nsh_core::ROOT_ID {
        struct MainRootGuard<'a> {
            surface: &'a Surface,
            outer: Option<NshView>,
        }
        impl Drop for MainRootGuard<'_> {
            fn drop(&mut self) {
                *self.surface.input_root.borrow_mut() = self.outer.take();
            }
        }
        let outer = surface.input_root.replace(None);
        let _guard = MainRootGuard { surface, outer };
        run();
    } else if let Some(_root) = crate::app_window::enter(surface, window) {
        run();
    }
}

// --- The IME -----------------------------------------------------------------

/// Enables the IME on the window showing the focused editable, non-secure
/// field (while that window is active) and on the host window RichEdit reads
/// its input context from, and detaches it from every other window of the
/// surface.
fn update_ime(surface: &Surface) {
    let shown = FOCUS
        .with(|f| f.borrow().get(&surface.key()).and_then(|f| f.view.clone()))
        .filter(|v| {
            window_active_in(surface, crate::app_window::window_of(surface, v))
                && input_of(v).is_some_and(|input| {
                    let c = input.config.borrow();
                    c.editable && !c.secure
                })
        })
        .map(|v| crate::app_window::hwnd_showing(surface, &v));
    let host = surface.display_hwnd();
    if surface.portal.get().is_some() && !window_active_in(surface, nsh_core::ROOT_ID) {
        return;
    }
    for hwnd in crate::app_window::hwnds(surface).into_iter().chain([host]) {
        if hwnd.is_invalid() {
            continue;
        }
        // A host mounting another field must leave the focused plugin's
        // IME association alone. Both editors share the same real HWND.
        let window = crate::window::app_window_root(hwnd).unwrap_or(nsh_core::ROOT_ID);
        if crate::keyboard::focused_plugin(surface, window).is_some() {
            continue;
        }
        let on = shown.is_some_and(|w| hwnd == w || hwnd == host);
        // SAFETY: plain calls on the surface's live windows; a null context
        // with no flags detaches the IME, IACE_DEFAULT restores the window's own.
        unsafe {
            let _ = ImmAssociateContextEx(hwnd, HIMC::default(), if on { IACE_DEFAULT } else { 0 });
        }
    }
}

/// `Command::CommitComposition`: the IME finishes what it composes, as when
/// the field loses the focus, and the end applies a value JS wrote during
/// the composition. With such a value it drops it instead (`CPS_CANCEL`) and
/// the value replaces it: the commit would be a newer edit, which leaves the
/// value stale.
pub(crate) fn commit_composition(view: &NshView) {
    let Some(input) = input_of(view) else {
        return;
    };
    if !input.is_composing() {
        return;
    }
    let Some(surface) = surface_of(view) else {
        return;
    };
    let action = if input.pending.borrow().is_some() {
        CPS_CANCEL
    } else {
        CPS_COMPLETE
    };
    notify_composition(&surface, view, action);
    process(&surface, view, &input);
    view.changed();
}

#[cfg(test)]
struct CompositionRecorder {
    log: Vec<(isize, NOTIFY_IME_INDEX)>,
    reply: fn(&Surface, HWND),
}

#[cfg(test)]
thread_local! {
    static COMPOSITION_NOTIFICATIONS: RefCell<Option<CompositionRecorder>> =
        const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn record_composition_notifications_for_test<T>(
    dispatch_end: bool,
    f: impl FnOnce() -> T,
) -> (T, Vec<(HWND, NOTIFY_IME_INDEX)>) {
    let reply: fn(&Surface, HWND) = if dispatch_end {
        |surface, hwnd| {
            let surface = Surface::by_key(surface.key()).unwrap();
            let _ = ime(&surface, hwnd, WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
        }
    } else {
        |_, _| {}
    };
    with_ime_reply_for_test(reply, f)
}

#[cfg(test)]
pub(crate) fn with_ime_reply_for_test<T>(
    reply: fn(&Surface, HWND),
    f: impl FnOnce() -> T,
) -> (T, Vec<(HWND, NOTIFY_IME_INDEX)>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            COMPOSITION_NOTIFICATIONS.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
    COMPOSITION_NOTIFICATIONS.with(|slot| {
        *slot.borrow_mut() = Some(CompositionRecorder {
            log: Vec::new(),
            reply,
        });
    });
    let _reset = Reset;
    let result = f();
    let recorded = COMPOSITION_NOTIFICATIONS.with(|slot| {
        slot.borrow_mut()
            .take()
            .map(|recorder| {
                recorder
                    .log
                    .into_iter()
                    .map(|(raw, action)| (HWND(raw as *mut _), action))
                    .collect()
            })
            .unwrap_or_default()
    });
    (result, recorded)
}

#[cfg(test)]
pub(crate) fn start_ime_composition_for_test(surface: &Rc<Surface>, view: &NshView) {
    let hwnd = composition_hwnd(surface, view);
    let _ = ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
}

fn composition_hwnd(surface: &Surface, view: &NshView) -> HWND {
    let shown = crate::app_window::hwnd_showing(surface, view);
    if shown != surface.hwnd() {
        return shown;
    }
    if let Some(input) = input_of(view)
        && let Some(editor_hwnd) = input.with_editor(Editor::shown_in)
        && !editor_hwnd.is_invalid()
        && crate::app_window::hwnds(surface).contains(&editor_hwnd)
    {
        return editor_hwnd;
    }
    shown
}

/// Tells the IME to finish (`CPS_COMPLETE`) or drop (`CPS_CANCEL`) what it
/// composes on the window showing `view`.
fn notify_composition(surface: &Surface, view: &NshView, action: NOTIFY_IME_INDEX) {
    #[cfg(feature = "dev")]
    if end_test_composition(surface, action == CPS_CANCEL) {
        return;
    }
    let hwnd = composition_hwnd(surface, view);
    if hwnd.is_invalid() {
        return;
    }
    let _target = crate::window::notifying_plugin(hwnd, surface);
    #[cfg(test)]
    let reply = COMPOSITION_NOTIFICATIONS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let recorder = slot.as_mut()?;
        recorder.log.push((hwnd.0 as isize, action));
        Some(recorder.reply)
    });
    // SAFETY: the context is released after use.
    unsafe {
        let himc = ImmGetContext(hwnd);
        if !himc.is_invalid() {
            let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, action, 0);
            let _ = ImmReleaseContext(hwnd, himc);
        }
    }
    #[cfg(test)]
    if let Some(reply) = reply {
        reply(surface, hwnd);
    }
}

/// Ends the composition the test agent opened in the focused field, as the
/// IME would: committing what it composed, or (`cancel`) dropping it.
/// `false` when the field has none.
#[cfg(feature = "dev")]
fn end_test_composition(surface: &Surface, cancel: bool) -> bool {
    let Some(view) = focused(surface) else {
        return false;
    };
    let Some(input) = input_of(&view) else {
        return false;
    };
    if !input.test_composing.replace(false) {
        return false;
    }
    if cancel {
        let (start, end) = test_marked(&input);
        input.send(EM_SETSEL, start as usize, end as isize);
        replace_selection(&input, "");
    }
    input.with_editor(Editor::end_composition);
    // What the IME's `WM_IME_ENDCOMPOSITION` would report.
    process(surface, &view, &input);
    view.changed();
    true
}

/// The UTF-16 range of the composition in progress (the selection when
/// none).
#[cfg(feature = "dev")]
fn test_marked(input: &InputState) -> (u32, u32) {
    match input.composing.get() {
        Some((start, from_end)) => {
            let len = input.units().len() as u32;
            (start, len.saturating_sub(from_end).max(start))
        }
        None => input.selection(),
    }
}

/// The test agent's input method: composes `text` in the focused field, in
/// place of what it composed, as marked text RichEdit holds (the app hears
/// `onCompositionChange`, not `onChangeText`); empty, the composition ends
/// with nothing committed. A return, an Escape or `commitComposition`
/// ends it as they end an IME's.
#[cfg(feature = "dev")]
pub(crate) fn compose_focused(surface: &Surface, text: &str) -> Result<(), String> {
    let view = focused_in(surface, surface.input_root().id()).ok_or("no input has the focus")?;
    let input = input_of(&view).ok_or("the focused view is no input")?;
    if !input.config.borrow().editable {
        return Err("the focused input is read-only".into());
    }
    if input.is_composing() && !input.test_composing.get() {
        return Err("an input method composes in the field already".into());
    }
    if !input.test_composing.get() && text.is_empty() {
        // No composition to end.
        return Ok(());
    }
    if !input.test_composing.replace(true) {
        input.with_editor(Editor::start_composition);
    } else {
        let (start, end) = test_marked(&input);
        input.send(EM_SETSEL, start as usize, end as isize);
    }
    replace_selection(&input, text);
    if text.is_empty() {
        input.test_composing.set(false);
        input.with_editor(Editor::end_composition);
    }
    process(surface, &view, &input);
    view.changed();
    Ok(())
}

/// Keeps the focused field's RichEdit / IME geometry aligned when an ancestor
/// scroll view moves, even if the field has scrolled out of the viewport and
/// its `draw()` is culled.
pub(crate) fn focused_scrolled(surface: &Surface) {
    if let Some(view) = focused(surface)
        && let Some(input) = input_of(&view)
    {
        input.follow(&view);
    }
}

/// IME messages, which RichEdit handles for the focused field (it draws
/// the composition in place and places the candidates at its caret);
/// `None` for default handling.
pub(crate) fn ime(
    surface: &Rc<Surface>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if surface.input_paused.get() && !surface.blurring_for_pause.get() && !is_replaying(surface) {
        return Some(LRESULT(0));
    }
    let window = if surface.portal.get().is_some() && hwnd == surface.display_hwnd() {
        nsh_core::ROOT_ID
    } else {
        crate::window::app_window_root(hwnd).unwrap_or(nsh_core::ROOT_ID)
    };
    let view = focused_in(surface, window)?;
    let input = input_of(&view)?;
    let lparam = if msg == WM_IME_SETCONTEXT {
        // The composition is drawn in the field, not in the IME's own
        // window.
        LPARAM(lparam.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize))
    } else {
        lparam
    };
    if matches!(msg, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION) {
        input.follow(&view);
    }
    let (result, handled) = input.send(msg, wparam.0, lparam.0);
    if matches!(
        msg,
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION
    ) {
        input.wake_caret();
        if input.editor.borrow().is_some() {
            process(surface, &view, &input);
        } else if msg == WM_IME_ENDCOMPOSITION
            && !input.is_composing()
            && (input.pending_gdi.get().is_some()
                || input.font_generation.get() != crate::text::font_generation())
        {
            input.apply_formats();
            view.changed();
        }
    }
    if handled {
        Some(result)
    } else {
        // SAFETY: default handling of the window's message.
        Some(unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
    }
}

// --- Edits and events ----------------------------------------------------------

/// Sends `kind` if JS listens to it.
fn send(
    surface: &Surface,
    view: &NshView,
    kind: EventKind,
    payload: impl FnOnce() -> EventPayload,
) {
    let (id, listens) = {
        let s = view.state();
        (s.id, s.events.contains(kind))
    };
    if listens {
        surface.event(id, kind, payload());
    }
}

fn key_press(surface: &Surface, view: &NshView, key: &str) {
    send(surface, view, EventKind::KeyPress, || {
        EventPayload::Map(vec![("key", PayloadValue::Str(key.to_owned()))])
    });
}

/// Reports the selection if it moved and JS listens, then the caret.
fn report_selection(surface: &Surface, view: &NshView, input: &InputState) {
    if view.state().events.contains(EventKind::SelectionChange) {
        let range = input.selection();
        if input.reported.replace(range) != range {
            send(surface, view, EventKind::SelectionChange, || {
                EventPayload::Map(vec![
                    ("start", PayloadValue::Number(range.0 as f64)),
                    ("end", PayloadValue::Number(range.1 as f64)),
                ])
            });
        }
    }
    report_caret(surface, view, input);
}

/// `onCaretMove` if the caret moved (with the selection, or as the text
/// scrolled or wrapped again) and JS listens.
fn report_caret(surface: &Surface, view: &NshView, input: &InputState) {
    // Only an input that edits shows a caret.
    if !input.focused.get() || !view.state().events.contains(EventKind::CaretMove) {
        return;
    }
    let caret: Bounds<Points> = caret_bounds(view, input);
    if input.reported_caret.replace(caret) != caret {
        send(surface, view, EventKind::CaretMove, || {
            EventPayload::caret(caret)
        });
    }
}

/// The caret in the input view's coordinates (`onCaretMove`'s `bounds`).
fn caret_bounds(view: &NshView, input: &InputState) -> Bounds<Points> {
    let Some((x, y, w, h)) = input.caret_rect() else {
        return Bounds::default();
    };
    let content = content_rect(view, input);
    Bounds {
        origin: Point::new(content.origin.x + Points(x), content.origin.y + Points(y)),
        size: Size::new(Points(w), Points(h)),
    }
}

/// Reports the composition if it started, changed or ended since last
/// reported (and JS listens).
fn report_composition(surface: &Surface, view: &NshView, input: &InputState) {
    let now = input.composed_text();
    if *input.composed.borrow() != now {
        input.composed.replace(now.clone());
        let shown = now.as_ref().map(|_| input.text());
        surface.control(|c| c.input_composing(view.id(), shown));
        send(surface, view, EventKind::CompositionChange, || {
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(now.is_some())),
                ("text", PayloadValue::Str(now.unwrap_or_default())),
            ])
        });
    }
}

/// Reports the committed text with a new edit count if it differs from what
/// the engine has.
fn report_text(surface: &Surface, view: &NshView, input: &InputState) -> bool {
    let text = input.committed_text();
    if *input.reported_text.borrow() == text {
        return false;
    }
    let count = input.count.get() + 1;
    input.count.set(count);
    input.reported_text.replace(text.clone());
    // Always reported: the engine keeps the text for layout and for
    // dropping stale values, whether JS listens or not.
    surface.event(
        view.id(),
        EventKind::ChangeText,
        EventPayload::Text { text, count },
    );
    true
}

/// Turns what RichEdit noted since the last time into the field's events:
/// a composition's end, a new composition's start, edits (the text, or what
/// is composed), the selection and the caret. Returns whether the text changed.
fn process(surface: &Surface, view: &NshView, input: &InputState) -> bool {
    let Some(notes) = input.with_editor(Editor::take_notes) else {
        return false;
    };
    let started = notes
        .composition_start
        .map(|(start, end, len)| (start, len.saturating_sub(end)));
    if let Some((start, end)) = notes.inserted {
        let merged = match input.pending_inserted.get() {
            Some((s, e)) => (s.min(start), e.max(end)),
            None => (start, end),
        };
        input.pending_inserted.set(Some(merged));
    }
    let mut changed = false;
    if notes.composition_end {
        // The commit's `onChangeText`, then the composition's end; any
        // composition started since belongs to the next span, not the commit.
        input.composing.set(started);
        changed = report_text(surface, view, input);
        input.composing.set(None);
        report_composition(surface, view, input);
    }
    if started.is_some() {
        input.composing.set(started);
    }
    if (notes.changed || started.is_some()) && !input.programmatic.get() {
        if input.composing.get().is_some() {
            report_composition(surface, view, input);
        } else {
            changed |= report_text(surface, view, input);
        }
    }
    if !input.is_composing() {
        let pending = input.pending.borrow_mut().take();
        if let Some((text, count)) = pending {
            set_value(view, input, &text, count);
        }
        let target_lcid = locale_to_lcid(input.config.borrow().locale);
        if input.pending_gdi.get().is_some()
            || input.font_generation.get() != crate::text::font_generation()
            || input.applied_lcid.get() != target_lcid
        {
            input.apply_formats();
        }
        if let Some(lcid) = target_lcid
            && let Some((start, end)) = input.pending_inserted.take()
        {
            // RichEdit stamps the active keyboard layout's LCID onto newly
            // typed/committed runs; retarget only the exact native edit span.
            input.with_editor(|e| e.set_range_lcid(start, end, lcid));
        } else {
            input.pending_inserted.set(None);
        }
    }
    if (notes.changed || notes.composition_end) && !input.is_composing() {
        input.apply_fallback_faces();
    }
    input.record_retries.set(0);
    if notes.changed || notes.composition_end {
        input.with_editor(Editor::invalidate_empty);
        input.follow_limit();
    }
    if (notes.changed || notes.selection) && !input.is_composing() {
        input.with_editor(Editor::clamp_selection);
    }
    input.keep_left();
    if notes.changed || notes.composition_end {
        input.invalidate_native_line();
        input.with_editor(|e| input.update_client_on(e));
    }
    // An editor's sink reports its document's changes instead (from its
    // accessibility value, `crate::access`): its own text is the keyboard's.
    let sink = crate::access::is_editor_sink(&view.state());
    if (notes.changed || notes.composition_end)
        && !sink
        && !input.is_composing()
        && let Some(surface) = surface_of(view)
    {
        let value = if input.config.borrow().secure {
            String::new()
        } else {
            input.text()
        };
        crate::access::field_text_changed(&surface, view, &value);
    }
    if notes.changed || notes.selection {
        input.wake_caret();
        report_selection(surface, view, input);
        if !sink && let Some(surface) = surface_of(view) {
            crate::access::field_selection_changed(&surface, view);
        }
    } else {
        report_caret(surface, view, input);
    }
    input.report_scroll();
    view.changed();
    changed
}

/// Replaces the selection with `text`, cut to what `maxLength` leaves room
/// for ([`InputState::fit`]); undo takes it back.
fn replace_selection(input: &InputState, text: &str) {
    let wide: Vec<u16> = input.fit(text).encode_utf16().chain(Some(0)).collect();
    uncut(input, || {
        input.send(EM_REPLACESEL, 1, wide.as_ptr() as isize);
    });
}

/// Runs `insert`, an insertion of text [`InputState::fit`] cut already, with
/// RichEdit's limit lifted, so that its count of UTF-16 units does not cut
/// it again; then sets the limit for the text it made.
fn uncut(input: &InputState, insert: impl FnOnce()) {
    if input.config.borrow().max_length.is_none() {
        insert();
        return;
    }
    input.set_limit(i32::MAX as u32);
    insert();
    input.set_limit(input.limit());
}

/// The characters (Unicode scalar values) of UTF-16 `units`; an unpaired
/// surrogate counts as one.
fn char_count(units: &[u16]) -> usize {
    char::decode_utf16(units.iter().copied()).count()
}

/// RichEdit owns native clipboard commands; terminal hosts supply the
/// clipboard through their transport instead of the hidden window.
fn edit_command(surface: &Surface, input: &InputState, msg: u32, wparam: usize, lparam: isize) {
    #[cfg(feature = "terminal")]
    if surface.terminal_active.get().is_some() && matches!(msg, WM_COPY | WM_CUT) {
        let config = input.config.borrow();
        if !config.secure && (msg != WM_CUT || config.editable) {
            let (start, end) = input.selection();
            if start != end {
                let text = input.units();
                crate::system::set_clipboard_text(
                    surface.hwnd(),
                    &String::from_utf16_lossy(&text[start as usize..end as usize]),
                );
                if msg == WM_CUT {
                    input.send(WM_CLEAR, 0, 0);
                }
            }
        }
        return;
    }
    let _ = surface;
    input.send(msg, wparam, lparam);
}

/// Return submitted the input (`blur`: and unfocuses it).
fn submit(surface: &Rc<Surface>, view: &NshView, input: &InputState, blur: bool) {
    key_press(surface, view, "Enter");
    let text = input.text();
    let count = input.count.get();
    send(surface, view, EventKind::SubmitEditing, || {
        EventPayload::Text { text, count }
    });
    if blur {
        set_focus(surface, None);
    }
}

/// What a return with `modifiers` does in an input whose return does
/// `behavior`: `None` inserts a line break, `Some(blur)` submits (and
/// unfocuses). Shift+Return and Alt+Return break the line of a multiline
/// input that submits, as in desktop chat apps.
fn return_key(behavior: SubmitBehavior, multiline: bool, modifiers: Modifiers) -> Option<bool> {
    match behavior {
        _ if multiline && (modifiers.shift || modifiers.alt) => None,
        SubmitBehavior::Newline if multiline => None,
        SubmitBehavior::Submit => Some(false),
        SubmitBehavior::BlurAndSubmit | SubmitBehavior::Newline => Some(true),
    }
}

// --- Contracts -----------------------------------------------------------------

/// Sets up an input view.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    let input = InputState::new(surface, view);
    // Computed in set_focus / window_focus once attached to its window.
    input.active.set(false);
    view.state_mut().input = Some(input);
    // Nothing has the focus yet: typing must not open a composition.
    if focused(surface).is_none() {
        update_ime(surface);
    }
}

/// `Input`.
pub(crate) fn config(surface: &Rc<Surface>, view: &NshView, config: &InputConfig) {
    let Some(input) = input_of(view) else {
        return;
    };
    let (font_changed, editable_changed, secure_changed) = {
        let old = input.config.borrow();
        (
            old.style != config.style
                || old.multiline != config.multiline
                || old.locale != config.locale
                || input.font_generation.get() != crate::text::font_generation(),
            old.editable != config.editable || old.secure != config.secure,
            old.secure != config.secure,
        )
    };
    if font_changed {
        input.format.borrow_mut().take();
        input.font_line.set(None);
    }
    if secure_changed {
        input.drawn.borrow_mut().take();
    }
    if input.focused.get() && input.is_composing() && (!config.editable || config.secure) {
        notify_composition(
            surface,
            view,
            if config.secure {
                CPS_CANCEL
            } else {
                CPS_COMPLETE
            },
        );
        process(surface, view, &input);
    }
    input.record_retries.set(0);
    input.placeholder.borrow_mut().take();
    *input.config.borrow_mut() = config.clone();
    if input.scale.get() == 0.0 {
        input.scale.set(surface.scale());
    }
    input.apply_formats();
    if editable_changed && input.focused.get() {
        surface.terminal_focus_generation.set(
            surface
                .terminal_focus_generation
                .get()
                .checked_add(1)
                .expect("native focus generation exhausted"),
        );
        update_ime(surface);
    }
    let first = !input.configured.replace(true);
    if first && config.auto_focus {
        auto_focus(surface, view);
    }
    place(view, &input);
    // A built-in bar (newly) taking the indicator's place hears where the
    // text is now.
    input.reported_scroll.set(None);
    input.report_scroll();
    view.changed();
}

/// Focuses the field once it is on screen (the batch that made it may
/// insert it after configuring it).
fn auto_focus(surface: &Rc<Surface>, view: &NshView) {
    if can_hold_focus(surface, view) {
        return focus_selecting(surface, view);
    }
    FOCUS.with(|f| {
        f.borrow_mut().entry(surface.key()).or_default().auto_focus = Some(view.clone());
    });
}

pub(crate) fn end_batch(surface: &Rc<Surface>) {
    let view = FOCUS.with(|f| {
        f.borrow_mut()
            .get_mut(&surface.key())
            .and_then(|focus| focus.auto_focus.take())
    });
    let Some(view) = view else { return };
    if surface.view(view.id()).as_ref() != Some(&view) {
        return;
    }
    if can_hold_focus(surface, &view) {
        focus_selecting(surface, &view);
    } else {
        FOCUS.with(|f| {
            f.borrow_mut().entry(surface.key()).or_default().auto_focus = Some(view);
        });
    }
}

/// The content box in the view.
fn content_rect(view: &NshView, input: &InputState) -> Bounds<Points> {
    input.content.get().unwrap_or_else(|| {
        let f = view.state().frame;
        Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: f.size.width,
                height: f.size.height,
            },
        }
    })
}

/// Hosts the field at the content box.
fn place(view: &NshView, input: &Rc<InputState>) {
    let content = content_rect(view, input);
    if content.size.width.0 <= 0.0 || content.size.height.0 <= 0.0 {
        return;
    }
    input.follow(view);
    let item: Rc<dyn Hosted> = input.clone();
    view.set_native(&item, content);
}

/// `InputValue`: JS's text, unless the user typed since JS saw `count`.
/// While the IME composes, the value waits for the composition to end
/// (the newest one; whether it is stale is decided then). True when it
/// is dropped as stale now: a selection JS set with it is stale too.
pub(crate) fn value(view: &NshView, text: &str, count: u32) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if input.is_composing() {
        input.pending.replace(Some((text.to_owned(), count)));
        return false;
    }
    let stale = count < input.count.get();
    set_value(view, &input, text, count);
    stale
}

/// Applies JS's `text` unless the user edited since JS saw `count`. The
/// caret goes to the end of the new text.
fn set_value(view: &NshView, input: &InputState, text: &str, count: u32) {
    if count < input.count.get() {
        return;
    }
    if input.text() == text {
        input.reported_text.replace(text.to_owned());
        return;
    }
    if input.editor.borrow().is_none() {
        return;
    }
    input.record_retries.set(0);
    input.invalidate_native_line();
    input.programmatic.set(true);
    // The app's value is never cut to `maxLength`, as on every platform.
    uncut(input, || {
        input.with_editor(|e| e.set_text(text));
    });
    if !text.is_empty()
        && let Some(lcid) = input.applied_lcid.get()
    {
        let len = text.encode_utf16().count() as u32;
        input.with_editor(|e| e.set_range_lcid(0, len, lcid));
    }
    // `process` below may not run (no surface yet, e.g. the first value).
    input.apply_fallback_faces();
    input.send(EM_SETSEL, usize::MAX >> 1, -1);
    input.with_editor(Editor::clamp_selection);
    input.programmatic.set(false);
    input.reported_text.replace(input.text());
    if let Some(surface) = surface_of(view) {
        process(&surface, view, input);
    } else {
        input.with_editor(Editor::take_notes);
    }
    view.changed();
}

/// The view's animated values changed (a frame of a native animation):
/// the text takes an animated color.
pub(crate) fn animated(view: &NshView) {
    let (input, color) = {
        let s = view.state();
        let Some(input) = s.input.clone() else { return };
        (input, s.anim.color)
    };
    if input.anim_color.replace(color) != color {
        input.apply_formats();
        view.changed();
    }
}

/// `InputContent`: where the text goes inside the view.
pub(crate) fn content(view: &NshView, content: Bounds<Points>) {
    let Some(input) = input_of(view) else {
        return;
    };
    input.content.set(Some(content));
    place(view, &input);
    if input.focused.get()
        && let Some(surface) = surface_of(view)
    {
        report_caret(&surface, view, &input);
    }
}

/// An input accessory inserted into `parent`. There is no software
/// keyboard to show it over on the desktop, so it stays unmounted.
pub(crate) fn accessory(_surface: &Rc<Surface>, _parent: &NshView, child: &NshView) {
    log::debug!("input accessory {} is not shown on Windows", child.id());
}

/// The surface of an input view.
fn surface_of(view: &NshView) -> Option<Rc<Surface>> {
    let key = view.state().input.as_ref()?.surface;
    Surface::by_key(key)
}

/// `focus()`.
pub(crate) fn focus(view: &NshView) {
    if let Some(surface) = surface_of(view) {
        focus_selecting(&surface, view);
    }
}

/// Focuses `view` without a press (`focus()`, `autoFocus`): with
/// `selectTextOnFocus`, its whole text selected as the focus arrives. A
/// press's own handling decides after it ([`pointer`]); Tab selects all
/// anyway ([`tab_to`]).
fn focus_selecting(surface: &Rc<Surface>, view: &NshView) {
    let arrives = focused(surface).as_ref() != Some(view);
    set_focus(surface, Some(view));
    if arrives
        && let Some(input) = input_of(view)
        && input.focused.get()
        && input.config.borrow().select_text_on_focus
    {
        input.select_all();
        process(surface, view, &input);
    }
}

#[cfg(test)]
pub(crate) fn focus_view(surface: &Rc<Surface>, view: &NshView) {
    set_focus(surface, Some(view));
}

/// `blur()`.
pub(crate) fn blur(view: &NshView) {
    if let Some(surface) = surface_of(view)
        && focused(&surface).as_ref() == Some(view)
    {
        set_focus(&surface, None);
    }
}

/// Blurs whatever field has the focus.
pub(crate) fn blur_all(surface: &Rc<Surface>) {
    FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().auto_focus = None);
    set_focus(surface, None);
    if !has_pending(surface) {
        disarm(surface);
    }
}

/// Focuses `view`, reached with Tab: as in Windows' dialogs, its text is
/// selected.
pub(crate) fn tab_to(view: &NshView) {
    let Some(surface) = surface_of(view) else {
        return;
    };
    set_focus(&surface, Some(view));
    if let Some(input) = input_of(view)
        && input.focused.get()
        && !input.config.borrow().caret_hidden
    {
        input.select_all();
        process(&surface, view, &input);
    }
}

/// `setSelection` (UTF-16 offsets).
pub(crate) fn set_selection(view: &NshView, start: u32, end: u32) {
    let Some(input) = input_of(view) else {
        return;
    };
    // An editor's sink: the offsets are the document's, not the sink's.
    if crate::access::is_editor_sink(&view.state()) {
        return;
    }
    let mut range = windows::Win32::UI::Controls::RichEdit::CHARRANGE {
        cpMin: start.min(i32::MAX as u32) as i32,
        cpMax: end.min(i32::MAX as u32) as i32,
    };
    input.send(EM_EXSETSEL, 0, &mut range as *mut _ as isize);
    input.with_editor(Editor::clamp_selection);
    if input.focused.get() {
        input.wake_caret();
    }
    if let Some(surface) = surface_of(view) {
        process(&surface, view, &input);
    }
    view.changed();
}

/// Characters typed (`WM_CHAR`, the script's `type`). Control characters
/// are keys ([`key`] handles Return, Backspace and Tab).
pub(crate) fn char_input(surface: &Rc<Surface>, text: &str) {
    if surface.input_paused.get() && !surface.blurring_for_pause.get() && !is_replaying(surface) {
        return;
    }
    let window = surface.input_root().id();
    if queue_if_unsettled(surface, || Held::Char {
        window,
        text: text.to_owned(),
    }) {
        return;
    }
    char_input_now(surface, text);
}

pub(crate) fn char_input_now(surface: &Rc<Surface>, text: &str) {
    let Some(view) = focused_in(surface, surface.input_root().id()) else {
        return;
    };
    let Some(input) = input_of(&view) else {
        return;
    };
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    if text.is_empty() || !input.config.borrow().editable {
        return;
    }
    input.follow(&view);
    let fit = input.fit(&text);
    uncut(&input, || type_text(&input, fit));
    let changed = process(surface, &view, &input);
    if changed {
        key_press(surface, &view, key_of(fit));
    }
}

/// Sends typed `text` to RichEdit: what the field's ANSI run covers (up to
/// U+00FF) as character messages, as the keyboard types it, and the rest
/// as a replacement of the selection.
/// RichEdit binds a font only to text it inserts as a whole: a character
/// message stays in the run at the caret, the field's ANSI run in its
/// Latin face, and Chinese there draws as boxes (#5631), while the same
/// text pasted (or committed by an IME) gets a face with its glyphs.
fn type_text(input: &InputState, text: &str) {
    let ansi = |c: char| (c as u32) <= 0xFF;
    let mut rest = text;
    while !rest.is_empty() {
        let latin = rest.find(|c: char| !ansi(c)).unwrap_or(rest.len());
        for c in rest[..latin].chars() {
            input.send(WM_CHAR, c as usize, 1);
        }
        rest = &rest[latin..];
        let other = rest.find(ansi).unwrap_or(rest.len());
        if other > 0 {
            let wide: Vec<u16> = rest[..other].encode_utf16().chain(Some(0)).collect();
            input.send(EM_REPLACESEL, 1, wide.as_ptr() as isize);
        }
        rest = &rest[other..];
    }
}

/// The window (`surface.input_root()`) got (or lost) the keyboard focus: the
/// focused field keeps the focus (an app in the background, or a window behind
/// another of the app's own, keeps its field), with its caret and editor active
/// only while its own window has the keyboard.
pub(crate) fn window_focus(surface: &Rc<Surface>, focused_window: bool) {
    window_focus_for(surface, surface.input_root().id(), focused_window);
}

/// Like [window_focus], naming window directly (for teardown paths where
/// window has already left surface.windows).
pub(crate) fn window_focus_for(surface: &Rc<Surface>, window: NodeId, focused_window: bool) {
    let active = FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let state = map.entry(surface.key()).or_default();
        if focused_window {
            state.active = ActiveWindow::Window(window);
        } else if state.active == ActiveWindow::Any || state.active == ActiveWindow::Window(window)
        {
            state.active = ActiveWindow::None;
        }
        state.active
    });
    if let Some(view) = focused(surface)
        && let Some(input) = input_of(&view)
    {
        let field_window = crate::app_window::window_of(surface, &view);
        let field_active = active.allows(field_window);
        if field_window == window || input.active.get() != field_active {
            input.active.set(field_active);
            input.dragging.set(false);
            input.select_on_up.set(false);
            input.caret_on.set(true);
            input.with_editor(|e| e.set_focus(field_active));
            process(surface, &view, &input);
            view.changed();
        }
    }
    if focused_window {
        update_ime(surface);
    }
    blink::update();
}

/// `lparam` of a mouse message at the window's client pixel `(x, y)`.
fn mouse_lparam(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as i32 as isize
}

/// A pointer event on input `view` (its coordinates); true when handled.
pub(crate) fn pointer(surface: &Rc<Surface>, view: &NshView, event: &ItemPointer) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if matches!(event.kind, PointerKind::Down) {
        let arrives = focused(surface).as_ref() != Some(view);
        // Focus scrolls RichEdit to its caret (the text's end after the
        // value was set); the press is hit against what shows, so the
        // field stays where it was until the press places the caret.
        let mut scroll = windows::Win32::Foundation::POINT::default();
        if arrives {
            input.send(EM_GETSCROLLPOS, 0, &mut scroll as *mut _ as isize);
        }
        set_focus(surface, Some(view));
        if arrives {
            input.send(EM_SETSCROLLPOS, 0, &mut scroll as *mut _ as isize);
        }
        // The press, sent to RichEdit after the focus arrived, places the
        // caret where it lands (or extends the selection, or starts a
        // drag): `selectTextOnFocus` waits for its release. A Shift or
        // double click selects for itself.
        input.select_on_up.set(
            arrives
                && input.focused.get()
                && input.config.borrow().select_text_on_focus
                && !event.modifiers.shift
                && event.clicks < 2,
        );
    }
    input.follow(view);
    let content = content_rect(view, &input);
    let (ox, oy) = input.origin.get();
    let s = input.scale.get().max(0.01);
    let x = ox + ((event.x - content.origin.x.0) * s).round() as i32;
    let y = oy + ((event.y - content.origin.y.0) * s).round() as i32;
    let mut keys = 0;
    if event.modifiers.shift {
        keys |= MK_SHIFT;
    }
    if event.modifiers.ctrl {
        keys |= MK_CONTROL;
    }
    let msg = match event.kind {
        PointerKind::Down => {
            if input.is_composing() {
                // What is composed is kept, where it was typed.
                notify_composition(surface, view, CPS_COMPLETE);
            }
            input.dragging.set(true);
            keys |= MK_LBUTTON;
            // RichEdit counts a third click itself (after a double one).
            if event.clicks == 2 {
                WM_LBUTTONDBLCLK
            } else {
                WM_LBUTTONDOWN
            }
        }
        PointerKind::Move => {
            if !input.dragging.get() {
                return false;
            }
            keys |= MK_LBUTTON;
            WM_MOUSEMOVE
        }
        PointerKind::Up | PointerKind::Cancel => {
            if !input.dragging.replace(false) {
                return false;
            }
            WM_LBUTTONUP
        }
        PointerKind::Leave => return false,
    };
    with_modifiers(event.modifiers, || {
        input.send(msg, keys, mouse_lparam(x, y));
    });
    if msg == WM_LBUTTONUP && input.select_on_up.take() {
        // A drag that selected a range keeps it.
        let (start, end) = input.selection();
        if start == end && matches!(event.kind, PointerKind::Up) {
            input.select_all();
        }
    }
    process(surface, view, &input);
    true
}

/// A wheel over input `view`: scrolls the lines of a multiline field that
/// do not fit. True when it scrolled (an outer scroll view does not).
pub(crate) fn wheel(view: &NshView, dy: f32) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if !input.multiline() {
        return false;
    }
    let Some((before, max)) = input.text_scroll() else {
        return false;
    };
    let s = input.scale.get().max(0.01);
    let to = (before as f32 + dy * s).round() as i32;
    // Up to the top; down to the last line, never further than it is.
    let y = if dy > 0.0 {
        to.min(max).max(before)
    } else {
        to.max(0)
    };
    if y == before {
        return false;
    }
    let mut at = windows::Win32::Foundation::POINT { x: 0, y };
    input.send(EM_SETSCROLLPOS, 0, &mut at as *mut _ as isize);
    input.with_editor(Editor::mark_visual_dirty);
    view.changed();
    input.report_scroll();
    if input.focused.get()
        && let Some(surface) = surface_of(view)
    {
        report_caret(&surface, view, &input);
    }
    true
}

/// Whether `view` is a multiline input, which scrolls its own text under
/// a vertical wheel ([`can_wheel`]).
pub(crate) fn scrolls_text(view: &NshView) -> bool {
    input_of(view).is_some_and(|i| i.multiline())
}

/// Whether multiline input `view` has lines left to scroll towards `dy`
/// (down when positive): a wheel over it scrolls its text before the
/// scroll views around it, as a textarea does in browsers and on macOS.
pub(crate) fn can_wheel(view: &NshView, dy: f32) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if dy == 0.0 || !input.multiline() {
        return false;
    }
    input
        .text_scroll()
        .is_some_and(|(at, max)| if dy > 0.0 { at < max } else { at > 0 })
}

/// `Command::ScrollTo` for a multiline input: scrolls its text to `y`,
/// clamped to the lines that do not fit (a built-in bar's drags).
pub(crate) fn scroll_to(view: &NshView, y: Points) {
    let Some(input) = input_of(view) else {
        return;
    };
    if !input.multiline() {
        return;
    }
    let s = input.scale.get().max(0.01);
    let mut at = windows::Win32::Foundation::POINT {
        x: 0,
        y: (y.0 * s).round().max(0.0) as i32,
    };
    input.send(EM_SETSCROLLPOS, 0, &mut at as *mut _ as isize);
    input.with_editor(Editor::mark_visual_dirty);
    view.changed();
    input.report_scroll();
    if input.focused.get()
        && let Some(surface) = surface_of(view)
    {
        report_caret(&surface, view, &input);
    }
}

/// Opens the edit menu of input `view` (`Command::OpenEditMenu`: a
/// component drawing its own selection, `RichEditor`'s) at the origin of
/// `bounds` (in the root view), offering `actions` with Windows' own
/// labels. Paste is the input's own paste (`onPaste`, as Ctrl+V's); the
/// others are reported as [`EventKind::EditAction`].
pub(crate) fn open_edit_menu(
    surface: &Rc<Surface>,
    view: &NshView,
    bounds: nsh_core::Bounds<Points>,
    actions: &[nsh_core::EditAction],
) {
    use nsh_core::{EditAction as A, desktop::MenuRole, element::PropEnum};

    use crate::chrome::{Action, LocalItem};
    crate::chrome::close_edit_menu(surface);
    let items: Vec<LocalItem> = [A::Cut, A::Copy, A::Paste, A::SelectAll]
        .into_iter()
        .filter(|a| actions.contains(a))
        .map(|a| {
            let role = match a {
                A::Cut => MenuRole::Cut,
                A::Copy => MenuRole::Copy,
                A::Paste => MenuRole::Paste,
                _ => MenuRole::SelectAll,
            };
            let target = view.clone();
            let action: Action = Rc::new(move |s: &Rc<Surface>| {
                if a == A::Paste {
                    if let Some(input) = input_of(&target) {
                        paste(s, &target, &input);
                    }
                    return;
                }
                s.event(
                    target.state().id,
                    EventKind::EditAction,
                    EventPayload::Map(vec![("action", PayloadValue::Str(a.js_name().into()))]),
                );
            });
            LocalItem::Item {
                role: Some(role),
                label: String::new(),
                enabled: true,
                action,
            }
        })
        .collect();
    if items.is_empty() {
        return;
    }
    let at = crate::keyboard::screen_point(surface, view, (bounds.origin.x.0, bounds.origin.y.0));
    crate::chrome::popup_edit_menu(surface, items, at);
}

/// A right click on field `view`, or the Menu key or Shift+F10 in it: it
/// takes the focus (keeping its selection) and shows Windows' edit menu,
/// each item RichEdit's own command, at `at` (in screen pixels) or at the
/// pointer.
pub(crate) fn context_menu(
    surface: &Rc<Surface>,
    view: &NshView,
    at: Option<windows::Win32::Foundation::POINT>,
) {
    use nsh_core::desktop::MenuRole;

    use crate::chrome::{Action, LocalItem};
    let Some(input) = input_of(view) else {
        return;
    };
    if focused(surface).as_ref() != Some(view) {
        set_focus(surface, Some(view));
    }
    let (editable, secure) = {
        let c = input.config.borrow();
        (c.editable, c.secure)
    };
    let (start, end) = input.selection();
    let len = input.units().len() as u32;
    let selected = start != end;
    let can_undo = input.send(EM_CANUNDO, 0, 0).0.0 != 0;
    let target = view.clone();
    let command = move |msg: u32, wparam: usize, lparam: isize| -> Action {
        let view = target.clone();
        Rc::new(move |s: &Rc<Surface>| {
            if let Some(input) = input_of(&view) {
                edit_command(s, &input, msg, wparam, lparam);
                process(s, &view, &input);
            }
        })
    };
    let paste_action: Action = {
        let view = view.clone();
        Rc::new(move |s: &Rc<Surface>| {
            if let Some(input) = input_of(&view) {
                paste(s, &view, &input);
            }
        })
    };
    let delete = surface.chrome.labels.borrow().delete.clone();
    let item =
        |role: Option<MenuRole>, label: &str, enabled: bool, action: Action| LocalItem::Item {
            role,
            label: label.to_owned(),
            enabled,
            action,
        };
    crate::chrome::popup_actions_at(
        surface,
        vec![
            item(
                Some(MenuRole::Undo),
                "",
                editable && can_undo,
                command(EM_UNDO, 0, 0),
            ),
            LocalItem::Separator,
            item(
                Some(MenuRole::Cut),
                "",
                editable && selected && !secure,
                command(WM_CUT, 0, 0),
            ),
            item(
                Some(MenuRole::Copy),
                "",
                selected && !secure,
                command(WM_COPY, 0, 0),
            ),
            item(
                Some(MenuRole::Paste),
                "",
                editable
                    && crate::system::clipboard_has_paste_payload(
                        view.state().events.contains(EventKind::Paste),
                    ),
                paste_action,
            ),
            item(
                None,
                delete.as_deref().unwrap_or("Delete"),
                editable && selected,
                command(WM_CLEAR, 0, 0),
            ),
            LocalItem::Separator,
            item(
                Some(MenuRole::SelectAll),
                "",
                len > 0 && !(start == 0 && end >= len),
                {
                    let view = view.clone();
                    Rc::new(move |s: &Rc<Surface>| {
                        if let Some(input) = input_of(&view) {
                            input.select_all();
                            process(s, &view, &input);
                        }
                    })
                },
            ),
        ],
        at,
        // At a corner of the field (the keyboard's menu): a right-to-left
        // layout's is its bottom-end one, which the menu opens leftwards from.
        at.is_some() && surface.mounter.try_borrow().is_ok_and(|m| m.rtl),
    );
}

/// Runs `f` with the keyboard state's Shift, Ctrl and Alt as `modifiers`
/// say (RichEdit reads them with `GetKeyState`): keys and clicks that do
/// not come from the keyboard (the test agent's, a menu's) carry theirs.
fn with_modifiers<R>(modifiers: Modifiers, f: impl FnOnce() -> R) -> R {
    let mut state = [0u8; 256];
    // SAFETY: a 256-byte buffer, as the call requires.
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return f();
    }
    let held = |vk: u16| state[vk as usize] & 0x80 != 0;
    let wanted = [
        (VK_SHIFT.0, modifiers.shift),
        (VK_CONTROL.0, modifiers.ctrl),
        (VK_MENU.0, modifiers.alt),
    ];
    if wanted.iter().all(|&(vk, on)| held(vk) == on) {
        return f();
    }
    let mut changed = state;
    for (vk, on) in wanted {
        if on {
            changed[vk as usize] |= 0x80;
        } else {
            changed[vk as usize] &= !0x80;
        }
    }
    // SAFETY: the thread's keyboard state, restored after the call.
    unsafe {
        let _ = SetKeyboardState(&changed);
        let r = f();
        let _ = SetKeyboardState(&state);
        r
    }
}

/// Sends RichEdit key `vk` as the keyboard would (down, then up).
fn send_key(input: &InputState, vk: u16, modifiers: Modifiers) {
    // SAFETY: a plain query.
    let scan = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC) };
    let extended = [
        VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_INSERT, VK_DELETE,
    ]
    .iter()
    .any(|k| k.0 == vk);
    let lparam = 1 | ((scan as isize) << 16) | if extended { 1 << 24 } else { 0 };
    with_modifiers(modifiers, || {
        input.send(WM_KEYDOWN, vk as usize, lparam);
        input.send(WM_KEYUP, vk as usize, lparam | (3 << 30));
    });
}

/// True when a Copy key (Ctrl+C, Ctrl+Insert) is for a selection outside the
/// field: it selects nothing itself, and a text or a selectable view of the
/// surface selects something.
fn copy_is_elsewhere(surface: &Surface, input: &InputState) -> bool {
    let (start, end) = input.selection();
    start == end
        && (crate::text::has_selection(surface) || crate::selectable_view::has_selection(surface))
}

/// Whether Copy and Select All take the text selected around the field
/// with the keyboard focus in `window` rather than the bindings of their
/// keys: the field has none of its own selected, as an Editor's keyboard
/// sink never has (nsh#6663).
pub(crate) fn copies_around(surface: &Surface, window: NodeId) -> bool {
    focused_in(surface, window)
        .and_then(|view| input_of(&view))
        .is_some_and(|input| copy_is_elsewhere(surface, &input))
}

/// A key for the focused field; true when handled.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    if !event.down {
        return false;
    }
    let Some(view) = focused_in(surface, surface.input_root().id()) else {
        return false;
    };
    let Some(input) = input_of(&view) else {
        return false;
    };
    let m = event.modifiers;
    let (editable, multiline) = {
        let c = input.config.borrow();
        (c.editable, c.multiline)
    };
    let vk = event.vk;
    input.follow(&view);
    // Keys RichEdit takes as they are.
    let forward = |input: &InputState| {
        send_key(input, vk, m);
        process(surface, &view, input);
        true
    };
    match vk {
        // Alt+Left goes back, from a field too (`navigation::key_pressed`).
        _ if (vk == VK_LEFT.0 || vk == VK_RIGHT.0) && !m.alt => forward(&input),
        _ if (vk == VK_HOME.0 || vk == VK_END.0) && !m.alt => forward(&input),
        _ if multiline
            && !m.alt
            && (vk == VK_UP.0 || vk == VK_DOWN.0 || vk == VK_PRIOR.0 || vk == VK_NEXT.0) =>
        {
            forward(&input)
        }
        _ if vk == VK_BACK.0 || vk == VK_DELETE.0 => {
            if !editable {
                return true;
            }
            let empty = input.units().is_empty();
            if vk == VK_DELETE.0 && m.shift && !m.ctrl {
                edit_command(surface, &input, WM_CUT, 0, 0);
            } else {
                send_key(&input, vk, m);
            }
            // Backspace in an empty field deletes nothing but is still a
            // key press; Shift+Delete cuts, which is no key press.
            let changed = process(surface, &view, &input);
            let cut = vk == VK_DELETE.0 && m.shift && !m.ctrl;
            if (changed || empty) && !cut {
                key_press(surface, &view, "Backspace");
            }
            true
        }
        _ if vk == VK_RETURN.0 => {
            if input.is_composing() {
                // The IME takes the return that commits a composition (it
                // comes as `VK_PROCESSKEY`); one that comes anyway only
                // commits it.
                notify_composition(surface, &view, CPS_COMPLETE);
                return true;
            }
            let behavior = input.config.borrow().submit();
            match return_key(behavior, multiline, m) {
                None => {
                    if editable {
                        replace_selection(&input, "\r");
                        if process(surface, &view, &input) {
                            key_press(surface, &view, "Enter");
                        }
                    }
                }
                Some(blur) => submit(surface, &view, &input, blur),
            }
            true
        }
        // Reported as on macOS and Linux; navigation then takes the focus
        // from the field (`navigation::key_pressed`).
        _ if vk == VK_ESCAPE.0 => {
            if input.is_composing() {
                notify_composition(surface, &view, CPS_CANCEL);
                return true;
            }
            if !m.ctrl && !m.alt && !event.repeat {
                key_press(surface, &view, "Escape");
            }
            false
        }
        _ if m.ctrl && !m.alt => match vk {
            // A copy with nothing selected in the field is for the selection
            // of the text around it, which goes on to `text::key` and
            // `selectable_view::key`: a chat's composer keeps the focus
            // while the messages above it are selected. What the field
            // selects itself still copies first.
            0x43 if copy_is_elsewhere(surface, &input) => false,
            _ if vk == VK_INSERT.0 && !m.shift && copy_is_elsewhere(surface, &input) => false,
            // Select all, copy, cut, undo: RichEdit's (a password copies
            // and cuts nothing).
            0x41 if !m.shift => {
                input.select_all();
                process(surface, &view, &input);
                true
            }
            0x41 => forward(&input),
            0x43 | 0x58 => {
                edit_command(
                    surface,
                    &input,
                    if vk == 0x43 { WM_COPY } else { WM_CUT },
                    0,
                    0,
                );
                process(surface, &view, &input);
                true
            }
            _ if vk == VK_INSERT.0 && !m.shift => {
                edit_command(surface, &input, WM_COPY, 0, 0);
                process(surface, &view, &input);
                true
            }
            0x56 => {
                if editable {
                    paste(surface, &view, &input);
                }
                true
            }
            0x5A if !m.shift => {
                if editable {
                    input.send(EM_UNDO, 0, 0);
                    process(surface, &view, &input);
                }
                true
            }
            0x59 | 0x5A => {
                if editable && input.send(EM_CANREDO, 0, 0).0.0 != 0 {
                    input.send(EM_REDO, 0, 0);
                    process(surface, &view, &input);
                }
                true
            }
            _ => false,
        },
        _ if vk == VK_INSERT.0 && m.shift && !m.ctrl => {
            if editable {
                paste(surface, &view, &input);
            }
            true
        }
        _ => false,
    }
}

/// A paste (Ctrl+V, Shift+Insert, the menu): reports what the clipboard
/// holds (`onPaste`) if the app listens, then inserts its text as
/// `pasteBehavior` says. The clipboard is read only here, on the user's
/// paste.
fn paste(surface: &Surface, view: &NshView, input: &InputState) {
    let text = crate::system::clipboard_text();
    let mut paste = nsh_core::PasteEvent::new(text.unwrap_or_default());
    if view.state().events.contains(EventKind::Paste) {
        paste.html = crate::system::clipboard_html().unwrap_or_default();
        let (uris, image) = crate::system::clipboard_paste_files();
        paste.uris = uris;
        if let Some(image) = image {
            paste.files.push(nsh_core::PastedFile::image(image));
        }
    }
    paste_content(surface, view, input, paste);
}

/// Pastes `paste` into `view` as the user's paste of it does: reports it
/// (`onPaste`) if the app listens, then inserts its text as
/// `pasteBehavior` says.
fn paste_content(
    surface: &Surface,
    view: &NshView,
    input: &InputState,
    paste: nsh_core::PasteEvent,
) {
    let text = paste.text.clone();
    if view.state().events.contains(EventKind::Paste) {
        surface.event(
            view.id(),
            EventKind::Paste,
            EventPayload::Paste(Box::new(paste)),
        );
    }
    if input.config.borrow().paste_behavior != nsh_core::PasteBehavior::Insert {
        return;
    }
    let text = pasted(&text, input.multiline());
    if !text.is_empty() {
        replace_selection(input, &text.replace('\n', "\r"));
        process(surface, view, input);
    }
}

/// The test agent's paste of `content` into the focused input, without
/// the system's clipboard.
#[cfg(feature = "dev")]
pub(crate) fn paste_focused(
    surface: &Surface,
    content: nsh_core::PasteEvent,
) -> Result<(), String> {
    let view =
        focused_in(surface, surface.input_root().id()).ok_or("no focused input to paste into")?;
    let input = input_of(&view).ok_or("the focused view is no input")?;
    if !input.config.borrow().editable {
        return Err("the focused input is read-only".into());
    }
    paste_content(surface, &view, &input, content);
    Ok(())
}

/// Re-evaluates whether the caret blink timer should run (called when a
/// surface hides, minimizes, or returns on screen).
pub(crate) fn update_blink() {
    blink::update();
}

// --- The caret's blinking ----------------------------------------------------

/// The caret blinks on one thread timer for all surfaces (a `TIMERPROC`,
/// so no window procedure is involved), running only while some field
/// has the focus of an active window.
mod blink {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// The timer's id (0: none).
        static TIMER: Cell<usize> = const { Cell::new(0) };
    }

    /// The system's blink time, `None` when the caret does not blink.
    fn period() -> Option<u32> {
        // SAFETY: a plain query.
        let ms = unsafe { GetCaretBlinkTime() };
        (ms != 0 && ms != u32::MAX).then_some(ms)
    }

    /// The fields whose caret shows now.
    pub(super) fn carets() -> Vec<NshView> {
        FOCUS.with(|f| {
            f.borrow()
                .iter()
                .filter_map(|(key, f)| {
                    let view = f.view.as_ref()?;
                    let surface = Surface::by_key(*key)?;
                    let active = f
                        .active
                        .allows(crate::app_window::window_of(&surface, view));
                    (active && surface.composing()).then(|| view.clone())
                })
                .collect()
        })
    }

    /// Starts or stops the timer as fields gain and lose the focus.
    pub(super) fn update() {
        let wanted = !carets().is_empty();
        let timer = TIMER.with(Cell::get);
        if wanted && timer == 0 {
            restart();
        } else if !wanted && timer != 0 {
            // SAFETY: a thread timer made by `restart`.
            let _ = unsafe { KillTimer(None, timer) };
            TIMER.with(|t| t.set(0));
        }
    }

    /// Starts the timer over, so a caret just shown stays for a period.
    pub(super) fn restart() {
        let Some(ms) = period() else { return };
        if carets().is_empty() {
            return;
        }
        let timer = TIMER.with(Cell::get);
        // SAFETY: a thread timer: an existing id is replaced (restarted),
        // 0 makes a new one; `tick` lives for the program.
        let id = unsafe { SetTimer(None, timer, ms, Some(tick)) };
        TIMER.with(|t| t.set(if id != 0 { id } else { timer }));
    }

    unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
        let views = carets();
        if views.is_empty() {
            update();
            return;
        }
        for view in views {
            toggle_caret_phase(&view);
        }
    }
}

/// The terminal input method edits the same windowless RichEdit control.
#[cfg(feature = "terminal")]
pub(crate) fn terminal_target(surface: &Surface) -> Option<(u64, Bounds<Points>)> {
    let view = focused(surface)?;
    let input = input_of(&view)?;
    if !input.config.borrow().editable {
        return None;
    }
    let caret = caret_bounds(&view, &input);
    let (x, y, w, h) = view.to_root()?.bounds(
        caret.origin.x.0,
        caret.origin.y.0,
        caret.size.width.0,
        caret.size.height.0,
    )?;
    Some((u64::from(view.id()), crate::geom::rect(x, y, w, h)))
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_candidate(surface: &Surface) -> Option<Bounds<Points>> {
    use windows::Win32::{Foundation::POINTL, UI::WindowsAndMessaging::WM_USER};

    // RichEdit.h's message; win32metadata exposes only the plain Edit variant.
    const EM_POSFROMCHAR: u32 = WM_USER + 38;

    let view = focused(surface)?;
    let input = input_of(&view)?;
    if !input.config.borrow().editable {
        return None;
    }
    let (mut x, mut y, width, height) = input.caret_rect()?;
    if let Some((start, _)) = input.composing.get() {
        let mut position = POINTL::default();
        // RichEdit owns the layout and scrolling; a candidate window follows
        // the composition's start, independently of its selected range.
        let (_, handled) = input.send(
            EM_POSFROMCHAR,
            (&mut position as *mut POINTL) as usize,
            start as isize,
        );
        if !handled {
            return None;
        }
        let (ox, oy) = input.origin.get();
        let scale = input.scale.get();
        x = (position.x - ox) as f32 / scale;
        y = (position.y - oy) as f32 / scale;
    }
    let content = content_rect(&view, &input);
    let (x, y, width, height) = view.to_root()?.bounds(
        content.origin.x.0 + x,
        content.origin.y.0 + y,
        width,
        height,
    )?;
    Some(crate::geom::rect(x, y, width, height))
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_composition(
    surface: &Rc<Surface>,
    commit: &str,
    preedit: &str,
    selection: Option<std::ops::Range<usize>>,
    active: bool,
) -> Result<(), String> {
    let check = selection.clone().unwrap_or(preedit.len()..preedit.len());
    if check.start > check.end
        || check.end > preedit.len()
        || !preedit.is_char_boundary(check.start)
        || !preedit.is_char_boundary(check.end)
    {
        return Err("composition selection is not a UTF-8 boundary".into());
    }
    if commit.is_empty() && preedit.is_empty() && !active && !has_pending(surface) {
        terminal_composition_now(surface, commit, preedit, selection, active);
        return Ok(());
    }
    let Some(expected_view) = focused(surface) else {
        return Ok(());
    };
    let expected = (expected_view.id(), surface.terminal_focus_generation.get());
    if queue_if_unsettled(surface, || Held::TerminalComposition {
        expected,
        commit: commit.to_owned(),
        preedit: preedit.to_owned(),
        selection: selection.clone(),
        active,
    }) {
        return Ok(());
    }
    terminal_composition_now(surface, commit, preedit, selection, active);
    Ok(())
}

#[cfg(feature = "terminal")]
fn terminal_composition_now(
    surface: &Rc<Surface>,
    commit: &str,
    preedit: &str,
    selection: Option<std::ops::Range<usize>>,
    active: bool,
) {
    let Some(view) = focused(surface) else { return };
    let Some(input) = input_of(&view) else { return };
    if !input.editable() {
        return;
    }
    input.follow(&view);
    let events_before = surface.events_sent();
    // Replace only the previous preedit. Preserve the selected text so a
    // cancelled terminal composition restores it without a user edit.
    if let Some((before, after)) = input.composing.get() {
        let end = input.units().len().saturating_sub(after as usize) as u32;
        input.send(EM_SETSEL, before as usize, end as isize);
        replace_preedit(&input, "");
    } else if active || !commit.is_empty() {
        let (start, end) = input.selection();
        let units = input.units();
        input
            .terminal_replaced
            .replace(Some(String::from_utf16_lossy(
                &units[start as usize..end as usize],
            )));
    }
    if !commit.is_empty() {
        input.composing.set(None);
        replace_selection(&input, &commit.replace('\n', "\r"));
        process(surface, &view, &input);
        input.terminal_replaced.borrow_mut().take();
    }
    if active {
        if input.terminal_replaced.borrow().is_none() {
            input.terminal_replaced.replace(Some(String::new()));
        }
        let (start, end) = input.selection();
        let after = input.units().len().saturating_sub(end as usize) as u32;
        input.composing.set(Some((start, after)));
        replace_preedit(&input, &preedit.replace('\n', "\r"));
        let selection = selection.unwrap_or(preedit.len()..preedit.len());
        let selected_start = start + preedit[..selection.start].encode_utf16().count() as u32;
        let selected_end = start + preedit[..selection.end].encode_utf16().count() as u32;
        input.send(EM_SETSEL, selected_start as usize, selected_end as isize);
    } else {
        if commit.is_empty()
            && let Some(replaced) = input.terminal_replaced.borrow_mut().take()
        {
            replace_preedit(&input, &replaced.replace('\n', "\r"));
        }
        input.composing.set(None);
    }
    process(surface, &view, &input);
    report_composition(surface, &view, &input);
    if !active && surface.events_sent() > events_before {
        arm(surface);
    }
}

#[cfg(feature = "terminal")]
fn replace_preedit(input: &InputState, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    input.send(EM_REPLACESEL, 0, wide.as_ptr() as isize);
}

#[cfg(feature = "terminal")]
fn cancel_terminal_preedit(input: &InputState) {
    if let Some(replaced) = input.terminal_replaced.borrow_mut().take()
        && let Some((before, after)) = input.composing.get()
    {
        let end = input.units().len().saturating_sub(after as usize) as u32;
        input.send(EM_SETSEL, before as usize, end as isize);
        replace_preedit(input, &replaced.replace('\n', "\r"));
    }
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_paste(surface: &Rc<Surface>, content: nsh_core::PasteEvent) {
    if queue_if_unsettled(surface, || Held::Paste(content.clone())) {
        return;
    }
    terminal_paste_now(surface, content);
}

#[cfg(feature = "terminal")]
fn terminal_paste_now(surface: &Surface, content: nsh_core::PasteEvent) {
    let Some(view) = focused(surface) else {
        return;
    };
    let Some(input) = input_of(&view) else {
        return;
    };
    if view.state().events.contains(EventKind::Paste) {
        surface.event(
            view.id(),
            EventKind::Paste,
            EventPayload::Paste(Box::new(content.clone())),
        );
    }
    if input.config.borrow().paste_behavior == nsh_core::PasteBehavior::Insert {
        let text = pasted(&content.text, input.multiline());
        if !text.is_empty() {
            replace_selection(&input, &text.replace('\n', "\r"));
            process(surface, &view, &input);
        }
    }
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_text(surface: &Surface) -> Option<String> {
    let view = focused(surface)?;
    let input = input_of(&view)?;
    if input.config.borrow().secure {
        return None;
    }
    let text = input.reported_text.borrow().clone();
    Some(text)
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_validate_selection(
    surface: &Surface,
    range: &std::ops::Range<usize>,
) -> Result<(), String> {
    let view = focused(surface).ok_or("no focused native editor")?;
    let input = input_of(&view).ok_or("no focused native editor")?;
    let text = input.text();
    if range.start > range.end {
        return Err("inverted text selection".into());
    }
    crate::terminal::utf16_offset(&text, range.start)?;
    crate::terminal::utf16_offset(&text, range.end)?;
    Ok(())
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_is_composing(surface: &Surface) -> bool {
    composing_focused(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A translucent `selectionColor` fills the selection as written, an
    /// opaque one at the desktops' 30%, both over what is behind the field
    /// (RichEdit fills with opaque colors), as the other platforms draw them.
    #[test]
    fn a_selection_color_is_the_highlight_over_the_backdrop() {
        let white = Color(0xffff_ffff);
        // `#2563eb33` (20%) over white.
        assert_eq!(
            selection_back(Color(0x2563_eb33), white),
            Color(0xd3e0_fbff)
        );
        // `#2563eb` at 30% over white.
        assert_eq!(
            selection_back(Color(0x2563_ebff), white),
            Color(0xbdd0_f9ff)
        );
        // Over a dark field.
        let dark = Color(0x1010_10ff);
        assert_eq!(selection_back(Color(0x2563_eb33), dark), Color(0x1421_3cff));
    }

    /// The backdrop is the nearest opaque background around the field with
    /// the translucent ones above it blended in, or the window's.
    #[test]
    fn the_backdrop_is_the_backgrounds_behind_the_field() {
        let card = NshView::new(2, nsh_core::ViewKind::View);
        let tint = NshView::new(4, nsh_core::ViewKind::View);
        let field = NshView::new(6, nsh_core::ViewKind::Input);
        tint.insert_before(&card, None);
        field.insert_before(&tint, None);
        let window = Color(0xffff_ffff);
        // Nothing set: the window's.
        assert_eq!(backdrop(&field, window), window);
        card.state_mut().style.background_color = Color(0x0000_00ff);
        tint.state_mut().style.background_color = Color(0xffff_ff80);
        // Black under half white.
        assert_eq!(backdrop(&field, window), Color(0x8080_80ff));
        field.state_mut().style.background_color = Color(0x1020_30ff);
        assert_eq!(backdrop(&field, window), Color(0x1020_30ff));
    }

    #[test]
    fn indicator_thumb_follows_the_text_scroll() {
        // All the text fits: no thumb.
        assert_eq!(indicator_thumb((100.0, 50.0), 0, 50, 0, 50, 1.0), None);
        // 4 pages of text at 175%: a quarter of the track, at the top, then at the bottom.
        let s = 1.75;
        let page = (50.0 * s) as i32;
        let max = page * 4;
        let (x, y, _, h) = indicator_thumb((100.0, 50.0), 0, max, 0, page, s).unwrap();
        assert!(x > 90.0 && (y - 2.0).abs() < 0.01 && (h - 20.0).abs() < 0.5);
        let (_, y, _, h) = indicator_thumb((100.0, 50.0), 0, max, max - page, page, s).unwrap();
        assert!((y + h - 48.0).abs() < 0.01);
    }

    #[test]
    fn multiline_scrollbars_have_native_overflow_ranges() {
        for editable in [false, true] {
            let config = InputConfig {
                multiline: true,
                editable,
                ..Default::default()
            };
            let editor = Editor::new(
                HWND::default(),
                Props {
                    client: RECT {
                        right: 160,
                        bottom: 80,
                        ..Default::default()
                    },
                    bits: base_bits(&config),
                    scroll: scroll_flags(&config),
                    ..Default::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            let line =
                "<entry name=\"a-long-xml-attribute-that-overflows-the-report-viewport\" />\r\n";
            editor.set_text(&line.repeat(40));
            editor.send(0x00BA, 0, 0); // EM_GETLINECOUNT forces text layout.
            let (min, max, _, _) = editor.vscroll();
            assert!(max - min > 80, "vertical overflow missing: {min}..{max}");
        }
    }

    /// The wheel's limit reaches the last line: scrolled there, the text's
    /// end sits inside the client rectangle and no further scroll moves it
    /// (#3200: the limit stopped about halfway at HiDPI).
    #[test]
    fn wheel_limit_reaches_the_last_line() {
        let config = InputConfig {
            multiline: true,
            ..Default::default()
        };
        let client = RECT {
            right: 420,
            bottom: 160,
            ..Default::default()
        };
        let editor = Editor::new(
            HWND::default(),
            Props {
                client,
                bits: base_bits(&config),
                scroll: scroll_flags(&config),
                ..Default::default()
            },
            Box::new(|| {}),
            Box::new(|| {}),
        )
        .expect("RichEdit");
        let text: Vec<String> = (1..=40)
            .map(|i| format!("line {i:02}  abcdefghij"))
            .collect();
        editor.set_text(&text.join("\r\n"));
        editor.send(0x00BA, 0, 0); // EM_GETLINECOUNT forces text layout.
        let limit = editor.scroll_limit();
        assert!(limit > client.bottom, "no overflow: {limit}");
        let mut at = windows::Win32::Foundation::POINT { x: 0, y: limit };
        editor.send(EM_SETSCROLLPOS, 0, &mut at as *mut _ as isize);
        let mut now = windows::Win32::Foundation::POINT::default();
        editor.send(EM_GETSCROLLPOS, 0, &mut now as *mut _ as isize);
        assert_eq!(now.y, limit, "RichEdit clamped short of the limit");
        let len = editor.text_units().len() as u32;
        let last = editor.position(len);
        assert!(
            last.y >= client.top && last.y < client.bottom,
            "the last line is not in view at the limit: {last:?}"
        );
    }

    /// Several lines are as far apart as the line height says, the same
    /// height the field is laid out with, also for text the field held
    /// before the line height was set (#2655).
    #[test]
    fn multiline_lines_follow_the_line_height() {
        // Where the 12th of 12 lines starts below the first, in pixels.
        let travel = |twips: i32| {
            let config = InputConfig {
                multiline: true,
                ..Default::default()
            };
            let editor = Editor::new(
                HWND::default(),
                Props {
                    client: RECT {
                        right: 800,
                        bottom: 2000,
                        ..Default::default()
                    },
                    bits: base_bits(&config),
                    ..Default::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            editor.send(EM_SETTEXTMODE, TEXT_MODE as usize, 0);
            editor.set_text(&["The quick brown fox"; 12].join("\r"));
            editor.update(
                |p| {
                    let pf = &mut p.para_format;
                    pf.Base.dwMask = PFM_LINESPACING;
                    pf.bLineSpacingRule = 4;
                    pf.dyLineSpacing = twips;
                },
                TXTBIT_PARAFORMATCHANGE,
            );
            let y = |line: usize| {
                let (index, _) = editor.send(0x00BB, line, 0); // EM_LINEINDEX
                let mut at = windows::Win32::Foundation::POINTL::default();
                editor.send(0x00D6, &mut at as *mut _ as usize, index.0); // EM_POSFROMCHAR
                at.y
            };
            y(11) - y(0)
        };
        let (single, double) = (travel(400), travel(800));
        assert!(single > 0, "lines not laid out: {single}");
        assert!(
            (double - 2 * single).abs() <= 11,
            "line spacing ignored: {single} px at 400 twips, {double} px at 800"
        );
    }

    /// The font the field sets reaches the text it already holds: one
    /// format for all of it, as the text mode promises ([`TEXT_MODE`]).
    #[test]
    fn rich_text_mode_reads_back_only_the_text_typed() {
        for multiline in [false, true] {
            let config = InputConfig {
                multiline,
                ..Default::default()
            };
            let editor = Editor::new(
                HWND::default(),
                Props {
                    client: RECT {
                        right: 800,
                        bottom: 200,
                        ..Default::default()
                    },
                    bits: base_bits(&config),
                    ..Default::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            editor.send(EM_SETTEXTMODE, TEXT_MODE as usize, 0);
            // RichEdit's own end of the story is not the field's text.
            assert_eq!(editor.text_units(), Vec::<u16>::new(), "empty");
            editor.set_text("/");
            assert_eq!(String::from_utf16_lossy(&editor.text_units()), "/");
            if multiline {
                // A line break the user typed at the end stays.
                editor.set_text("a\r");
                assert_eq!(String::from_utf16_lossy(&editor.text_units()), "a\r");
            }
        }
    }

    #[test]
    fn font_changes_reach_held_text() {
        let config = InputConfig {
            multiline: true,
            ..Default::default()
        };
        let editor = Editor::new(
            HWND::default(),
            Props {
                client: RECT {
                    right: 800,
                    bottom: 2000,
                    ..Default::default()
                },
                bits: base_bits(&config),
                ..Default::default()
            },
            Box::new(|| {}),
            Box::new(|| {}),
        )
        .expect("RichEdit");
        editor.send(EM_SETTEXTMODE, TEXT_MODE as usize, 0);
        editor.set_text(&["The quick brown fox"; 12].join("\r"));
        // Where the 12th of 12 lines starts below the first, in pixels.
        let travel = || {
            let y = |line: usize| {
                let (index, _) = editor.send(0x00BB, line, 0); // EM_LINEINDEX
                let mut at = windows::Win32::Foundation::POINTL::default();
                editor.send(0x00D6, &mut at as *mut _ as usize, index.0); // EM_POSFROMCHAR
                at.y
            };
            y(11) - y(0)
        };
        let size = |twips: i32| {
            editor.update(
                |p| {
                    p.char_format.Base.dwMask = CFM_SIZE;
                    p.char_format.Base.yHeight = twips;
                },
                TXTBIT_CHARFORMATCHANGE,
            );
            travel()
        };
        let (small, large) = (size(200), size(600));
        assert!(small > 0, "lines not laid out: {small}");
        assert!(
            large > 2 * small,
            "font size ignored: {small} px at 10 pt, {large} px at 30 pt"
        );
    }

    /// Rich text's final paragraph mark ([`TEXT_MODE`]) is not the
    /// field's: its text, selection and limit leave it out.
    #[test]
    fn rich_text_keeps_its_final_mark_out_of_the_text() {
        for multiline in [false, true] {
            let config = InputConfig {
                multiline,
                ..Default::default()
            };
            let editor = Editor::new(
                HWND::default(),
                Props {
                    client: RECT {
                        right: 800,
                        bottom: 200,
                        ..Default::default()
                    },
                    bits: base_bits(&config),
                    ..Default::default()
                },
                Box::new(|| {}),
                Box::new(|| {}),
            )
            .expect("RichEdit");
            editor.send(EM_SETTEXTMODE, TEXT_MODE as usize, 0);
            let text = || String::from_utf16_lossy(&editor.text_units());
            assert_eq!(text(), "", "multiline {multiline}");
            editor.send(EM_SETSEL, 0, -1);
            assert_eq!(editor.selection(), (0, 0), "multiline {multiline}");
            editor.set_text("own words");
            assert_eq!(text(), "own words", "multiline {multiline}");
            editor.send(EM_SETSEL, 0, -1);
            assert_eq!(editor.selection(), (0, 9), "multiline {multiline}");
            if multiline {
                editor.set_text("a\rb\r");
                assert_eq!(text(), "a\rb\r");
            }
            // As many units as the limit says, typed.
            editor.set_text("");
            editor.update(|p| p.max_length = 5, TXTBIT_MAXLENGTHCHANGE);
            for _ in 0..7 {
                editor.send(WM_CHAR, 'a' as usize, 1);
            }
            assert_eq!(text(), "aaaaa", "multiline {multiline}");
        }
    }

    #[test]
    fn stop_and_destroy_forget_the_focus() {
        let surface = Surface::new(Default::default());
        FOCUS.with(|f| {
            f.borrow_mut().entry(surface.key()).or_default().active = ActiveWindow::None;
        });
        stopped(&surface);
        // Stopping keeps whether the window is active (the app may restart).
        assert!(!window_active_in(&surface, nsh_core::ROOT_ID));
        destroyed(&surface);
        assert!(FOCUS.with(|f| !f.borrow().contains_key(&surface.key())));
        assert!(window_active_in(&surface, nsh_core::ROOT_ID));
    }

    /// The rich editor's sink: a multiline input a point wide. However
    /// much it holds, the caret stays at its top left, and what an input
    /// method composes starts there and runs on along one line, where the
    /// input method opens its candidates; a field of any other width wraps
    /// as before.
    #[test]
    fn a_point_wide_input_keeps_a_composition_at_its_corner() {
        let surface = Surface::new(Default::default());
        let view = NshView::new(5, nsh_core::ViewKind::Input);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        config(
            &surface,
            &view,
            &InputConfig {
                multiline: true,
                ..Default::default()
            },
        );
        let at = |w: f32| {
            content(
                &view,
                Bounds::new(Point::default(), Size::new(Points(w), Points(16.0))),
            );
        };
        at(1.0);
        let editor = input.editor.borrow();
        let e = editor.as_ref().expect("RichEdit");
        assert_eq!(
            e.props().bits & TXTBIT_WORDWRAP,
            0,
            "a point-wide input wraps"
        );
        let client = e.props().client;
        let at_corner = |p: windows::Win32::Foundation::POINT| {
            (p.x - client.left).abs() <= 1 && (p.y - client.top).abs() <= 1
        };
        let mut text = String::new();
        for (count, c) in "你好世界，再见".chars().enumerate() {
            text.push(c);
            value(&view, &text, count as u32 + 1);
            let caret = e.position(input.selection().1);
            assert!(
                at_corner(caret),
                "after {text:?} the caret is at {caret:?}, the field at {client:?}"
            );
        }
        // An input method composes at the caret (as Text Services Framework
        // would, with no message of the field's).
        let start = input.selection().1;
        input.composing.set(Some((start, 0)));
        for letter in ["n", "i", "h", "a", "o"] {
            replace_selection(&input, letter);
            process(&surface, &view, &input);
            let (first, end) = (e.position(start), e.position(input.selection().1));
            assert!(
                at_corner(first),
                "the composition starts at {first:?}, the field at {client:?}"
            );
            assert_eq!(end.y, first.y, "the composition goes on to another line");
        }
        input.composing.set(None);
        at(200.0);
        assert_ne!(
            e.props().bits & TXTBIT_WORDWRAP,
            0,
            "a wide input does not wrap"
        );
    }

    fn composition_payload(composing: bool, text: &str) -> EventPayload {
        EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(composing)),
            ("text", PayloadValue::Str(text.to_owned())),
        ])
    }

    #[test]
    fn an_input_asks_richedit_for_notes_while_composing() {
        let surface = Surface::new(Default::default());
        let view = NshView::new(6, nsh_core::ViewKind::Input);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        let has_flag = || {
            let (lang, _) = input
                .with_editor(|e| e.send(EM_GETLANGOPTIONS, 0, 0))
                .expect("RichEdit");
            lang.0 as u32 & IMF_IMEALWAYSSENDNOTIFY != 0
        };
        assert!(has_flag(), "IMF_IMEALWAYSSENDNOTIFY missing after create");
        for auto_correct in [false, true] {
            config(
                &surface,
                &view,
                &InputConfig {
                    auto_correct,
                    ..Default::default()
                },
            );
            assert!(
                has_flag(),
                "IMF_IMEALWAYSSENDNOTIFY missing with auto_correct={auto_correct}"
            );
        }
        input.ensure_editor_mode(true);
        assert!(
            has_flag(),
            "IMF_IMEALWAYSSENDNOTIFY missing after GDI rebuild"
        );
    }

    #[test]
    fn a_composition_is_reported_as_it_is_typed() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let view = NshView::new(7, nsh_core::ViewKind::Input);
        view.state_mut()
            .events
            .set(EventKind::CompositionChange, true);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        let id = view.id();

        input.with_editor(Editor::start_composition);
        replace_selection(&input, "n");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(true, "n")
            )]
        );
        assert_eq!(input.count.get(), 0);

        replace_selection(&input, "i");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(true, "ni")
            )]
        );
        assert_eq!(input.count.get(), 0);

        input.send(EM_SETSEL, 0, 2);
        replace_selection(&input, "你");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![
                (
                    id,
                    EventKind::ChangeText,
                    EventPayload::Text {
                        text: "你".into(),
                        count: 1,
                    },
                ),
                (
                    id,
                    EventKind::CompositionChange,
                    composition_payload(false, "")
                ),
            ]
        );

        // Replacing a selection while composing reports only the composition
        // text until commit.
        value(&view, "ab", 1);
        surface.take_events();
        input.send(EM_SETSEL, 1, 2);
        input.with_editor(Editor::take_notes);
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "n");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(true, "n")
            )]
        );
        assert_eq!(input.count.get(), 1);

        input.send(EM_SETSEL, 1, 2);
        replace_selection(&input, "你");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![
                (
                    id,
                    EventKind::ChangeText,
                    EventPayload::Text {
                        text: "a你".into(),
                        count: 2,
                    },
                ),
                (
                    id,
                    EventKind::CompositionChange,
                    composition_payload(false, "")
                ),
            ]
        );

        // Cancelling a composition emits no `ChangeText`.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "x");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(true, "x")
            )]
        );

        input.send(EM_SETSEL, 2, 3);
        replace_selection(&input, "");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(false, "")
            )]
        );
        assert_eq!(input.count.get(), 2);
    }

    #[test]
    fn a_commit_followed_at_once_by_the_next_composition_reports_both() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let view = NshView::new(8, nsh_core::ViewKind::Input);
        view.state_mut()
            .events
            .set(EventKind::CompositionChange, true);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        let id = view.id();

        use windows::Win32::UI::Controls::RichEdit::{
            CHARFORMAT2W, EM_GETCHARFORMAT, SCF_SELECTION,
        };
        let lcid_at = |input: &InputState, pos: usize| -> u32 {
            let sel = input.with_editor(Editor::selection).unwrap_or((0, 0));
            input.send(EM_SETSEL, pos, pos as isize + 1);
            let mut cf = CHARFORMAT2W::default();
            cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
            input.send(
                EM_GETCHARFORMAT,
                SCF_SELECTION as usize,
                &mut cf as *mut _ as isize,
            );
            input.send(EM_SETSEL, sel.0 as usize, sel.1 as isize);
            cf.lcid
        };
        let cfg = InputConfig {
            locale: nsh_core::platform::Locale::parse("ja"),
            ..Default::default()
        };
        config(&surface, &view, &cfg);
        value(&view, "ab", 0);
        // Stamp surrounding runs with a different sentinel LCID so we can prove
        // coalesced and ended-unseen commits retarget only the committed spans.
        input.with_editor(|e| e.set_range_lcid(0, 2, 0x0804));
        surface.take_events();
        input.send(EM_SETSEL, 1, 1);
        input.with_editor(Editor::take_notes);

        input.with_editor(Editor::start_composition);
        replace_selection(&input, "n");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::CompositionChange,
                composition_payload(true, "n")
            )]
        );

        // One coalesced batch: commit "你", end the first composition, start
        // the next one at the caret before "b", and type "h". Simulate the
        // keyboard layout stamping a non-target LCID (0x0409) onto each commit.
        input.send(EM_SETSEL, 1, 2);
        replace_selection(&input, "你");
        input.with_editor(|e| e.set_range_lcid(1, 2, 0x0409));
        input.with_editor(Editor::end_composition);
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "h");
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![
                (
                    id,
                    EventKind::ChangeText,
                    EventPayload::Text {
                        text: "a你b".into(),
                        count: 1,
                    },
                ),
                (
                    id,
                    EventKind::CompositionChange,
                    composition_payload(false, "")
                ),
                (
                    id,
                    EventKind::CompositionChange,
                    composition_payload(true, "h")
                ),
            ]
        );

        // Commit the second composition. Both the coalesced first commit ("你")
        // and the second commit ("好") must pick up the target LCID once the
        // composition chain ends, leaving surrounding sentinels ("a", "b") untouched.
        input.send(EM_SETSEL, 2, 3);
        replace_selection(&input, "好");
        input.with_editor(|e| e.set_range_lcid(2, 3, 0x0409));
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![
                (
                    id,
                    EventKind::ChangeText,
                    EventPayload::Text {
                        text: "a你好b".into(),
                        count: 2,
                    },
                ),
                (
                    id,
                    EventKind::CompositionChange,
                    composition_payload(false, "")
                ),
            ]
        );
        assert_eq!(lcid_at(&input, 0), 0x0804);
        assert_eq!(lcid_at(&input, 1), 0x0411);
        assert_eq!(lcid_at(&input, 2), 0x0411);
        assert_eq!(lcid_at(&input, 3), 0x0804);

        // A composition that starts and ends before `process` runs commits as
        // plain text without spurious composition events and still receives the
        // target LCID, even if a concurrent font-generation bump runs
        // `apply_formats()` without changing the editor or applied LCID.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "!");
        input.with_editor(|e| e.set_range_lcid(3, 4, 0x0409));
        input.with_editor(Editor::end_composition);
        input
            .font_generation
            .set(input.font_generation.get().wrapping_sub(1));
        process(&surface, &view, &input);
        assert_eq!(
            surface.take_events(),
            vec![(
                id,
                EventKind::ChangeText,
                EventPayload::Text {
                    text: "a你好!b".into(),
                    count: 3,
                },
            )]
        );
        assert_eq!(lcid_at(&input, 0), 0x0804);
        assert_eq!(lcid_at(&input, 3), 0x0411);
        assert_eq!(lcid_at(&input, 4), 0x0804);
    }

    #[test]
    fn a_value_set_while_composing_waits_for_the_last_composition() {
        let surface = Surface::new(Default::default());
        let view = NshView::new(9, nsh_core::ViewKind::Input);
        create(&surface, &view);
        let input = input_of(&view).expect("input");

        input.with_editor(Editor::start_composition);
        replace_selection(&input, "n");
        process(&surface, &view, &input);
        value(&view, "from-js", 0);
        assert_eq!(input.text(), "n");

        // Cancel the first composition and immediately start a second one in
        // the same batch: the pending value stays deferred while composing.
        input.send(EM_SETSEL, 0, 1);
        replace_selection(&input, "");
        input.with_editor(Editor::end_composition);
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "h");
        process(&surface, &view, &input);
        assert_eq!(input.text(), "h");
        assert_eq!(input.composed.borrow().as_deref(), Some("h"));
        assert_eq!(input.count.get(), 0);

        // Once the final composition ends, the deferred value applies.
        input.send(EM_SETSEL, 0, 1);
        replace_selection(&input, "");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert!(input.composing.get().is_none());
        assert!(input.composed.borrow().is_none());
        assert_eq!(input.text(), "from-js");
    }

    /// Text that wraps into a few lines of a field 300 points wide.
    const WRAPPING: &str = "你好世界 hello world 你好世界 hello world 你好世界 hello world";

    /// A multiline field in a 16-point font, `line_height` apart (0: the
    /// font's), whose content box is `width` × `height` points, inside the
    /// surface's root at (20, 30).
    fn multiline(
        surface: &Rc<Surface>,
        line_height: f32,
        (width, height): (f32, f32),
    ) -> (NshView, Rc<InputState>) {
        surface.resized((800, 600), 1.0);
        let view = NshView::new(5, nsh_core::ViewKind::Input);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(20.0), Points(30.0)),
            Size::new(Points(width), Points(height)),
        );
        view.insert_before(&surface.root, None);
        create(surface, &view);
        let mut config = InputConfig {
            multiline: true,
            ..Default::default()
        };
        config.style.font_size = Points(16.0);
        config.style.line_height = Points(line_height);
        super::config(surface, &view, &config);
        resize(&view, (width, height));
        let input = input_of(&view).expect("input");
        (view, input)
    }

    /// The core lays the field out again at `width` × `height` points.
    fn resize(view: &NshView, (width, height): (f32, f32)) {
        view.state_mut().frame.size = Size::new(Points(width), Points(height));
        content(
            view,
            Bounds::new(Point::default(), Size::new(Points(width), Points(height))),
        );
    }

    /// How far the field's text is scrolled down (pixels).
    fn scrolled(input: &InputState) -> i32 {
        let mut at = windows::Win32::Foundation::POINT::default();
        input.send(EM_GETSCROLLPOS, 0, &mut at as *mut _ as isize);
        at.y
    }

    /// The lines RichEdit has laid the text out in.
    fn line_count(input: &InputState) -> isize {
        input.send(0x00BA, 0, 0).0.0 // EM_GETLINECOUNT
    }

    /// The field's RichEdit.
    fn editor(input: &InputState) -> std::cell::Ref<'_, Editor> {
        std::cell::Ref::map(input.editor.borrow(), |e| e.as_ref().expect("RichEdit"))
    }

    /// The field as the user types in it: focused, its window active.
    fn focus_editor(input: &InputState) {
        input.focused.set(true);
        editor(input).set_focus(true);
    }

    /// A field the core lays out again (wider, narrower) wraps its lines at
    /// its new width before it is drawn: the keys and presses that come
    /// first find the lines where they will show.
    #[test]
    fn a_resized_field_wraps_its_lines_at_its_new_width() {
        let surface = Surface::new(Default::default());
        let (view, input) = multiline(&surface, 20.0, (300.0, 100.0));
        value(&view, WRAPPING, 1);
        let e = editor(&input);
        let inside = |input: &InputState| {
            let client = input.client();
            (0..input.units().len() as u32)
                .map(|i| e.position(i))
                .all(|p| p.x >= client.left && p.x < client.right)
        };
        let wide = line_count(&input);
        assert!(wide >= 2, "{WRAPPING:?} fits one line of 300 points");
        assert!(inside(&input));
        resize(&view, (120.0, 100.0));
        let narrow = line_count(&input);
        assert!(narrow > wide, "{narrow} lines at 120 points, {wide} at 300");
        assert!(inside(&input), "characters past the field's right edge");
        resize(&view, (300.0, 100.0));
        assert_eq!(line_count(&input), wide);
    }

    /// A composer that grows a line as its text wraps: RichEdit scrolled its
    /// one line to the caret on the second, and once the field is two lines
    /// tall it shows both, from the first, with nothing blank below.
    #[test]
    fn a_field_grown_to_its_text_shows_it_from_its_first_line() {
        let surface = Surface::new(Default::default());
        let (view, input) = multiline(&surface, 20.0, (300.0, 20.0));
        focus_editor(&input);
        replace_selection(&input, WRAPPING);
        process(&surface, &view, &input);
        let lines = line_count(&input) as f32;
        assert!(scrolled(&input) > 0, "the caret's line is not in view");
        resize(&view, (300.0, 20.0 * lines));
        assert_eq!(scrolled(&input), 0, "the first line stays scrolled away");
        let e = editor(&input);
        assert_eq!(e.position(0).y, input.client().top);
        assert_eq!(input.text_scroll(), Some((0, 0)));
        destroyed(&surface);
    }

    /// A press on the second of the lines the field shows puts the caret
    /// where it landed, after the field was laid out again (narrower, then
    /// as wide as it is drawn): where a press in a field laid out at that
    /// width from the start puts it.
    #[test]
    fn a_press_on_a_wrapped_line_puts_the_caret_where_it_lands() {
        let pressed = |first: (f32, f32)| {
            let surface = Surface::new(Default::default());
            let (view, input) = multiline(&surface, 20.0, first);
            value(&view, WRAPPING, 1);
            resize(&view, (300.0, 60.0));
            for kind in [PointerKind::Down, PointerKind::Up] {
                let event = ItemPointer {
                    kind,
                    x: 180.0,
                    y: 30.0,
                    clicks: 1,
                    modifiers: Modifiers::default(),
                    button: 0,
                    pointer: 1,
                    touch: false,
                    pen: false,
                };
                assert!(pointer(&surface, &view, &event));
            }
            let at = input.selection();
            let e = editor(&input);
            let y = e.position(at.0).y - input.client().top;
            destroyed(&surface);
            (at, y)
        };
        let (at, y) = pressed((300.0, 60.0));
        assert_eq!(at.0, at.1);
        assert_eq!(y, 20, "the caret is not on the second line");
        assert_eq!(pressed((120.0, 140.0)), (at, y));
    }

    /// End goes to the end of the caret's line as it shows, and Ctrl+End
    /// to the last line, after the field was laid out again.
    #[test]
    fn end_goes_to_the_end_of_the_line_shown() {
        let surface = Surface::new(Default::default());
        let (view, input) = multiline(&surface, 20.0, (120.0, 140.0));
        value(&view, WRAPPING, 1);
        resize(&view, (300.0, 60.0));
        focus_editor(&input);
        input.send(EM_SETSEL, 0, 0);
        send_key(&input, VK_END.0, Modifiers::default());
        let e = editor(&input);
        let client = input.client();
        // The caret RichEdit places (at the line's end, which is also where
        // the next line starts in the text).
        let caret = e.caret();
        assert_eq!(caret.y, client.top, "End left the first line");
        assert!(
            caret.x - client.left > 200,
            "End stopped at {} of a line 300 wide",
            caret.x - client.left
        );
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        send_key(&input, VK_END.0, ctrl);
        let len = input.units().len() as u32;
        assert_eq!(input.selection(), (len, len));
        let last = (line_count(&input) - 1) as i32;
        assert_eq!(e.caret().y - client.top + scrolled(&input), 20 * last);
        destroyed(&surface);
    }

    /// Lines are as far apart as the core measures them, whatever fonts the
    /// characters fall back to: the field's height holds its text exactly.
    #[test]
    fn lines_are_as_tall_as_the_core_measures_them() {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine};
        let engine = crate::text::DWriteTextEngine::default();
        for line_height in [0.0, 22.0] {
            let surface = Surface::new(Default::default());
            let (view, input) = multiline(&surface, line_height, (300.0, 400.0));
            let lines = ["你好世界", "hello", "你好 world", "世界"].join("\n");
            value(&view, &lines, 1);
            let mut text = AttributedText::default();
            text.push(
                &lines,
                ResolvedTextStyle {
                    font_size: Points(16.0),
                    line_height: Points(line_height),
                    ..Default::default()
                },
            );
            let measured = engine.measure(&engine.prepare(&text), Some(Points(300.0)));
            // From the first line to the fourth, three lines down.
            let e = editor(&input);
            let last = lines.rfind('\n').expect("lines") as u32 + 1;
            let height = (e.position(last).y - e.position(0).y) as f32 * 4.0 / 3.0;
            assert!(
                (height - measured.height.0).abs() <= 1.5,
                "line height {line_height}: RichEdit's four lines are {height} px, the core's {:?}",
                measured.height
            );
        }
    }

    /// The field follows where it is drawn: once the views around it moved
    /// it, RichEdit's client rectangle (where an input method opens its
    /// candidates, where presses land) is where it shows after the next
    /// frame, with no key or press in between.
    #[test]
    fn a_moved_field_takes_its_place_in_the_window_as_it_is_drawn() {
        use windows::Win32::Graphics::{
            Direct2D::{
                Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT},
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        let Ok(gfx) = crate::gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let surface = Surface::new(Default::default());
        let (view, input) = multiline(&surface, 20.0, (300.0, 40.0));
        value(&view, "你好世界", 1);
        assert_eq!((input.client().left, input.client().top), (20, 30));
        // A composer laid out 50 points higher (the list above it shrank).
        view.state_mut().frame.origin.y = Points(-20.0);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: 800,
            height: 600,
        };
        // SAFETY: a COM call making a bitmap of this thread's device.
        let target = unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.expect("target");
        crate::render::draw_into(&surface, &gfx, &target, 1.0, false, None, None, None)
            .expect("drawn");
        let client = input.client();
        assert_eq!((client.left, client.top), (20, -20));
        let e = editor(&input);
        assert_eq!(e.props().client, client);
        assert_eq!(e.position(0).y, client.top);
    }

    /// Moving a focused field by less than its own height leaves RichEdit's
    /// previous caret pixel inside the new client rectangle, so RichEdit does
    /// not call `TxSetCaretPos` again on `TXTBIT_CLIENTRECTCHANGE` or draw.
    /// The field's local caret rectangle must still stay put.
    #[test]
    fn a_small_move_keeps_the_caret_aligned_in_the_field() {
        use windows::Win32::Graphics::{
            Direct2D::{
                Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT},
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        let (view, input) = multiline(&surface, 20.0, (300.0, 40.0));
        value(&view, "hello", 1);
        focus_editor(&input);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: 800,
            height: 600,
        };
        // SAFETY: a COM call making a bitmap of this thread's device.
        let target = unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.expect("target");
        crate::render::draw_into(&surface, &gfx, &target, 1.0, false, None, None, None)
            .expect("drawn");
        let before = input.caret_rect().expect("caret");
        assert!(before.3 > 0.0, "expected a placed caret: {before:?}");
        let before_y = editor(&input).caret().y;
        // Shift up by 4pt (smaller than the 40pt box).
        view.state_mut().frame.origin.y = Points(26.0);
        crate::render::draw_into(&surface, &gfx, &target, 1.0, false, None, None, None)
            .expect("drawn after small move");
        let after = input.caret_rect().expect("caret after move");
        assert_eq!(after, before);
        assert_eq!(editor(&input).caret().y, before_y - 4);
    }

    #[test]
    fn alignment() {
        let mut c = InputConfig::default();
        assert_eq!(xalign(&c), 0.0);
        c.rtl = true;
        assert_eq!(xalign(&c), 1.0);
        assert_eq!(dwrite_align(&c), DWRITE_TEXT_ALIGNMENT_TRAILING);
        c.align = TextAlign::Center;
        assert_eq!(xalign(&c), 0.5);
        assert_eq!(dwrite_align(&c), DWRITE_TEXT_ALIGNMENT_CENTER);
        c.align = TextAlign::Justify;
        assert_eq!(dwrite_align(&c), DWRITE_TEXT_ALIGNMENT_JUSTIFIED);
    }

    /// Replaces the 8-byte family name `"Pacifico"` inside a copy of the
    /// bundled TrueType font and updates its `name` and `head` checksums so
    /// tests can register a unique family without racing other tests.
    fn renamed_pacifico(name: &str) -> Vec<u8> {
        assert_eq!(name.len(), "Pacifico".len());
        let mut data = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("Pacifico-Regular.ttf fixture");
        let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
        let mut name_table = None;
        let mut head_table = None;
        for i in 0..num_tables {
            let entry = 12 + i * 16;
            let tag = &data[entry..entry + 4];
            let offset =
                u32::from_be_bytes(data[entry + 8..entry + 12].try_into().unwrap()) as usize;
            let length =
                u32::from_be_bytes(data[entry + 12..entry + 16].try_into().unwrap()) as usize;
            if tag == b"name" {
                name_table = Some((entry, offset, length));
            } else if tag == b"head" {
                head_table = Some((entry, offset, length));
            }
        }
        let (name_entry, name_off, name_len) = name_table.expect("name table");
        let old_ascii = b"Pacifico";
        let new_ascii = name.as_bytes();
        let old_utf16: Vec<u8> = "Pacifico"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let new_utf16: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let slice = &mut data[name_off..name_off + name_len];
        for i in 0..=slice.len().saturating_sub(old_utf16.len()) {
            if &slice[i..i + old_utf16.len()] == old_utf16.as_slice() {
                slice[i..i + new_utf16.len()].copy_from_slice(&new_utf16);
            }
        }
        for i in 0..=slice.len().saturating_sub(old_ascii.len()) {
            if &slice[i..i + old_ascii.len()] == old_ascii.as_slice() {
                slice[i..i + new_ascii.len()].copy_from_slice(new_ascii);
            }
        }
        let checksum = |bytes: &[u8]| -> u32 {
            let mut sum = 0u32;
            for chunk in bytes.chunks(4) {
                let mut buf = [0u8; 4];
                buf[..chunk.len()].copy_from_slice(chunk);
                sum = sum.wrapping_add(u32::from_be_bytes(buf));
            }
            sum
        };
        let name_sum = checksum(&data[name_off..name_off + name_len]);
        data[name_entry + 4..name_entry + 8].copy_from_slice(&name_sum.to_be_bytes());
        if let Some((head_entry, head_off, head_len)) = head_table {
            data[head_off + 8..head_off + 12].copy_from_slice(&0u32.to_be_bytes());
            let head_sum = checksum(&data[head_off..head_off + head_len]);
            data[head_entry + 4..head_entry + 8].copy_from_slice(&head_sum.to_be_bytes());
            let adj = 0xB1B0_AFBAu32.wrapping_sub(checksum(&data));
            data[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
        }
        data
    }

    fn face_name(input: &InputState) -> String {
        let editor = input.editor.borrow();
        let face = editor
            .as_ref()
            .expect("RichEdit")
            .props()
            .char_format
            .Base
            .szFaceName;
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        String::from_utf16_lossy(&face[..len])
    }

    fn format_family(input: &InputState) -> String {
        let format = input.format().expect("DirectWrite format");
        // SAFETY: COM calls on a live format with a buffer sized from its length.
        unsafe {
            let len = format.GetFontFamilyNameLength() as usize;
            let mut buf = vec![0u16; len + 1];
            format.GetFontFamilyName(&mut buf).expect("family name");
            String::from_utf16_lossy(&buf[..len])
        }
    }

    type InkBounds = (u32, u32, u32, u32);

    /// Renders `input`'s RichEdit text into an offscreen Direct2D bitmap using
    /// the same D2D / GDI rendering path as [`InputState::record`], and returns
    /// its alpha plane and ink bounding box `(left, top, right, bottom)`.
    fn render_input(input: &InputState) -> (Vec<u8>, Option<InkBounds>) {
        use windows::Win32::Graphics::{
            Direct2D::{
                Common::{
                    D2D_POINT_2U, D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_MAP_OPTIONS_READ,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        let gfx = crate::gfx::get().expect("gfx");
        let editor = input.editor.borrow();
        let e = editor.as_ref().expect("RichEdit");
        let client = e.props().client;
        let (w, h) = (360u32, 120u32);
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
        let s = input.scale.get().max(0.01);
        // SAFETY: COM calls on live objects; mapped memory is read before Unmap.
        unsafe {
            let dc = &gfx.dc;
            let target = dc
                .CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_TARGET))
                .expect("target bitmap");
            dc.SetTarget(&target);
            dc.SetDpi(96.0 * s, 96.0 * s);
            dc.BeginDraw();
            dc.Clear(None);
            if input.use_gdi.get() {
                let bw = (client.right - client.left).max(0) as u32;
                let bh = (client.bottom - client.top).max(0) as u32;
                let bgra = e.draw_gdi_bgra(client).expect("GDI TxDraw");
                let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0 * s,
                    dpiY: 96.0 * s,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bmp = dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: bw,
                            height: bh,
                        },
                        Some(bgra.as_ptr().cast()),
                        bw * 4,
                        &bmp_props,
                    )
                    .expect("GDI bitmap");
                dc.SetTransform(&Matrix3x2::identity());
                let dest = rect_f(
                    client.left as f32 / s,
                    client.top as f32 / s,
                    bw as f32 / s,
                    bh as f32 / s,
                );
                dc.DrawBitmap(
                    &bmp,
                    Some(&dest),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
            } else {
                let k = richedit::target_scale(HWND::default(), s);
                dc.SetTransform(&Matrix3x2 {
                    M11: k,
                    M12: 0.0,
                    M21: 0.0,
                    M22: k,
                    M31: 0.0,
                    M32: 0.0,
                });
                assert!(e.draw(dc.as_raw(), client));
            }
            dc.SetTransform(&Matrix3x2::identity());
            dc.EndDraw(None, None).expect("EndDraw");
            dc.SetTarget(None);
            dc.SetDpi(96.0, 96.0);
            let read = dc
                .CreateBitmap(
                    size,
                    None,
                    0,
                    &props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
                )
                .expect("read bitmap");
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
            .expect("CopyFromBitmap");
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
            let mut alpha = Vec::with_capacity((w * h) as usize);
            let mut bounds: Option<(u32, u32, u32, u32)> = None;
            for y in 0..h {
                let row = std::slice::from_raw_parts(
                    mapped.bits.add((y * mapped.pitch) as usize),
                    (w * 4) as usize,
                );
                for x in 0..w {
                    let a = row[(x * 4 + 3) as usize];
                    alpha.push(a);
                    if a > 40 {
                        bounds = Some(match bounds {
                            None => (x, y, x, y),
                            Some((l, t, r, b)) => (l.min(x), t.min(y), r.max(x), b.max(y)),
                        });
                    }
                }
            }
            read.Unmap().expect("Unmap");
            (alpha, bounds)
        }
    }

    fn make_input_with_family(
        surface: &Rc<Surface>,
        id: NodeId,
        font_family: &str,
        text: &str,
    ) -> (NshView, Rc<InputState>, InputConfig) {
        let view = NshView::new(id, nsh_core::ViewKind::Input);
        create(surface, &view);
        let input = input_of(&view).expect("input");
        let mut cfg = InputConfig {
            multiline: true,
            placeholder: "Placeholder".to_owned(),
            ..Default::default()
        };
        cfg.style.font_family = Some(nsh_core::FontFamily::new(font_family));
        cfg.style.font_size = Points(24.0);
        cfg.style.color = Color::BLACK;
        config(surface, &view, &cfg);
        content(
            &view,
            Bounds::new(Point::default(), Size::new(Points(340.0), Points(100.0))),
        );
        value(&view, text, 1);
        (view, input, cfg)
    }

    /// An explicit opaque `selectionColor` turns acetate selection off, so
    /// RichEdit paints it as set instead of blending it toward the system
    /// window color; without one (or a transparent one, as OTP fields set)
    /// acetate keeps its default.
    #[test]
    fn an_explicit_selection_color_turns_acetate_selection_off() {
        use windows::Win32::UI::Controls::RichEdit::EM_GETEDITSTYLEEX;
        let surface = Surface::new(Default::default());
        let (view, input, mut cfg) = make_input_with_family(&surface, 505, "Segoe UI", "ab");
        let acetate_off = |input: &InputState| {
            editor(input).send(EM_GETEDITSTYLEEX, 0, 0).0.0 as u32 & SES_EX_NOACETATESELECTION != 0
        };
        assert!(!acetate_off(&input));

        cfg.selection_color = Some(Color(0x4772_b3ff));
        config(&surface, &view, &cfg);
        assert!(acetate_off(&input));

        cfg.selection_color = Some(Color(0x0000_0000));
        config(&surface, &view, &cfg);
        assert!(!acetate_off(&input));

        cfg.selection_color = None;
        config(&surface, &view, &cfg);
        assert!(!acetate_off(&input));
    }

    #[test]
    fn families() {
        assert_eq!(family(Some("ui-monospace")), "Consolas");
        assert_eq!(family(Some("'No Such Family', serif")), "Times New Roman");
        assert_eq!(family(Some("'Segoe UI', serif")), "Segoe UI");
        assert_eq!(family(Some("serif")), "Times New Roman");
        assert_eq!(family(Some("SF Mono, monospace")), "Consolas");
        assert_eq!(family(Some("Menlo")), "Consolas");
        assert!(!family(None).is_empty());
    }

    #[test]
    fn face_name_respects_limit_without_splitting_surrogates() {
        let mut buf = [0xFFFFu16; 32];
        // 30 ASCII units + a 2-unit emoji (total 32): the emoji must be omitted
        // rather than leaving an unpaired high surrogate at index 30.
        let long = format!("{}😀", "a".repeat(30));
        copy_face_name(&mut buf, &long);
        assert_eq!(buf[30], 0);
        assert_eq!(buf[31], 0);
        assert_eq!(String::from_utf16(&buf[..30]).unwrap(), "a".repeat(30));

        // 31 ASCII units fit exactly with NUL at index 31.
        copy_face_name(&mut buf, &"b".repeat(40));
        assert_eq!(buf[31], 0);
        assert_eq!(String::from_utf16(&buf[..31]).unwrap(), "b".repeat(31));
    }

    #[test]
    fn family_stacks_and_aliases_resolve_and_render_in_richedit() {
        let surface = Surface::new(Default::default());
        let (_, fallback, _) = make_input_with_family(
            &surface,
            101,
            "No Such Family, Consolas, monospace",
            "Il1 0O",
        );
        let (_, consolas, _) = make_input_with_family(&surface, 102, "Consolas", "Il1 0O");
        let (_, segoe, _) = make_input_with_family(&surface, 103, "Segoe UI", "Il1 0O");
        let (_, alias_stack, _) =
            make_input_with_family(&surface, 104, "SF Mono, monospace", "Il1 0O");
        let (_, alias_only, _) =
            make_input_with_family(&surface, 105, "No Such Family, SF Mono", "Il1 0O");
        let (_, quoted_comma, _) =
            make_input_with_family(&surface, 106, "'ACME, Inc', Consolas", "Il1 0O");
        let (_, missing_only, _) =
            make_input_with_family(&surface, 107, "No Such Family", "Il1 0O");

        assert_eq!(face_name(&fallback), "Consolas");
        assert_eq!(format_family(&fallback), "Consolas");
        assert_eq!(face_name(&alias_stack), "Consolas");
        assert_eq!(format_family(&alias_stack), "Consolas");
        assert_eq!(face_name(&alias_only), "Consolas");
        assert_eq!(format_family(&alias_only), "Consolas");
        assert_eq!(face_name(&quoted_comma), "Consolas");
        assert_eq!(format_family(&quoted_comma), "Consolas");
        assert_eq!(face_name(&missing_only), &*crate::text::ui_family());

        let (fallback_px, fallback_ink) = render_input(&fallback);
        let (consolas_px, consolas_ink) = render_input(&consolas);
        let (segoe_px, _) = render_input(&segoe);
        let (alias_px, _) = render_input(&alias_only);
        assert!(fallback_ink.is_some(), "fallback input drew no ink");
        assert_eq!(fallback_ink, consolas_ink);
        assert_eq!(fallback_px, consolas_px);
        assert_eq!(alias_px, consolas_px);
        assert_ne!(
            fallback_px, segoe_px,
            "fallback stack rendered as Segoe UI instead of Consolas"
        );
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn registered_font_resolves_and_renders_after_input_creation() {
        use nsh_core::TextEngine;

        let surface = Surface::new(Default::default());
        let (view, input, cfg) =
            make_input_with_family(&surface, 201, "PacifInp, Consolas, monospace", "gpMM");
        let (_, segoe, _) = make_input_with_family(&surface, 202, "Segoe UI", "gpMM");

        // Before registration: falls back to Consolas and caches DirectWrite format.
        assert!(!input.use_gdi.get());
        assert_eq!(face_name(&input), "Consolas");
        assert_eq!(format_family(&input), "Consolas");
        let line_height_before = input.font_line().height;
        let _ = input.placeholder_layout();
        let (pixels_before, ink_before) = render_input(&input);
        assert!(ink_before.is_some());

        // Register the custom font after the input was already created and configured.
        let font_data = renamed_pacifico("PacifInp");
        crate::text::DWriteTextEngine::default()
            .register_font(&font_data)
            .expect("register custom font");

        // Core::fonts_changed() re-sends the same InputConfig to the platform.
        config(&surface, &view, &cfg);

        assert!(
            input.use_gdi.get(),
            "custom font should switch RichEdit to GDI mode"
        );
        assert_eq!(
            input.text(),
            "gpMM",
            "switching RichEdit mode must preserve held text"
        );
        assert_eq!(face_name(&input), "PacifInp");
        assert_eq!(format_family(&input), "PacifInp");
        let line_height_after = input.font_line().height;
        // Pacifico is over 1.5 ems tall (at 24 pt, > 36 pt), much taller than Consolas.
        assert!(
            line_height_after > 36.0 && line_height_after > line_height_before + 4.0,
            "DirectWrite format did not switch to registered font: before={line_height_before}, after={line_height_after}"
        );

        let (pixels_after, ink_after) = render_input(&input);
        let (segoe_pixels, ink_segoe) = render_input(&segoe);
        // Also compare against RichEdit's own raw fallback for an unregistered
        // face name (both D2D and GDI), proving AddFontMemResourceEx actually
        // resolved the custom font rather than hitting default font substitution.
        let (_, raw_missing, _) = make_input_with_family(&surface, 203, "Segoe UI", "gpMM");
        raw_missing.with_editor(|e| {
            e.update(
                |p| copy_face_name(&mut p.char_format.Base.szFaceName, "UnregFont"),
                TXTBIT_CHARFORMATCHANGE,
            );
        });
        let (unreg_pixels, ink_unreg) = render_input(&raw_missing);
        assert!(ink_after.is_some(), "custom font input drew no ink");
        assert_ne!(
            pixels_after, pixels_before,
            "RichEdit did not render with the registered font (matched pre-registration Consolas): before={ink_before:?}, after={ink_after:?}"
        );
        assert_ne!(
            pixels_after, segoe_pixels,
            "RichEdit fell back to Segoe UI instead of the registered font: segoe={ink_segoe:?}, after={ink_after:?}"
        );
        assert_ne!(
            pixels_after, unreg_pixels,
            "RichEdit fell back to its unknown-font default instead of the registered font: unreg={ink_unreg:?}, after={ink_after:?}"
        );
        let (_, t, _, b) = ink_after.expect("custom ink");
        let (_, ut, _, ub) = ink_unreg.expect("unregistered ink");
        let custom_h = b - t;
        let unreg_h = ub - ut;
        // Pacifico's cursive glyphs are substantially taller than Windows'
        // default fallback font at 24 pt (~30 px vs ~18 px).
        assert!(
            custom_h > unreg_h + 6,
            "custom ink height did not reflect Pacifico's taller glyphs: after={ink_after:?}, unreg={ink_unreg:?}"
        );

        // Verify dark-mode white text also recovers non-empty alpha via dual-pass matting.
        let mut white_cfg = cfg.clone();
        white_cfg.style.color = Color::rgba(255, 255, 255, 255);
        config(&surface, &view, &white_cfg);
        let (_, white_ink) = render_input(&input);
        assert_eq!(
            white_ink, ink_after,
            "white custom-font text ink bounds differed from black"
        );

        // Switching back to a system font restores D2D mode and preserves text.
        let mut sys_cfg = cfg.clone();
        sys_cfg.style.font_family = Some(nsh_core::FontFamily::new("Consolas"));
        config(&surface, &view, &sys_cfg);
        assert!(!input.use_gdi.get());
        assert_eq!(input.text(), "gpMM");
        assert_eq!(face_name(&input), "Consolas");
    }

    #[test]
    fn returns() {
        use SubmitBehavior::*;
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let alt = Modifiers { alt: true, ..none };
        let ctrl = Modifiers { ctrl: true, ..none };
        // A single line always submits.
        assert_eq!(return_key(BlurAndSubmit, false, none), Some(true));
        assert_eq!(return_key(Submit, false, shift), Some(false));
        // Several lines: as `submitBehavior` says; Shift and Alt break the
        // line.
        assert_eq!(return_key(Newline, true, none), None);
        assert_eq!(return_key(Submit, true, none), Some(false));
        assert_eq!(return_key(BlurAndSubmit, true, ctrl), Some(true));
        assert_eq!(return_key(Submit, true, shift), None);
        assert_eq!(return_key(BlurAndSubmit, true, alt), None);
    }

    #[test]
    fn colors() {
        assert_eq!(
            colorref(Color::rgba(0x11, 0x22, 0x33, 0xff)),
            COLORREF(0x332211)
        );
        // A COLORREF has no alpha: transparent comes out black, so the
        // drawing takes the alpha apart.
        assert_eq!(colorref(Color::rgba(0, 0, 0, 0)), COLORREF(0));
        assert_eq!(alpha(Color::rgba(0, 0, 0, 0)), 0.0);
        assert_eq!(alpha(Color::rgba(0x11, 0x22, 0x33, 0xff)), 1.0);
        assert!((alpha(Color::rgba(0, 0, 0, 0x80)) - 0.502).abs() < 0.001);
    }

    #[test]
    fn mouse_positions() {
        assert_eq!(mouse_lparam(3, 4), 0x0004_0003);
        // Negative coordinates are signed words.
        assert_eq!(mouse_lparam(-1, 0) & 0xffff, 0xffff);
    }

    #[test]
    fn bits() {
        let mut c = InputConfig {
            editable: true,
            ..Default::default()
        };
        assert_eq!(base_bits(&c) & TXTBIT_MULTILINE, 0);
        c.multiline = true;
        c.secure = true;
        c.editable = false;
        let b = base_bits(&c);
        assert_ne!(b & TXTBIT_WORDWRAP, 0);
        assert_ne!(b & TXTBIT_USEPASSWORD, 0);
        assert_ne!(b & TXTBIT_READONLY, 0);
        assert_ne!(b & TXTBIT_D2DDWRITE, 0);
    }

    /// Chinese typed as character messages (`WM_CHAR`, no IME) is bound to
    /// a font that has its glyphs, as pasted text is, not left in the
    /// field's ANSI Latin run where it draws as boxes (#5631).
    #[test]
    fn typed_chinese_gets_a_font_with_its_glyphs() {
        use nsh_core::MountItem;
        use windows::Win32::UI::Controls::RichEdit::{
            CHARFORMAT2W, EM_GETCHARFORMAT, SCF_SELECTION,
        };
        let surface = Surface::new(Default::default());
        let apply = |items: &[MountItem]| {
            let mut m = surface.mounter.borrow_mut();
            for item in items {
                m.apply(&surface, item);
            }
            m.end_batch(&surface);
        };
        apply(&[
            MountItem::Create {
                id: 31,
                kind: nsh_core::ViewKind::Input,
            },
            MountItem::Insert {
                parent: nsh_core::ROOT_ID,
                child: 31,
                before: None,
            },
            MountItem::Input {
                id: 31,
                config: Box::default(),
            },
            MountItem::InputContent {
                id: 31,
                content: Bounds::new(Point::default(), Size::new(Points(200.0), Points(40.0))),
            },
        ]);
        let view = surface.mounter.borrow().views.get(31).unwrap();
        let input = input_of(&view).unwrap();
        focus(&view);
        let format_at = |pos: usize| -> (u8, String) {
            input.send(EM_SETSEL, pos, pos as isize + 1);
            let mut cf = CHARFORMAT2W::default();
            cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
            input.send(
                EM_GETCHARFORMAT,
                SCF_SELECTION as usize,
                &mut cf as *mut _ as isize,
            );
            let face = &cf.Base.szFaceName;
            let len = face.iter().position(|&u| u == 0).unwrap_or(face.len());
            (cf.Base.bCharSet.0, String::from_utf16_lossy(&face[..len]))
        };
        char_input(&surface, "a诊断");
        let latin = format_at(0);
        let typed = format_at(1);
        assert_ne!(typed, latin, "typed Chinese leaves the Latin run's font");
        // A paste of the same character, as `paste_content` makes it: the
        // insertion, then the edit processed (which gives characters the
        // field's font lacks their fallback face). The same character: each
        // one falls back on its own, as Text draws it, so another Han
        // character may get another face (on an en-US system, 诊 falls back
        // to Microsoft JhengHei UI and 信 to Yu Gothic UI).
        input.send(EM_SETSEL, 3, 3);
        replace_selection(&input, "诊");
        process(&surface, &view, &input);
        let pasted = format_at(3);
        eprintln!("#5631 latin={latin:?} typed={typed:?} pasted={pasted:?}");
        assert_eq!(input.text(), "a诊断诊");
        assert_eq!(
            typed.1, pasted.1,
            "typed Chinese has the pasted text's face"
        );
        assert_eq!(
            format_at(1),
            pasted,
            "typed and pasted Chinese end in one format"
        );
    }

    /// A selection JS sets with a value the field drops as stale (the user
    /// typed since JS saw the text) is dropped with it: its offsets are for
    /// JS's text, and the caret stays where the typing left it.
    #[test]
    fn a_selection_set_with_a_stale_value_is_dropped() {
        use nsh_core::{Command, MountItem};
        let surface = Surface::new(Default::default());
        let apply = |items: &[MountItem]| {
            let mut m = surface.mounter.borrow_mut();
            for item in items {
                m.apply(&surface, item);
            }
            m.end_batch(&surface);
        };
        apply(&[
            MountItem::Create {
                id: 30,
                kind: nsh_core::ViewKind::Input,
            },
            MountItem::Insert {
                parent: nsh_core::ROOT_ID,
                child: 30,
                before: None,
            },
            MountItem::Input {
                id: 30,
                config: Box::default(),
            },
            MountItem::InputContent {
                id: 30,
                content: Bounds::new(Point::default(), Size::new(Points(200.0), Points(40.0))),
            },
            MountItem::InputValue {
                id: 30,
                text: "a".into(),
                count: 0,
            },
        ]);
        let view = surface.mounter.borrow().views.get(30).unwrap();
        let input = input_of(&view).unwrap();
        focus(&view);
        // The user types "b" before JS's answer to "a" comes.
        char_input(&surface, "b");
        assert_eq!(input.text(), "ab");
        apply(&[
            MountItem::InputValue {
                id: 30,
                text: "A".into(),
                count: 0,
            },
            MountItem::Command {
                id: 30,
                command: Command::SetSelection { start: 1, end: 1 },
            },
        ]);
        assert_eq!(input.text(), "ab", "the stale value is dropped");
        assert_eq!(
            input.selection(),
            (2, 2),
            "the caret stays after the typing"
        );
        // A selection on its own still applies.
        apply(&[MountItem::Command {
            id: 30,
            command: Command::SetSelection { start: 1, end: 1 },
        }]);
        assert_eq!(input.selection(), (1, 1));
        // The focus map outlives the test: it must not hold the view.
        blur_all(&surface);
    }

    /// Dropping a stale `InputValue` (either immediately or when flushed after
    /// an IME composition ends) must leave `reported_text` intact so later
    /// edits back to that stale text still emit `ChangeText` and `KeyPress`.
    #[test]
    fn dropping_a_stale_value_keeps_reported_text_intact() {
        use nsh_core::MountItem;
        let surface = Surface::new(Default::default());
        surface.record_events();
        let apply = |items: &[MountItem]| {
            let mut m = surface.mounter.borrow_mut();
            for item in items {
                m.apply(&surface, item);
            }
            m.end_batch(&surface);
        };
        apply(&[
            MountItem::Create {
                id: 30,
                kind: nsh_core::ViewKind::Input,
            },
            MountItem::Insert {
                parent: nsh_core::ROOT_ID,
                child: 30,
                before: None,
            },
            MountItem::Input {
                id: 30,
                config: Box::default(),
            },
            MountItem::InputContent {
                id: 30,
                content: Bounds::new(Point::default(), Size::new(Points(200.0), Points(40.0))),
            },
            MountItem::InputValue {
                id: 30,
                text: "a".into(),
                count: 0,
            },
        ]);
        let view = surface.mounter.borrow().views.get(30).unwrap();
        view.state_mut().events.set(EventKind::KeyPress, true);
        let input = input_of(&view).unwrap();
        focus(&view);
        surface.take_events();

        // User types "b" -> "ab" (count 1), then JS sends stale "a" (count 0).
        char_input(&surface, "b");
        assert_eq!(input.text(), "ab");
        assert_eq!(input.count.get(), 1);
        assert!(surface.take_events().contains(&(
            30,
            EventKind::ChangeText,
            EventPayload::Text {
                text: "ab".into(),
                count: 1,
            },
        )));

        apply(&[MountItem::InputValue {
            id: 30,
            text: "a".into(),
            count: 0,
        }]);
        assert_eq!(input.text(), "ab");
        surface.take_events();

        let back = crate::input::KeyEvent {
            vk: VK_BACK.0,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        assert!(key(&surface, &back));
        assert_eq!(input.text(), "a");
        assert_eq!(input.count.get(), 2);
        let events = surface.take_events();
        assert!(events.contains(&(
            30,
            EventKind::ChangeText,
            EventPayload::Text {
                text: "a".into(),
                count: 2,
            },
        )));
        assert!(events.contains(&(
            30,
            EventKind::KeyPress,
            EventPayload::Map(vec![("key", PayloadValue::Str("Backspace".into()))]),
        )));

        // Same when a stale value arrives during IME composition and flushes on commit.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "n");
        process(&surface, &view, &input);
        apply(&[MountItem::InputValue {
            id: 30,
            text: "a".into(),
            count: 2,
        }]);
        input.send(EM_SETSEL, 1, 2);
        replace_selection(&input, "你");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert_eq!(input.text(), "a你");
        assert_eq!(input.count.get(), 3);
        surface.take_events();

        assert!(key(&surface, &back));
        assert_eq!(input.text(), "a");
        assert_eq!(input.count.get(), 4);
        let events = surface.take_events();
        assert!(events.contains(&(
            30,
            EventKind::ChangeText,
            EventPayload::Text {
                text: "a".into(),
                count: 4,
            },
        )));
        assert!(events.contains(&(
            30,
            EventKind::KeyPress,
            EventPayload::Map(vec![("key", PayloadValue::Str("Backspace".into()))]),
        )));
        blur_all(&surface);
    }

    #[test]
    fn input_clips_to_bounds_and_avoids_rerecord_on_scroll_and_blink() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        surface.resized((400, 200), 1.0);
        let (view, input, _) = make_input_with_family(&surface, 301, "Segoe UI", "Hello world");
        assert!(input.clips_to_bounds());
        view.insert_before(&surface.root, None);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(10.0), Points(20.0)),
            Size::new(Points(340.0), Points(100.0)),
        );
        assert!(
            crate::render::drawn_area(&view).is_some(),
            "clipped input must participate in partial-damage tracking"
        );
        let target = crate::render::target_bitmap(&gfx.dc, (400, 200), 1.0).unwrap();
        let draw_once = || {
            crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).unwrap();
        };
        draw_once();
        assert_eq!(input.record_count.get(), 1);

        // Moving the view's origin (as happens on every parent scroll frame)
        // must reuse the cached command list without re-recording RichEdit.
        view.state_mut().frame.origin.y = Points(64.0);
        draw_once();
        assert_eq!(
            input.record_count.get(),
            1,
            "unfocused origin shift must not re-record RichEdit"
        );

        // Caret blink toggle does not dirty RichEdit's text command list
        // (even while focused).
        input.focused.set(true);
        draw_once();
        let after_focus = input.record_count.get();
        input.caret_on.set(false);
        draw_once();
        assert_eq!(input.record_count.get(), after_focus);
        input.caret_on.set(true);
        draw_once();
        assert_eq!(input.record_count.get(), after_focus);
        input.focused.set(false);

        // A root-level transform is reflected in `follow()` / `draw()` window
        // origins via `to_window()` so caret and IME coordinates stay aligned.
        surface
            .root
            .state_mut()
            .style
            .transform
            .push(nsh_core::TransformKind::TranslateX, 25.0);
        input.follow(&view);
        assert_eq!(
            input.origin.get(),
            (35, 64),
            "follow() must include root transform via to_window()"
        );
        surface.root.state_mut().style.transform = Default::default();
        input.follow(&view);

        // Editing the text marks RichEdit dirty and re-records once.
        value(&view, "Updated text", 2);
        draw_once();
        assert_eq!(input.record_count.get(), after_focus + 1);

        // Resizing changes DrawnKey::size_px and re-records once.
        content(
            &view,
            Bounds::new(Point::default(), Size::new(Points(260.0), Points(100.0))),
        );
        draw_once();
        assert_eq!(input.record_count.get(), after_focus + 2);

        // Switching to secure mode immediately drops any cached plaintext
        // recording so a failed re-record can never replay plaintext.
        let mut secure_cfg = input.config.borrow().clone();
        secure_cfg.secure = true;
        config(&surface, &view, &secure_cfg);
        assert!(
            input.drawn.borrow().is_none(),
            "switching to secure mode must immediately drop cached plaintext"
        );
        draw_once();
        assert_eq!(input.record_count.get(), after_focus + 3);
    }

    #[test]
    fn zoomed_ancestor_scales_ime_caret_transform_and_round_trips() {
        use windows::Win32::{
            Foundation::POINT,
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
        };

        let surface = Surface::new(Default::default());
        surface.resized((800, 600), 1.0);

        // Build a 2× zoomed ScrollView ancestor containing an Input view at 96 DPI.
        let scroll = NshView::new(401, nsh_core::ViewKind::Scroll);
        scroll.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(400.0), Points(300.0)),
        );
        {
            let mut st = scroll.state_mut();
            let s = st.scroll.as_mut().expect("scroll state");
            s.content = Size::new(Points(400.0), Points(300.0));
            s.behavior.min_zoom = 0.5;
            s.behavior.max_zoom = 4.0;
            s.zoom = 2.0;
        }
        scroll.insert_before(&surface.root, None);

        let view = NshView::new(402, nsh_core::ViewKind::Input);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(10.0), Points(20.0)),
            Size::new(Points(200.0), Points(40.0)),
        );
        view.insert_before(&scroll, None);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        config(&surface, &view, &InputConfig::default());
        content(
            &view,
            Bounds::new(Point::default(), Size::new(Points(200.0), Points(40.0))),
        );
        input.follow(&view);

        let (ox, oy) = input.origin.get();
        let expected_origin = view
            .to_window()
            .and_then(|m| m.map(0.0, 0.0))
            .map(|(x, y)| (x.round() as i32, y.round() as i32))
            .expect("zoomed origin");
        assert_eq!((ox, oy), expected_origin);

        // Caret 50 DIP from field origin in RichEdit client space must map 100 px
        // from field origin in window and screen space, and round-trip cleanly.
        let caret_re = POINT { x: ox + 50, y: oy };
        let mapped_win = {
            let e = editor(&input);
            let win = e
                .client_transform()
                .client_to_window(caret_re)
                .expect("window point");
            assert_eq!(win, POINT { x: ox + 100, y: oy });
            assert_eq!(e.client_transform().window_to_client(win), Some(caret_re));
            win
        };

        // Exercise real Win32 `ClientToScreen` / `ScreenToClient` via `tx_client_to_screen`
        // and `tx_screen_to_client` against a live HWND.
        // SAFETY: creates and destroys a hidden popup window on this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WS_POPUP,
                140,
                90,
                400,
                300,
                None,
                None,
                None,
                None,
            )
            .expect("test hwnd")
        };
        let mut win_scr = POINT::default();
        // SAFETY: live window handle and valid out point.
        assert!(unsafe { ClientToScreen(hwnd, &mut win_scr) }.as_bool());
        {
            let e = editor(&input);
            e.show_in(hwnd);
            let scr = e
                .host_client_to_screen(caret_re)
                .expect("tx_client_to_screen");
            assert_eq!(
                scr,
                POINT {
                    x: win_scr.x + mapped_win.x,
                    y: win_scr.y + mapped_win.y,
                }
            );
            assert_eq!(e.host_screen_to_client(scr), Some(caret_re));
        }

        // CSS `scale(2.0)` on an ancestor also updates transform through `draw()`.
        scroll.state_mut().scroll.as_mut().expect("scroll").zoom = 1.0;
        {
            let mut st = scroll.state_mut();
            st.style.transform_origin = nsh_core::TransformOrigin {
                x: nsh_core::geometry::DefiniteLength::Absolute(
                    nsh_core::geometry::AbsoluteLength::Points(Points::ZERO),
                ),
                y: nsh_core::geometry::DefiniteLength::Absolute(
                    nsh_core::geometry::AbsoluteLength::Points(Points::ZERO),
                ),
                z: Points::ZERO,
            };
            st.style.transform.push(nsh_core::TransformKind::Scale, 2.0);
        }
        if let Ok(gfx) = crate::gfx::get() {
            let target = crate::render::target_bitmap(&gfx.dc, (800, 600), 1.0).unwrap();
            crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).unwrap();
        } else {
            input.follow(&view);
        }
        let (ox2, oy2) = input.origin.get();
        assert_eq!((ox2, oy2), (20, 40));
        {
            let e = editor(&input);
            let caret2 = POINT {
                x: ox2 + 50,
                y: oy2,
            };
            let win2 = e
                .client_transform()
                .client_to_window(caret2)
                .expect("css scale forward");
            assert_eq!(
                win2,
                POINT {
                    x: ox2 + 100,
                    y: oy2
                }
            );
            assert_eq!(e.client_transform().window_to_client(win2), Some(caret2));
        }

        // Singular zero-scale ancestor degrades safely without NaN / div-by-zero.
        {
            let mut st = scroll.state_mut();
            st.style.transform = Default::default();
            st.style.transform.push(nsh_core::TransformKind::Scale, 0.0);
        }
        input.follow(&view);
        {
            let e = editor(&input);
            let (ox0, oy0) = input.origin.get();
            let mapped0 = e
                .client_transform()
                .client_to_window(POINT {
                    x: ox0 + 50,
                    y: oy0,
                })
                .expect("zero-scale forward stays finite");
            assert_eq!(mapped0, POINT { x: ox0, y: oy0 });
            assert_eq!(e.client_transform().window_to_client(mapped0), None);
        }

        // Unzoomed (1.0×) collapses back to Identity for bit-for-bit preservation.
        scroll.state_mut().style.transform = Default::default();
        input.follow(&view);
        assert_eq!(
            editor(&input).client_transform(),
            richedit::ClientTransform::Identity
        );

        // SAFETY: destroys the test window we created above.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn synchronous_host_composition_defers_backend_switch_before_timer() {
        let surface = Surface::new(Default::default());
        let (view, input, cfg) = make_input_with_family(&surface, 501, "Segoe UI", "hello world");
        // Start in GDI mode so switching back to system Segoe UI (`gdi_custom == false`)
        // requests a backend switch without modifying global `font_generation`.
        input.ensure_editor_mode(true);
        assert!(input.use_gdi.get());
        assert!(editor(&input).try_set_selection(2, 7));
        editor(&input).take_notes();
        let original_host = editor(&input).host_ptr();

        // Simulate TSF `EN_STARTCOMPOSITION` recorded synchronously by the RichEdit
        // host BEFORE the `NOTES_LATER` timer has run `process()`.
        input.with_editor(Editor::start_composition);
        assert!(input.composing.get().is_none());
        assert_eq!(input.with_editor(Editor::is_composing), Some(true));

        // A queued font configuration arriving before `process()` MUST defer via
        // `pending_gdi` and keep the live editor (and its TSF composition) intact.
        config(&surface, &view, &cfg);
        assert_eq!(
            editor(&input).host_ptr(),
            original_host,
            "synchronous host composition must block editor replacement"
        );
        assert!(input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(false));
        assert_eq!(input.text(), "hello world");
        assert_eq!(input.selection(), (2, 7));

        // Delivering `EN_STARTCOMPOSITION` through `process()` keeps the switch deferred.
        process(&surface, &view, &input);
        assert!(input.composing.get().is_some());
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert_eq!(input.pending_gdi.get(), Some(false));

        // Once composition ends, `process()` reconciles the pending switch cleanly.
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert!(!input.is_composing());
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), None);
        assert_ne!(editor(&input).host_ptr(), original_host);
        assert_eq!(input.text(), "hello world");
        assert_eq!(input.selection(), (2, 7));
    }

    #[test]
    fn failed_composition_end_migration_preserves_pending_gdi_until_retry_succeeds() {
        let surface = Surface::new(Default::default());
        surface.resized((400, 200), 1.0);
        let (view, input, cfg) = make_input_with_family(&surface, 502, "Segoe UI", "alpha beta");
        view.insert_before(&surface.root, None);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(10.0), Points(20.0)),
            Size::new(Points(340.0), Points(100.0)),
        );

        // Start in GDI mode; `cfg` resolves to system Segoe UI (`gdi_custom == false`)
        // with unchanged `font_generation`.
        input.ensure_editor_mode(true);
        assert!(input.use_gdi.get());
        assert!(editor(&input).try_set_selection(1, 5));
        editor(&input).take_notes();
        let original_host = editor(&input).host_ptr();
        let gen_before = crate::text::font_generation();

        // Request font switch during active composition.
        input.with_editor(Editor::start_composition);
        process(&surface, &view, &input);
        config(&surface, &view, &cfg);
        assert_eq!(input.pending_gdi.get(), Some(false));
        assert_eq!(editor(&input).host_ptr(), original_host);

        // Composition ends, but the first migration attempt fails transiently on `TxSetText`.
        richedit::fail_next_set_text();
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);

        assert_eq!(
            crate::text::font_generation(),
            gen_before,
            "test requires unchanged font_generation"
        );
        assert_eq!(
            editor(&input).host_ptr(),
            original_host,
            "failed migration must keep original editor"
        );
        assert!(input.use_gdi.get());
        assert_eq!(
            input.pending_gdi.get(),
            Some(false),
            "pending_gdi must NOT be cleared on failed migration"
        );
        assert_eq!(input.text(), "alpha beta");
        assert_eq!(input.selection(), (1, 5));

        // Next safe point (`draw()` when gfx is available, else `process()`) retries
        // without another `config()` or `font_generation` bump, succeeds, and clears `pending_gdi`.
        if let Ok(gfx) = crate::gfx::get() {
            let target = crate::render::target_bitmap(&gfx.dc, (400, 200), 1.0).unwrap();
            crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).unwrap();
        } else {
            process(&surface, &view, &input);
        }
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), None);
        assert_ne!(editor(&input).host_ptr(), original_host);
        assert_eq!(input.text(), "alpha beta");
        assert_eq!(input.selection(), (1, 5));
    }

    #[test]
    fn migration_is_transactional_for_text_and_selection() {
        let surface = Surface::new(Default::default());
        let (_, input, _) = make_input_with_family(&surface, 503, "Segoe UI", "first\nsecond");
        assert!(!input.use_gdi.get());
        assert!(editor(&input).try_set_selection(2, 9));
        assert_eq!(input.selection(), (2, 9));
        let original_host = editor(&input).host_ptr();

        // 1. Source `TxGetText` failure keeps original editor, text, selection, and retry intent.
        editor(&input).fail_next_get_text();
        input.ensure_editor_mode(true);
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(true));
        assert_eq!(input.text(), "first\nsecond");
        assert_eq!(input.selection(), (2, 9));

        // 2. Source `EM_EXGETSEL` failure (after `TxGetText` succeeds) keeps original editor intact.
        editor(&input).fail_next_get_selection();
        input.ensure_editor_mode(true);
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(true));
        assert_eq!(input.text(), "first\nsecond");
        assert_eq!(input.selection(), (2, 9));

        // 3. Destination `TxSetText` failure keeps original editor intact.
        richedit::fail_next_set_text();
        input.ensure_editor_mode(true);
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(true));
        assert_eq!(input.text(), "first\nsecond");
        assert_eq!(input.selection(), (2, 9));

        // 4. Destination `EM_EXSETSEL` failure (after `TxSetText` succeeds) keeps original editor intact.
        richedit::fail_next_set_selection();
        input.ensure_editor_mode(true);
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(true));
        assert_eq!(input.text(), "first\nsecond");
        assert_eq!(input.selection(), (2, 9));

        // 5. Cancelling back to the current mode clears `pending_gdi`.
        input.ensure_editor_mode(false);
        assert_eq!(editor(&input).host_ptr(), original_host);
        assert_eq!(input.pending_gdi.get(), None);

        // 6. Unobstructed migration succeeds and preserves both text and selection.
        input.ensure_editor_mode(true);
        assert_ne!(editor(&input).host_ptr(), original_host);
        assert!(input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), None);
        assert_eq!(input.text(), "first\nsecond");
        assert_eq!(input.selection(), (2, 9));
    }

    #[test]
    fn committed_tsf_edit_before_notes_timer_emits_change_text_before_font_migration() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.resized((400, 200), 1.0);
        let (view, input, cfg) = make_input_with_family(&surface, 504, "Segoe UI", "ab");
        view.insert_before(&surface.root, None);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(10.0), Points(20.0)),
            Size::new(Points(340.0), Points(100.0)),
        );
        view.state_mut()
            .events
            .set(EventKind::CompositionChange, true);

        // Start in GDI mode so switching back to system Segoe UI (`gdi_custom == false`)
        // requests a backend switch.
        input.ensure_editor_mode(true);
        assert!(input.use_gdi.get());
        input.send(EM_SETSEL, 1, 1);
        editor(&input).take_notes();
        surface.take_events();
        let original_host = editor(&input).host_ptr();
        let host_dropped = Rc::new(Cell::new(false));
        editor(&input).set_drop_probe(host_dropped.clone());

        // Start composition, queue a font switch, commit text, and end composition —
        // all BEFORE the deferred `NOTES_LATER` timer runs `timer_proc`.
        input.with_editor(Editor::start_composition);
        config(&surface, &view, &cfg);
        assert_eq!(input.pending_gdi.get(), Some(false));
        assert_eq!(editor(&input).host_ptr(), original_host);
        replace_selection(&input, "你");
        input.with_editor(Editor::end_composition);
        assert!(!input.is_composing());
        assert_eq!(
            input.with_editor(Editor::has_pending_edit_notes),
            Some(true),
            "committed edit before timer must hold pending edit notes"
        );

        // Normal Win32 ordering: a paint arrives before the `NOTES_LATER` timer.
        // Migration MUST defer so the source editor and its pending edit notes
        // are not dropped before `ChangeText` is reported.
        if let Ok(gfx) = crate::gfx::get() {
            let target = crate::render::target_bitmap(&gfx.dc, (400, 200), 1.0).unwrap();
            crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).unwrap();
        } else {
            input.ensure_editor_mode(false);
        }
        assert_eq!(
            editor(&input).host_ptr(),
            original_host,
            "pre-timer paint must not migrate away before ChangeText is delivered"
        );
        assert!(input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), Some(false));
        assert!(!host_dropped.get());
        assert!(surface.take_events().is_empty());

        // Dispatch through the REAL `richedit::timer_proc` entry (not calling
        // `process()` directly): `timer_proc` must keep the old `Host` and its
        // running `after_timer` closure alive across editor replacement, emit
        // exactly one `ChangeText` with the committed value, complete the
        // pending font switch, and release the old `Host` only after return.
        let fired = richedit::fire_notes_timer_for_host(original_host);
        assert!(fired, "expected scheduled NOTES_LATER timer to fire");
        assert!(
            host_dropped.get(),
            "old host must be freed cleanly once timer_proc drops its HostRef"
        );
        let events = surface.take_events();
        let changes: Vec<_> = events
            .iter()
            .filter(|(_, kind, _)| *kind == EventKind::ChangeText)
            .collect();
        assert_eq!(
            changes,
            vec![&(
                view.id(),
                EventKind::ChangeText,
                EventPayload::Text {
                    text: "a你b".into(),
                    count: 1,
                },
            )]
        );
        assert!(!input.use_gdi.get());
        assert_eq!(input.pending_gdi.get(), None);
        assert_ne!(editor(&input).host_ptr(), original_host);
        assert_eq!(input.text(), "a你b");
    }

    #[test]
    fn projected_ancestor_paint_preserves_ime_coordinates_in_both_directions() {
        use windows::Win32::{
            Foundation::POINT,
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
        };

        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        surface.resized((400, 300), 1.0);

        // Ancestor with CSS `perspective(400px) rotateY(30deg)` triggers `draw_projected`.
        let card = NshView::new(505, nsh_core::ViewKind::View);
        card.insert_before(&surface.root, None);
        {
            let mut st = card.state_mut();
            st.frame = Bounds::new(
                Point::new(Points(40.0), Points(30.0)),
                Size::new(Points(240.0), Points(120.0)),
            );
            st.style.transform_origin = nsh_core::TransformOrigin {
                x: nsh_core::geometry::DefiniteLength::Absolute(
                    nsh_core::geometry::AbsoluteLength::Points(Points(120.0)),
                ),
                y: nsh_core::geometry::DefiniteLength::Absolute(
                    nsh_core::geometry::AbsoluteLength::Points(Points(60.0)),
                ),
                z: Points::ZERO,
            };
            st.style
                .transform
                .push(nsh_core::TransformKind::Perspective, 400.0);
            st.style
                .transform
                .push(nsh_core::TransformKind::RotateY, 30.0);
        }

        let (view, input, _) = make_input_with_family(&surface, 506, "Segoe UI", "projected");
        view.insert_before(&card, None);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(20.0), Points(25.0)),
            Size::new(Points(180.0), Points(40.0)),
        );
        focus(&view);

        // Verify the ancestor produces a genuine non-affine projective matrix.
        let content = content_rect(&view, &input);
        let projected_m = crate::geom::Mat4::new()
            .translate(content.origin.x.0, content.origin.y.0)
            .then(&view.to_window().expect("attached to root"));
        assert!(!projected_m.is_affine(), "expected projective transform");

        // Paint through the real renderer (entering `draw_projected`).
        let target = crate::render::target_bitmap(&gfx.dc, (400, 300), 1.0).unwrap();
        crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).unwrap();

        // After painting, RichEdit's installed transform must STILL match the projected
        // ancestor (not the flattened offscreen matrix), in BOTH coordinate directions.
        // SAFETY: creates and destroys a hidden popup window on this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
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
        let mut win_scr = POINT::default();
        // SAFETY: live window handle and valid out point.
        assert!(unsafe { ClientToScreen(hwnd, &mut win_scr) }.as_bool());
        {
            let e = editor(&input);
            e.show_in(hwnd);
            let (ox, oy) = input.origin.get();
            // Sample a caret offset 160 DIP inside the field (away from the
            // card's rotateY center axis so perspective shifts x meaningfully).
            let caret_re = POINT {
                x: ox + 160,
                y: oy + 12,
            };
            let (exp_x, exp_y) = projected_m.map(160.0, 12.0).expect("projected point");
            let flat_x = ox + 160;
            assert!(
                (exp_x.round() as i32 - flat_x).abs() >= 5,
                "projected x ({exp_x}) must differ meaningfully from flat x ({flat_x})"
            );

            let scr = e
                .host_client_to_screen(caret_re)
                .expect("tx_client_to_screen");
            assert_eq!(
                scr,
                POINT {
                    x: win_scr.x + exp_x.round() as i32,
                    y: win_scr.y + exp_y.round() as i32,
                },
                "tx_client_to_screen must preserve projected coordinates after paint"
            );

            let back = e.host_screen_to_client(scr).expect("tx_screen_to_client");
            assert!(
                (back.x - caret_re.x).abs() <= 1 && (back.y - caret_re.y).abs() <= 1,
                "tx_screen_to_client must invert projected screen coords (got {back:?}, expected {caret_re:?})"
            );
        }
        // SAFETY: destroys the window created above.
        let _ = unsafe { DestroyWindow(hwnd) };
        blur(&view);
    }

    /// #3956: a system message font set to GB2312 (noMeiryoUI with a Chinese
    /// UI font) made Consolas inputs draw in another font. The input sets
    /// `ANSI_CHARSET` itself, so the system's character set never applies.
    #[test]
    fn latin_face_ignores_a_cjk_system_charset() {
        use windows::Win32::{
            Graphics::Gdi::GB2312_CHARSET,
            UI::Controls::RichEdit::{CHARFORMAT2W, EM_GETCHARFORMAT, SCF_SELECTION},
        };
        let surface = Surface::new(Default::default());
        let (_, plain, _) = make_input_with_family(&surface, 3956, "Consolas", "Il1 0O");
        let (_, input, _) = make_input_with_family(&surface, 3957, "Consolas", "Il1 0O");
        let (expected, _) = render_input(&plain);

        // What RichEdit took from such a system without a character set.
        input.with_editor(|e| {
            e.update(
                |p| {
                    p.char_format.Base.dwMask |= CFM_CHARSET;
                    p.char_format.Base.bCharSet = GB2312_CHARSET;
                },
                TXTBIT_CHARFORMATCHANGE,
            );
        });
        assert_ne!(
            render_input(&input).0,
            expected,
            "GB2312 no longer changes how Consolas draws; the test proves nothing"
        );

        input.apply_formats();
        let mut cf = CHARFORMAT2W::default();
        cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        input.send(
            EM_GETCHARFORMAT,
            SCF_SELECTION as usize,
            &mut cf as *mut _ as isize,
        );
        assert_eq!(cf.Base.bCharSet, ANSI_CHARSET);
        assert_eq!(
            render_input(&input).0,
            expected,
            "Consolas drew in another font"
        );

        // Chinese still falls back to a font that has it.
        let (_, cjk, _) = make_input_with_family(&surface, 3958, "Consolas", "中文");
        assert!(render_input(&cjk).1.is_some(), "Chinese drew no ink");
    }

    /// #3956: under a Chinese keyboard layout (Microsoft Pinyin, typing
    /// Latin letters), RichEdit gave every typed ASCII character Calibri
    /// unless the run was ANSI. Typed Latin keeps the input's face; typed
    /// Chinese still falls back, to the face itself when it has the glyphs.
    #[test]
    fn typed_latin_keeps_the_face_under_a_chinese_keyboard() {
        use windows::{
            Win32::UI::{
                Controls::RichEdit::{CHARFORMAT2W, EM_GETCHARFORMAT, SCF_SELECTION},
                Input::KeyboardAndMouse::{
                    ACTIVATE_KEYBOARD_LAYOUT_FLAGS, ActivateKeyboardLayout, GetKeyboardLayout,
                    KLF_ACTIVATE, LoadKeyboardLayoutW,
                },
            },
            core::w,
        };
        // SAFETY: switches this test thread's layout, restored below.
        let before = unsafe { GetKeyboardLayout(0) };
        let chinese = unsafe { LoadKeyboardLayoutW(w!("00000804"), KLF_ACTIVATE) }
            .expect("Chinese (PRC) keyboard layout");
        assert_eq!(chinese.0 as usize & 0xffff, 0x0804);
        let faces = |input: &InputState| {
            (0..input.with_editor(|e| e.text_units().len()).unwrap_or(0))
                .map(|i| {
                    input.send(EM_SETSEL, i, i as isize + 1);
                    let mut cf = CHARFORMAT2W::default();
                    cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
                    input.send(
                        EM_GETCHARFORMAT,
                        SCF_SELECTION as usize,
                        &mut cf as *mut _ as isize,
                    );
                    let face = String::from_utf16_lossy(&cf.Base.szFaceName);
                    face.trim_end_matches(' ').to_owned()
                })
                .collect::<Vec<_>>()
        };
        let surface = Surface::new(Default::default());
        for (id, family) in [(3959, "Consolas"), (3960, "SimSun")] {
            let (_, input, _) = make_input_with_family(&surface, id, family, "ab");
            input.send(EM_SETSEL, 2, 2);
            for c in "iiii".chars() {
                input.send(WM_CHAR, c as usize, 1);
            }
            assert_eq!(faces(&input), vec![family; 6], "typed Latin in {family}");
            input.send(EM_SETSEL, 6, 6);
            input.send(WM_CHAR, '中' as usize, 1);
            let faces = faces(&input);
            assert_eq!(faces.len(), 7);
            // Whether RichEdit swaps Consolas for a CJK face depends on the
            // runner's installed fonts and font linking, so only the SimSun
            // case is asserted here.
            if family == "SimSun" {
                assert_eq!(faces[6], family, "typed Chinese left SimSun");
            }
        }
        // SAFETY: the layout this thread had.
        let _ = unsafe { ActivateKeyboardLayout(before, ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0)) };
    }

    #[test]
    fn single_line_caret_stays_inside_a_compact_field_when_masking_changes() {
        let surface = Surface::new(Default::default());
        let size = (360, 80);
        surface.resized(size, 1.0);
        let view = NshView::new(25, nsh_core::ViewKind::Input);
        view.state_mut().frame = crate::geom::rect(16.0, 18.0, 304.0, 28.0);
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        let mut cfg = InputConfig {
            auto_focus: true,
            auto_correct: false,
            secure: true,
            ..Default::default()
        };
        cfg.style.font_family = Some(nsh_core::FontFamily::new("Consolas"));
        cfg.style.font_size = Points(14.0);
        cfg.style.color = Color::BLACK;
        config(&surface, &view, &cfg);
        const HEIGHT: f32 = 20.0;
        content(&view, crate::geom::rect(10.0, 4.0, 269.0, HEIGHT));
        char_input(&surface, "dummy-api-key");
        let gfx = crate::gfx::get().expect("Direct2D");
        let target = crate::render::target_bitmap(&gfx.dc, size, 1.0).expect("target");
        let input = input_of(&view).expect("input");
        for secure in [true, false, true] {
            cfg.secure = secure;
            config(&surface, &view, &cfg);
            crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).expect("paint");
            let caret = caret_bounds(&view, &input);
            let y = caret.origin.y.0 - 4.0;
            let height = caret.size.height.0;
            assert!(
                height > 0.0 && y >= 0.0 && y + height <= HEIGHT,
                "caret ({y}..{}) is clipped in a {HEIGHT}pt content box (secure={secure})",
                y + height
            );
        }
        let before = caret_bounds(&view, &input);
        let position = editor(&input).position(0);
        editor(&input).start_composition();
        process(&surface, &view, &input);
        assert_eq!(caret_bounds(&view, &input).origin.y, before.origin.y);
        assert_eq!(editor(&input).position(0).y, position.y);
        replace_selection(&input, "ni");
        process(&surface, &view, &input);
        assert_eq!(caret_bounds(&view, &input).origin.y, before.origin.y);
        assert_eq!(editor(&input).position(0).y, position.y);
        config(&surface, &view, &cfg);
        content(&view, crate::geom::rect(10.0, 4.0, 260.0, HEIGHT));
        crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).expect("preedit paint");
        assert_eq!(caret_bounds(&view, &input).origin.y, before.origin.y);
        assert_eq!(editor(&input).position(0).y, position.y);
        editor(&input).end_composition();
        process(&surface, &view, &input);
        crate::render::draw_into_for_test(&surface, &gfx, &target, 1.0).expect("commit paint");
        assert_eq!(caret_bounds(&view, &input).origin.y, before.origin.y);
        blur(&view);
    }

    #[test]
    fn translating_a_focused_field_shifts_its_cached_caret_with_the_client_rect() {
        use windows::Win32::Graphics::{
            Direct2D::{
                Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT},
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        let view = NshView::new(25, nsh_core::ViewKind::Input);
        view.state_mut().frame = Bounds::new(
            Point::new(Points(10.0), Points(20.0)),
            Size::new(Points(200.0), Points(40.0)),
        );
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        let input = input_of(&view).expect("input");
        config(&surface, &view, &InputConfig::default());
        content(
            &view,
            Bounds::new(Point::default(), Size::new(Points(200.0), Points(40.0))),
        );
        value(&view, "Hello world", 1);
        focus(&view);
        set_selection(&view, 5, 5);

        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: 400,
            height: 200,
        };
        // SAFETY: a COM call making a bitmap of this thread's device.
        let target = unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.expect("target");
        crate::render::draw_into(&surface, &gfx, &target, 1.0, false, None, None, None)
            .expect("initial draw");

        let before = input.caret_rect().expect("caret before move");
        assert!(
            before.0 > 0.0 && before.3 > 0.0,
            "caret at middle character must have non-zero x and height: {before:?}"
        );

        // Small overlapping translation of the field: RichEdit receives
        // TXTBIT_CLIENTRECTCHANGE without re-issuing TxSetCaretPos even across
        // a redraw, so the cached caret must shift with the client rect.
        view.state_mut().frame = Bounds::new(
            Point::new(Points(22.0), Points(36.0)),
            Size::new(Points(200.0), Points(40.0)),
        );
        input.follow(&view);
        let after_follow = input.caret_rect().expect("caret after follow");
        assert!(
            (after_follow.0 - before.0).abs() <= 1.0 && (after_follow.1 - before.1).abs() <= 1.0,
            "caret drifted after follow: before={before:?} after_follow={after_follow:?}"
        );
        crate::render::draw_into(&surface, &gfx, &target, 1.0, false, None, None, None)
            .expect("post-move draw");

        let after_draw = input.caret_rect().expect("caret after move and draw");
        assert!(
            (after_draw.0 - before.0).abs() <= 1.0 && (after_draw.1 - before.1).abs() <= 1.0,
            "caret drifted relative to moved field after draw: before={before:?} after_draw={after_draw:?}"
        );
        blur(&view);
    }

    #[test]
    fn richedit_body_and_typed_text_follow_input_locale() {
        use windows::Win32::UI::Controls::RichEdit::{
            CHARFORMAT2W, EM_GETCHARFORMAT, SCF_DEFAULT, SCF_SELECTION,
        };
        let lcid_at = |input: &InputState, pos: usize| -> u32 {
            input.send(EM_SETSEL, pos, pos as isize + 1);
            let mut cf = CHARFORMAT2W::default();
            cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
            input.send(
                EM_GETCHARFORMAT,
                SCF_SELECTION as usize,
                &mut cf as *mut _ as isize,
            );
            cf.lcid
        };
        let default_lcid = |input: &InputState| -> u32 {
            let mut cf = CHARFORMAT2W::default();
            cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
            input.send(
                EM_GETCHARFORMAT,
                SCF_DEFAULT as usize,
                &mut cf as *mut _ as isize,
            );
            cf.lcid
        };

        let surface = Surface::new(Default::default());
        let (view, input, mut cfg) = make_input_with_family(&surface, 3961, "Segoe UI", "直骨");

        let zh_cn = nsh_core::platform::Locale::parse("zh-CN").unwrap();
        let ja = nsh_core::platform::Locale::parse("ja").unwrap();
        let zh_hk = nsh_core::platform::Locale::parse("zh-HK").unwrap();

        cfg.locale = Some(zh_cn);
        config(&surface, &view, &cfg);
        assert_eq!(lcid_at(&input, 0), 0x0804);

        // Switching only locale must update existing RichEdit body text.
        cfg.locale = Some(ja);
        config(&surface, &view, &cfg);
        assert_eq!(lcid_at(&input, 0), 0x0411);

        // Test ambiguous identical-character middle insertion (`骨|骨` -> `骨骨|骨`)
        // and same-character replacement (`骨[骨]` -> `骨骨`) where string diffing
        // cannot identify the edited span: only the actual inserted run must get
        // `0x0411`, neighboring sentinel runs (`0x0804`) stay untouched, and
        // single-step undo remains intact.
        value(&view, "骨骨", input.count.get());
        input.with_editor(|e| e.set_range_lcid(0, 2, 0x0804));
        assert_eq!(lcid_at(&input, 0), 0x0804);
        assert_eq!(lcid_at(&input, 1), 0x0804);

        input.send(EM_SETSEL, 1, 1);
        input.send(WM_CHAR, '骨' as usize, 1);
        assert!(process(&surface, &view, &input));
        assert_eq!(
            lcid_at(&input, 1),
            0x0411,
            "middle inserted char must get target LCID"
        );
        assert_eq!(
            lcid_at(&input, 0),
            0x0804,
            "prefix sentinel must not be rewritten"
        );
        assert_eq!(
            lcid_at(&input, 2),
            0x0804,
            "suffix sentinel must not be rewritten"
        );

        // Single-step undo must still undo the typed character, not a spurious
        // format-only undo entry.
        input.send(EM_UNDO, 0, 0);
        let text_after_undo =
            String::from_utf16_lossy(&input.with_editor(|e| e.text_units()).unwrap_or_default());
        assert_eq!(text_after_undo, "骨骨");
        assert!(process(&surface, &view, &input));

        // Replacing a selected character with the identical character produces
        // the same full string, yet still inserts a fresh run that must get ja.
        input.send(EM_SETSEL, 1, 2);
        input.send(WM_CHAR, '骨' as usize, 1);
        process(&surface, &view, &input);
        assert_eq!(
            lcid_at(&input, 1),
            0x0411,
            "same-char replacement must get target LCID"
        );
        assert_eq!(
            lcid_at(&input, 0),
            0x0804,
            "prefix sentinel must stay untouched"
        );

        // Switching locale while an IME composition is active must not publish
        // the new LCID to RichEdit's default format or body until composition ends.
        input.send(EM_SETSEL, 2, 2);
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "zh");
        process(&surface, &view, &input);
        assert!(input.is_composing());
        cfg.locale = Some(zh_hk);
        config(&surface, &view, &cfg);
        assert_eq!(default_lcid(&input), 0x0411);
        assert_eq!(lcid_at(&input, 1), 0x0411);

        input.send(EM_SETSEL, 2, 4);
        replace_selection(&input, "海");
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert!(!input.is_composing());
        assert_eq!(default_lcid(&input), 0x0C04);
        assert_eq!(lcid_at(&input, 0), 0x0C04);
        assert_eq!(lcid_at(&input, 1), 0x0C04);
        assert_eq!(lcid_at(&input, 2), 0x0C04);
    }

    #[test]
    fn shortcut_arms_focus_fence_and_composing_yields_escape() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };

        let surface = Surface::new(Default::default());
        surface.record_events();
        let view = NshView::new(2, nsh_core::ViewKind::Input);
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        config(&surface, &view, &InputConfig::default());
        focus_view(&surface, &view);
        assert!(focused(&surface).is_some());
        let input = input_of(&view).expect("input");

        let mod_p = Keystroke::parse("mod+p", Os::Windows).unwrap();
        let esc = Keystroke::parse("escape", Os::Windows).unwrap();
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![
                KeyBinding::new(1, mod_p, When::Always, false),
                KeyBinding::new(2, esc, When::Always, false),
            ])),
        );

        let ctrl_p = KeyEvent {
            vk: 0x50, // 'P'
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers {
                ctrl: true,
                ..Default::default()
            },
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        let esc_event = KeyEvent {
            vk: 0x1B, // VK_ESCAPE
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };

        // Consumed non-Escape shortcut fires KeyCommand and arms the focus fence.
        disarm(&surface);
        surface.take_events();
        assert!(crate::keymap::key(&surface, &ctrl_p));
        assert!(is_armed(&surface));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(1.0)),
            )]
        );

        // Escape fires KeyCommand without arming the focus fence.
        disarm(&surface);
        assert!(crate::keymap::key(&surface, &esc_event));
        assert!(!is_armed(&surface));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(2.0)),
            )]
        );

        // While composing, keymap yields Escape so text_input cancels composition first.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "ni");
        process(&surface, &view, &input);
        assert!(composing_focused(&surface));
        surface.take_events();
        assert!(!crate::keymap::key(&surface, &esc_event));
        assert!(surface.take_events().is_empty());

        // After composition ends, the next Escape fires the app shortcut.
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert!(!composing_focused(&surface));
        surface.take_events();
        assert!(crate::keymap::key(&surface, &esc_event));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(2.0)),
            )]
        );
    }

    #[test]
    fn keymap_yields_shortcuts_while_composing_and_fires_after_end() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

        let surface = Surface::new(Default::default());
        surface.record_events();
        let view = NshView::new(40, nsh_core::ViewKind::Input);
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        config(&surface, &view, &InputConfig::default());
        focus(&view);
        let input = input_of(&view).unwrap();

        let esc = Keystroke::parse("escape", Os::Windows).unwrap();
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                2,
                esc,
                When::Always,
                false,
            )])),
        );

        let esc_event = crate::input::KeyEvent {
            vk: VK_ESCAPE.0,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };

        // While composing, keymap yields Escape so text_input cancels composition first.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "ni");
        process(&surface, &view, &input);
        assert!(composing_focused(&surface));
        surface.take_events();
        assert!(!crate::keymap::key(&surface, &esc_event));
        assert!(surface.take_events().is_empty());

        // After composition ends, the next Escape fires the app shortcut.
        input.with_editor(Editor::end_composition);
        process(&surface, &view, &input);
        assert!(!composing_focused(&surface));
        surface.take_events();
        assert!(crate::keymap::key(&surface, &esc_event));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(2.0)),
            )]
        );
        stopped(&surface);
    }

    /// RichEdit notifications raised outside a window message (such as a TSF
    /// commit) wait on `NOTES_LATER`. Dispatching a keymap shortcut before
    /// that timer fires must flush the pending text and composition events
    /// ahead of `KeyCommand`.
    #[test]
    fn keymap_flushes_pending_richedit_notes_before_key_command() {
        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };

        let surface = Surface::new(Default::default());
        surface.record_events();
        let view = NshView::new(41, nsh_core::ViewKind::Input);
        view.state_mut()
            .events
            .set(EventKind::CompositionChange, true);
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        config(&surface, &view, &InputConfig::default());
        focus(&view);
        let input = input_of(&view).unwrap();

        let ctrl_b = Keystroke::parse("ctrl+b", Os::Windows).unwrap();
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                7,
                ctrl_b,
                When::Always,
                false,
            )])),
        );

        // Start a composition and settle it.
        input.with_editor(Editor::start_composition);
        replace_selection(&input, "da");
        process(&surface, &view, &input);
        surface.take_events();

        // Simulate a TSF commit arriving outside a window message: RichEdit
        // updates text and marks `composition_end` in `Host.notes`, waiting
        // for `NOTES_LATER` without `process()` having run yet.
        input.send(EM_SETSEL, 0, 2);
        replace_selection(&input, "大");
        input.with_editor(Editor::end_composition);
        assert!(input.with_editor(Editor::has_notes).unwrap_or(false));

        let ctrl_b_event = crate::input::KeyEvent {
            vk: b'B' as u16,
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers {
                ctrl: true,
                ..Default::default()
            },
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        assert!(crate::keymap::key(&surface, &ctrl_b_event));
        assert!(!input.with_editor(Editor::has_notes).unwrap_or(false));

        let events = surface.take_events();
        let change_idx = events
            .iter()
            .position(|(id, kind, payload)| {
                *id == 41
                    && *kind == EventKind::ChangeText
                    && matches!(payload, EventPayload::Text { text, .. } if text == "大")
            })
            .expect("pending ChangeText must be flushed before KeyCommand");
        let comp_end_idx = events
            .iter()
            .position(|(id, kind, _)| *id == 41 && *kind == EventKind::CompositionChange)
            .expect("pending CompositionChange end must be flushed before KeyCommand");
        let cmd_idx = events
            .iter()
            .position(|(id, kind, payload)| {
                *id == ROOT_ID
                    && *kind == EventKind::KeyCommand
                    && *payload == EventPayload::Value(PayloadValue::Number(7.0))
            })
            .expect("KeyCommand must fire after flushing pending notes");
        assert!(
            change_idx < cmd_idx && comp_end_idx < cmd_idx,
            "expected ChangeText ({change_idx}) and Composition ({comp_end_idx}) before KeyCommand ({cmd_idx}): {events:?}"
        );
        stopped(&surface);
    }

    /// Applying a CJK locale (`CFM_LCID`, #4135) must preserve `ANSI_CHARSET`
    /// (#3974) on CJK-capable UI faces like `Microsoft YaHei UI`; otherwise
    /// RichEdit resets `SCF_DEFAULT`'s charset to `GB2312_CHARSET` /
    /// `SHIFTJIS_CHARSET` and `IMF_DUALFONT` silently switches typed ASCII
    /// characters to `Calibri`.
    #[test]
    fn typed_latin_keeps_cjk_ui_face_after_applying_cjk_locale() {
        use windows::Win32::UI::Controls::RichEdit::{
            CHARFORMAT2W, EM_GETCHARFORMAT, SCF_DEFAULT, SCF_SELECTION,
        };
        let format_of = |input: &InputState, flags: u32| -> (String, u8, u32) {
            let mut cf = CHARFORMAT2W::default();
            cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
            input.send(EM_GETCHARFORMAT, flags as usize, &mut cf as *mut _ as isize);
            let face = &cf.Base.szFaceName;
            let len = face.iter().position(|&u| u == 0).unwrap_or(face.len());
            (
                String::from_utf16_lossy(&face[..len]),
                cf.Base.bCharSet.0,
                cf.lcid,
            )
        };
        let char_formats = |input: &InputState| -> Vec<(String, u8, u32)> {
            let len = input.with_editor(|e| e.text_units().len()).unwrap_or(0);
            (0..len)
                .map(|i| {
                    input.send(EM_SETSEL, i, i as isize + 1);
                    format_of(input, SCF_SELECTION)
                })
                .collect()
        };

        let surface = Surface::new(Default::default());
        let (view, input, mut cfg) =
            make_input_with_family(&surface, 6071, "Microsoft YaHei UI", "");
        view.insert_before(&surface.root, None);
        cfg.multiline = false;
        cfg.style.font_size = Points(14.0);
        let zh_cn = nsh_core::platform::Locale::parse("zh-CN").unwrap();
        let ja = nsh_core::platform::Locale::parse("ja").unwrap();
        cfg.locale = Some(zh_cn);
        config(&surface, &view, &cfg);
        focus(&view);

        let (def_face, def_cs, def_lcid) = format_of(&input, SCF_DEFAULT);
        assert_eq!(def_face, "Microsoft YaHei UI");
        assert_eq!(
            def_cs, ANSI_CHARSET.0,
            "applying zh-CN LCID must keep ANSI_CHARSET on SCF_DEFAULT"
        );
        assert_eq!(def_lcid, 0x0804);

        // Typing into an empty field, then typing a second character after
        // `process()` runs `set_range_lcid()` on the first character.
        char_input(&surface, "a");
        char_input(&surface, "b");
        assert_eq!(input.text(), "ab");
        for (i, (face, _, lcid)) in char_formats(&input).into_iter().enumerate() {
            assert_eq!(
                face, "Microsoft YaHei UI",
                "typed ASCII char {i} switched away from Microsoft YaHei UI"
            );
            assert_eq!(lcid, 0x0804, "typed ASCII char {i} lost zh-CN LCID");
        }

        // Programmatic `value` followed by typing at the end.
        value(&view, "Deep Dive", input.count.get());
        char_input(&surface, "!");
        assert_eq!(input.text(), "Deep Dive!");
        for (i, (face, _, lcid)) in char_formats(&input).into_iter().enumerate() {
            assert_eq!(
                face, "Microsoft YaHei UI",
                "char {i} after programmatic value switched face"
            );
            assert_eq!(lcid, 0x0804);
        }

        // Clearing back to empty and retyping ASCII.
        value(&view, "", input.count.get());
        char_input(&surface, "Gateway");
        assert_eq!(input.text(), "Gateway");
        for (i, (face, _, lcid)) in char_formats(&input).into_iter().enumerate() {
            assert_eq!(
                face, "Microsoft YaHei UI",
                "char {i} after clear + retype switched face"
            );
            assert_eq!(lcid, 0x0804);
        }

        // Switching to another CJK locale (`ja`, 0x0411) updates existing runs
        // and still preserves the face for subsequent ASCII typing.
        cfg.locale = Some(ja);
        config(&surface, &view, &cfg);
        let (_, def_cs_ja, def_lcid_ja) = format_of(&input, SCF_DEFAULT);
        assert_eq!(def_cs_ja, ANSI_CHARSET.0);
        assert_eq!(def_lcid_ja, 0x0411);
        input.send(EM_SETSEL, usize::MAX >> 1, -1);
        char_input(&surface, "x");
        assert_eq!(input.text(), "Gatewayx");
        for (i, (face, _, lcid)) in char_formats(&input).into_iter().enumerate() {
            assert_eq!(
                face, "Microsoft YaHei UI",
                "char {i} under ja locale switched face"
            );
            assert_eq!(lcid, 0x0411);
        }

        // Typed Chinese still receives the target LCID, and ASCII typed right
        // after it stays in the field's face (not Calibri).
        input.send(EM_SETSEL, usize::MAX >> 1, -1);
        char_input(&surface, "你好");
        assert_eq!(input.text(), "Gatewayx你好");
        let formats = char_formats(&input);
        assert_eq!(formats[8].2, 0x0411);
        assert_eq!(formats[9].2, 0x0411);

        input.send(EM_SETSEL, usize::MAX >> 1, -1);
        char_input(&surface, "abc");
        assert_eq!(input.text(), "Gatewayx你好abc");
        for (i, (face, _, lcid)) in char_formats(&input)[10..].iter().enumerate() {
            assert_eq!(
                face, "Microsoft YaHei UI",
                "ASCII char {i} typed after Chinese switched face"
            );
            assert_eq!(*lcid, 0x0411);
        }

        // Pixel-level check: ASCII typed into an empty zh-CN field renders
        // identically to the same text set programmatically in the same face.
        let (prog_view, prog_input, mut prog_cfg) =
            make_input_with_family(&surface, 6072, "Microsoft YaHei UI", "Target");
        prog_view.insert_before(&surface.root, None);
        prog_cfg.multiline = false;
        prog_cfg.style.font_size = Points(14.0);
        prog_cfg.locale = Some(zh_cn);
        config(&surface, &prog_view, &prog_cfg);

        let (typed_view, typed_input, mut typed_cfg) =
            make_input_with_family(&surface, 6073, "Microsoft YaHei UI", "");
        typed_view.insert_before(&surface.root, None);
        typed_cfg.multiline = false;
        typed_cfg.style.font_size = Points(14.0);
        typed_cfg.locale = Some(zh_cn);
        config(&surface, &typed_view, &typed_cfg);
        focus(&typed_view);
        char_input(&surface, "Target");
        assert_eq!(typed_input.text(), "Target");
        blur(&typed_view);
        assert_eq!(
            render_input(&typed_input).0,
            render_input(&prog_input).0,
            "typed ASCII under zh-CN must render identically to programmatic text in Microsoft YaHei UI"
        );

        blur(&view);
    }
    #[test]
    fn accessible_utf16_caches_and_invalidates() {
        let surface = Surface::new(Default::default());
        let view = NshView::new(7100, nsh_core::ViewKind::Input);
        view.insert_before(&surface.root, None);
        create(&surface, &view);
        let cfg = InputConfig {
            multiline: true,
            editable: true,
            ..InputConfig::default()
        };
        config(&surface, &view, &cfg);
        value(&view, "hello\nworld", 0);

        let (u1, _) = accessible_utf16(&view).expect("plain utf16");
        let (u2, _) = accessible_utf16(&view).expect("cached plain utf16");
        assert!(Arc::ptr_eq(&u1, &u2));
        assert_eq!(String::from_utf16_lossy(&u1), "hello\nworld");

        // Updating text invalidates the plain cache.
        value(&view, "updated", 0);
        let (u3, _) = accessible_utf16(&view).expect("updated plain utf16");
        assert!(!Arc::ptr_eq(&u1, &u3));
        assert_eq!(String::from_utf16_lossy(&u3), "updated");

        // Editor keyboard sink caches by Arc<str> pointer identity and ignores
        // selection-only updates.
        let doc1: Arc<str> = Arc::from("line 1\nline 2\nline 3");
        view.state_mut().props.accessibility.value = Some(nsh_core::AccessibilityValue {
            text: Some(Arc::clone(&doc1)),
            text_selection: Some((0, 4)),
            ..Default::default()
        });
        let (e1, sel1) = accessible_utf16(&view).expect("editor utf16");
        assert_eq!(sel1, (0, 4));
        view.state_mut().props.accessibility.value = Some(nsh_core::AccessibilityValue {
            text: Some(Arc::clone(&doc1)),
            text_selection: Some((7, 99)),
            ..Default::default()
        });
        let (e2, sel2) = accessible_utf16(&view).expect("cached editor utf16");
        assert!(Arc::ptr_eq(&e1, &e2));
        assert_eq!(sel2, (7, e1.len() as u32));

        let doc2: Arc<str> = Arc::from("new doc");
        view.state_mut().props.accessibility.value = Some(nsh_core::AccessibilityValue {
            text: Some(doc2),
            text_selection: Some((0, 3)),
            ..Default::default()
        });
        let (e3, sel3) = accessible_utf16(&view).expect("updated editor utf16");
        assert!(!Arc::ptr_eq(&e1, &e3));
        assert_eq!(String::from_utf16_lossy(&e3), "new doc");
        assert_eq!(sel3, (0, 3));

        // Flags query reflects editability and password mode without reading text.
        assert_eq!(accessible_flags(&view), Some((false, false)));
        view.state_mut().props.accessibility.value = None;
        let secure_cfg = InputConfig {
            secure: true,
            editable: false,
            ..InputConfig::default()
        };
        config(&surface, &view, &secure_cfg);
        assert_eq!(accessible_flags(&view), Some((true, true)));
        let (sec, sec_sel) = accessible_utf16(&view).expect("secure utf16");
        assert!(sec.is_empty());
        assert_eq!(sec_sel, (0, 0));
    }

    #[test]
    fn empty_field_selection_never_selects_trailing_mark_or_paints_highlight() {
        let key_event = |vk: u16, modifiers: Modifiers| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers,
            scan: 0,
            extended: false,
            sys: false,
            time: None,
            translated: false,
        };
        let ptr_event = |kind: PointerKind, x: f32, y: f32, clicks: u32| ItemPointer {
            kind,
            x,
            y,
            clicks,
            modifiers: Modifiers::default(),
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        };

        for multiline in [false, true] {
            let surface = Surface::new(Default::default());
            surface.resized((800, 600), 1.0);
            let (view, input, mut cfg) = make_input_with_family(&surface, 520, "Segoe UI", "");
            view.state_mut().frame =
                Bounds::new(Point::default(), Size::new(Points(340.0), Points(100.0)));
            view.insert_before(&surface.root, None);
            cfg.multiline = multiline;
            cfg.caret_hidden = true;
            cfg.select_text_on_focus = true;
            cfg.selection_color = Some(Color(0xa855_f7ff));
            config(&surface, &view, &cfg);
            set_focus(&surface, Some(&view));
            input.active.set(true);

            // Initial draw establishes caret metrics and clean baseline pixels over the placeholder.
            let (baseline, _) = render_input(&input);
            let e = editor(&input);
            assert_eq!(e.raw_selection(), (0, 0), "multiline {multiline} initial");
            assert!(e.caret().shown, "multiline {multiline} initial caret shown");

            let check_clean = |label: &str| {
                let e = editor(&input);
                assert_eq!(
                    e.raw_selection(),
                    (0, 0),
                    "multiline {multiline} after {label}: raw selection leaked into trailing EOP"
                );
                assert!(
                    e.caret().shown,
                    "multiline {multiline} after {label}: caret was hidden by phantom selection"
                );
                assert!(
                    !e.has_notes(),
                    "multiline {multiline} after {label}: unexpected pending RichEdit notes"
                );
                let (pixels, _) = render_input(&input);
                assert_eq!(
                    pixels, baseline,
                    "multiline {multiline} after {label}: phantom highlight painted over placeholder"
                );
            };

            // 1. Ctrl+A
            assert!(key(
                &surface,
                &key_event(
                    b'A' as u16,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    }
                )
            ));
            check_clean("Ctrl+A");

            // 2. Shift+Right
            assert!(key(
                &surface,
                &key_event(
                    VK_RIGHT.0,
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    }
                )
            ));
            check_clean("Shift+Right");

            // 3. Shift+End
            assert!(key(
                &surface,
                &key_event(
                    VK_END.0,
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    }
                )
            ));
            check_clean("Shift+End");

            // 4. Double-click
            assert!(pointer(
                &surface,
                &view,
                &ptr_event(PointerKind::Down, 20.0, 14.0, 2)
            ));
            assert!(pointer(
                &surface,
                &view,
                &ptr_event(PointerKind::Up, 20.0, 14.0, 2)
            ));
            check_clean("double-click");

            // 5. Mouse drag across the empty field
            assert!(pointer(
                &surface,
                &view,
                &ptr_event(PointerKind::Down, 4.0, 14.0, 1)
            ));
            assert!(pointer(
                &surface,
                &view,
                &ptr_event(PointerKind::Move, 140.0, 14.0, 1)
            ));
            check_clean("mid-drag");
            assert!(pointer(
                &surface,
                &view,
                &ptr_event(PointerKind::Up, 140.0, 14.0, 1)
            ));
            check_clean("drag-up");

            // 6. Programmatic set_selection past end
            set_selection(&view, 0, 10);
            check_clean("set_selection(0, 10)");

            // 7. Tab focus & selectTextOnFocus
            set_focus(&surface, None);
            tab_to(&view);
            input.active.set(true);
            check_clean("tab_to");

            set_focus(&surface, None);
            focus_selecting(&surface, &view);
            input.active.set(true);
            check_clean("focus_selecting");

            destroyed(&surface);
        }
    }

    #[test]
    fn non_empty_field_select_all_and_drag_keep_trailing_mark_out() {
        let key_event = |vk: u16, modifiers: Modifiers| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers,
            scan: 0,
            extended: false,
            sys: false,
            time: None,
            translated: false,
        };
        let ptr_event = |kind: PointerKind, x: f32, y: f32| ItemPointer {
            kind,
            x,
            y,
            clicks: 1,
            modifiers: Modifiers::default(),
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        };

        let surface = Surface::new(Default::default());
        surface.resized((800, 600), 1.0);
        let (view, input, _) =
            make_input_with_family(&surface, 521, "Segoe UI", "First line\nSecond line");
        view.state_mut().frame =
            Bounds::new(Point::default(), Size::new(Points(340.0), Points(100.0)));
        view.insert_before(&surface.root, None);
        set_focus(&surface, Some(&view));
        let _ = render_input(&input);

        // Ctrl+A selects all 22 UTF-16 units without the implicit trailing `\r`.
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert!(key(&surface, &key_event(b'A' as u16, ctrl)));
        assert_eq!(editor(&input).raw_selection(), (0, 22));
        assert_eq!(input.selection(), (0, 22));

        // Backspace deletes all selected text cleanly; Ctrl+Z restores it.
        assert!(key(&surface, &key_event(VK_BACK.0, Modifiers::default())));
        assert_eq!(input.text(), "");
        assert_eq!(editor(&input).raw_selection(), (0, 0));
        assert!(key(&surface, &key_event(b'Z' as u16, ctrl)));
        assert_eq!(input.text(), "First line\nSecond line");

        // Real trailing newline stays selected on Ctrl+A and deletes cleanly.
        value(&view, "a\n", input.count.get() + 1);
        assert!(key(&surface, &key_event(b'A' as u16, ctrl)));
        assert_eq!(editor(&input).raw_selection(), (0, 2));
        assert!(key(&surface, &key_event(VK_BACK.0, Modifiers::default())));
        assert_eq!(input.text(), "");

        // Extending selection past the end via Shift+End / Shift+Down / Shift+Right
        // clamps out the trailing `\r` while keeping the anchor so Shift+Left steps
        // back immediately from 22 to 21 (not 23 -> 22).
        value(&view, "First line\nSecond line", input.count.get() + 1);
        let _ = render_input(&input);
        assert!(pointer(
            &surface,
            &view,
            &ptr_event(PointerKind::Down, 45.0, 12.0)
        ));
        assert!(pointer(
            &surface,
            &view,
            &ptr_event(PointerKind::Up, 45.0, 12.0)
        ));
        let anchor = input.selection().0;
        assert!(
            anchor > 0 && anchor < 10,
            "expected anchor inside first line, got {anchor}"
        );
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        assert!(key(&surface, &key_event(VK_END.0, ctrl_shift)));
        assert_eq!(editor(&input).raw_selection(), (anchor, 22));
        assert!(!editor(&input).has_notes());

        // Extending further with Shift+Right at the end must stay clamped at 22,
        // and Shift+Left must immediately step back from 22 to 21 (not 23 -> 22).
        assert!(key(&surface, &key_event(VK_RIGHT.0, shift)));
        assert_eq!(editor(&input).raw_selection(), (anchor, 22));
        assert!(key(&surface, &key_event(VK_LEFT.0, shift)));
        assert_eq!(editor(&input).raw_selection(), (anchor, 21));

        // Backward selection from the end keeps the active start when extended
        // and clamped (Shift+Right advances the start, not the end).
        assert!(key(&surface, &key_event(VK_END.0, ctrl)));
        assert_eq!(editor(&input).raw_selection(), (22, 22));
        assert!(key(&surface, &key_event(VK_HOME.0, ctrl_shift)));
        assert_eq!(editor(&input).raw_selection(), (0, 22));
        assert!(key(&surface, &key_event(VK_RIGHT.0, shift)));
        assert_eq!(
            editor(&input).raw_selection(),
            (1, 22),
            "Shift+Right on a backward selection must advance its active start"
        );

        destroyed(&surface);
    }
}
