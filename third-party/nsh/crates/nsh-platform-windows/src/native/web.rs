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
//! the IME itself), which blurs nsh's text fields; a click on nsh content
//! gives it back to the window, and Tab out of the page
//! (`MoveFocusRequested`) too. The page is rasterized at the window's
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
//! folder (`file_read_scope`).
//! Events and their payloads are the iOS ones: `onLoadStart` and
//! `onNavigationStateChange` when a navigation starts, `onLoad` and
//! `onNavigationStateChange` when it completes, `onError` when it fails.
//!
//! - `source.html` with a `baseUrl` navigates to the base URL and answers
//!   that document's request with the HTML (`WebResourceRequested`): the
//!   page's URL and origin are the base URL's and relative URLs resolve
//!   against it, as with `loadHTMLString:baseURL:`. Without a base URL the
//!   HTML is loaded with `NavigateToString`.
//! - `url_scheme`: the URL schemes the app serves are registered on the
//!   environment as it is made and answered per web view
//!   (`super::web_scheme`).
//! - `scrollable={false}`: the wheel goes to the scroll views around the
//!   web view instead of the page, and a style keeps the page's viewport
//!   from scrolling (`overflow: hidden` on its root element) while scripts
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
//! alone. A runtime that cannot report downloads runs only `about:blank`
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
    collections::HashMap,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use nsh_core::{
    Color, Command, EventKind, EventPayload, JsonValue, NodeId, PayloadValue, ROOT_ID, WebProps,
    WebSource,
    access::{WebHosts, WebMedia, WebOrigin},
    webview::{
        self, DownloadEnd, DownloadOffer, DownloadOutcome, WebDownloadSource, WebViewOperation,
        WebViewRequest,
    },
};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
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
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_MOUSE_EVENT_KIND,
        COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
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
        COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
        COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_STATE_ALLOW,
        COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_POINTER_EVENT_KIND,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_WEB_ERROR_STATUS,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, ICoreWebView2, ICoreWebView2_2,
        ICoreWebView2_4, ICoreWebView2_13, ICoreWebView2CompositionController,
        ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2Controller3,
        ICoreWebView2Deferral, ICoreWebView2DownloadOperation,
        ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Environment,
        ICoreWebView2Environment2, ICoreWebView2Environment3, ICoreWebView2Environment10,
        ICoreWebView2ExecuteScriptCompletedHandler, ICoreWebView2Settings2, ICoreWebView2Settings6,
    },
    MoveFocusRequestedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, StateChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            DirectComposition::IDCompositionVisual2,
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_WRAP, IDWriteTextFormat,
            },
            Gdi::ScreenToClient,
        },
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

use super::{Emitter, error};
use crate::{
    compose::{Placement, Portal},
    gfx,
    input::{Modifiers, PointerKind, WheelEvent},
    render::{DrawCx, rect_f},
    surface::Surface,
    view::{Hosted, ItemPointer, NshView},
};

