//! WebKitGTK 6.0, loaded the first time a web view is made.
//!
//! Linking `webkit6` puts WebKitGTK, JavaScriptCore, ICU and libsoup in
//! every host's start-up, whether or not the app shows a page: about
//! 10-12 MB of RSS, 4.5 MB of it private relocated pages, and a few
//! milliseconds of the dynamic loader. As GStreamer is for sounds
//! (`crate::gst`), WebKitGTK is opened with `dlopen` instead, the first
//! time a page is made: its C functions are looked up once ([`api`]) and
//! its objects are wrapped here as GObjects of their registered types, so
//! signals and properties go through GObject as with any widget.
//!
//! Nothing from Rust is loaded on the side: the host's GTK and the page's
//! WebKitGTK share the one GTK in the process, so the host's own types
//! (`NshView`) are registered once. A machine without WebKitGTK gets an
//! error naming the library, and the view shows the placeholder of a
//! runtime built without web views.
//!
//! WebKitGTK starts its web and D-Bus proxy processes in a bubblewrap
//! sandbox, and when bubblewrap cannot set one up it ends the whole
//! process with `g_error` ("Failed to fully launch dbus-proxy"), the
//! first time a page loads. Bubblewrap needs unprivileged user
//! namespaces, which some systems restrict: Ubuntu 24.04's AppArmor
//! (`kernel.apparmor_restrict_unprivileged_userns`) denies them to
//! programs without a profile allowing them, `bwrap` included. So before
//! the library is opened, [`sandbox`] runs bubblewrap once as WebKit
//! would; where it fails, WebKitGTK counts as unavailable, with
//! bubblewrap's reason, instead of taking the app down.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
    sync::OnceLock,
};

use gtk4::{
    self as gtk, gdk, gio,
    glib::{self, object::ObjectType, prelude::*, translate::*},
};

type Ptr = *mut c_void;
type GType = glib::ffi::GType;

/// WebKitGTK's library (6.0 is ABI 4).
const WEBKIT: &str = "libwebkitgtk-6.0.so.4";

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// WebKitGTK's functions used.
        #[allow(non_snake_case)]
        pub(crate) struct Api {
            $(pub(crate) $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: libloading::Library,
        }

        impl Api {
            fn load() -> Result<Api, String> {
                // SAFETY: WebKitGTK runs nothing on load that needs anything
                // from us; GTK is already in the process.
                let library = unsafe { libloading::Library::new(WEBKIT) }.map_err(|e| {
                    format!(
                        "WebKitGTK 6.0 is not installed: {WEBKIT} could not be loaded ({e}); \
                         install it (libwebkitgtk-6.0-4) to show web pages"
                    )
                })?;
                $(
                    // SAFETY: the signature is the C declaration's.
                    let $name = unsafe {
                        *library
                            .get(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|e| format!("{WEBKIT} has no `{}`: {e}", stringify!($name)))?
                    };
                )*
                Ok(Api { $($name,)* _library: library })
            }
        }
    };
}

