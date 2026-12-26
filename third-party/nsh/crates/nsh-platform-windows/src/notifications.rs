//! Notifications and the badge on Windows (`Command::Notification`, `nsh`'s
//! `Notifications`): toasts through WinRT's `ToastNotificationManager`, the
//! count as the taskbar button's overlay icon (`ITaskbarList3`).
//!
//! NSH apps are not packaged, so the system knows them by nothing but what
//! the process says. Toasts of an unpackaged app need:
//! - an AppUserModelID: the app's id, the one the taskbar groups it by
//!   ([`start`]), set only for a view that owns the process's notifications
//!   (`AppOptions::notifications`, [`start_app`]; `run_app` sets it).
//!   Without it the notifications stay the embedding app's, the permission
//!   is `unavailable` and nothing shows;
//! - the id's registration, `HKCU\Software\Classes\AppUserModelId\<id>`, with
//!   the name and icon toasts show and the COM class that hears presses. Written when
//!   the app first asks about notifications ([`register`]), not on every
//!   start. It needs no Start Menu shortcut;
//! - that class's `LocalServer32`, the command that starts the app when a
//!   toast is pressed after it ended. The development host writes none: it
//!   has no app to start without its arguments, so there a press is heard
//!   only while it runs.
//!
//! Windows has no permission prompt: a toast shows unless the user turned the
//! app's or all notifications off in Settings, which is what `denied` is, so
//! the permission is never `default` and asking asks nothing.
//!
//! A notification's icon ([`Notification::icon`]) is the toast's
//! `appLogoOverride` image, which toasts name by a file. The system reads it
//! whenever it draws the toast, also from the notification center after the
//! app ended, so it stays in the app's directory of icons ([`icon_dir`])
//! until the toast is replaced or closed here, or is older than the system
//! keeps toasts ([`ICON_LIFE`]).
//!
//! [`Activator`] delivers presses on the UI thread that owns the listener,
//! running directly when COM calls on that thread and posting otherwise.
//! The class is registered with COM on every start ([`start`]), before the
//! window opens: a toast left in the notification center by an earlier run
//! would otherwise start a second process when pressed.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime},
};

use nsh_core::{
    EventKind, EventPayload, ImageSource, PayloadValue, ROOT_ID,
    notifications::{
        Notification, NotificationCommand, NotificationEvent, NotificationPermission,
        NotificationPress, WaitingIcons, windows_registry,
    },
};
use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND, HWND, RECT},
        Graphics::Gdi::{
            ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
            CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET,
            DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER,
            DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FW_BOLD, GdiFlush, HGDIOBJ,
            OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance, CoRegisterClassObject,
                IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
            },
            Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyW, RegDeleteTreeW, RegSetKeyValueW},
        },
        UI::{
            HiDpi::GetSystemMetricsForDpi,
            Notifications::{
                INotificationActivationCallback, INotificationActivationCallback_Impl,
                NOTIFICATION_USER_INPUT_DATA,
            },
            Shell::{ITaskbarList3, TaskbarList},
            WindowsAndMessaging::{
                CreateIconIndirect, DestroyIcon, GA_ROOT, GetAncestor, HICON, ICONINFO, IsIconic,
                RegisterWindowMessageW, SM_CXSMICON, SW_RESTORE, SW_SHOWNOACTIVATE, ShowWindow,
            },
        },
    },
    core::{BOOL, GUID, HSTRING, IUnknown, Interface, PCWSTR, Ref, Result, implement, w},
};

use crate::{surface::Surface, window::UiThread};

/// The group of every toast: a toast is found by its tag and group.
const GROUP: &str = "nsh";
/// The longest tag Windows takes, in UTF-16 units.
const MAX_TAG: usize = 64;
/// The most buttons a toast takes: Windows refuses one with more.
const MAX_ACTIONS: usize = 5;
/// The longest AppUserModelID the registration takes.
const MAX_APP_ID: usize = 129;
/// What the system passes the app it starts for a press. The release runner
/// reads no arguments.
const ACTIVATED_ARG: &str = "-ToastActivated";
/// How long after a press a window the app opens for it comes to the front.
const FRONT_LIFETIME: Duration = Duration::from_secs(30);
/// The largest count the overlay icon has room for.
const MAX_BADGE: u32 = 99;
/// The scale an icon is loaded at, over a menu icon's side: 144 pixels, the
/// 48 a toast shows it at on a 300 % screen.
const ICON_SCALE: f32 = 9.0;
/// How long the notification center keeps a toast.
const ICON_LIFE: Duration = Duration::from_secs(3 * 24 * 60 * 60);

