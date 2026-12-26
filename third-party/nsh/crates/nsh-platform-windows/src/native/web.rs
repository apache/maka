//! Web views: WebView2 composition controllers in the window's
//! composition.
//!
//! Each web view is a WebView2 composition controller ("visual hosting")
//! drawing into a visual of its window's [`Composition`] ([`Portal`]): the
//! main window's, or that of the window of the app's own its view is in
//! ([`crate::app_window::compose`]), bound when its view is first in a
//! window:
//! the frame records where the view goes as it draws the tree, the visual
//! is clipped, transformed and faded like the view, and what nsh draws
//! after it goes on a layer above it, so dialogs, sheets, toasts, the dev
//! overlay and later siblings cover the page as they would any view. The
//! window gets the input: nsh hit-tests it as for any view, and what falls
//! on the page (nothing of nsh's is over it there) is forwarded to it as
//! it comes ([`Hosted::raw`]): mouse buttons, moves and wheels through
//! `SendMouseInput`, touch and pen contacts through `SendPointerInput`. The
//! page's cursor comes back through `CursorChanged`. A click on the page
//! gives it the keyboard focus (`MoveFocus`: WebView2 then takes keys and
//! the IME itself), which syncs with `crate::keyboard` (blurring nsh's fields
//! and custom views and reporting `Focus` / `Blur` and `focus:` state);
//! `Hosted::focus` / `Hosted::blur` let Tab, Shift+Tab, `ref.focus()` and
//! `ref.blur()` enter and leave the page, a click on nsh content returns
//! focus to the window, Tab out of the page (`MoveFocusRequested`) hands
//! off to the next or previous stop, and history shortcuts (`Alt+Left` /
//! `Alt+Right`, Browser Back / Forward via `AcceleratorKeyPressed`, and
//! mouse side buttons) navigate the page when it has history or forward
//! Back to [`crate::navigation::go_back`] in the web view's window. The
//! page is rasterized at the window's
//! scale (`RasterizationScale`); its bounds are where its view is in the
//! window's pixels, which WebView2 places pop-ups (select menus) and the
//! IME's candidates from.
//!
//! WebView2 is asynchronous: the environment (one per thread and profile
//! folder, `%LOCALAPPDATA%\<app id>\WebView2`) and then the controller are
//! made in the background, from the first props (`incognito` makes an
//! InPrivate controller, whose website data stays in memory). Props and
//! commands that come before the controller is ready wait for it
//! ([`WebItem::ready`]). With MSVC the WebView2 loader is linked
//! statically (`WebView2LoaderStatic.lib`), so apps do not ship
//! `WebView2Loader.dll` (`create_environment`); the WebView2 runtime itself comes with Windows 11 (and Edge's installer
//! on Windows 10). Without it, a web view draws a neutral placeholder, as
//! on Linux.
//!
//! Pages talk to the app through `window.nsh`: the bridge script
//! defines `window.nsh.postMessage(data)` (`onMessage`), and
//! `postMessage()` dispatches a `message` event on the page's `window`.
//! Top-level navigations stay within the app's `webview` capability; a
//! `file://` source confines local file navigations to the loaded file's
//! folder (`file_read_scope`), and a source of a URL scheme the app serves
//! opens that scheme's pages (`AppPage`).
//! Events and their payloads are the iOS ones: `onLoadStart` and
//! `onNavigationStateChange` when a navigation starts, `onLoad` and
//! `onNavigationStateChange` when it completes, `onError` when it fails.
//!
//! - `source.html` with a `baseUrl` navigates to the base URL and answers
//!   the top-level document request for that URL with the HTML
//!   (`WebResourceRequested`, scoped to the escaped URL, kept while that
//!   source remains active, and torn down when changing sources, blanking
//!   for downloads, or closing the page): the page's URL and origin are the
//!   base URL's and relative URLs resolve against it, as with
//!   `loadHTMLString:baseURL:`. Without a base URL the HTML is loaded with
//!   `NavigateToString`.
//! - `url_scheme`: the URL schemes the app serves are registered on the
//!   environment as it is made and answered per web view
//!   (`super::web_scheme`).
//! - `scrollable={false}`: the wheel goes to the scroll views around the
//!   web view instead of the page, and a style keeps the page's viewport
//!   from scrolling (`overflow: hidden` on `html` and `body`) while scripts
//!   still may, as a `UIScrollView` with scrolling disabled.
//! - `desktop={{ allowsBackForwardNavigationGestures }}`: WebView2's swipe navigation
//!   (`IsSwipeNavigationEnabled`, touch swipes).
//! - Color scheme: pages follow the surface's color scheme (`prefers-color-scheme`,
//!   `Sec-CH-Prefers-Color-Scheme`, scrollbars and menus) via
//!   `ICoreWebView2Profile::SetPreferredColorScheme` (`ICoreWebView2_13`; older
//!   runtimes keep following the system).
//!
//! # Downloads
//!
//! A download is a transport. With `defer_downloads` set (or an app
//! `onDownload` / `onDownloadPending` listener), `DownloadStarting` holds
//! the download open with a deferral and reports its offer
//! (`DownloadOffer`); nothing is written until the core sends
//! `StartDownload` with a staging path (`ResultFilePath`) or cancels it.
//! Each deferral is completed exactly once. The end is reported to the core
//! once the writer stopped (`DownloadEnd`); staging, publishing, timeouts
//! and cleanup are the core's. Without a listener WebView2's own UI is left
//! alone only when the download URL is allowed by the view's `webview`
//! capability, `allowOrigin`, `allowNavigation`, and loaded `file://` folder
//! scope (plus page-owned `data:` / `blob:` content while web views are
//! granted); disallowed downloads are cancelled and hidden. A runtime that
//! cannot report downloads runs only `about:blank`
//! for a page whose downloads the app asked to hold (no file can reach a
//! destination nobody chose), and it says why. A running transfer's
//! terminal state is awaited by a watch that owns its native operation, a
//! clone of the engine control and, once its page goes, the controller whose
//! events carry that state, so the stop is reported even after the page (and
//! the surface) are gone; only that state, never the controller going or the
//! page's end, is acknowledged to the core. An interrupted transfer is not a
//! stop: WebView2 may resume one by itself (no range, a partial file too
//! short or with the wrong hash), so such a transfer is cancelled and its
//! never-resuming state awaited before the core may clean the staging file.
//! A start the platform refuses keeps its offer held, so the core's
//! cancellation of the failed start discards it instead of losing an id.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use nsh_core::{
    Color, Command, EventKind, EventPayload, FocusDirection, JsonValue, NodeId, PayloadValue,
    ROOT_ID, WebProps, WebSource,
    access::{WebHosts, WebMedia, WebOrigin},
    web_resource::{AppPage, WebUrlScheme},
    webview::{
        self, DownloadEnd, DownloadOffer, DownloadOutcome, WebDownloadSource, WebViewOperation,
        WebViewRequest,
    },
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler,
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, CursorChangedEventHandler,
    DownloadStartingEventHandler, FocusChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COLOR, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED, COREWEBVIEW2_DOWNLOAD_STATE,
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_KEY_EVENT_KIND,
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
        COREWEBVIEW2_MOUSE_EVENT_KIND, COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
        COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
        COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK,
        COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN,
        COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
        COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOUBLE_CLICK,
        COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
        COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP, COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
        COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOUBLE_CLICK,
        COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN,
        COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP, COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
        COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOUBLE_CLICK,
        COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOWN, COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_UP,
        COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS, COREWEBVIEW2_MOVE_FOCUS_REASON,
        COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT, COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
        COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PERMISSION_KIND,
        COREWEBVIEW2_PERMISSION_KIND_CAMERA, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
        COREWEBVIEW2_PHYSICAL_KEY_STATUS, COREWEBVIEW2_POINTER_EVENT_KIND,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_PROCESS_FAILED_KIND,
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_WEB_ERROR_STATUS,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
        ICoreWebView2, ICoreWebView2_2, ICoreWebView2_4, ICoreWebView2_13,
        ICoreWebView2CompositionController, ICoreWebView2Controller, ICoreWebView2Controller2,
        ICoreWebView2Controller3, ICoreWebView2Deferral, ICoreWebView2DownloadOperation,
        ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Environment,
        ICoreWebView2Environment2, ICoreWebView2Environment3, ICoreWebView2Environment10,
        ICoreWebView2ExecuteScriptCompletedHandler, ICoreWebView2Settings2, ICoreWebView2Settings6,
        ICoreWebView2WebResourceRequestedEventArgs, ICoreWebView2WebResourceRequestedEventHandler,
    },
    MoveFocusRequestedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, StateChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{DirectComposition::IDCompositionVisual2, Gdi::ScreenToClient},
        System::Com::CoCreateGuid,
        UI::{
            Input::{
                KeyboardAndMouse::{GetFocus, SetFocus},
                Pointer::{
                    GetPointerDeviceRects, GetPointerInfo, GetPointerPenInfo, GetPointerTouchInfo,
                    POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
                },
            },
            WindowsAndMessaging::{HCURSOR, IsChild, SetCursor},
        },
    },
    core::{BOOL, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, w},
};

use super::{Emitter, draw_placeholder, error};
use crate::{
    compose::{Placement, Portal},
    input::{Modifiers, PointerKind, WheelEvent},
    render::DrawCx,
    surface::Surface,
    view::{Hosted, ItemPointer, NshView},
};

/// Lets pages talk to the app: `window.nsh.postMessage(data)`.
const BRIDGE: &str = "window.nsh = window.nsh || { postMessage: function (data) { window.chrome.webview.postMessage(String(data)); } };";

const VK_LEFT: u16 = 0x25;
const VK_RIGHT: u16 = 0x27;
const VK_BROWSER_BACK: u16 = 0xA6;
const VK_BROWSER_FORWARD: u16 = 0xA7;

/// Which way a history key or mouse side button goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum History {
    Back,
    Forward,
}

/// Where a history shortcut or mouse side button routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryAction {
    /// Navigate within the page's own WebView2 history.
    Page(History),
    /// Fall back to NSH app or window back navigation.
    AppBack,
    /// Neither page history nor app navigation takes it.
    None,
}

/// The history action `vk` with `modifiers` names, if it is one.
fn history_key(vk: u16, modifiers: Modifiers) -> Option<History> {
    let others = modifiers.shift || modifiers.ctrl || modifiers.meta;
    match vk {
        VK_BROWSER_BACK if !others && !modifiers.alt => Some(History::Back),
        VK_BROWSER_FORWARD if !others && !modifiers.alt => Some(History::Forward),
        VK_LEFT if modifiers.alt && !others => Some(History::Back),
        VK_RIGHT if modifiers.alt && !others => Some(History::Forward),
        _ => None,
    }
}

/// Whether a WebView2 accelerator key event is a key-down press.
fn history_key_event_kind(kind: COREWEBVIEW2_KEY_EVENT_KIND) -> bool {
    matches!(
        kind,
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
    )
}

/// Converts a WebView2 `AcceleratorKeyPressed` key-down event into an NSH
/// [`KeyEvent`], folding `IsMenuKeyDown` into `alt` (without forcing `alt` on
/// bare `F10`/`Shift+F10` `SYSTEM_KEY_DOWN` events) and marking
/// `translated: false` (WebView2 never queues `WM_CHAR` on NSH's HWND).
fn accelerator_key_event(
    kind: COREWEBVIEW2_KEY_EVENT_KIND,
    vk: u32,
    status: COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    mut modifiers: Modifiers,
) -> Option<crate::input::KeyEvent> {
    if !history_key_event_kind(kind) {
        return None;
    }
    let vk = u16::try_from(vk).ok()?;
    let sys = kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
    if status.IsMenuKeyDown.as_bool() {
        modifiers.alt = true;
    }
    Some(crate::input::KeyEvent {
        vk,
        down: true,
        repeat: status.WasKeyDown.as_bool(),
        modifiers,
        scan: status.ScanCode as u16,
        extended: status.IsExtendedKey.as_bool(),
        sys,
        translated: false,
        time: None,
    })
}

/// Resolves a WebView2 `AcceleratorKeyPressed` event to a history action,
/// ignoring releases and auto-repeats and folding `IsMenuKeyDown` into Alt.
fn accelerator_history_key(
    kind: COREWEBVIEW2_KEY_EVENT_KIND,
    vk: u32,
    status: COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    mut modifiers: Modifiers,
) -> Option<History> {
    if !history_key_event_kind(kind) || status.WasKeyDown.as_bool() {
        return None;
    }
    if status.IsMenuKeyDown.as_bool() {
        modifiers.alt = true;
    }
    u16::try_from(vk)
        .ok()
        .and_then(|vk| history_key(vk, modifiers))
}

/// The history action a non-touch/pen mouse button names (`XBUTTON1` = 3,
/// `XBUTTON2` = 4), if it is one.
fn history_button(button: u8) -> Option<History> {
    match button {
        3 => Some(History::Back),
        4 => Some(History::Forward),
        _ => None,
    }
}

/// Decides whether a history shortcut uses WebView2's page history, falls back
/// to NSH's back navigation, or does nothing.
fn plan_history(
    active: bool,
    way: History,
    can_go_back: bool,
    can_go_forward: bool,
) -> HistoryAction {
    if !active {
        return HistoryAction::None;
    }
    match way {
        History::Back if can_go_back => HistoryAction::Page(History::Back),
        History::Forward if can_go_forward => HistoryAction::Page(History::Forward),
        History::Back => HistoryAction::AppBack,
        History::Forward => HistoryAction::None,
    }
}

// `CreateCoreWebView2EnvironmentWithOptions`.
//
// With MSVC the loader is linked statically (`WebView2LoaderStatic.lib`,
// which webview2-com-sys ships and puts on the link path), so apps do not
// ship `WebView2Loader.dll`. Other toolchains (`windows-gnu`) cannot link
// that MSVC library: there the loader DLL is loaded when the first web view
// starts, so an app that never shows one needs neither, and a missing DLL
// draws the placeholder as a missing runtime does.
#[cfg(target_env = "msvc")]
#[link(name = "WebView2LoaderStatic", kind = "static")]
unsafe extern "system" {
    #[link_name = "CreateCoreWebView2EnvironmentWithOptions"]
    fn create_environment(
        browser_folder: PCWSTR,
        user_data_folder: PCWSTR,
        options: *mut std::ffi::c_void,
        handler: *mut std::ffi::c_void,
    ) -> HRESULT;
}

#[cfg(not(target_env = "msvc"))]
unsafe fn create_environment(
    browser_folder: PCWSTR,
    user_data_folder: PCWSTR,
    options: *mut std::ffi::c_void,
    handler: *mut std::ffi::c_void,
) -> HRESULT {
    use windows::{
        Win32::{
            Foundation::E_NOINTERFACE,
            System::LibraryLoader::{GetProcAddress, LoadLibraryW},
        },
        core::{s, w},
    };
    type Create = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) -> HRESULT;
    // SAFETY: loading a DLL by name and reading an export of the known
    // signature; the module stays loaded for the process.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("WebView2Loader.dll")) else {
            return E_NOINTERFACE;
        };
        let Some(create) = GetProcAddress(module, s!("CreateCoreWebView2EnvironmentWithOptions"))
        else {
            return E_NOINTERFACE;
        };
        let create: Create = std::mem::transmute(create);
        create(browser_folder, user_data_folder, options, handler)
    }
}

/// A download WebView2 started and the core must decide on: its event stays
/// open through a deferral until the core starts or cancels it,
/// and nothing is written until then.
struct PendingDownload {
    args: ICoreWebView2DownloadStartingEventArgs,
    deferral: ICoreWebView2Deferral,
    /// The native transfer it holds (alive with the event).
    operation: Option<ICoreWebView2DownloadOperation>,
    /// The engine's control, so its teardown end reaches the core (or its
    /// cleanup sink) even if the surface is going.
    control: Option<nsh_engine::EngineControl>,
    url: String,
    filename: String,
    mime_type: Option<String>,
    bytes: Option<u64>,
    /// Its deferral was completed (it may be completed only once).
    completed: Cell<bool>,
}

impl PendingDownload {
    /// Ends the held event exactly once: WebView2 fails a second
    /// `Complete`, and a download must never be left open. A failed call
    /// leaves the event open (the next cancellation retries it).
    fn complete(&self) -> windows::core::Result<()> {
        if self.completed.get() {
            return Ok(());
        }
        // SAFETY: WebView2 calls on the live event's deferral.
        unsafe { self.deferral.Complete()? };
        self.completed.set(true);
        Ok(())
    }

    /// Discards the held download (nothing is written) and ends its event.
    /// A failed cancel is returned with the event still open, so no writer
    /// starts (the caller keeps the offer for another cancellation).
    fn cancel(&self) -> windows::core::Result<()> {
        // SAFETY: WebView2 call on the live event: a canceled download writes
        // nothing. Without it, `Complete` could start the download, so the
        // event stays held when it fails.
        unsafe { self.args.SetCancel(true)? };
        // The dialog stays away either way; the cancellation above decides.
        let _ = unsafe { self.args.SetHandled(true) };
        self.complete()
    }

    /// The operation it downloads, while its event is still open.
    fn operation(&self) -> Option<ICoreWebView2DownloadOperation> {
        self.operation.clone()
    }

    /// What the core hears about it: WebView2 holds the transfer, and its
    /// own download UI can take it over.
    fn offer(&self, id: &str) -> DownloadOffer {
        DownloadOffer {
            id: id.to_owned(),
            url: self.url.clone(),
            filename: self.filename.clone(),
            mime_type: self.mime_type.clone(),
            bytes: self.bytes,
            // WebView2 exposes no method for this transfer.
            method: None,
            source: WebDownloadSource::Transfer,
        }
    }
}

/// Keeps a closing page's controller open while a download it started can
/// still write: `ICoreWebView2Controller::Close` stops the event handlers,
/// and only a `StateChanged` event can prove a writer stopped. The last
/// watch that needs it lets it go, which closes the controller; no visual,
/// surface or page is held.
struct ControllerHold {
    controller: ICoreWebView2Controller,
}

impl Drop for ControllerHold {
    fn drop(&mut self) {
        // SAFETY: closes the controller once no handler depends on it; it is
        // not used afterwards.
        let _ = unsafe { self.controller.Close() };
    }
}

/// One running download whose writer stop must be confirmed even after its
/// page goes.
///
/// Its `StateChanged` handler points at it, and the thread's watch registry
/// keeps it: neither the page nor the surface does. In turn it owns the
/// native operation and a clone of the engine control, so a terminal state
/// still reaches the core (and its cleanup sink after the core is gone), and
/// while its page closes it keeps the controller whose events report that
/// state. It holds no UI: a weak page only drops its map entry when the page
/// still exists.
struct DownloadWatch {
    operation: ICoreWebView2DownloadOperation,
    /// The engine's control, independent of the surface's lifetime: it
    /// records a stop for the core's cleanup sink even after the core went.
    control: Option<nsh_engine::EngineControl>,
    node: NodeId,
    id: String,
    /// Where WebView2 writes the core's staging leaf (the file the core
    /// publishes or removes).
    staging: PathBuf,
    /// The request id waiting for this transfer to stop before its
    /// cancellation is answered.
    cancel_request: Cell<Option<u64>>,
    /// The page is going: its transfer is teardown (even a completion is
    /// discarded, since the core cancels the session).
    closing: Cell<bool>,
    /// The one terminal report was handled.
    terminal: Cell<bool>,
    /// Its state handler's registration.
    registration: Cell<i64>,
    /// Its key in the thread's watch registry (which keeps it alive).
    key: u64,
    /// The closing page's controller, while this watch still needs its
    /// events (set when the page goes, taken when this watch settles).
    hold: RefCell<Option<Rc<ControllerHold>>>,
    /// The page, while it still exists (never kept alive).
    page: Weak<WebItem>,
}

impl DownloadWatch {
    /// Its state, when WebView2 reports one.
    fn state(&self) -> Option<COREWEBVIEW2_DOWNLOAD_STATE> {
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
        // SAFETY: a WebView2 getter on the live operation.
        match unsafe { self.operation.State(&mut state) } {
            Ok(()) => Some(state),
            Err(error) => {
                log::debug!("web view: cannot read a download's state: {error}");
                None
            }
        }
    }

    /// The state when no writer is left, and `None` while it may still
    /// write. WebView2 itself restarts some interruptions, so an interrupted
    /// download is not a stop when a resume may be on its way.
    fn stopped(&self) -> Option<COREWEBVIEW2_DOWNLOAD_STATE> {
        let state = self.state()?;
        if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
            return Some(state);
        }
        if state != COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
            return None;
        }
        let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
        // SAFETY: a WebView2 getter on the live operation.
        if let Err(error) = unsafe { self.operation.InterruptReason(&mut reason) } {
            log::debug!("web view: cannot read why a download stopped: {error}");
            return None;
        }
        stopped_state(state, reason).then_some(state)
    }

    /// Asks WebView2 to stop writing. False when it refused and the
    /// download may still run: a failed call is not a stop. If the
    /// operation is already stopped, this settles it (a cancellation's
    /// event may be the only other notice).
    fn cancel(&self) -> bool {
        // SAFETY: a WebView2 call on the live operation.
        let accepted = match unsafe { self.operation.Cancel() } {
            Ok(()) => true,
            Err(error) => {
                log::warn!("web view: cannot cancel a download: {}", error.message());
                false
            }
        };
        if let Some(state) = self.stopped() {
            self.settle(state);
            true
        } else {
            accepted
        }
    }

    /// A state change: a state no writer can continue from is the only
    /// proof the writer stopped.
    fn state_changed(&self) {
        if let Some(state) = self.stopped() {
            self.settle(state);
        }
    }

    /// Stops following it without answering the core (a start that never
    /// ran): its handler and the registry's reference go, as they do in
    /// [`Self::settle`].
    fn discard(&self) {
        if self.terminal.replace(true) {
            return;
        }
        let registration = self.registration.get();
        if registration != 0 {
            // SAFETY: a WebView2 call on the live operation.
            let _ = unsafe { self.operation.remove_StateChanged(registration) };
        }
        WATCHES.with(|watches| {
            watches.borrow_mut().remove(&self.key);
        });
        if let Some(page) = self.page.upgrade() {
            page.download_ended(&self.id);
        }
        self.hold.borrow_mut().take();
    }

    /// Answers the core once writing stopped: a waiting cancellation is
    /// acknowledged, otherwise the end is reported. The handler and the
    /// registry's reference go first; the caller keeps this watch alive for
    /// the report.
    fn settle(&self, state: COREWEBVIEW2_DOWNLOAD_STATE) {
        if !take_terminal(&self.terminal) {
            return;
        }
        let registration = self.registration.get();
        if registration != 0 {
            // SAFETY: a WebView2 call on the live operation.
            let _ = unsafe { self.operation.remove_StateChanged(registration) };
        }
        // The caller holds this watch; the registry no longer needs to.
        WATCHES.with(|watches| {
            watches.borrow_mut().remove(&self.key);
        });
        if let Some(request) = self.cancel_request.take() {
            self.report(
                EventKind::WebViewReply,
                webview::reply(request, Ok(JsonValue::Null)),
            );
        } else {
            let outcome = if self.closing.get() {
                // The page went first: its transfer is discarded, even if it
                // just finished (the core's teardown cancels the session and
                // must clean the staging file). Cleanup still waits for this
                // stop.
                teardown_outcome()
            } else if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                let bytes = std::fs::metadata(&self.staging).map_or(0, |meta| meta.len());
                DownloadOutcome::Finished { bytes }
            } else {
                let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
                // SAFETY: a WebView2 getter on the live operation.
                let _ = unsafe { self.operation.InterruptReason(&mut reason) };
                DownloadOutcome::Failed {
                    code: None,
                    message: interrupt_message(reason.0),
                }
            };
            self.report(
                EventKind::DownloadEnd,
                webview::download_end(&DownloadEnd {
                    id: self.id.clone(),
                    outcome,
                }),
            );
        }
        if let Some(page) = self.page.upgrade() {
            page.download_ended(&self.id);
        }
        // A closing page's controller is no longer needed by this watch: the
        // last one lets it go (and close) here.
        self.hold.borrow_mut().take();
    }

    /// Reports to the engine through its own control, which records a stop
    /// for the cleanup sink before delivering it.
    fn report(&self, kind: EventKind, payload: EventPayload) {
        if let Some(control) = &self.control {
            control.dispatch_event(self.node, kind, payload);
        }
    }
}

/// Tracks asynchronously registered document script ids across replacements.
///
/// Each replacement or clear advances `generation` and drains every registered
/// id so a completion handler from an earlier generation knows its script is
/// obsolete and must be removed from WebView2 instead of kept. Also counts
/// in-flight registrations for the current generation so navigations can wait
/// until every document script is registered.
#[derive(Default)]
struct ScriptSlots {
    generation: u64,
    pending: usize,
    ids: Vec<String>,
}

impl ScriptSlots {
    /// Current registration generation.
    fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether any script registration for the current generation is still in
    /// flight.
    fn is_pending(&self) -> bool {
        self.pending > 0
    }

    /// Clears stored ids and in-flight counts and advances the generation,
    /// returning the new generation and every previously registered id to
    /// remove from WebView2.
    fn reset(&mut self) -> (u64, Vec<String>) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = 0;
        (self.generation, std::mem::take(&mut self.ids))
    }

    /// Reserves `count` in-flight registrations for `generation`.
    fn begin(&mut self, generation: u64, count: usize) {
        if generation == self.generation {
            self.pending = self.pending.saturating_add(count);
        }
    }

    /// Settles one failed or rejected registration for `generation` without
    /// storing a script id.
    fn fail(&mut self, generation: u64) {
        if generation == self.generation {
            self.pending = self.pending.saturating_sub(1);
        }
    }

    /// Records `id` when it belongs to the current generation and the page is
    /// still accepting document scripts; otherwise returns `Some(id)` so the
    /// caller removes the superseded script from WebView2 immediately.
    fn finish(&mut self, generation: u64, active: bool, id: String) -> Option<String> {
        if generation == self.generation {
            self.pending = self.pending.saturating_sub(1);
        }
        if active && generation == self.generation {
            self.ids.push(id);
            None
        } else {
            Some(id)
        }
    }
}

/// Tracks a single asynchronously registered document script id (such as the
/// non-scrollable viewport style) across toggles and clears.
#[derive(Default)]
struct ScriptSlot {
    generation: u64,
    pending: bool,
    id: Option<String>,
}

impl ScriptSlot {
    /// Current registration generation.
    fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the current generation's registration is still in flight.
    fn is_pending(&self) -> bool {
        self.pending
    }

    /// Clears any stored id and in-flight flag and advances the generation,
    /// returning the new generation and any previously registered id to remove
    /// from WebView2.
    fn reset(&mut self) -> (u64, Option<String>) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = false;
        (self.generation, self.id.take())
    }

    /// Marks the single registration of `generation` as in flight.
    fn begin(&mut self, generation: u64) {
        if generation == self.generation {
            self.pending = true;
        }
    }

    /// Settles a failed or rejected registration for `generation`.
    fn fail(&mut self, generation: u64) {
        if generation == self.generation {
            self.pending = false;
        }
    }

    /// Records `id` when it belongs to the current generation and the page is
    /// still accepting document scripts; otherwise returns `Some(id)` so the
    /// caller removes the superseded script from WebView2 immediately.
    fn finish(&mut self, generation: u64, active: bool, id: String) -> Option<String> {
        if generation == self.generation {
            self.pending = false;
        }
        if active && generation == self.generation {
            self.id.replace(id)
        } else {
            Some(id)
        }
    }
}

/// One navigation or command deferred until in-flight WebView2 document script
/// registrations (`AddScriptToExecuteOnDocumentCreated`) complete.
#[derive(Debug)]
enum PendingAction {
    Navigate(WebSource),
    Command(Command),
}

/// Ordered queue of navigations and commands waiting for in-flight document
/// script registrations to settle.
#[derive(Default)]
struct PendingActions {
    items: VecDeque<PendingAction>,
}

impl PendingActions {
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Enqueues a prop-driven navigation, coalescing consecutive pending
    /// navigations so rapid updates before script registration finishes do not
    /// trigger redundant aborted loads.
    fn push_navigation(&mut self, source: WebSource) {
        if let Some(PendingAction::Navigate(last)) = self.items.back_mut() {
            *last = source;
        } else {
            self.items.push_back(PendingAction::Navigate(source));
        }
    }

    fn push_command(&mut self, command: Command) {
        self.items.push_back(PendingAction::Command(command));
    }

    fn pop_front(&mut self) -> Option<PendingAction> {
        self.items.pop_front()
    }

    /// Drops any pending `Evaluate` matching `request`, returning `true` when
    /// it was cancelled before reaching WebView2.
    fn cancel_evaluation(&mut self, request: u32) -> bool {
        let before = self.items.len();
        self.items.retain(|action| {
            !matches!(
                action,
                PendingAction::Command(Command::Evaluate { request: id, .. }) if *id == request
            )
        });
        self.items.len() != before
    }

    /// Drains pending `Evaluate` requests in submission order while preserving
    /// every other queued action.
    fn take_evaluations(&mut self) -> Vec<u32> {
        let mut pending = Vec::new();
        self.items.retain(|action| match action {
            PendingAction::Command(Command::Evaluate { request, .. }) => {
                if !pending.contains(request) {
                    pending.push(*request);
                }
                false
            }
            PendingAction::Command(Command::CancelEvaluate { request }) => {
                pending.retain(|id| id != request);
                false
            }
            _ => true,
        });
        pending
    }

    /// Clears all pending actions and returns any dropped `Evaluate` request
    /// ids so callers can abort them.
    fn clear_and_take_evaluations(&mut self) -> Vec<u32> {
        let pending = self.take_evaluations();
        self.items.clear();
        pending
    }
}

/// RAII guard keeping [`WebItem::defer_pending`] non-zero across a batch of
/// asynchronous script registrations in [`WebItem::apply`].
struct DeferPending<'a>(&'a Cell<usize>);

impl<'a> DeferPending<'a> {
    fn enter(counter: &'a Cell<usize>) -> Self {
        counter.set(counter.get().saturating_add(1));
        Self(counter)
    }
}

impl Drop for DeferPending<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// RAII guard preventing nested [`WebItem::flush_pending_actions`] loops if a
/// COM call pumps a completion callback synchronously.
struct FlushGuard<'a>(&'a Cell<bool>);

impl Drop for FlushGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

fn remove_script(webview: &ICoreWebView2, id: &str) {
    // SAFETY: WebView2 call on the live web view, on its thread.
    let _ = unsafe { webview.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id)) };
}

/// Rebind attempts against one window before giving up for that move.
const MAX_REBIND_ATTEMPTS: u8 = 3;

/// A web view: its visuals and, once made, its controller.
pub(crate) struct WebItem {
    emitter: Emitter,
    surface: Weak<Surface>,
    /// A weak self, for event handlers that outlive the call that made
    /// them.
    me: RefCell<Weak<WebItem>>,
    /// Its view.
    id: NodeId,
    /// Weak reference to its view so an exiting WebView removed from
    /// `surface.views` still resolves its tree placement during exit animations.
    view: crate::view::WeakView,
    /// The window it is in (`ROOT_ID`: the main one) and its native window,
    /// once its view is in one: its page is composed and parented there.
    host: Cell<Option<(NodeId, HWND)>>,
    /// Consecutive failed rebind attempts for a target HWND, bounded so a
    /// transient failure schedules recovery without repeating composition
    /// creation/invalidation indefinitely on a persistent error.
    rebind_retry: Cell<(HWND, u8)>,
    /// The visuals the page is composed in (`None` once closed, or when the
    /// window has no composition).
    portal: RefCell<Option<Portal>>,
    env: RefCell<Option<ICoreWebView2Environment>>,
    composition: RefCell<Option<ICoreWebView2CompositionController>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    /// No web view can be made (no WebView2 runtime): a placeholder.
    failed: Cell<bool>,
    /// Its environment was asked for (with the first props).
    started: Cell<bool>,
    /// Closed (its view was deleted and is not drawn anymore, or the app
    /// stopped).
    closed: Cell<bool>,
    /// Closing: no new download is offered while running writers stop.
    closing: Cell<bool>,
    /// The page was replaced with `about:blank` because downloads must be
    /// held and this runtime cannot report them.
    downloads_blank: Cell<bool>,
    /// Its view was deleted: it closes once the view is not drawn anymore
    /// (a removal animation keeps it on screen a little longer).
    retired: Cell<bool>,
    /// The props asked for (applied once the controller is ready).
    props: RefCell<Option<WebProps>>,
    /// The props applied to the web view.
    applied: RefCell<Option<WebProps>>,
    /// Commands that came before the controller.
    queued: RefCell<Vec<Command>>,
    /// Whether the initial `BRIDGE` document script registration is still in
    /// flight.
    bridge_pending: Cell<bool>,
    /// Navigations and commands waiting for in-flight document script
    /// registrations to finish before the next document loads.
    pending_actions: RefCell<PendingActions>,
    /// Nesting depth while [`Self::apply`] is registering a batch of document
    /// scripts so synchronous callbacks do not flush mid-batch.
    defer_pending: Cell<usize>,
    /// Guards [`Self::flush_pending_actions`] against re-entrant draining.
    flushing_pending: Cell<bool>,
    /// The ids of the app's document scripts (removed when they change).
    scripts: RefCell<ScriptSlots>,
    /// The id of the document script that keeps the page from scrolling.
    scroll_script: RefCell<ScriptSlot>,
    /// The engine's own user agent (restored when the app's is removed).
    default_agent: RefCell<Option<String>>,
    /// The HTML served at its base URL (`baseUrl`).
    html: RefCell<Option<HtmlDocument>>,
    /// The HTML loaded without a base URL (`NavigateToString`): WebView2
    /// reports that load in `NavigationStarting` as a `data:text/html` URI
    /// carrying this exact document.
    inline_html: RefCell<Option<Arc<str>>>,
    /// The normalized folder path (`/c:/a/b/`) of the `file://` page the app
    /// last loaded here: the only files this web view may open (its pages can
    /// link to each other, never to a file outside it).
    file: RefCell<Option<Vec<u8>>>,
    /// Active WebView2 filter and handler token for `html`.
    html_filter: RefCell<Option<HtmlFilter>>,
    /// Serves the URL schemes of its first props (`url_scheme`).
    schemes: RefCell<Option<super::web_scheme::SchemeServer>>,
    /// Those of its schemes WebView2 has registered: a page of any other
    /// would be asked of the system's apps.
    page_schemes: RefCell<Vec<WebUrlScheme>>,
    /// The page of one of [`Self::page_schemes`] the app itself opened last,
    /// if it did: its pages may link to each other.
    app_page: RefCell<AppPage>,
    /// Where the last frame put it.
    at: Cell<Option<Placement>>,
    /// The controller's bounds applied (window pixels; `None`: hidden).
    bounds: Cell<Option<RECT>>,
    /// The rasterization scale applied.
    raster: Cell<f32>,
    /// The view's background, the page's until it paints.
    background: Cell<Color>,
    /// The page's cursor (an `HCURSOR`).
    cursor: Cell<isize>,
    /// The mouse is over the page.
    hovered: Cell<bool>,
    /// The page has the keyboard focus.
    focused: Cell<bool>,
    /// A `Hosted::focus` direction waiting for the controller to become ready
    /// and visible.
    pending_focus: Cell<Option<FocusDirection>>,
    /// Mouse buttons held on the page (bits by button).
    buttons: Cell<u8>,
    /// Downloads waiting for the core's answer, by their id (their event
    /// stays open through a deferral until it does).
    downloads: RefCell<HashMap<String, PendingDownload>>,
    /// Downloads under way (started by the core), by their id. The watch,
    /// not this page, keeps each one's terminal report alive.
    active_downloads: RefCell<HashMap<String, Rc<DownloadWatch>>>,
    /// This runtime reports downloads (`DownloadStarting`).
    downloads_supported: Cell<bool>,
    /// The page's `evaluate` requests.
    evaluations: Rc<super::web_evaluation::Evaluations>,
}

impl WebItem {
    pub(crate) fn new(surface: &Rc<Surface>, view: &NshView) -> Rc<Self> {
        let item = Rc::new(WebItem {
            emitter: Emitter::new(surface, view.id()),
            surface: Rc::downgrade(surface),
            me: RefCell::default(),
            id: view.id(),
            view: view.downgrade(),
            host: Cell::new(None),
            rebind_retry: Cell::new((HWND::default(), 0)),
            portal: RefCell::new(None),
            env: RefCell::new(None),
            composition: RefCell::new(None),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            failed: Cell::new(false),
            started: Cell::new(false),
            closed: Cell::new(false),
            closing: Cell::new(false),
            downloads_blank: Cell::new(false),
            retired: Cell::new(false),
            props: RefCell::new(None),
            applied: RefCell::new(None),
            queued: RefCell::new(Vec::new()),
            bridge_pending: Cell::new(false),
            pending_actions: RefCell::default(),
            defer_pending: Cell::new(0),
            flushing_pending: Cell::new(false),
            scripts: RefCell::default(),
            scroll_script: RefCell::default(),
            default_agent: RefCell::new(None),
            html: RefCell::new(None),
            inline_html: RefCell::new(None),
            file: RefCell::new(None),
            html_filter: RefCell::new(None),
            schemes: RefCell::new(None),
            page_schemes: RefCell::default(),
            app_page: RefCell::default(),
            at: Cell::new(None),
            bounds: Cell::new(None),
            raster: Cell::new(0.0),
            background: Cell::new(view.state().style.background_color),
            cursor: Cell::new(0),
            hovered: Cell::new(false),
            focused: Cell::new(false),
            pending_focus: Cell::new(None),
            buttons: Cell::new(0),
            downloads: RefCell::default(),
            active_downloads: RefCell::default(),
            downloads_supported: Cell::new(false),
            evaluations: super::web_evaluation::Evaluations::new({
                // The core waits for every reply, listened for or not.
                let surface = Rc::downgrade(surface);
                let id = view.id();
                Box::new(move |kind, payload| {
                    if let Some(surface) = surface.upgrade() {
                        surface.event(id, kind, payload);
                    }
                })
            }),
        });
        *item.me.borrow_mut() = Rc::downgrade(&item);
        item
    }

    /// The native window its page is in, once bound.
    pub(crate) fn hwnd(&self) -> Option<HWND> {
        self.host.get().map(|(_, hwnd)| hwnd)
    }

    /// The view hosting this web view, falling back to its weak view handle so
    /// an exiting WebView removed from `surface.views` still resolves while its
    /// exit animation remains attached.
    pub(crate) fn view(&self, surface: &Surface) -> Option<NshView> {
        self.view.upgrade().or_else(|| surface.view(self.id))
    }