api! {
    webkit_web_view_get_type: fn() -> GType;
    webkit_user_content_manager_get_type: fn() -> GType;
    webkit_network_session_get_type: fn() -> GType;
    webkit_settings_get_type: fn() -> GType;
    webkit_web_context_get_type: fn() -> GType;
    webkit_security_manager_get_type: fn() -> GType;
    webkit_cookie_manager_get_type: fn() -> GType;
    webkit_policy_decision_get_type: fn() -> GType;
    webkit_navigation_policy_decision_get_type: fn() -> GType;
    webkit_response_policy_decision_get_type: fn() -> GType;
    webkit_uri_request_get_type: fn() -> GType;
    webkit_uri_response_get_type: fn() -> GType;
    webkit_download_get_type: fn() -> GType;
    webkit_user_media_permission_request_get_type: fn() -> GType;
    webkit_uri_scheme_request_get_type: fn() -> GType;
    webkit_uri_scheme_response_get_type: fn() -> GType;
    webkit_web_view_load_uri: fn(Ptr, *const c_char);
    webkit_web_view_load_html: fn(Ptr, *const c_char, *const c_char);
    webkit_web_view_load_request: fn(Ptr, Ptr);
    webkit_web_view_reload: fn(Ptr);
    webkit_web_view_stop_loading: fn(Ptr);
    webkit_web_view_go_back: fn(Ptr);
    webkit_web_view_go_forward: fn(Ptr);
    webkit_web_view_can_go_back: fn(Ptr) -> c_int;
    webkit_web_view_can_go_forward: fn(Ptr) -> c_int;
    webkit_web_view_get_uri: fn(Ptr) -> *const c_char;
    webkit_web_view_get_title: fn(Ptr) -> *const c_char;
    webkit_web_view_get_settings: fn(Ptr) -> Ptr;
    webkit_web_view_get_context: fn(Ptr) -> Ptr;
    webkit_web_view_get_background_color: fn(Ptr, *mut gdk::ffi::GdkRGBA);
    webkit_web_view_set_background_color: fn(Ptr, *const gdk::ffi::GdkRGBA);
    webkit_web_view_evaluate_javascript: fn(Ptr, *const c_char, isize, *const c_char, *const c_char, Ptr, gio::ffi::GAsyncReadyCallback, Ptr);
    webkit_web_view_evaluate_javascript_finish: fn(Ptr, *mut gio::ffi::GAsyncResult, *mut *mut glib::ffi::GError) -> Ptr;
    webkit_user_content_manager_new: fn() -> Ptr;
    webkit_user_content_manager_register_script_message_handler: fn(Ptr, *const c_char, *const c_char) -> c_int;
    webkit_user_content_manager_unregister_script_message_handler: fn(Ptr, *const c_char, *const c_char);
    webkit_user_content_manager_add_script: fn(Ptr, Ptr);
    webkit_user_content_manager_remove_all_scripts: fn(Ptr);
    webkit_user_content_manager_add_style_sheet: fn(Ptr, Ptr);
    webkit_user_content_manager_remove_all_style_sheets: fn(Ptr);
    webkit_user_script_new: fn(*const c_char, c_int, c_int, *const *const c_char, *const *const c_char) -> Ptr;
    webkit_user_script_unref: fn(Ptr);
    webkit_user_style_sheet_new: fn(*const c_char, c_int, c_int, *const *const c_char, *const *const c_char) -> Ptr;
    webkit_user_style_sheet_unref: fn(Ptr);
    webkit_network_session_new: fn(*const c_char, *const c_char) -> Ptr;
    webkit_network_session_new_ephemeral: fn() -> Ptr;
    webkit_network_session_get_cookie_manager: fn(Ptr) -> Ptr;
    webkit_cookie_manager_set_persistent_storage: fn(Ptr, *const c_char, c_int);
    webkit_web_context_register_uri_scheme: fn(Ptr, *const c_char, Option<unsafe extern "C" fn(Ptr, Ptr)>, Ptr, glib::ffi::GDestroyNotify);
    webkit_web_context_get_security_manager: fn(Ptr) -> Ptr;
    webkit_security_manager_register_uri_scheme_as_secure: fn(Ptr, *const c_char);
    webkit_security_manager_register_uri_scheme_as_cors_enabled: fn(Ptr, *const c_char);
    webkit_policy_decision_ignore: fn(Ptr);
    webkit_policy_decision_download: fn(Ptr);
    webkit_navigation_policy_decision_get_navigation_action: fn(Ptr) -> Ptr;
    webkit_navigation_action_get_request: fn(Ptr) -> Ptr;
    webkit_response_policy_decision_get_response: fn(Ptr) -> Ptr;
    webkit_response_policy_decision_is_main_frame_main_resource: fn(Ptr) -> c_int;
    webkit_response_policy_decision_is_mime_type_supported: fn(Ptr) -> c_int;
    webkit_uri_request_new: fn(*const c_char) -> Ptr;
    webkit_uri_request_get_uri: fn(Ptr) -> *const c_char;
    webkit_uri_request_get_http_method: fn(Ptr) -> *const c_char;
    webkit_uri_request_get_http_headers: fn(Ptr) -> Ptr;
    webkit_uri_response_get_uri: fn(Ptr) -> *const c_char;
    webkit_uri_response_get_suggested_filename: fn(Ptr) -> *const c_char;
    webkit_uri_response_get_mime_type: fn(Ptr) -> *const c_char;
    webkit_uri_response_get_content_length: fn(Ptr) -> u64;
    webkit_uri_response_get_http_headers: fn(Ptr) -> Ptr;
    webkit_permission_request_allow: fn(Ptr);
    webkit_permission_request_deny: fn(Ptr);
    webkit_user_media_permission_is_for_audio_device: fn(Ptr) -> c_int;
    webkit_user_media_permission_is_for_video_device: fn(Ptr) -> c_int;
    webkit_user_media_permission_is_for_display_device: fn(Ptr) -> c_int;
    webkit_download_get_web_view: fn(Ptr) -> Ptr;
    webkit_download_get_request: fn(Ptr) -> Ptr;
    webkit_download_get_response: fn(Ptr) -> Ptr;
    webkit_download_cancel: fn(Ptr);
    webkit_download_set_allow_overwrite: fn(Ptr, c_int);
    webkit_download_set_destination: fn(Ptr, *const c_char);
    webkit_download_get_destination: fn(Ptr) -> *const c_char;
    webkit_uri_scheme_request_get_uri: fn(Ptr) -> *const c_char;
    webkit_uri_scheme_request_get_scheme: fn(Ptr) -> *const c_char;
    webkit_uri_scheme_request_get_http_method: fn(Ptr) -> *const c_char;
    webkit_uri_scheme_request_get_web_view: fn(Ptr) -> Ptr;
    webkit_uri_scheme_request_finish_with_response: fn(Ptr, Ptr);
    webkit_uri_scheme_request_finish_error: fn(Ptr, *mut glib::ffi::GError);
    webkit_uri_scheme_response_new: fn(Ptr, i64) -> Ptr;
    webkit_uri_scheme_response_set_content_type: fn(Ptr, *const c_char);
    webkit_uri_scheme_response_set_status: fn(Ptr, u32, *const c_char);
    webkit_uri_scheme_response_set_http_headers: fn(Ptr, Ptr);
    webkit_network_error_quark: fn() -> u32;
    webkit_policy_error_quark: fn() -> u32;
    webkit_download_error_quark: fn() -> u32;
    jsc_value_is_string: fn(Ptr) -> c_int;
    jsc_value_to_string: fn(Ptr) -> *mut c_char;
    soup_message_headers_new: fn(c_int) -> Ptr;
    soup_message_headers_unref: fn(Ptr);
    soup_message_headers_ref: fn(Ptr) -> Ptr;
    soup_message_headers_append: fn(Ptr, *const c_char, *const c_char);
    soup_message_headers_get_one: fn(Ptr, *const c_char) -> *const c_char;
    soup_message_headers_get_content_disposition: fn(Ptr, *mut *mut c_char, *mut *mut glib::ffi::GHashTable) -> c_int;
}

/// WebKitGTK, loaded once; the error says what is missing.
pub(crate) fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        sandbox()?;
        Api::load()
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Whether WebKitGTK's bubblewrap sandbox can start here; the error says
/// why not. WebKit ends the process when it cannot (see the module).
///
/// Where WebKit does not use bubblewrap (its sandbox turned off, or a
/// Flatpak, Snap or Docker container, which WebKit leaves out) nothing is
/// run: a failing `bwrap` there would hide pages WebKit can show, while
/// not running it only keeps WebKit's own behavior. Neither is it where
/// `bwrap` cannot be started at all: what WebKit does then is its own,
/// and not the failure guarded here.
fn sandbox() -> Result<(), String> {
    if !uses_bubblewrap(
        |name| std::env::var_os(name).is_some(),
        |path| std::path::Path::new(path).exists(),
    ) {
        return Ok(());
    }
    // The least bubblewrap does for WebKit: a new user namespace, which a
    // non-setuid `bwrap` always makes.
    let output = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--die-with-parent", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output();
    match output {
        Ok(output) if !output.status.success() => {
            Err(sandbox_error(&String::from_utf8_lossy(&output.stderr)))
        }
        _ => Ok(()),
    }
}