thread_local! {
    /// The app's id and name, when the process is an app of its own.
    static APP: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    /// The app's icon file, which toasts show.
    static ICON: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// The id is registered ([`register`]).
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
    /// The notifications waiting for their icons.
    static WAITING: RefCell<WaitingIcons> = RefCell::default();
    /// The surface that listens to presses, once the app does.
    static LISTENER: RefCell<Option<Weak<Surface>>> = const { RefCell::new(None) };
    /// Presses before the app listens.
    static PRESSES: RefCell<Vec<NotificationPress>> = const { RefCell::new(Vec::new()) };
    /// When a press found no window to bring to the front: the next one to
    /// show takes it ([`take_front`]).
    static FRONT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Makes the process the app `id` ([`start`]) for an [`AppView`] that owns
/// its notifications (`AppOptions::notifications`), once per process: the
/// first such view's app wins.
///
/// [`AppView`]: crate::AppView
pub(crate) fn start_app(id: &str, name: &str, icon: Option<&Path>) {
    if APP.with(|app| app.borrow().is_some()) {
        return;
    }
    crate::system::set_app_id(id);
    start(id, name, icon);
}

/// Makes the process the app `id`, named `name`, for toasts, and starts
/// hearing their presses. On the UI thread, in its apartment, before the
/// message loop.
pub(crate) fn start(id: &str, name: &str, icon: Option<&Path>) {
    if id.encode_utf16().count() > MAX_APP_ID {
        log::warn!("notifications: the app id is over {MAX_APP_ID} characters: none will show");
        return;
    }
    APP.with(|app| *app.borrow_mut() = Some((id.to_owned(), name.to_owned())));
    ICON.with(|i| *i.borrow_mut() = icon.and_then(|icon| std::path::absolute(icon).ok()));
    let factory: IClassFactory = Factory {
        ui: UiThread::current(),
    }
    .into();
    // SAFETY: a valid class id and factory. The registration lasts as the
    // process does, so its cookie is not kept.
    let registered = unsafe {
        CoRegisterClassObject(
            &class_id(id),
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )
    };
    if let Err(err) = registered {
        log::warn!("notifications: presses will not be heard: {err}");
    }
}

/// Applies `command`, reporting to `surface`. On the UI thread.
pub(crate) fn command(surface: &Rc<Surface>, command: &NotificationCommand) {
    #[cfg(test)]
    ON_COMMAND.with(|hook| {
        if let Some(f) = &*hook.borrow() {
            f();
        }
    });
    match command {
        NotificationCommand::SetBadge(count) => {
            surface.notification_badge.set(*count);
            for window in std::iter::once(root(surface)).chain(crate::app_window::hwnds(surface)) {
                apply_badge(window, *count);
            }
        }
        NotificationCommand::Permission { id, ask: _ } => {
            answer_permission(surface, *id, permission());
        }
        NotificationCommand::Show { id, notification } => match &notification.icon {
            Some(source) => show_with_icon(surface, *id, notification, source),
            None => {
                WAITING.with_borrow_mut(|w| w.forget(&notification.id));
                show_now(surface, *id, notification, None);
            }
        },
        NotificationCommand::Close(id) => {
            WAITING.with_borrow_mut(|w| w.forget(id));
            if let Err(err) = close(id) {
                log::warn!("notifications: cannot close: {err}");
            }
        }
        NotificationCommand::CloseAll => {
            WAITING.with_borrow_mut(WaitingIcons::clear);
            if let Err(err) = close_all() {
                log::warn!("notifications: cannot close them: {err}");
            }
        }
        NotificationCommand::Listen => {
            LISTENER.with(|l| *l.borrow_mut() = Some(Rc::downgrade(surface)));
            for press in PRESSES.with(|p| std::mem::take(&mut *p.borrow_mut())) {
                pressed(press);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
thread_local! {
    /// Called as a notification command runs, for tests.
    pub(crate) static ON_COMMAND: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// The message the shell sends a window when its taskbar button is made: the
/// first time, and when Explorer restarts, which forgets the overlay.
pub(crate) fn taskbar_button_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: a valid string.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) })
}

/// Puts the count back on the host's taskbar button just made.
pub(crate) fn button_created(surface: &Surface) {
    reapply_badge(surface, root(surface));
}

/// Restores the owning surface's badge on a newly made taskbar button.
pub(crate) fn reapply_badge(surface: &Surface, window: HWND) {
    let count = surface.notification_badge.get();
    if count != 0 {
        apply_badge(window, count);
    }
}

/// The app's name, when the process is an app of its own.
pub(crate) fn app_name() -> Option<String> {
    app().map(|(_, name)| name)
}

/// The app's id and name, when it has them.
fn app() -> Option<(String, String)> {
    APP.with(|app| app.borrow().clone())
}

/// The toast notifier of the app, its id registered first; `None` without an
/// id of its own.
fn notifier() -> Option<Result<ToastNotifier>> {
    let (id, name) = app()?;
    if !REGISTERED.get() {
        match register(&id, &name) {
            Ok(()) => REGISTERED.set(true),
            Err(err) => return Some(Err(err)),
        }
    }
    Some(ToastNotificationManager::CreateToastNotifierWithId(
        &HSTRING::from(id),
    ))
}

/// Registers the app's id for the current user; again on each run that needs
/// it, as the executable may have moved.
fn register(id: &str, name: &str) -> Result<()> {
    let class = windows_registry::class_key(id);
    let app_key = windows_registry::app_key(id);
    set_value(&app_key, Some("DisplayName"), name)?;
    set_value(&app_key, Some("CustomActivator"), &class)?;
    // The icon toasts show by the app's name; without one, a blank one.
    let icon = ICON.with(|i| i.borrow().clone());
    set_value(
        &app_key,
        Some("IconUri"),
        &icon
            .map(|icon| icon.display().to_string())
            .unwrap_or_default(),
    )?;
    if !cfg!(feature = "dev") {
        let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_thread())?;
        set_value(
            &format!(
                "{}\\LocalServer32",
                windows_registry::class_registry_key(id)
            ),
            None,
            &format!("\"{}\" {ACTIVATED_ARG}", exe.display()),
        )?;
    }
    Ok(())
}

/// Removes what [`register`] wrote for the app `id`, so that Settings no
/// longer lists it and an old toast does not start a removed executable:
/// `run_app` does it for [`windows_registry::UNREGISTER_ARG`], the argument
/// an installer's uninstall step passes. Keys already gone are fine.
pub(crate) fn unregister(id: &str) {
    let _ = std::fs::remove_dir_all(icon_dir(id));
    for key in [
        windows_registry::app_key(id),
        windows_registry::class_registry_key(id),
    ] {
        // SAFETY: a valid string.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&key)) };
        // SAFETY: as above; the tree removed, the key itself goes.
        let status = if status.is_ok() {
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(&key)) }
        } else {
            status
        };
        if status.is_err() && status != ERROR_FILE_NOT_FOUND {
            log::warn!("notifications: cannot remove {key}: {status:?}");
        }
    }
}