    /// Whether this web view still owns an active page (neither closed,
    /// closing, nor retired while an exit animation or retained download
    /// finishes).
    fn is_active(&self) -> bool {
        !self.closed.get() && !self.closing.get() && !self.retired.get()
    }

    /// Rebinds a moved web view away from a closing window so closing the old
    /// window before the destination window paints does not destroy the page.
    pub(crate) fn rebind_for_closing(&self, surface: &Surface, target_owner: HWND) -> bool {
        // Hide and release focus BEFORE `rebind` clears cached `bounds`, so
        // `place()` sees the previous non-empty bounds and hides the page
        // cleanly instead of returning early on `None == None`.
        self.at.set(None);
        if let Some(portal) = &*self.portal.borrow() {
            portal.hidden();
        }
        self.place();
        if self.closed.get() || self.closing.get() {
            return false;
        }
        if !self.rebind(surface, target_owner) {
            return false;
        }
        // Guarantee the rebound controller is hidden and unfocused in the new
        // window even if `bounds` was already `None` and the destination window
        // does not paint this view immediately. Bind outside `if let` so the
        // `Ref` drops before the COM call in case it pumps `WM_DESTROY`.
        let controller = self.controller.borrow().clone();
        if let Some(controller) = controller {
            // SAFETY: WebView2 call on the live controller on its UI thread.
            let _ = unsafe { controller.SetIsVisible(false) };
        }
        if self.closed.get() || self.closing.get() {
            return false;
        }
        self.pending_focus.set(None);
        if self.focused.get() {
            self.focus_window();
            if self.is_active()
                && let Some(view) = self.view(surface)
            {
                crate::keyboard::blur(surface, &view);
            }
        }
        if let Some(portal) = &*self.portal.borrow() {
            portal.hidden();
        }
        self.invalidate();
        true
    }

    fn record_rebind_failure(&self, view: &NshView, owner: HWND) {
        let (prev, attempts) = self.rebind_retry.get();
        let next = if prev == owner {
            attempts.saturating_add(1)
        } else {
            1
        };
        self.rebind_retry.set((owner, next));
        if next < MAX_REBIND_ATTEMPTS && !self.closed.get() && !self.closing.get() {
            view.changed();
        }
    }

    /// Rebinds an already-bound web view to a new window's composition when
    /// its view moved between windows, moving the WebView2 controller's parent
    /// HWND and root visual target to the new window's portal.
    fn rebind(&self, surface: &Surface, owner: HWND) -> bool {
        if self.closed.get() || self.closing.get() {
            return false;
        }
        let Some(view) = self.view(surface).filter(NshView::attached) else {
            return false;
        };
        let (last_target, attempts) = self.rebind_retry.get();
        if last_target == owner && attempts >= MAX_REBIND_ATTEMPTS {
            return false;
        }
        let window = crate::app_window::window_of(surface, &view);
        let made = if window == ROOT_ID {
            surface.compose().map(|c| (surface.display_hwnd(), c))
        } else {
            crate::app_window::compose(surface, window)
        };
        let (hwnd, portal) = match made.and_then(|(hwnd, c)| Ok((hwnd, Portal::new(c)?))) {
            Ok(pair) if pair.0 == owner => pair,
            Ok(_) => return false,
            Err(err) => {
                log::warn!("web view: cannot rebind composition: {err}");
                self.record_rebind_failure(&view, owner);
                return false;
            }
        };
        let prev_hwnd = self.host.get().map(|(_, h)| h);
        let target = portal.target().clone();
        let controller = self.controller.borrow().clone();
        if let Some(controller) = &controller {
            // SAFETY: WebView2 calls on the live controller on its UI thread.
            if let Err(err) = unsafe { controller.SetParentWindow(hwnd) } {
                log::warn!("web view: cannot reparent controller: {err}");
                self.record_rebind_failure(&view, owner);
                return false;
            }
            if self.closed.get() || self.closing.get() {
                return false;
            }
        }
        let composition = self.composition.borrow().clone();
        if let Some(composition) = composition {
            // SAFETY: attaches the live composition controller to the new
            // window's DirectComposition visual target.
            if let Err(err) = unsafe { composition.SetRootVisualTarget(&target) } {
                log::warn!("web view: cannot rebind root visual target: {err}");
                // Roll back the parent HWND so `self.host` and the controller's
                // actual parent never disagree; if rollback fails (e.g. old
                // window is already invalid), close the controller instead of
                // leaving it orphaned on `hwnd`.
                if let Some(controller) = &controller {
                    let rolled_back = prev_hwnd.is_some_and(|old| {
                        // SAFETY: restoring previous parent window on live controller.
                        unsafe { controller.SetParentWindow(old) }.is_ok()
                    });
                    if !rolled_back {
                        self.close();
                    }
                }
                self.record_rebind_failure(&view, owner);
                return false;
            }
            if self.closed.get() || self.closing.get() {
                return false;
            }
        }
        if self.closed.get() || self.closing.get() {
            return false;
        }
        portal.commit();
        *self.portal.borrow_mut() = Some(portal);
        self.host.set(Some((window, hwnd)));
        self.rebind_retry.set((HWND::default(), 0));
        self.bounds.set(None);
        true
    }

    /// Binds it to the window its view is in: its page's visuals go into
    /// that window's composition. False while its view is in no window
    /// (or when the window cannot compose it: the placeholder shows).
    fn bind(&self, surface: &Surface) -> bool {
        if self.host.get().is_some() {
            return true;
        }
        let Some(view) = self.view(surface).filter(NshView::attached) else {
            return false;
        };
        let window = crate::app_window::window_of(surface, &view);
        let made = if window == ROOT_ID {
            surface.compose().map(|c| (surface.display_hwnd(), c))
        } else {
            crate::app_window::compose(surface, window)
        };
        match made.and_then(|(hwnd, c)| Ok((hwnd, Portal::new(c)?))) {
            Ok((hwnd, portal)) => {
                // A controller that already exists (a rebind after
                // [`Self::rebind_to`] failed) attaches to the new portal
                // here; a fresh one attaches when it is made
                // (`sync_ready_host`).
                if self.composition.borrow().is_some() {
                    let (prev, attempts) = self.rebind_retry.get();
                    if prev == hwnd && attempts >= MAX_REBIND_ATTEMPTS {
                        return false;
                    }
                    if let Err(err) = self.attach_target(hwnd, portal.target()) {
                        log::warn!("web view: cannot compose it: {err}");
                        self.record_rebind_failure(&view, hwnd);
                        return false;
                    }
                    if !self.is_active() {
                        self.record_rebind_failure(&view, hwnd);
                        return false;
                    }
                    portal.commit();
                }
                *self.portal.borrow_mut() = Some(portal);
                self.host.set(Some((window, hwnd)));
                self.rebind_retry.set((HWND::default(), 0));
                true
            }
            Err(err) => {
                log::warn!("web view: no composition: {err}");
                self.unavailable("the window cannot compose it");
                false
            }
        }
    }

    /// Points the page's controller at `target` in `hwnd`: the parent
    /// window first, then the root visual target. A later retry redoes
    /// both calls.
    fn attach_target(
        &self,
        hwnd: HWND,
        target: &IDCompositionVisual2,
    ) -> Result<(), windows::core::Error> {
        let Some(controller) = self.composition.borrow().clone() else {
            return Ok(());
        };
        // SAFETY: WebView2 calls on the live controller on its UI thread.
        controller
            .cast::<ICoreWebView2Controller>()
            .and_then(|c| unsafe { c.SetParentWindow(hwnd) })
            .and_then(|()| unsafe { controller.SetRootVisualTarget(target) })
    }

    /// Rebinds a bound page to `composition` (its surface's tree moved
    /// into a host window's composition, or back onto its own window):
    /// WebView2 draws into a new portal there. No controller yet: the
    /// next frame's [`Self::bind`] makes the portal on the same
    /// composition. A failure drops the binding (logged) so the next
    /// frame binds again, rather than leave the old portal installed on
    /// a detached composition.
    pub(crate) fn rebind_to(&self, composition: Rc<crate::compose::Composition>) {
        if self.closed.get() || self.closing.get() || self.host.get().is_none() {
            return;
        }
        let failed = |err: &windows::core::Error| {
            log::warn!("web view: cannot rebind composition: {err}");
            self.portal.borrow_mut().take();
            self.host.set(None);
            self.at.set(None);
            self.bounds.set(None);
        };
        let portal = match Portal::new(composition) {
            Ok(portal) => portal,
            Err(err) => return failed(&err),
        };
        let target = portal.target().clone();
        let hwnd = self.host.get().map(|(_, h)| h).unwrap_or_default();
        if let Err(err) = self.attach_target(hwnd, &target) {
            return failed(&err);
        }
        portal.commit();
        *self.portal.borrow_mut() = Some(portal);
        self.at.set(None);
        self.bounds.set(None);
        self.rebind_retry.set((HWND::default(), 0));
    }

    /// Its view changed how it draws: the window it is in draws again.
    fn invalidate(&self) {
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        match surface.view(self.id) {
            Some(view) => view.changed(),
            None => surface.invalidate(),
        }
    }

    /// Asks for the environment, once the first props say how to make the
    /// controller (`incognito`) and its view is in a window.
    fn start(self: &Rc<Self>, surface: &Surface) {
        if self.started.get() || self.failed.get() || !self.is_active() || !self.bind(surface) {
            return;
        }
        self.started.set(true);
        let folder = profile_folder(&surface.native.app_id.borrow());
        let weak = Rc::downgrade(self);
        with_environment(&folder, move |env| {
            if let Some(item) = weak.upgrade() {
                item.environment_ready(env);
            }
        });
    }