/// Lets pages talk to the app: `window.nsh.postMessage(data)`.
const BRIDGE: &str = "window.nsh = window.nsh || { postMessage: function (data) { window.chrome.webview.postMessage(String(data)); } };";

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
    /// The ids of the app's document scripts (removed when they change).
    scripts: Rc<RefCell<Vec<String>>>,
    /// The id of the document script that keeps the page from scrolling.
    scroll_script: Rc<RefCell<Option<String>>>,
    /// The engine's own user agent (restored when the app's is removed).
    default_agent: RefCell<Option<String>>,
    /// The HTML served at its base URL (`baseUrl`).
    html: RefCell<Option<(String, Arc<str>)>>,
    /// The HTML loaded without a base URL (`NavigateToString`): WebView2
    /// reports that load in `NavigationStarting` as a `data:text/html` URI
    /// carrying this exact document.
    inline_html: RefCell<Option<Arc<str>>>,
    /// The normalized folder path (`/c:/a/b/`) of the `file://` page the app
    /// last loaded here: the only files this web view may open (its pages can
    /// link to each other, never to a file outside it).
    file: RefCell<Option<Vec<u8>>>,
    /// The document requests are watched (for `html`).
    serving: Cell<bool>,
    /// Serves the URL schemes of its first props (`url_scheme`).
    schemes: RefCell<Option<super::web_scheme::SchemeServer>>,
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
            scripts: Rc::default(),
            scroll_script: Rc::default(),
            default_agent: RefCell::new(None),
            html: RefCell::new(None),
            inline_html: RefCell::new(None),
            file: RefCell::new(None),
            serving: Cell::new(false),
            schemes: RefCell::new(None),
            at: Cell::new(None),
            bounds: Cell::new(None),
            raster: Cell::new(0.0),
            background: Cell::new(view.state().style.background_color),
            cursor: Cell::new(0),
            hovered: Cell::new(false),
            focused: Cell::new(false),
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
        if self.closed.get() {
            return false;
        }
        if self.focused.get() {
            self.focus_window();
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
        if next < 3 && !self.closed.get() {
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
        if last_target == owner && attempts >= 3 {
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
            if self.closed.get() {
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
            if self.closed.get() {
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
                *self.portal.borrow_mut() = Some(portal);
                self.host.set(Some((window, hwnd)));
                true
            }
            Err(err) => {
                log::warn!("web view: no composition: {err}");
                self.unavailable("the window cannot compose it");
                false
            }
        }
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
        if self.started.get()
            || self.failed.get()
            || self.closed.get()
            || self.closing.get()
            || !self.bind(surface)
        {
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
        if self.closed.get() || self.closing.get() {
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
                let Some(item) = weak.upgrade().filter(|i| !i.closed.get()) else {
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
            if self.closed.get() || self.closing.get() {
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
            if self.closed.get() || self.closing.get() {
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
            let _ = webview.AddScriptToExecuteOnDocumentCreated(
                &HSTRING::from(BRIDGE),
                None::<&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>,
            );
        }
        self.listen_downloads(&webview);
        self.listen(&webview);
        let props_snapshot = self.props.borrow().clone();
        let env_snapshot = self.env.borrow().clone();
        if let (Some(props), Some(env)) = (props_snapshot.as_ref(), env_snapshot.as_ref()) {
            let schemes = nsh_core::web_resource::merged_url_schemes(&props.url_schemes);
            *self.schemes.borrow_mut() = super::web_scheme::serve(&webview, env, &schemes);
        }
        self.listen_input(&composition, &controller);
        // Re-verify `closed`, `host`, and `portal` before publishing: any of
        // the COM calls above could have pumped teardown or a window move.
        if self.closed.get() || self.closing.get() {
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
        if self.closed.get() || self.closing.get() {
            return;
        }
        let props = self.props.borrow().clone();
        if let Some(props) = props {
            self.apply(&props);
        }
        let queued = std::mem::take(&mut *self.queued.borrow_mut());
        for command in &queued {
            if self.closed.get() || self.closing.get() {
                break;
            }
            self.command(command);
        }
    }

    /// Reports the web view's navigations and messages.
    fn listen(self: &Rc<Self>, webview: &ICoreWebView2) {
        let mut token = 0i64;
        let weak = Rc::downgrade(self);
        let starting = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(item) = weak
                .upgrade()
                .filter(|item| !item.closed.get() && !item.closing.get() && !item.retired.get())
            else {
                // SAFETY: the retained controller has no active page owner.
                return unsafe { args.SetCancel(true) };
            };
            let Some(sender) = sender else { return Ok(()) };
            let mut uri = PWSTR::null();
            // SAFETY: WebView2 calls on the event's live objects.
            let url = unsafe { args.Uri(&mut uri).map(|()| take_pwstr(uri)) }.unwrap_or_default();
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
            let (Some(item), Some(sender), Some(args)) = (weak.upgrade(), sender, args) else {
                return Ok(());
            };
            let mut success = BOOL(0);
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS(0);
            // SAFETY: WebView2 calls on the event's live objects.
            unsafe {
                let _ = args.IsSuccess(&mut success);
                let _ = args.WebErrorStatus(&mut status);
            }
            if success.as_bool() {
                let state = navigation(&sender, false);
                item.emitter.emit(EventKind::Load, || state.payload());
                item.emitter
                    .emit(EventKind::NavigationStateChange, || state.payload());
            } else if let Some(message) = web_error(status.0) {
                item.emitter
                    .emit(EventKind::Error, || error(message.to_owned()));
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let (Some(item), Some(args)) = (weak.upgrade(), args) else {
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
            item.emitter.emit(EventKind::Message, || {
                EventPayload::Map(vec![("data", PayloadValue::Str(data))])
            });
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let permission = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(item) = weak
                .upgrade()
                .filter(|item| !item.closed.get() && !item.closing.get() && !item.retired.get())
            else {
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
        let failed = ProcessFailedEventHandler::create(Box::new(move |_, _| {
            if let Some(item) = weak.upgrade() {
                item.evaluations.process_terminated();
            }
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
            let Some(item) = weak
                .upgrade()
                .filter(|item| !item.closed.get() && !item.closing.get() && !item.retired.get())
            else {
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
        if self.closed.get() || self.retired.get() || self.closing.get() {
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

    /// Follows the page's cursor and keyboard focus.
    fn listen_input(
        self: &Rc<Self>,
        composition: &ICoreWebView2CompositionController,
        controller: &ICoreWebView2Controller,
    ) {
        let mut token = 0i64;
        let weak = Rc::downgrade(self);
        let cursor = CursorChangedEventHandler::create(Box::new(move |sender, _| {
            let (Some(item), Some(sender)) = (weak.upgrade(), sender) else {
                return Ok(());
            };
            let mut handle = HCURSOR::default();
            // SAFETY: a WebView2 getter on the event's live sender.
            if unsafe { sender.Cursor(&mut handle) }.is_ok() {
                item.cursor.set(handle.0 as isize);
                if item.hovered.get() && !handle.is_invalid() {
                    // The window asks for the cursor only when the mouse
                    // moves: show the page's now.
                    // SAFETY: a cursor handle WebView2 just gave.
                    unsafe { SetCursor(Some(handle)) };
                }
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let got = FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(item) = weak.upgrade() {
                item.focused.set(true);
                // The page has the keyboard: nsh's fields give it up, as a
                // text field resigns when a web view becomes first
                // responder.
                if let Some(surface) = item.surface.upgrade() {
                    crate::text_input::blur_all(&surface);
                    // A custom view of the page's window gives it its keys
                    // too.
                    if let Some((window, _)) = item.host.get() {
                        crate::keyboard::blur_window(&surface, window);
                    }
                }
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let lost = FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(item) = weak.upgrade() {
                item.focused.set(false);
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let tab_out = MoveFocusRequestedEventHandler::create(Box::new(move |_, args| {
            if let (Some(item), Some(args)) = (weak.upgrade(), args) {
                item.focus_window();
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
        }
    }

    /// Gives the keyboard back to the window it is in.
    fn focus_window(&self) {
        let Some(hwnd) = self.hwnd() else {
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
        navigation_allowed(
            access.as_deref(),
            origin.as_ref(),
            hosts.as_ref(),
            file.as_deref(),
            inline_html.as_deref(),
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
        }
        self.invalidate();
    }

    /// Applies `p` to the web view (it is ready).
    fn apply(&self, p: &WebProps) {
        if self.closed.get() || self.closing.get() {
            return;
        }
        let Some(webview) = self.webview.borrow().clone() else {
            return;
        };
        if p.defer_downloads && !self.downloads_supported.get() {
            // A page could download behind the app's back: nothing of it
            // may run. `about:blank` is the only document allowed, and the
            // app's document scripts are removed so the blank page cannot
            // start anything either.
            if !self.downloads_blank.replace(true) {
                self.html.borrow_mut().take();
                self.inline_html.borrow_mut().take();
                self.file.borrow_mut().take();
                // SAFETY: WebView2 calls on the live web view.
                unsafe {
                    for id in self.scripts.borrow_mut().drain(..) {
                        let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
                    }
                    if let Some(id) = self.scroll_script.borrow_mut().take() {
                        let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
                    }
                    let _ = webview.Navigate(w!("about:blank"));
                }
                // Removing them is not what the props say: a later apply
                // that can run must put them back.
                *self.applied.borrow_mut() = None;
            }
            self.downloads_unavailable_error();
            return;
        }
        self.downloads_blank.set(false);
        let old = self.applied.borrow_mut().replace(p.clone());
        let scripts_changed = old.as_ref().is_none_or(|o| {
            o.injected_js != p.injected_js || o.injected_js_before != p.injected_js_before
        });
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
                for id in self.scripts.borrow_mut().drain(..) {
                    let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
                }
                let scripts = [
                    p.injected_js_before.as_deref().map(before_content),
                    p.injected_js.as_deref().map(after_content),
                ];
                for script in scripts.into_iter().flatten() {
                    let ids = Rc::downgrade(&self.scripts);
                    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                        Box::new(move |result, id| {
                            if let (Ok(()), Some(ids)) = (result, ids.upgrade()) {
                                ids.borrow_mut().push(id);
                            }
                            Ok(())
                        }),
                    );
                    let _ = webview
                        .AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &handler);
                }
            }
            if old.as_ref().is_none_or(|o| o.scrollable) != p.scrollable {
                self.set_scrolls(&webview, p.scrollable);
            }
            let navigate = scripts_changed || old.as_ref().is_none_or(|o| o.source != p.source);
            if navigate {
                // Only the file this load opens is the page's own: none for
                // any other source.
                *self.file.borrow_mut() = source_file_scope(&p.source);
                let result = match &p.source {
                    WebSource::Uri(uri) => {
                        self.html.borrow_mut().take();
                        self.inline_html.borrow_mut().take();
                        webview.Navigate(&HSTRING::from(&**uri))
                    }
                    WebSource::Html {
                        html,
                        base_url: Some(base),
                    } if !base.is_empty() => {
                        *self.html.borrow_mut() = Some((base.to_string(), html.clone()));
                        self.inline_html.borrow_mut().take();
                        self.serve_html(&webview);
                        webview.Navigate(&HSTRING::from(&**base))
                    }
                    WebSource::Html { html, .. } => {
                        self.html.borrow_mut().take();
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
                        self.html.borrow_mut().take();
                        self.inline_html.borrow_mut().take();
                        if self.allows_webviews() {
                            webview.Navigate(w!("about:blank"))
                        } else {
                            Ok(())
                        }
                    }
                };
                if let Err(err) = result {
                    let message = err.message();
                    self.emitter.emit(EventKind::Error, || error(message));
                }
            }
        }
    }

    /// `scrollable`: the page's viewport scrolls, or not (the style is
    /// put in the page now and in every page loaded later).
    fn set_scrolls(&self, webview: &ICoreWebView2, enabled: bool) {
        let none = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        // SAFETY: WebView2 calls on the live web view, on its thread.
        unsafe {
            if let Some(id) = self.scroll_script.borrow_mut().take() {
                let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
            }
            if !enabled {
                let slot = Rc::downgrade(&self.scroll_script);
                let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                    Box::new(move |result, id| {
                        if let (Ok(()), Some(slot)) = (result, slot.upgrade()) {
                            *slot.borrow_mut() = Some(id);
                        }
                        Ok(())
                    }),
                );
                let _ = webview.AddScriptToExecuteOnDocumentCreated(
                    &HSTRING::from(scroll_style(false)),
                    &handler,
                );
            }
            let _ = webview.ExecuteScript(&HSTRING::from(scroll_style(enabled)), none);
        }
    }

    /// Answers the request of the document at the base URL with the app's
    /// HTML (`baseUrl`).
    fn serve_html(&self, webview: &ICoreWebView2) {
        if self.serving.replace(true) {
            return;
        }
        let item = self.emitter.clone();
        let surface = self.surface.clone();
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(web) = surface.upgrade().and_then(|s| super::web_item(&s, item.id)) else {
                return Ok(());
            };
            let Some((base, html)) = web.html.borrow().clone() else {
                return Ok(());
            };
            let Some(env) = web.env.borrow().clone() else {
                return Ok(());
            };
            // SAFETY: WebView2 calls on the event's live objects; the
            // response holds the HTML.
            unsafe {
                let request = args.Request()?;
                let mut uri = PWSTR::null();
                request.Uri(&mut uri)?;
                if !same_document(&take_pwstr(uri), &base) {
                    return Ok(());
                }
                let response = super::web_scheme::response(
                    &env,
                    Some(Arc::from(html)),
                    200,
                    "OK",
                    "Content-Type: text/html; charset=utf-8",
                )?;
                args.SetResponse(&response)?;
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: WebView2 calls on the live web view; the handler finds the
        // item through its surface.
        unsafe {
            let _ = webview
                .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT);
            let _ = webview.add_WebResourceRequested(&handler, &mut token);
        }
    }

    /// `reload()`, `goBack()`, `goForward()`, `stopLoading()`,
    /// `injectJavaScript()`, `postMessage()` and `load()`.
    pub(crate) fn command(&self, command: &Command) {
        if let Command::WebViewRequest(request) = command {
            self.web_request(request);
            return;
        }
        if self.closed.get() || self.closing.get() {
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
            if !self.failed.get() {
                self.queued.borrow_mut().push(command.clone());
            } else if let Command::Evaluate { request, .. } = command {
                self.evaluations
                    .abort(*request, "the web view is not available");
            }
            return;
        };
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
                self.send_input(&webview, input);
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
                Command::StopLoading => webview.Stop(),
                Command::InjectJavaScript(js) => webview.ExecuteScript(&HSTRING::from(js), none),
                Command::PostMessage(data) => {
                    webview.ExecuteScript(&HSTRING::from(post_message(data)), none)
                }
                Command::Load(load) => self.load(&webview, load),
                _ => Ok(()),
            }
        };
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
        self.html.borrow_mut().take();
        self.inline_html.borrow_mut().take();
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
        // Only the file this load opens is the page's own: none for any other
        // source.
        *self.file.borrow_mut() = file_read_scope(&load.src);
        // SAFETY: WebView2 call on the live web view, on its thread.
        unsafe { webview2.NavigateWithWebResourceRequest(&request) }
    }

    /// The view's background behind the page: an opaque one fills it, any
    /// other leaves the page transparent so the content below shows through
    /// where the page paints nothing (as on macOS, #116).
    fn paint_background(&self) {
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

    /// Updates WebView2's rasterization scale whenever the host window's DPI
    /// scale changes.
    fn sync_rasterization_scale(&self, controller: &ICoreWebView2Controller) {
        let scale = self.scale();
        if self.raster.replace(scale) != scale
            && let Ok(c) = controller.cast::<ICoreWebView2Controller3>()
        {
            // SAFETY: WebView2 call on the live controller, on its thread.
            let _ = unsafe { c.SetRasterizationScale(scale as f64) };
        }
    }

    /// Whether this web view is currently hosted inside `hwnd`.
    pub(crate) fn is_hosted_in(&self, hwnd: HWND) -> bool {
        self.host.get().is_some_and(|(_, h)| h == hwnd)
    }

    /// Tells WebView2 that its host window moved on screen so popups
    /// (`<select>`, autofill, IME candidate windows) follow the new position.
    pub(crate) fn parent_moved(&self) {
        if self.bounds.get().is_none() {
            return;
        }
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        // SAFETY: WebView2 call on the live controller, on its thread.
        let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
    }

    /// Refreshes the rasterization scale after a host DPI change even when
    /// client-relative physical bounds remain unchanged.
    pub(crate) fn dpi_changed(&self) {
        if self.bounds.get().is_none() {
            return;
        }
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        self.sync_rasterization_scale(&controller);
    }

    /// Gives the controller the bounds, visibility and scale of where the
    /// last frame put the page.
    fn place(&self) {
        let Some(controller) = self.controller.borrow().clone() else {
            return;
        };
        let at = self.at.get();
        let bounds = at.map(|p| p.bounds());
        let before = self.bounds.replace(bounds);
        if before == bounds {
            if bounds.is_some() {
                self.sync_rasterization_scale(&controller);
            }
            return;
        }
        // SAFETY: WebView2 calls on the live controller, on its thread.
        unsafe {
            if let Some(b) = bounds {
                self.sync_rasterization_scale(&controller);
                let _ = controller.SetBounds(b);
                if before.is_none() {
                    let _ = controller.SetIsVisible(true);
                } else {
                    // Pop-ups (select menus, tooltips) follow the page.
                    let _ = controller.NotifyParentWindowPositionChanged();
                }
            } else {
                let _ = controller.SetIsVisible(false);
            }
        }
        if bounds.is_none() && self.focused.get() {
            // A hidden page keeps no keyboard focus.
            self.focus_window();
        }
    }

    /// Its view was deleted: it closes once the view is not drawn anymore
    /// (now, unless a removal animation keeps it on screen).
    pub(crate) fn retire(&self) {
        self.retired.set(true);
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
        self.rebind_retry.set((HWND::default(), 0));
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
        if self.closed.get() {
            return;
        }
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
        self.evaluations.dispose();
        self.active_downloads.borrow_mut().clear();
        self.downloads.borrow_mut().clear();
        if self.focused.get() {
            self.focus_window();
        }
        // Its requests under way are cancelled with the page.
        self.html.borrow_mut().take();
        self.inline_html.borrow_mut().take();
        self.schemes.borrow_mut().take();
        self.file.borrow_mut().take();
        self.webview.borrow_mut().take();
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

/// The wheel delta (120 a notch) of a scroll by `points`.
fn wheel_delta(points: f32) -> i32 {
    (points / (crate::window::lines_per_notch() * 16.0) * 120.0).round() as i32
}

impl Hosted for WebItem {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        if !self.failed.get() {
            return;
        }
        let Some(format) = placeholder_format() else {
            return;
        };
        let text: Vec<u16> = "WebView is not available on this system"
            .encode_utf16()
            .collect();
        cx.push_clip_rect(0.0, 0.0, size.0, size.1);
        // SAFETY: a Direct2D call between BeginDraw and EndDraw.
        unsafe {
            cx.dc.DrawText(
                &text,
                &format,
                &rect_f(8.0, 0.0, (size.0 - 16.0).max(0.0), size.1),
                cx.solid(Color::rgba(140, 140, 140, 255)),
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        cx.pop();
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        // The page takes the pointer where nothing of nsh's covers it.
        self.composed() && x >= 0.0 && y >= 0.0 && x < size.0 && y < size.1
    }

    fn composed(&self) -> bool {
        // Before it is bound too: the first frame that reaches it binds it
        // ([`Hosted::compose_at`]).
        !self.failed.get() && !self.closed.get()
    }

    fn visual(&self) -> Option<IDCompositionVisual2> {
        self.portal.borrow().as_ref().map(|p| p.visual().clone())
    }

    fn compose_at_in(&self, owner: HWND, at: Option<&Placement>) -> bool {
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
        if let Some(portal) = &*self.portal.borrow() {
            match at {
                Some(p) => portal.place(p),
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

    fn compose_at(&self, at: Option<&Placement>) {
        let owner = self
            .surface
            .upgrade()
            .and_then(|s| {
                self.view(&s)
                    .map(|v| crate::app_window::hwnd_showing(&s, &v))
            })
            .or_else(|| self.hwnd())
            .unwrap_or_default();
        let _ = self.compose_at_in(owner, at);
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
                let (kind, data) = button_event(button, true, event.clicks);
                self.buttons.set(self.buttons.get() | bit);
                self.send_mouse(kind, data, point, event.modifiers);
                if !self.focused.get() {
                    self.take_focus();
                }
            }
            PointerKind::Up => {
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
        // Positive deltas scroll up and right, as `WM_MOUSEWHEEL` and
        // `WM_MOUSEHWHEEL`.
        if event.dy != 0.0 {
            let delta = wheel_delta(-event.dy);
            self.send_mouse(
                COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
                delta as u32,
                point,
                event.modifiers,
            );
        }
        if event.dx != 0.0 {
            let delta = wheel_delta(event.dx);
            self.send_mouse(
                COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
                delta as u32,
                point,
                event.modifiers,
            );
        }
        true
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<crate::input::Cursor> {
        let c = self.cursor.get();
        (c != 0 && self.composed()).then_some(crate::input::Cursor::Native(c))
    }
}

impl WebItem {
    /// Gives the page the keyboard focus (a click on it).
    fn take_focus(&self) {
        let controller = self.controller.borrow().clone();
        if let Some(controller) = controller {
            // SAFETY: a WebView2 call on the live controller.
            let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        }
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

/// True when `a` and `b` name the same document (fragments aside; a URL
/// with no path is its root's).
fn same_document(a: &str, b: &str) -> bool {
    fn normal(url: &str) -> String {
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
    normal(a) == normal(b)
}

/// The script that lets the page's viewport scroll, or keeps it from
/// scrolling (a style on its root element; scripts still scroll it).
fn scroll_style(enabled: bool) -> String {
    format!(
        "(function () {{ var on = {enabled}; var id = 'nsh-no-scroll'; \
         function apply() {{ var s = document.getElementById(id); \
         if (on) {{ if (s) s.remove(); return; }} \
         if (!s && document.documentElement) {{ s = document.createElement('style'); s.id = id; \
         s.textContent = 'html {{ overflow: hidden !important; }}'; document.documentElement.appendChild(s); }} }} \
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
            let waiting = ENVIRONMENTS.with(|envs| {
                let mut envs = envs.borrow_mut();
                let state = match &env {
                    Some(env) => EnvState::Ready(env.clone()),
                    None => EnvState::Failed,
                };
                match envs.insert(key.clone(), state) {
                    Some(EnvState::Pending(waiting)) => waiting,
                    _ => Vec::new(),
                }
            });
            for f in waiting {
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
        let waiting = ENVIRONMENTS.with(|envs| {
            match envs
                .borrow_mut()
                .insert(folder.to_string(), EnvState::Failed)
            {
                Some(EnvState::Pending(waiting)) => waiting,
                _ => Vec::new(),
            }
        });
        for f in waiting {
            f(None);
        }
    }
}

/// The placeholder's text format, made once per thread.
fn placeholder_format() -> Option<IDWriteTextFormat> {
    thread_local! {
        static FORMAT: Option<IDWriteTextFormat> = {
            // SAFETY: plain DirectWrite calls with valid strings.
            unsafe {
                gfx::dwrite()
                    .CreateTextFormat(
                        &HSTRING::from("Segoe UI"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        14.0,
                        &HSTRING::from(""),
                    )
                    .ok()
                    .inspect(|f| {
                        let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                        let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                    })
            }
        };
    }
    FORMAT.with(Clone::clone)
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
            "https://example.com/a/b.html#top",
            "https://example.com/a/b.html"
        ));
        assert!(!same_document(
            "https://example.com/a/",
            "https://example.com/a/b.html"
        ));
        assert!(!same_document(
            "https://example.com/A",
            "https://example.com/a"
        ));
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