/// Whether WebKitGTK sandboxes its processes with bubblewrap, from the
/// environment (`var`) and the files that mark a container (`exists`).
fn uses_bubblewrap(var: impl Fn(&str) -> bool, exists: impl Fn(&str) -> bool) -> bool {
    !var("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS")
        && !var("SNAP")
        && !exists("/.flatpak-info")
        && !exists("/.dockerenv")
}

/// Why web pages cannot be shown, from bubblewrap's `stderr`.
fn sandbox_error(stderr: &str) -> String {
    let reason = stderr.trim();
    let reason = if reason.is_empty() {
        "no reason given"
    } else {
        reason
    };
    format!(
        "WebKitGTK's sandbox cannot start, so web pages are not shown: bubblewrap failed \
         ({reason}). It needs unprivileged user namespaces, which some systems restrict \
         (on Ubuntu 24.04 and later, AppArmor's kernel.apparmor_restrict_unprivileged_userns); \
         allow them for bwrap to show web pages"
    )
}

/// The loaded library's functions; only called once a wrapper exists,
/// which needs [`api`] to have succeeded.
fn loaded() -> &'static Api {
    api().expect("WebKitGTK is loaded before any of its objects exists")
}

glib::wrapper! {
    /// `WebKitWebView`.
    pub(crate) struct WebView(Object<gtk::ffi::GtkWidget>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;

    match fn {
        // SAFETY: only reached through a value of this type, which needs
        // the library loaded.
        type_ => || unsafe { (loaded().webkit_web_view_get_type)() },
    }
}

glib::wrapper! {
    /// `WebKitUserContentManager`.
    pub(crate) struct UserContentManager(Object<glib::gobject_ffi::GObject>);

    match fn {
        type_ => || unsafe { (loaded().webkit_user_content_manager_get_type)() },
    }
}

glib::wrapper! {
    /// `WebKitNetworkSession`.
    pub(crate) struct NetworkSession(Object<glib::gobject_ffi::GObject>);

    match fn {
        type_ => || unsafe { (loaded().webkit_network_session_get_type)() },
    }
}

glib::wrapper! {
    /// `WebKitSettings`.
    pub(crate) struct Settings(Object<glib::gobject_ffi::GObject>);

    match fn {
        type_ => || unsafe { (loaded().webkit_settings_get_type)() },
    }
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// A borrowed C string, `None` for null.
///
/// SAFETY: `p` is null or a valid NUL-terminated string.
unsafe fn string(p: *const c_char) -> Option<String> {
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

impl UserContentManager {
    pub(crate) fn new() -> Result<Self, String> {
        let api = api()?;
        // SAFETY: returns a new full reference.
        Ok(unsafe { from_glib_full((api.webkit_user_content_manager_new)() as *mut _) })
    }
}

impl NetworkSession {
    /// A session whose data stays in memory.
    pub(crate) fn new_ephemeral() -> Result<Self, String> {
        let api = api()?;
        // SAFETY: returns a new full reference.
        Ok(unsafe { from_glib_full((api.webkit_network_session_new_ephemeral)() as *mut _) })
    }
}

impl WebView {
    /// A page with `session` and `content` (construct-only properties).
    pub(crate) fn new(
        session: &NetworkSession,
        content: &UserContentManager,
    ) -> Result<Self, String> {
        api()?;
        Ok(glib::Object::builder()
            .property("network-session", session)
            .property("user-content-manager", content)
            .build())
    }

    fn raw(&self) -> Ptr {
        self.as_ptr() as Ptr
    }

    pub(crate) fn load_uri(&self, uri: &str) {
        let uri = c(uri);
        // SAFETY: a live view and a C string.
        unsafe { (loaded().webkit_web_view_load_uri)(self.raw(), uri.as_ptr()) }
    }

    pub(crate) fn load_html(&self, html: &str, base_uri: Option<&str>) {
        let html = c(html);
        let base = base_uri.map(c);
        // SAFETY: a live view, C strings, null for no base.
        unsafe {
            (loaded().webkit_web_view_load_html)(
                self.raw(),
                html.as_ptr(),
                base.as_ref().map_or(ptr::null(), |b| b.as_ptr()),
            )
        }
    }

    pub(crate) fn reload(&self) {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_reload)(self.raw()) }
    }

    pub(crate) fn stop_loading(&self) {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_stop_loading)(self.raw()) }
    }

    pub(crate) fn go_back(&self) {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_go_back)(self.raw()) }
    }

    pub(crate) fn go_forward(&self) {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_go_forward)(self.raw()) }
    }

    pub(crate) fn can_go_back(&self) -> bool {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_can_go_back)(self.raw()) != 0 }
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        // SAFETY: a live view.
        unsafe { (loaded().webkit_web_view_can_go_forward)(self.raw()) != 0 }
    }

    pub(crate) fn uri(&self) -> Option<String> {
        // SAFETY: a live view; the string is the view's.
        unsafe { string((loaded().webkit_web_view_get_uri)(self.raw())) }
    }

    pub(crate) fn title(&self) -> Option<String> {
        // SAFETY: a live view; the string is the view's.
        unsafe { string((loaded().webkit_web_view_get_title)(self.raw())) }
    }

    /// The view's settings (owned by the view).
    pub(crate) fn settings(&self) -> Option<Settings> {
        // SAFETY: a live view; the settings are borrowed from it.
        unsafe { from_glib_none((loaded().webkit_web_view_get_settings)(self.raw()) as *mut _) }
    }
}

impl Settings {
    pub(crate) fn set_user_agent(&self, agent: Option<&str>) {
        glib::prelude::ObjectExt::set_property(self, "user-agent", agent);
    }

    pub(crate) fn set_enable_javascript_markup(&self, on: bool) {
        glib::prelude::ObjectExt::set_property(self, "enable-javascript-markup", on);
    }

    pub(crate) fn set_enable_back_forward_navigation_gestures(&self, on: bool) {
        glib::prelude::ObjectExt::set_property(self, "enable-back-forward-navigation-gestures", on);
    }

    pub(crate) fn set_enable_developer_extras(&self, on: bool) {
        glib::prelude::ObjectExt::set_property(self, "enable-developer-extras", on);
    }
}