    /// No web view: the placeholder shows, and the app hears why
    /// (`onError`, `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`) to show what it
    /// has instead.
    fn unavailable(&self, why: &str) {
        self.failed.set(true);
        self.portal.borrow_mut().take();
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            log::warn!(
                target: "js",
                "WebView is not available ({why}; is the WebView2 runtime installed?): it shows a placeholder"
            );
        }
        self.emitter.emit(EventKind::Error, || {
            EventPayload::Map(vec![
                (
                    "message",
                    PayloadValue::Str(format!("WebView is not available: {why}")),
                ),
                (
                    "code",
                    PayloadValue::Str(nsh_core::element::codes::UNAVAILABLE.into()),
                ),
            ])
        });
        self.invalidate();
    }

    fn environment_ready(self: &Rc<Self>, env: Option<ICoreWebView2Environment>) {
        if !self.is_active() {
            return;
        }
        let Some(env) = env else {
            return self.unavailable("no WebView2 environment");
        };
        let (Ok(env3), Some(parent)) = (env.cast::<ICoreWebView2Environment3>(), self.hwnd())
        else {
            return self.unavailable("the WebView2 runtime cannot host it in a visual");
        };
        let incognito = self.props.borrow().as_ref().is_some_and(|p| p.incognito);
        // InPrivate needs the controller options of WebView2 101 or later;
        // an older runtime would keep the page's data on disk.
        let private = match incognito.then(|| env.cast::<ICoreWebView2Environment10>()) {
            None => None,
            Some(Ok(env10)) => Some(env10),
            Some(Err(_)) => {
                return self.unavailable(
                    "the WebView2 runtime cannot make an incognito web view; version 101 or later can",
                );
            }
        };
        *self.env.borrow_mut() = Some(env);
        let weak = Rc::downgrade(self);
        let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let Some(item) = weak.upgrade().filter(|i| i.is_active()) else {
                    // The view went away meanwhile.
                    if let Some(c) =
                        controller.and_then(|c| c.cast::<ICoreWebView2Controller>().ok())
                    {
                        // SAFETY: a call on the controller just made.
                        let _ = unsafe { c.Close() };
                    }
                    return Ok(());
                };
                match (result, controller) {
                    (Ok(()), Some(controller)) => item.ready(controller, parent),
                    (result, _) => {
                        // If the view moved and rebound to a new host window
                        // while creation on `parent` was in flight (e.g. the
                        // old window was destroyed), retry creation on the new
                        // host instead of permanently marking the item failed.
                        let env = item.env.borrow().clone();
                        if let Some((_, current_hwnd)) = item.host.get()
                            && current_hwnd != parent
                            && let Some(env) = env
                        {
                            log::debug!(
                                "web view: controller creation on previous window failed ({result:?}); retrying on rebound window"
                            );
                            item.environment_ready(Some(env));
                        } else {
                            log::warn!("web view: no controller: {result:?}");
                            item.unavailable("cannot create a WebView2 controller");
                        }
                    }
                }
                Ok(())
            },
        ));
        // SAFETY: calls on a live environment with the live window of this
        // thread.
        let made = unsafe {
            match &private {
                Some(env10) => env10
                    .CreateCoreWebView2ControllerOptions()
                    .and_then(|options| {
                        options.SetIsInPrivateModeEnabled(true)?;
                        env10.CreateCoreWebView2CompositionControllerWithOptions(
                            parent, &options, &handler,
                        )
                    }),
                None => env3.CreateCoreWebView2CompositionController(parent, &handler),
            }
        };
        if let Err(err) = made {
            log::warn!("web view: cannot create a controller: {err}");
            self.unavailable("cannot create a WebView2 controller");
        }
    }

    /// Synchronizes a freshly created controller with the web view's current
    /// `host` HWND and `portal` visual target, retrying up to 3 times if
    /// `SetParentWindow` or `SetRootVisualTarget` pumps a window move. Returns
    /// `Ok((parent_hwnd, target))` only when live and still matching.
    fn sync_ready_host(
        &self,
        composition: &ICoreWebView2CompositionController,
        controller: &ICoreWebView2Controller,
        mut current_parent: HWND,
    ) -> Result<(HWND, IDCompositionVisual2), Option<&'static str>> {
        for _ in 0..3 {
            if !self.is_active() {
                return Err(None);
            }
            let Some((_, desired_hwnd)) = self.host.get() else {
                return Err(Some("no WebView2 host window"));
            };
            if desired_hwnd != current_parent {
                // SAFETY: WebView2 call on the live controller on its UI thread.
                if let Err(err) = unsafe { controller.SetParentWindow(desired_hwnd) } {
                    log::warn!("web view: cannot reparent controller on ready: {err}");
                    return Err(Some("cannot reparent a WebView2 controller"));
                }
                current_parent = desired_hwnd;
                // Re-check `closed` and `host` before reading the portal target
                // in case `SetParentWindow` pumped a move or teardown.
                continue;
            }
            let Some(target) = self.portal.borrow().as_ref().map(|p| p.target().clone()) else {
                return Err(Some("no WebView2 composition target"));
            };
            // SAFETY: attaches the live composition controller to the current
            // host window's DirectComposition visual target.
            if let Err(err) = unsafe { composition.SetRootVisualTarget(&target) } {
                log::warn!("web view: cannot compose it: {err}");
                return Err(Some("cannot compose a WebView2 controller"));
            }
            if !self.is_active() {
                return Err(None);
            }
            if self.host.get().map(|(_, h)| h) == Some(current_parent)
                && let Some(portal) = self
                    .portal
                    .borrow()
                    .as_ref()
                    .filter(|p| p.target() == &target)
            {
                portal.commit();
                return Ok((current_parent, target));
            }
        }
        Err(Some("WebView2 host moved repeatedly during initialization"))
    }

    /// The controller is made: sets it up, applies what waited for it.
    fn ready(
        self: &Rc<Self>,
        composition: ICoreWebView2CompositionController,
        created_parent: HWND,
    ) {
        let Ok(controller) = composition.cast::<ICoreWebView2Controller>() else {
            return self.unavailable("no WebView2 controller");
        };
        let (mut current_parent, mut attached_target) =
            match self.sync_ready_host(&composition, &controller, created_parent) {
                Ok(pair) => pair,
                Err(why) => {
                    // SAFETY: closes the controller just made; it is not used.
                    let _ = unsafe { controller.Close() };
                    if let Some(why) = why {
                        self.unavailable(why);
                    }
                    return;
                }
            };
        // SAFETY: WebView2 calls on the live controller, on its thread.
        let webview = match unsafe { controller.CoreWebView2() } {
            Ok(webview) => webview,
            Err(err) => {
                log::warn!("web view: {err}");
                // SAFETY: closes the controller just made; it is not used.
                let _ = unsafe { controller.Close() };
                return self.unavailable("no WebView2 core");
            }
        };
        // SAFETY: WebView2 calls on the live controller and web view on their thread.
        unsafe {
            if let Ok(c) = controller.cast::<ICoreWebView2Controller3>() {
                // The window's scale, not the monitor's: nsh decides.
                let _ = c.SetShouldDetectMonitorScaleChanges(false);
            }
            let _ = controller.SetIsVisible(false);
            if let Ok(settings) = webview.Settings() {
                let _ = settings.SetIsStatusBarEnabled(false);
                // DevTools (F12, Ctrl+Shift+I, the context menu's Inspect)
                // open in development hosts only, never in packaged apps:
                // WebView2 has them on unless told, here before the first
                // navigation.
                let _ = settings.SetAreDevToolsEnabled(cfg!(feature = "dev"));
                if let Ok(settings) = settings.cast::<ICoreWebView2Settings2>() {
                    let mut agent = PWSTR::null();
                    if settings.UserAgent(&mut agent).is_ok() {
                        *self.default_agent.borrow_mut() = Some(take_pwstr(agent));
                    }
                }
            }
            self.bridge_pending.set(true);
            let me = self.me.borrow().clone();
            let bridge_handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                Box::new(move |_result, _id| {
                    if let Some(item) = me.upgrade() {
                        item.bridge_pending.set(false);
                        item.flush_pending_actions();
                    }
                    Ok(())
                }),
            );
            if webview
                .AddScriptToExecuteOnDocumentCreated(&HSTRING::from(BRIDGE), &bridge_handler)
                .is_err()
            {
                self.bridge_pending.set(false);
            }
        }
        self.listen_downloads(&webview);
        self.listen(&webview);
        let props_snapshot = self.props.borrow().clone();
        let env_snapshot = self.env.borrow().clone();
        if let (Some(props), Some(env)) = (props_snapshot.as_ref(), env_snapshot.as_ref()) {
            let schemes = nsh_core::web_resource::merged_url_schemes(&props.url_schemes);
            let me = Rc::downgrade(self);
            *self.schemes.borrow_mut() =
                super::web_scheme::serve(&webview, env, &schemes, move |args| {
                    me.upgrade()
                        .is_some_and(|web| web.is_active() && web.handle_html_request(args))
                });
            if let Some(surface) = self.surface.upgrade() {
                let folder = profile_folder(&surface.native.app_id.borrow());
                *self.page_schemes.borrow_mut() = super::web_scheme::registered(&folder, &schemes);
            }
        }
        self.listen_input(&composition, &controller);
        // Re-verify active state, `host`, and `portal` before publishing: any of
        // the COM calls above could have pumped teardown or a window move.
        if !self.is_active() {
            self.bridge_pending.set(false);
            self.schemes.borrow_mut().take();
            // SAFETY: closes the controller just made; it is not used.
            let _ = unsafe { controller.Close() };
            return;
        }
        let host_matches = self.host.get().map(|(_, h)| h) == Some(current_parent);
        let target_matches = self
            .portal
            .borrow()
            .as_ref()
            .is_some_and(|p| p.target() == &attached_target);
        if !host_matches || !target_matches {
            match self.sync_ready_host(&composition, &controller, current_parent) {
                Ok((p, t)) => {
                    current_parent = p;
                    attached_target = t;
                }
                Err(why) => {
                    self.bridge_pending.set(false);
                    self.schemes.borrow_mut().take();
                    // SAFETY: closes the controller just made; it is not used.
                    let _ = unsafe { controller.Close() };
                    if let Some(why) = why {
                        self.unavailable(why);
                    }
                    return;
                }
            }
        }
        let _ = (current_parent, attached_target);
        *self.composition.borrow_mut() = Some(composition);
        *self.controller.borrow_mut() = Some(controller);
        self.evaluations.set_web(Some(webview.clone()));
        *self.webview.borrow_mut() = Some(webview);
        self.paint_background();
        self.apply_color_scheme();
        self.bounds.set(None);
        self.place();
        if !self.is_active() {
            return;
        }
        let props = self.props.borrow().clone();
        if let Some(props) = props {
            self.apply(&props);
        }
        let queued = std::mem::take(&mut *self.queued.borrow_mut());
        for command in &queued {
            if !self.is_active() {
                break;
            }
            self.command(command);
        }
        self.apply_pending_focus();
    }

    /// Reports the web view's navigations and messages.
    fn listen(self: &Rc<Self>, webview: &ICoreWebView2) {
        let mut token = 0i64;
        let weak = Rc::downgrade(self);
        let starting = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(item) = weak.upgrade().filter(|item| item.is_active()) else {
                // SAFETY: the retained controller has no active page owner.
                return unsafe { args.SetCancel(true) };
            };
            let Some(sender) = sender else { return Ok(()) };
            let mut uri = PWSTR::null();
            let mut nav_id = 0u64;
            // SAFETY: WebView2 calls on the event's live objects.
            let (url, nav_id) = unsafe {
                let url = args
                    .Uri(&mut uri)
                    .map(|()| take_pwstr(uri))
                    .unwrap_or_default();
                let nav_id = args.NavigationId(&mut nav_id).ok().map(|()| nav_id);
                (url, nav_id)
            };
            if item.downloads_unavailable() {
                // The fail-closed blank document is the only one that may
                // load while downloads must be held but cannot be reported.
                if url != "about:blank" {
                    // SAFETY: a WebView2 call on the live event.
                    let _ = unsafe { args.SetCancel(true) };
                    item.downloads_unavailable_error();
                    return Ok(());
                }
            } else if !item.allows(&url, true) {
                // SAFETY: as above.
                let _ = unsafe { args.SetCancel(true) };
                item.navigation_refused(&url);
                return Ok(());
            }
            item.on_top_level_navigation_starting(&url, nav_id);
            item.evaluations.navigated();
            let mut state = navigation(&sender, true);
            state.url = url;
            item.emitter.emit(EventKind::LoadStart, || state.payload());
            item.emitter
                .emit(EventKind::NavigationStateChange, || state.payload());
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let completed = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
            let (Some(item), Some(sender), Some(args)) =
                (weak.upgrade().filter(|item| item.is_active()), sender, args)
            else {
                return Ok(());
            };
            let mut success = BOOL(0);
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS(0);
            let mut nav_id = 0u64;
            // SAFETY: WebView2 calls on the event's live objects.
            let nav_id = unsafe {
                let _ = args.IsSuccess(&mut success);
                let _ = args.WebErrorStatus(&mut status);
                args.NavigationId(&mut nav_id).ok().map(|()| nav_id)
            };
            if success.as_bool() {
                item.on_navigation_completed(nav_id, Ok(navigation(&sender, false)));
            } else {
                item.on_navigation_completed(nav_id, Err(status.0));
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let (Some(item), Some(args)) = (weak.upgrade().filter(|item| item.is_active()), args)
            else {
                return Ok(());
            };
            let mut text = PWSTR::null();
            // SAFETY: WebView2 calls on the event's live object; a message
            // that is not a string comes as JSON.
            let data = unsafe {
                match args.TryGetWebMessageAsString(&mut text) {
                    Ok(()) => take_pwstr(text),
                    Err(_) => {
                        let mut json = PWSTR::null();
                        args.WebMessageAsJson(&mut json)
                            .map(|()| take_pwstr(json))
                            .unwrap_or_default()
                    }
                }
            };
            item.on_web_message(data);
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let permission = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(item) = weak.upgrade().filter(|item| item.is_active()) else {
                // SAFETY: a retained controller may only finish existing downloads.
                return unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
            };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            // SAFETY: WebView2 calls on the event's live object.
            unsafe { args.PermissionKind(&mut kind)? };
            let media = match kind {
                COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => WebMedia::Microphone,
                COREWEBVIEW2_PERMISSION_KIND_CAMERA => WebMedia::Camera,
                // Other permissions keep WebView2's own handling.
                _ => return Ok(()),
            };
            let state = if item.allows_media(media) {
                COREWEBVIEW2_PERMISSION_STATE_ALLOW
            } else {
                log::warn!(target: "js", "web view {} capture is not granted: add it to capabilities.webview.media", media.as_str());
                COREWEBVIEW2_PERMISSION_STATE_DENY
            };
            // SAFETY: as above.
            unsafe { args.SetState(state) }
        }));
        let weak = Rc::downgrade(self);
        let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let Some(item) = weak.upgrade() else {
                return Ok(());
            };
            let kind = args
                .and_then(|args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
                    // SAFETY: a WebView2 call on the live event.
                    unsafe { args.ProcessFailedKind(&mut kind).ok().map(|()| kind) }
                })
                .unwrap_or(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED);
            item.on_process_failed(kind);
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            // A new window (`target="_blank"`, `window.open`) opens nothing,
            // as on the other platforms: WebView2's own would be a browser
            // window of its own, whose pages no handler of this view sees
            // (neither the `webview` capability's hosts nor its media,
            // nor the downloads the app holds).
            // SAFETY: a WebView2 call on the live event.
            unsafe { args.SetHandled(true)? };
            let Some(item) = weak.upgrade().filter(|item| item.is_active()) else {
                return Ok(());
            };
            let mut uri = PWSTR::null();
            // SAFETY: as above; the string is taken over.
            let url = unsafe { args.Uri(&mut uri).map(|()| take_pwstr(uri)) }.unwrap_or_default();
            if !item.allows(&url, false) {
                item.navigation_refused(&url);
            }
            Ok(())
        }));
        // SAFETY: WebView2 calls on the live web view; the handlers hold the
        // item weakly, and go with the web view.
        unsafe {
            let _ = webview.add_PermissionRequested(&permission, &mut token);
            let _ = webview.add_NewWindowRequested(&popup, &mut token);
            let _ = webview.add_NavigationStarting(&starting, &mut token);
            let _ = webview.add_NavigationCompleted(&completed, &mut token);
            let _ = webview.add_WebMessageReceived(&message, &mut token);
            let _ = webview.add_ProcessFailed(&failed, &mut token);
        }
    }

    /// Emits navigation completion or error events for an active page.
    fn on_navigation_completed(&self, navigation_id: Option<u64>, result: Result<Navigation, i32>) {
        if let Some(doc) = self.html.borrow_mut().as_mut() {
            doc.disarm_navigation(navigation_id);
        }
        if !self.is_active() {
            return;
        }
        match result {
            Ok(state) => {
                self.emitter.emit(EventKind::Load, || state.payload());
                self.emitter
                    .emit(EventKind::NavigationStateChange, || state.payload());
            }
            Err(status) => {
                if let Some(message) = web_error(status) {
                    self.emitter
                        .emit(EventKind::Error, || error(message.to_owned()));
                }
            }
        }
    }

    /// Emits a `window.nsh.postMessage` event for an active page.
    fn on_web_message(&self, data: String) {
        if !self.is_active() {
            return;
        }
        self.emitter.emit(EventKind::Message, || {
            EventPayload::Map(vec![("data", PayloadValue::Str(data))])
        });
    }

    /// Aborts pending evaluations and notifies an active view when the
    /// page's own WebView2 process exits (`ERR_NSH_WEBVIEW_TERMINATED`).
    fn on_process_failed(&self, kind: COREWEBVIEW2_PROCESS_FAILED_KIND) {
        let Some(message) = process_failed_message(kind) else {
            return;
        };
        self.evaluations.process_terminated();
        if !self.is_active() {
            return;
        }
        log::warn!(target: "js", "web view: {message}");
        // The app keeps running; the page comes back on its next reload.
        self.emitter.emit(EventKind::Error, || {
            EventPayload::Map(vec![
                ("message", PayloadValue::Str(message.into())),
                (
                    "code",
                    PayloadValue::Str(nsh_core::element::codes::WEBVIEW_TERMINATED.into()),
                ),
            ])
        });
    }

    /// A navigation to `url`, which the app's `webview` capability does not
    /// grant, was refused: the app hears it.
    fn navigation_refused(&self, url: &str) {
        log::warn!(target: "js", "web view navigation to {url} is not granted");
        let message = format!("navigation to {url} is not granted");
        self.emitter.emit(EventKind::Error, || {
            EventPayload::Map(vec![
                ("message", PayloadValue::Str(message)),
                (
                    "code",
                    PayloadValue::Str(nsh_core::element::codes::ACCESS_DENIED.into()),
                ),
                ("url", PayloadValue::Str(url.to_owned())),
            ])
        });
    }

    /// Whether this view was told to hold downloads: the core's
    /// `defer_downloads` prop, or an app listener. Otherwise WebView2's own
    /// download UI stays exactly as it is.
    fn wants_downloads(&self) -> bool {
        self.props
            .borrow()
            .as_ref()
            .is_some_and(|props| props.defer_downloads)
            || self.emitter.listens(EventKind::DownloadPending)
            || self.emitter.listens(EventKind::Download)
    }

    /// Whether the app asked to hold downloads but the made controller
    /// cannot report them: WebView2's own UI would write a file to a
    /// destination nobody chose, so the page must not run.
    fn downloads_unavailable(&self) -> bool {
        let supported = self.downloads_supported.get();
        self.webview.borrow().is_some() && self.wants_downloads() && !supported
    }

    /// Tells the app that this runtime cannot hold its downloads (the
    /// page is not allowed to run instead).
    fn downloads_unavailable_error(&self) {
        log::warn!(target: "js", "web view: this WebView2 runtime cannot report downloads; the page cannot run while downloads are held");
        self.emitter.emit(EventKind::Error, || {
            EventPayload::Map(vec![
                (
                    "message",
                    PayloadValue::Str(
                        "this WebView2 runtime cannot hold downloads for the app".to_owned(),
                    ),
                ),
                (
                    "code",
                    PayloadValue::Str(nsh_core::element::codes::UNAVAILABLE.into()),
                ),
            ])
        });
    }

    /// Reports a transport event to the core, whether or not the app
    /// listens for it (the core decides what the app hears). The node may
    /// be gone already (teardown); the surface still routes the event.
    fn report(&self, kind: EventKind, payload: EventPayload) {
        if let Some(surface) = self.surface.upgrade() {
            surface.event(self.id, kind, payload);
        }
    }

    /// Follows WebView2's `DownloadStarting` events (`ICoreWebView2_4`; a
    /// runtime without them keeps its own download UI).
    fn listen_downloads(self: &Rc<Self>, webview: &ICoreWebView2) {
        let Ok(webview) = webview.cast::<ICoreWebView2_4>() else {
            log::debug!("web view: this WebView2 runtime does not report downloads");
            return;
        };
        let weak = Rc::downgrade(self);
        let started = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                if let Some(item) = weak.upgrade() {
                    item.download_started(args);
                } else {
                    // A hidden controller may outlive its page for stop callbacks.
                    // It must not start new downloads after core ownership ended.
                    // SAFETY: WebView2 calls on the live DownloadStarting event.
                    unsafe {
                        args.SetCancel(true)?;
                        args.SetHandled(true)?;
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: WebView2 calls on the live web view; the handler holds
        // the item weakly and goes with the web view.
        let added = unsafe { webview.add_DownloadStarting(&started, &mut token) };
        self.downloads_supported.set(added.is_ok());
        if let Err(error) = added {
            log::debug!("web view: cannot report downloads: {error}");
        }
    }

    /// `DownloadStarting`: holds the download for the core when this view
    /// was told to, reporting its offer; otherwise leaves WebView2's own
    /// download UI alone.
    fn download_started(self: &Rc<Self>, args: ICoreWebView2DownloadStartingEventArgs) {
        if !self.is_active() {
            // The view is going: nothing may be written, and the core has
            // no session for it anymore.
            // SAFETY: WebView2 calls on the live event.
            unsafe {
                let _ = args.SetCancel(true);
                let _ = args.SetHandled(true);
            }
            return;
        }
        if !self.wants_downloads() {
            let url = {
                // SAFETY: WebView2 getters on the live event and its operation;
                // the URI string is freed by `take_pwstr`.
                unsafe {
                    args.DownloadOperation()
                        .ok()
                        .and_then(|operation| {
                            let mut uri = PWSTR::null();
                            operation.Uri(&mut uri).ok().map(|()| take_pwstr(uri))
                        })
                        .unwrap_or_default()
                }
            };
            if !self.allows_default_download(&url) {
                if url.is_empty() {
                    log::warn!(target: "js", "web view download without a URL is not granted");
                } else {
                    log::warn!(target: "js", "web view download from {url} is not granted");
                }
                // SAFETY: WebView2 calls on the live event.
                unsafe {
                    let _ = args.SetCancel(true);
                    let _ = args.SetHandled(true);
                }
            }
            return;
        }
        let operation = {
            // SAFETY: a WebView2 getter on the live event.
            unsafe { args.DownloadOperation() }.ok()
        };
        let (mut url, mut suggested) = (String::new(), String::new());
        let mut mime_type = None;
        let mut bytes = None;
        if let Some(operation) = &operation {
            // SAFETY: WebView2 getters on the live operation; the strings
            // are freed by `take_pwstr`.
            unsafe {
                let mut uri = PWSTR::null();
                if operation.Uri(&mut uri).is_ok() {
                    url = take_pwstr(uri);
                }
                let mut path = PWSTR::null();
                if operation.ResultFilePath(&mut path).is_ok() {
                    suggested = take_pwstr(path);
                }
                let mut mime = PWSTR::null();
                if operation.MimeType(&mut mime).is_ok() {
                    let text = take_pwstr(mime);
                    if !text.is_empty() {
                        mime_type = Some(text);
                    }
                }
            }
            let total = {
                let mut total = 0i64;
                // SAFETY: a WebView2 getter on the live operation.
                unsafe { operation.TotalBytesToReceive(&mut total) }
                    .ok()
                    .map(|()| total)
            };
            // WebView2 reports -1 when it does not know the size.
            if let Some(total) = total.filter(|total| *total > 0) {
                bytes = Some(total as u64);
            }
        }
        if suggested.is_empty() {
            // SAFETY: a WebView2 getter on the live event.
            unsafe {
                let mut path = PWSTR::null();
                if args.ResultFilePath(&mut path).is_ok() {
                    suggested = take_pwstr(path);
                }
            }
        }
        let filename = download_name(&suggested, &url);
        let id = next_download_id();
        // The engine may go while this page does: its control still records
        // the terminal report for the core's cleanup sink.
        let control = self.engine_control();
        // SAFETY: WebView2 calls on the live event: the default dialog stays
        // away (the core decides) and its deferral keeps the event open.
        let pending = unsafe {
            match args.GetDeferral() {
                Ok(deferral) => {
                    let _ = args.SetHandled(true);
                    Some(PendingDownload {
                        args: args.clone(),
                        deferral,
                        operation,
                        control,
                        url,
                        filename,
                        mime_type,
                        bytes,
                        completed: Cell::new(false),
                    })
                }
                Err(why) => {
                    log::warn!("web view: cannot hold a download for the core: {why}");
                    self.emitter.emit(EventKind::Error, || {
                        error(format!("cannot hold a download for the app: {why}"))
                    });
                    let _ = args.SetCancel(true);
                    let _ = args.SetHandled(true);
                    None
                }
            }
        };
        let Some(pending) = pending else { return };
        let offer = pending.offer(&id);
        self.downloads.borrow_mut().insert(id.clone(), pending);
        self.report(EventKind::DownloadOffer, webview::download_offer(&offer));
    }

    /// Follows a running download through a [`DownloadWatch`]: the core
    /// hears one terminal report, or its cancellation's answer once writing
    /// stopped, even if this page is gone. `None` when WebView2 cannot report
    /// its state: the caller leaves its held offer for the core's
    /// cancellation, so no writer runs unwatched.
    fn track_download(
        &self,
        operation: ICoreWebView2DownloadOperation,
        id: &str,
        staging: &Path,
    ) -> Option<Rc<DownloadWatch>> {
        let watch = Rc::new(DownloadWatch {
            operation: operation.clone(),
            control: self.engine_control(),
            node: self.id,
            id: id.to_owned(),
            staging: staging.to_path_buf(),
            cancel_request: Cell::new(None),
            closing: Cell::new(false),
            terminal: Cell::new(false),
            registration: Cell::new(0),
            key: next_watch_key(),
            hold: RefCell::default(),
            page: self.me.borrow().clone(),
        });
        // The handler only points at the watch; the thread's registry owns
        // it, so the terminal report outlives the page and the surface. The
        // maps hold it before the handler can run.
        WATCHES.with(|watches| {
            watches.borrow_mut().insert(watch.key, watch.clone());
        });
        self.active_downloads
            .borrow_mut()
            .insert(id.to_owned(), watch.clone());
        let weak = Rc::downgrade(&watch);
        let handler = StateChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(watch) = weak.upgrade() {
                watch.state_changed();
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: WebView2 calls on the live operation; the handler holds
        // the watch weakly and goes with the operation.
        if let Err(error) = unsafe { operation.add_StateChanged(&handler, &mut token) } {
            log::warn!("web view: cannot follow a download: {}", error.message());
            self.active_downloads.borrow_mut().remove(id);
            WATCHES.with(|watches| {
                watches.borrow_mut().remove(&watch.key);
            });
            return None;
        }
        watch.registration.set(token);
        Some(watch)
    }

    /// The running download `id` stopped (its watch reported): the page no
    /// longer tracks it.
    fn download_ended(&self, id: &str) {
        self.active_downloads.borrow_mut().remove(id);
    }

    /// The engine's control, if an app runs.
    fn engine_control(&self) -> Option<nsh_engine::EngineControl> {
        let mut control = None;
        if let Some(surface) = self.surface.upgrade() {
            surface.control(|c| control = Some(c.clone()));
        }
        control
    }

    /// The end of a download that kept its own engine control: the control
    /// records it for the core's cleanup sink even when the surface (and
    /// the core) are gone.
    fn report_end_via(
        &self,
        control: &Option<nsh_engine::EngineControl>,
        id: &str,
        outcome: DownloadOutcome,
    ) {
        let payload = webview::download_end(&DownloadEnd {
            id: id.to_owned(),
            outcome,
        });
        match control {
            Some(control) => control.dispatch_event(self.id, EventKind::DownloadEnd, payload),
            None => self.report(EventKind::DownloadEnd, payload),
        }
    }

    /// Answers web view request `request` (an internal reply event, not a
    /// listener's).
    fn reply(&self, request: u64, result: Result<JsonValue, String>) {
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        reply(&surface, self.id, request, result);
    }

    /// Handles a [`WebViewOperation`] on this web view.
    fn web_request(&self, request: &WebViewRequest) {
        match &request.operation {
            WebViewOperation::StartDownload { id, staging } => {
                let result = self.start_download(id, staging);
                self.reply(request.id, result);
            }
            WebViewOperation::CancelDownload { id } => {
                self.cancel_download(request.id, id);
            }
            // A newer core's operation: answer it rather than leave it
            // pending.
            _ => self.reply(
                request.id,
                Err("this Windows backend does not know the web view operation".into()),
            ),
        }
    }

    /// Writes download `id` at the core's staging path: WebView2 creates the
    /// leaf (it must not exist), inside the core's private directory. The
    /// answer waits only for WebView2 to accept it, never for the transfer.
    ///
    /// A refused path keeps the offer held instead of dropping its id: the
    /// core answers a failed start with a cancellation, which is what
    /// discards the held download (nothing was written), so its staging
    /// directory is never left without a writer to confirm.
    fn start_download(&self, id: &str, staging: &Path) -> Result<JsonValue, String> {
        let operation = {
            let downloads = self.downloads.borrow();
            let Some(pending) = downloads.get(id) else {
                return Err(self.no_download(id));
            };
            pending.operation()
        };
        let Some(operation) = operation else {
            return Err(format!("the download {id} has no operation"));
        };
        let Some(parent) = staging.parent() else {
            return Err("the staging path has no folder".to_owned());
        };
        if !staging.is_absolute() {
            return Err(format!(
                "the staging path {} is not absolute",
                staging.display()
            ));
        }
        if !parent.is_dir() {
            return Err(format!(
                "the staging folder {} does not exist",
                parent.display()
            ));
        }
        if staging.exists() {
            return Err(format!(
                "the staging file already exists: {}",
                staging.display()
            ));
        }
        let Some(pending) = self.downloads.borrow_mut().remove(id) else {
            return Err(self.no_download(id));
        };
        // SAFETY: WebView2 calls on the live event: the file goes where the
        // core staged it, the default dialog stays away, and completing the
        // deferral ends the event (once).
        let applied = unsafe {
            let mut applied = pending
                .args
                .SetResultFilePath(&HSTRING::from(&*staging.to_string_lossy()));
            if applied.is_ok() {
                applied = pending.args.SetCancel(false);
            }
            if applied.is_ok() {
                applied = pending.args.SetHandled(true);
            }
            applied
        };
        if let Err(error) = applied {
            // Still held (its deferral is open): the core's cancellation
            // discards it, and nothing was written.
            self.downloads.borrow_mut().insert(id.to_owned(), pending);
            return Err(format!("cannot take the download: {}", error.message()));
        }
        // Follow it before the deferral ends: the transfer cannot start
        // before then, so every state change finds its entry.
        let Some(watch) = self.track_download(operation, id, staging) else {
            self.downloads.borrow_mut().insert(id.to_owned(), pending);
            return Err("cannot follow the download; it was not started".to_owned());
        };
        if let Err(error) = pending.complete() {
            // The event could not be released, so no writer runs: undo the
            // watch and keep the offer held for the core's cancellation.
            watch.discard();
            self.downloads.borrow_mut().insert(id.to_owned(), pending);
            return Err(format!("cannot start the download: {}", error.message()));
        }
        Ok(JsonValue::Null)
    }

    /// Cancels the pending or running download `id`: a held one is
    /// discarded at once; a running one is answered only after WebView2
    /// reports its writer stopped.
    fn cancel_download(&self, request: u64, id: &str) {
        let pending = self.downloads.borrow_mut().remove(id);
        if let Some(pending) = pending {
            // Held: discarded without writing anything.
            match pending.cancel() {
                Ok(()) => self.reply(request, Ok(JsonValue::Null)),
                Err(error) => {
                    // Not discarded (the event is still held): the offer
                    // stays for another cancellation, and the core keeps its
                    // staging directory.
                    self.downloads.borrow_mut().insert(id.to_owned(), pending);
                    self.reply(
                        request,
                        Err(format!("cannot cancel the download: {}", error.message())),
                    );
                }
            }
            return;
        }
        // The watch may outlive this page: clone it out before any COM call
        // that could deliver its terminal state.
        let watch = self.active_downloads.borrow().get(id).cloned();
        let Some(watch) = watch else {
            self.reply(request, Err(self.no_download(id)));
            return;
        };
        if watch.terminal.get() {
            // Its end was already reported; the core drops a reply for a
            // download it settled.
            self.reply(request, Err(self.no_download(id)));
            return;
        }
        if watch.cancel_request.get().is_some() {
            self.reply(
                request,
                Err(format!("a cancellation is already in progress for {id}")),
            );
            return;
        }
        // Set first: the terminal handler answers it if the writer stops
        // during the calls below.
        watch.cancel_request.set(Some(request));
        if let Some(state) = watch.stopped() {
            // The writer already stopped: answer, never an end.
            watch.settle(state);
            return;
        }
        // A paused or auto-resuming interruption is not a stop: cancel it,
        // and let a state it cannot resume from (now, or through its
        // handler) answer. A refused call is no proof either, so the core
        // keeps its staging directory until a stop is confirmed.
        if !watch.cancel() && !watch.terminal.get() && watch.cancel_request.get() == Some(request) {
            watch.cancel_request.set(None);
            self.reply(request, Err(format!("cannot cancel the download {id}")));
        }
    }

    /// Why download `id` is not waiting or running.
    fn no_download(&self, id: &str) -> String {
        if self.downloads_supported.get() {
            format!("no download is waiting with id {id}")
        } else {
            "this WebView2 runtime does not report downloads".to_owned()
        }
    }

    /// Follows the page's cursor, keyboard focus, and history shortcuts.
    fn listen_input(
        self: &Rc<Self>,
        composition: &ICoreWebView2CompositionController,
        controller: &ICoreWebView2Controller,
    ) {
        let mut token = 0i64;
        let weak = Rc::downgrade(self);
        let cursor = CursorChangedEventHandler::create(Box::new(move |sender, _| {
            let (Some(item), Some(sender)) =
                (weak.upgrade().filter(|item| item.is_active()), sender)
            else {
                return Ok(());
            };
            let mut handle = HCURSOR::default();
            // SAFETY: a WebView2 getter on the event's live sender.
            if unsafe { sender.Cursor(&mut handle) }.is_ok() {
                item.on_cursor_changed(handle);
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let got = FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(item) = weak.upgrade() {
                item.on_got_focus();
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let lost = FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(item) = weak.upgrade() {
                item.on_lost_focus();
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let tab_out = MoveFocusRequestedEventHandler::create(Box::new(move |_, args| {
            if let (Some(item), Some(args)) = (weak.upgrade(), args) {
                let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT;
                // SAFETY: a WebView2 getter on the event's live object.
                let _ = unsafe { args.Reason(&mut reason) };
                // SAFETY: a WebView2 call on the event's live object.
                let _ = unsafe { args.SetHandled(true) };
                item.on_move_focus_requested(reason);
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let keys = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let (Some(item), Some(args)) = (weak.upgrade().filter(|item| item.is_active()), args)
            else {
                return Ok(());
            };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            // SAFETY: a WebView2 getter on the event's live object.
            if unsafe { args.KeyEventKind(&mut kind) }.is_err() || !history_key_event_kind(kind) {
                return Ok(());
            }
            let mut vk = 0u32;
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            // SAFETY: WebView2 getters on the event's live object.
            if unsafe { args.VirtualKey(&mut vk) }.is_err()
                || unsafe { args.PhysicalKeyStatus(&mut status) }.is_err()
            {
                return Ok(());
            }
            if item.handle_accelerator_key(kind, vk, status, crate::window::modifiers()) {
                // SAFETY: a WebView2 call on the event's live object.
                let _ = unsafe { args.SetHandled(true) };
            }
            Ok(())
        }));
        // SAFETY: WebView2 calls on the live controllers; the handlers hold
        // the item weakly.
        unsafe {
            let _ = composition.add_CursorChanged(&cursor, &mut token);
            let _ = controller.add_GotFocus(&got, &mut token);
            let _ = controller.add_LostFocus(&lost, &mut token);
            let _ = controller.add_MoveFocusRequested(&tab_out, &mut token);
            let _ = controller.add_AcceleratorKeyPressed(&keys, &mut token);
        }
    }

    /// The window root (`ROOT_ID` or an app window id) this web view belongs to.
    fn window_id(&self, surface: &Surface) -> Option<NodeId> {
        self.host.get().map(|(window, _)| window).or_else(|| {
            self.view(surface)
                .map(|v| crate::app_window::window_of(surface, &v))
        })
    }

    /// Whether this web view is active, belongs to `window`, and currently holds
    /// WebView2 keyboard focus.
    pub(crate) fn is_focused_in(&self, surface: &Surface, window: NodeId) -> bool {
        self.is_active() && self.focused.get() && self.window_id(surface) == Some(window)
    }

    /// Routes a WebView2 `AcceleratorKeyPressed` key-down event through NSH's
    /// shortcut pipeline (modal alerts, page/app history, window shortcuts, app
    /// keymap bindings, and application menu shortcuts) so focusing a WebView2
    /// never swallows workbench shortcuts while leaving normal text typing and
    /// browser-native edit commands (Copy/Paste/Select All) to the page.
    fn handle_accelerator_key(
        &self,
        kind: COREWEBVIEW2_KEY_EVENT_KIND,
        vk: u32,
        status: COREWEBVIEW2_PHYSICAL_KEY_STATUS,
        modifiers: Modifiers,
    ) -> bool {
        if !self.is_active() {
            return false;
        }
        let Some(event) = accelerator_key_event(kind, vk, status, modifiers) else {
            return false;
        };
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        if surface.input_paused.get() {
            return true;
        }
        let window = self.window_id(&surface);
        let _root = window.and_then(|w| crate::app_window::enter(&surface, w));
        if window.is_some_and(|w| crate::system::dialog_shown_in(&surface, w)) {
            let _ = crate::system::key(&surface, &event);
            return true;
        }
        if let Some(way) = accelerator_history_key(kind, vk, status, modifiers)
            && self.handle_history(way)
        {
            return true;
        }
        // Ensure `keymap::is_editing` treats this WebView2 as an editing/hosted
        // surface even if `AcceleratorKeyPressed` arrives ahead of `GotFocus`.
        struct TempFocus<'a>(&'a Cell<bool>);
        impl Drop for TempFocus<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _temp_focus = (!self.focused.get()).then(|| {
            self.focused.set(true);
            TempFocus(&self.focused)
        });
        let window_shortcut = !crate::keyboard::captured(&surface, &event)
            && surface.shortcuts.borrow().iter().any(|f| f(&event));
        window_shortcut
            || crate::keymap::key(&surface, &event)
            || crate::chrome::shortcut(&surface, &event)
    }

    /// Whether a system alert dialog currently covers this web view's window.
    #[cfg(test)]
    fn dialog_shown(&self) -> bool {
        self.surface.upgrade().is_some_and(|surface| {
            self.window_id(&surface)
                .is_some_and(|window| crate::system::dialog_shown_in(&surface, window))
        })
    }

    /// Routes a history shortcut or mouse side button through the page's own
    /// history first, falling back to NSH's back navigation in this web view's
    /// window when going back has no page history left. Returns whether
    /// something took it.
    fn handle_history(&self, way: History) -> bool {
        if !self.is_active() {
            return false;
        }
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        let window = self.window_id(&surface);
        if window.is_some_and(|w| crate::system::dialog_shown_in(&surface, w)) {
            return false;
        }
        let webview = self.webview.borrow().clone();
        let (can_go_back, can_go_forward) = match (&webview, way) {
            (Some(webview), History::Back) => {
                let mut back = BOOL(0);
                // SAFETY: WebView2 getter on the live web view, on its thread.
                let _ = unsafe { webview.CanGoBack(&mut back) };
                (back.as_bool(), false)
            }
            (Some(webview), History::Forward) => {
                let mut forward = BOOL(0);
                // SAFETY: WebView2 getter on the live web view, on its thread.
                let _ = unsafe { webview.CanGoForward(&mut forward) };
                (false, forward.as_bool())
            }
            (None, _) => (false, false),
        };
        match plan_history(self.is_active(), way, can_go_back, can_go_forward) {
            HistoryAction::Page(History::Back) => {
                if let Some(webview) = webview {
                    // SAFETY: WebView2 call on the live web view, on its thread.
                    let _ = unsafe { webview.GoBack() };
                    return true;
                }
                false
            }
            HistoryAction::Page(History::Forward) => {
                if let Some(webview) = webview {
                    // SAFETY: WebView2 call on the live web view, on its thread.
                    let _ = unsafe { webview.GoForward() };
                    return true;
                }
                false
            }
            HistoryAction::AppBack => {
                let _root = window.and_then(|w| crate::app_window::enter(&surface, w));
                crate::navigation::go_back(&surface)
            }
            HistoryAction::None => false,
        }
    }

    /// Updates the page's cursor for an active web view.
    fn on_cursor_changed(&self, handle: HCURSOR) {
        if !self.is_active() {
            return;
        }
        self.cursor.set(handle.0 as isize);
        if self.hovered.get() && !handle.is_invalid() {
            // The window asks for the cursor only when the mouse
            // moves: show the page's now.
            // SAFETY: a cursor handle WebView2 just gave.
            unsafe { SetCursor(Some(handle)) };
        }
    }

    /// Handles WebView2 taking keyboard focus for an active page.
    fn on_got_focus(&self) {
        if !self.is_active() {
            return;
        }
        self.focused.set(true);
        self.pending_focus.set(None);
        // The page has the keyboard: nsh's fields give it up, as a
        // text field resigns when a web view becomes first
        // responder.
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        crate::text_input::blur_all(&surface);
        if let Some(view) = self.view(&surface) {
            let window = crate::app_window::window_of(&surface, &view);
            let _root = crate::app_window::enter(&surface, window);
            if crate::keyboard::child_focused(&surface, &view) {
                return;
            }
        }
        // A custom view of the page's window still gives up its keys when the
        // web view is not a focus stop (e.g. `focusable={false}` or no area).
        if let Some(window) = self.host.get().map(|(window, _)| window).or_else(|| {
            self.view(&surface)
                .map(|v| crate::app_window::window_of(&surface, &v))
        }) {
            crate::keyboard::blur_window(&surface, window);
        }
    }

    /// Handles WebView2 losing keyboard focus.
    ///
    /// Always clears `focused`, even on a retired or closing page: during an
    /// exit animation the controller can still lose focus to another control,
    /// and keeping a stale `focused == true` would make `finish_close()` call
    /// `focus_window()` and steal keyboard focus back.
    fn on_lost_focus(&self) {
        self.focused.set(false);
        self.pending_focus.set(None);
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        let Some(view) = self.view(&surface) else {
            return;
        };
        if self.is_active() {
            crate::keyboard::blur(&surface, &view);
        } else {
            let _ = crate::keyboard::take_focused_hosted(&surface, &view);
        }
    }

    /// Handles WebView2 asking to move focus out of an active page (Tab /
    /// Shift+Tab at the page's ends): gives keyboard focus back to the host
    /// window and posts Tab hand-off on the UI thread so WebView2 finishes
    /// unwinding `MoveFocusRequested` before any target web view calls
    /// `MoveFocus`.
    fn on_move_focus_requested(&self, reason: COREWEBVIEW2_MOVE_FOCUS_REASON) {
        if !self.is_active() {
            return;
        }
        let back = reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS;
        self.pending_focus.set(None);
        self.focus_window();
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        if let Some(view) = self.view(&surface) {
            crate::keyboard::blur(&surface, &view);
        }
        let key = surface.key();
        let id = self.id;
        surface.ui_thread().invoke(move || {
            if let Some(surface) = Surface::by_key(key)
                && let Some(item) = super::web_item(&surface, id)
                && item.is_active()
                && let Some(view) = item.view(&surface)
            {
                item.hand_off_focus(&surface, &view, back);
            }
        });
    }

    /// Moves focus to the next (or previous) Tab stop after `view` in its
    /// window, unless a dialog opened or another control already took focus.
    fn hand_off_focus(&self, surface: &Rc<Surface>, view: &NshView, back: bool) {
        let window = crate::app_window::window_of(surface, view);
        if crate::system::dialog_shown_in(surface, window)
            || crate::keyboard::focused_in(surface, window).is_some()
            || crate::text_input::focused_in(surface, window).is_some()
        {
            return;
        }
        let _root = crate::app_window::enter(surface, window);
        crate::input::tab_from(surface, Some(view), back);
    }

    /// Gives the keyboard back to the window it is in.
    fn focus_window(&self) {
        let Some(hwnd) = self.hwnd() else {
            self.focused.set(false);
            return;
        };
        // SAFETY: plain calls on this thread's window.
        unsafe {
            let focus = GetFocus();
            if focus != hwnd && (focus.is_invalid() || IsChild(hwnd, focus).as_bool()) {
                let _ = SetFocus(Some(hwnd));
            }
        }
        self.focused.set(false);
    }

    /// Whether the app is granted web views at all (`None` when unknown).
    fn allows_webviews(&self) -> bool {
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        surface
            .native
            .access
            .borrow()
            .as_ref()
            .is_none_or(|a| a.allows_webviews())
    }

    /// True when the app may show `url` at the top level (with the web
    /// view's `allowOrigin` and `allowNavigation`). `allow_inline_html` is
    /// true only for `NavigationStarting`, where WebView2's `NavigateToString`
    /// arrives as a `data:text/html` URI carrying the app's own HTML.
    fn allows(&self, url: &str, allow_inline_html: bool) -> bool {
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        let access = surface.native.access.borrow().clone();
        let (origin, hosts) = self
            .props
            .borrow()
            .as_ref()
            .map(|p| (p.allow_origin.clone(), p.allow_navigation.clone()))
            .unwrap_or_default();
        let file = self.file.borrow();
        let inline_html = allow_inline_html
            .then(|| self.inline_html.borrow().clone())
            .flatten();
        self.app_page.borrow().allows(access.as_deref(), url)
            || navigation_allowed(
                access.as_deref(),
                origin.as_ref(),
                hosts.as_ref(),
                file.as_deref(),
                inline_html.as_deref(),
                url,
            )
    }

    /// True when WebView2's own default download UI may download from `url`
    /// (with the web view's `allowOrigin`, `allowNavigation`, and loaded
    /// `file://` folder scope or [`AppPage`]).
    fn allows_default_download(&self, url: &str) -> bool {
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        let access = surface.native.access.borrow().clone();
        let (origin, hosts) = self
            .props
            .borrow()
            .as_ref()
            .map(|p| (p.allow_origin.clone(), p.allow_navigation.clone()))
            .unwrap_or_default();
        let file = self.file.borrow();
        self.app_page.borrow().allows(access.as_deref(), url)
            || allows_default_download(
                access.as_deref(),
                origin.as_ref(),
                hosts.as_ref(),
                file.as_deref(),
                url,
            )
    }

    /// Whether the page may capture `media` (`webview.media`): never
    /// without a declaration.
    fn allows_media(&self, media: WebMedia) -> bool {
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        let access = surface.native.access.borrow().clone();
        access.is_some_and(|a| a.allows_web_media(media))
    }

    pub(crate) fn set(self: &Rc<Self>, surface: &Rc<Surface>, view: &NshView, p: &WebProps) {
        self.background.set(view.state().style.background_color);
        let first = self.props.borrow_mut().replace(p.clone()).is_none();
        if first {
            let schemes = nsh_core::web_resource::merged_url_schemes(&p.url_schemes);
            if !schemes.is_empty() {
                // Before any web view of this mount starts the environment,
                // which registers the schemes once (`web_scheme`).
                let folder = profile_folder(&surface.native.app_id.borrow());
                super::web_scheme::want(&folder, &schemes);
            }
        }
        // The core keeps `incognito` and the URL schemes from changing once
        // it is made.
        if self.host.get().is_some() {
            self.start(surface);
        } else {
            // Not bound yet: it binds once the batch is applied. A
            // `<Window>` made in the same batch has opened by then, so its
            // content binds to that window rather than the main one (#2514).
            let weak = Rc::downgrade(self);
            surface.on_frame(move |surface, _| {
                if let Some(item) = weak.upgrade() {
                    item.start(surface);
                }
                crate::surface::Next::Done
            });
        }
        if self.webview.borrow().is_some() {
            self.paint_background();
            self.apply(p);
        } else if !p.javascript_enabled {
            self.fail_queued_evaluations();
        }
        self.invalidate();
    }

    /// Fails queued `Evaluate` commands when scripts are disabled before the
    /// controller is ready; any request already followed by `CancelEvaluate`
    /// in the queue is dropped without replying.
    fn fail_queued_evaluations(&self) {
        let pending = take_queued_evaluations(&mut self.queued.borrow_mut());
        for request in pending {
            self.evaluations.reject_scripts_disabled(request);
        }
    }

    /// Whether any asynchronous `AddScriptToExecuteOnDocumentCreated` call
    /// required by the current page configuration is still in flight.
    fn scripts_pending(&self) -> bool {
        self.bridge_pending.get()
            || self.scripts.borrow().is_pending()
            || self.scroll_script.borrow().is_pending()
    }

    /// Whether newly arriving navigations and commands must wait in
    /// [`Self::pending_actions`] to preserve ordering behind in-flight document
    /// script registrations.
    fn should_defer_actions(&self) -> bool {
        self.defer_pending.get() > 0
            || self.scripts_pending()
            || !self.pending_actions.borrow().is_empty()
    }

    /// Rejects any deferred `Evaluate` commands waiting behind script
    /// registration when `javaScriptEnabled` becomes false.
    fn fail_pending_evaluations(&self) {
        let pending = self.pending_actions.borrow_mut().take_evaluations();
        for request in pending {
            self.evaluations.reject_scripts_disabled(request);
        }
    }

    /// Drops all deferred actions and aborts any deferred `Evaluate` requests
    /// with `reason`.
    fn abort_pending_actions(&self, reason: &str) {
        let pending = self
            .pending_actions
            .borrow_mut()
            .clear_and_take_evaluations();
        for request in pending {
            self.evaluations.abort(request, reason);
        }
    }

    /// Executes queued navigations and commands once every in-flight document
    /// script registration has settled. Pops one action per step with no
    /// `RefCell` borrows held across COM boundaries so re-entrant updates
    /// re-arm the gate safely.
    fn flush_pending_actions(&self) {
        if self.defer_pending.get() > 0 || self.scripts_pending() || self.flushing_pending.get() {
            return;
        }
        if !self.is_active() || self.downloads_blank.get() {
            return;
        }
        self.flushing_pending.set(true);
        let _guard = FlushGuard(&self.flushing_pending);
        while self.defer_pending.get() == 0
            && !self.scripts_pending()
            && self.is_active()
            && !self.downloads_blank.get()
        {
            let Some(webview) = self.webview.borrow().clone() else {
                break;
            };
            let Some(action) = self.pending_actions.borrow_mut().pop_front() else {
                break;
            };
            match action {
                PendingAction::Navigate(source) => self.navigate_source(&webview, &source),
                PendingAction::Command(command) => self.execute_command(&webview, &command),
            }
        }
    }

    /// Whether the page is still open and allowed to keep newly registered
    /// document scripts.
    fn scripts_active(&self) -> bool {
        !self.closed.get() && !self.closing.get() && !self.downloads_blank.get()
    }

    /// Removes a superseded document script id from the live web view, if it
    /// is still open.
    fn remove_stale_script(&self, id: Option<String>) {
        let Some(id) = id else {
            return;
        };
        // Bind outside `if let` so the `Ref` drops before the COM call.
        let webview = self.webview.borrow().clone();
        if let Some(webview) = webview {
            remove_script(&webview, &id);
        }
    }

    /// Clears tracked document scripts, advances their generations so any
    /// in-flight registrations are discarded on completion, and removes already
    /// registered scripts from `webview` when one is live.
    fn clear_scripts(&self, webview: Option<&ICoreWebView2>) {
        let (_, stale_scripts) = self.scripts.borrow_mut().reset();
        let (_, stale_scroll) = self.scroll_script.borrow_mut().reset();
        if let Some(webview) = webview {
            for id in stale_scripts {
                remove_script(webview, &id);
            }
            if let Some(id) = stale_scroll {
                remove_script(webview, &id);
            }
        }
    }

    /// Guards a live page when the app wants downloads held on a runtime that
    /// cannot report them. Returns `true` when blocked so the caller does not
    /// load or run page content.
    fn guard_unavailable_downloads(&self, webview: Option<&ICoreWebView2>) -> bool {
        if self.wants_downloads() && !self.downloads_supported.get() {
            // A page could download behind the app's back: nothing of it
            // may run. `about:blank` is the only document allowed, and the
            // app's document scripts are removed so the blank page cannot
            // start anything either.
            if !self.downloads_blank.replace(true) {
                self.clear_html(webview);
                self.inline_html.borrow_mut().take();
                self.file.borrow_mut().take();
                self.app_page.take();
                self.abort_pending_actions("the document navigated");
                self.clear_scripts(webview);
                // Removing them is not what the props say: a later apply
                // that can run must put them back.
                *self.applied.borrow_mut() = None;
                if let Some(webview) = webview {
                    // SAFETY: WebView2 call on the live web view.
                    unsafe {
                        let _ = webview.Navigate(w!("about:blank"));
                    }
                }
            }
            self.downloads_unavailable_error();
            return true;
        }
        false
    }

    /// Re-evaluates the download-unavailable guard when this view's event
    /// listeners change on a live web view.
    pub(crate) fn events_changed(&self) {
        if self.closed.get() || self.closing.get() {
            return;
        }
        let Some(webview) = self.webview.borrow().clone() else {
            return;
        };
        self.apply_download_listener_change(Some(&webview));
    }

    /// Applies a transition in download-listener state on a live web view:
    /// blanks the page when downloads become wanted on an unsupported runtime,
    /// and restores the applied props once downloads are no longer held.
    fn apply_download_listener_change(&self, webview: Option<&ICoreWebView2>) {
        let unavailable = self.wants_downloads() && !self.downloads_supported.get();
        if unavailable == self.downloads_blank.get() {
            return;
        }
        if unavailable {
            self.guard_unavailable_downloads(webview);
        } else if let Some(props) = self.props.borrow().clone()
            && webview.is_some()
        {
            self.apply(&props);
        } else {
            self.downloads_blank.set(false);
        }
    }

    /// Applies `p` to the web view (it is ready).
    fn apply(&self, p: &WebProps) {
        if self.closed.get() || self.closing.get() {
            return;
        }
        let Some(webview) = self.webview.borrow().clone() else {
            return;
        };
        if !p.javascript_enabled {
            self.evaluations.scripts_disabled();
            self.fail_pending_evaluations();
        }
        if self.guard_unavailable_downloads(Some(&webview)) {
            return;
        }
        self.downloads_blank.set(false);
        let old = self.applied.borrow_mut().replace(p.clone());
        let scripts_changed = old.as_ref().is_none_or(|o| {
            o.injected_js != p.injected_js || o.injected_js_before != p.injected_js_before
        });
        {
            let _defer = DeferPending::enter(&self.defer_pending);
            // SAFETY: WebView2 calls on the live web view, on its thread.
            unsafe {
                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetIsScriptEnabled(p.javascript_enabled);
                    if let Ok(settings) = settings.cast::<ICoreWebView2Settings2>() {
                        let agent = p
                            .user_agent
                            .as_deref()
                            .map(str::to_owned)
                            .or_else(|| self.default_agent.borrow().clone());
                        if let Some(agent) = agent {
                            let _ = settings.SetUserAgent(&HSTRING::from(agent));
                        }
                    }
                    if let Ok(settings) = settings.cast::<ICoreWebView2Settings6>() {
                        let _ = settings.SetIsSwipeNavigationEnabled(p.back_forward_gestures);
                    }
                }
                if scripts_changed {
                    let (generation, stale) = self.scripts.borrow_mut().reset();
                    for id in stale {
                        remove_script(&webview, &id);
                    }
                    if self.scripts_active() && self.scripts.borrow().generation() == generation {
                        let scripts: Vec<String> = [
                            p.injected_js_before.as_deref().map(before_content),
                            p.injected_js.as_deref().map(after_content),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        if !scripts.is_empty() {
                            self.scripts.borrow_mut().begin(generation, scripts.len());
                            for script in scripts {
                                if !self.scripts_active()
                                    || self.scripts.borrow().generation() != generation
                                {
                                    break;
                                }
                                let me = self.me.borrow().clone();
                                let handler =
                                    AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                                        Box::new(move |result, id| {
                                            if let Some(item) = me.upgrade() {
                                                let stale = match result {
                                                    Ok(()) => item.scripts.borrow_mut().finish(
                                                        generation,
                                                        item.scripts_active(),
                                                        id,
                                                    ),
                                                    Err(_) => {
                                                        item.scripts.borrow_mut().fail(generation);
                                                        None
                                                    }
                                                };
                                                item.remove_stale_script(stale);
                                                item.flush_pending_actions();
                                            }
                                            Ok(())
                                        }),
                                    );
                                if webview
                                    .AddScriptToExecuteOnDocumentCreated(
                                        &HSTRING::from(script),
                                        &handler,
                                    )
                                    .is_err()
                                {
                                    self.scripts.borrow_mut().fail(generation);
                                }
                            }
                        }
                    }
                }
                if old.as_ref().is_none_or(|o| o.scrollable) != p.scrollable {
                    self.set_scrolls(&webview, p.scrollable);
                }
            }
            let navigate = scripts_changed || old.as_ref().is_none_or(|o| o.source != p.source);
            if navigate && self.is_active() && !self.downloads_blank.get() {
                self.pending_actions
                    .borrow_mut()
                    .push_navigation(p.source.clone());
            }
        }
        self.flush_pending_actions();
    }

    /// Loads `source` on `webview` once its document scripts are registered.
    fn navigate_source(&self, webview: &ICoreWebView2, source: &WebSource) {
        // Only the file this load opens is the page's own: none for
        // any other source.
        *self.file.borrow_mut() = source_file_scope(source);
        // So is only the scheme of the page it opens.
        *self.app_page.borrow_mut() = AppPage::shown(source, &self.page_schemes.borrow());
        // SAFETY: WebView2 calls on the live web view, on its thread.
        let result = unsafe {
            match source {
                WebSource::Uri(uri) => {
                    self.clear_html(Some(webview));
                    self.inline_html.borrow_mut().take();
                    webview.Navigate(&HSTRING::from(&**uri))
                }
                WebSource::Html {
                    html,
                    base_url: Some(base),
                } if !base.is_empty() => {
                    *self.html.borrow_mut() =
                        Some(HtmlDocument::new(base.to_string(), html.clone()));
                    self.inline_html.borrow_mut().take();
                    self.serve_html(webview, base);
                    let navigated = webview.Navigate(&HSTRING::from(&**base));
                    if navigated.is_err() {
                        self.clear_html(Some(webview));
                    }
                    navigated
                }
                WebSource::Html { html, .. } => {
                    self.clear_html(Some(webview));
                    if self.allows_webviews() {
                        *self.inline_html.borrow_mut() = Some(html.clone());
                        webview.NavigateToString(&HSTRING::from(&**html))
                    } else {
                        self.inline_html.borrow_mut().take();
                        self.navigation_refused("about:blank");
                        Ok(())
                    }
                }
                WebSource::None => {
                    self.clear_html(Some(webview));
                    self.inline_html.borrow_mut().take();
                    if self.allows_webviews() {
                        webview.Navigate(w!("about:blank"))
                    } else {
                        Ok(())
                    }
                }
            }
        };
        self.emit_navigation_result(result);
    }

    /// `scrollable`: the page's viewport scrolls, or not (the style is
    /// put in the page now and in every page loaded later).
    fn set_scrolls(&self, webview: &ICoreWebView2, enabled: bool) {
        let none = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        let (generation, stale) = self.scroll_script.borrow_mut().reset();
        if let Some(id) = stale {
            remove_script(webview, &id);
        }
        if !enabled
            && self.scripts_active()
            && self.scroll_script.borrow().generation() == generation
        {
            self.scroll_script.borrow_mut().begin(generation);
            let me = self.me.borrow().clone();
            let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |result, id| {
                    if let Some(item) = me.upgrade() {
                        let stale = match result {
                            Ok(()) => item.scroll_script.borrow_mut().finish(
                                generation,
                                item.scripts_active(),
                                id,
                            ),
                            Err(_) => {
                                item.scroll_script.borrow_mut().fail(generation);
                                None
                            }
                        };
                        item.remove_stale_script(stale);
                        item.flush_pending_actions();
                    }
                    Ok(())
                },
            ));
            // SAFETY: WebView2 call on the live web view, on its thread.
            if unsafe {
                webview.AddScriptToExecuteOnDocumentCreated(
                    &HSTRING::from(scroll_style(false)),
                    &handler,
                )
            }
            .is_err()
            {
                self.scroll_script.borrow_mut().fail(generation);
            }
        }
        if self.scripts_active() {
            // SAFETY: WebView2 call on the live web view, on its thread.
            let _ = unsafe { webview.ExecuteScript(&HSTRING::from(scroll_style(enabled)), none) };
        }
    }

    /// Answers top-level document requests for the base URL with the app's
    /// HTML (`baseUrl`), replacing any prior filter registration.
    fn serve_html(&self, webview: &ICoreWebView2, base: &str) {
        self.serve_html_with(webview, base);
    }

    fn serve_html_with<T: HtmlFilterTarget>(&self, target: &T, base: &str) {
        let filter = html_filter_uri(base);
        if self
            .html_filter
            .borrow()
            .as_ref()
            .is_some_and(|reg| reg.filter == filter)
        {
            return;
        }
        self.remove_html_filter_with(Some(target));
        let weak = self.me.borrow().clone();
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(web) = weak.upgrade().filter(|web| web.is_active()) else {
                return Ok(());
            };
            web.handle_html_request(&args);
            Ok(())
        }));
        if let Err(err) = target.add_filter(&filter) {
            log::warn!("web view: cannot intercept baseUrl document request: {err}");
            return;
        }
        match target.add_handler(&handler) {
            Ok(token) => {
                *self.html_filter.borrow_mut() = Some(HtmlFilter { filter, token });
            }
            Err(err) => {
                let _ = target.remove_filter(&filter);
                log::warn!("web view: cannot intercept baseUrl document request: {err}");
            }
        }
    }

    fn remove_html_filter(&self, webview: Option<&ICoreWebView2>) {
        self.remove_html_filter_with(webview);
    }

    fn remove_html_filter_with<T: HtmlFilterTarget>(&self, target: Option<&T>) {
        let Some(reg) = self.html_filter.borrow_mut().take() else {
            return;
        };
        if let Some(target) = target {
            let _ = target.remove_handler(reg.token);
            let _ = target.remove_filter(&reg.filter);
        }
    }

    fn clear_html(&self, webview: Option<&ICoreWebView2>) {
        self.clear_html_with(webview);
    }

    fn clear_html_with<T: HtmlFilterTarget>(&self, target: Option<&T>) {
        self.html.borrow_mut().take();
        self.remove_html_filter_with(target);
    }

    /// Answers the request with the app's HTML when it is the one for the
    /// base URL's document; whether it did.
    fn handle_html_request(&self, args: &ICoreWebView2WebResourceRequestedEventArgs) -> bool {
        // SAFETY: WebView2 calls on the event's live objects.
        let (uri, context, method, sec_fetch_dest) = unsafe {
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT(0);
            if args.ResourceContext(&mut context).is_err()
                || context != COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
            {
                return false;
            }
            let Ok(request) = args.Request() else {
                return false;
            };
            let mut uri = PWSTR::null();
            if request.Uri(&mut uri).is_err() {
                return false;
            }
            let uri = take_pwstr(uri);
            let mut method = PWSTR::null();
            let method = match request.Method(&mut method) {
                Ok(()) => take_pwstr(method),
                Err(_) => return false,
            };
            let sec_fetch_dest = request.Headers().ok().and_then(|headers| {
                let mut value = PWSTR::null();
                headers
                    .GetHeader(w!("Sec-Fetch-Dest"), &mut value)
                    .ok()
                    .map(|()| take_pwstr(value))
            });
            (uri, context, method, sec_fetch_dest)
        };
        let html =
            self.html.borrow_mut().as_mut().and_then(|doc| {
                doc.take_response(&uri, context, &method, sec_fetch_dest.as_deref())
            });
        let Some(html) = html else {
            return false;
        };
        let Some(env) = self.env.borrow().clone() else {
            return false;
        };
        // SAFETY: WebView2 calls on the live environment and event objects;
        // the response holds the HTML.
        unsafe {
            if let Ok(response) = super::web_scheme::response(
                &env,
                Some(Arc::from(html)),
                200,
                "OK",
                "Content-Type: text/html; charset=utf-8",
            ) {
                let _ = args.SetResponse(&response);
            }
        }
        true
    }

    fn on_top_level_navigation_starting(&self, url: &str, navigation_id: Option<u64>) {
        if let Some(doc) = self.html.borrow_mut().as_mut()
            && same_document(url, &doc.base)
        {
            doc.arm(navigation_id);
        }
    }

    /// `reload()`, `goBack()`, `goForward()`, `stopLoading()`,
    /// `injectJavaScript()`, `postMessage()` and `load()`.
    pub(crate) fn command(&self, command: &Command) {
        if let Command::WebViewRequest(request) = command {
            self.web_request(request);
            return;
        }
        if !self.is_active() {
            // The page is going: nothing may run on it.
            if let Command::Evaluate { request, .. } = command {
                self.evaluations.abort(*request, "the web view went away");
            }
            return;
        }
        if self.downloads_unavailable() && inert_refuses(command) {
            self.downloads_unavailable_error();
            return;
        }
        let Some(webview) = self.webview.borrow().clone() else {
            if self.failed.get() {
                if let Command::Evaluate { request, .. } = command {
                    self.evaluations
                        .abort(*request, "the web view is not available");
                }
            } else if let Command::Evaluate { request, .. } = command
                && self
                    .props
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| !p.javascript_enabled)
            {
                self.evaluations.reject_scripts_disabled(*request);
            } else {
                self.queued.borrow_mut().push(command.clone());
            }
            return;
        };
        if let Command::CancelEvaluate { request } = command {
            if self
                .pending_actions
                .borrow_mut()
                .cancel_evaluation(*request)
            {
                return;
            }
            self.evaluations.cancel(*request);
            return;
        }
        if self.should_defer_actions() {
            if let Command::Evaluate { request, .. } = command
                && !self
                    .applied
                    .borrow()
                    .as_ref()
                    .is_none_or(|p| p.javascript_enabled)
            {
                self.evaluations.reject_scripts_disabled(*request);
            } else {
                self.pending_actions
                    .borrow_mut()
                    .push_command(command.clone());
            }
            return;
        }
        self.execute_command(&webview, command);
    }

    /// Runs `command` directly on `webview` once document scripts are ready.
    fn execute_command(&self, webview: &ICoreWebView2, command: &Command) {
        if !self.is_active() {
            if let Command::Evaluate { request, .. } = command {
                self.evaluations.abort(*request, "the web view went away");
            }
            return;
        }
        if self.downloads_unavailable() && inert_refuses(command) {
            self.downloads_unavailable_error();
            return;
        }
        match command {
            Command::Evaluate { request, script } => {
                let scripts = self
                    .applied
                    .borrow()
                    .as_ref()
                    .is_none_or(|p| p.javascript_enabled);
                self.evaluations.start(*request, script, scripts);
                return;
            }
            Command::CancelEvaluate { request } => {
                self.evaluations.cancel(*request);
                return;
            }
            Command::SendInput(input) => {
                self.send_input(webview, input);
                return;
            }
            Command::Load(load) => {
                self.emit_navigation_result(self.load(webview, load));
                return;
            }
            _ => {}
        }
        let none = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        // SAFETY: WebView2 calls on the live web view, on its thread.
        let _ = unsafe {
            match command {
                Command::Reload => webview.Reload(),
                Command::GoBack => webview.GoBack(),
                Command::GoForward => webview.GoForward(),
                Command::StopLoading => {
                    if let Some(doc) = self.html.borrow_mut().as_mut() {
                        doc.disarm();
                    }
                    webview.Stop()
                }
                Command::InjectJavaScript(js) => webview.ExecuteScript(&HSTRING::from(js), none),
                Command::PostMessage(data) => {
                    webview.ExecuteScript(&HSTRING::from(post_message(data)), none)
                }
                _ => Ok(()),
            }
        };
    }

    /// Emits `EventKind::Error` with `err.message()` when a WebView2
    /// navigation (`apply` or `Command::Load`) fails.
    fn emit_navigation_result(&self, result: windows::core::Result<()>) {
        if let Err(err) = result {
            let message = err.message();
            self.emitter.emit(EventKind::Error, || error(message));
        }
    }

    /// Switches the active document source state to `src` while running
    /// `navigate`, restoring the prior state if `navigate` fails before the
    /// view starts closing.
    fn navigate_uri(
        &self,
        src: &str,
        navigate: impl FnOnce() -> windows::core::Result<()>,
    ) -> windows::core::Result<()> {
        let prev_html = self.html.borrow_mut().take();
        let prev_inline_html = self.inline_html.borrow_mut().take();
        // Only the file this load opens is the page's own: none for any other
        // source.
        let prev_file = self.file.replace(file_read_scope(src));
        let prev_page = self
            .app_page
            .replace(AppPage::opened(src, &self.page_schemes.borrow()));
        let result = navigate();
        if result.is_err() && !self.closed.get() && !self.closing.get() {
            *self.html.borrow_mut() = prev_html;
            *self.inline_html.borrow_mut() = prev_inline_html;
            *self.file.borrow_mut() = prev_file;
            *self.app_page.borrow_mut() = prev_page;
        } else {
            let webview = self.webview.borrow().clone();
            self.remove_html_filter(webview.as_ref());
        }
        result
    }

    /// `load()`: a navigation whose own request carries the app's headers
    /// (WebView2 adds none of them to the page's subresources or later
    /// navigations). Runtimes before `ICoreWebView2_2` cannot: an error.
    fn load(&self, webview: &ICoreWebView2, load: &nsh_core::WebLoad) -> windows::core::Result<()> {
        let env = self.env.borrow().clone();
        let (Some(env2), Ok(webview2)) = (
            env.and_then(|e| e.cast::<ICoreWebView2Environment2>().ok()),
            webview.cast::<ICoreWebView2_2>(),
        ) else {
            self.emitter.emit(EventKind::Error, || {
                error("this WebView2 runtime cannot send request headers".into())
            });
            return Ok(());
        };
        // `Name: value` lines; `WebLoad` has no CR or LF in them.
        let headers: String = load
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        // SAFETY: WebView2 call on the live environment, on its thread.
        let request = unsafe {
            env2.CreateWebResourceRequest(
                &HSTRING::from(load.src.as_str()),
                w!("GET"),
                None::<&windows::Win32::System::Com::IStream>,
                &HSTRING::from(headers),
            )?
        };
        self.navigate_uri(&load.src, || {
            // SAFETY: WebView2 call on the live web view, on its thread.
            unsafe { webview2.NavigateWithWebResourceRequest(&request) }
        })
    }

    /// The view's background behind the page: an opaque one fills it, any
    /// other leaves the page transparent so the content below shows through
    /// where the page paints nothing (as on macOS, #116).
    fn paint_background(&self) {
        if self.closed.get() || self.closing.get() {
            return;
        }
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        let color = default_background(self.background.get());
        // SAFETY: a WebView2 call on the live controller.
        unsafe {
            if let Ok(c) = controller.cast::<ICoreWebView2Controller2>() {
                let _ = c.SetDefaultBackgroundColor(color);
            }
        }
    }

    /// Updates the cached view background and returns the new WebView2 default
    /// background color when it changed and the view is still open.
    fn update_background(&self, color: Color) -> Option<COREWEBVIEW2_COLOR> {
        if self.closed.get() || self.closing.get() {
            return None;
        }
        let prev = self.background.replace(color);
        let prev_bg = default_background(prev);
        let next_bg = default_background(color);
        ((prev_bg.A, prev_bg.R, prev_bg.G, prev_bg.B)
            != (next_bg.A, next_bg.R, next_bg.G, next_bg.B))
            .then_some(next_bg)
    }

    /// Applies a `ViewStyle.background_color` change to WebView2's default
    /// background when the controller is live.
    pub(crate) fn set_background(&self, color: Color) {
        if self.update_background(color).is_some() {
            self.paint_background();
        }
    }

    /// Keeps WebView2's `prefers-color-scheme` (and `Sec-CH-Prefers-Color-Scheme`,
    /// scrollbars and menus) in step with the surface's color scheme (`ICoreWebView2_13`;
    /// older runtimes keep following the system).
    pub(crate) fn apply_color_scheme(&self) {
        if self.closed.get() || self.closing.get() {
            return;
        }
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        let Some(webview) = self.webview.borrow().clone() else {
            return;
        };
        let scheme = preferred_color_scheme(crate::system::dark(&surface));
        if let Ok(v13) = webview.cast::<ICoreWebView2_13>() {
            // SAFETY: WebView2 calls on the live core, on its thread.
            unsafe {
                if let Ok(profile) = v13.Profile() {
                    let _ = profile.SetPreferredColorScheme(scheme);
                }
            }
        }
    }

    /// Whether this web view is currently hosted inside `hwnd`.
    pub(crate) fn is_hosted_in(&self, hwnd: HWND) -> bool {
        self.host.get().is_some_and(|(_, h)| h == hwnd)
    }

    /// Tells WebView2 that its host window moved on screen so popups
    /// (`<select>`, autofill, IME candidate windows) follow the new position.
    pub(crate) fn parent_moved(&self) {
        if let Some(hwnd) = self.hwnd() {
            self.notify_parent_window_position_changed(hwnd);
        }
    }

    /// Tells WebView2 that its host window `hwnd` moved on screen so pop-ups
    /// (select menus, tooltips) and IME candidates follow the window.
    pub(crate) fn notify_parent_window_position_changed(&self, hwnd: HWND) {
        if self.closed.get() || self.closing.get() || self.hwnd() != Some(hwnd) {
            return;
        }
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        // SAFETY: WebView2 call on the live controller, on its thread, with no
        // borrows held across the COM boundary.
        let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
    }

    /// Refreshes the rasterization scale after a host DPI change even when
    /// client-relative physical bounds remain unchanged.
    pub(crate) fn dpi_changed(&self) {
        self.place();
    }

    /// Gives the controller the bounds, visibility and scale of where the
    /// last frame put the page.
    fn place(&self) {
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        let bounds = self.at.get().map(|p| p.bounds());
        let before = self.bounds.replace(bounds);
        let prev_raster = self.raster.get();
        let scale = if bounds.is_some() {
            self.scale()
        } else {
            prev_raster
        };
        let update = plan_place(before, bounds, prev_raster, scale);
        if update.is_noop() {
            return;
        }
        if let Some(scale) = update.set_scale {
            self.raster.set(scale);
        }
        // SAFETY: WebView2 calls on the live controller, on its thread.
        unsafe {
            if let Some(scale) = update.set_scale
                && let Ok(c) = controller.cast::<ICoreWebView2Controller3>()
            {
                let _ = c.SetRasterizationScale(scale as f64);
            }
            if let Some(b) = update.set_bounds {
                let _ = controller.SetBounds(b);
            }
            if let Some(visible) = update.set_visible {
                let _ = controller.SetIsVisible(visible);
            }
            if update.notify_position {
                // Pop-ups (select menus, tooltips) follow the page.
                let _ = controller.NotifyParentWindowPositionChanged();
            }
        }
        if update.release_focus {
            self.pending_focus.set(None);
            if self.focused.get() {
                // A hidden page keeps no keyboard focus.
                self.focus_window();
                if self.is_active()
                    && let Some(surface) = self.surface.upgrade()
                    && let Some(view) = self.view(&surface)
                {
                    crate::keyboard::blur(&surface, &view);
                }
            }
        } else if update.set_bounds.is_some() {
            self.apply_pending_focus();
        }
    }

    /// Its view was deleted: it closes once the view is not drawn anymore
    /// (now, unless a removal animation keeps it on screen).
    pub(crate) fn retire(&self) {
        self.retired.set(true);
        self.abort_pending_actions("the web view went away");
        self.pending_focus.set(None);
        if let Some(surface) = self.surface.upgrade()
            && let Some(view) = self.view(&surface)
        {
            let _ = crate::keyboard::take_focused_hosted(&surface, &view);
        }
        if self.at.get().is_none() {
            self.close();
        }
    }

    /// The page closes after its view went away. Held offers are discarded
    /// (nothing was written) and reported to the core. A running transfer is
    /// handed to its [`DownloadWatch`], which outlives this page: only a
    /// state WebView2 will not resume by itself answers the core, never the
    /// controller going or this page's end. The controller stays open
    /// (hidden, with its visual gone) only while a watch still needs the
    /// events that prove a stop.
    pub(crate) fn close(&self) {
        if self.closed.get() || self.closing.replace(true) {
            return;
        }
        self.bridge_pending.set(false);
        self.abort_pending_actions("the web view went away");
        self.rebind_retry.set((HWND::default(), 0));
        let webview = self.webview.borrow().clone();
        self.clear_scripts(webview.as_ref());
        let pending = std::mem::take(&mut *self.downloads.borrow_mut());
        for held in pending.values() {
            if let Err(error) = held.cancel() {
                // The event stays held, so nothing starts; its writer is
                // still none, and the end below says so.
                log::warn!(
                    "web view: cannot release a held download: {}",
                    error.message()
                );
            }
        }
        for (id, held) in &pending {
            self.report_end_via(&held.control, id, teardown_outcome());
        }
        // The watches keep themselves (and their operations) alive in the
        // thread's registry; the page going does not end them.
        let watches: Vec<Rc<DownloadWatch>> =
            self.active_downloads.borrow().values().cloned().collect();
        self.stop_downloads(watches);
        self.finish_close();
    }

    /// Closes the page now (the app is stopping, or the last reference goes
    /// away): same rule, only a state WebView2 will not resume by itself
    /// answers a download, and a watch still running keeps its own terminal
    /// report alive through the engine control after this page is gone.
    pub(crate) fn shutdown(&self) {
        if self.closed.get() || self.closing.replace(true) {
            return;
        }
        self.bridge_pending.set(false);
        self.abort_pending_actions("the web view went away");
        self.rebind_retry.set((HWND::default(), 0));
        let webview = self.webview.borrow().clone();
        self.clear_scripts(webview.as_ref());
        let pending = std::mem::take(&mut *self.downloads.borrow_mut());
        for held in pending.values() {
            if let Err(error) = held.cancel() {
                // The event stays held, so nothing starts; its writer is
                // still none, and the end below says so.
                log::warn!(
                    "web view: cannot release a held download: {}",
                    error.message()
                );
            }
        }
        for (id, held) in &pending {
            self.report_end_via(&held.control, id, teardown_outcome());
        }
        let active = std::mem::take(&mut *self.active_downloads.borrow_mut());
        let watches: Vec<Rc<DownloadWatch>> = active.into_values().collect();
        self.stop_downloads(watches);
        self.finish_close();
    }

    /// Stops the transfers of a page that is going: an interrupted one
    /// WebView2 may resume by itself is cancelled, and the controller whose
    /// state changes prove the stops stays open until the last watch that
    /// still needs it has settled. No visual or page is kept.
    fn stop_downloads(&self, watches: Vec<Rc<DownloadWatch>>) {
        for watch in &watches {
            watch.closing.set(true);
        }
        self.hold_controller(&watches);
        for watch in watches {
            if watch.terminal.get() {
                continue;
            }
            if let Some(state) = watch.stopped() {
                watch.settle(state);
            } else if !watch.cancel() {
                // Its stop is unconfirmed: the core keeps the staging
                // directory, and the watch (with the controller) stays until
                // WebView2 reports one.
                log::warn!("web view: a download may still write after its page goes");
            }
        }
    }

    /// Hands the controller to the watches that still need its events: the
    /// last of them closes it. Only that native object is kept: the page is
    /// hidden and detached from the window's visual tree, so no UI or
    /// surface outlives the page.
    fn hold_controller(&self, watches: &[Rc<DownloadWatch>]) {
        if !watches.iter().any(|watch| !watch.terminal.get()) {
            return;
        }
        let Some(controller) = self.controller.borrow_mut().take() else {
            return;
        };
        // SAFETY: WebView2 calls on the live controller: hidden, so a page
        // kept for its download events draws nothing.
        let _ = unsafe { controller.SetIsVisible(false) };
        let composition = self.composition.borrow_mut().take();
        if let Some(composition) = composition {
            // SAFETY: a WebView2 call on the live composition controller: the
            // page leaves the visual tree the window no longer composes (a
            // null target disconnects it).
            if let Err(error) = unsafe { composition.SetRootVisualTarget(None::<&IUnknown>) } {
                log::warn!("web view: cannot detach a closing page's visual: {error}");
            }
        }
        let hold = Rc::new(ControllerHold { controller });
        let mut kept = 0;
        for watch in watches {
            if !watch.terminal.get() {
                *watch.hold.borrow_mut() = Some(hold.clone());
                kept += 1;
            }
        }
        log::debug!("web view: its controller stays open until {kept} download(s) stop");
    }

    /// Releases the page: its queues, web view, composition and controller
    /// (unless a running download still needs the controller's events), and
    /// its visuals.
    fn finish_close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.bridge_pending.set(false);
        self.abort_pending_actions("the web view went away");
        self.evaluations.dispose();
        self.active_downloads.borrow_mut().clear();
        self.downloads.borrow_mut().clear();
        self.pending_focus.set(None);
        if let Some(surface) = self.surface.upgrade()
            && let Some(view) = self.view(&surface)
        {
            let _ = crate::keyboard::take_focused_hosted(&surface, &view);
        }
        if self.focused.get() {
            self.focus_window();
        }
        self.focused.set(false);
        self.hovered.set(false);
        self.cursor.set(0);
        // Its requests under way are cancelled with the page.
        self.html.borrow_mut().take();
        self.inline_html.borrow_mut().take();
        self.schemes.borrow_mut().take();
        self.file.borrow_mut().take();
        self.app_page.take();
        {
            let webview = self.webview.borrow_mut().take();
            self.remove_html_filter(webview.as_ref());
            self.clear_scripts(webview.as_ref());
        }
        self.queued.borrow_mut().clear();
        self.composition.borrow_mut().take();
        let controller = self.controller.borrow_mut().take();
        if let Some(controller) = controller {
            // SAFETY: closes the live controller; it is not used afterwards
            // (a watch that needs its events holds it already).
            let _ = unsafe { controller.Close() };
        }
        // Its visuals leave the composition (gone with the last web view).
        self.portal.borrow_mut().take();
        if let Some(surface) = self.surface.upgrade() {
            surface.note_host_closed();
        }
        self.invalidate();
    }

    /// Pixels per point of the window it is in.
    fn scale(&self) -> f32 {
        match self.host.get() {
            Some((window, hwnd)) if window != ROOT_ID => crate::window::dpi(hwnd) as f32 / 96.0,
            _ => self.surface.upgrade().map_or(1.0, |s| s.scale()),
        }
    }

    /// A touch or pen contact through `SendPointerInput`, with the
    /// system's data of pointer `id` moved to `point` (the page's pixels).
    /// False when the system has no data for it (synthesized input).
    fn send_pointer(&self, event: &ItemPointer, point: POINT) -> bool {
        let (Some(composition), Some(env), Some(hwnd)) = (
            self.composition.borrow().clone(),
            self.env.borrow().clone(),
            self.hwnd(),
        ) else {
            return false;
        };
        let Some(id) = event.pointer.checked_sub(2) else {
            return false;
        };
        let Ok(env) = env.cast::<ICoreWebView2Environment3>() else {
            return false;
        };
        let kind = match event.kind {
            PointerKind::Down => 0x0246,
            PointerKind::Move => 0x0245,
            PointerKind::Up | PointerKind::Cancel => 0x0247,
            PointerKind::Leave => 0x024A,
        };
        // SAFETY: plain pointer queries into locals, then WebView2 calls on
        // live objects of this thread.
        unsafe {
            let mut info = POINTER_INFO::default();
            if GetPointerInfo(id, &mut info).is_err() {
                return false;
            }
            let Ok(p) = env.CreateCoreWebView2PointerInfo() else {
                return false;
            };
            let mut client = info.ptPixelLocation;
            let _ = ScreenToClient(hwnd, &mut client);
            // From where the contact is in the window to where nsh put it
            // on the page.
            let (dx, dy) = (point.x - client.x, point.y - client.y);
            let mut device = RECT::default();
            let mut display = RECT::default();
            let _ = GetPointerDeviceRects(info.sourceDevice, &mut device, &mut display);
            // Himetric units per pixel.
            let ratio = |d: i32, s: i32| if s != 0 { d as f32 / s as f32 } else { 1.0 };
            let (hx, hy) = (
                ratio(device.right - device.left, display.right - display.left),
                ratio(device.bottom - device.top, display.bottom - display.top),
            );
            let moved = |q: POINT| POINT {
                x: q.x + dx,
                y: q.y + dy,
            };
            let moved_himetric = |q: POINT| POINT {
                x: q.x + (dx as f32 * hx) as i32,
                y: q.y + (dy as f32 * hy) as i32,
            };
            let _ = p.SetPointerKind(info.pointerType.0 as u32);
            let _ = p.SetPointerId(info.pointerId);
            let _ = p.SetFrameId(info.frameId);
            let _ = p.SetPointerFlags(info.pointerFlags.0);
            let _ = p.SetPointerDeviceRect(device);
            let _ = p.SetDisplayRect(display);
            let _ = p.SetPixelLocation(point);
            let _ = p.SetHimetricLocation(moved_himetric(info.ptHimetricLocation));
            let _ = p.SetPixelLocationRaw(moved(info.ptPixelLocationRaw));
            let _ = p.SetHimetricLocationRaw(moved_himetric(info.ptHimetricLocationRaw));
            let _ = p.SetTime(info.dwTime);
            let _ = p.SetHistoryCount(info.historyCount);
            let _ = p.SetInputData(info.InputData);
            let _ = p.SetKeyStates(info.dwKeyStates);
            let _ = p.SetPerformanceCount(info.PerformanceCount);
            let _ = p.SetButtonChangeKind(info.ButtonChangeType.0);
            if event.touch {
                let mut touch = POINTER_TOUCH_INFO::default();
                if GetPointerTouchInfo(id, &mut touch).is_ok() {
                    let shift = |r: RECT| RECT {
                        left: r.left + dx,
                        top: r.top + dy,
                        right: r.right + dx,
                        bottom: r.bottom + dy,
                    };
                    let _ = p.SetTouchFlags(touch.touchFlags);
                    let _ = p.SetTouchMask(touch.touchMask);
                    let _ = p.SetTouchContact(shift(touch.rcContact));
                    let _ = p.SetTouchContactRaw(shift(touch.rcContactRaw));
                    let _ = p.SetTouchOrientation(touch.orientation);
                    let _ = p.SetTouchPressure(touch.pressure);
                }
            } else {
                let mut pen = POINTER_PEN_INFO::default();
                if GetPointerPenInfo(id, &mut pen).is_ok() {
                    let _ = p.SetPenFlags(pen.penFlags);
                    let _ = p.SetPenMask(pen.penMask);
                    let _ = p.SetPenPressure(pen.pressure);
                    let _ = p.SetPenRotation(pen.rotation);
                    let _ = p.SetPenTiltX(pen.tiltX);
                    let _ = p.SetPenTiltY(pen.tiltY);
                }
            }
            composition
                .SendPointerInput(COREWEBVIEW2_POINTER_EVENT_KIND(kind), &p)
                .is_ok()
        }
    }

    /// `sendInput()`: a click as the user's mouse gives it, keys and text
    /// through the browser's own key path ([`super::web_input`]).
    fn send_input(&self, webview: &ICoreWebView2, input: &nsh_core::WebInput) {
        use super::web_input::{KeyEvent, named, typing};
        let keys = |events: Vec<KeyEvent>| {
            for event in events {
                for kind in ["keyDown", "keyUp"] {
                    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                        |result, _| {
                            if let Err(err) = result {
                                log::debug!("web view: input not sent: {err}");
                            }
                            Ok(())
                        },
                    ));
                    // SAFETY: a WebView2 call on the live web view, on its
                    // thread; the protocol handles its messages in order.
                    let _ = unsafe {
                        webview.CallDevToolsProtocolMethod(
                            w!("Input.dispatchKeyEvent"),
                            &HSTRING::from(event.params(kind)),
                            &done,
                        )
                    };
                }
            }
        };
        match input {
            nsh_core::WebInput::Click { x, y } => {
                let Some(composition) = self.composition.borrow().clone() else {
                    return;
                };
                // CSS pixels are points at the page's zoom, in the window's
                // pixels.
                let mut zoom = 1.0f64;
                let controller = self.controller.borrow().clone();
                if let Some(controller) = controller {
                    // SAFETY: a WebView2 call on the live controller.
                    let _ = unsafe { controller.ZoomFactor(&mut zoom) };
                }
                let s = f64::from(self.scale()) * zoom;
                let point = POINT {
                    x: (f64::from(x.0) * s).round() as i32,
                    y: (f64::from(y.0) * s).round() as i32,
                };
                // A click gives the page the keyboard focus, as the user's.
                if !self.focused.get() {
                    self.take_focus();
                }
                for (kind, keys) in [
                    (COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE, 0),
                    (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN, 0x1),
                    (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP, 0),
                ] {
                    // SAFETY: a WebView2 call on the live controller.
                    let sent = unsafe {
                        composition.SendMouseInput(
                            kind,
                            COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(keys),
                            0,
                            point,
                        )
                    };
                    if let Err(err) = sent {
                        log::debug!("web view: input not sent: {err}");
                    }
                }
            }
            nsh_core::WebInput::Text(text) => {
                if !self.focused.get() {
                    self.take_focus();
                }
                keys(text.chars().map(typing).collect());
            }
            nsh_core::WebInput::Key(key) => {
                if !self.focused.get() {
                    self.take_focus();
                }
                keys(named(*key).into_iter().collect());
            }
            _ => {}
        }
    }

    /// Sends a mouse event to the page.
    fn send_mouse(
        &self,
        kind: COREWEBVIEW2_MOUSE_EVENT_KIND,
        data: u32,
        point: POINT,
        m: Modifiers,
    ) {
        let Some(composition) = self.composition.borrow().clone() else {
            return;
        };
        // MK_LBUTTON, MK_RBUTTON, MK_MBUTTON, MK_XBUTTON1 and MK_XBUTTON2 by
        // button; MK_SHIFT and MK_CONTROL.
        const BUTTON_KEYS: [i32; 5] = [0x1, 0x2, 0x10, 0x20, 0x40];
        let held = self.buttons.get();
        let mut keys = (0..5)
            .filter(|b| held & (1 << b) != 0)
            .fold(0, |k, b| k | BUTTON_KEYS[b]);
        if m.shift {
            keys |= 0x4;
        }
        if m.ctrl {
            keys |= 0x8;
        }
        // SAFETY: a WebView2 call on the live controller, on its thread.
        let sent = unsafe {
            composition.SendMouseInput(
                kind,
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(keys),
                data,
                point,
            )
        };
        if let Err(err) = sent {
            log::debug!("web view: input not sent: {err}");
        }
    }
}

