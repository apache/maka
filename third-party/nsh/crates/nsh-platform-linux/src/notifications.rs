//! Notifications and the badge on Linux (`Command::Notification`, `nsh`'s
//! `Notifications`), on the session bus through GIO:
//!
//! - Notifications are the freedesktop notification service's
//!   (`org.freedesktop.Notifications`), which every desktop's daemon serves.
//!   `GNotification` is not used: it needs a registered, uniquely named
//!   `GApplication`, and neither `run_app` (`NON_UNIQUE`) nor every embedding
//!   host has one, where GNOME's backend could not deliver a press.
//! - The service has no permission to ask for: `granted` while a daemon
//!   answers, `unavailable` otherwise.
//! - Presses reach only the running process: a notification left after the
//!   app exits does nothing when pressed, and the daemon's ids die with the
//!   process, so a restarted app cannot replace or close those it left
//!   (`CloseAll` closes those of this run).
//! - Buttons ([`Notification::action`]) show where the daemon has the
//!   `actions` capability. A daemon may leave a notification on the screen
//!   once its button is pressed (dunst does), so NSH closes it.
//! - The badge is the Unity launcher API's signal
//!   (`com.canonical.Unity.LauncherEntry`), the one standard docks share
//!   (Plasma, Ubuntu's and Dash to Dock). No one listening means no badge.
//!
//! The daemon's numeric id for a notification comes back in the reply to
//! showing it, so the calls run one at a time, in order: a `Close` right
//! after a `Show` waits for the id it needs. A notification with an icon
//! joins them once its icon is loaded: the calls behind it do not wait for a
//! download.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
};

use gtk4::{self as gtk, gdk, gio, glib, glib::prelude::*, prelude::*};
use nsh_core::{
    EventKind, EventPayload, PayloadValue, ROOT_ID,
    notifications::{
        Notification, NotificationCommand, NotificationEvent, NotificationPermission,
        NotificationPress, WaitingIcons,
    },
};
use nsh_engine::EngineControl;

use crate::{image::AssetBase, surface::Surface};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const LAUNCHER_PATH: &str = "/com/canonical/unity/launcherentry/nsh";
const LAUNCHER_INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
/// Milliseconds a daemon has to answer, which holds up the calls behind it.
const TIMEOUT: i32 = 5000;
/// The side in pixels an icon is fitted in: daemons show one at 32 to 64
/// points and shrink a larger one themselves.
const ICON_SIDE: u32 = 128;
/// The service's action for a press of the notification itself.
const DEFAULT_ACTION: &str = "default";
/// What the service's action of a button starts with, the button's id after
/// it, so that one the app calls `default` stays a button.
const BUTTON: &str = "button:";

/// A call waiting for those before it.
enum Call {
    Permission {
        control: EngineControl,
        id: u32,
    },
    Show {
        control: EngineControl,
        id: u32,
        notification: Box<Notification>,
        /// The app's sound, on disk ([`Notification::sound`]).
        sound: Option<String>,
        /// The app's image, loaded ([`Notification::icon`]).
        icon: Option<Icon>,
        surface: Weak<Surface>,
    },
    Close(String),
    /// Every notification this process shows, once those before it have
    /// their ids.
    CloseAll,
}