macro_rules! object {
    ($(#[$doc:meta] $name:ident = $get:ident $(: $parent:ident)?;)*) => {$(
        glib::wrapper! {
            #[$doc]
            pub(crate) struct $name(Object<glib::gobject_ffi::GObject>) $(@extends $parent)?;

            match fn {
                // SAFETY: only reached through a value of this type, which
                // needs the library loaded.
                type_ => || unsafe { (loaded().$get)() },
            }
        }

        impl $name {
            #[allow(dead_code)]
            fn raw(&self) -> Ptr {
                self.as_ptr() as Ptr
            }
        }
    )*};
}

object! {
    /// `WebKitWebContext`.
    WebContext = webkit_web_context_get_type;
    /// `WebKitSecurityManager`.
    SecurityManager = webkit_security_manager_get_type;
    /// `WebKitCookieManager`.
    CookieManager = webkit_cookie_manager_get_type;
    /// `WebKitPolicyDecision`.
    PolicyDecision = webkit_policy_decision_get_type;
    /// `WebKitNavigationPolicyDecision`.
    NavigationPolicyDecision = webkit_navigation_policy_decision_get_type: PolicyDecision;
    /// `WebKitResponsePolicyDecision`.
    ResponsePolicyDecision = webkit_response_policy_decision_get_type: PolicyDecision;
    /// `WebKitURIRequest`.
    URIRequest = webkit_uri_request_get_type;
    /// `WebKitURIResponse`.
    URIResponse = webkit_uri_response_get_type;
    /// `WebKitDownload`.
    Download = webkit_download_get_type;
    /// `WebKitUserMediaPermissionRequest`.
    UserMediaPermissionRequest = webkit_user_media_permission_request_get_type;
    /// `WebKitURISchemeRequest`.
    URISchemeRequest = webkit_uri_scheme_request_get_type;
    /// `WebKitURISchemeResponse`.
    URISchemeResponse = webkit_uri_scheme_response_get_type;
}

impl UserContentManager {
    fn raw(&self) -> Ptr {
        self.as_ptr() as Ptr
    }
}
impl NetworkSession {
    fn raw(&self) -> Ptr {
        self.as_ptr() as Ptr
    }
}

/// `WebKitLoadEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadEvent {
    Started,
    Redirected,
    Committed,
    Finished,
}

/// `WebKitPolicyDecisionType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicyDecisionType {
    NavigationAction,
    NewWindowAction,
    Response,
    Other(i32),
}

/// `WebKitUserScriptInjectionTime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UserScriptInjectionTime {
    Start = 0,
    End = 1,
}

/// `WEBKIT_USER_CONTENT_INJECT_TOP_FRAME`, `WEBKIT_USER_STYLE_LEVEL_USER`.
const TOP_FRAME: c_int = 1;
const STYLE_LEVEL_USER: c_int = 0;
/// `WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE`.
const COOKIES_SQLITE: c_int = 1;
/// `SOUP_MESSAGE_HEADERS_RESPONSE`.
const HEADERS_RESPONSE: c_int = 1;

/// The enum argument of a signal.
fn enum_arg(value: &glib::Value) -> i32 {
    // SAFETY: the signal's argument is of an enum type.
    unsafe { glib::gobject_ffi::g_value_get_enum(value.to_glib_none().0) }
}

/// The object argument `n` of a signal.
fn arg<
    T: glib::object::ObjectType
        + glib::value::FromValueOptional<'static>
        + for<'a> glib::value::FromValue<'a>,
>(
    values: &[glib::Value],
    n: usize,
) -> T {
    values[n]
        .get::<T>()
        .expect("WebKitGTK passes the declared argument")
}

fn boolean(b: bool) -> Option<glib::Value> {
    Some(b.to_value())
}

/// Whether `err` is a load stopped or replaced: not a failure.
pub(crate) fn is_cancelled_load(err: &glib::Error) -> bool {
    let api = loaded();
    // SAFETY: plain getters.
    let (network, policy) = unsafe {
        (
            (api.webkit_network_error_quark)(),
            (api.webkit_policy_error_quark)(),
        )
    };
    let domain = err.domain().into_glib();
    (domain == network && err_code(err) == 302) || (domain == policy && err_code(err) == 102)
}

/// Whether `err` is a download cancelled (`WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER`).
pub(crate) fn is_cancelled_download(err: &glib::Error) -> bool {
    // SAFETY: a plain getter.
    let domain = unsafe { (loaded().webkit_download_error_quark)() };
    err.domain().into_glib() == domain && err_code(err) == 400
}

fn err_code(err: &glib::Error) -> i32 {
    // SAFETY: a live error.
    unsafe { (*(err.as_ptr() as *const glib::ffi::GError)).code }
}

/// Takes an owned C string.
///
/// SAFETY: `p` is null or a string to `g_free`.
unsafe fn owned(p: *mut c_char) -> Option<String> {
    let s = unsafe { string(p) };
    unsafe { glib::ffi::g_free(p as Ptr) };
    s
}

/// `SoupMessageHeaders`, kept alive by its owner (`_owner`) or its own reference.
pub(crate) struct MessageHeaders {
    raw: Ptr,
    _owner: Option<glib::Object>,
}

impl MessageHeaders {
    /// Response headers to hand to a [`URISchemeResponse`].
    pub(crate) fn new_response() -> MessageHeaders {
        // SAFETY: returns a new reference.
        MessageHeaders {
            raw: unsafe { (loaded().soup_message_headers_new)(HEADERS_RESPONSE) },
            _owner: None,
        }
    }

    fn borrowed(raw: Ptr, owner: &impl IsA<glib::Object>) -> Option<MessageHeaders> {
        (!raw.is_null()).then(|| MessageHeaders {
            raw,
            _owner: Some(owner.clone().upcast()),
        })
    }

    pub(crate) fn append(&self, name: &str, value: &str) {
        let (name, value) = (c(name), c(value));
        // SAFETY: live headers and C strings.
        unsafe { (loaded().soup_message_headers_append)(self.raw, name.as_ptr(), value.as_ptr()) }
    }

    /// The header `name`, when it appears once.
    pub(crate) fn one(&self, name: &str) -> Option<String> {
        let name = c(name);
        // SAFETY: live headers; the string is theirs.
        unsafe {
            string((loaded().soup_message_headers_get_one)(
                self.raw,
                name.as_ptr(),
            ))
        }
    }