impl Drop for WebItem {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// WebView2 controller updates needed to reconcile cached bounds and
/// rasterization scale with the latest placement.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PlaceUpdate {
    /// New rasterization scale for `SetRasterizationScale`, if changed.
    set_scale: Option<f32>,
    /// New bounds for `SetBounds`, if bounds changed while visible.
    set_bounds: Option<RECT>,
    /// New visibility for `SetIsVisible`, if shown/hidden state changed.
    set_visible: Option<bool>,
    /// Whether to call `NotifyParentWindowPositionChanged` after updating bounds.
    notify_position: bool,
    /// Whether the page just hid and should return keyboard focus to its window.
    release_focus: bool,
}

impl PlaceUpdate {
    fn is_noop(&self) -> bool {
        self.set_scale.is_none()
            && self.set_bounds.is_none()
            && self.set_visible.is_none()
            && !self.notify_position
            && !self.release_focus
    }
}

/// Computes which controller updates [`WebItem::place`] must apply.
///
/// When `bounds` is `Some` and equals `before`, a DPI change that leaves the
/// device-pixel rectangle unchanged still updates `RasterizationScale` without
/// re-applying bounds or visibility.
fn plan_place(
    before: Option<RECT>,
    bounds: Option<RECT>,
    prev_raster: f32,
    scale: f32,
) -> PlaceUpdate {
    match bounds {
        Some(b) => {
            let set_scale = (prev_raster != scale).then_some(scale);
            if before == Some(b) {
                PlaceUpdate {
                    set_scale,
                    set_bounds: None,
                    set_visible: None,
                    notify_position: false,
                    release_focus: false,
                }
            } else {
                PlaceUpdate {
                    set_scale,
                    set_bounds: Some(b),
                    set_visible: before.is_none().then_some(true),
                    notify_position: before.is_some(),
                    release_focus: false,
                }
            }
        }
        None => {
            let hiding = before.is_some();
            PlaceUpdate {
                set_scale: None,
                set_bounds: None,
                set_visible: hiding.then_some(false),
                notify_position: false,
                release_focus: hiding,
            }
        }
    }
}

/// The mouse event of `button` going down (with its click count) or up.
fn button_event(button: u8, down: bool, clicks: u32) -> (COREWEBVIEW2_MOUSE_EVENT_KIND, u32) {
    // Windows sends a double click as the second press of a pair.
    let double = down && clicks >= 2 && clicks.is_multiple_of(2);
    let kind = match (button, down, double) {
        (0, true, false) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN,
        (0, true, true) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK,
        (0, false, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
        (1, true, false) => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN,
        (1, true, true) => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOUBLE_CLICK,
        (1, false, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP,
        (2, true, false) => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
        (2, true, true) => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOUBLE_CLICK,
        (2, false, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP,
        (_, true, false) => COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOWN,
        (_, true, true) => COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOUBLE_CLICK,
        (_, false, _) => COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_UP,
    };
    // XBUTTON1 is the back button (3), XBUTTON2 the forward one (4).
    let data = match button {
        3 => 1,
        4 => 2,
        _ => 0,
    };
    (kind, data)
}

/// The wheel delta (120 a notch) of a scroll by `points` when one notch
/// scrolls `steps_per_notch` steps of 16 points.
fn wheel_delta(points: f32, steps_per_notch: f32) -> i32 {
    (points / (steps_per_notch * 16.0) * 120.0).round() as i32
}

/// The vertical and horizontal WebView2 mouse wheel events for `event`.
fn wheel_messages(event: &WheelEvent) -> [(COREWEBVIEW2_MOUSE_EVENT_KIND, Option<i32>); 2] {
    // Positive deltas scroll up and right, as `WM_MOUSEWHEEL` and
    // `WM_MOUSEHWHEEL`.
    [
        (
            COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
            (event.dy != 0.0).then(|| wheel_delta(-event.dy, crate::window::lines_per_notch())),
        ),
        (
            COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
            (event.dx != 0.0).then(|| wheel_delta(event.dx, crate::window::chars_per_notch())),
        ),
    ]
}

impl Hosted for WebItem {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        if !self.failed.get() {
            return;
        }
        draw_placeholder(cx, size, "WebView is not available on this system");
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        // The page takes the pointer where nothing of nsh's covers it.
        self.composed() && x >= 0.0 && y >= 0.0 && x < size.0 && y < size.1
    }

    fn composed(&self) -> bool {
        // Before it is bound too: the first frame that reaches it binds it
        // ([`Hosted::compose_at`]).
        !self.failed.get() && !self.closed.get() && !self.closing.get()
    }

    fn wants_clips(&self) -> bool {
        true
    }

    fn visual(&self) -> Option<IDCompositionVisual2> {
        self.portal.borrow().as_ref().map(|p| p.visual().clone())
    }

    fn compose_at_in(
        &self,
        owner: HWND,
        at: Option<&Placement>,
        clips: &[crate::compose::RoundedClip],
    ) -> bool {
        // Ignore a late `compose_at_in(old_owner, None)` after another window
        // has already adopted this web view.
        if at.is_none() && self.host.get().is_some_and(|(_, h)| h != owner) {
            return false;
        }
        if at.is_some() {
            let Some(surface) = self.surface.upgrade() else {
                return false;
            };
            let Some(view) = self.view(&surface).filter(NshView::attached) else {
                return false;
            };
            if crate::app_window::hwnd_showing(&surface, &view) != owner {
                return false;
            }
            match self.host.get() {
                None => {
                    // Drawn in a window: its page goes there, and the window
                    // draws again with it in its composition.
                    if let Some(item) = super::web_item(&surface, self.id) {
                        if self.props.borrow().is_some() {
                            item.start(&surface);
                        } else {
                            self.bind(&surface);
                        }
                    } else {
                        self.bind(&surface);
                    }
                    self.invalidate();
                }
                Some((_, current)) if current != owner => {
                    if self.rebind(&surface, owner) {
                        self.invalidate();
                    } else {
                        return false;
                    }
                }
                Some(_) => {
                    // Placement succeeded in the current host window: clear any
                    // exhausted retry budget accumulated for another window so
                    // a later move back to that window gets fresh attempts.
                    self.rebind_retry.set((HWND::default(), 0));
                }
            }
            if self.host.get().is_none_or(|(_, h)| h != owner) {
                return false;
            }
        }
        self.at.set(at.copied());
        if at.is_none()
            && self.pending_focus.take().is_some()
            && self.is_active()
            && let Some(surface) = self.surface.upgrade()
            && let Some(view) = self.view(&surface)
        {
            crate::keyboard::blur(&surface, &view);
        }
        if let Some(portal) = &*self.portal.borrow() {
            match at {
                Some(p) => portal.place(p, clips),
                None => portal.hidden(),
            }
        }
        self.place();
        if at.is_none() && self.retired.get() {
            // The view still holds this item during the call: its reference
            // lets the page close once no download writer is unaccounted for.
            match self.me.borrow().upgrade() {
                Some(item) => item.close(),
                None => self.shutdown(),
            }
        }
        at.is_some() && self.host.get().is_some_and(|(_, h)| h == owner)
    }

    fn compose_at(&self, at: Option<&Placement>, clips: &[crate::compose::RoundedClip]) {
        let owner = self
            .surface
            .upgrade()
            .and_then(|s| {
                self.view(&s)
                    .map(|v| crate::app_window::hwnd_showing(&s, &v))
            })
            .or_else(|| self.hwnd())
            .unwrap_or_default();
        let _ = self.compose_at_in(owner, at, clips);
    }

    fn raw(&self) -> bool {
        self.composed()
    }

    fn pointer(&self, event: &ItemPointer) -> bool {
        let s = self.scale();
        let point = POINT {
            x: (event.x * s).round() as i32,
            y: (event.y * s).round() as i32,
        };
        if (event.touch || event.pen) && self.send_pointer(event, point) {
            if event.kind == PointerKind::Down && !self.focused.get() {
                self.take_focus();
            }
            return true;
        }
        // Synthesized contacts (and pens without data) come as the left
        // button.
        let button = if event.touch || event.pen {
            0
        } else {
            event.button
        };
        let bit = 1u8 << button.min(7);
        match event.kind {
            PointerKind::Down => {
                if let Some(way) = history_button(button)
                    && self.handle_history(way)
                {
                    return true;
                }
                let (kind, data) = button_event(button, true, event.clicks);
                self.buttons.set(self.buttons.get() | bit);
                self.send_mouse(kind, data, point, event.modifiers);
                if !self.focused.get() {
                    self.take_focus();
                }
            }
            PointerKind::Up => {
                if history_button(button).is_some() && self.buttons.get() & bit == 0 {
                    return true;
                }
                let (kind, data) = button_event(button, false, 1);
                self.buttons.set(self.buttons.get() & !bit);
                self.send_mouse(kind, data, point, event.modifiers);
            }
            PointerKind::Move => {
                self.hovered.set(true);
                self.send_mouse(
                    COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
                    0,
                    point,
                    event.modifiers,
                );
            }
            PointerKind::Cancel | PointerKind::Leave => {
                self.hovered.set(false);
                self.buttons.set(0);
                self.send_mouse(
                    COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
                    0,
                    point,
                    event.modifiers,
                );
            }
        }
        true
    }

    fn wheel(&self, x: f32, y: f32, event: &WheelEvent) -> bool {
        if !self.applied.borrow().as_ref().is_none_or(|p| p.scrollable) {
            // The scroll views around it scroll instead.
            return false;
        }
        let s = self.scale();
        let point = POINT {
            x: (x * s).round() as i32,
            y: (y * s).round() as i32,
        };
        for (kind, delta) in wheel_messages(event) {
            if let Some(delta) = delta {
                self.send_mouse(kind, delta as u32, point, event.modifiers);
            }
        }
        true
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<crate::input::Cursor> {
        let c = self.cursor.get();
        (c != 0 && self.composed()).then_some(crate::input::Cursor::Native(c))
    }

    fn focus(&self, direction: FocusDirection) -> bool {
        if !self.is_active() {
            return false;
        }
        if self.controller.borrow().is_none() {
            if !self.failed.get() {
                self.pending_focus.set(Some(direction));
            }
            return false;
        }
        self.move_focus(direction)
    }

    fn blur(&self) {
        self.pending_focus.set(None);
        if self.focused.get() {
            self.focus_window();
        }
    }
}

/// Maps NSH's focus direction to WebView2's `MoveFocus` reason.
fn move_focus_reason(direction: FocusDirection) -> COREWEBVIEW2_MOVE_FOCUS_REASON {
    match direction {
        FocusDirection::Forward => COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT,
        FocusDirection::Backward => COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
        _ => COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    }
}

impl WebItem {
    /// Moves WebView2 keyboard focus into an active page in `direction`.
    fn move_focus(&self, direction: FocusDirection) -> bool {
        if !self.is_active() {
            return false;
        }
        let controller = self.controller.borrow().clone();
        let Some(controller) = controller else {
            return false;
        };
        self.pending_focus.set(None);
        // SAFETY: a WebView2 call on the live controller.
        unsafe { controller.MoveFocus(move_focus_reason(direction)) }.is_ok()
    }

    /// Completes a deferred `Hosted::focus` once the controller is ready and
    /// visible, if this view still owns its window's NSH keyboard focus.
    fn apply_pending_focus(&self) {
        let Some(direction) = self.pending_focus.get() else {
            return;
        };
        if !self.is_active() || self.at.get().is_none() || self.controller.borrow().is_none() {
            return;
        }
        let Some(surface) = self.surface.upgrade() else {
            self.pending_focus.set(None);
            return;
        };
        let Some(view) = self.view(&surface) else {
            self.pending_focus.set(None);
            return;
        };
        let window = crate::app_window::window_of(&surface, &view);
        if crate::system::dialog_shown_in(&surface, window)
            || crate::keyboard::focused_in(&surface, window).as_ref() != Some(&view)
        {
            self.pending_focus.set(None);
            return;
        }
        let _ = self.move_focus(direction);
    }

    /// Gives the page the keyboard focus (a click on it).
    fn take_focus(&self) {
        let _ = self.move_focus(FocusDirection::Programmatic);
    }
}

/// Whether a top-level navigation to `url` is allowed: a local file in the
/// folder of the `file://` page the app itself loaded there (`folder`, which
/// the `webview` grant, made of web hosts, can't name), the app's own
/// `NavigateToString` document (`inline_html`), or what the app's `webview`
/// capability (`access`, `None` when unknown), `allowOrigin` (`origin`), and
/// `allowNavigation` (`hosts`, which only narrows `http(s)` URLs) allow.
/// Never a file outside `folder`.
fn navigation_allowed(
    access: Option<&nsh_engine::Access>,
    origin: Option<&WebOrigin>,
    hosts: Option<&WebHosts>,
    folder: Option<&[u8]>,
    inline_html: Option<&str>,
    url: &str,
) -> bool {
    if is_file_url(url) {
        return access.is_none_or(nsh_engine::Access::allows_webviews)
            && folder
                .is_some_and(|dir| local_file_path(url).is_some_and(|path| path.starts_with(dir)));
    }
    if hosts.is_some_and(|h| !h.allows(url)) {
        return false;
    }
    let Some(access) = access else {
        return true;
    };
    if let Some(html) = inline_html
        && access.allows_webviews()
        && matches_inline_html(url, html)
    {
        return true;
    }
    access.allows_webview_with(url, origin)
}

/// Whether `url` names content of the page itself (`data:`, `blob:`), which
/// a download takes from the page rather than from a host.
fn is_page_content(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("data") || scheme.eq_ignore_ascii_case("blob")
    })
}

/// Whether WebView2's own default download UI (when the app has no download
/// listeners and `defer_downloads` is off) may download from `url`.
///
/// Page-owned `data:` and `blob:` downloads reach no host and stay allowed as
/// long as web views are granted; every other URL must be non-empty and
/// allowed by [`navigation_allowed`].
fn allows_default_download(
    access: Option<&nsh_engine::Access>,
    origin: Option<&WebOrigin>,
    hosts: Option<&WebHosts>,
    folder: Option<&[u8]>,
    url: &str,
) -> bool {
    if url.is_empty() {
        return false;
    }
    if is_page_content(url) {
        return access.is_none_or(nsh_engine::Access::allows_webviews);
    }
    navigation_allowed(access, origin, hosts, folder, None, url)
}

/// Whether `url` is the `data:` document WebView2 emits in `NavigationStarting`
/// for `NavigateToString(html)`: `data:text/html` (with optional
/// `charset=utf-8`) whose payload matches `html` verbatim (either base64 or
/// percent-encoded, ignoring any in-page `#fragment`).
fn matches_inline_html(url: &str, html: &str) -> bool {
    let Some(rest) = url
        .get(..5)
        .filter(|s| s.eq_ignore_ascii_case("data:"))
        .map(|_| &url[5..])
    else {
        return false;
    };
    let Some((meta, payload)) = rest.split_once(',') else {
        return false;
    };
    let mut parts = meta.split(';').map(str::trim);
    let Some(mime) = parts.next() else {
        return false;
    };
    if !mime.eq_ignore_ascii_case("text/html") {
        return false;
    }
    let mut base64 = false;
    let mut has_charset = false;
    for part in parts {
        if !base64 && part.eq_ignore_ascii_case("base64") {
            base64 = true;
        } else if !base64 && !has_charset && part.eq_ignore_ascii_case("charset=utf-8") {
            has_charset = true;
        } else {
            return false;
        }
    }
    let payload = payload.split('#').next().unwrap_or(payload);
    if base64 {
        matches_base64(payload, html.as_bytes())
    } else {
        matches_percent_encoded(payload, html.as_bytes())
    }
}

/// Whether `encoded` is the standard Base64 encoding (with `=` padding) of
/// `raw`, without allocating.
fn matches_base64(encoded: &str, raw: &[u8]) -> bool {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if raw.len().div_ceil(3).checked_mul(4) != Some(encoded.len()) {
        return false;
    }
    let encoded = encoded.as_bytes();
    let (chunks, remainder) = raw.as_chunks::<3>();
    let (out, out_rem) = encoded.as_chunks::<4>();
    if !out_rem.is_empty() {
        return false;
    }
    let mut out = out.iter();
    for (&[b0, b1, b2], dst) in chunks.iter().zip(&mut out) {
        let want = [
            TABLE[(b0 >> 2) as usize],
            TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize],
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize],
            TABLE[(b2 & 0x3f) as usize],
        ];
        if dst != &want {
            return false;
        }
    }
    match (remainder, out.next()) {
        (&[], None) => true,
        (&[b0], Some(dst)) => {
            dst == &[
                TABLE[(b0 >> 2) as usize],
                TABLE[((b0 & 0x03) << 4) as usize],
                b'=',
                b'=',
            ]
        }
        (&[b0, b1], Some(dst)) => {
            dst == &[
                TABLE[(b0 >> 2) as usize],
                TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize],
                TABLE[((b1 & 0x0f) << 2) as usize],
                b'=',
            ]
        }
        _ => false,
    }
}