/// An image as the service's `image-data` takes it: straight RGBA, rows
/// packed.
struct Icon {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Icon {
    fn new(texture: &gdk::Texture) -> Self {
        let mut downloader = gdk::TextureDownloader::new(texture);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (bytes, stride) = downloader.download_bytes();
        let (width, height) = (texture.width(), texture.height());
        let row = width as usize * 4;
        let mut pixels = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            pixels.extend_from_slice(&bytes[y * stride..y * stride + row]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// `(iiibiiay)`: width, height, row stride, alpha, bits per sample,
    /// channels, pixels.
    fn hint(&self) -> glib::Variant {
        glib::Variant::tuple_from_iter([
            self.width.to_variant(),
            self.height.to_variant(),
            (self.width * 4).to_variant(),
            true.to_variant(),
            8i32.to_variant(),
            4i32.to_variant(),
            glib::Variant::array_from_fixed_array(&self.pixels),
        ])
    }
}

/// A notification the daemon shows.
struct Shown {
    number: u32,
    /// The surface that showed it: a press brings its app up.
    surface: Weak<Surface>,
}

/// What the daemon can do, of what NSH asks for.
#[derive(Clone, Copy, Default)]
struct Capabilities {
    /// It reads markup in a body.
    markup: bool,
    /// It shows buttons.
    actions: bool,
}

#[derive(Default)]
struct State {
    app_id: String,
    app_name: String,
    bus: Option<gio::DBusConnection>,
    subscription: Option<gio::SignalSubscription>,
    /// What the daemon can do, once asked.
    capabilities: Option<Capabilities>,
    calls: VecDeque<Call>,
    calling: bool,
    waiting: WaitingIcons,
    shown: HashMap<String, Shown>,
    /// The activation token of the last action, sent just before it.
    token: Option<(u32, String)>,
    /// The engine that listens to presses, once the app does.
    listener: Option<EngineControl>,
    /// Presses before the app listens.
    presses: Vec<NotificationPress>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Names the app to the daemon and the docks. The last surface's wins: they
/// are the same app.
pub(crate) fn set_app(app_id: &str, app_name: &str) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.app_id = app_id.to_owned();
        s.app_name = app_name.to_owned();
    });
}

/// The app's id and name, as [`set_app`] gave them (the tray's too).
pub(crate) fn app() -> (String, String) {
    STATE.with(|s| {
        let s = s.borrow();
        (s.app_id.clone(), s.app_name.clone())
    })
}

/// Applies `command`, reporting through `control`. On the main thread.
pub(crate) fn command(
    control: &EngineControl,
    surface: &Rc<Surface>,
    command: &NotificationCommand,
    base: Option<&AssetBase>,
) {
    let call = match command {
        NotificationCommand::SetBadge(count) => {
            set_badge(*count);
            return;
        }
        NotificationCommand::Listen => {
            let presses = STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.listener = Some(control.clone());
                std::mem::take(&mut s.presses)
            });
            presses.into_iter().for_each(pressed);
            return;
        }
        NotificationCommand::Permission { id, .. } => Call::Permission {
            control: control.clone(),
            id: *id,
        },
        NotificationCommand::Show { id, notification } => {
            let call = Call::Show {
                control: control.clone(),
                id: *id,
                notification: Box::new(notification.clone()),
                sound: sound_file(notification, base),
                icon: None,
                surface: Rc::downgrade(surface),
            };
            if notification.icon.is_some() {
                show_with_icon(surface, notification, call);
                return;
            }
            STATE.with(|s| s.borrow_mut().waiting.forget(&notification.id));
            call
        }
        NotificationCommand::Close(id) => {
            STATE.with(|s| s.borrow_mut().waiting.forget(id));
            Call::Close(id.clone())
        }
        NotificationCommand::CloseAll => {
            STATE.with(|s| s.borrow_mut().waiting.clear());
            Call::CloseAll
        }
        _ => return,
    };
    enqueue(call);
}

/// Runs `call` after those before it.
fn enqueue(call: Call) {
    STATE.with(|s| s.borrow_mut().calls.push_back(call));
    next();
}

/// Enqueues `call`, which shows `notification`, once its icon is loaded, and
/// without it when it does not load. One the app has shown again or closed
/// meanwhile is not shown: it counts as shown and replaced.
fn show_with_icon(surface: &Surface, notification: &Notification, mut call: Call) {
    let Some(source) = &notification.icon else {
        return;
    };
    let (name, uri) = (notification.id.clone(), source.uri.clone());
    let load = STATE.with(|s| s.borrow_mut().waiting.wait(&name));
    crate::image::load_icon(surface, source, ICON_SIDE, move |result| {
        let Call::Show {
            control, id, icon, ..
        } = &mut call
        else {
            return;
        };
        if !STATE.with(|s| s.borrow_mut().waiting.take(&name, load)) {
            answer_shown(control, *id, true);
            return;
        }
        match result {
            Ok((texture, _)) => *icon = Some(Icon::new(&texture)),
            Err(e) => log::warn!("notifications: the icon {uri} did not load: {e}"),
        }
        enqueue(call);
    });
}

/// Runs the next call, unless one is running.
fn next() {
    let call = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.calling {
            return None;
        }
        let call = s.calls.pop_front();
        s.calling = call.is_some();
        call
    });
    let Some(call) = call else { return };
    with_bus(move |bus| run(bus, call));
}

fn finished() {
    STATE.with(|s| s.borrow_mut().calling = false);
    next();
}