    /// `Content-Disposition`'s kind (`attachment`, `inline`).
    pub(crate) fn content_disposition(&self) -> Option<(String, ())> {
        let mut kind = ptr::null_mut();
        let mut params = ptr::null_mut();
        // SAFETY: live headers; both outputs are ours to free.
        unsafe {
            if (loaded().soup_message_headers_get_content_disposition)(
                self.raw,
                &mut kind,
                &mut params,
            ) == 0
            {
                return None;
            }
            if !params.is_null() {
                glib::ffi::g_hash_table_destroy(params);
            }
            owned(kind).map(|k| (k, ()))
        }
    }
}

impl Drop for MessageHeaders {
    fn drop(&mut self) {
        if self._owner.is_none() && !self.raw.is_null() {
            // SAFETY: our own reference.
            unsafe { (loaded().soup_message_headers_unref)(self.raw) }
        }
    }
}

impl UserContentManager {
    pub(crate) fn register_script_message_handler(&self, name: &str) -> bool {
        let name = c(name);
        // SAFETY: a live manager, the default world.
        unsafe {
            (loaded().webkit_user_content_manager_register_script_message_handler)(
                self.raw(),
                name.as_ptr(),
                ptr::null(),
            ) != 0
        }
    }

    pub(crate) fn unregister_script_message_handler(&self, name: &str) {
        let name = c(name);
        // SAFETY: a live manager, the default world.
        unsafe {
            (loaded().webkit_user_content_manager_unregister_script_message_handler)(
                self.raw(),
                name.as_ptr(),
                ptr::null(),
            )
        }
    }

    /// Adds `source` to the top frame at `time`.
    pub(crate) fn add_script(&self, source: &str, time: UserScriptInjectionTime) {
        let api = loaded();
        let source = c(source);
        // SAFETY: a new script, referenced by the manager, then released.
        unsafe {
            let script = (api.webkit_user_script_new)(
                source.as_ptr(),
                TOP_FRAME,
                time as c_int,
                ptr::null(),
                ptr::null(),
            );
            (api.webkit_user_content_manager_add_script)(self.raw(), script);
            (api.webkit_user_script_unref)(script);
        }
    }

    pub(crate) fn remove_all_scripts(&self) {
        // SAFETY: a live manager.
        unsafe { (loaded().webkit_user_content_manager_remove_all_scripts)(self.raw()) }
    }

    /// Adds a user style sheet to the top frame.
    pub(crate) fn add_style_sheet(&self, source: &str) {
        let api = loaded();
        let source = c(source);
        // SAFETY: a new sheet, referenced by the manager, then released.
        unsafe {
            let sheet = (api.webkit_user_style_sheet_new)(
                source.as_ptr(),
                TOP_FRAME,
                STYLE_LEVEL_USER,
                ptr::null(),
                ptr::null(),
            );
            (api.webkit_user_content_manager_add_style_sheet)(self.raw(), sheet);
            (api.webkit_user_style_sheet_unref)(sheet);
        }
    }

    pub(crate) fn remove_all_style_sheets(&self) {
        // SAFETY: a live manager.
        unsafe { (loaded().webkit_user_content_manager_remove_all_style_sheets)(self.raw()) }
    }

    /// `script-message-received::<name>`, with the message as a string.
    pub(crate) fn connect_script_message_received(
        &self,
        name: &str,
        f: impl Fn(String) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local(
            &format!("script-message-received::{name}"),
            false,
            move |values| {
                let value: glib::Object = arg(values, 1);
                // SAFETY: a JSCValue; the string is ours.
                let text = unsafe { owned((loaded().jsc_value_to_string)(value.as_ptr() as Ptr)) };
                f(text.unwrap_or_default());
                None
            },
        )
    }
}

impl NetworkSession {
    /// A session keeping its data in `data` and its cache in `cache`.
    pub(crate) fn new(data: Option<&str>, cache: Option<&str>) -> Result<Self, String> {
        let api = api()?;
        let (data, cache) = (data.map(c), cache.map(c));
        let p = |s: &Option<CString>| s.as_ref().map_or(ptr::null(), |s| s.as_ptr());
        // SAFETY: returns a new full reference.
        Ok(unsafe {
            from_glib_full((api.webkit_network_session_new)(p(&data), p(&cache)) as *mut _)
        })
    }

    /// Keeps cookies in the SQLite file `path`.
    pub(crate) fn persist_cookies(&self, path: &str) {
        let api = loaded();
        let path = c(path);
        // SAFETY: a live session; the manager is borrowed from it.
        unsafe {
            let cookies = (api.webkit_network_session_get_cookie_manager)(self.raw());
            if !cookies.is_null() {
                (api.webkit_cookie_manager_set_persistent_storage)(
                    cookies,
                    path.as_ptr(),
                    COOKIES_SQLITE,
                );
            }
        }
    }

    pub(crate) fn connect_download_started(
        &self,
        f: impl Fn(&Download) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("download-started", false, move |values| {
            f(&arg(values, 1));
            None
        })
    }
}

/// The async-ready callback of `evaluate_javascript`.
type Evaluated = Box<dyn FnOnce(Result<Option<String>, glib::Error>)>;

unsafe extern "C" fn evaluated(
    source: *mut glib::gobject_ffi::GObject,
    result: *mut gio::ffi::GAsyncResult,
    data: Ptr,
) {
    // SAFETY: `data` is the boxed callback given below, called once.
    let done: Box<Evaluated> = unsafe { Box::from_raw(data as *mut Evaluated) };
    let api = loaded();
    let mut error = ptr::null_mut();
    // SAFETY: the view and result of this evaluation.
    let value = unsafe {
        (api.webkit_web_view_evaluate_javascript_finish)(source as Ptr, result, &mut error)
    };
    if !error.is_null() {
        // SAFETY: an error that is ours.
        done(Err(unsafe { from_glib_full(error) }));
        return;
    }
    // SAFETY: a JSCValue that is ours.
    let text = unsafe {
        let text = ((api.jsc_value_is_string)(value) != 0)
            .then(|| owned((api.jsc_value_to_string)(value)))
            .flatten();
        glib::gobject_ffi::g_object_unref(value as *mut _);
        text
    };
    done(Ok(text));
}