/// Whether `encoded` percent-decodes to `raw`, without allocating.
fn matches_percent_encoded(encoded: &str, raw: &[u8]) -> bool {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut enc = encoded.bytes();
    let mut raw = raw.iter().copied();
    while let Some(b) = enc.next() {
        let decoded = if b == b'%' {
            let (Some(hi), Some(lo)) = (enc.next().and_then(hex), enc.next().and_then(hex)) else {
                return false;
            };
            (hi << 4) | lo
        } else {
            b
        };
        if raw.next() != Some(decoded) {
            return false;
        }
    }
    raw.next().is_none()
}

fn is_file_url(url: &str) -> bool {
    url.trim_start_matches(|c: char| c <= ' ')
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
}

/// Normalized path of a local Windows `file://` URL (`/c:/dir/file`), without
/// query or fragment, with `\` turned into `/`, repeated slashes after the
/// drive root collapsed, and ASCII bytes lower-cased.
///
/// `None` for any non-`file://` URL, for a file on another host (anything other
/// than empty or `localhost`), for paths without a Windows drive root
/// (`/<letter>:/`), for paths with ASCII control characters (including NUL),
/// and for paths with a `.` or `..` segment (written out or percent-encoded,
/// separated by `/` or `\`).
fn local_file_path(url: &str) -> Option<Vec<u8>> {
    const SCHEME: &str = "file://";
    if !url
        .get(..SCHEME.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(SCHEME))
    {
        return None;
    }
    let rest = &url[SCHEME.len()..];
    let sep = rest.find(['/', '\\'])?;
    let host = &rest[..sep];
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let raw_path = &rest[sep..];
    let raw_path = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
    let mut decoded = percent_decoded(raw_path);
    if decoded.iter().any(|&b| b < 0x20) || has_dot_segment(&decoded) {
        return None;
    }
    for b in &mut decoded {
        if *b == b'\\' {
            *b = b'/';
        } else {
            b.make_ascii_lowercase();
        }
    }
    // Require a local Windows drive root (`/<drive>:/`), refusing UNC paths
    // (`file:////server/share`, `file:///\\server\share`), device paths
    // (`file:///\\?\C:\...`), bare `/` or `/C:`, and drive-relative paths.
    if decoded.len() < 4
        || decoded[0] != b'/'
        || !decoded[1].is_ascii_alphabetic()
        || decoded[2] != b':'
        || decoded[3] != b'/'
    {
        return None;
    }
    // Collapse repeated slashes past `/<drive>:/` so `file:///C://a.pdf`
    // cannot pass the drive-root check as a subfolder.
    let mut write = 4;
    for read in 4..decoded.len() {
        let b = decoded[read];
        if b == b'/' && decoded[write - 1] == b'/' {
            continue;
        }
        decoded[write] = b;
        write += 1;
    }
    decoded.truncate(write);
    Some(decoded)
}

/// Whether a percent-decoded `path` has a dot/space-only segment (`.`, `..`,
/// `%2e%2e`, `..%2f`, `..%5c`, `%5c..%5c`, `.. `, `.. .`, `. .`, etc., split on
/// `/` and `\`), which Win32 path normalization strips or resolves to a parent
/// or current directory.
fn has_dot_segment(decoded: &[u8]) -> bool {
    decoded
        .split(|&b| b == b'/' || b == b'\\')
        .any(|segment| !segment.is_empty() && segment.iter().all(|&b| b == b'.' || b == b' '))
}

/// The normalized folder path (`/c:/a/b/`) a `file://` page may read: the
/// file's own folder and what is under it, nothing above. `None` for any other
/// URL, for a file on another host, for a file directly at a drive root (whose
/// folder is the whole drive, `file:///C:/a.pdf` and `file://localhost/C:/a.pdf`
/// included), and for a path with a `.` or `..` segment.
fn file_read_scope(uri: &str) -> Option<Vec<u8>> {
    let path = local_file_path(uri)?;
    let end = path.iter().rposition(|&b| b == b'/')? + 1;
    // `/<drive>:/` is 4 bytes (the whole drive): require at least one folder
    // segment under the drive root.
    (end > 4).then(|| path[..end].to_vec())
}

/// The file folder scope for `source`: the folder of a local `file://` URI, and
/// `None` for any other source (web URLs, inline HTML, empty).
fn source_file_scope(source: &WebSource) -> Option<Vec<u8>> {
    match source {
        WebSource::Uri(uri) => file_read_scope(uri),
        WebSource::Html { .. } | WebSource::None => None,
    }
}

/// `s` with each `%XX` turned into its byte; a `%` not followed by two hex
/// digits stays as it is.
fn percent_decoded(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArmedNavigation {
    /// Armed with a known WebView2 `NavigationId`; only the matching
    /// `NavigationCompleted` disarms it.
    Id(u64),
    /// Armed when `NavigationId()` could not be read; any
    /// `NavigationCompleted` disarms it.
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HtmlDocument {
    base: String,
    html: Arc<str>,
    /// Armed by top-level `NavigationStarting` to `base` and disarmed once
    /// that document request is answered, its navigation completes, or loading
    /// stops, so `<iframe>` document requests to `base` are never intercepted.
    armed: Option<ArmedNavigation>,
}

impl HtmlDocument {
    fn new(base: String, html: Arc<str>) -> Self {
        Self {
            base,
            html,
            armed: None,
        }
    }

    fn arm(&mut self, navigation_id: Option<u64>) {
        self.armed = Some(navigation_id.map_or(ArmedNavigation::Any, ArmedNavigation::Id));
    }

    fn disarm(&mut self) {
        self.armed = None;
    }

    fn disarm_navigation(&mut self, navigation_id: Option<u64>) {
        match (self.armed, navigation_id) {
            (Some(ArmedNavigation::Id(armed)), Some(completed)) if armed == completed => {
                self.armed = None;
            }
            (Some(ArmedNavigation::Any), _) | (Some(_), None) => {
                self.armed = None;
            }
            _ => {}
        }
    }

    fn take_response(
        &mut self,
        uri: &str,
        context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
        method: &str,
        sec_fetch_dest: Option<&str>,
    ) -> Option<Arc<str>> {
        if context != COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
            return None;
        }
        if !method.eq_ignore_ascii_case("GET") {
            return None;
        }
        if sec_fetch_dest.is_some_and(|dest| !dest.eq_ignore_ascii_case("document")) {
            return None;
        }
        if self.armed.is_none() || !same_document(uri, &self.base) {
            return None;
        }
        self.armed = None;
        Some(self.html.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HtmlFilter {
    filter: String,
    token: i64,
}

trait HtmlFilterTarget {
    fn add_filter(&self, filter: &str) -> windows::core::Result<()>;
    fn remove_filter(&self, filter: &str) -> windows::core::Result<()>;
    fn add_handler(
        &self,
        handler: &ICoreWebView2WebResourceRequestedEventHandler,
    ) -> windows::core::Result<i64>;
    fn remove_handler(&self, token: i64) -> windows::core::Result<()>;
}

impl HtmlFilterTarget for ICoreWebView2 {
    fn add_filter(&self, filter: &str) -> windows::core::Result<()> {
        // SAFETY: WebView2 call on the live web view, on its thread.
        unsafe {
            self.AddWebResourceRequestedFilter(
                &HSTRING::from(filter),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            )
        }
    }

    fn remove_filter(&self, filter: &str) -> windows::core::Result<()> {
        // SAFETY: WebView2 call on the live web view, on its thread.
        unsafe {
            self.RemoveWebResourceRequestedFilter(
                &HSTRING::from(filter),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            )
        }
    }

    fn add_handler(
        &self,
        handler: &ICoreWebView2WebResourceRequestedEventHandler,
    ) -> windows::core::Result<i64> {
        let mut token = 0i64;
        // SAFETY: WebView2 call on the live web view, on its thread.
        unsafe {
            self.add_WebResourceRequested(handler, &mut token)?;
        }
        Ok(token)
    }

    fn remove_handler(&self, token: i64) -> windows::core::Result<()> {
        // SAFETY: WebView2 call on the live web view, on its thread.
        unsafe { self.remove_WebResourceRequested(token) }
    }
}

fn normal_document_url(url: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(url)
        && matches!(parsed.scheme(), "http" | "https")
    {
        parsed.set_fragment(None);
        return parsed.into();
    }
    let url = url.split('#').next().unwrap_or(url);
    match url.find("://") {
        Some(i) => {
            let rest = &url[i + 3..];
            let (host, path) = match rest.find('/') {
                Some(j) => (&rest[..j], &rest[j..]),
                None => (rest, "/"),
            };
            format!(
                "{}://{}{path}",
                url[..i].to_ascii_lowercase(),
                host.to_ascii_lowercase()
            )
        }
        None => url.to_owned(),
    }
}

/// True when `a` and `b` name the same document (fragments aside; a URL
/// with no path is its root's).
fn same_document(a: &str, b: &str) -> bool {
    normal_document_url(a) == normal_document_url(b)
}

fn escape_webview_filter(uri: &str) -> String {
    let mut escaped = String::with_capacity(uri.len());
    for ch in uri.chars() {
        if matches!(ch, '\\' | '*' | '?') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn html_filter_uri(base: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(base)
        && matches!(parsed.scheme(), "http" | "https")
    {
        parsed.set_fragment(None);
        return escape_webview_filter(parsed.as_str());
    }
    "*".to_owned()
}

/// The script that lets the page's viewport scroll, or keeps it from
/// scrolling (a style on `html` and `body`; scripts still scroll it).
fn scroll_style(enabled: bool) -> String {
    format!(
        "(function () {{ var on = {enabled}; var id = 'nsh-no-scroll'; \
         function apply() {{ var s = document.getElementById(id); \
         if (on) {{ if (s) s.remove(); return; }} \
         if (!s && document.documentElement) {{ s = document.createElement('style'); s.id = id; \
         s.textContent = 'html, body {{ overflow: hidden !important; }}'; document.documentElement.appendChild(s); }} }} \
         if (document.documentElement) apply(); else document.addEventListener('readystatechange', apply, {{ once: true }}); }})();"
    )
}

/// The page's navigation state, as `WebViewNavigation`.
#[derive(Debug, Clone, Default, PartialEq)]
struct Navigation {
    url: String,
    title: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
}

impl Navigation {
    fn payload(&self) -> EventPayload {
        EventPayload::Map(vec![
            ("url", PayloadValue::Str(self.url.clone())),
            ("title", PayloadValue::Str(self.title.clone())),
            ("loading", PayloadValue::Bool(self.loading)),
            ("canGoBack", PayloadValue::Bool(self.can_go_back)),
            ("canGoForward", PayloadValue::Bool(self.can_go_forward)),
        ])
    }
}

/// The navigation state of `webview`.
fn navigation(webview: &ICoreWebView2, loading: bool) -> Navigation {
    let mut url = PWSTR::null();
    let mut title = PWSTR::null();
    let (mut back, mut forward) = (BOOL(0), BOOL(0));
    // SAFETY: WebView2 getters on the live web view; the strings are freed
    // by `take_pwstr`.
    unsafe {
        let url = webview
            .Source(&mut url)
            .map(|()| take_pwstr(url))
            .unwrap_or_default();
        let title = webview
            .DocumentTitle(&mut title)
            .map(|()| take_pwstr(title))
            .unwrap_or_default();
        let _ = webview.CanGoBack(&mut back);
        let _ = webview.CanGoForward(&mut forward);
        Navigation {
            url,
            title,
            loading,
            can_go_back: back.as_bool(),
            can_go_forward: forward.as_bool(),
        }
    }
}

/// What a failed navigation reports, `None` for one that was replaced or
/// cancelled (not an error).
fn web_error(status: i32) -> Option<&'static str> {
    Some(match status {
        1 => "The certificate's common name does not match the host.",
        2 => "The certificate has expired.",
        3 => "The client certificate contains errors.",
        4 => "The certificate has been revoked.",
        5 => "The certificate is invalid.",
        6 => "The server is unreachable.",
        7 => "The connection timed out.",
        8 => "The server returned an invalid response.",
        9 => "The connection was aborted.",
        10 => "The connection was reset.",
        11 => "The internet connection was lost.",
        12 => "Cannot connect to the server.",
        13 => "The host name could not be resolved.",
        14 => return None,
        15 => "A redirect failed.",
        17 => "Authentication is required.",
        18 => "Proxy authentication is required.",
        _ => "The page could not be loaded.",
    })
}

/// A JS string literal for `s`.
fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The script `postMessage(data)` runs in the page.
fn post_message(data: &str) -> String {
    format!(
        "window.dispatchEvent(new MessageEvent('message', {{ data: {} }}));",
        js_string(data)
    )
}

/// `injectedJavaScriptBeforeContentLoaded`: in the main frame, before the
/// page's own scripts (WebView2 runs document scripts in every frame).
fn before_content(js: &str) -> String {
    format!("if (window === window.top) {{\n{js}\n}}")
}

/// `injectedJavaScript`: in the main frame, once the document is parsed.
fn after_content(js: &str) -> String {
    format!(
        "if (window === window.top) {{ (function () {{ var run = function () {{\n{js}\n}}; \
         if (document.readyState === 'loading') {{ document.addEventListener('DOMContentLoaded', run, {{ once: true }}); }} \
         else {{ run(); }} }})(); }}"
    )
}

/// Where web views of app `app_id` keep their profile.
fn profile_folder(app_id: &str) -> String {
    let base = std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let app = if app_id.is_empty() { "nsh" } else { app_id };
    // An id is a reverse domain name: keep it a single, valid folder name.
    let app: String = app
        .chars()
        .map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    base.join(app)
        .join("WebView2")
        .to_string_lossy()
        .into_owned()
}

/// Waiting for an environment.
type EnvCallback = Box<dyn FnOnce(Option<ICoreWebView2Environment>)>;

enum EnvState {
    Pending(Vec<EnvCallback>),
    Ready(ICoreWebView2Environment),
    Failed,
}

thread_local! {
    /// WebView2 environments by profile folder: one browser process
    /// serves every web view of a profile.
    static ENVIRONMENTS: RefCell<HashMap<String, EnvState>> = RefCell::default();
}

/// Lets go of this UI thread's environments once its last surface closes. A
/// web view opened later asks for a new one.
pub(super) fn clear_thread_cache() {
    // Taken out first: releasing a proxy of the browser process may run the
    // message loop, which must not find the map borrowed.
    let environments = ENVIRONMENTS.try_with(|envs| std::mem::take(&mut *envs.borrow_mut()));
    drop(environments);
}

/// Records `env` as the answer for profile `folder`, and returns who waits
/// for it. Nobody does once the thread's surfaces closed
/// ([`clear_thread_cache`]): the late environment is then not kept.
fn answer_environment(folder: &str, env: Option<&ICoreWebView2Environment>) -> Vec<EnvCallback> {
    ENVIRONMENTS.with_borrow_mut(|envs| match envs.get_mut(folder) {
        Some(state @ EnvState::Pending(_)) => {
            let answered = match env {
                Some(env) => EnvState::Ready(env.clone()),
                None => EnvState::Failed,
            };
            match std::mem::replace(state, answered) {
                EnvState::Pending(waiting) => waiting,
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    })
}

/// Calls `f` with the environment of profile `folder` once it is made
/// (`None` when it cannot be).
fn with_environment(folder: &str, f: impl FnOnce(Option<ICoreWebView2Environment>) + 'static) {
    let known = ENVIRONMENTS.with(|envs| match envs.borrow().get(folder) {
        Some(EnvState::Ready(env)) => Some(Some(env.clone())),
        Some(EnvState::Failed) => Some(None),
        _ => None,
    });
    if let Some(env) = known {
        return f(env);
    }
    let start = ENVIRONMENTS.with(|envs| {
        let mut envs = envs.borrow_mut();
        if let Some(EnvState::Pending(waiting)) = envs.get_mut(folder) {
            waiting.push(Box::new(f));
            false
        } else {
            envs.insert(folder.to_owned(), EnvState::Pending(vec![Box::new(f)]));
            true
        }
    });
    // Outside the borrow: a loader that fails at once calls back here.
    if start {
        start_environment(folder);
    }
}

/// Starts making the environment of profile `folder`.
fn start_environment(folder: &str) {
    let key = folder.to_owned();
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
            if let Err(err) = &result {
                log::warn!("web view: no WebView2 environment: {err}");
            }
            let env = result.ok().and(env);
            for f in answer_environment(&key, env.as_ref()) {
                f(env.clone());
            }
            Ok(())
        }));
    // The URL schemes are registered now, for the browser process.
    let options = super::web_scheme::environment_options(folder);
    let folder = HSTRING::from(folder);
    // SAFETY: valid strings; the options and the handler are owned COM
    // objects that live through the call, and the loader keeps the handler
    // until it calls it.
    let result = unsafe {
        create_environment(
            PCWSTR::null(),
            PCWSTR(folder.as_ptr()),
            options
                .as_ref()
                .map_or(std::ptr::null_mut(), windows::core::Interface::as_raw),
            windows::core::Interface::as_raw(&handler),
        )
    };
    if let Err(err) = result.ok() {
        log::warn!("web view: cannot start WebView2: {err}");
        for f in answer_environment(&folder.to_string(), None) {
            f(None);
        }
    }
}

/// Answers request `request` of `node` (an internal reply event, not a
/// listener's).
fn reply(surface: &Surface, node: NodeId, request: u64, result: Result<JsonValue, String>) {
    surface.event(
        node,
        EventKind::WebViewReply,
        webview::reply(request, result),
    );
}

/// A safe file name for a download: the server's suggestion, or the URL's
/// last segment when it has none.
fn download_name(suggested: &str, url: &str) -> String {
    let name = Path::new(suggested)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = if name.is_empty() {
        url_file_name(url).to_owned()
    } else {
        name
    };
    sanitize_file_name(&name)
}

/// A file name Windows accepts: its last path component without a
/// separator, control character or reserved character, no leading or
/// trailing dot/space, no reserved device name (with or without an
/// extension, and however the stem ends), at most 200 bytes; `download`
/// when nothing is left.
fn sanitize_file_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut name: String = last
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
                && !matches!(
                    c,
                    '\u{061c}'
                        | '\u{200e}'..='\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{206f}'
                )
        })
        .collect::<String>()
        .trim()
        .trim_end_matches(['.', ' '])
        .to_owned();
    name = name.trim_start_matches('.').to_owned();
    if name.is_empty() {
        return "download".to_owned();
    }
    if is_reserved_name(&name) {
        name.insert(0, '_');
    }
    if name.len() > 200 {
        // Preserve a normal extension while shortening the stem on UTF-8
        // boundaries.
        let extension = name
            .rsplit_once('.')
            .map(|(_, ext)| format!(".{ext}"))
            .filter(|ext| ext.len() < 200);
        if let Some(extension) = &extension {
            name.truncate(name.len() - extension.len());
        }
        let limit = 200 - extension.as_ref().map_or(0, String::len);
        while name.len() > limit {
            name.pop();
        }
        name = name.trim_end_matches(['.', ' ']).to_owned();
        if let Some(extension) = extension {
            name.push_str(&extension);
        }
    }
    if name.is_empty() {
        "download".to_owned()
    } else {
        name
    }
}

/// Whether `name` is a Windows device name, which no file (with or without
/// an extension) may be called: `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`,
/// `CONOUT$`, the `COM`/`LPT` families (0 through 9, and the superscript
/// forms Windows also reserves). Win32 ignores trailing dots and spaces in
/// a name component, so `CON .txt` is `CON` too.
fn is_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    let family = |prefix: &str| {
        let digits = stem.strip_prefix(prefix).unwrap_or_default();
        matches!(
            digits,
            "0" | "1"
                | "2"
                | "3"
                | "4"
                | "5"
                | "6"
                | "7"
                | "8"
                | "9"
                | "\u{b9}"
                | "\u{b2}"
                | "\u{b3}"
        )
    };
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || family("COM")
        || family("LPT")
}

/// The last path segment of `url`, without its query or fragment.
fn url_file_name(url: &str) -> &str {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    url[..end].rsplit('/').next().unwrap_or_default()
}

thread_local! {
    /// Running downloads whose terminal report must outlive their page: a
    /// `StateChanged` handler points at them weakly, so this keeps them
    /// (with their native operation and engine control) alive until the
    /// writer's terminal state, whatever happens to the page or surface.
    static WATCHES: RefCell<HashMap<u64, Rc<DownloadWatch>>> = RefCell::default();
    /// Keys for [`WATCHES`].
    static WATCH_KEYS: Cell<u64> = const { Cell::new(1) };
}

/// A key no other watch on this thread uses.
fn next_watch_key() -> u64 {
    WATCH_KEYS.with(|keys| {
        let key = keys.get();
        keys.set(key.wrapping_add(1).max(1));
        key
    })
}

/// An id for a download: a random GUID in lowercase hex, unique within the
/// view and safe as one path component (it has no separators), so a
/// replayed callback cannot name another transfer.
fn next_download_id() -> String {
    static FALLBACK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    // SAFETY: `CoCreateGuid` writes into a local GUID.
    match unsafe { CoCreateGuid() } {
        Ok(guid) => format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            guid.data1,
            guid.data2,
            guid.data3,
            guid.data4[0],
            guid.data4[1],
            guid.data4[2],
            guid.data4[3],
            guid.data4[4],
            guid.data4[5],
            guid.data4[6],
            guid.data4[7]
        ),
        Err(_) => {
            // OLE is unavailable (it is not on this thread): a time and a
            // counter are still unique enough, and contain no separator.
            let n = FALLBACK.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            format!("{nanos:x}-{n:x}")
        }
    }
}

/// Takes a transfer's one terminal report: a cancellation racing a
/// completion answers once, and a later callback reports nothing.
fn take_terminal(terminal: &Cell<bool>) -> bool {
    !terminal.replace(true)
}

/// Whether `command` would run or load the page when its downloads cannot be
/// held: a navigation, or anything that executes app script.
fn inert_refuses(command: &Command) -> bool {
    matches!(
        command,
        Command::Reload
            | Command::GoBack
            | Command::GoForward
            | Command::Load(_)
            | Command::InjectJavaScript(_)
            | Command::PostMessage(_)
    )
}

/// What the core hears about a download whose view went away: its writer is
/// not confirmed stopped, so the core removes only its staging directory
/// after hearing this.
fn teardown_outcome() -> DownloadOutcome {
    DownloadOutcome::Failed {
        code: Some("ERR_NSH_DOWNLOAD_TEARDOWN".to_owned()),
        message: "the web view was disposed".to_owned(),
    }
}

/// Whether WebView2 restarts an interrupted download by itself. Its API says
/// these interruptions may resume without the host calling anything, and the
/// progress may restart from 0: the file is written again, so such a state
/// is not a stop.
fn resumes_itself(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> bool {
    reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE
        || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH
        || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT
}

/// Whether `state`, with its interrupt `reason`, proves no writer is left:
/// completed, or interrupted for a reason WebView2 does not resume by
/// itself (and not a pause). An interruption WebView2 retries is not a stop,
/// however quiet its file is right now.
fn stopped_state(
    state: COREWEBVIEW2_DOWNLOAD_STATE,
    reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
) -> bool {
    if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
        return true;
    }
    if state != COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
        return false;
    }
    reason != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED && !resumes_itself(reason)
}

/// Why a download was interrupted, for `DownloadEnd`'s message.
fn interrupt_message(reason: i32) -> String {
    let message = match reason {
        1 => "the file could not be written",
        2 => "access to the file was denied",
        3 => "the disk is full",
        4 => "the file name is too long",
        5 => "the file is too large",
        6 => "the file was found to be malicious",
        7 => "the file had a transient error",
        8 => "the file was blocked by policy",
        9 => "the file failed a security check",
        10 => "the file was too short",
        11 => "the file's hash did not match",
        12 => "the network request failed",
        13 => "the network request timed out",
        14 => "the network connection was lost",
        15 => "the server is down",
        16 => "the network request was invalid",
        17 => "the server failed",
        18 => "the server does not support ranges",
        19 => "the server returned bad content",
        20 => "the server requires authentication",
        21 => "the server's certificate has a problem",
        22 => "the server forbade the download",
        23 => "the server sent an unexpected response",
        24 => "the content length did not match",
        25 => "the server redirected across origins",
        26 => "the download was cancelled",
        27 => "the app is shutting down",
        28 => "the download was paused",
        29 => "WebView2 crashed",
        _ => "the download was interrupted",
    };
    message.to_owned()
}