/// Sets a string under `HKEY_CURRENT_USER`, making the key when missing.
fn set_value(key: &str, name: Option<&str>, value: &str) -> Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let name = name.map(HSTRING::from);
    // SAFETY: valid strings, and `data` with its length in bytes.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            name.as_ref()
                .map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr())),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    }
    .ok()
}

fn permission() -> NotificationPermission {
    let setting = match notifier() {
        None => return NotificationPermission::Unavailable,
        Some(notifier) => notifier.and_then(|n| setting(&n)),
    };
    match setting {
        Ok(NotificationSetting::Enabled) => NotificationPermission::Granted,
        Ok(_) => NotificationPermission::Denied,
        Err(err) => {
            log::warn!("notifications: cannot read the setting: {err}");
            NotificationPermission::Unavailable
        }
    }
}

/// The user's setting for the app's notifications. An app that has not
/// shown one yet has no entry in Settings > System > Notifications, and
/// `Setting` fails with `ERROR_NOT_FOUND` until the first toast makes it:
/// nothing turned off, so they are on.
fn setting(notifier: &ToastNotifier) -> Result<NotificationSetting> {
    match notifier.Setting() {
        Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(NotificationSetting::Enabled),
        setting => setting,
    }
}

/// Shows `notification` once its icon is loaded and written, and without it
/// when that fails. One the app has shown again or closed meanwhile is not
/// shown: it counts as shown and replaced.
fn show_with_icon(
    surface: &Rc<Surface>,
    request: u32,
    notification: &Notification,
    source: &ImageSource,
) {
    let load = WAITING.with_borrow_mut(|w| w.wait(&notification.id));
    let file = app().map(|(app, _)| icon_file(&app, &notification.id, stamp()));
    let (weak, notification) = (Rc::downgrade(surface), notification.clone());
    let (name, uri) = (notification.id.clone(), source.uri.clone());
    let ready = move |file: std::result::Result<PathBuf, String>| {
        let current = WAITING.with_borrow_mut(|w| w.take(&notification.id, load));
        let Some(surface) = weak.upgrade().filter(|_| current) else {
            if let Ok(file) = file {
                remove_file(file);
            }
            if let Some(surface) = weak.upgrade() {
                answer_shown(&surface, request, true);
            }
            return;
        };
        let file = file
            .inspect_err(|e| log::warn!("notifications: the icon {uri} is not shown: {e}"))
            .ok();
        show_now(&surface, request, &notification, file.as_deref());
    };
    let loading = crate::image::load_menu_icon(surface, source, ICON_SCALE, move |icon| {
        match (icon, file) {
            // Closed meanwhile: nothing of it is written.
            _ if !WAITING.with_borrow(|w| w.is_waiting(&name, load)) => {
                ready(Err("it no longer waits".to_owned()));
            }
            (Ok(icon), Some(file)) => {
                let (_, written) = crate::image::on_main(ready);
                std::thread::spawn(move || written(write_icon(&icon.frame, file)));
            }
            (Err(e), _) => ready(Err(e)),
            (Ok(_), None) => ready(Err("the app has no notifications of its own".to_owned())),
        }
    });
    // The notification waits for it, not a view: the load runs to its end.
    if let Some(loading) = loading {
        loading.detach();
    }
}

/// Shows `notification` now, with the image file `icon`, and answers
/// `request`.
fn show_now(surface: &Surface, request: u32, notification: &Notification, icon: Option<&Path>) {
    let shown = show(notification, icon);
    if let Err(err) = &shown {
        log::warn!("notifications: not shown: {err}");
    }
    let shown = shown.unwrap_or(false);
    if shown {
        // The toast it replaced needs its image no more.
        let before = icon.and_then(icon_stamp).unwrap_or_else(stamp);
        remove_icons(Some(&notification.id), before);
    } else if let Some(icon) = icon {
        remove_file(icon.to_owned());
    }
    answer_shown(surface, request, shown);
}

/// Whether the system took `notification`, with the image file `icon`.
fn show(notification: &Notification, icon: Option<&Path>) -> Result<bool> {
    let Some(notifier) = notifier() else {
        return Ok(false);
    };
    let notifier = notifier?;
    if setting(&notifier)? != NotificationSetting::Enabled {
        return Ok(false);
    }
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(toast_xml(notification, icon)))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    toast.SetTag(&HSTRING::from(tag(&notification.id)))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    // A headless app's goes to the notification center without a banner.
    toast.SetSuppressPopup(crate::headless::is_enabled())?;
    notifier.Show(&toast)?;
    Ok(true)
}

/// Now, as the names of icon files have it: nanoseconds since 1970.
fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// Where the images of the app's toasts are, each app's its own.
fn icon_dir(app: &str) -> PathBuf {
    std::env::temp_dir()
        .join("nsh-notifications")
        .join(format!("{:032x}", hash(app)))
}