impl WebView {
    /// The view's web context.
    pub(crate) fn context(&self) -> Option<WebContext> {
        // SAFETY: a live view; the context is borrowed.
        unsafe {
            from_glib_none((loaded().webkit_web_view_get_context)(self.raw())
                as *mut glib::gobject_ffi::GObject)
        }
    }

    #[cfg(test)]
    pub(crate) fn network_session(&self) -> Option<NetworkSession> {
        self.property("network-session")
    }

    pub(crate) fn load_request(&self, request: &URIRequest) {
        // SAFETY: a live view and request.
        unsafe { (loaded().webkit_web_view_load_request)(self.raw(), request.raw()) }
    }

    pub(crate) fn background_color(&self) -> gdk::RGBA {
        let mut rgba = gdk::ffi::GdkRGBA {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 0.0,
        };
        // SAFETY: a live view, an output color.
        unsafe { (loaded().webkit_web_view_get_background_color)(self.raw(), &mut rgba) };
        // SAFETY: a plain struct.
        unsafe { from_glib_none(&rgba as *const _) }
    }

    pub(crate) fn set_background_color(&self, rgba: &gdk::RGBA) {
        // SAFETY: a live view, a color it copies.
        unsafe {
            (loaded().webkit_web_view_set_background_color)(self.raw(), rgba.to_glib_none().0)
        }
    }

    /// Runs `script` in the page; `done` gets its value when a string.
    pub(crate) fn evaluate_javascript(
        &self,
        script: &str,
        done: impl FnOnce(Result<Option<String>, glib::Error>) + 'static,
    ) {
        let script = c(script);
        let data: Box<Evaluated> = Box::new(Box::new(done));
        // SAFETY: a live view; `evaluated` takes the callback back once.
        unsafe {
            (loaded().webkit_web_view_evaluate_javascript)(
                self.raw(),
                script.as_ptr(),
                -1,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                Some(evaluated),
                Box::into_raw(data) as Ptr,
            )
        }
    }

    pub(crate) fn connect_load_changed(
        &self,
        f: impl Fn(&WebView, LoadEvent) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("load-changed", false, move |values| {
            let event = match enum_arg(&values[1]) {
                0 => LoadEvent::Started,
                1 => LoadEvent::Redirected,
                2 => LoadEvent::Committed,
                _ => LoadEvent::Finished,
            };
            f(&arg(values, 0), event);
            None
        })
    }

    /// `load-failed`: `f` returns whether it handled the error.
    pub(crate) fn connect_load_failed(
        &self,
        f: impl Fn(&glib::Error) -> bool + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("load-failed", false, move |values| {
            let err = values[3].get::<glib::Error>().expect("load-failed's error");
            boolean(f(&err))
        })
    }

    pub(crate) fn connect_decide_policy(
        &self,
        f: impl Fn(&PolicyDecision, PolicyDecisionType) -> bool + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("decide-policy", false, move |values| {
            let kind = match enum_arg(&values[2]) {
                0 => PolicyDecisionType::NavigationAction,
                1 => PolicyDecisionType::NewWindowAction,
                2 => PolicyDecisionType::Response,
                n => PolicyDecisionType::Other(n),
            };
            boolean(f(&arg(values, 1), kind))
        })
    }

    /// `permission-request`, with the request object.
    pub(crate) fn connect_permission_request(
        &self,
        f: impl Fn(&glib::Object) -> bool + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("permission-request", false, move |values| {
            boolean(f(&arg(values, 1)))
        })
    }

    /// `web-process-terminated`, with its reason's number.
    pub(crate) fn connect_web_process_terminated(
        &self,
        f: impl Fn(i32) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("web-process-terminated", false, move |values| {
            f(enum_arg(&values[1]));
            None
        })
    }
}

impl Settings {
    pub(crate) fn set_enable_media_stream(&self, on: bool) {
        glib::prelude::ObjectExt::set_property(self, "enable-media-stream", on);
    }
}

impl WebContext {
    /// Serves `scheme` with `start` (the context's, for all its views).
    pub(crate) fn register_uri_scheme(&self, scheme: &str, start: fn(&URISchemeRequest)) {
        unsafe extern "C" fn trampoline(request: Ptr, data: Ptr) {
            // SAFETY: `data` is the `fn` given below.
            let start: fn(&URISchemeRequest) = unsafe { std::mem::transmute(data) };
            // SAFETY: a borrowed request.
            let request: URISchemeRequest =
                unsafe { from_glib_none(request as *mut glib::gobject_ffi::GObject) };
            start(&request);
        }
        let scheme = c(scheme);
        // SAFETY: a live context; the callback is a plain `fn`.
        unsafe {
            (loaded().webkit_web_context_register_uri_scheme)(
                self.raw(),
                scheme.as_ptr(),
                Some(trampoline),
                start as Ptr,
                None,
            )
        }
    }

    pub(crate) fn security_manager(&self) -> Option<SecurityManager> {
        // SAFETY: a live context; the manager is borrowed.
        unsafe {
            from_glib_none(
                (loaded().webkit_web_context_get_security_manager)(self.raw())
                    as *mut glib::gobject_ffi::GObject,
            )
        }
    }
}

impl SecurityManager {
    pub(crate) fn register_uri_scheme_as_secure(&self, scheme: &str) {
        let scheme = c(scheme);
        // SAFETY: a live manager.
        unsafe {
            (loaded().webkit_security_manager_register_uri_scheme_as_secure)(
                self.raw(),
                scheme.as_ptr(),
            )
        }
    }

    pub(crate) fn register_uri_scheme_as_cors_enabled(&self, scheme: &str) {
        let scheme = c(scheme);
        // SAFETY: a live manager.
        unsafe {
            (loaded().webkit_security_manager_register_uri_scheme_as_cors_enabled)(
                self.raw(),
                scheme.as_ptr(),
            )
        }
    }
}

impl PolicyDecision {
    pub(crate) fn ignore(&self) {
        // SAFETY: a live decision.
        unsafe { (loaded().webkit_policy_decision_ignore)(self.raw()) }
    }

    pub(crate) fn download(&self) {
        // SAFETY: a live decision.
        unsafe { (loaded().webkit_policy_decision_download)(self.raw()) }
    }
}