/// Maps the surface's resolved color scheme to WebView2's profile color scheme.
fn preferred_color_scheme(dark: bool) -> COREWEBVIEW2_PREFERRED_COLOR_SCHEME {
    if dark {
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
    } else {
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_js_strings() {
        assert_eq!(js_string("a\"b\\c\nd\u{1}"), r#""a\"b\\c\nd\u0001""#);
        assert_eq!(
            post_message("hi #1"),
            r#"window.dispatchEvent(new MessageEvent('message', { data: "hi #1" }));"#
        );
    }

    #[test]
    fn wraps_injected_scripts() {
        assert!(before_content("x()").starts_with("if (window === window.top) {\nx()"));
        let after = after_content("y()");
        assert!(after.contains("DOMContentLoaded") && after.contains("\ny()\n"));
    }

    #[test]
    fn makes_navigation_payloads() {
        let state = Navigation {
            url: "https://example.com/".into(),
            title: "Example".into(),
            loading: false,
            can_go_back: true,
            can_go_forward: false,
        };
        assert_eq!(
            state.payload(),
            EventPayload::Map(vec![
                ("url", PayloadValue::Str("https://example.com/".into())),
                ("title", PayloadValue::Str("Example".into())),
                ("loading", PayloadValue::Bool(false)),
                ("canGoBack", PayloadValue::Bool(true)),
                ("canGoForward", PayloadValue::Bool(false)),
            ])
        );
    }

    #[test]
    fn words_web_errors() {
        assert_eq!(web_error(13), Some("The host name could not be resolved."));
        assert_eq!(web_error(14), None);
        assert_eq!(web_error(99), Some("The page could not be loaded."));
    }

    #[test]
    fn names_profile_folders() {
        let folder = profile_folder("com.example.app");
        assert!(folder.ends_with(r"com.example.app\WebView2"), "{folder}");
        assert!(profile_folder("a:b").contains("a_b"));
    }

    #[test]
    fn matches_base_documents() {
        assert!(same_document("https://Example.com", "https://example.com/"));
        assert!(same_document(
            "https://Example.com:443",
            "https://example.com/"
        ));
        assert!(same_document(
            "http://example.com:80/a?x=1#top",
            "http://example.com/a?x=1"
        ));
        assert!(same_document(
            "https://example.com?a=1",
            "https://example.com/?a=1"
        ));
        assert!(same_document(
            "https://example.com/a/b.html#top",
            "https://example.com/a/b.html"
        ));
        assert!(same_document(
            "https://b\u{00fc}cher.example/caf\u{00e9}",
            "https://xn--bcher-kva.example/caf%C3%A9"
        ));
        assert!(same_document("app://Host", "app://host/"));
        assert!(!same_document(
            "https://example.com/a/",
            "https://example.com/a/b.html"
        ));
        assert!(!same_document(
            "https://example.com/A",
            "https://example.com/a"
        ));

        assert_eq!(
            html_filter_uri("https://Example.com:443/path?a=1&b=*\\c#frag"),
            r"https://example.com/path\?a=1&b=\*\\c"
        );
        assert_eq!(
            html_filter_uri("http://example.com:80"),
            "http://example.com/"
        );
        assert_eq!(
            html_filter_uri("https://b\u{00fc}cher.example/caf\u{00e9}#frag"),
            "https://xn--bcher-kva.example/caf%C3%A9"
        );
        assert_eq!(html_filter_uri("app://host/page"), "*");
    }

    #[test]
    fn html_document_answers_only_armed_top_level_get_requests() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
        };

        let mut doc = HtmlDocument::new("http://example.com/page".into(), Arc::from("<p>hi</p>"));

        // Unarmed requests (e.g. an iframe loading `base` after load) are ignored.
        assert_eq!(
            doc.take_response(
                "http://example.com/page",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "GET",
                None,
            ),
            None
        );

        // Top-level navigation arms the document.
        doc.arm(Some(1));

        // Non-document contexts and non-GET methods are ignored without disarming.
        for context in [
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
        ] {
            assert_eq!(
                doc.take_response("http://example.com/page", context, "GET", None),
                None
            );
        }
        for method in ["POST", "HEAD"] {
            assert_eq!(
                doc.take_response(
                    "http://example.com/page",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                    method,
                    Some("document"),
                ),
                None
            );
        }

        // Subframe destinations are ignored even while armed, leaving the
        // document armed for the top-level request.
        for dest in ["iframe", "frame", "object", "embed"] {
            assert_eq!(
                doc.take_response(
                    "http://example.com/page",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                    "GET",
                    Some(dest),
                ),
                None
            );
        }

        // A completion for an older navigation does not disarm the current one.
        doc.disarm_navigation(Some(0));

        // First matching top-level GET document request receives the HTML and disarms.
        assert_eq!(
            doc.take_response(
                "http://example.com:80/page#top",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "get",
                Some("document"),
            )
            .as_deref(),
            Some("<p>hi</p>")
        );

        // Subsequent iframe request (even with no Sec-Fetch-Dest on plain HTTP) is ignored.
        assert_eq!(
            doc.take_response(
                "http://example.com/page",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "GET",
                None,
            ),
            None
        );

        // Matching NavigationCompleted disarms an unconsumed arm.
        doc.arm(Some(2));
        doc.disarm_navigation(Some(2));
        assert_eq!(
            doc.take_response(
                "http://example.com/page",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "GET",
                None,
            ),
            None
        );

        // Unconditional disarm (StopLoading) clears any pending arm.
        doc.arm(Some(3));
        doc.disarm();
        assert_eq!(
            doc.take_response(
                "http://example.com/page",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "GET",
                None,
            ),
            None
        );

        // Unknown NavigationId values disarm conservatively.
        doc.arm(Some(4));
        doc.disarm_navigation(None);
        assert_eq!(doc.armed, None);
        doc.arm(None);
        doc.disarm_navigation(Some(5));
        assert_eq!(doc.armed, None);

        // Reload re-arms and serves the HTML again (including when Sec-Fetch-Dest is absent).
        doc.arm(Some(6));
        assert_eq!(
            doc.take_response(
                "http://example.com/page",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                "GET",
                None,
            )
            .as_deref(),
            Some("<p>hi</p>")
        );
    }

    #[derive(Default)]
    struct FakeHtmlFilterTarget {
        ops: RefCell<Vec<String>>,
        next_token: Cell<i64>,
        fail_add_filter: Cell<bool>,
        fail_add_handler: Cell<bool>,
    }

    impl HtmlFilterTarget for FakeHtmlFilterTarget {
        fn add_filter(&self, filter: &str) -> windows::core::Result<()> {
            self.ops.borrow_mut().push(format!("+filter:{filter}"));
            if self.fail_add_filter.get() {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "add_filter failed",
                ));
            }
            Ok(())
        }

        fn remove_filter(&self, filter: &str) -> windows::core::Result<()> {
            self.ops.borrow_mut().push(format!("-filter:{filter}"));
            Ok(())
        }

        fn add_handler(
            &self,
            _handler: &ICoreWebView2WebResourceRequestedEventHandler,
        ) -> windows::core::Result<i64> {
            let token = self.next_token.get() + 1;
            self.next_token.set(token);
            self.ops.borrow_mut().push(format!("+handler:{token}"));
            if self.fail_add_handler.get() {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "add_handler failed",
                ));
            }
            Ok(token)
        }

        fn remove_handler(&self, token: i64) -> windows::core::Result<()> {
            self.ops.borrow_mut().push(format!("-handler:{token}"));
            Ok(())
        }
    }

    #[test]
    fn html_filter_lifecycle_scopes_replaces_rolls_back_and_clears() {
        let (_surface, item) = test_web_item();
        let target = FakeHtmlFilterTarget::default();

        // Registers escaped filter and handler token; equivalent normalized URL is a no-op.
        *item.html.borrow_mut() = Some(HtmlDocument::new(
            "https://Example.com:443/app?x=1#a".into(),
            Arc::from("<p>v1</p>"),
        ));
        item.serve_html_with(&target, "https://Example.com:443/app?x=1#a");
        item.serve_html_with(&target, "https://example.com/app?x=1#b");
        assert_eq!(
            *target.ops.borrow(),
            vec![
                r"+filter:https://example.com/app\?x=1".to_owned(),
                "+handler:1".to_owned(),
            ]
        );
        assert_eq!(
            item.html_filter.borrow().as_ref(),
            Some(&HtmlFilter {
                filter: r"https://example.com/app\?x=1".to_owned(),
                token: 1,
            })
        );

        // Changing baseUrl removes the old handler and filter before adding the new one.
        target.ops.borrow_mut().clear();
        item.serve_html_with(&target, "https://other.example/docs");
        assert_eq!(
            *target.ops.borrow(),
            vec![
                "-handler:1".to_owned(),
                r"-filter:https://example.com/app\?x=1".to_owned(),
                "+filter:https://other.example/docs".to_owned(),
                "+handler:2".to_owned(),
            ]
        );

        // `clear_html_with` removes the active HTML document, handler, and filter.
        target.ops.borrow_mut().clear();
        *item.html.borrow_mut() = Some(HtmlDocument::new(
            "https://other.example/docs".into(),
            Arc::from("<p>v2</p>"),
        ));
        item.clear_html_with(Some(&target));
        assert!(item.html.borrow().is_none());
        assert!(item.html_filter.borrow().is_none());
        assert_eq!(
            *target.ops.borrow(),
            vec![
                "-handler:2".to_owned(),
                "-filter:https://other.example/docs".to_owned(),
            ]
        );

        // Rollback when `add_filter` fails skips `add_handler` and leaves no stale state.
        target.ops.borrow_mut().clear();
        target.fail_add_filter.set(true);
        item.serve_html_with(&target, "https://retry.example/");
        assert_eq!(
            *target.ops.borrow(),
            vec!["+filter:https://retry.example/".to_owned()]
        );
        assert!(item.html_filter.borrow().is_none());

        // Rollback when `add_handler` fails removes the filter and allows a later retry.
        target.ops.borrow_mut().clear();
        target.fail_add_filter.set(false);
        target.fail_add_handler.set(true);
        item.serve_html_with(&target, "https://retry.example/");
        assert_eq!(
            *target.ops.borrow(),
            vec![
                "+filter:https://retry.example/".to_owned(),
                "+handler:3".to_owned(),
                "-filter:https://retry.example/".to_owned(),
            ]
        );
        assert!(item.html_filter.borrow().is_none());

        target.ops.borrow_mut().clear();
        target.fail_add_handler.set(false);
        *item.html.borrow_mut() = Some(HtmlDocument::new(
            "https://retry.example/".into(),
            Arc::from("<p>retry</p>"),
        ));
        item.serve_html_with(&target, "https://retry.example/");
        assert_eq!(
            *target.ops.borrow(),
            vec![
                "+filter:https://retry.example/".to_owned(),
                "+handler:4".to_owned(),
            ]
        );
        assert!(item.html_filter.borrow().is_some());

        // Navigating to the baseUrl arms that navigation id without tearing down.
        target.ops.borrow_mut().clear();
        item.on_top_level_navigation_starting("https://retry.example/#start", Some(10));
        assert_eq!(
            item.html.borrow().as_ref().and_then(|doc| doc.armed),
            Some(ArmedNavigation::Id(10))
        );
        assert!(target.ops.borrow().is_empty());

        // Navigating to another URL keeps `html` and the filter intact so Back
        // and non-committing navigations still serve the app's document.
        item.on_top_level_navigation_starting("https://away.example/", Some(11));
        assert!(item.html.borrow().is_some());
        assert!(item.html_filter.borrow().is_some());
        assert!(target.ops.borrow().is_empty());

        // `clear_html_with` (used by source changes, download blanking, and close)
        // removes the filter and handler.
        item.clear_html_with(Some(&target));
        assert!(item.html.borrow().is_none());
        assert!(item.html_filter.borrow().is_none());
        assert_eq!(
            *target.ops.borrow(),
            vec![
                "-handler:4".to_owned(),
                "-filter:https://retry.example/".to_owned(),
            ]
        );
    }

    #[test]
    fn base_url_html_survives_leave_back_and_non_committing_navigation() {
        let (_surface, item) = test_web_item();
        let target = FakeHtmlFilterTarget::default();
        let base = "https://app.example/";
        let take = |item: &WebItem, url: &str, dest: Option<&str>| {
            item.html.borrow_mut().as_mut().and_then(|doc| {
                doc.take_response(url, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, "GET", dest)
            })
        };

        *item.html.borrow_mut() = Some(HtmlDocument::new(base.into(), Arc::from("<p>app</p>")));
        item.serve_html_with(&target, base);

        // Initial load serves HTML and disarms.
        item.on_top_level_navigation_starting(base, Some(1));
        assert_eq!(
            take(&item, base, Some("document")).as_deref(),
            Some("<p>app</p>")
        );
        item.on_navigation_completed(
            Some(1),
            Ok(Navigation {
                url: base.into(),
                ..Navigation::default()
            }),
        );

        // Leave -> goBack(): HTML and filter remain active and serve again on Back,
        // while a follow-up iframe request to `base` is still ignored.
        target.ops.borrow_mut().clear();
        item.on_top_level_navigation_starting("https://other.example/", Some(2));
        item.on_navigation_completed(
            Some(2),
            Ok(Navigation {
                url: "https://other.example/".into(),
                ..Navigation::default()
            }),
        );
        assert!(item.html.borrow().is_some());
        assert!(item.html_filter.borrow().is_some());
        assert!(target.ops.borrow().is_empty());

        item.on_top_level_navigation_starting(base, Some(3));
        assert_eq!(
            take(&item, base, Some("document")).as_deref(),
            Some("<p>app</p>")
        );
        assert_eq!(take(&item, base, None), None);

        // Non-committing navigation (e.g. HTTP 204 or download) -> reload():
        // HTML and filter remain active and serve again on Reload.
        item.on_top_level_navigation_starting("https://other.example/no-content", Some(4));
        assert!(item.html.borrow().is_some());
        assert!(item.html_filter.borrow().is_some());
        assert!(target.ops.borrow().is_empty());

        item.on_top_level_navigation_starting(base, Some(5));
        assert_eq!(take(&item, base, None).as_deref(), Some("<p>app</p>"));
    }

    #[test]
    fn base_url_html_ignores_stale_navigation_starting_and_completed() {
        let (_surface, item) = test_web_item();
        let target = FakeHtmlFilterTarget::default();
        let base1 = "https://base1.example/";
        let base2 = "https://base2.example/";
        let take = |item: &WebItem, url: &str| {
            item.html.borrow_mut().as_mut().and_then(|doc| {
                doc.take_response(url, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, "GET", None)
            })
        };

        // Case A: late `about:blank` NavigationStarting/Completed from a prior
        // source does not clear newly set `base1` HTML or filter.
        *item.html.borrow_mut() = Some(HtmlDocument::new(base1.into(), Arc::from("<p>one</p>")));
        item.serve_html_with(&target, base1);
        target.ops.borrow_mut().clear();

        item.on_top_level_navigation_starting("about:blank", Some(1));
        item.on_navigation_completed(Some(1), Err(13));
        assert!(item.html.borrow().is_some());
        assert!(item.html_filter.borrow().is_some());
        assert!(target.ops.borrow().is_empty());

        item.on_top_level_navigation_starting(base1, Some(2));
        assert_eq!(take(&item, base1).as_deref(), Some("<p>one</p>"));

        // Case B: quick switch `base1` -> `base2`; late `base1` events leave
        // `base2` intact and unarmed.
        *item.html.borrow_mut() = Some(HtmlDocument::new(base2.into(), Arc::from("<p>two</p>")));
        item.serve_html_with(&target, base2);
        target.ops.borrow_mut().clear();

        item.on_top_level_navigation_starting(base1, Some(3));
        item.on_navigation_completed(Some(3), Err(13));
        assert_eq!(
            item.html
                .borrow()
                .as_ref()
                .map(|doc| (doc.base.as_str(), doc.armed)),
            Some((base2, None))
        );
        assert!(item.html_filter.borrow().is_some());
        assert!(target.ops.borrow().is_empty());

        // Case C: stale NavigationCompleted between NavigationStarting(base2)
        // and WebResourceRequested(base2) does not disarm the new navigation;
        // the matching NavigationCompleted disarms an unconsumed arm.
        item.on_top_level_navigation_starting(base2, Some(10));
        item.on_navigation_completed(
            Some(9),
            Ok(Navigation {
                url: "https://previous.example/".into(),
                ..Navigation::default()
            }),
        );
        assert_eq!(
            item.html.borrow().as_ref().and_then(|doc| doc.armed),
            Some(ArmedNavigation::Id(10))
        );
        assert_eq!(take(&item, base2).as_deref(), Some("<p>two</p>"));

        item.on_top_level_navigation_starting(base2, Some(11));
        item.on_navigation_completed(
            Some(11),
            Ok(Navigation {
                url: base2.into(),
                ..Navigation::default()
            }),
        );
        assert_eq!(take(&item, base2), None);
    }

    #[test]
    fn maps_buttons_to_mouse_events() {
        assert_eq!(
            button_event(0, true, 1),
            (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN, 0)
        );
        assert_eq!(
            button_event(0, true, 2),
            (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK, 0)
        );
        assert_eq!(
            button_event(0, true, 3),
            (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN, 0)
        );
        assert_eq!(
            button_event(1, false, 1),
            (COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP, 0)
        );
        assert_eq!(
            button_event(4, true, 1),
            (COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOWN, 2)
        );
    }

    #[test]
    fn styles_scrolling() {
        assert!(scroll_style(false).contains("var on = false"));
        assert!(scroll_style(true).contains("var on = true"));
        assert!(scroll_style(false).contains("overflow: hidden !important"));
    }

    #[test]
    fn scroll_style_disabled_locks_html_and_body_overflow() {
        let script = scroll_style(false);
        assert!(script.contains("var on = false;"));
        assert!(script.contains("var id = 'nsh-no-scroll';"));
        assert!(script.contains("html, body { overflow: hidden !important; }"));
    }

    #[test]
    fn scroll_style_enabled_removes_no_scroll_style_element() {
        let script = scroll_style(true);
        assert!(script.contains("var on = true;"));
        assert!(script.contains("var id = 'nsh-no-scroll';"));
        assert!(script.contains("var s = document.getElementById(id);"));
        assert!(script.contains("if (on) { if (s) s.remove(); return; }"));
    }

    #[test]
    fn sanitizes_download_file_names() {
        assert_eq!(sanitize_file_name(r"..\..\evil.txt"), "evil.txt");
        assert_eq!(sanitize_file_name(r"C:\dir\a:b?.txt"), "ab.txt");
        assert_eq!(sanitize_file_name("  ..  "), "download");
        assert_eq!(sanitize_file_name(""), "download");
        assert_eq!(sanitize_file_name("...hidden"), "hidden");
        assert_eq!(sanitize_file_name("trailing. "), "trailing");
        assert_eq!(sanitize_file_name("a. . . "), "a");
        assert_eq!(sanitize_file_name("报告.pdf"), "报告.pdf");
        assert_eq!(
            sanitize_file_name("invoice\u{202e}fdp.exe"),
            "invoicefdp.exe"
        );
        assert_eq!(sanitize_file_name("a\u{0}b\u{7}.txt"), "ab.txt");
    }

    #[test]
    fn sanitizes_reserved_device_names_but_not_ordinary_stems() {
        for reserved in [
            "CON",
            "con",
            "CON.txt",
            "PRN",
            "AUX",
            "NUL",
            "NUL.tar.gz",
            "COM0",
            "COM1",
            "COM9",
            "LPT0",
            "LPT9",
            "COM\u{b9}",
            "LPT\u{b3}",
            "CONIN$",
            "CONOUT$",
        ] {
            let name = sanitize_file_name(reserved);
            assert!(
                name.starts_with('_'),
                "{reserved:?} must be made distinct, got {name:?}"
            );
            assert!(!is_reserved_name(&name), "{name:?}");
        }
        // Trailing dots and spaces are ignored by Win32 in a name component.
        for disguised in ["CON .txt", "NUL. .txt", "PRN...", "AUX . ."] {
            let name = sanitize_file_name(disguised);
            assert!(name.starts_with('_'), "{disguised:?} -> {name:?}");
        }
        // Ordinary names that merely contain or resemble one stay as they are.
        for ordinary in ["console.txt", "connection", "COM10", "LPT10", "my-CON.txt"] {
            assert_eq!(sanitize_file_name(ordinary), ordinary);
            assert!(!is_reserved_name(ordinary));
        }
        // A long name keeps a fitting extension on UTF-8 boundaries.
        let long = format!("{}.txt", "é".repeat(300));
        let name = sanitize_file_name(&long);
        assert!(name.len() <= 200, "{}", name.len());
        assert!(name.ends_with(".txt"), "{name}");
    }

    #[test]
    fn names_downloads_from_the_url_when_the_server_suggests_nothing() {
        assert_eq!(
            download_name("", "https://example.test/files/report.pdf?token=1#page"),
            "report.pdf"
        );
        assert_eq!(download_name("", "https://example.test/"), "download");
        assert_eq!(
            download_name(r"C:\Users\a\Downloads\photo.webp", "https://example.test/"),
            "photo.webp"
        );
        assert_eq!(
            download_name("CON.txt", "https://example.test/"),
            "_CON.txt"
        );
    }

    #[test]
    fn describes_download_interruptions() {
        assert_eq!(interrupt_message(26), "the download was cancelled");
        assert_eq!(interrupt_message(29), "WebView2 crashed");
        assert_eq!(interrupt_message(999), "the download was interrupted");
    }

    #[test]
    fn keeps_resumable_interruptions_open() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN,
        };
        let interrupted = COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED;
        // WebView2 restarts these by itself (progress may restart from 0):
        // the file is written again, so none is a stop.
        for reason in [
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT,
        ] {
            assert!(resumes_itself(reason), "{reason:?}");
            assert!(!stopped_state(interrupted, reason), "{reason:?}");
        }
        // A pause is not a stop either: resuming is still possible.
        assert!(!stopped_state(
            interrupted,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED
        ));
        // An interruption WebView2 does not restart leaves no writer: the
        // core may be told (and clean the staging file).
        for reason in [
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN,
        ] {
            assert!(!resumes_itself(reason), "{reason:?}");
            assert!(stopped_state(interrupted, reason), "{reason:?}");
        }
        // Completion is a stop; a running download is not.
        assert!(stopped_state(
            COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE
        ));
        assert!(!stopped_state(
            COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE
        ));
    }

    #[test]
    fn cancellation_terminal_is_reported_once() {
        let terminal = Cell::new(false);
        assert!(take_terminal(&terminal));
        assert!(!take_terminal(&terminal));
    }

    #[test]
    fn maps_surface_color_scheme_to_webview2_preferred_color_scheme() {
        assert_eq!(
            preferred_color_scheme(true),
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
        );
        assert_eq!(
            preferred_color_scheme(false),
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
        );
    }

    #[test]
    fn decides_navigations() {
        let access = |json: &str| nsh_engine::Access {
            declared: nsh_engine::Capabilities::from_json(&serde_json::from_str(json).unwrap())
                .unwrap(),
            granted: None,
        };
        let app = access(r#"{ "webview": { "hosts": ["example.com"] } }"#);
        let native = nsh_engine::Policy::default().access();
        let none = access("{}");
        let hosts = WebHosts::parse(&["127.0.0.1"]).unwrap();
        let empty_hosts = WebHosts::default();

        // Unknown capabilities: allowed unless narrowed by `allowNavigation`.
        assert!(navigation_allowed(
            None,
            None,
            None,
            None,
            None,
            "https://anything.test/"
        ));
        assert!(navigation_allowed(
            None,
            None,
            None,
            None,
            None,
            "about:blank"
        ));
        assert!(navigation_allowed(
            None,
            None,
            Some(&hosts),
            None,
            None,
            "http://127.0.0.1:8001/"
        ));
        assert!(!navigation_allowed(
            None,
            None,
            Some(&hosts),
            None,
            None,
            "http://127.0.0.1.evil.test/"
        ));

        // Granted hosts and `about:blank`, narrowed by `allowNavigation`.
        assert!(navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "https://example.com/a"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "https://other.test/"
        ));
        assert!(navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "about:blank"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            Some(&hosts),
            None,
            None,
            "https://example.com/a"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            Some(&empty_hosts),
            None,
            None,
            "https://example.com/a"
        ));
        assert!(navigation_allowed(
            Some(&app),
            None,
            Some(&hosts),
            None,
            None,
            "about:blank"
        ));

        // `allowOrigin` works with `runtimeOrigin` and is still narrowed by `allowNavigation`.
        let with_runtime = access(r#"{ "webview": { "runtimeOrigin": true } }"#);
        let origin = WebOrigin::parse("http://127.0.0.1:8001").unwrap();
        assert!(navigation_allowed(
            Some(&with_runtime),
            Some(&origin),
            None,
            None,
            None,
            "http://127.0.0.1:8001/page"
        ));
        assert!(!navigation_allowed(
            Some(&with_runtime),
            Some(&origin),
            Some(&empty_hosts),
            None,
            None,
            "http://127.0.0.1:8001/page"
        ));

        // Arbitrary `data:` and non-web schemes are refused, even under an
        // unrestricted native policy or when hosts are granted.
        for url in [
            "data:text/html,<p>x</p>",
            "data:text/html;charset=utf-8;base64,PHA+eDwvcD4=",
            "DATA:text/html,<p>x</p>",
            "data:image/svg+xml,<svg/>",
            "javascript:alert(1)",
            "custom://host/path",
        ] {
            assert!(
                !navigation_allowed(Some(&app), None, None, None, None, url),
                "app grant must refuse {url}"
            );
            assert!(
                !navigation_allowed(Some(&native), None, None, None, None, url),
                "native policy must refuse {url}"
            );
        }

        // `blob:` URLs follow their embedded origin and `allowNavigation`.
        assert!(navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "blob:https://example.com/uuid"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            Some(&hosts),
            None,
            None,
            "blob:https://example.com/uuid"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "blob:https://other.test/uuid"
        ));
        assert!(!navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "blob:null/uuid"
        ));

        // Without `capabilities.webview`, even `about:blank` and `data:` are refused.
        assert!(!navigation_allowed(
            Some(&none),
            None,
            None,
            None,
            None,
            "about:blank"
        ));
        assert!(!navigation_allowed(
            Some(&none),
            None,
            None,
            None,
            None,
            "https://example.com/a"
        ));
        assert!(!navigation_allowed(
            Some(&none),
            None,
            None,
            None,
            None,
            "data:text/html,<p>x</p>"
        ));
    }

    #[test]
    fn allows_only_matching_inline_html_data_uris() {
        let access = |json: &str| nsh_engine::Access {
            declared: nsh_engine::Capabilities::from_json(&serde_json::from_str(json).unwrap())
                .unwrap(),
            granted: None,
        };
        let inline_only = access(r#"{ "webview": {} }"#);
        let none = access("{}");
        let empty_hosts = WebHosts::default();
        let html = "<p>hi</p>";

        // Matching `NavigateToString` data URIs pass when web views are granted.
        for url in [
            "data:text/html;charset=utf-8;base64,PHA+aGk8L3A+",
            "data:text/html;charset=utf-8;base64,PHA+aGk8L3A+#top",
            "DATA:TEXT/HTML;CHARSET=UTF-8;BASE64,PHA+aGk8L3A+",
            "data:text/html;base64,PHA+aGk8L3A+",
            "data:text/html;charset=utf-8,%3Cp%3Ehi%3C%2Fp%3E",
            "data:text/html,<p>hi</p>",
            "about:blank",
        ] {
            assert!(
                navigation_allowed(
                    Some(&inline_only),
                    None,
                    Some(&empty_hosts),
                    None,
                    Some(html),
                    url
                ),
                "expected inline HTML load allowed: {url}"
            );
        }

        // Without `capabilities.webview`, even a matching inline HTML URI is refused.
        assert!(!navigation_allowed(
            Some(&none),
            None,
            None,
            None,
            Some(html),
            "data:text/html;charset=utf-8;base64,PHA+aGk8L3A+"
        ));

        // Without an active `NavigateToString` source (e.g. `NewWindowRequested`
        // or a URL source), the exact same URI is refused.
        assert!(!navigation_allowed(
            Some(&inline_only),
            None,
            None,
            None,
            None,
            "data:text/html;charset=utf-8;base64,PHA+aGk8L3A+"
        ));

        // Attacker-controlled `data:` URIs and malformed headers are refused
        // even while an inline HTML document is loaded.
        for url in [
            "data:text/html,<script>alert(1)</script>",
            "data:text/html;charset=utf-8;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
            "data:text/plain;charset=utf-8;base64,PHA+aGk8L3A+",
            "data:image/svg+xml;base64,PHA+aGk8L3A+",
            "data:text/html;charset=latin1,<p>hi</p>",
            "data:text/html;base64;charset=utf-8,PHA+aGk8L3A+",
            "data:text/html;charset=utf-8,%3",
            "data:text/html;charset=utf-8,%ZZ",
            "你好",
        ] {
            assert!(
                !navigation_allowed(Some(&inline_only), None, None, None, Some(html), url),
                "expected refusal: {url}"
            );
        }

        // Base64 remainder lengths (0, 1, 2, 3) and multibyte UTF-8.
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8;base64,",
            ""
        ));
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8;base64,YQ==",
            "a"
        ));
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8;base64,YWI=",
            "ab"
        ));
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8;base64,YWJj",
            "abc"
        ));
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8;base64,PHA+5L2g5aW9PC9wPg==",
            "<p>你好</p>"
        ));
        assert!(matches_inline_html(
            "data:text/html;charset=utf-8,%3Cp%3E%E4%BD%A0%E5%A5%BD%3C%2Fp%3E",
            "<p>你好</p>"
        ));
    }

    #[test]
    fn a_file_url_reads_its_own_folder_and_nothing_wider() {
        assert_eq!(
            file_read_scope("file:///C:/Users/me/opened/Invoice%20May.pdf").as_deref(),
            Some(b"/c:/users/me/opened/".as_slice())
        );
        assert_eq!(
            file_read_scope("FILE:///C:/tmp/x/a.pdf#page=2").as_deref(),
            Some(b"/c:/tmp/x/".as_slice())
        );
        assert_eq!(
            file_read_scope("file://localhost/C:/tmp/x/a.pdf").as_deref(),
            Some(b"/c:/tmp/x/".as_slice())
        );
        assert_eq!(
            file_read_scope("file://LOCALHOST/c:/tmp/x/a.pdf").as_deref(),
            Some(b"/c:/tmp/x/".as_slice())
        );
        assert_eq!(
            file_read_scope("file:///C%3A/Users/me/opened/doc.html").as_deref(),
            Some(b"/c:/users/me/opened/".as_slice()),
            "percent-encoded drive colon normalizes to the same folder"
        );
        assert_eq!(
            file_read_scope("file:///c%3a/Users/me/opened/doc.html").as_deref(),
            Some(b"/c:/users/me/opened/".as_slice())
        );
        assert_eq!(
            file_read_scope("file:///C:/tmp/x/a.pdf?/b/c").as_deref(),
            Some(b"/c:/tmp/x/".as_slice()),
            "a slash after the path is no folder"
        );
        assert_eq!(
            file_read_scope("file:///C:/tmp/x/..a/b..pdf").as_deref(),
            Some(b"/c:/tmp/x/..a/".as_slice()),
            "dots in a name are a name"
        );
        assert_eq!(
            file_read_scope("file:///C:/tmp/x/a%20.pdf").as_deref(),
            Some(b"/c:/tmp/x/".as_slice())
        );
        assert_eq!(
            file_read_scope(r"file:///C:\Users\me\opened\doc.html").as_deref(),
            Some(b"/c:/users/me/opened/".as_slice())
        );
        assert_eq!(
            file_read_scope("file:///C:/Users/me/报告/doc.html"),
            file_read_scope("file:///C:/Users/me/%E6%8A%A5%E5%91%8A/doc.html"),
            "raw and percent-encoded UTF-8 normalize to the same scope"
        );
        for uri in [
            // Drive roots and bare roots.
            "file:///C:/a.pdf",
            "file:///c:/a.pdf",
            "file://localhost/C:/a.pdf",
            "file:///C:/",
            "file:///C:",
            "file:///C://a.pdf",
            "file:///C:/%2f/a.pdf",
            "file:///C:/%5c/a.pdf",
            "file:///",
            "file:///a.pdf",
            "file:///tmp/x/a.pdf",
            "file://localhost/a.pdf",
            "file://localhost/",
            "file://localhost",
            // Remote / UNC / device paths.
            "file://server/share/a.html",
            "file://127.0.0.1/c$/a.html",
            "file:////server/share/a.html",
            r"file:///\\server\share\a.html",
            "file:///%5c%5cserver%5cshare/a.html",
            r"file:///\\?\C:\Users\me\opened\doc.html",
            r"file:///\\.\C:\Users\me\opened\doc.html",
            // Dot/space segments (raw, percent-encoded, forward and backslash).
            "file:///C:/tmp/x/../../a.pdf",
            "file:///C:/tmp/x/./a.pdf",
            "file:///C:/tmp/x/%2e%2e/%2E%2E/a.pdf",
            "file:///C:/tmp/x/.%2e/a.pdf",
            "file:///C:/tmp/x/..%2f..%2fWindows/a.pdf",
            "file:///C:/tmp/x/..%2F/a.pdf",
            "file:///C:/tmp/x/..%5csecret.txt",
            "file:///C:/tmp/x/..%5Csecret.txt",
            "file:///C:/tmp/x/%5c..%5csecret.txt",
            r"file:///C:/tmp/x\..\secret.txt",
            "file:///C:/tmp/x/..",
            "file:///C:/tmp/x/.",
            "file:///C:/tmp/x/..%20/secret.txt",
            "file:///C:/tmp/x/..%20./secret.txt",
            "file:///C:/tmp/x/.%20./secret.txt",
            "file://localhost/C:/tmp/../a.pdf",
            "file:///C:/tmp/../a.pdf#page=2",
            // Control characters and malformed / non-file URLs.
            "file:///C:/tmp/x/a%00.pdf",
            "file:C:/tmp/x/a.pdf",
            "file:/C:/tmp/x/a.pdf",
            "http://127.0.0.1:8790/file/raw/m1/a.pdf",
            "https://example.com/a.pdf",
            "about:blank",
            r"C:\tmp\b.pdf",
            "/tmp/b.pdf",
            "",
        ] {
            assert_eq!(file_read_scope(uri), None, "{uri}");
        }
    }

    #[test]
    fn a_web_view_opens_only_files_in_the_folder_it_was_given() {
        let dir = file_read_scope("file:///C:/Users/me/opened/doc.html").unwrap();
        let native = nsh_engine::Access::all();
        let go = |loaded: Option<&[u8]>, url: &str| {
            navigation_allowed(Some(&native), None, None, loaded, None, url)
        };
        for url in [
            "file:///C:/Users/me/opened/doc.html",
            "file:///c:/Users/me/opened/doc.html",
            "file:///C:/USERS/ME/OPENED/other.html",
            "file:///C:/Users/me/opened/doc.html#page=2",
            "FILE:///C:/Users/me/opened/doc.html",
            "file://localhost/C:/Users/me/opened/doc.html",
            "file:///C%3A/Users/me/opened/other.html",
            "file:///C:/Users/me/opened/sub/c.html?x=1",
            r"file:///C:/Users/me/opened\sub\c.html",
            "file:///C:/Users/me/opened/",
        ] {
            assert!(go(Some(&dir), url), "same folder: {url}");
        }
        for url in [
            "file:///C:/Users/me/secret.txt",
            "file:///C:/Windows/win.ini",
            "file://localhost/C:/Windows/win.ini",
            "file:///D:/Users/me/opened/doc.html",
            "file://server/C:/Users/me/opened/doc.html",
            "file://127.0.0.1/c$/Users/me/opened/doc.html",
            "file:////server/share/doc.html",
            "file:///C:/Users/me/opened/../secret.txt",
            "file:///C:/Users/me/opened/%2e%2e/secret.txt",
            "file:///C:/Users/me/opened/..%5csecret.txt",
            "file:///C:/Users/me/opened/%5c..%5csecret.txt",
            r"file:///C:/Users/me/opened\..\secret.txt",
            "file:///C:/Users/me/opened/..%20./secret.txt",
            "file:///C:/Users/me/opened/.%20./secret.txt",
            "file:///C:/Users/me/opened/sub/../../secret.txt",
            "file:///C:/Users/me/opened2/doc.html",
            "file:///C:/Users/me/opened",
            "file:C:/Users/me/opened/doc.html",
            " file:///C:/Users/me/opened/doc.html",
        ] {
            assert!(!go(Some(&dir), url), "outside the folder: {url}");
        }
        // A web view that loaded no file refuses every `file://` navigation,
        // even when `access` is unrestricted or unknown.
        assert!(!go(None, "file:///C:/Users/me/opened/doc.html"));
        assert!(!navigation_allowed(
            None,
            None,
            None,
            None,
            None,
            "file:///C:/Users/me/opened/doc.html"
        ));
        assert!(
            navigation_allowed(
                None,
                None,
                None,
                Some(&dir),
                None,
                "file:///C:/Users/me/opened/doc.html"
            ),
            "unknown access still honors its loaded folder"
        );
        assert!(
            !navigation_allowed(
                None,
                None,
                None,
                Some(&dir),
                None,
                "file:///C:/Windows/win.ini"
            ),
            "unknown access still blocks files outside the folder"
        );

        // Non-file URLs follow the grant and `allowNavigation` as before.
        assert!(go(Some(&dir), "https://example.com/a"));
        assert!(go(None, "about:blank"));
        let granted = nsh_core::access::Capabilities::from_json(
            &serde_json::json!({ "webview": { "hosts": ["example.com"] } }),
        )
        .unwrap();
        let app = nsh_engine::Access {
            declared: granted,
            granted: None,
        };
        assert!(!navigation_allowed(
            Some(&app),
            None,
            None,
            Some(&dir),
            None,
            "https://evil.example/a"
        ));
        assert!(
            navigation_allowed(
                Some(&app),
                None,
                None,
                Some(&dir),
                None,
                "file:///C:/Users/me/opened/doc.html"
            ),
            "an app with webviews enabled may open files in the loaded folder"
        );
        assert!(!navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "file:///C:/Users/me/opened/doc.html"
        ));
        assert!(navigation_allowed(
            Some(&app),
            None,
            None,
            None,
            None,
            "https://example.com/a"
        ));
        // When `capabilities.webview` is not granted at all, `file://` is also
        // refused even if a folder were present.
        let denied = nsh_engine::Access {
            declared: nsh_core::access::Capabilities::default(),
            granted: None,
        };
        assert!(!navigation_allowed(
            Some(&denied),
            None,
            None,
            Some(&dir),
            None,
            "file:///C:/Users/me/opened/doc.html"
        ));
    }

    #[test]
    fn switching_source_clears_the_file_folder_scope() {
        let mut scope = source_file_scope(&WebSource::Uri(
            "file:///C:/Users/me/opened/doc.html".into(),
        ));
        assert_eq!(scope.as_deref(), Some(b"/c:/users/me/opened/".as_slice()));
        let native = nsh_engine::Access::all();
        assert!(navigation_allowed(
            Some(&native),
            None,
            None,
            scope.as_deref(),
            None,
            "file:///C:/Users/me/opened/other.html"
        ));

        // Loading an https URL clears the folder scope.
        scope = source_file_scope(&WebSource::Uri("https://example.com/".into()));
        assert_eq!(scope, None);
        assert!(!navigation_allowed(
            Some(&native),
            None,
            None,
            scope.as_deref(),
            None,
            "file:///C:/Users/me/opened/other.html"
        ));

        // Inline HTML (with or without a `file://` base URL) and `None` grant
        // no folder scope.
        assert_eq!(
            source_file_scope(&WebSource::Html {
                html: "<p>hi</p>".into(),
                base_url: None,
            }),
            None
        );
        assert_eq!(
            source_file_scope(&WebSource::Html {
                html: "<p>hi</p>".into(),
                base_url: Some("file:///C:/Users/me/opened/doc.html".into()),
            }),
            None
        );
        assert_eq!(source_file_scope(&WebSource::None), None);
    }

    #[test]
    fn shutdown_marks_closing_clears_rebind_retry_and_blocks_reentrancy() {
        use nsh_core::{MountItem, ViewKind};

        let surface = Surface::new(Default::default());
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 10,
                kind: ViewKind::WebView,
            },
        );
        let item = crate::native::web_item(&surface, 10).expect("web item");
        assert!(item.is_active());
        assert!(item.composed());

        // While teardown is already in progress (`closing == true`), a
        // re-entrant `shutdown()` must return early instead of racing
        // `finish_close()` mid-teardown.
        let retry_hwnd = HWND(0x1000 as *mut _);
        item.rebind_retry.set((retry_hwnd, 2));
        item.closing.set(true);
        assert!(!item.is_active());
        assert!(!item.composed());
        item.shutdown();
        assert!(!item.closed.get());
        assert_eq!(item.rebind_retry.get(), (retry_hwnd, 2));

        // Normal `shutdown()` marks `closing`, clears `rebind_retry`, and
        // completes `finish_close()`.
        item.closing.set(false);
        item.hovered.set(true);
        item.cursor.set(42);
        item.focused.set(true);
        item.shutdown();
        assert!(item.closing.get());
        assert!(item.closed.get());
        assert!(!item.is_active());
        assert!(!item.composed());
        assert_eq!(item.rebind_retry.get(), (HWND::default(), 0));
        assert!(!item.hovered.get());
        assert_eq!(item.cursor.get(), 0);
        assert!(!item.focused.get());

        // Subsequent teardown calls stay no-ops.
        item.shutdown();
        item.close();
    }

    #[test]
    fn page_and_input_handlers_ignore_closed_closing_and_retired_controllers() {
        use nsh_core::{MountItem, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let setup = |label: &str| {
            let app = crate::app::AppView::new(None, Default::default()).expect(label);
            let surface = app.surface().clone();
            surface.record_events();
            surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 100.0);
            for item in [
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
            ] {
                surface.mounter.borrow_mut().apply(&surface, &item);
            }
            let web_view = surface.view(2).expect("web view");
            {
                let mut state = web_view.state_mut();
                for kind in [
                    EventKind::Load,
                    EventKind::NavigationStateChange,
                    EventKind::Error,
                    EventKind::Message,
                ] {
                    state.events.set(kind, true);
                }
            }
            let custom = surface.view(3).expect("custom view");
            {
                let mut state = custom.state_mut();
                state.frame = crate::geom::rect(0.0, 0.0, 40.0, 20.0);
                state.events.set(EventKind::Press, true);
            }
            let web = crate::native::web_item(&surface, 2).expect("web item");
            web.host.set(Some((ROOT_ID, app.hwnd())));
            (app, surface, custom, web)
        };

        // Baseline: an active controller delivers page, input, cursor, and
        // focus callbacks.
        {
            let (app, surface, custom, web) = setup("active");
            assert!(web.is_active());
            assert!(crate::keyboard::focus_control(&surface, &custom));
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).map(|v| v.id()),
                Some(3)
            );
            let _ = surface.take_events();

            web.on_navigation_completed(
                None,
                Ok(Navigation {
                    url: "https://example.test/".into(),
                    title: "Example".into(),
                    loading: false,
                    can_go_back: false,
                    can_go_forward: false,
                }),
            );
            web.on_navigation_completed(None, Err(13));
            web.on_web_message("hello".into());
            let kinds: Vec<_> = surface
                .take_events()
                .into_iter()
                .map(|(_, kind, _)| kind)
                .collect();
            assert_eq!(
                kinds,
                [
                    EventKind::Load,
                    EventKind::NavigationStateChange,
                    EventKind::Error,
                    EventKind::Message,
                ]
            );

            web.on_cursor_changed(HCURSOR(0x1234 as *mut _));
            assert_eq!(web.cursor.get(), 0x1234);

            web.on_got_focus();
            assert!(web.focused.get());
            assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());

            web.on_lost_focus();
            assert!(!web.focused.get());

            web.focused.set(true);
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
            assert!(!web.focused.get());

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }

        // Inactive states (closed, closing, retired): callbacks that emit page
        // events or acquire/change cursor or focus must be ignored, while
        // `LostFocus` still clears stale `focused` state.
        for (label, deactivate) in [
            ("closed", (|w: &WebItem| w.closed.set(true)) as fn(&WebItem)),
            (
                "closing",
                (|w: &WebItem| w.closing.set(true)) as fn(&WebItem),
            ),
            (
                "retired",
                (|w: &WebItem| w.retired.set(true)) as fn(&WebItem),
            ),
        ] {
            let (app, surface, custom, web) = setup(label);
            assert!(crate::keyboard::focus_control(&surface, &custom));
            let _ = surface.take_events();

            // Pre-seed hover and cursor so any unguarded callback would mutate
            // `cursor` or invoke `SetCursor`.
            web.hovered.set(true);
            web.cursor.set(0x1111);
            deactivate(&web);
            assert!(!web.is_active(), "{label}: expected inactive");

            web.on_navigation_completed(
                None,
                Ok(Navigation {
                    url: "https://example.test/".into(),
                    title: "Example".into(),
                    loading: false,
                    can_go_back: false,
                    can_go_forward: false,
                }),
            );
            web.on_navigation_completed(None, Err(13));
            web.on_web_message("stale".into());
            assert!(
                surface.take_events().is_empty(),
                "{label}: inactive controller must emit no page events"
            );

            web.on_cursor_changed(HCURSOR(0x2222 as *mut _));
            assert_eq!(
                web.cursor.get(),
                0x1111,
                "{label}: inactive controller must not update cursor"
            );

            web.on_got_focus();
            assert!(
                !web.focused.get(),
                "{label}: inactive controller must not mark focused"
            );
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).map(|v| v.id()),
                Some(3),
                "{label}: inactive controller must not blur active NSH focus"
            );

            web.focused.set(true);
            web.on_lost_focus();
            assert!(
                !web.focused.get(),
                "{label}: LostFocus must still clear stale focus state"
            );

            web.focused.set(true);
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
            assert!(
                web.focused.get(),
                "{label}: inactive controller must not call focus_window"
            );

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }
    }

    #[test]
    fn retired_page_lost_focus_before_close_does_not_steal_window_focus() {
        use nsh_core::{MountItem, ViewKind};
        use windows::{
            Win32::{
                Graphics::Direct2D::Common::D2D_RECT_F,
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD,
                },
            },
            core::w,
        };
        use windows_numerics::Matrix3x2;

        let app = crate::app::AppView::new(None, Default::default()).expect("app view");
        let surface = app.surface().clone();
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 2,
                kind: ViewKind::WebView,
            },
        );
        let web = crate::native::web_item(&surface, 2).expect("web item");
        web.host.set(Some((ROOT_ID, app.hwnd())));
        web.at.set(Some(crate::compose::Placement {
            matrix: Matrix3x2::translation(0.0, 0.0),
            size: (100, 50),
            clip: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 100.0,
                bottom: 50.0,
            },
            radii: [0.0; 4],
            continuous: false,
            alpha: 1.0,
        }));
        web.focused.set(true);

        // Retiring while an exit animation still places the view keeps the
        // controller open until the animation finishes.
        web.retire();
        assert!(web.retired.get());
        assert!(!web.closed.get());

        // Focus moves to another control in the window while the retired page
        // finishes animating out, and WebView2 reports `LostFocus`.
        // SAFETY: temporary child window owned by this test's hidden host window.
        let child = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD,
                0,
                0,
                40,
                20,
                Some(app.hwnd()),
                None,
                None,
                None,
            )
            .expect("child edit")
        };
        // SAFETY: focusing this test thread's own child window.
        unsafe {
            let _ = SetFocus(Some(child));
            assert_eq!(GetFocus(), child);
        }

        web.on_lost_focus();
        assert!(!web.focused.get());

        // When the exit animation ends and closes the page, `finish_close()`
        // must not call `focus_window()` and steal Win32 focus from `child`.
        web.at.set(None);
        web.close();
        assert!(web.closed.get());
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, child);

        // SAFETY: destroys this test's own windows.
        let _ = unsafe { DestroyWindow(child) };
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    fn pump_thread_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        let mut msg = MSG::default();
        // SAFETY: dispatching messages taken from this thread's queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn make_child_edit(parent: HWND) -> HWND {
        use windows::{
            Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD},
            core::w,
        };
        // SAFETY: temporary child window owned by this test's hidden host window.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD,
                0,
                0,
                40,
                20,
                Some(parent),
                None,
                None,
                None,
            )
            .expect("child edit")
        }
    }

    #[test]
    fn got_and_lost_focus_sync_keyboard_state_and_events() {
        use nsh_core::{InputConfig, MountItem, ViewKind, ViewProps, tailwind::state};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::app::AppView::new(None, Default::default()).expect("app view");
        let surface = app.surface().clone();
        surface.record_events();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 300.0, 200.0);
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
            MountItem::Frame {
                id: 2,
                frame: crate::geom::rect(0.0, 0.0, 100.0, 30.0),
            },
            MountItem::Input {
                id: 2,
                config: Box::new(InputConfig::default()),
            },
            MountItem::Create {
                id: 3,
                kind: ViewKind::WebView,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            MountItem::Frame {
                id: 3,
                frame: crate::geom::rect(0.0, 40.0, 100.0, 50.0),
            },
            MountItem::Create {
                id: 4,
                kind: ViewKind::View,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            MountItem::Frame {
                id: 4,
                frame: crate::geom::rect(0.0, 100.0, 100.0, 30.0),
            },
        ] {
            surface.mounter.borrow_mut().apply(&surface, &item);
        }
        let field = surface.view(2).expect("input view");
        let web_view = surface.view(3).expect("web view");
        let custom = surface.view(4).expect("custom view");
        for view in [&field, &web_view, &custom] {
            let mut s = view.state_mut();
            s.tracked |= state::FOCUSED;
            s.events.set(EventKind::Focus, true);
            s.events.set(EventKind::Blur, true);
        }
        custom.state_mut().events.set(EventKind::Press, true);
        let web = crate::native::web_item(&surface, 3).expect("web item");
        web.host.set(Some((ROOT_ID, app.hwnd())));

        // Focusing the web view via `GotFocus` blurs the previously focused
        // custom view, records the web view in `keyboard`, sets `FOCUSED`, and
        // emits `Focus` once.
        assert!(crate::keyboard::focus_control(&surface, &custom));
        let _ = surface.take_events();
        web.on_got_focus();
        assert!(web.focused.get());
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        assert_ne!(web_view.state().states & state::FOCUSED, 0);
        assert_eq!(custom.state().states & state::FOCUSED, 0);
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(4, EventKind::Blur), (3, EventKind::Focus)]);

        // A repeated `GotFocus` while already focused emits no duplicate event.
        web.on_got_focus();
        assert!(surface.take_events().is_empty());

        // Clicking into the web view while a text input is focused blurs the
        // input and focuses the web view.
        crate::text_input::focus(&field);
        assert_eq!(crate::text_input::focused(&surface).as_ref(), Some(&field));
        let _ = surface.take_events();
        web.on_got_focus();
        assert!(crate::text_input::focused(&surface).is_none());
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(2, EventKind::Blur), (3, EventKind::Focus)]);

        // `LostFocus` clears `focused`, clears `keyboard` focus and `FOCUSED`,
        // emits `Blur` once, and never steals Win32 focus back from the target
        // control.
        let child = make_child_edit(app.hwnd());
        // SAFETY: focusing this test thread's own child window.
        unsafe {
            let _ = SetFocus(Some(child));
            assert_eq!(GetFocus(), child);
        }
        web.on_lost_focus();
        assert!(!web.focused.get());
        assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());
        assert_eq!(web_view.state().states & state::FOCUSED, 0);
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, child);
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(3, EventKind::Blur)]);

        // A second `LostFocus` is a no-op with no duplicate `Blur`.
        web.on_lost_focus();
        assert!(surface.take_events().is_empty());

        // `focusable={false}` opts the web view out of `keyboard` focus while
        // still blurring any previously focused NSH view on `GotFocus`.
        let props = ViewProps {
            focusable: Some(false),
            ..ViewProps::default()
        };
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::ViewProps {
                id: 3,
                props: Box::new(props),
            },
        );
        assert!(!crate::keyboard::is_stop(&web_view));
        assert!(crate::keyboard::focus_control(&surface, &custom));
        let _ = surface.take_events();
        web.on_got_focus();
        assert!(web.focused.get());
        assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(4, EventKind::Blur)]);

        // SAFETY: destroys this test's own windows.
        let _ = unsafe { DestroyWindow(child) };
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn hosted_focus_and_blur_integrate_with_keyboard_and_close() {
        use nsh_core::{MountItem, ViewKind, tailwind::state};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        assert_eq!(
            move_focus_reason(FocusDirection::Forward),
            COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT
        );
        assert_eq!(
            move_focus_reason(FocusDirection::Backward),
            COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS
        );
        assert_eq!(
            move_focus_reason(FocusDirection::Programmatic),
            COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC
        );

        let app = crate::app::AppView::new(None, Default::default()).expect("app view");
        let surface = app.surface().clone();
        surface.record_events();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 300.0, 200.0);
        for item in [
            MountItem::Create {
                id: 2,
                kind: ViewKind::View,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            MountItem::Frame {
                id: 2,
                frame: crate::geom::rect(0.0, 0.0, 100.0, 30.0),
            },
            MountItem::Create {
                id: 3,
                kind: ViewKind::WebView,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            MountItem::Frame {
                id: 3,
                frame: crate::geom::rect(0.0, 40.0, 100.0, 50.0),
            },
            MountItem::Create {
                id: 4,
                kind: ViewKind::View,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            MountItem::Frame {
                id: 4,
                frame: crate::geom::rect(0.0, 100.0, 100.0, 30.0),
            },
        ] {
            surface.mounter.borrow_mut().apply(&surface, &item);
        }
        let before = surface.view(2).expect("before view");
        let web_view = surface.view(3).expect("web view");
        let after = surface.view(4).expect("after view");
        before.state_mut().events.set(EventKind::Press, true);
        after.state_mut().events.set(EventKind::Press, true);
        {
            let mut s = web_view.state_mut();
            s.tracked |= state::FOCUSED;
            s.events.set(EventKind::Focus, true);
            s.events.set(EventKind::Blur, true);
        }
        let web = crate::native::web_item(&surface, 3).expect("web item");
        web.host.set(Some((ROOT_ID, app.hwnd())));

        // `ref.focus()` (`keyboard::focus_control`) focuses the web view once
        // and calls `Hosted::focus(Programmatic)`.
        assert!(crate::keyboard::focus_control(&surface, &web_view));
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        assert_ne!(web_view.state().states & state::FOCUSED, 0);
        assert_eq!(web.pending_focus.get(), Some(FocusDirection::Programmatic));
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(3, EventKind::Focus)]);

        // WebView2's `GotFocus` after `Hosted::focus` must neither blur the
        // web view nor emit a duplicate `Focus`.
        web.on_got_focus();
        assert!(web.focused.get());
        assert_eq!(web.pending_focus.get(), None);
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        assert!(surface.take_events().is_empty());

        // `ref.blur()` (`keyboard::blur`) calls `Hosted::blur()`, returning
        // Win32 focus from WebView2's child window to the host window and
        // emitting `Blur` once.
        let child = make_child_edit(app.hwnd());
        // SAFETY: focusing this test thread's own child window.
        unsafe {
            let _ = SetFocus(Some(child));
            assert_eq!(GetFocus(), child);
        }
        crate::keyboard::blur(&surface, &web_view);
        assert!(!web.focused.get());
        assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());
        assert_eq!(web_view.state().states & state::FOCUSED, 0);
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, app.hwnd());
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(3, EventKind::Blur)]);

        // A delayed `LostFocus` after `Hosted::blur` emits no duplicate `Blur`.
        web.on_lost_focus();
        assert!(surface.take_events().is_empty());

        // When `web.focused` is false (another child window holds Win32 focus),
        // `Hosted::blur` must not steal focus away from that child window.
        assert!(crate::keyboard::focus_control(&surface, &web_view));
        assert!(!web.focused.get());
        // SAFETY: focusing this test thread's own child window.
        unsafe {
            let _ = SetFocus(Some(child));
            assert_eq!(GetFocus(), child);
        }
        crate::keyboard::blur(&surface, &web_view);
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, child);
        let _ = surface.take_events();

        // Tab and Shift+Tab enter the web view with `Forward` and `Backward`.
        assert!(crate::keyboard::focus_control(&surface, &before));
        assert!(crate::input::tab_from(&surface, None, false));
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        assert_eq!(web.pending_focus.get(), Some(FocusDirection::Forward));

        assert!(crate::keyboard::focus_control(&surface, &after));
        assert!(crate::input::tab_from(&surface, None, true));
        assert_eq!(
            crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&web_view)
        );
        assert_eq!(web.pending_focus.get(), Some(FocusDirection::Backward));

        // Closing a focused web view clears `keyboard` focus without emitting
        // a JS `Blur`, clears `pending_focus`, and returns Win32 focus.
        web.focused.set(true);
        // SAFETY: focusing this test thread's own child window.
        unsafe {
            let _ = SetFocus(Some(child));
            assert_eq!(GetFocus(), child);
        }
        let _ = surface.take_events();
        web.close();
        assert!(web.closed.get());
        assert!(!web.focused.get());
        assert_eq!(web.pending_focus.get(), None);
        assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, app.hwnd());
        assert!(surface.take_events().is_empty());

        // SAFETY: destroys this test's own windows.
        let _ = unsafe { DestroyWindow(child) };
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn move_focus_requested_hands_off_forward_backward_and_wrap_around() {
        use nsh_core::{InputConfig, MountItem, ViewKind, tailwind::state};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        // 1. Forward (`Next`) and backward (`Previous`) hand-off to siblings.
        {
            let app = crate::app::AppView::new(None, Default::default()).expect("app view");
            let surface = app.surface().clone();
            surface.record_events();
            surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 300.0, 240.0);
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
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 100.0, 30.0),
                },
                MountItem::Input {
                    id: 2,
                    config: Box::new(InputConfig::default()),
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: crate::geom::rect(0.0, 40.0, 100.0, 50.0),
                },
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 4,
                    before: None,
                },
                MountItem::Frame {
                    id: 4,
                    frame: crate::geom::rect(0.0, 100.0, 100.0, 30.0),
                },
                MountItem::Create {
                    id: 5,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 5,
                    before: None,
                },
                MountItem::Frame {
                    id: 5,
                    frame: crate::geom::rect(0.0, 140.0, 100.0, 30.0),
                },
            ] {
                surface.mounter.borrow_mut().apply(&surface, &item);
            }
            let before = surface.view(2).expect("before input");
            let web_view = surface.view(3).expect("web view");
            let after = surface.view(4).expect("after view");
            let extra = surface.view(5).expect("extra view");
            after.state_mut().events.set(EventKind::Press, true);
            extra.state_mut().events.set(EventKind::Press, true);
            for view in [&web_view, &after, &extra] {
                let mut s = view.state_mut();
                s.tracked |= state::FOCUSED;
                s.events.set(EventKind::Focus, true);
                s.events.set(EventKind::Blur, true);
            }
            let web = crate::native::web_item(&surface, 3).expect("web item");
            web.host.set(Some((ROOT_ID, app.hwnd())));

            // Forward Tab out of the web view moves focus to `after`.
            web.on_got_focus();
            let _ = surface.take_events();
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
            assert!(!web.focused.get());
            assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());
            pump_thread_messages();
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
                Some(&after)
            );
            assert_ne!(after.state().states & state::FOCUSED, 0);
            let events: Vec<_> = surface
                .take_events()
                .into_iter()
                .map(|(id, kind, _)| (id, kind))
                .collect();
            assert_eq!(events, [(3, EventKind::Blur), (4, EventKind::Focus)]);

            // Backward Shift+Tab out of the web view moves focus to `before`
            // (a text input).
            web.on_got_focus();
            let _ = surface.take_events();
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS);
            pump_thread_messages();
            assert_eq!(
                crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
                Some(&before)
            );
            assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());

            // If another view takes focus before the posted hand-off runs,
            // `hand_off_focus` leaves that new focus untouched.
            web.on_got_focus();
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
            assert!(crate::keyboard::focus_control(&surface, &extra));
            pump_thread_messages();
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
                Some(&extra)
            );

            // Inactive web view ignores `MoveFocusRequested` completely.
            web.retired.set(true);
            web.focused.set(true);
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
            pump_thread_messages();
            assert!(web.focused.get());
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
                Some(&extra)
            );

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }

        // 2. Wrap-around when the web view is the only Tab stop in its window.
        {
            let app = crate::app::AppView::new(None, Default::default()).expect("wrap app");
            let surface = app.surface().clone();
            surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 100.0);
            for item in [
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 200.0, 100.0),
                },
            ] {
                surface.mounter.borrow_mut().apply(&surface, &item);
            }
            let web_view = surface.view(2).expect("solo web view");
            let web = crate::native::web_item(&surface, 2).expect("solo web item");
            web.host.set(Some((ROOT_ID, app.hwnd())));

            web.on_got_focus();
            web.on_move_focus_requested(COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS);
            pump_thread_messages();
            assert_eq!(
                crate::keyboard::focused_in(&surface, ROOT_ID).as_ref(),
                Some(&web_view)
            );
            assert_eq!(web.pending_focus.get(), Some(FocusDirection::Backward));

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }
    }

    #[test]
    fn view_style_background_change_updates_web_item_background() {
        use nsh_core::{MountItem, ViewKind, ViewStyle};

        let surface = Surface::new(Default::default());
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(
                &surface,
                &MountItem::Create {
                    id: 10,
                    kind: ViewKind::WebView,
                },
            );
            m.apply(
                &surface,
                &MountItem::Create {
                    id: 11,
                    kind: ViewKind::View,
                },
            );
        }
        let web = match surface.native.hosts.borrow().get(&10) {
            Some(super::super::Host::Web(w)) => w.clone(),
            _ => panic!("expected WebItem host for node 10"),
        };
        assert_eq!(web.background.get(), Color::TRANSPARENT);

        let apply_bg = |id: NodeId, background_color: Color| {
            surface.mounter.borrow_mut().apply(
                &surface,
                &MountItem::ViewStyle {
                    id,
                    style: Box::new(ViewStyle {
                        background_color,
                        ..Default::default()
                    }),
                },
            );
        };

        let light = Color::rgba(255, 255, 255, 255);
        let dark = Color::rgba(24, 24, 27, 255);
        let translucent = Color::rgba(24, 24, 27, 128);

        // Style changes update WebItem::background without requiring WebProps updates.
        apply_bg(10, light);
        assert_eq!(web.background.get(), light);

        apply_bg(10, dark);
        assert_eq!(web.background.get(), dark);

        apply_bg(10, Color::TRANSPARENT);
        assert_eq!(web.background.get(), Color::TRANSPARENT);

        apply_bg(10, translucent);
        assert_eq!(web.background.get(), translucent);

        // Non-WebView background updates leave the web view untouched.
        apply_bg(11, light);
        assert_eq!(web.background.get(), translucent);

        // Closing or closed web views ignore subsequent style updates.
        web.closing.set(true);
        apply_bg(10, light);
        assert_eq!(web.background.get(), translucent);

        web.closing.set(false);
        web.closed.set(true);
        apply_bg(10, dark);
        assert_eq!(web.background.get(), translucent);
    }

    #[test]
    fn background_update_transitions_and_noop() {
        use nsh_core::ViewKind;

        let surface = Surface::new(Default::default());
        let view = NshView::new(20, ViewKind::WebView);
        let web = WebItem::new(&surface, &view);
        let rgba = |c: COREWEBVIEW2_COLOR| (c.A, c.R, c.G, c.B);

        // Transparent -> translucent both map to transparent (0, 0, 0, 0): no-op.
        let translucent = Color::rgba(255, 0, 0, 128);
        assert!(web.update_background(translucent).is_none());
        assert_eq!(web.background.get(), translucent);

        // Translucent -> opaque color A transitions to color A.
        let color_a = Color::rgba(250, 250, 250, 255);
        assert_eq!(
            web.update_background(color_a).map(rgba),
            Some((255, 250, 250, 250))
        );
        assert_eq!(web.background.get(), color_a);

        // Unchanged color A -> color A is a no-op.
        assert!(web.update_background(color_a).is_none());
        assert_eq!(web.background.get(), color_a);

        // Opaque color A -> opaque color B transitions to color B.
        let color_b = Color::rgba(18, 22, 30, 255);
        assert_eq!(
            web.update_background(color_b).map(rgba),
            Some((255, 18, 22, 30))
        );
        assert_eq!(web.background.get(), color_b);

        // Opaque color B -> transparent transitions to (0, 0, 0, 0).
        assert_eq!(
            web.update_background(Color::TRANSPARENT).map(rgba),
            Some((0, 0, 0, 0))
        );
        assert_eq!(web.background.get(), Color::TRANSPARENT);

        // Transparent -> opaque -> translucent transitions back to transparent.
        assert_eq!(
            web.update_background(color_a).map(rgba),
            Some((255, 250, 250, 250))
        );
        assert_eq!(
            web.update_background(translucent).map(rgba),
            Some((0, 0, 0, 0))
        );
        assert_eq!(web.background.get(), translucent);

        // Closing and closed guards suppress updates and keep cached state.
        web.closing.set(true);
        assert!(web.update_background(color_b).is_none());
        assert_eq!(web.background.get(), translucent);

        web.closing.set(false);
        web.closed.set(true);
        assert!(web.update_background(color_a).is_none());
        assert_eq!(web.background.get(), translucent);
    }

    #[test]
    fn place_updates_rasterization_scale_when_bounds_stay_equal() {
        let rect = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let same = plan_place(Some(rect), Some(rect), 1.0, 1.0);
        assert!(same.is_noop());

        // DPI changed from 100% to 200% while the device-pixel bounds stayed
        // identical: update only `RasterizationScale`, not bounds/visibility.
        let dpi_changed = plan_place(Some(rect), Some(rect), 1.0, 2.0);
        assert!(!dpi_changed.is_noop());
        assert_eq!(
            dpi_changed,
            PlaceUpdate {
                set_scale: Some(2.0),
                set_bounds: None,
                set_visible: None,
                notify_position: false,
                release_focus: false,
            }
        );
    }

    #[test]
    fn place_handles_visibility_and_bounds_transitions() {
        let r1 = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let r2 = RECT {
            left: 20,
            top: 40,
            right: 420,
            bottom: 340,
        };

        // Hidden before and still hidden: no-op even if scale differs.
        assert!(plan_place(None, None, 1.0, 2.0).is_noop());

        // Hidden -> visible: set scale (when changed), bounds and visible, without move notify.
        assert_eq!(
            plan_place(None, Some(r1), 0.0, 1.5),
            PlaceUpdate {
                set_scale: Some(1.5),
                set_bounds: Some(r1),
                set_visible: Some(true),
                notify_position: false,
                release_focus: false,
            }
        );
        assert_eq!(
            plan_place(None, Some(r1), 1.5, 1.5),
            PlaceUpdate {
                set_scale: None,
                set_bounds: Some(r1),
                set_visible: Some(true),
                notify_position: false,
                release_focus: false,
            }
        );

        // Visible -> moved/resized at same scale: update bounds and notify position.
        assert_eq!(
            plan_place(Some(r1), Some(r2), 1.5, 1.5),
            PlaceUpdate {
                set_scale: None,
                set_bounds: Some(r2),
                set_visible: None,
                notify_position: true,
                release_focus: false,
            }
        );

        // Visible -> moved/resized at new scale: update scale, bounds and notify position.
        assert_eq!(
            plan_place(Some(r1), Some(r2), 1.5, 2.0),
            PlaceUpdate {
                set_scale: Some(2.0),
                set_bounds: Some(r2),
                set_visible: None,
                notify_position: true,
                release_focus: false,
            }
        );

        // Visible -> hidden: hide and release focus without updating scale.
        assert_eq!(
            plan_place(Some(r1), None, 1.5, 2.0),
            PlaceUpdate {
                set_scale: None,
                set_bounds: None,
                set_visible: Some(false),
                notify_position: false,
                release_focus: true,
            }
        );
    }

    #[test]
    fn window_pos_moved_checks_swp_nomove_flag() {
        use windows::Win32::{
            Foundation::LPARAM,
            UI::WindowsAndMessaging::{
                SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
                WINDOWPOS,
            },
        };

        assert!(crate::window::window_pos_moved(SET_WINDOW_POS_FLAGS(0)));
        assert!(crate::window::window_pos_moved(SWP_NOSIZE | SWP_NOZORDER));
        assert!(!crate::window::window_pos_moved(SWP_NOMOVE));
        assert!(!crate::window::window_pos_moved(
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
        ));

        // Null `lparam` is safely ignored.
        assert!(!crate::window::lparam_window_moved(LPARAM(0)));

        let moved = WINDOWPOS {
            flags: SWP_NOSIZE | SWP_NOZORDER,
            ..Default::default()
        };
        assert!(crate::window::lparam_window_moved(LPARAM(
            std::ptr::from_ref(&moved) as isize
        )));

        let unmoved = WINDOWPOS {
            flags: SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            ..Default::default()
        };
        assert!(!crate::window::lparam_window_moved(LPARAM(
            std::ptr::from_ref(&unmoved) as isize
        )));
    }

    #[test]
    fn process_failed_emits_webview_terminated_for_fatal_process_exits() {
        use nsh_core::{MountItem, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        for (kind, expected_message) in [
            (
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
                "The web content process terminated",
            ),
            (
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
                "The browser process terminated",
            ),
        ] {
            let app = crate::app::AppView::new(None, Default::default()).expect("app view");
            let surface = app.surface().clone();
            surface.record_events();
            surface.mounter.borrow_mut().apply(
                &surface,
                &MountItem::Create {
                    id: 2,
                    kind: ViewKind::WebView,
                },
            );
            surface
                .view(2)
                .expect("web view")
                .state_mut()
                .events
                .set(EventKind::Error, true);
            let web = crate::native::web_item(&surface, 2).expect("web item");
            let _ = surface.take_events();

            web.on_process_failed(kind);
            assert!(
                web.evaluations.is_process_gone(),
                "fatal ProcessFailed ({}) must abort pending evaluations",
                kind.0
            );
            let events = surface.take_events();
            assert_eq!(
                events.len(),
                1,
                "expected one Error event for kind {}",
                kind.0
            );
            let (node_id, event_kind, payload) = &events[0];
            assert_eq!(*node_id, 2);
            assert_eq!(*event_kind, EventKind::Error);
            assert_eq!(
                *payload,
                EventPayload::Map(vec![
                    ("message", PayloadValue::Str(expected_message.into())),
                    (
                        "code",
                        PayloadValue::Str(nsh_core::element::codes::WEBVIEW_TERMINATED.into()),
                    ),
                ])
            );

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }
    }

    #[test]
    fn process_failed_ignores_non_fatal_and_auxiliary_process_failures() {
        use nsh_core::{MountItem, ViewKind};
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
            COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
        };
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::app::AppView::new(None, Default::default()).expect("app view");
        let surface = app.surface().clone();
        surface.record_events();
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 2,
                kind: ViewKind::WebView,
            },
        );
        surface
            .view(2)
            .expect("web view")
            .state_mut()
            .events
            .set(EventKind::Error, true);
        let web = crate::native::web_item(&surface, 2).expect("web item");
        let _ = surface.take_events();

        for kind in [
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
        ] {
            web.on_process_failed(kind);
            assert!(
                !web.evaluations.is_process_gone(),
                "non-fatal/auxiliary ProcessFailed ({}) must not mark process gone",
                kind.0
            );
            assert!(
                surface.take_events().is_empty(),
                "non-fatal/auxiliary ProcessFailed ({}) must not emit ERR_NSH_WEBVIEW_TERMINATED",
                kind.0
            );
        }

        // SAFETY: destroys this test's own hidden host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn process_failed_aborts_evaluations_without_emitting_when_inactive() {
        use nsh_core::{MountItem, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        for (label, deactivate) in [
            ("closed", (|w: &WebItem| w.closed.set(true)) as fn(&WebItem)),
            (
                "closing",
                (|w: &WebItem| w.closing.set(true)) as fn(&WebItem),
            ),
            (
                "retired",
                (|w: &WebItem| w.retired.set(true)) as fn(&WebItem),
            ),
        ] {
            let app = crate::app::AppView::new(None, Default::default()).expect("app view");
            let surface = app.surface().clone();
            surface.record_events();
            surface.mounter.borrow_mut().apply(
                &surface,
                &MountItem::Create {
                    id: 2,
                    kind: ViewKind::WebView,
                },
            );
            surface
                .view(2)
                .expect("web view")
                .state_mut()
                .events
                .set(EventKind::Error, true);
            let web = crate::native::web_item(&surface, 2).expect("web item");
            let _ = surface.take_events();

            deactivate(&web);
            web.on_process_failed(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED);
            assert!(
                web.evaluations.is_process_gone(),
                "{label}: ProcessFailed must still abort pending evaluations"
            );
            assert!(
                surface.take_events().is_empty(),
                "{label}: inactive controller must not emit ERR_NSH_WEBVIEW_TERMINATED"
            );

            // SAFETY: destroys this test's own hidden host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }
    }

    /// Asks for `folder`'s environment and waits for the answer (`None`
    /// where the WebView2 runtime is not installed).
    fn wait_for_environment(folder: &str) -> Option<ICoreWebView2Environment> {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };

        let answer = Rc::new(RefCell::new(None));
        let slot = answer.clone();
        with_environment(folder, move |env| *slot.borrow_mut() = Some(env));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let mut msg = MSG::default();
            // SAFETY: a message loop on the test's own thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            if let Some(env) = answer.borrow_mut().take() {
                return env;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "WebView2 did not answer"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn dropping_the_last_surface_releases_the_environments() {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

        let folder =
            std::env::temp_dir().join(format!("nsh-test-environment-{}", std::process::id()));
        let profile = folder.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            // SAFETY: the test's own thread, paired below.
            unsafe { OleInitialize(None) }.expect("OLE");
            // Twice: a web view opened after the release gets an environment.
            for _ in 0..2 {
                let surface = Surface::new(nsh_core::platform::Environment::default());
                let made = wait_for_environment(&profile).is_some();
                ENVIRONMENTS.with_borrow(|envs| match envs.get(&profile) {
                    Some(EnvState::Ready(_)) => assert!(made),
                    Some(EnvState::Failed) => assert!(!made),
                    _ => panic!("the answer is kept"),
                });
                drop(surface);
                assert!(ENVIRONMENTS.with_borrow(HashMap::is_empty));
            }
            // SAFETY: pairs the call above; the environments are gone.
            unsafe { OleUninitialize() };
        })
        .join()
        .expect("isolated WebView2 thread panicked");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn an_environment_made_after_the_last_surface_is_not_kept() {
        std::thread::spawn(|| {
            let surface = Surface::new(nsh_core::platform::Environment::default());
            let called = Rc::new(Cell::new(0));
            let wait = || {
                let called = called.clone();
                EnvState::Pending(vec![Box::new(move |_| called.set(called.get() + 1))])
            };
            ENVIRONMENTS.with_borrow_mut(|envs| envs.insert("p".into(), wait()));
            drop(surface);
            assert!(answer_environment("p", None).is_empty());
            assert!(ENVIRONMENTS.with_borrow(HashMap::is_empty));

            // While a surface waits, its answer is kept and handed over once.
            ENVIRONMENTS.with_borrow_mut(|envs| envs.insert("p".into(), wait()));
            for f in answer_environment("p", None) {
                f(None);
            }
            assert_eq!(called.get(), 1);
            assert!(answer_environment("p", None).is_empty());
            assert!(
                ENVIRONMENTS.with_borrow(|envs| matches!(envs.get("p"), Some(EnvState::Failed)))
            );
        })
        .join()
        .expect("isolated environment thread panicked");
    }

    fn test_web_item() -> (Rc<Surface>, Rc<WebItem>) {
        use nsh_core::{MountItem, ViewKind};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.record_events();
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 2,
                kind: ViewKind::WebView,
            },
        );
        let item = crate::native::web_item(&surface, 2).expect("mounted web view");
        (surface, item)
    }

    fn set_events(surface: &Rc<Surface>, kinds: &[EventKind]) {
        use nsh_core::{EventMask, MountItem};

        let mut events = EventMask::default();
        for &kind in kinds {
            events.set(kind, true);
        }
        surface
            .mounter
            .borrow_mut()
            .apply(surface, &MountItem::Events { id: 2, events });
    }

    fn seed_loaded_state(item: &WebItem, props: WebProps) {
        *item.props.borrow_mut() = Some(props.clone());
        *item.applied.borrow_mut() = Some(props);
        *item.html.borrow_mut() = Some(HtmlDocument::new(
            "https://example.com/".to_owned(),
            Arc::from("<p>hi</p>"),
        ));
        *item.html_filter.borrow_mut() = Some(HtmlFilter {
            filter: "https://example.com/".to_owned(),
            token: 7,
        });
        *item.inline_html.borrow_mut() = Some(Arc::from("<p>inline</p>"));
        *item.file.borrow_mut() = Some(b"/c:/users/me/opened/".to_vec());
        let mut scripts = item.scripts.borrow_mut();
        let generation = scripts.generation();
        assert_eq!(
            scripts.finish(generation, true, "script-1".to_owned()),
            None
        );
        let mut scroll = item.scroll_script.borrow_mut();
        let generation = scroll.generation();
        assert_eq!(scroll.finish(generation, true, "scroll-1".to_owned()), None);
    }

    fn assert_blanked_state(item: &WebItem) {
        assert!(item.downloads_blank.get());
        assert!(item.applied.borrow().is_none());
        assert!(item.html.borrow().is_none());
        assert!(item.html_filter.borrow().is_none());
        assert!(item.inline_html.borrow().is_none());
        assert!(item.file.borrow().is_none());
        assert!(item.scripts.borrow().ids.is_empty());
        assert!(item.scroll_script.borrow().id.is_none());
    }

    fn assert_unavailable_error(surface: &Surface) {
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, 2);
        assert_eq!(events[0].1, EventKind::Error);
        assert_eq!(
            events[0].2,
            EventPayload::Map(vec![
                (
                    "message",
                    PayloadValue::Str(
                        "this WebView2 runtime cannot hold downloads for the app".to_owned(),
                    ),
                ),
                (
                    "code",
                    PayloadValue::Str(nsh_core::element::codes::UNAVAILABLE.into()),
                ),
            ])
        );
    }

    #[test]
    fn downloads_guard_triggers_for_defer_downloads_and_download_listeners() {
        // 1. `defer_downloads == true` without listeners trips the guard when
        //    WebView2 cannot report downloads.
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error]);
        let defer_props = WebProps {
            defer_downloads: true,
            ..WebProps::default()
        };
        seed_loaded_state(&item, defer_props);
        assert!(item.wants_downloads());
        assert!(item.guard_unavailable_downloads(None));
        assert_blanked_state(&item);
        assert_unavailable_error(&surface);

        // 2. `EventKind::Download` with `defer_downloads == false` also trips
        //    the guard.
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error, EventKind::Download]);
        seed_loaded_state(&item, WebProps::default());
        assert!(item.wants_downloads());
        assert!(item.guard_unavailable_downloads(None));
        assert_blanked_state(&item);
        assert_unavailable_error(&surface);

        // 3. `EventKind::DownloadPending` with `defer_downloads == false` also
        //    trips the guard.
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error, EventKind::DownloadPending]);
        seed_loaded_state(&item, WebProps::default());
        assert!(item.wants_downloads());
        assert!(item.guard_unavailable_downloads(None));
        assert_blanked_state(&item);
        assert_unavailable_error(&surface);

        // 4. Without `defer_downloads` or download listeners, the guard does
        //    not trip even when `downloads_supported` is false.
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error]);
        seed_loaded_state(&item, WebProps::default());
        assert!(!item.wants_downloads());
        assert!(!item.guard_unavailable_downloads(None));
        assert!(!item.downloads_blank.get());
        assert!(item.applied.borrow().is_some());
        assert!(item.html.borrow().is_some());
        assert!(item.inline_html.borrow().is_some());
        assert!(item.file.borrow().is_some());
        assert_eq!(item.scripts.borrow().ids.len(), 1);
        assert!(item.scroll_script.borrow().id.is_some());
        assert!(surface.take_events().is_empty());

        // 5. When the runtime supports downloads, the guard never trips even
        //    with both `defer_downloads` and download listeners enabled.
        let (surface, item) = test_web_item();
        item.downloads_supported.set(true);
        set_events(
            &surface,
            &[
                EventKind::Error,
                EventKind::Download,
                EventKind::DownloadPending,
            ],
        );
        let defer_props = WebProps {
            defer_downloads: true,
            ..WebProps::default()
        };
        seed_loaded_state(&item, defer_props);
        assert!(item.wants_downloads());
        assert!(!item.guard_unavailable_downloads(None));
        assert!(!item.downloads_blank.get());
        assert!(item.applied.borrow().is_some());
        assert!(surface.take_events().is_empty());
    }

    #[test]
    fn download_listener_changes_blank_and_unblank_when_unsupported() {
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error]);
        seed_loaded_state(&item, WebProps::default());

        // Unrelated event changes leave a non-downloading page untouched.
        set_events(&surface, &[EventKind::Error, EventKind::Load]);
        item.apply_download_listener_change(None);
        assert!(!item.downloads_blank.get());
        assert!(item.applied.borrow().is_some());
        assert!(surface.take_events().is_empty());

        // Attaching `Download` on an unsupported runtime blanks the page and
        // reports the error once.
        set_events(&surface, &[EventKind::Error, EventKind::Download]);
        item.apply_download_listener_change(None);
        assert_blanked_state(&item);
        assert_unavailable_error(&surface);

        // Changing unrelated listeners while still holding downloads does not
        // emit a duplicate error.
        set_events(
            &surface,
            &[EventKind::Error, EventKind::Download, EventKind::Load],
        );
        item.apply_download_listener_change(None);
        assert!(item.downloads_blank.get());
        assert!(surface.take_events().is_empty());

        // Switching to `DownloadPending` keeps the page blanked without
        // emitting a duplicate error.
        set_events(&surface, &[EventKind::Error, EventKind::DownloadPending]);
        item.apply_download_listener_change(None);
        assert!(item.downloads_blank.get());
        assert!(surface.take_events().is_empty());

        // Removing all download listeners clears the blank state.
        set_events(&surface, &[EventKind::Error]);
        item.apply_download_listener_change(None);
        assert!(!item.downloads_blank.get());
        assert!(surface.take_events().is_empty());
    }

    #[test]
    fn allows_default_downloads_for_granted_hosts_origins_and_page_content() {
        let access = |json: &str| nsh_engine::Access {
            declared: nsh_engine::Capabilities::from_json(&serde_json::from_str(json).unwrap())
                .unwrap(),
            granted: None,
        };
        let app = access(r#"{ "webview": { "hosts": ["example.com"] } }"#);
        let inline_only = access(r#"{ "webview": {} }"#);
        let with_runtime = access(r#"{ "webview": { "runtimeOrigin": true } }"#);
        let native = nsh_engine::Policy::default().access();
        let none = access("{}");
        let hosts = WebHosts::parse(&["127.0.0.1"]).unwrap();
        let empty_hosts = WebHosts::default();
        let origin = WebOrigin::parse("http://127.0.0.1:8001").unwrap();

        // Unrestricted and unknown capabilities allow web hosts unless
        // narrowed by `allowNavigation`.
        assert!(allows_default_download(
            None,
            None,
            None,
            None,
            "https://anything.test/archive.zip"
        ));
        assert!(allows_default_download(
            Some(&native),
            None,
            None,
            None,
            "https://anything.test/archive.zip"
        ));
        assert!(allows_default_download(
            Some(&native),
            None,
            Some(&hosts),
            None,
            "http://127.0.0.1:8001/file.bin"
        ));
        assert!(!allows_default_download(
            Some(&native),
            None,
            Some(&hosts),
            None,
            "https://anything.test/archive.zip"
        ));
        assert!(!allows_default_download(
            None,
            None,
            Some(&hosts),
            None,
            "http://127.0.0.1.evil.test/file.bin"
        ));

        // Restricted `webview.hosts` allows only matching hosts and is still
        // narrowed by `allowNavigation`.
        assert!(allows_default_download(
            Some(&app),
            None,
            None,
            None,
            "https://example.com/report.pdf"
        ));
        assert!(!allows_default_download(
            Some(&app),
            None,
            None,
            None,
            "https://other.test/payload.bin"
        ));
        assert!(!allows_default_download(
            Some(&app),
            None,
            Some(&hosts),
            None,
            "https://example.com/report.pdf"
        ));
        assert!(!allows_default_download(
            Some(&app),
            None,
            Some(&empty_hosts),
            None,
            "https://example.com/report.pdf"
        ));

        // `allowOrigin` works with `runtimeOrigin` and is still narrowed by
        // `allowNavigation`.
        assert!(allows_default_download(
            Some(&with_runtime),
            Some(&origin),
            None,
            None,
            "http://127.0.0.1:8001/export.csv"
        ));
        assert!(allows_default_download(
            Some(&with_runtime),
            Some(&origin),
            Some(&hosts),
            None,
            "http://127.0.0.1:8001/export.csv"
        ));
        assert!(!allows_default_download(
            Some(&with_runtime),
            Some(&origin),
            None,
            None,
            "http://127.0.0.1:8002/export.csv"
        ));
        assert!(!allows_default_download(
            Some(&with_runtime),
            Some(&origin),
            Some(&empty_hosts),
            None,
            "http://127.0.0.1:8001/export.csv"
        ));
        assert!(!allows_default_download(
            Some(&app),
            Some(&origin),
            None,
            None,
            "http://127.0.0.1:8001/export.csv"
        ));

        // Page-owned `data:` and `blob:` downloads reach no host and stay
        // allowed whenever web views are granted, even under empty
        // `allowNavigation`, but are denied when web views are disabled.
        for url in [
            "data:text/plain,hello",
            "DATA:application/pdf;base64,JVBERi0=",
            "blob:https://example.com/uuid",
            "BLOB:https://other.test/uuid",
            "blob:null/uuid",
        ] {
            assert!(
                allows_default_download(None, None, Some(&empty_hosts), None, url),
                "unknown access should allow page content: {url}"
            );
            assert!(
                allows_default_download(Some(&native), None, Some(&empty_hosts), None, url),
                "unrestricted access should allow page content: {url}"
            );
            assert!(
                allows_default_download(Some(&app), None, Some(&empty_hosts), None, url),
                "host-restricted webview grant should allow page content: {url}"
            );
            assert!(
                allows_default_download(Some(&inline_only), None, Some(&empty_hosts), None, url),
                "inline-only webview grant should allow page content: {url}"
            );
            assert!(
                !allows_default_download(Some(&none), None, None, None, url),
                "disabled webviews must refuse page content: {url}"
            );
        }

        // Non-web schemes and malformed `data:`/`blob:` prefixes are refused.
        for url in [
            " data:text/plain,hello",
            " blob:https://example.com/uuid",
            "javascript:alert(1)",
            "custom://host/file",
        ] {
            assert!(
                !allows_default_download(Some(&app), None, None, None, url),
                "restricted grant must refuse {url}"
            );
            assert!(
                !allows_default_download(Some(&native), None, None, None, url),
                "unrestricted grant must refuse {url}"
            );
        }

        // Disabled webviews refuse web hosts too.
        assert!(!allows_default_download(
            Some(&none),
            None,
            None,
            None,
            "https://example.com/report.pdf"
        ));

        // Empty URLs always fail closed, even when access is unrestricted or
        // unknown.
        assert!(!allows_default_download(None, None, None, None, ""));
        assert!(!allows_default_download(
            Some(&native),
            None,
            None,
            None,
            ""
        ));
        assert!(!allows_default_download(Some(&app), None, None, None, ""));
        assert!(!allows_default_download(
            Some(&with_runtime),
            Some(&origin),
            Some(&hosts),
            None,
            ""
        ));
        assert!(!allows_default_download(Some(&none), None, None, None, ""));
    }

    #[test]
    fn allows_default_downloads_for_local_files_only_inside_loaded_folder() {
        let dir = file_read_scope("file:///C:/Users/me/opened/doc.html").unwrap();
        let native = nsh_engine::Access::all();
        let app = nsh_engine::Access {
            declared: nsh_engine::Capabilities::from_json(
                &serde_json::json!({ "webview": { "hosts": ["example.com"] } }),
            )
            .unwrap(),
            granted: None,
        };
        let denied = nsh_engine::Access {
            declared: nsh_engine::Capabilities::default(),
            granted: None,
        };

        for url in [
            "file:///C:/Users/me/opened/report.pdf",
            "file:///C:/Users/me/opened/sub/data.csv",
            "file://localhost/C:/Users/me/opened/report.pdf",
        ] {
            assert!(
                allows_default_download(None, None, None, Some(&dir), url),
                "unknown access should allow in-folder file: {url}"
            );
            assert!(
                allows_default_download(Some(&native), None, None, Some(&dir), url),
                "unrestricted access should allow in-folder file: {url}"
            );
            assert!(
                allows_default_download(Some(&app), None, None, Some(&dir), url),
                "webview grant should allow in-folder file: {url}"
            );
            assert!(
                !allows_default_download(Some(&native), None, None, None, url),
                "missing folder scope must refuse file: {url}"
            );
            assert!(
                !allows_default_download(None, None, None, None, url),
                "unknown access without folder scope must refuse file: {url}"
            );
            assert!(
                !allows_default_download(Some(&denied), None, None, Some(&dir), url),
                "disabled webviews must refuse file: {url}"
            );
        }

        for url in [
            "file:///C:/Users/me/secret.txt",
            "file:///C:/Windows/win.ini",
            "file:///C:/Users/me/opened/../secret.txt",
            "file://server/share/file.txt",
        ] {
            assert!(
                !allows_default_download(None, None, None, Some(&dir), url),
                "unknown access must refuse out-of-folder file: {url}"
            );
            assert!(
                !allows_default_download(Some(&native), None, None, Some(&dir), url),
                "unrestricted access must refuse out-of-folder file: {url}"
            );
            assert!(
                !allows_default_download(Some(&app), None, None, Some(&dir), url),
                "webview grant must refuse out-of-folder file: {url}"
            );
        }

        assert!(!allows_default_download(
            Some(&native),
            None,
            None,
            Some(&dir),
            ""
        ));
    }

    #[test]
    fn navigation_failure_emits_error_event() {
        use windows::Win32::Foundation::E_INVALIDARG;

        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.mounter.borrow_mut().apply(
            &surface,
            &nsh_core::MountItem::Create {
                id: 7,
                kind: nsh_core::ViewKind::WebView,
            },
        );
        let web = super::super::web_item(&surface, 7).expect("web item");

        // Without an `onError` listener, failures emit nothing.
        let err = windows::core::Error::new(E_INVALIDARG, "invalid load URL");
        web.emit_navigation_result(Err(err));
        assert!(surface.take_events().is_empty());

        // With an `onError` listener, `Ok(())` stays silent while `Err` emits
        // `EventKind::Error` with `err.message()`.
        surface
            .view(7)
            .expect("web view")
            .state_mut()
            .events
            .set(EventKind::Error, true);
        web.emit_navigation_result(Ok(()));
        assert!(surface.take_events().is_empty());

        let err = windows::core::Error::new(E_INVALIDARG, "invalid load URL");
        let expected = err.message();
        web.emit_navigation_result(Err(err));
        assert_eq!(
            surface.take_events(),
            vec![(7, EventKind::Error, error(expected))]
        );
    }

    #[test]
    fn load_uri_updates_source_state_and_restores_on_failure() {
        use windows::Win32::Foundation::E_INVALIDARG;

        let surface = Surface::new(Default::default());
        surface.mounter.borrow_mut().apply(
            &surface,
            &nsh_core::MountItem::Create {
                id: 8,
                kind: nsh_core::ViewKind::WebView,
            },
        );
        let web = super::super::web_item(&surface, 8).expect("web item");

        *web.html.borrow_mut() = Some(HtmlDocument::new(
            "https://base.example/".into(),
            "<p>base</p>".into(),
        ));
        *web.html_filter.borrow_mut() = Some(HtmlFilter {
            filter: "https://base.example/".into(),
            token: 11,
        });
        *web.inline_html.borrow_mut() = Some("<p>inline</p>".into());
        *web.file.borrow_mut() = file_read_scope("file:///C:/Users/me/opened/doc.html");
        let scheme = WebUrlScheme::new("app-assets", |request| request.fail()).unwrap();
        *web.page_schemes.borrow_mut() = vec![scheme];
        let assets = AppPage::opened("app-assets://app/", &web.page_schemes.borrow());
        assert_ne!(assets, AppPage::default());
        *web.app_page.borrow_mut() = assets.clone();

        // Loading a web URI clears stale HTML and file scope before the
        // navigation runs and removes the filter on success.
        let result = web.navigate_uri("https://next.example/", || {
            assert!(web.html.borrow().is_none());
            assert!(web.inline_html.borrow().is_none());
            assert!(web.file.borrow().is_none());
            assert_eq!(*web.app_page.borrow(), AppPage::default());
            Ok(())
        });
        assert!(result.is_ok());
        assert!(web.html.borrow().is_none());
        assert!(web.html_filter.borrow().is_none());
        assert!(web.inline_html.borrow().is_none());
        assert!(web.file.borrow().is_none());

        // Loading a local `file://` URI updates the folder scope on success.
        let result = web.navigate_uri("file:///C:/Users/me/other/page.html", || {
            assert_eq!(
                web.file.borrow().as_deref(),
                Some(b"/c:/users/me/other/".as_slice())
            );
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(
            web.file.borrow().as_deref(),
            Some(b"/c:/users/me/other/".as_slice())
        );

        // Loading a page of a scheme the web view serves opens the scheme.
        let result = web.navigate_uri("app-assets://app/", || {
            assert_eq!(*web.app_page.borrow(), assets);
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(*web.app_page.borrow(), assets);

        // A failed navigation restores prior source state and keeps the active
        // filter so a rejected `file://` load does not leak a folder scope to
        // the current page.
        let expected_html = HtmlDocument::new("https://base.example/".into(), "<p>base</p>".into());
        let expected_filter = HtmlFilter {
            filter: "https://base.example/".into(),
            token: 12,
        };
        *web.html.borrow_mut() = Some(expected_html.clone());
        *web.html_filter.borrow_mut() = Some(expected_filter.clone());
        *web.inline_html.borrow_mut() = Some("<p>inline</p>".into());
        *web.file.borrow_mut() = None;
        let result = web.navigate_uri("file:///C:/Users/me/secret/doc.html", || {
            Err(windows::core::Error::new(E_INVALIDARG, "rejected"))
        });
        assert!(result.is_err());
        assert_eq!(web.html.borrow().as_ref(), Some(&expected_html));
        assert_eq!(web.html_filter.borrow().as_ref(), Some(&expected_filter));
        assert_eq!(web.inline_html.borrow().as_deref(), Some("<p>inline</p>"));
        assert!(web.file.borrow().is_none());
        assert_eq!(*web.app_page.borrow(), assets);

        // If the view started closing during the navigation call, failure does
        // not restore stale state onto the closing item and drops the filter.
        let result = web.navigate_uri("https://next.example/", || {
            web.closing.set(true);
            Err(windows::core::Error::new(E_INVALIDARG, "closing"))
        });
        assert!(result.is_err());
        assert!(web.html.borrow().is_none());
        assert!(web.html_filter.borrow().is_none());
        assert!(web.inline_html.borrow().is_none());
        assert!(web.file.borrow().is_none());
    }

    #[test]
    fn queued_evaluations_drop_cancelled_requests_and_preserve_other_commands() {
        let mut queued = vec![
            Command::Reload,
            Command::Evaluate {
                request: 1,
                script: "1 + 1".into(),
            },
            Command::PostMessage("hello".into()),
            Command::CancelEvaluate { request: 1 },
            Command::Evaluate {
                request: 2,
                script: "2 + 2".into(),
            },
            Command::Evaluate {
                request: 3,
                script: "3 + 3".into(),
            },
        ];

        let pending = take_queued_evaluations(&mut queued);
        assert_eq!(pending, vec![2, 3]);
        assert_eq!(queued.len(), 2);
        assert!(matches!(queued[0], Command::Reload));
        assert!(matches!(&queued[1], Command::PostMessage(msg) if msg == "hello"));
    }

    #[test]
    fn script_slots_accept_current_generation_and_reject_stale_ones() {
        let mut slots = ScriptSlots::default();
        let (gen1, drained) = slots.reset();
        assert!(drained.is_empty());
        assert_eq!(slots.finish(gen1, true, "s1-before".into()), None);
        assert_eq!(slots.finish(gen1, true, "s1-after".into()), None);

        let (gen2, drained) = slots.reset();
        assert_ne!(gen1, gen2);
        assert_eq!(drained, vec!["s1-before", "s1-after"]);

        // Superseded registrations from `gen1` are signaled for immediate removal.
        assert_eq!(
            slots.finish(gen1, true, "s1-late".into()),
            Some("s1-late".into())
        );

        // Current generation registrations are stored and unaffected by older completions.
        assert_eq!(slots.finish(gen2, true, "s2".into()), None);
        assert_eq!(
            slots.finish(gen1, true, "s1-straggler".into()),
            Some("s1-straggler".into())
        );

        let (_, drained) = slots.reset();
        assert_eq!(drained, vec!["s2"]);
    }

    #[test]
    fn scroll_script_slot_rejects_stale_registration_after_rapid_toggle() {
        let mut slot = ScriptSlot::default();
        // Rapid `scrollable: false -> true` before the first async registration finishes.
        let (gen_off, drained) = slot.reset();
        assert_eq!(drained, None);
        let (gen_on, drained) = slot.reset();
        assert_ne!(gen_off, gen_on);
        assert_eq!(drained, None);
        assert_eq!(
            slot.finish(gen_off, true, "scroll-1".into()),
            Some("scroll-1".into())
        );
        assert_eq!(slot.reset().1, None);

        // Rapid `scrollable: false -> true -> false` with out-of-order completion.
        let (gen_a, _) = slot.reset();
        let _ = slot.reset();
        let (gen_b, _) = slot.reset();
        assert_eq!(slot.finish(gen_b, true, "scroll-b".into()), None);
        assert_eq!(
            slot.finish(gen_a, true, "scroll-a".into()),
            Some("scroll-a".into())
        );
        assert_eq!(slot.reset().1.as_deref(), Some("scroll-b"));
    }

    #[test]
    fn script_registrations_are_rejected_after_blank_or_close() {
        let mut scripts = ScriptSlots::default();
        let mut scroll = ScriptSlot::default();
        let (scripts_gen, _) = scripts.reset();
        let (scroll_gen, _) = scroll.reset();

        // Clearing on `downloads_blank` or `close` invalidates in-flight callbacks.
        assert!(scripts.reset().1.is_empty());
        assert_eq!(scroll.reset().1, None);
        assert_eq!(
            scripts.finish(scripts_gen, false, "doc-1".into()),
            Some("doc-1".into())
        );
        assert_eq!(
            scroll.finish(scroll_gen, false, "scroll-1".into()),
            Some("scroll-1".into())
        );
        assert!(scripts.reset().1.is_empty());
        assert_eq!(scroll.reset().1, None);

        // Even a matching generation is rejected once the page is closing or blank.
        let (scripts_gen, _) = scripts.reset();
        let (scroll_gen, _) = scroll.reset();
        assert_eq!(
            scripts.finish(scripts_gen, false, "doc-2".into()),
            Some("doc-2".into())
        );
        assert_eq!(
            scroll.finish(scroll_gen, false, "scroll-2".into()),
            Some("scroll-2".into())
        );
        assert!(scripts.reset().1.is_empty());
        assert_eq!(scroll.reset().1, None);
    }

    #[test]
    fn script_slots_track_pending_counts_across_generations_and_failures() {
        let mut slots = ScriptSlots::default();
        assert!(!slots.is_pending());

        let (gen1, _) = slots.reset();
        slots.begin(gen1, 2);
        assert!(slots.is_pending());

        // First script completes; second is still in flight.
        assert_eq!(slots.finish(gen1, true, "before-1".into()), None);
        assert!(slots.is_pending());

        // A failed completion still settles its pending slot so navigation is
        // never blocked.
        slots.fail(gen1);
        assert!(!slots.is_pending());

        // Replacing scripts resets pending state; stale completions from `gen1`
        // are removed without decrementing `gen2`'s pending count.
        let (gen2, drained) = slots.reset();
        assert_eq!(drained, vec!["before-1"]);
        slots.begin(gen2, 1);
        assert!(slots.is_pending());
        assert_eq!(
            slots.finish(gen1, true, "late-1".into()),
            Some("late-1".into())
        );
        slots.fail(gen1);
        assert!(slots.is_pending());

        assert_eq!(slots.finish(gen2, true, "before-2".into()), None);
        assert!(!slots.is_pending());
    }

    #[test]
    fn scroll_script_slot_tracks_pending_state_across_toggles_and_failures() {
        let mut slot = ScriptSlot::default();
        assert!(!slot.is_pending());

        let (gen1, _) = slot.reset();
        slot.begin(gen1);
        assert!(slot.is_pending());

        // Toggling `scrollable` back to true cancels pending wait immediately.
        let (gen2, _) = slot.reset();
        assert_ne!(gen1, gen2);
        assert!(!slot.is_pending());

        // Re-enabling scroll lock starts `gen3`; stale `gen1` completion or
        // failure must not clear `gen3`'s pending state.
        let (gen3, _) = slot.reset();
        slot.begin(gen3);
        assert_eq!(
            slot.finish(gen1, true, "stale-scroll".into()),
            Some("stale-scroll".into())
        );
        slot.fail(gen1);
        assert!(slot.is_pending());

        // A failed registration for `gen3` clears its pending flag.
        slot.fail(gen3);
        assert!(!slot.is_pending());
    }

    #[test]
    fn pending_actions_coalesce_adjacent_navigations_and_preserve_command_order() {
        let mut queue = PendingActions::default();
        assert!(queue.is_empty());

        queue.push_navigation(WebSource::Uri("https://example.test/v1".into()));
        queue.push_navigation(WebSource::Uri("https://example.test/v2".into()));
        queue.push_command(Command::Reload);
        queue.push_navigation(WebSource::Uri("https://example.test/v3".into()));

        assert!(matches!(
            queue.pop_front(),
            Some(PendingAction::Navigate(WebSource::Uri(uri))) if &*uri == "https://example.test/v2"
        ));
        assert!(matches!(
            queue.pop_front(),
            Some(PendingAction::Command(Command::Reload))
        ));
        assert!(matches!(
            queue.pop_front(),
            Some(PendingAction::Navigate(WebSource::Uri(uri))) if &*uri == "https://example.test/v3"
        ));
        assert!(queue.is_empty());
    }

    #[test]
    fn pending_actions_cancel_and_drain_evaluations_without_dropping_navigations() {
        let mut queue = PendingActions::default();
        queue.push_navigation(WebSource::Uri("https://example.test/".into()));
        queue.push_command(Command::Evaluate {
            request: 10,
            script: "1".into(),
        });
        queue.push_command(Command::Evaluate {
            request: 11,
            script: "2".into(),
        });
        queue.push_command(Command::Reload);

        assert!(queue.cancel_evaluation(10));
        assert!(!queue.cancel_evaluation(99));
        assert_eq!(queue.take_evaluations(), vec![11]);
        assert!(matches!(
            queue.pop_front(),
            Some(PendingAction::Navigate(WebSource::Uri(uri))) if &*uri == "https://example.test/"
        ));
        assert!(matches!(
            queue.pop_front(),
            Some(PendingAction::Command(Command::Reload))
        ));
        assert!(queue.is_empty());
    }

    #[test]
    fn web_item_script_gate_defers_until_bridge_user_and_scroll_scripts_settle() {
        let (_surface, item) = test_web_item();
        assert!(!item.scripts_pending());
        assert!(!item.should_defer_actions());

        item.bridge_pending.set(true);
        let (scripts_gen, _) = item.scripts.borrow_mut().reset();
        item.scripts.borrow_mut().begin(scripts_gen, 1);
        let (scroll_gen, _) = item.scroll_script.borrow_mut().reset();
        item.scroll_script.borrow_mut().begin(scroll_gen);

        assert!(item.scripts_pending());
        assert!(item.should_defer_actions());

        item.bridge_pending.set(false);
        assert!(item.scripts_pending());

        assert_eq!(
            item.scripts
                .borrow_mut()
                .finish(scripts_gen, true, "before-1".into()),
            None
        );
        assert!(item.scripts_pending());

        assert_eq!(
            item.scroll_script
                .borrow_mut()
                .finish(scroll_gen, true, "scroll-1".into()),
            None
        );
        assert!(!item.scripts_pending());
        assert!(!item.should_defer_actions());
    }

    #[test]
    fn pending_actions_abort_evaluations_on_disable_blank_retire_and_close() {
        // 1. Disabling scripts rejects deferred `Evaluate` while keeping queued
        //    navigations intact.
        let (surface, item) = test_web_item();
        item.bridge_pending.set(true);
        {
            let mut q = item.pending_actions.borrow_mut();
            q.push_navigation(WebSource::Uri("https://example.test/".into()));
            q.push_command(Command::Evaluate {
                request: 7,
                script: "1 + 1".into(),
            });
        }
        item.fail_pending_evaluations();
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].1, EventKind::WebEvaluation);
        assert!(format!("{:?}", events[0].2).contains("ERR_NSH_WEBVIEW_SCRIPT"));
        assert!(!item.pending_actions.borrow().is_empty());

        // 2. Blanking for unsupported downloads clears deferred actions and
        //    aborts deferred evaluations.
        let (surface, item) = test_web_item();
        set_events(&surface, &[EventKind::Error, EventKind::Download]);
        seed_loaded_state(&item, WebProps::default());
        item.pending_actions
            .borrow_mut()
            .push_navigation(WebSource::Uri("https://example.test/".into()));
        item.pending_actions
            .borrow_mut()
            .push_command(Command::Evaluate {
                request: 8,
                script: "1 + 1".into(),
            });
        assert!(item.guard_unavailable_downloads(None));
        assert!(item.pending_actions.borrow().is_empty());
        let events = surface.take_events();
        assert!(
            events.iter().any(|(_, kind, payload)| {
                *kind == EventKind::WebEvaluation
                    && format!("{payload:?}").contains("ERR_NSH_WEBVIEW_ABORTED")
            }),
            "expected pending evaluation to abort on downloads_blank: {events:?}"
        );

        // 3. `retire` and `close` clear deferred actions and `bridge_pending`.
        let (surface, item) = test_web_item();
        item.bridge_pending.set(true);
        item.pending_actions
            .borrow_mut()
            .push_navigation(WebSource::Uri("https://example.test/".into()));
        item.pending_actions
            .borrow_mut()
            .push_command(Command::Evaluate {
                request: 9,
                script: "1 + 1".into(),
            });
        item.retire();
        assert!(item.pending_actions.borrow().is_empty());
        assert!(!item.bridge_pending.get());
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].1, EventKind::WebEvaluation);
        assert!(format!("{:?}", events[0].2).contains("ERR_NSH_WEBVIEW_ABORTED"));
    }

    #[test]
    fn wheel_delta_round_trips_distinct_vertical_and_horizontal_settings() {
        struct ResetWheelSettings;
        impl Drop for ResetWheelSettings {
            fn drop(&mut self) {
                crate::window::clear_wheel_settings();
            }
        }

        assert_eq!(wheel_delta(5.0 * 16.0, 5.0), 120);
        assert_eq!(wheel_delta(-5.0 * 16.0, 5.0), -120);
        assert_eq!(wheel_delta(2.0 * 16.0, 2.0), 120);
        assert_eq!(wheel_delta(2.0 * 16.0 * 0.25, 2.0), 30);

        let _reset = ResetWheelSettings;
        crate::window::set_wheel_settings_for_test(Some(5.0), Some(2.0));

        let vertical = WheelEvent {
            x: 0.0,
            y: 0.0,
            dx: 0.0,
            dy: -80.0,
            precise: false,
            modifiers: Modifiers::default(),
            time: 0.0,
        };
        assert_eq!(
            wheel_messages(&vertical),
            [
                (COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL, Some(120)),
                (COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, None),
            ]
        );

        let horizontal = WheelEvent {
            dx: 32.0,
            dy: 0.0,
            ..vertical
        };
        assert_eq!(
            wheel_messages(&horizontal),
            [
                (COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL, None),
                (COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, Some(120)),
            ]
        );

        let both = WheelEvent {
            dx: -16.0,
            dy: 40.0,
            precise: true,
            ..vertical
        };
        assert_eq!(
            wheel_messages(&both),
            [
                (COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL, Some(-60)),
                (COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, Some(-60)),
            ]
        );
    }

    #[test]
    fn maps_history_accelerator_keys_and_event_kinds() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
        };

        let none = Modifiers::default();
        let alt = Modifiers { alt: true, ..none };
        let ctrl = Modifiers { ctrl: true, ..none };
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let meta = Modifiers { meta: true, ..none };

        assert_eq!(history_key(VK_BROWSER_BACK, none), Some(History::Back));
        assert_eq!(
            history_key(VK_BROWSER_FORWARD, none),
            Some(History::Forward)
        );
        assert_eq!(history_key(VK_LEFT, alt), Some(History::Back));
        assert_eq!(history_key(VK_RIGHT, alt), Some(History::Forward));

        // Plain arrows, extra modifiers, and unrelated keys do not match.
        assert_eq!(history_key(VK_LEFT, none), None);
        assert_eq!(history_key(VK_RIGHT, none), None);
        for extra in [alt, ctrl, shift, meta] {
            assert_eq!(history_key(VK_BROWSER_BACK, extra), None);
            assert_eq!(history_key(VK_BROWSER_FORWARD, extra), None);
        }
        for extra in [
            Modifiers { ctrl: true, ..alt },
            Modifiers { shift: true, ..alt },
            Modifiers { meta: true, ..alt },
        ] {
            assert_eq!(history_key(VK_LEFT, extra), None);
            assert_eq!(history_key(VK_RIGHT, extra), None);
        }
        assert_eq!(history_key(0x1B, none), None);
        assert_eq!(history_key(0x1B, alt), None);
        assert_eq!(history_key(0x26, alt), None);
        assert_eq!(history_key(0x28, alt), None);
        assert_eq!(history_key(b'A' as u16, alt), None);

        assert!(history_key_event_kind(COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN));
        assert!(history_key_event_kind(
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        ));
        assert!(!history_key_event_kind(COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP));
        assert!(!history_key_event_kind(
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP
        ));

        let menu = COREWEBVIEW2_PHYSICAL_KEY_STATUS {
            IsMenuKeyDown: BOOL(1),
            ..Default::default()
        };
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                u32::from(VK_LEFT),
                menu,
                none,
            ),
            Some(History::Back)
        );
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                u32::from(VK_RIGHT),
                menu,
                none,
            ),
            Some(History::Forward)
        );
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
                u32::from(VK_BROWSER_BACK),
                COREWEBVIEW2_PHYSICAL_KEY_STATUS::default(),
                none,
            ),
            Some(History::Back)
        );
        // `IsMenuKeyDown` folded into Alt rejects Alt+BrowserBack and Ctrl+Alt+Left.
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
                u32::from(VK_BROWSER_BACK),
                menu,
                none,
            ),
            None
        );
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                u32::from(VK_LEFT),
                menu,
                ctrl,
            ),
            None
        );
        // Key-ups, auto-repeats, and out-of-range virtual keys are ignored.
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
                u32::from(VK_LEFT),
                menu,
                none,
            ),
            None
        );
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                u32::from(VK_LEFT),
                COREWEBVIEW2_PHYSICAL_KEY_STATUS {
                    WasKeyDown: BOOL(1),
                    ..menu
                },
                none,
            ),
            None
        );
        assert_eq!(
            accelerator_history_key(
                COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
                u32::MAX,
                COREWEBVIEW2_PHYSICAL_KEY_STATUS::default(),
                none,
            ),
            None
        );

        assert_eq!(history_button(3), Some(History::Back));
        assert_eq!(history_button(4), Some(History::Forward));
        assert_eq!(history_button(0), None);
        assert_eq!(history_button(1), None);
        assert_eq!(history_button(2), None);
    }

    #[test]
    fn plans_history_routing_between_page_and_app() {
        assert_eq!(
            plan_history(true, History::Back, true, false),
            HistoryAction::Page(History::Back)
        );
        assert_eq!(
            plan_history(true, History::Back, true, true),
            HistoryAction::Page(History::Back)
        );
        assert_eq!(
            plan_history(true, History::Back, false, true),
            HistoryAction::AppBack
        );
        assert_eq!(
            plan_history(true, History::Back, false, false),
            HistoryAction::AppBack
        );
        assert_eq!(
            plan_history(true, History::Forward, false, true),
            HistoryAction::Page(History::Forward)
        );
        assert_eq!(
            plan_history(true, History::Forward, true, true),
            HistoryAction::Page(History::Forward)
        );
        assert_eq!(
            plan_history(true, History::Forward, true, false),
            HistoryAction::None
        );
        assert_eq!(
            plan_history(true, History::Forward, false, false),
            HistoryAction::None
        );
        for way in [History::Back, History::Forward] {
            for can_back in [false, true] {
                for can_forward in [false, true] {
                    assert_eq!(
                        plan_history(false, way, can_back, can_forward),
                        HistoryAction::None
                    );
                }
            }
        }
    }

    #[test]
    fn history_back_and_side_buttons_route_to_web_views_window() {
        use nsh_core::{
            AlertDialogRequest, DialogButton, DialogButtonStyle, MountItem, ScreenAnimation,
            ScreenConfig, ViewKind,
        };
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::app::AppView::new(None, Default::default()).expect("app");
        let surface = app.surface();
        surface.record_events();
        surface
            .root
            .state_mut()
            .events
            .set(EventKind::BackPress, true);

        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let _hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);

        let instant = || {
            Box::new(ScreenConfig {
                animation: ScreenAnimation::None,
                ..ScreenConfig::default()
            })
        };
        let bounds = crate::geom::rect(0.0, 0.0, 400.0, 300.0);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 60,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 60,
                    before: None,
                },
                MountItem::Frame {
                    id: 60,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 70,
                    kind: ViewKind::Stack,
                },
                MountItem::Insert {
                    parent: 7,
                    child: 70,
                    before: None,
                },
                MountItem::Frame {
                    id: 70,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 71,
                    kind: ViewKind::Screen,
                },
                MountItem::Insert {
                    parent: 70,
                    child: 71,
                    before: None,
                },
                MountItem::Frame {
                    id: 71,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 72,
                    kind: ViewKind::Screen,
                },
                MountItem::ScreenConfig {
                    id: 72,
                    config: instant(),
                },
                MountItem::Insert {
                    parent: 70,
                    child: 72,
                    before: None,
                },
                MountItem::Frame {
                    id: 72,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 73,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: 72,
                    child: 73,
                    before: None,
                },
                MountItem::Frame {
                    id: 73,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 80,
                    kind: ViewKind::Stack,
                },
                MountItem::Insert {
                    parent: 8,
                    child: 80,
                    before: None,
                },
                MountItem::Frame {
                    id: 80,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 81,
                    kind: ViewKind::Screen,
                },
                MountItem::Insert {
                    parent: 80,
                    child: 81,
                    before: None,
                },
                MountItem::Frame {
                    id: 81,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 82,
                    kind: ViewKind::Screen,
                },
                MountItem::ScreenConfig {
                    id: 82,
                    config: instant(),
                },
                MountItem::Insert {
                    parent: 80,
                    child: 82,
                    before: None,
                },
                MountItem::Frame {
                    id: 82,
                    frame: bounds,
                },
                MountItem::Create {
                    id: 83,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: 82,
                    child: 83,
                    before: None,
                },
                MountItem::Frame {
                    id: 83,
                    frame: bounds,
                },
            ] {
                m.apply(surface, &item);
            }
            m.end_batch(surface);
        }
        let web_main = crate::native::web_item(surface, 60).expect("web_main");
        let web7 = crate::native::web_item(surface, 73).expect("web7");
        let web8 = crate::native::web_item(surface, 83).expect("web8");
        web_main.host.set(Some((ROOT_ID, app.hwnd())));
        web7.host.set(Some((7, hwnd7)));
        // Leave `web8.host` unset to verify fallback to `window_of(surface, view)`.
        let _ = surface.take_events();

        // Inactive, closing, and retired web views ignore history shortcuts.
        web7.retired.set(true);
        assert!(!web7.handle_history(History::Back));
        web7.retired.set(false);
        web7.closing.set(true);
        assert!(!web7.handle_history(History::Back));
        web7.closing.set(false);
        web7.closed.set(true);
        assert!(!web7.handle_history(History::Back));
        web7.closed.set(false);
        assert!(surface.take_events().is_empty());

        // Forward with no page history returns false without emitting events.
        assert!(!web7.handle_history(History::Forward));
        assert!(surface.take_events().is_empty());

        // A covering alert dialog in window 7 blocks history navigation there.
        crate::system::show_dialog(
            surface,
            7,
            &AlertDialogRequest {
                id: 1,
                title: Some("Confirm".into()),
                message: None,
                buttons: vec![DialogButton {
                    text: "OK".into(),
                    style: DialogButtonStyle::Default,
                }],
                cancelable: true,
                sheet: false,
                input: None,
            },
        );
        assert!(web7.dialog_shown());
        assert!(!web8.dialog_shown());
        assert!(!web7.handle_history(History::Back));
        assert!(surface.take_events().is_empty());
        crate::system::clear(surface);
        let _ = surface.take_events();

        // `handle_history(History::Back)` pops window 7's stack without touching
        // window 8 or the main window's `BackPress` listener.
        assert!(web7.handle_history(History::Back));
        let events = surface.take_events();
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 72 && *kind == EventKind::Dismiss),
            "expected window 7 screen 72 Dismiss, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|(id, kind, _)| *id == 82 || *kind == EventKind::BackPress),
            "window 7 back must not affect window 8 or main BackPress: {events:?}"
        );
        assert!(!web7.handle_history(History::Back));

        let mouse = |kind: PointerKind, button: u8| ItemPointer {
            kind,
            x: 10.0,
            y: 10.0,
            clicks: 1,
            modifiers: Modifiers::default(),
            button,
            pointer: 1,
            touch: false,
            pen: false,
        };

        // Mouse back button (`button: 3`) over `web8` routes to window 8's stack,
        // does not mark bit 3 held, and skips the unmatched `Up`.
        assert!(web8.pointer(&mouse(PointerKind::Down, 3)));
        assert_eq!(web8.buttons.get(), 0);
        let events = surface.take_events();
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 82 && *kind == EventKind::Dismiss),
            "expected window 8 screen 82 Dismiss, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::BackPress),
            "window 8 back must not fire main BackPress: {events:?}"
        );
        web8.buttons.set(1 << 0);
        assert!(web8.pointer(&mouse(PointerKind::Up, 3)));
        assert_eq!(web8.buttons.get(), 1 << 0);
        web8.buttons.set(0);

        // Once window 8 has no back target left, mouse back/forward fall through
        // to normal button tracking so web pages listening to buttons 3/4 still
        // receive matching Down and Up events.
        assert!(web8.pointer(&mouse(PointerKind::Down, 3)));
        assert_eq!(web8.buttons.get(), 1 << 3);
        assert!(web8.pointer(&mouse(PointerKind::Up, 3)));
        assert_eq!(web8.buttons.get(), 0);

        assert!(web8.pointer(&mouse(PointerKind::Down, 4)));
        assert_eq!(web8.buttons.get(), 1 << 4);
        assert!(web8.pointer(&mouse(PointerKind::Up, 4)));
        assert_eq!(web8.buttons.get(), 0);

        // A web view in the main window still routes Back to `ROOT_ID`'s
        // `BackPress` listener.
        let _ = surface.take_events();
        assert!(web_main.handle_history(History::Back));
        assert_eq!(
            surface.take_events(),
            vec![(ROOT_ID, EventKind::BackPress, EventPayload::None)]
        );

        crate::system::clear(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroys this test's own hidden host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn accelerator_keys_route_keymap_and_menu_shortcuts_without_stealing_page_typing() {
        use nsh_core::{
            MountItem, ViewKind,
            desktop::{DesktopCommand, MenuAction, MenuItem, MenuRole, Shortcut},
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP;
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{VK_ADD, VK_ESCAPE},
            WindowsAndMessaging::DestroyWindow,
        };

        let app = crate::app::AppView::new(None, Default::default()).expect("app");
        let surface = app.surface();
        surface.record_events();

        let bounds = crate::geom::rect(0.0, 0.0, 600.0, 400.0);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 60,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 60,
                    before: None,
                },
                MountItem::Frame {
                    id: 60,
                    frame: bounds,
                },
            ] {
                m.apply(surface, &item);
            }
        }
        let web = match surface.native.hosts.borrow().get(&60) {
            Some(crate::native::Host::Web(item)) => item.clone(),
            _ => panic!("expected WebView host for node 60"),
        };
        web.on_got_focus();
        assert!(crate::keymap::is_editing(surface, ROOT_ID));

        let bind = |id: u32, spec: &str, when: When| {
            KeyBinding::new(
                id,
                Keystroke::parse(spec, Os::Windows).unwrap(),
                when,
                false,
            )
        };
        crate::keymap::set(
            surface,
            Arc::new(Keymap::new(vec![
                bind(10, "mod+p", When::Always),
                bind(11, "escape", When::Always),
                bind(12, "k", When::NotEditing),
                bind(13, "a", When::Auto),
            ])),
        );
        let menu_action = |id: u32, spec: &str, role: Option<MenuRole>| {
            MenuItem::Action(MenuAction {
                id,
                label: format!("Menu {id}"),
                shortcut: Some(Shortcut::parse(spec, false).unwrap()),
                enabled: true,
                checked: None,
                role,
                when: When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        crate::chrome::command(
            surface,
            &DesktopCommand::SetMenu(Some(
                vec![MenuItem::Submenu {
                    label: "App".into(),
                    enabled: true,
                    items: vec![
                        menu_action(20, "ctrl+w", None),
                        menu_action(21, "ctrl+plus", None),
                        menu_action(22, "ctrl+c", Some(MenuRole::Copy)),
                    ],
                    icon: None,
                    symbol: None,
                    inline: false,
                }]
                .into(),
            )),
        );
        surface.take_events();

        let status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };

        // App keymap shortcuts (`Ctrl+P`, `Escape`) fire when WebView2 is focused.
        assert!(web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            0x50, // 'P'
            status,
            ctrl,
        ));
        assert!(web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            VK_ESCAPE.0 as u32,
            status,
            Modifiers::default(),
        ));
        // App menu shortcuts (`Ctrl+W`, `Ctrl+Numpad+`) also fire.
        assert!(web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            0x57, // 'W'
            status,
            ctrl,
        ));
        assert!(web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            VK_ADD.0 as u32,
            status,
            ctrl,
        ));

        let events = surface.take_events();
        assert!(
            events.iter().any(|(_, kind, payload)| matches!(
                (kind, payload),
                (EventKind::KeyCommand, EventPayload::Value(PayloadValue::Number(n))) if *n == 10.0
            )),
            "expected Ctrl+P KeyCommand(10), got {events:?}"
        );
        assert!(
            events.iter().any(|(_, kind, payload)| matches!(
                (kind, payload),
                (EventKind::KeyCommand, EventPayload::Value(PayloadValue::Number(n))) if *n == 11.0
            )),
            "expected Escape KeyCommand(11), got {events:?}"
        );
        let menu_ids: Vec<u32> = events
            .iter()
            .filter_map(|(_, kind, payload)| match (kind, payload) {
                (EventKind::Menu, EventPayload::Map(map)) => map.iter().find_map(|(k, v)| {
                    (*k == "id").then_some(match v {
                        PayloadValue::Number(n) => *n as u32,
                        _ => 0,
                    })
                }),
                _ => None,
            })
            .collect();
        assert_eq!(menu_ids, vec![20, 21]);

        // Plain typing keys (`NotEditing`, text-editing `Auto`), browser edit role
        // (`Ctrl+C` Copy), and key-up events must fall through to WebView2.
        assert!(!web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            0x4B, // 'K'
            status,
            Modifiers::default(),
        ));
        assert!(!web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            0x41, // 'A'
            status,
            Modifiers::default(),
        ));
        assert!(!web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            0x43, // 'C'
            status,
            ctrl,
        ));
        assert!(!web.handle_accelerator_key(
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
            0x50,
            status,
            ctrl,
        ));
        assert!(surface.take_events().is_empty());

        crate::keymap::clear(surface);
        // SAFETY: destroys this test's own hidden host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn accelerator_key_event_distinguishes_bare_f10_from_alt_f10() {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_F10;

        let bare_status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        let bare = accelerator_key_event(
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
            VK_F10.0 as u32,
            bare_status,
            Modifiers::default(),
        )
        .expect("bare F10 key event");
        assert!(bare.sys);
        assert!(!bare.modifiers.alt);
        assert!(!bare.modifiers.shift);

        let shift_f10 = accelerator_key_event(
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
            VK_F10.0 as u32,
            bare_status,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        )
        .expect("Shift+F10 key event");
        assert!(shift_f10.sys);
        assert!(!shift_f10.modifiers.alt);
        assert!(shift_f10.modifiers.shift);

        let alt_status = COREWEBVIEW2_PHYSICAL_KEY_STATUS {
            IsMenuKeyDown: windows::core::BOOL(1),
            ..Default::default()
        };
        let alt_f10 = accelerator_key_event(
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
            VK_F10.0 as u32,
            alt_status,
            Modifiers::default(),
        )
        .expect("Alt+F10 key event");
        assert!(alt_f10.sys);
        assert!(alt_f10.modifiers.alt);
    }
}