/// The image file of the notification `id` shown at `stamp`: a file of its
/// own each time, as the toast it replaces still shows the one before.
fn icon_file(app: &str, id: &str, stamp: u128) -> PathBuf {
    icon_dir(app).join(format!("{:032x}-{stamp}.png", hash(id)))
}

/// When the toast of `file` ([`icon_file`]) was shown.
fn icon_stamp(file: &Path) -> Option<u128> {
    let (_, stamp) = file.file_stem()?.to_str()?.split_once('-')?;
    stamp.parse().ok()
}

/// Writes `icon` to `file`. On a worker thread.
fn write_icon(icon: &crate::image::Frame, file: PathBuf) -> std::result::Result<PathBuf, String> {
    let (width, height) = icon.size();
    let png = nsh_core::image::rgba_png(width, height, &straight_rgba(icon.data()));
    let written = match file.parent() {
        Some(dir) => std::fs::create_dir_all(dir),
        None => Ok(()),
    };
    written
        .and_then(|()| std::fs::write(&file, png))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// Removes an icon no toast shows, on a worker thread.
fn remove_file(file: PathBuf) {
    std::thread::spawn(move || {
        let _ = std::fs::remove_file(file);
    });
}

/// Premultiplied BGRA pixels as straight RGBA.
fn straight_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bgra.len());
    for &[b, g, r, a] in bgra.as_chunks::<4>().0 {
        let un = |c: u8| match a {
            0 => 0,
            _ => ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8,
        };
        out.extend_from_slice(&[un(r), un(g), un(b), a]);
    }
    out
}

/// Removes, on a worker thread, the images of the toasts called `id` (`None`:
/// of all of them) shown before `before`, and those of toasts the system no
/// longer keeps, which an earlier run of the app may have left.
fn remove_icons(id: Option<&str>, before: u128) {
    let Some((app, _)) = app() else { return };
    let dir = icon_dir(&app);
    if !dir.exists() {
        return;
    }
    let name = id.map(|id| format!("{:032x}-", hash(id)));
    let expired = stamp().saturating_sub(ICON_LIFE.as_nanos());
    std::thread::spawn(move || {
        for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = file.path();
            let Some(stamp) = icon_stamp(&path) else {
                continue;
            };
            let named = name
                .as_ref()
                .is_none_or(|name| file.file_name().to_string_lossy().starts_with(name));
            if (named && stamp < before) || stamp < expired {
                let _ = std::fs::remove_file(path);
            }
        }
    });
}

/// `path` as the `file:` URL a toast names its image by.
fn file_url(path: &Path) -> String {
    use std::fmt::Write;
    let mut url = "file:///".to_owned();
    for b in path.to_string_lossy().bytes() {
        match b {
            b'\\' => url.push('/'),
            b if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) => url.push(b as char),
            b => {
                let _ = write!(url, "%{b:02X}");
            }
        }
    }
    url
}

fn close(id: &str) -> Result<()> {
    let Some((app, _)) = app() else {
        return Ok(());
    };
    remove_icons(Some(id), stamp());
    ToastNotificationManager::History()?.RemoveGroupedTagWithId(
        &HSTRING::from(tag(id)),
        &HSTRING::from(GROUP),
        &HSTRING::from(app),
    )
}

/// Removes NSH's toasts of the app from the notification center, those an
/// earlier run left included: the history is the app id's.
fn close_all() -> Result<()> {
    let Some((app, _)) = app() else {
        return Ok(());
    };
    remove_icons(None, stamp());
    ToastNotificationManager::History()?
        .RemoveGroupWithId(&HSTRING::from(GROUP), &HSTRING::from(app))
}

/// The toast showing `notification`. A press hands back its `launch`, or its
/// button's `arguments`, exactly: [`press_arguments`].
fn toast_xml(notification: &Notification, icon: Option<&Path>) -> String {
    let mut lines = format!("<text>{}</text>", escape(&notification.title));
    if !notification.body.is_empty() {
        lines += &format!("<text>{}</text>", escape(&notification.body));
    }
    if let Some(icon) = icon {
        lines += &format!(
            "<image placement=\"appLogoOverride\" src=\"{}\"/>",
            file_url(icon)
        );
    }
    let audio = if notification.silent {
        "<audio silent=\"true\"/>"
    } else {
        ""
    };
    let mut actions = String::new();
    for action in notification.actions.iter().take(MAX_ACTIONS) {
        actions += &format!(
            "<action content=\"{}\" arguments=\"{}\"/>",
            escape(&action.label),
            press_arguments(&notification.id, Some(&action.id))
        );
    }
    if !actions.is_empty() {
        actions = format!("<actions>{actions}</actions>");
    }
    format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\">{lines}</binding></visual>{audio}{actions}</toast>",
        press_arguments(&notification.id, None)
    )
}

/// What a press of the notification `id`, or of its button `action`, hands
/// back: the ids in hex, as an id can be anything and XML cannot, with `:`
/// between them.
fn press_arguments(id: &str, action: Option<&str>) -> String {
    match action {
        Some(action) => format!("{}:{}", hex(id), hex(action)),
        None => hex(id),
    }
}

/// The press [`press_arguments`] wrote, or `None` for arguments that are not
/// NSH's.
fn press(arguments: &str) -> Option<NotificationPress> {
    let (id, action) = match arguments.split_once(':') {
        Some((id, action)) => (id, Some(from_hex(action)?)),
        None => (arguments, None),
    };
    let id = from_hex(id).filter(|id| !id.is_empty())?;
    Some(NotificationPress::new(id, action))
}