impl NavigationPolicyDecision {
    /// The request of the decision's navigation action.
    pub(crate) fn request(&self) -> Option<URIRequest> {
        let api = loaded();
        // SAFETY: the action and request are borrowed from the decision.
        unsafe {
            let action = (api.webkit_navigation_policy_decision_get_navigation_action)(self.raw());
            if action.is_null() {
                return None;
            }
            from_glib_none((api.webkit_navigation_action_get_request)(action)
                as *mut glib::gobject_ffi::GObject)
        }
    }
}

impl ResponsePolicyDecision {
    pub(crate) fn response(&self) -> Option<URIResponse> {
        // SAFETY: borrowed from the decision.
        unsafe {
            from_glib_none(
                (loaded().webkit_response_policy_decision_get_response)(self.raw())
                    as *mut glib::gobject_ffi::GObject,
            )
        }
    }

    pub(crate) fn is_main_frame_main_resource(&self) -> bool {
        // SAFETY: a live decision.
        unsafe {
            (loaded().webkit_response_policy_decision_is_main_frame_main_resource)(self.raw()) != 0
        }
    }

    pub(crate) fn is_mime_type_supported(&self) -> bool {
        // SAFETY: a live decision.
        unsafe {
            (loaded().webkit_response_policy_decision_is_mime_type_supported)(self.raw()) != 0
        }
    }

    pub(crate) fn ignore(&self) {
        self.upcast_ref::<PolicyDecision>().ignore();
    }
}

impl URIRequest {
    pub(crate) fn new(uri: &str) -> Result<Self, String> {
        let api = api()?;
        let uri = c(uri);
        // SAFETY: returns a new full reference.
        Ok(unsafe {
            from_glib_full(
                (api.webkit_uri_request_new)(uri.as_ptr()) as *mut glib::gobject_ffi::GObject
            )
        })
    }

    pub(crate) fn uri(&self) -> Option<String> {
        // SAFETY: the request's string.
        unsafe { string((loaded().webkit_uri_request_get_uri)(self.raw())) }
    }

    pub(crate) fn http_method(&self) -> Option<String> {
        // SAFETY: the request's string.
        unsafe { string((loaded().webkit_uri_request_get_http_method)(self.raw())) }
    }

    pub(crate) fn http_headers(&self) -> Option<MessageHeaders> {
        // SAFETY: borrowed from the request.
        MessageHeaders::borrowed(
            unsafe { (loaded().webkit_uri_request_get_http_headers)(self.raw()) },
            self,
        )
    }
}

impl URIResponse {
    pub(crate) fn uri(&self) -> Option<String> {
        // SAFETY: the response's string.
        unsafe { string((loaded().webkit_uri_response_get_uri)(self.raw())) }
    }

    pub(crate) fn suggested_filename(&self) -> Option<String> {
        // SAFETY: the response's string.
        unsafe {
            string((loaded().webkit_uri_response_get_suggested_filename)(
                self.raw(),
            ))
        }
    }

    pub(crate) fn mime_type(&self) -> Option<String> {
        // SAFETY: the response's string.
        unsafe { string((loaded().webkit_uri_response_get_mime_type)(self.raw())) }
    }

    pub(crate) fn content_length(&self) -> u64 {
        // SAFETY: a live response.
        unsafe { (loaded().webkit_uri_response_get_content_length)(self.raw()) }
    }

    pub(crate) fn http_headers(&self) -> Option<MessageHeaders> {
        // SAFETY: borrowed from the response.
        MessageHeaders::borrowed(
            unsafe { (loaded().webkit_uri_response_get_http_headers)(self.raw()) },
            self,
        )
    }
}

impl UserMediaPermissionRequest {
    pub(crate) fn is_for_audio_device(&self) -> bool {
        // SAFETY: a live request.
        unsafe { (loaded().webkit_user_media_permission_is_for_audio_device)(self.raw()) != 0 }
    }

    pub(crate) fn is_for_video_device(&self) -> bool {
        // SAFETY: a live request.
        unsafe { (loaded().webkit_user_media_permission_is_for_video_device)(self.raw()) != 0 }
    }

    pub(crate) fn is_for_display_device(&self) -> bool {
        // SAFETY: a live request.
        unsafe { (loaded().webkit_user_media_permission_is_for_display_device)(self.raw()) != 0 }
    }
}

/// `webkit_permission_request_allow` or `_deny` on any permission request.
pub(crate) fn answer_permission(request: &glib::Object, allow: bool) {
    let api = loaded();
    let raw = request.as_ptr() as Ptr;
    // SAFETY: a live WebKitPermissionRequest.
    unsafe {
        if allow {
            (api.webkit_permission_request_allow)(raw)
        } else {
            (api.webkit_permission_request_deny)(raw)
        }
    }
}

impl Download {
    pub(crate) fn web_view(&self) -> Option<WebView> {
        // SAFETY: borrowed from the download.
        unsafe {
            from_glib_none(
                (loaded().webkit_download_get_web_view)(self.raw()) as *mut gtk::ffi::GtkWidget
            )
        }
    }

    pub(crate) fn request(&self) -> Option<URIRequest> {
        // SAFETY: borrowed from the download.
        unsafe {
            from_glib_none((loaded().webkit_download_get_request)(self.raw())
                as *mut glib::gobject_ffi::GObject)
        }
    }

    pub(crate) fn response(&self) -> Option<URIResponse> {
        // SAFETY: borrowed from the download.
        unsafe {
            from_glib_none((loaded().webkit_download_get_response)(self.raw())
                as *mut glib::gobject_ffi::GObject)
        }
    }

    pub(crate) fn cancel(&self) {
        // SAFETY: a live download.
        unsafe { (loaded().webkit_download_cancel)(self.raw()) }
    }

    pub(crate) fn set_allow_overwrite(&self, on: bool) {
        // SAFETY: a live download.
        unsafe { (loaded().webkit_download_set_allow_overwrite)(self.raw(), on as c_int) }
    }

    pub(crate) fn set_destination(&self, path: &str) {
        let path = c(path);
        // SAFETY: a live download.
        unsafe { (loaded().webkit_download_set_destination)(self.raw(), path.as_ptr()) }
    }