/// Calls `f` with the session bus, or `None` if there is none.
fn with_bus(f: impl FnOnce(Option<gio::DBusConnection>) + 'static) {
    if let Some(bus) = STATE.with(|s| s.borrow().bus.clone()) {
        f(Some(bus));
        return;
    }
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
        let bus = bus.ok();
        if let Some(bus) = &bus {
            connected(bus);
        }
        f(bus);
    });
}

/// Keeps `bus` and subscribes to the daemon's signals, before showing
/// anything so that no press can be missed.
fn connected(bus: &gio::DBusConnection) {
    if STATE.with(|s| s.borrow_mut().bus.replace(bus.clone()).is_some()) {
        return;
    }
    let subscription = bus.subscribe_to_signal(
        Some(SERVICE),
        Some(SERVICE),
        None,
        Some(PATH),
        None,
        gio::DBusSignalFlags::NONE,
        |signal| on_signal(signal.signal_name, signal.parameters),
    );
    STATE.with(|s| s.borrow_mut().subscription = Some(subscription));
}

fn on_signal(member: &str, args: &glib::Variant) {
    match member {
        "ActivationToken" => {
            if let Some(token) = args.get::<(u32, String)>() {
                STATE.with(|s| s.borrow_mut().token = Some(token));
            }
        }
        "ActionInvoked" => {
            if let Some((number, action)) = args.get::<(u32, String)>()
                && let Some(button) = button(&action)
            {
                invoked(number, button);
            }
        }
        "NotificationClosed" => {
            if let Some((number, _reason)) = args.get::<(u32, u32)>() {
                STATE.with(|s| s.borrow_mut().shown.retain(|_, n| n.number != number));
            }
        }
        _ => {}
    }
}

/// The button the service's `action` is the press of: its id, or `None` for
/// the notification itself. `None` for an action that is not NSH's.
fn button(action: &str) -> Option<Option<String>> {
    if action == DEFAULT_ACTION {
        return Some(None);
    }
    Some(Some(action.strip_prefix(BUTTON)?.to_owned()))
}

/// The user pressed notification `number`, or its button called `button`. It
/// may be another app's: the signals are broadcast.
fn invoked(number: u32, button: Option<String>) {
    let (found, token) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let token = s.token.take().filter(|(n, _)| *n == number).map(|(_, t)| t);
        let found = s
            .shown
            .iter()
            .find(|(_, n)| n.number == number)
            .map(|(id, n)| (id.clone(), n.surface.clone()));
        (found, token)
    });
    let Some((id, surface)) = found else { return };
    // The daemon took the focus away; other platforms' systems bring the app
    // up themselves.
    if let Some(surface) = surface.upgrade() {
        if surface.standalone.get() {
            // The standalone app's host window stays hidden (Window Model
            // v2): its `reopen` listeners show or focus the app's own window,
            // as on a second launch, with the daemon's token.
            if let Some(token) = token {
                crate::window::give_activation_token(token);
            }
            crate::window::reopen(&surface);
        } else if let Some(window) = surface.root.root().and_downcast::<gtk::Window>() {
            // An embedding host's window holds the view.
            if let Some(token) = token {
                window.set_startup_id(&token);
            }
            window.present();
        }
    }
    if button.is_some() {
        STATE.with(|s| s.borrow_mut().calls.push_back(Call::Close(id.clone())));
        next();
    }
    pressed(NotificationPress::new(id, button));
}

/// Reports a press to the app, or keeps it until the app listens.
fn pressed(press: NotificationPress) {
    match STATE.with(|s| s.borrow().listener.clone()) {
        Some(control) => {
            control.dispatch_event(ROOT_ID, EventKind::Notification, press.into_payload())
        }
        None => STATE.with(|s| s.borrow_mut().presses.push(press)),
    }
}

fn run(bus: Option<gio::DBusConnection>, call: Call) {
    match call {
        Call::Permission { control, id } => {
            let Some(bus) = bus else {
                answer_permission(&control, id, false);
                return finished();
            };
            // Also starts a daemon that the bus can activate.
            call_daemon(&bus, "GetServerInformation", None, move |reply| {
                answer_permission(&control, id, reply.is_ok());
                finished();
            });
        }
        Call::Show {
            control,
            id,
            notification,
            sound,
            icon,
            surface,
        } => {
            let Some(bus) = bus else {
                answer_shown(&control, id, false);
                return finished();
            };
            with_capabilities(&bus.clone(), move |can| {
                show(&bus, control, id, &notification, sound, icon, surface, can);
            });
        }
        Call::Close(id) => {
            let number = STATE
                .with(|s| s.borrow_mut().shown.remove(&id))
                .map(|n| n.number);
            let (Some(bus), Some(number)) = (bus, number) else {
                return finished();
            };
            call_daemon(
                &bus,
                "CloseNotification",
                Some(&(number,).to_variant()),
                |_| finished(),
            );
        }
        Call::CloseAll => {
            // One `Close` each, next in line.
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let names: Vec<String> = s.shown.keys().cloned().collect();
                for name in names {
                    s.calls.push_front(Call::Close(name));
                }
            });
            finished();
        }
    }
}