/// The termination message when a WebView2 `ProcessFailed` event ended the
/// page's own process; `None` for non-fatal or auxiliary process failures
/// (unresponsive scripts, subframes, GPU or utility processes) where the
/// top-level document keeps running.
fn process_failed_message(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> Option<&'static str> {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
            Some("The web content process terminated")
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
            Some("The browser process terminated")
        }
        _ => None,
    }
}

/// Removes queued `Evaluate` and `CancelEvaluate` commands and returns the
/// request ids that were still pending (not cancelled by a later
/// `CancelEvaluate` in the same queue), in submission order.
fn take_queued_evaluations(queued: &mut Vec<Command>) -> Vec<u32> {
    let mut pending = Vec::new();
    queued.retain(|cmd| match cmd {
        Command::Evaluate { request, .. } => {
            if !pending.contains(request) {
                pending.push(*request);
            }
            false
        }
        Command::CancelEvaluate { request } => {
            pending.retain(|id| id != request);
            false
        }
        _ => true,
    });
    pending
}

/// WebView2's default background for a view background: it takes only alpha
/// 0 or 255, so anything not fully opaque is fully transparent.
fn default_background(color: Color) -> COREWEBVIEW2_COLOR {
    let (r, g, b, a) = color.to_f64();
    if a < 1.0 {
        return COREWEBVIEW2_COLOR {
            A: 0,
            R: 0,
            G: 0,
            B: 0,
        };
    }
    let byte = |v: f64| (v * 255.0).round() as u8;
    COREWEBVIEW2_COLOR {
        A: 255,
        R: byte(r),
        G: byte(g),
        B: byte(b),
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    #[test]
    fn translucent_backgrounds_are_transparent() {
        let c = default_background(Color::TRANSPARENT);
        assert_eq!((c.A, c.R, c.G, c.B), (0, 0, 0, 0));
        let c = default_background(Color::rgba(255, 0, 0, 128));
        assert_eq!(c.A, 0);
        let c = default_background(Color::rgba(255, 0, 0, 255));
        assert_eq!((c.A, c.R, c.G, c.B), (255, 255, 0, 0));
    }
}