    pub(crate) fn destination(&self) -> Option<String> {
        // SAFETY: the download's string.
        unsafe { string((loaded().webkit_download_get_destination)(self.raw())) }
    }

    /// `decide-destination`: `f` returns whether it handled it.
    pub(crate) fn connect_decide_destination(
        &self,
        f: impl Fn(&Download) -> bool + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("decide-destination", false, move |values| {
            boolean(f(&arg(values, 0)))
        })
    }

    pub(crate) fn connect_created_destination(
        &self,
        f: impl Fn() + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("created-destination", false, move |_| {
            f();
            None
        })
    }

    pub(crate) fn connect_failed(
        &self,
        f: impl Fn(&glib::Error) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("failed", false, move |values| {
            f(&values[1].get::<glib::Error>().expect("failed's error"));
            None
        })
    }

    pub(crate) fn connect_finished(
        &self,
        f: impl Fn(&Download) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local("finished", false, move |values| {
            f(&arg(values, 0));
            None
        })
    }
}

impl URISchemeRequest {
    pub(crate) fn uri(&self) -> Option<String> {
        // SAFETY: the request's string.
        unsafe { string((loaded().webkit_uri_scheme_request_get_uri)(self.raw())) }
    }

    pub(crate) fn scheme(&self) -> Option<String> {
        // SAFETY: the request's string.
        unsafe { string((loaded().webkit_uri_scheme_request_get_scheme)(self.raw())) }
    }

    pub(crate) fn http_method(&self) -> Option<String> {
        // SAFETY: the request's string.
        unsafe {
            string((loaded().webkit_uri_scheme_request_get_http_method)(
                self.raw(),
            ))
        }
    }

    pub(crate) fn web_view(&self) -> Option<WebView> {
        // SAFETY: borrowed from the request.
        unsafe {
            from_glib_none(
                (loaded().webkit_uri_scheme_request_get_web_view)(self.raw())
                    as *mut gtk::ffi::GtkWidget,
            )
        }
    }

    pub(crate) fn finish_with_response(&self, response: &URISchemeResponse) {
        // SAFETY: a live request and response.
        unsafe {
            (loaded().webkit_uri_scheme_request_finish_with_response)(self.raw(), response.raw())
        }
    }

    pub(crate) fn finish_error(&self, error: &glib::Error) {
        // SAFETY: a live request; the error is copied.
        unsafe {
            (loaded().webkit_uri_scheme_request_finish_error)(self.raw(), error.as_ptr() as *mut _)
        }
    }
}

impl URISchemeResponse {
    pub(crate) fn new(stream: &impl IsA<gio::InputStream>, length: i64) -> Self {
        // SAFETY: returns a new full reference.
        unsafe {
            from_glib_full((loaded().webkit_uri_scheme_response_new)(
                stream.as_ref().as_ptr() as Ptr,
                length,
            ) as *mut glib::gobject_ffi::GObject)
        }
    }

    pub(crate) fn set_content_type(&self, mime: &str) {
        let mime = c(mime);
        // SAFETY: a live response.
        unsafe { (loaded().webkit_uri_scheme_response_set_content_type)(self.raw(), mime.as_ptr()) }
    }

    pub(crate) fn set_status(&self, code: u32) {
        // SAFETY: a live response; no reason phrase.
        unsafe { (loaded().webkit_uri_scheme_response_set_status)(self.raw(), code, ptr::null()) }
    }

    /// Hands `headers` (own reference) to the response.
    pub(crate) fn set_http_headers(&self, headers: MessageHeaders) {
        let api = loaded();
        // SAFETY: the call takes a reference, ours or a new one.
        unsafe {
            let raw = if headers._owner.is_some() {
                (api.soup_message_headers_ref)(headers.raw)
            } else {
                headers.raw
            };
            std::mem::forget(headers);
            (api.webkit_uri_scheme_response_set_http_headers)(self.raw(), raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WebKitGTK is not in the process until a page is made, and a page
    /// made from the loaded library is a GTK widget with working settings.
    #[test]
    fn loads_webkit_on_first_use() {
        let mapped = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
        if !cfg!(feature = "webview") {
            assert!(
                !mapped.contains("libwebkitgtk-6.0"),
                "loaded before first use"
            );
        }
        let ran = crate::gtk_test::run(|| {
            let session = match NetworkSession::new_ephemeral() {
                Ok(session) => session,
                Err(err) => {
                    eprintln!("{err}: skipped");
                    return;
                }
            };
            let content = UserContentManager::new().unwrap();
            let web = WebView::new(&session, &content).unwrap();
            assert!(web.is::<gtk::Widget>());
            let settings = web.settings().expect("settings");
            settings.set_enable_javascript_markup(false);
            assert!(!settings.property::<bool>("enable-javascript-markup"));
            settings.set_user_agent(Some("nsh-test"));
            assert_eq!(
                settings.property::<Option<String>>("user-agent").as_deref(),
                Some("nsh-test")
            );
            assert!(!web.can_go_back() && !web.can_go_forward());
            web.load_html("<p>hi</p>", None);
            let mapped = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
            assert!(mapped.contains("libwebkitgtk-6.0"));
            let _ = (web.uri(), web.title());
        });
        if ran.is_none() {
            eprintln!("no display: skipped");
        }
    }

    /// Bubblewrap is only tried where WebKit would use it.
    #[test]
    fn tries_bubblewrap_where_webkit_uses_it() {
        let none = |_: &str| false;
        assert!(uses_bubblewrap(none, none));
        for var in ["WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "SNAP"] {
            assert!(!uses_bubblewrap(|name| name == var, none), "{var}");
        }
        for file in ["/.flatpak-info", "/.dockerenv"] {
            assert!(!uses_bubblewrap(none, |path| path == file), "{file}");
        }
    }

    /// The error carries bubblewrap's reason and what to do about it.
    #[test]
    fn says_why_the_sandbox_cannot_start() {
        let err = sandbox_error("bwrap: setting up uid map: Permission denied\n");
        assert!(
            err.contains("(bwrap: setting up uid map: Permission denied)"),
            "{err}"
        );
        assert!(err.contains("allow them for bwrap"), "{err}");
        assert!(sandbox_error("").contains("bubblewrap failed (no reason given)"));
    }
}