/// Calls `f` with what the daemon can do.
fn with_capabilities(bus: &gio::DBusConnection, f: impl FnOnce(Capabilities) + 'static) {
    if let Some(capabilities) = STATE.with(|s| s.borrow().capabilities) {
        f(capabilities);
        return;
    }
    call_daemon(bus, "GetCapabilities", None, move |reply| {
        let names = reply.ok().and_then(|r| r.get::<(Vec<String>,)>());
        let has = |name| {
            names
                .as_ref()
                .is_some_and(|(n,)| n.iter().any(|n| n == name))
        };
        let capabilities = Capabilities {
            markup: has("body-markup"),
            actions: has("actions"),
        };
        // A daemon that did not answer may not be up yet: ask again next time.
        if names.is_some() {
            STATE.with(|s| s.borrow_mut().capabilities = Some(capabilities));
        }
        f(capabilities);
    });
}

#[allow(clippy::too_many_arguments)]
fn show(
    bus: &gio::DBusConnection,
    control: EngineControl,
    id: u32,
    notification: &Notification,
    sound: Option<String>,
    icon: Option<Icon>,
    surface: Weak<Surface>,
    can: Capabilities,
) {
    let (args, name) = STATE.with(|s| {
        let s = s.borrow();
        let replaces = s.shown.get(&notification.id).map_or(0, |n| n.number);
        (
            notify_args(
                &s.app_id,
                &s.app_name,
                replaces,
                notification,
                sound.as_deref(),
                icon.as_ref(),
                can,
            ),
            notification.id.clone(),
        )
    });
    call_daemon(bus, "Notify", Some(&args), move |reply| {
        let number = reply.ok().and_then(|r| r.get::<(u32,)>());
        if let Some((number,)) = number {
            let shown = Shown { number, surface };
            STATE.with(|s| s.borrow_mut().shown.insert(name, shown));
        }
        answer_shown(&control, id, number.is_some());
        finished();
    });
}

/// The app's sound for `notification` on disk, for the daemon: an asset
/// served over HTTP (the dev server) has none, and plays the default.
fn sound_file(notification: &Notification, base: Option<&AssetBase>) -> Option<String> {
    let file = base?.file(notification.sound_path()?)?;
    file.exists().then(|| file.to_string_lossy().into_owned())
}

/// The arguments of `Notify`.
fn notify_args(
    app_id: &str,
    app_name: &str,
    replaces: u32,
    notification: &Notification,
    sound: Option<&str>,
    icon: Option<&Icon>,
    can: Capabilities,
) -> glib::Variant {
    // A daemon that reads markup would read the app's text as markup, where
    // `<` and `&` go wrong and tags can load images.
    let body = if can.markup {
        glib::markup_escape_text(&notification.body).to_string()
    } else {
        notification.body.clone()
    };
    // The daemon finds the app's name and icon in the `.desktop` file.
    let mut hints = HashMap::from([("desktop-entry", app_id.to_variant())]);
    if notification.silent {
        hints.insert("suppress-sound", true.to_variant());
    } else if let Some(sound) = sound {
        hints.insert("sound-file", sound.to_variant());
    }
    if let Some(icon) = icon {
        hints.insert("image-data", icon.hint());
    }
    // Each action and its label; the notification itself has none.
    let mut actions = vec![DEFAULT_ACTION.to_owned(), String::new()];
    if can.actions {
        for action in &notification.actions {
            actions.extend([format!("{BUTTON}{}", action.id), action.label.clone()]);
        }
    }
    let expire = -1i32;
    (
        app_name,
        replaces,
        "",
        notification.title.as_str(),
        body,
        actions,
        hints,
        expire,
    )
        .to_variant()
}