/// `text` as XML content or an attribute's value, without what XML cannot hold.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c < ' ' || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

/// The tag of the toast called `id`: itself when Windows takes it, its hash
/// when it is too long.
fn tag(id: &str) -> String {
    if !id.is_empty() && id.encode_utf16().count() <= MAX_TAG {
        id.to_owned()
    } else {
        format!("{:032x}", hash(id))
    }
}

/// FNV-1a, 128 bits: stable across runs and builds.
fn hash(text: &str) -> u128 {
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013B;
    const BASIS: u128 = 0x6C62_272E_07BB_0142_62B8_2175_6295_C58D;
    text.bytes().fold(BASIS, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(PRIME)
    })
}

/// The COM class of the app `id` ([`windows_registry::class_id`]).
fn class_id(id: &str) -> GUID {
    GUID::from_u128(windows_registry::class_id(id))
}

/// Makes the app's [`Activator`]s for COM.
#[implement(IClassFactory)]
struct Factory {
    ui: UiThread,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if outer.is_some() {
            return Err(windows::Win32::Foundation::CLASS_E_NOAGGREGATION.into());
        }
        let activator: INotificationActivationCallback = Activator { ui: self.ui }.into();
        // SAFETY: COM's output pointer and the interface it asks for.
        unsafe { activator.query(interface, object) }.ok()
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Hears the presses of the app's toasts.
#[implement(INotificationActivationCallback)]
struct Activator {
    ui: UiThread,
}

impl INotificationActivationCallback_Impl for Activator_Impl {
    fn Activate(
        &self,
        _app: &PCWSTR,
        arguments: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> Result<()> {
        // SAFETY: a string of the call, or null.
        let arguments = if arguments.is_null() {
            String::new()
        } else {
            unsafe { arguments.to_string() }.unwrap_or_default()
        };
        if let Some(press) = press(&arguments) {
            // Run synchronously when COM is already on the UI thread (STA) so
            // foreground activation happens before Activate returns; marshal
            // otherwise (e.g. MTA RPC worker thread).
            if self.ui.is_current() {
                pressed(press);
            } else {
                self.ui.invoke(move || pressed(press));
            }
        }
        Ok(())
    }
}

/// Reports a press to the app and brings it to the front, with its next
/// window when none shows, or keeps the press until the app listens.
fn pressed(press: NotificationPress) {
    let listener = LISTENER.with(|l| l.borrow().as_ref().and_then(Weak::upgrade));
    let Some(surface) = listener else {
        FRONT.set(Some(Instant::now()));
        PRESSES.with(|p| p.borrow_mut().push(press));
        return;
    };
    if let Some(window) = crate::app_window::activation_target(&surface, root(&surface)) {
        FRONT.set(None);
        // SAFETY: plain calls on the chosen window.
        unsafe {
            if IsIconic(window).as_bool() {
                let command = if crate::window::in_background() {
                    SW_SHOWNOACTIVATE
                } else {
                    SW_RESTORE
                };
                let _ = ShowWindow(window, command);
            }
        }
        crate::window::set_foreground(window);
    } else {
        FRONT.set(Some(Instant::now()));
    }
    surface.event(ROOT_ID, EventKind::Notification, press.into_payload());
}

/// Whether the window showing at `now` comes to the front for a press, once.
/// A press that started the app comes before its first window shows, and a
/// process the system started for one does not get the foreground by showing
/// a window.
pub(crate) fn take_front(now: Instant) -> bool {
    FRONT
        .take()
        .is_some_and(|pressed| now.saturating_duration_since(pressed) <= FRONT_LIFETIME)
}

fn answer_permission(surface: &Surface, id: u32, permission: NotificationPermission) {
    surface.event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![
            (NotificationEvent::ID, PayloadValue::Number(f64::from(id))),
            (
                NotificationEvent::PERMISSION,
                PayloadValue::Str(permission.as_str().to_owned()),
            ),
        ]),
    );
}

fn answer_shown(surface: &Surface, id: u32, shown: bool) {
    surface.event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![
            (NotificationEvent::ID, PayloadValue::Number(f64::from(id))),
            (NotificationEvent::SHOWN, PayloadValue::Bool(shown)),
        ]),
    );
}

/// The top-level window that hosts `surface`.
fn root(surface: &Surface) -> HWND {
    // SAFETY: a plain call; a destroyed window gives a null one.
    unsafe { GetAncestor(surface.hwnd(), GA_ROOT) }
}

/// Shows the count on a window's taskbar button. If the button does not
/// exist yet, [`reapply_badge`] restores the badge when the shell makes it.
fn apply_badge(window: HWND, count: u32) {
    if window.is_invalid() {
        return;
    }
    if let Err(err) = set_overlay(window, count) {
        log::debug!("notifications: no badge yet: {err}");
    }
}

fn set_overlay(window: HWND, count: u32) -> Result<()> {
    // SAFETY: COM is initialized on the UI thread. Initialize the taskbar
    // interface before allocating an icon so either failure returns safely.
    let taskbar = unsafe {
        let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        taskbar.HrInit()?;
        taskbar
    };
    let label = badge_label(count);
    let icon = if count == 0 {
        HICON::default()
    } else {
        badge_icon(&label, crate::window::dpi(window))?
    };
    let description = HSTRING::from(label.as_str());
    // SAFETY: a valid icon (or null to clear). The taskbar copies the icon,
    // so destroy it even if setting the overlay fails.
    unsafe {
        let set = taskbar.SetOverlayIcon(window, icon, &description);
        if !icon.is_invalid() {
            let _ = DestroyIcon(icon);
        }
        set
    }
}