fn call_daemon(
    bus: &gio::DBusConnection,
    method: &str,
    args: Option<&glib::Variant>,
    done: impl FnOnce(Result<glib::Variant, glib::Error>) + 'static,
) {
    bus.call(
        Some(SERVICE),
        PATH,
        SERVICE,
        method,
        args,
        None,
        gio::DBusCallFlags::NONE,
        TIMEOUT,
        gio::Cancellable::NONE,
        done,
    );
}

fn set_badge(count: u32) {
    let app_id = STATE.with(|s| s.borrow().app_id.clone());
    with_bus(move |bus| {
        let Some(bus) = bus else { return };
        let args = badge_args(&app_id, count);
        if let Err(error) = bus.emit_signal(
            None,
            LAUNCHER_PATH,
            LAUNCHER_INTERFACE,
            "Update",
            Some(&args),
        ) {
            log::debug!("linux: the badge's signal failed: {error}");
        }
    });
}

/// The arguments of the launcher API's `Update`: the app's `.desktop` file,
/// its count (`x`) and whether the count shows.
fn badge_args(app_id: &str, count: u32) -> glib::Variant {
    let properties = HashMap::from([
        ("count", i64::from(count).to_variant()),
        ("count-visible", (count > 0).to_variant()),
    ]);
    (format!("application://{app_id}.desktop"), properties).to_variant()
}

fn answer_permission(control: &EngineControl, id: u32, available: bool) {
    let permission = if available {
        NotificationPermission::Granted
    } else {
        NotificationPermission::Unavailable
    };
    control.dispatch_event(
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

fn answer_shown(control: &EngineControl, id: u32, shown: bool) {
    control.dispatch_event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![
            (NotificationEvent::ID, PayloadValue::Number(f64::from(id))),
            (NotificationEvent::SHOWN, PayloadValue::Bool(shown)),
        ]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Capabilities = Capabilities {
        markup: false,
        actions: false,
    };
    const MARKUP: Capabilities = Capabilities {
        markup: true,
        ..NONE
    };

    #[test]
    fn notify_has_the_signature_of_the_service() {
        let notification = Notification::new("a", "Title", "x < y & z");
        let args = notify_args(
            "com.example.app",
            "App",
            7,
            &notification,
            None,
            None,
            MARKUP,
        );
        assert_eq!(args.type_().as_str(), "(susssasa{sv}i)");
        assert_eq!(args.child_value(1).get::<u32>(), Some(7));
        assert_eq!(
            args.child_value(3).get::<String>().as_deref(),
            Some("Title")
        );
        assert_eq!(
            args.child_value(5).get::<Vec<String>>(),
            Some(vec!["default".to_owned(), String::new()])
        );
        let hints = args.child_value(6);
        let hints = hints
            .get::<HashMap<String, glib::Variant>>()
            .expect("hints");
        assert_eq!(
            hints["desktop-entry"].get::<String>().as_deref(),
            Some("com.example.app")
        );
        assert!(!hints.contains_key("suppress-sound"));
    }

    #[test]
    fn buttons_go_to_a_daemon_that_shows_them() {
        let notification = Notification::new("a", "T", "")
            .action("reply", "Reply")
            .action("default", "Later");
        let actions = |can| {
            notify_args("id", "App", 0, &notification, None, None, can)
                .child_value(5)
                .get::<Vec<String>>()
                .expect("actions")
        };
        assert_eq!(actions(NONE), ["default", ""]);
        let can = Capabilities {
            actions: true,
            ..NONE
        };
        let sent = actions(can);
        assert_eq!(
            sent,
            [
                "default",
                "",
                "button:reply",
                "Reply",
                "button:default",
                "Later"
            ]
        );
        assert_eq!(button(&sent[0]), Some(None));
        assert_eq!(button(&sent[2]), Some(Some("reply".into())));
        assert_eq!(button(&sent[4]), Some(Some("default".into())));
        assert_eq!(button("reply"), None, "another app's");
    }

    #[test]
    fn a_silent_notification_asks_the_daemon_for_no_sound() {
        let notification = Notification::new("a", "T", "").silent(true);
        let args = notify_args("id", "App", 0, &notification, None, None, NONE);
        let hints = args
            .child_value(6)
            .get::<HashMap<String, glib::Variant>>()
            .expect("hints");
        assert_eq!(hints["suppress-sound"].get::<bool>(), Some(true));
    }

    #[test]
    fn the_app_s_sound_goes_to_the_daemon_unless_silent() {
        let hints = |notification: &Notification| {
            notify_args(
                "id",
                "App",
                0,
                notification,
                Some("/app/ding.wav"),
                None,
                NONE,
            )
            .child_value(6)
            .get::<HashMap<String, glib::Variant>>()
            .expect("hints")
        };
        let loud = hints(&Notification::new("a", "T", "").sound("ding.wav"));
        assert_eq!(
            loud["sound-file"].get::<String>().as_deref(),
            Some("/app/ding.wav")
        );
        let quiet = hints(
            &Notification::new("a", "T", "")
                .sound("ding.wav")
                .silent(true),
        );
        assert!(!quiet.contains_key("sound-file"));
    }

    #[test]
    fn an_icon_goes_to_the_daemon_as_its_pixels() {
        let notification = Notification::new("a", "T", "").icon("asset:/ada.png");
        let icon = Icon {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 0, 255, 128],
        };
        let hints = |icon| {
            notify_args("id", "App", 0, &notification, None, icon, NONE)
                .child_value(6)
                .get::<HashMap<String, glib::Variant>>()
                .expect("hints")
        };
        let image = &hints(Some(&icon))["image-data"];
        assert_eq!(image.type_().as_str(), "(iiibiiay)");
        assert_eq!(
            image.get::<(i32, i32, i32, bool, i32, i32, Vec<u8>)>(),
            Some((2, 1, 8, true, 8, 4, icon.pixels.clone()))
        );
        assert!(
            !hints(None).contains_key("image-data"),
            "one that did not load leaves the text"
        );
    }

    #[test]
    fn a_sound_file_is_the_asset_on_disk() {
        let dir = std::env::temp_dir().join(format!("nsh-notify-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sounds")).unwrap();
        std::fs::write(dir.join("sounds/ding.wav"), b"RIFF").unwrap();
        let base = AssetBase::Directory(dir.clone());
        let found = Notification::new("a", "T", "").sound("asset:/sounds/ding.wav");
        assert_eq!(
            sound_file(&found, Some(&base)),
            Some(dir.join("sounds/ding.wav").to_string_lossy().into_owned())
        );
        let missing = Notification::new("a", "T", "").sound("sounds/none.wav");
        assert_eq!(sound_file(&missing, Some(&base)), None);
        let served = AssetBase::Http("http://localhost/assets".into());
        assert_eq!(sound_file(&found, Some(&served)), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_body_is_escaped_only_for_a_daemon_that_reads_markup() {
        let notification = Notification::new("a", "T", "x < y & <img src=\"u\">");
        let body = |can| {
            notify_args("id", "App", 0, &notification, None, None, can)
                .child_value(4)
                .get::<String>()
                .expect("body")
        };
        assert_eq!(body(MARKUP), "x &lt; y &amp; &lt;img src=&quot;u&quot;&gt;");
        assert_eq!(body(NONE), "x < y & <img src=\"u\">");
    }

    #[test]
    fn the_badge_names_the_desktop_file_and_hides_at_zero() {
        let args = badge_args("com.example.app", 3);
        assert_eq!(args.type_().as_str(), "(sa{sv})");
        assert_eq!(
            args.child_value(0).get::<String>().as_deref(),
            Some("application://com.example.app.desktop")
        );
        let properties = |args: &glib::Variant| {
            args.child_value(1)
                .get::<HashMap<String, glib::Variant>>()
                .expect("properties")
        };
        let shown = properties(&args);
        assert_eq!(shown["count"].get::<i64>(), Some(3));
        assert_eq!(shown["count-visible"].get::<bool>(), Some(true));
        let cleared = properties(&badge_args("com.example.app", 0));
        assert_eq!(cleared["count-visible"].get::<bool>(), Some(false));
    }
    #[test]
    fn a_press_reopens_the_standalone_app_instead_of_its_hidden_host() {
        crate::gtk_test::run(|| {
            let surface = crate::gtk_test::surface();
            surface.standalone.set(true);
            let host = gtk::Window::new();
            host.set_child(Some(&surface.root));
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.shown.insert(
                    "n".into(),
                    Shown {
                        number: 42,
                        surface: Rc::downgrade(&surface),
                    },
                );
                s.token = Some((42, "token-42".into()));
            });
            invoked(42, None);
            assert!(!host.is_visible(), "the hidden host window stays hidden");
            assert_eq!(
                crate::window::take_activation_token(std::time::Instant::now()).as_deref(),
                Some("token-42"),
                "the app's next window activation gets the daemon's token"
            );
            STATE.with(|s| *s.borrow_mut() = State::default());
            host.destroy();
        });
    }
}