/// What the overlay says of `count`; empty for none.
fn badge_label(count: u32) -> String {
    match count {
        0 => String::new(),
        1..=MAX_BADGE => count.to_string(),
        _ => format!("{MAX_BADGE}+"),
    }
}

/// `label` white on a red disc, an icon of the small icon's size at `dpi`.
fn badge_icon(label: &str, dpi: u32) -> Result<HICON> {
    // SAFETY: plain calls.
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(16);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            // Top-down.
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let pixels = (size * size) as usize;
    // SAFETY: GDI objects made and released here. `bits` has `pixels` pixels
    // (its section is as `info` says) while the bitmap lasts, and is read
    // and written once GDI has finished drawing into it (`GdiFlush`).
    unsafe {
        let dc = CreateCompatibleDC(None);
        let color = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old_bitmap = SelectObject(dc, HGDIOBJ(color.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
        let mut text: Vec<u16> = label.encode_utf16().collect();
        // As large as the disc takes: "99+" is wider than one or two digits.
        let mut height = size * 7 / 10;
        let pixels = loop {
            let font = CreateFontW(
                -height,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(dc, HGDIOBJ(font.0));
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: size,
                bottom: size,
            };
            DrawTextW(
                dc,
                &mut text,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
            );
            SelectObject(dc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), pixels);
            if center_text(pixels, size as usize) || height <= 1 {
                break pixels;
            }
            pixels.fill(0);
            height -= 1;
        };
        compose_badge(pixels, size as usize);
        SelectObject(dc, old_bitmap);
        let _ = DeleteDC(dc);

        // A 32-bit color bitmap carries the alpha, so the mask stays empty.
        let mask = CreateBitmap(size, size, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteObject(HGDIOBJ(color.0));
        icon
    }
}

/// How much of a pixel the text drawn white on black covers. Antialiased, not
/// ClearType: every channel holds it.
fn coverage(pixel: u32) -> u32 {
    (pixel >> 8) & 0xFF
}

/// Moves the text in `pixels` (`size` square) to the middle, by what it
/// paints. False, with nothing moved, when it is too large for a disc of
/// `size` with a margin around it.
fn center_text(pixels: &mut [u32], size: usize) -> bool {
    let (mut left, mut top, mut right, mut bottom) = (size, size, 0, 0);
    for (i, pixel) in pixels.iter().enumerate() {
        // Fainter pixels are only the soft edge of the text.
        if coverage(*pixel) >= 64 {
            let (x, y) = (i % size, i / size);
            (left, right) = (left.min(x), right.max(x + 1));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
        }
    }
    if left >= right {
        return true;
    }
    let (width, height) = (right - left, bottom - top);
    let corner = (width as f32).hypot(height as f32) / 2.0;
    if corner > size as f32 / 2.0 - size as f32 / 32.0 {
        return false;
    }
    let shift = |start: usize, length: usize| ((size - length) / 2) as isize - start as isize;
    let (dx, dy) = (shift(left, width), shift(top, height));
    let drawn = pixels.to_vec();
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let x = (i % size).checked_add_signed(-dx).filter(|x| *x < size);
        let y = (i / size).checked_add_signed(-dy).filter(|y| *y < size);
        *pixel = x.zip(y).map_or(0, |(x, y)| drawn[y * size + x]);
    }
    true
}

/// Turns text drawn white on black in `pixels` (BGRA, `size` square) into the
/// badge: white over a red disc, straight alpha as icons have it.
fn compose_badge(pixels: &mut [u32], size: usize) {
    const RED: [f32; 3] = [196.0, 43.0, 28.0];
    let radius = size as f32 / 2.0;
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
        let distance = ((x - radius).powi(2) + (y - radius).powi(2)).sqrt();
        let alpha = (radius - distance + 0.5).clamp(0.0, 1.0);
        let coverage = coverage(*pixel) as f32 / 255.0;
        let [r, g, b] = RED.map(|c| (c + (255.0 - c) * coverage).round() as u32);
        *pixel = (((alpha * 255.0).round() as u32) << 24) | (r << 16) | (g << 8) | b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toast_escapes_text_and_omits_an_empty_body() {
        let xml = toast_xml(&Notification::new("a", "<T> & \u{1}x", ""), None);
        assert_eq!(
            xml,
            "<toast launch=\"61\"><visual><binding template=\"ToastGeneric\">\
             <text>&lt;T&gt; &amp; x</text></binding></visual></toast>"
        );
        assert!(toast_xml(&Notification::new("a", "T", "B"), None).contains("<text>B</text>"));
    }

    #[test]
    fn the_toast_has_a_button_for_each_action_up_to_the_systems_limit() {
        let xml = toast_xml(
            &Notification::new("a", "T", "")
                .action("reply", "Say \"hi\"")
                .action("mute", "Mute"),
            None,
        );
        assert!(
            xml.ends_with(
                "</visual><actions>\
                 <action content=\"Say &quot;hi&quot;\" arguments=\"61:7265706c79\"/>\
                 <action content=\"Mute\" arguments=\"61:6d757465\"/></actions></toast>"
            ),
            "{xml}"
        );
        let many = (0..7).fold(Notification::new("a", "T", ""), |n, i| {
            n.action(i.to_string(), "Label")
        });
        assert_eq!(
            toast_xml(&many, None).matches("<action ").count(),
            MAX_ACTIONS
        );
        assert!(!toast_xml(&Notification::new("a", "T", ""), None).contains("<actions>"));
    }

    #[test]
    fn a_silent_toast_plays_no_sound() {
        let xml = toast_xml(&Notification::new("a", "T", "").silent(true), None);
        assert!(
            xml.ends_with("</visual><audio silent=\"true\"/></toast>"),
            "{xml}"
        );
        assert!(!toast_xml(&Notification::new("a", "T", ""), None).contains("<audio"));
    }

    #[test]
    fn an_icon_is_the_toast_s_logo() {
        let icon = Path::new(r"C:\Users\José & co\1a-2.png");
        let xml = toast_xml(&Notification::new("a", "T", ""), Some(icon));
        assert!(
            xml.contains(
                "<text>T</text><image placement=\"appLogoOverride\" \
                 src=\"file:///C:/Users/Jos%C3%A9%20%26%20co/1a-2.png\"/></binding>"
            ),
            "{xml}"
        );
    }

    #[test]
    fn an_icon_file_says_when_its_toast_was_shown() {
        let file = icon_file("com.example.app", "chat:42", 7);
        assert_eq!(icon_stamp(&file), Some(7));
        assert_ne!(file, icon_file("com.example.app", "chat:42", 8));
        assert_ne!(
            icon_file("com.example.app", "a", 7).parent(),
            icon_file("com.example.other", "a", 7).parent()
        );
        assert_eq!(icon_stamp(Path::new("other.png")), None);
    }

    #[test]
    fn an_icon_is_written_with_straight_alpha() {
        assert_eq!(
            straight_rgba(&[0, 64, 128, 128, 3, 2, 1, 255, 0, 0, 0, 0]),
            [255, 128, 0, 128, 1, 2, 3, 255, 0, 0, 0, 0]
        );
    }

    #[test]
    fn the_toast_loads_in_the_system_parser() {
        use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                // SAFETY: balances initialization after the WinRT objects drop.
                unsafe { RoUninitialize() };
            }
        }
        // SAFETY: this test owns its thread's WinRT apartment.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
        let _apartment = Apartment;
        for silent in [false, true] {
            let notification = Notification::new("chat:\"42\"\n", "<T> & \u{1}", "B\n")
                .silent(silent)
                .action("a\"b", "\"Reply\" & <more>\n");
            let document = XmlDocument::new().unwrap();
            document
                .LoadXml(&HSTRING::from(toast_xml(
                    &notification,
                    Some(Path::new(r"C:\a b.png")),
                )))
                .unwrap();
            ToastNotification::CreateToastNotification(&document).unwrap();
        }
    }

    #[test]
    fn a_press_gets_any_id_back() {
        for id in ["chat:42", "a\"<&>\n", "通知"] {
            for action in [None, Some("reply"), Some("a:b"), Some("回复")] {
                assert_eq!(
                    press(&press_arguments(id, action)),
                    Some(NotificationPress::new(id, action.map(str::to_owned)))
                );
            }
        }
        for other in ["", ":", ":61", "61:zz", "61:61:61", "action=reply"] {
            assert_eq!(press(other), None, "{other}");
        }
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("ff"), None);
    }

    #[test]
    fn a_press_without_a_window_brings_the_next_one_to_the_front_once() {
        let now = Instant::now;
        assert!(!take_front(now()));
        // Before the app listens, as when the press started it.
        LISTENER.with(|l| *l.borrow_mut() = None);
        pressed(NotificationPress::new("a", None));
        assert!(take_front(now()));
        let surface = Surface::new(nsh_engine::Environment::default());
        LISTENER.with(|l| *l.borrow_mut() = Some(Rc::downgrade(&surface)));
        pressed(NotificationPress::new("a", None));
        assert!(take_front(now()));
        assert!(!take_front(now()));
        // The app opened nothing for it: a later window is not its.
        pressed(NotificationPress::new("a", None));
        assert!(!take_front(now() + FRONT_LIFETIME * 2));
        assert!(!take_front(now()));
    }

    #[test]
    fn tags_stay_within_the_limit() {
        assert_eq!(tag("short"), "short");
        let long = "x".repeat(65);
        assert_eq!(tag(&long).len(), 32);
        assert_eq!(tag(&long), tag(&long));
        assert_ne!(tag(&long), tag(&"y".repeat(65)));
        assert_eq!(tag(&"x".repeat(64)).len(), 64);
    }

    #[test]
    fn each_app_has_a_stable_class() {
        let class = class_id("com.example.app");
        assert_eq!(class, class_id("com.example.app"));
        assert_ne!(class, class_id("com.example.other"));
        // The key the installer's uninstaller removes names this class.
        let key = windows_registry::class_key("com.example.app");
        assert_eq!(key, format!("{{{class:?}}}"));
    }

    #[test]
    fn large_counts_are_capped() {
        assert_eq!(badge_label(0), "");
        assert_eq!(badge_label(7), "7");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
    }

    #[test]
    fn setting_a_badge_leaves_other_surfaces_unchanged() {
        let first = Surface::new(nsh_engine::Environment::default());
        let second = Surface::new(nsh_engine::Environment::default());

        command(&first, &NotificationCommand::SetBadge(2));
        assert_eq!(first.notification_badge.get(), 2);
        assert_eq!(second.notification_badge.get(), 0);

        command(&second, &NotificationCommand::SetBadge(1));
        command(&first, &NotificationCommand::SetBadge(0));
        assert_eq!(first.notification_badge.get(), 0);
        assert_eq!(second.notification_badge.get(), 1);
    }

    #[test]
    fn the_badge_is_white_text_on_a_red_disc() {
        let size = 16;
        let mut pixels = vec![0; size * size];
        let center = size * 8 + 8;
        pixels[center] = 0x00FF_FFFF;
        compose_badge(&mut pixels, size);
        assert_eq!(pixels[0] >> 24, 0, "transparent outside the disc");
        assert_eq!(pixels[center], 0xFFFF_FFFF, "the text");
        assert_eq!(pixels[center - 3], 0xFFC4_2B1C, "the disc");
    }

    #[test]
    fn the_badge_icon_is_made_without_a_window() {
        for label in ["7", "99+"] {
            let icon = badge_icon(label, 144).unwrap();
            assert!(!icon.is_invalid());
            // SAFETY: the icon just made.
            unsafe { DestroyIcon(icon) }.unwrap();
        }
    }

    /// The pixels of a badge (BGRA, top-down) and its size.
    fn badge_pixels(label: &str, dpi: u32) -> (Vec<u32>, usize) {
        use windows::Win32::{
            Graphics::Gdi::{BITMAP, GetDIBits, GetObjectW},
            UI::WindowsAndMessaging::GetIconInfo,
        };

        let icon = badge_icon(label, dpi).unwrap();
        // SAFETY: reads the bitmap of the icon just made into a buffer of its
        // size, then releases everything.
        unsafe {
            let mut info = ICONINFO::default();
            GetIconInfo(icon, &mut info).unwrap();
            let mut bitmap = BITMAP::default();
            GetObjectW(
                HGDIOBJ(info.hbmColor.0),
                size_of::<BITMAP>() as i32,
                Some((&raw mut bitmap).cast()),
            );
            let size = bitmap.bmWidth;
            let mut pixels = vec![0u32; (size * size) as usize];
            let mut format = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size,
                    biHeight: -size,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            let lines = GetDIBits(
                dc,
                info.hbmColor,
                0,
                size as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut format,
                DIB_RGB_COLORS,
            );
            assert_eq!(lines, size);
            let _ = DeleteDC(dc);
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            DestroyIcon(icon).unwrap();
            (pixels, size as usize)
        }
    }

    #[test]
    fn a_badges_text_keeps_a_margin_inside_its_disc() {
        // Scales of 100% to 300%.
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            for label in ["7", "10", "88", "99", "99+"] {
                let (pixels, size) = badge_pixels(label, dpi);
                let radius = size as f32 / 2.0;
                let (mut edge, mut left, mut right) = (0.0f32, size, 0);
                let (mut top, mut bottom) = (size, 0);
                for (i, pixel) in pixels.iter().enumerate() {
                    // Green: 43 on the disc, 255 in the text.
                    if coverage(*pixel) <= 96 {
                        continue;
                    }
                    let (x, y) = (i % size, i / size);
                    let from_center = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
                    edge = edge.max(from_center);
                    (left, right) = (left.min(x), right.max(x + 1));
                    (top, bottom) = (top.min(y), bottom.max(y + 1));
                }
                let case = format!("{label} at {dpi} dpi, a disc of {size}");
                assert!(edge <= radius - 0.5, "{case}: text {edge} from its center");
                assert!(bottom >= top + size / 4, "{case}: rows {top}..{bottom}");
                let center = |start: usize, end: usize| (start + end) as f32 / 2.0;
                assert!(
                    (center(left, right) - radius).abs() <= 1.0
                        && (center(top, bottom) - radius).abs() <= 1.0,
                    "{case}: columns {left}..{right}, rows {top}..{bottom}"
                );
            }
        }
    }

    #[test]
    fn activator_delivers_presses_on_the_ui_thread_both_inline_and_across_threads() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };

        let ui = UiThread::current();
        assert!(ui.is_current());
        LISTENER.with(|l| *l.borrow_mut() = None);
        PRESSES.with(|p| p.borrow_mut().clear());

        // Calling Activate on the UI thread delivers synchronously without
        // waiting for the message loop.
        let inline: INotificationActivationCallback = Activator { ui }.into();
        let inline_arg = HSTRING::from(hex("inline-press"));
        // SAFETY: valid null-terminated string and empty user-input slice.
        unsafe { inline.Activate(PCWSTR::null(), &inline_arg, &[]) }.unwrap();
        assert_eq!(
            PRESSES.with(|p| std::mem::take(&mut *p.borrow_mut())),
            vec![NotificationPress::new("inline-press", None)]
        );

        // Calling Activate from another thread posts to the UI thread's
        // dispatcher window.
        std::thread::spawn(move || {
            assert!(!ui.is_current());
            let off_thread: INotificationActivationCallback = Activator { ui }.into();
            let arg = HSTRING::from(press_arguments("cross-thread-press", Some("reply")));
            // SAFETY: valid null-terminated string and empty user-input slice.
            unsafe { off_thread.Activate(PCWSTR::null(), &arg, &[]) }.unwrap();
        })
        .join()
        .unwrap();

        assert!(
            PRESSES.with(|p| p.borrow().is_empty()),
            "cross-thread press waits for the UI message loop"
        );
        let mut msg = MSG::default();
        // SAFETY: pumping queued messages on this thread.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        assert_eq!(
            PRESSES.with(|p| std::mem::take(&mut *p.borrow_mut())),
            vec![NotificationPress::new(
                "cross-thread-press",
                Some("reply".into())
            )]
        );
    }
}
