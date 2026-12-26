//! Notifications and the badge on Apple platforms
//! (`Command::Notification`, `nsh`'s `Notifications`): the UserNotifications
//! framework. Shared by macOS and iOS through `nsh-platform-apple`: the
//! framework is loaded and messaged dynamically, as `audio.rs` does.
//!
//! The framework ends an executable without a bundle identifier that
//! touches it (the macOS development host run from a terminal), so there
//! the permission is `unavailable` and nothing shows; the Dock's badge still
//! works. When asking errs, the permission is the one the settings hold.
//!
//! On macOS the process's notifications are the app's only when it owns
//! them ([`enable`]: `AppOptions::notifications`, which `run_app` sets): an
//! embedding app that did not hand them over keeps them, and the permission
//! is `unavailable`, nothing shows and the badge stays the embedding app's.
//! On iOS they are always the app's.
//!
//! [`install`] makes this file the notification center's delegate before
//! the app finishes launching, so a press that starts the app is not lost
//! (it waits in `PRESSES` until the app listens), and banners show while
//! the app is in front. An embedding app that has a delegate of its own keeps
//! it: its notifications and their presses stay its own, and presses of the
//! ones NSH showed go to that delegate.
//!
//! NSH marks the content of the notifications it shows ([`MARKER`]), and
//! closing them all removes only the marked ones: on iOS the center is the
//! embedding app's too, and its own notifications stay.
//!
//! A notification's icon ([`Notification::icon`]) is an attachment, which
//! the system shows as a thumbnail; the app's icon stays. The backend's
//! image pipeline loads it, and it goes to the framework as a PNG file, the
//! only way the framework takes one: written off the main thread to the
//! temporary directory, from where the framework moves it to its own store.
//! The framework refuses a whole notification for an attachment it cannot
//! read, so a refused one is asked for again without it.
//!
//! Buttons ([`Notification::action`]) are a category of the center's, which a
//! notification names. The center holds one set of categories for the whole
//! app, read and replaced asynchronously, so a notification with buttons
//! waits for its category ([`register_buttons`]) and the commands behind it
//! wait in turn ([`in_order`]): closing it right after still closes it. A
//! category is named after its buttons, so notifications with the same ones
//! share it, and those of other code stay.
//!
//! The notifications NSH did not show (remote ones, or ones other code of
//! the app scheduled, such as a third-party push SDK) are not the app's
//! `press` events: they go to the handler native code registers with
//! [`set_foreign_handler`], which decides how they show while the app is in
//! front and hears their presses, those that start the app included. The
//! delegate belongs to the platform backend, so this is how an app crate or
//! an nshm takes part in it without replacing it.

use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    ffi::CStr,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use nsh_core::{
    EventKind, EventPayload, ImageSource, JsonValue, PayloadValue, ROOT_ID,
    canvas::render::ImageFormat,
    notifications::{
        Notification, NotificationAction, NotificationCommand, NotificationEvent,
        NotificationPermission, NotificationPress, WaitingIcons,
    },
};
use nsh_engine::EngineControl;
use objc2::{
    AnyThread, MainThreadMarker, define_class,
    encode::Encoding,
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol},
};
use objc2_core_foundation::{CFBoolean, CFRetained, CFType};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSError, NSNumber, NSSet, NSString, NSURL,
};

/// `UNAuthorizationOptionBadge | Sound | Alert`.
const AUTHORIZATION: usize = 1 | 2 | 4;
/// The key in `userInfo` of the notifications NSH shows: what closing them
/// all removes, so an embedding app's own stay. It lives in the content,
/// so the notifications of an earlier run carry it too.
const MARKER: &str = "nsh";
/// `UNNotificationDefaultActionIdentifier`: the user pressed the
/// notification itself, not one of its actions or its dismissal.
const DEFAULT_ACTION: &str = "com.apple.UNNotificationDefaultActionIdentifier";
/// `UNNotificationDismissActionIdentifier`: the user dismissed it.
const DISMISS_ACTION: &str = "com.apple.UNNotificationDismissActionIdentifier";
/// What the identifiers of NSH's categories start with, their buttons after
/// it ([`category_name`]).
const CATEGORY: &str = "nsh.actions:";
/// `UNNotificationActionOptionForeground`: the button brings the app to the
/// front.
const FOREGROUND: usize = 1 << 2;

/// The longest side in pixels the backends load an icon at. The system
/// shows it at about 40 points, and as wide as the notification once the
/// user expands it.
#[doc(hidden)]
pub const ICON_PIXELS: u32 = 512;

/// Takes a notification's icon once it is loaded, on the main thread.
#[doc(hidden)]
pub type IconLoaded = Box<dyn FnOnce(Result<CFRetained<CGImage>, String>)>;

/// Callback returning a notification category identifier and optional one-shot delay in seconds.
pub type LocalNotificationOptionsFn =
    fn(&str) -> Option<(&'static str, Option<std::num::NonZeroU32>)>;

/// Native configuration for local notifications, registered before app launch.
pub struct LocalNotifications {
    /// Registered category identifier and optional one-shot delay in seconds.
    pub options: LocalNotificationOptionsFn,
    /// Map a custom response to a press identifier, or ignore it.
    pub action: fn(String, &str) -> Option<String>,
}

static LOCAL: OnceLock<LocalNotifications> = OnceLock::new();

/// Install the app's local category and action hooks before launch.
///
/// # Panics
/// Panics if the app has already installed its hooks.
pub fn set_local_notifications(local: LocalNotifications) {
    assert!(
        LOCAL.set(local).is_ok(),
        "local notifications already configured"
    );
}

thread_local! {
    /// The notifications waiting for their icons.
    static WAITING: RefCell<WaitingIcons> = RefCell::default();
    /// The engine that listens to presses, once the app does.
    static LISTENER: RefCell<Option<EngineControl>> = const { RefCell::new(None) };
    /// Presses before the app listens.
    static PRESSES: RefCell<Vec<NotificationPress>> = const { RefCell::new(Vec::new()) };
    /// The commands behind a notification waiting for its buttons
    /// ([`in_order`]).
    static QUEUE: RefCell<Queue> = const {
        RefCell::new(Queue {
            registering: false,
            waiting: VecDeque::new(),
        })
    };
    /// The handler of the notifications NSH did not show
    /// ([`set_foreign_handler`]).
    static FOREIGN: RefCell<Option<Rc<dyn ForeignNotificationHandler>>> =
        const { RefCell::new(None) };
    /// Presses of notifications NSH did not show before a handler is set.
    static FOREIGN_PRESSES: RefCell<Vec<ForeignNotification>> = const { RefCell::new(Vec::new()) };
    /// The delegate; the center does not retain it.
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
    /// The process's notifications are the app's ([`enable`]).
    static ENABLED: Cell<bool> = const { Cell::new(cfg!(target_os = "ios")) };
}

/// A notification NSH did not show: a remote one, or one that other code of
/// the app scheduled. [`ForeignNotificationHandler`] receives it.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ForeignNotification {
    /// Its request's identifier.
    pub id: String,
    /// The thread it is grouped in (`threadIdentifier`), `""` for none.
    pub thread_id: String,
    /// Its `userInfo`: a remote notification's payload, the `aps`
    /// dictionary included ([`user_info_json`]).
    pub user_info: JsonValue,
}

/// How a notification shows while the app is in front
/// ([`ForeignNotificationHandler::presentation`]). The default shows it as
/// it shows while the app is behind, as NSH's own notifications do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Presentation {
    /// It shows as a banner.
    pub banner: bool,
    /// It stays in the notification list.
    pub list: bool,
    /// Its sound plays.
    pub sound: bool,
    /// Its badge applies to the app's icon.
    pub badge: bool,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            banner: true,
            list: true,
            sound: true,
            badge: true,
        }
    }
}

impl Presentation {
    /// Shows it as a banner ([`Self::banner`]).
    pub fn banner(mut self, banner: bool) -> Self {
        self.banner = banner;
        self
    }

    /// Keeps it in the notification list ([`Self::list`]).
    pub fn list(mut self, list: bool) -> Self {
        self.list = list;
        self
    }

    /// Plays its sound ([`Self::sound`]).
    pub fn sound(mut self, sound: bool) -> Self {
        self.sound = sound;
        self
    }

    /// Applies its badge ([`Self::badge`]).
    pub fn badge(mut self, badge: bool) -> Self {
        self.badge = badge;
        self
    }

    /// `UNNotificationPresentationOptions`: `Badge` (1), `Sound` (2),
    /// `List` (8) and `Banner` (16).
    fn options(self) -> usize {
        usize::from(self.badge)
            | usize::from(self.sound) << 1
            | usize::from(self.list) << 3
            | usize::from(self.banner) << 4
    }
}

/// Handles the notifications NSH did not show ([`set_foreign_handler`]).
/// Its methods run on the main thread.
pub trait ForeignNotificationHandler {
    /// How `notification`, arriving while the app is in front, shows. The
    /// system waits for the answer, so it is decided without waiting for
    /// anything else. By default it shows as it does behind.
    fn presentation(&self, notification: &ForeignNotification) -> Presentation {
        let _ = notification;
        Presentation::default()
    }

    /// The user pressed `notification`, which may have started the app.
    fn pressed(&self, notification: &ForeignNotification);
}

/// Hands the notifications NSH did not show to `handler`. Until a handler
/// is set they show as NSH's own do, and their presses wait for it, so one
/// set before the app runs (the `#[native_module]` entry of the app's crate
/// or of an nshm) hears the press that starts the app. Their presses never
/// reach the app's `press` listeners. Setting a handler also makes NSH the
/// notification center's delegate where it may be ([`install`]), so an app
/// that embeds NSH hears them too.
///
/// There is one handler: a later one replaces the earlier (with a
/// warning), so the app's crate should own it and pass notifications on to
/// the modules it uses. An embedding app that has a notification center
/// delegate of its own keeps them all, and the handler hears nothing.
///
/// # Panics
///
/// Panics off the main thread.
pub fn set_foreign_handler(handler: impl ForeignNotificationHandler + 'static) {
    assert!(
        MainThreadMarker::new().is_some(),
        "set_foreign_handler is called on the main thread"
    );
    if replace_handler(Rc::new(handler)) {
        log::warn!("notifications: a foreign notification handler replaced the one set before");
    }
    install();
}

/// Sets the handler and hands it the presses that waited for one; whether
/// it replaced another.
fn replace_handler(handler: Rc<dyn ForeignNotificationHandler>) -> bool {
    let replaced = FOREIGN.with(|f| f.borrow_mut().replace(handler).is_some());
    for notification in FOREIGN_PRESSES.with(|p| std::mem::take(&mut *p.borrow_mut())) {
        foreign_pressed(notification);
    }
    replaced
}

/// `info`, a notification's `userInfo` or another dictionary UIKit passes,
/// as JSON. Strings, numbers, booleans, arrays and dictionaries keep their
/// values; entries with keys other than strings are left out, and other
/// values (dates, data) are `null`, so one such value does not lose the rest.
/// Shared by the hooks of the macOS and iOS backends, no API of apps'.
#[doc(hidden)]
pub fn user_info_json(info: &NSDictionary) -> JsonValue {
    to_json(info)
}

/// A notification the delegate heard of: NSH's own by its id, or another.
#[derive(Debug, PartialEq)]
enum Received {
    Own(String),
    Foreign(ForeignNotification),
}

impl Received {
    /// What a notification with the request identifier `id`, the thread
    /// `thread_id` and `info` as its `userInfo` is.
    fn new(id: String, thread_id: String, info: Option<&NSDictionary>) -> Self {
        if info.is_some_and(is_marked) {
            return Self::Own(id);
        }
        Self::Foreign(ForeignNotification {
            id,
            thread_id,
            user_info: info.map_or_else(|| JsonValue::Object(Default::default()), user_info_json),
        })
    }

    /// What the user's response `action` to it reports, if anything: a
    /// press of the notification itself, or of a button of NSH's own. The
    /// actions of another's category, and a dismissal, report nothing.
    fn respond(self, action: &str) -> Option<Press> {
        match self {
            Self::Own(id) if action == DEFAULT_ACTION => {
                Some(Press::Own(NotificationPress::new(id, None)))
            }
            Self::Own(id) if action != DISMISS_ACTION => {
                if let Some(local) = LOCAL.get() {
                    (local.action)(id, action)
                        .map(|id| Press::Own(NotificationPress::new(id, None)))
                } else {
                    Some(Press::Own(NotificationPress::new(id, Some(action.into()))))
                }
            }
            Self::Foreign(notification) if action == DEFAULT_ACTION => {
                Some(Press::Foreign(notification))
            }
            _ => None,
        }
    }

    /// What `notification` (a `UNNotification`) is.
    fn of(notification: &AnyObject) -> Self {
        // SAFETY: documented properties of a notification, its request and
        // the request's content.
        let (id, content) = unsafe {
            let request: Retained<AnyObject> = msg_send![notification, request];
            let id: Retained<NSString> = msg_send![&*request, identifier];
            let content: Retained<AnyObject> = msg_send![&*request, content];
            (id.to_string(), content)
        };
        // SAFETY: documented properties of a notification's content.
        let (info, thread): (Option<Retained<NSDictionary>>, Retained<NSString>) = unsafe {
            (
                msg_send![&*content, userInfo],
                msg_send![&*content, threadIdentifier],
            )
        };
        Self::new(id, thread.to_string(), info.as_deref())
    }
}

/// A press of a notification the delegate heard of.
#[derive(Debug, PartialEq)]
enum Press {
    Own(NotificationPress),
    Foreign(ForeignNotification),
}

impl Press {
    /// Reports it: NSH's own to the app's `press` listeners, another to the
    /// handler. On the main thread.
    fn report(self) {
        match self {
            Self::Own(press) => pressed(press),
            Self::Foreign(notification) => foreign_pressed(notification),
        }
    }
}

/// Whether `info`, a notification's `userInfo`, is one NSH showed.
fn is_marked(info: &NSDictionary) -> bool {
    let marker = NSString::from_str(MARKER);
    // SAFETY: a dictionary's documented lookup, by a string key.
    let value: Option<Retained<AnyObject>> = unsafe { msg_send![info, objectForKey: &*marker] };
    value.is_some()
}

/// `value`, an object of a property list, as JSON ([`user_info_json`]).
fn to_json(value: &AnyObject) -> JsonValue {
    if let Some(string) = value.downcast_ref::<NSString>() {
        return JsonValue::String(string.to_string());
    }
    if let Some(number) = value.downcast_ref::<NSNumber>() {
        // SAFETY: `NSNumber` is toll-free bridged to `CFNumber` and
        // `CFBoolean`, both `CFType`s.
        let cf = unsafe { &*(number as *const NSNumber).cast::<CFType>() };
        if let Some(boolean) = cf.downcast_ref::<CFBoolean>() {
            return JsonValue::Bool(boolean.as_bool());
        }
        return match number.encoding() {
            Encoding::Float | Encoding::Double => serde_json::Number::from_f64(number.as_f64())
                .map_or(JsonValue::Null, JsonValue::Number),
            Encoding::UChar
            | Encoding::UShort
            | Encoding::UInt
            | Encoding::ULong
            | Encoding::ULongLong => JsonValue::from(number.as_u64()),
            _ => JsonValue::from(number.as_i64()),
        };
    }
    if let Some(array) = value.downcast_ref::<NSArray>() {
        return JsonValue::Array(array.iter().map(|value| to_json(&value)).collect());
    }
    if let Some(dictionary) = value.downcast_ref::<NSDictionary>() {
        let (keys, values) = dictionary.to_vecs();
        return JsonValue::Object(
            keys.iter()
                .zip(&values)
                .filter_map(|(key, value)| {
                    Some((key.downcast_ref::<NSString>()?.to_string(), to_json(value)))
                })
                .collect(),
        );
    }
    JsonValue::Null
}

/// How `notification`, which NSH did not show, shows while the app is in
/// front: the handler's answer, on the main thread.
fn foreign_presentation(notification: ForeignNotification) -> Presentation {
    let ask = move || present(handler().as_deref(), &notification);
    if MainThreadMarker::new().is_some() {
        return ask();
    }
    // The system waits for the answer: wait for the main thread, which never
    // waits for this one.
    let mut answer = None;
    DispatchQueue::main().exec_sync(|| answer = Some(ask()));
    answer.unwrap_or_default()
}

/// How `notification` shows in front: `handler`'s answer, or as NSH's own
/// without one.
fn present(
    handler: Option<&dyn ForeignNotificationHandler>,
    notification: &ForeignNotification,
) -> Presentation {
    handler.map_or_else(Presentation::default, |h| h.presentation(notification))
}

/// Reports a press of a notification NSH did not show to the handler, or
/// keeps it until one is set.
fn foreign_pressed(notification: ForeignNotification) {
    match handler() {
        Some(handler) => handler.pressed(&notification),
        None => FOREIGN_PRESSES.with(|p| p.borrow_mut().push(notification)),
    }
}

/// The handler of the notifications NSH did not show, out of `FOREIGN`, so
/// that it may set another while it runs.
fn handler() -> Option<Rc<dyn ForeignNotificationHandler>> {
    FOREIGN.with(|f| f.borrow().clone())
}

/// Makes the process's notifications the app's and becomes the notification
/// center's delegate ([`install`]). On the main thread.
#[cfg_attr(target_os = "ios", allow(dead_code))]
pub fn enable() {
    ENABLED.set(true);
    install();
}

define_class!(
    /// The notification center's delegate.
    #[unsafe(super(NSObject))]
    #[name = "NshNotificationDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    impl Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &AnyObject,
            notification: &AnyObject,
            done: &DynBlock<dyn Fn(usize)>,
        ) {
            let presentation = match Received::of(notification) {
                Received::Own(_) => Presentation::default(),
                Received::Foreign(notification) => foreign_presentation(notification),
            };
            done.call((presentation.options(),));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &AnyObject,
            response: &AnyObject,
            done: &DynBlock<dyn Fn()>,
        ) {
            // SAFETY: documented properties of a notification response.
            let (notification, action) = unsafe {
                let notification: Retained<AnyObject> = msg_send![response, notification];
                let action: Retained<NSString> = msg_send![response, actionIdentifier];
                (notification, action)
            };
            if let Some(press) = Received::of(&notification).respond(&action.to_string()) {
                main(move || press.report());
            }
            done.call(());
        }
    }
);

/// Applies `command`, reporting through `control`; `load_icon` loads a
/// notification's icon, at most [`ICON_PIXELS`] long. On the main thread.
pub fn command(
    control: &EngineControl,
    command: &NotificationCommand,
    load_icon: impl FnOnce(&ImageSource, IconLoaded),
) {
    if !ENABLED.get() {
        match command {
            NotificationCommand::Permission { id, .. } => {
                answer_permission(control, *id, NotificationPermission::Unavailable)
            }
            NotificationCommand::Show { id, .. } => answer_shown(control, *id, false),
            _ => {}
        }
        return;
    }
    match command {
        NotificationCommand::SetBadge(count) => set_badge(*count),
        NotificationCommand::Permission { id, ask } => match center() {
            Some(center) if *ask => ask_permission(&center, control.clone(), *id),
            Some(center) => report_permission(&center, control.clone(), *id),
            None => answer_permission(control, *id, NotificationPermission::Unavailable),
        },
        NotificationCommand::Show { id, .. } if center().is_none() => {
            answer_shown(control, *id, false);
        }
        NotificationCommand::Show { id, notification } => {
            let show = Show {
                control: control.clone(),
                request: *id,
                notification: notification.clone(),
            };
            match &notification.icon {
                Some(source) => {
                    let load = WAITING.with_borrow_mut(|w| w.wait(&notification.id));
                    load_icon(source, Box::new(move |icon| show.icon_loaded(load, icon)));
                }
                None => {
                    WAITING.with_borrow_mut(|w| w.forget(&notification.id));
                    show.now(None);
                }
            }
        }
        NotificationCommand::Close(id) => {
            WAITING.with_borrow_mut(|w| w.forget(id));
            let id = id.clone();
            in_order(move || close(&id));
        }
        NotificationCommand::CloseAll => {
            WAITING.with_borrow_mut(WaitingIcons::clear);
            in_order(|| {
                let Some(center) = center() else { return };
                close_all(&center);
            });
        }
        NotificationCommand::Listen => {
            install();
            LISTENER.with(|l| *l.borrow_mut() = Some(control.clone()));
            for press in PRESSES.with(|p| std::mem::take(&mut *p.borrow_mut())) {
                pressed(press);
            }
        }
        _ => {}
    }
}

/// The commands behind a notification waiting for its buttons, in the app's
/// order. On the main thread.
struct Queue {
    /// The first of `waiting` waits for its category.
    registering: bool,
    waiting: VecDeque<Box<dyn FnOnce()>>,
}

/// Runs `command` now, or after those before it while one of them waits for
/// its buttons.
fn in_order(command: impl FnOnce() + 'static) {
    let now = QUEUE.with_borrow_mut(|queue| {
        if queue.registering {
            queue.waiting.push_back(Box::new(command));
            return None;
        }
        Some(command)
    });
    if let Some(command) = now {
        command();
    }
}

/// Holds `show`, and the commands behind it, until [`buttons_registered`].
fn wait_for_buttons(show: impl FnOnce() + 'static) {
    QUEUE.with_borrow_mut(|queue| {
        queue.registering = true;
        queue.waiting.push_front(Box::new(show));
    });
}

/// The center has the category waited for: runs what waited, up to the next
/// notification that waits for its own.
fn buttons_registered() {
    QUEUE.with_borrow_mut(|queue| queue.registering = false);
    while let Some(command) = QUEUE.with_borrow_mut(|queue| {
        if queue.registering {
            return None;
        }
        queue.waiting.pop_front()
    }) {
        command();
    }
}

/// The identifier of the category that holds `actions`.
fn category_name(actions: &[NotificationAction]) -> String {
    let actions: Vec<_> = actions.iter().map(|a| (&a.id, &a.label)).collect();
    format!("{CATEGORY}{}", serde_json::json!(actions))
}

/// The category that holds `actions`.
fn category(buttons: &[NotificationAction]) -> Option<Retained<AnyObject>> {
    let action = AnyClass::get(c"UNNotificationAction")?;
    let category = AnyClass::get(c"UNNotificationCategory")?;
    // SAFETY: documented factory methods.
    unsafe {
        let actions: Vec<Retained<AnyObject>> = buttons
            .iter()
            .map(|a| {
                msg_send![
                    action,
                    actionWithIdentifier: &*NSString::from_str(&a.id),
                    title: &*NSString::from_str(&a.label),
                    options: FOREGROUND
                ]
            })
            .collect();
        let intents = NSArray::<NSString>::new();
        Some(msg_send![
            category,
            categoryWithIdentifier: &*NSString::from_str(&category_name(buttons)),
            actions: &*NSArray::from_retained_slice(&actions),
            intentIdentifiers: &*intents,
            options: 0usize
        ])
    }
}

/// Has the center hold the category of `actions`, among those it has, then
/// runs what waits for it ([`buttons_registered`]) on the main thread.
///
/// The first of a run also drops the categories NSH left for notifications
/// that are gone, as labels may differ from one notification to the next
/// (`Reply to Ada`).
fn register_buttons(actions: &[NotificationAction]) {
    /// This run dropped them.
    static CLEANED: AtomicBool = AtomicBool::new(false);
    let (Some(center), Some(category)) = (center(), category(actions)) else {
        return main(buttons_registered);
    };
    let name = category_name(actions);
    if CLEANED.swap(true, Ordering::Relaxed) {
        return add_category(&center, category, name, None);
    }
    add_category_and_clean(&center, category, name);
}

/// Adds `category`, called `name`, to the center's. With `used`, NSH's
/// others that are not in it go.
fn add_category(
    center: &Retained<AnyObject>,
    category: Retained<AnyObject>,
    name: String,
    used: Option<HashSet<String>>,
) {
    let again = center.clone();
    let read = RcBlock::new(move |held: *mut NSSet<AnyObject>| {
        // SAFETY: the set the framework passes, or nil.
        let held = unsafe { held.as_ref() }.map(|held| held.to_vec());
        let held = held.unwrap_or_default();
        let count = held.len();
        let mut kept: Vec<_> = held
            .into_iter()
            .filter(|c| {
                // SAFETY: a category's documented property.
                let id: Retained<NSString> = unsafe { msg_send![&**c, identifier] };
                keeps(&id.to_string(), &name, used.as_ref())
            })
            .collect();
        let has = kept.iter().any(|c| {
            // SAFETY: as above.
            let id: Retained<NSString> = unsafe { msg_send![&**c, identifier] };
            id.to_string() == name
        });
        if has && kept.len() == count {
            return main(buttons_registered);
        }
        if !has {
            kept.push(category.clone());
        }
        let kept = NSSet::from_retained_slice(&kept);
        // The center takes them asynchronously and does not say when; it
        // answers a read after them once it has.
        let done = RcBlock::new(|_: *mut NSSet<AnyObject>| main(buttons_registered));
        // SAFETY: documented methods and the block's signature.
        unsafe {
            let () = msg_send![&*again, setNotificationCategories: &*kept];
            let () = msg_send![&*again, getNotificationCategoriesWithCompletionHandler: &*done];
        }
    });
    // SAFETY: a documented method and its block's signature.
    let () =
        unsafe { msg_send![&**center, getNotificationCategoriesWithCompletionHandler: &*read] };
}

/// Whether the category `id` stays as the one called `name` is added: other
/// code's always, NSH's when it is that one or a notification uses it.
fn keeps(id: &str, name: &str, used: Option<&HashSet<String>>) -> bool {
    !id.starts_with(CATEGORY) || id == name || used.is_none_or(|used| used.contains(id))
}

/// [`add_category`], dropping NSH's categories that none of the app's
/// notifications, pending and delivered, names.
fn add_category_and_clean(
    center: &Retained<AnyObject>,
    category: Retained<AnyObject>,
    name: String,
) {
    /// The category of `request`.
    fn of(request: &AnyObject) -> String {
        // SAFETY: documented properties of a request and its content.
        let id: Retained<NSString> = unsafe {
            let content: Retained<AnyObject> = msg_send![request, content];
            msg_send![&*content, categoryIdentifier]
        };
        id.to_string()
    }
    let again = center.clone();
    let pending = RcBlock::new(move |requests: *mut NSArray<AnyObject>| {
        // SAFETY: the array the framework passes, or nil.
        let pending: HashSet<String> = unsafe { requests.as_ref() }
            .map(|requests| requests.iter().map(|r| of(&r)).collect())
            .unwrap_or_default();
        let (center, category, name) = (again.clone(), category.clone(), name.clone());
        let delivered = RcBlock::new(move |notifications: *mut NSArray<AnyObject>| {
            let mut used = pending.clone();
            // SAFETY: the array the framework passes, or nil, and a
            // delivered notification's documented request.
            if let Some(notifications) = unsafe { notifications.as_ref() } {
                used.extend(notifications.iter().map(|n| {
                    let request: Retained<AnyObject> = unsafe { msg_send![&*n, request] };
                    of(&request)
                }));
            }
            add_category(&center, category.clone(), name.clone(), Some(used));
        });
        // SAFETY: a documented method and its block's signature.
        let () = unsafe {
            msg_send![&*again, getDeliveredNotificationsWithCompletionHandler: &*delivered]
        };
    });
    // SAFETY: a documented method and its block's signature.
    let () = unsafe {
        msg_send![&**center, getPendingNotificationRequestsWithCompletionHandler: &*pending]
    };
}

/// Becomes the notification center's delegate unless the app has one (or
/// this already is). On the main thread, before the app finishes launching,
/// where a press can start it.
pub fn install() {
    if !ENABLED.get() {
        return;
    }
    let Some(center) = center() else { return };
    // SAFETY: a documented property.
    let current: Option<Retained<AnyObject>> = unsafe { msg_send![&*center, delegate] };
    if current.is_some() {
        return;
    }
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
    // SAFETY: the delegate answers the protocol's optional methods, and
    // `DELEGATE` keeps it (the property is weak).
    let () = unsafe { msg_send![&*center, setDelegate: &*delegate] };
    DELEGATE.with(|d| *d.borrow_mut() = Some(delegate));
}

/// The current notification center, where the app may touch it.
fn center() -> Option<Retained<AnyObject>> {
    if !framework() || NSBundle::mainBundle().bundleIdentifier().is_none() {
        return None;
    }
    let class = AnyClass::get(c"UNUserNotificationCenter")?;
    // SAFETY: the documented way to the center, with a bundle identifier.
    Some(unsafe { msg_send![class, currentNotificationCenter] })
}

fn ask_permission(center: &Retained<AnyObject>, control: EngineControl, id: u32) {
    install();
    let (center_again, control_again) = (center.clone(), control);
    let done = RcBlock::new(move |_granted: Bool, error: *mut NSError| {
        // The framework errs for a permission the user turned off as well:
        // the settings hold the answer.
        // SAFETY: an error of the call or nil.
        if let Some(error) = unsafe { error.as_ref() } {
            log::info!(
                "notifications: asking for the permission: {}",
                error.localizedDescription()
            );
        }
        report_permission(&center_again, control_again.clone(), id);
    });
    // SAFETY: a documented method and its block's signature.
    let () = unsafe {
        msg_send![&**center, requestAuthorizationWithOptions: AUTHORIZATION, completionHandler: &*done]
    };
}

fn report_permission(center: &AnyObject, control: EngineControl, id: u32) {
    let done = RcBlock::new(move |settings: *mut AnyObject| {
        // SAFETY: the settings the framework passes, never nil here.
        let status: isize = match unsafe { settings.as_ref() } {
            Some(settings) => unsafe { msg_send![settings, authorizationStatus] },
            None => 0,
        };
        let permission = match status {
            0 => NotificationPermission::Default,
            1 => NotificationPermission::Denied,
            // Authorized, provisional, ephemeral.
            _ => NotificationPermission::Granted,
        };
        answer_permission(&control, id, permission);
    });
    // SAFETY: a documented method and its block's signature.
    let () = unsafe { msg_send![center, getNotificationSettingsWithCompletionHandler: &*done] };
}

/// A notification to show, and the request it answers.
#[derive(Clone)]
struct Show {
    control: EngineControl,
    request: u32,
    notification: Notification,
}

/// A notification's icon written for the framework.
#[derive(Clone)]
struct IconFile {
    path: PathBuf,
    /// What it waited as ([`WaitingIcons`]).
    load: u64,
}

impl Show {
    fn answer(&self, shown: bool) {
        answer_shown(&self.control, self.request, shown);
    }

    /// Whether `load` still shows it. One the app has shown again or closed
    /// since is not shown: it counts as shown and replaced.
    fn still_waits(&self, load: u64) -> bool {
        let waits = WAITING.with_borrow(|w| w.is_waiting(&self.notification.id, load));
        if !waits {
            self.answer(true);
        }
        waits
    }

    /// Its icon arrived, or failed: writes it, off the main thread, and
    /// shows the notification. On the main thread.
    fn icon_loaded(self, load: u64, icon: Result<CFRetained<CGImage>, String>) {
        if !self.still_waits(load) {
            return;
        }
        match icon {
            Ok(icon) => {
                let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ));
                queue.exec_async(move || {
                    let file = write_icon(&icon, load);
                    main(move || self.icon_written(load, file));
                });
            }
            Err(e) => self.without_icon(load, &e),
        }
    }

    fn icon_written(self, load: u64, file: Result<PathBuf, String>) {
        match file {
            Ok(path) if self.still_waits(load) => self.now(Some(IconFile { path, load })),
            Ok(path) => remove_icon(&path),
            Err(e) => self.without_icon(load, &e),
        }
    }

    /// Shows it without the icon, which failed with `error`.
    fn without_icon(self, load: u64, error: &str) {
        if !self.still_waits(load) {
            return;
        }
        let name = &self.notification.id;
        WAITING.with_borrow_mut(|w| w.forget(name));
        log::warn!("notifications: {name} shows without its icon: {error}");
        self.now(None);
    }

    /// Shows it with `icon`, after the commands before it and once the center
    /// has its buttons ([`in_order`]). On the main thread.
    fn now(self, icon: Option<IconFile>) {
        in_order(move || {
            let Some(center) = center() else {
                self.answer(false);
                return;
            };
            if self.notification.actions.is_empty() {
                return self.add(&center, icon);
            }
            let actions = self.notification.actions.clone();
            wait_for_buttons(move || self.add(&center, icon));
            register_buttons(&actions);
        });
    }

    /// Hands it to the framework, with `icon`.
    fn add(self, center: &AnyObject, icon: Option<IconFile>) {
        let notification = self.notification.clone();
        let file = icon.clone();
        let done = move |error: Option<String>| {
            let show = self.clone();
            let Some(IconFile { path, load }) = file.clone() else {
                if let Some(error) = &error {
                    log::warn!("notifications: not shown: {error}");
                }
                show.answer(error.is_none());
                return;
            };
            main(move || {
                // Moved away by the framework, unless it refused it.
                remove_icon(&path);
                match error {
                    Some(error) => show.without_icon(load, &error),
                    None => {
                        WAITING.with_borrow_mut(|w| w.take(&show.notification.id, load));
                        show.answer(true);
                    }
                }
            });
        };
        add(center, &notification, icon.as_ref().map(|i| &*i.path), done);
    }
}

/// `icon` as a PNG file of its own in the temporary directory.
fn write_icon(icon: &CGImage, load: u64) -> Result<PathBuf, String> {
    let png = crate::canvas_image::encode(icon, ImageFormat::Png).map_err(|e| format!("{e:?}"))?;
    let name = format!("nsh-notification-{}-{load}.png", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn remove_icon(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::debug!("notifications: {}: {e}", path.display());
    }
}

/// The attachment showing the image file `path`.
fn attachment(path: &Path) -> Result<Retained<AnyObject>, String> {
    let class = AnyClass::get(c"UNNotificationAttachment").ok_or("no attachments here")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let options: Option<&NSDictionary> = None;
    // SAFETY: a documented factory method; an empty identifier has the
    // framework make one.
    let made: Result<Retained<AnyObject>, Retained<NSError>> = unsafe {
        msg_send![
            class,
            attachmentWithIdentifier: &*NSString::from_str(""),
            URL: &*url,
            options: options,
            error: _
        ]
    };
    made.map_err(|e| e.localizedDescription().to_string())
}

/// Asks the framework to show `notification` with the image file `icon`;
/// `done` hears why it did not, on a queue of the framework's.
fn add(
    center: &AnyObject,
    notification: &Notification,
    icon: Option<&Path>,
    done: impl Fn(Option<String>) + 'static,
) {
    install();
    let (Some(content), Some(request), Some(sound)) = (
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
        AnyClass::get(c"UNNotificationSound"),
    ) else {
        done(Some("the framework has no notifications".to_owned()));
        return;
    };
    let attachment = icon.and_then(|path| {
        attachment(path)
            .inspect_err(|e| log::warn!("notifications: the icon is not attached: {e}"))
            .ok()
    });
    // SAFETY: documented classes, properties and factory methods; a nil
    // trigger shows the notification now.
    unsafe {
        let content: Retained<AnyObject> = msg_send![content, new];
        let () = msg_send![&*content, setTitle: &*NSString::from_str(&notification.title)];
        let () = msg_send![&*content, setBody: &*NSString::from_str(&notification.body)];
        let marker = NSString::from_str(MARKER);
        let yes = NSNumber::new_bool(true);
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[&*marker], &[yes.as_ref()]);
        let () = msg_send![&*content, setUserInfo: &*info];
        if !notification.actions.is_empty() {
            let category = NSString::from_str(&category_name(&notification.actions));
            let () = msg_send![&*content, setCategoryIdentifier: &*category];
        }
        // A content without a sound plays none (nor vibrates an iPhone),
        // though the presentation in front (`Presentation::default`) lets
        // sounds play.
        // The app's sound by its file name, which the system finds in the
        // bundle's `Library/Sounds` (`nsh package` copies it there) or plays
        // the default for when it finds none.
        if let Some(path) = notification.sound_path() {
            let name = NSString::from_str(Notification::sound_file_name(path));
            let sound: Retained<AnyObject> = msg_send![sound, soundNamed: &*name];
            let () = msg_send![&*content, setSound: &*sound];
        } else if !notification.silent {
            let sound: Retained<AnyObject> = msg_send![sound, defaultSound];
            let () = msg_send![&*content, setSound: &*sound];
        }
        if let Some(attachment) = attachment {
            let attachments = NSArray::from_retained_slice(&[attachment]);
            let () = msg_send![&*content, setAttachments: &*attachments];
        }
        #[cfg(target_os = "macos")]
        if crate::headless::is_enabled() {
            // Into the notification list, without a banner or a sound.
            const PASSIVE: usize = 0;
            // macOS 12's.
            let levels: bool = msg_send![
                &*content,
                respondsToSelector: objc2::sel!(setInterruptionLevel:)
            ];
            if levels {
                let () = msg_send![&*content, setInterruptionLevel: PASSIVE];
            }
            let () = msg_send![&*content, setSound: None::<&AnyObject>];
        }
        let trigger: Option<Retained<AnyObject>> = LOCAL.get()
            .and_then(|local| (local.options)(&notification.id))
            .and_then(|(category, delay)| {
                let () = msg_send![&*content, setCategoryIdentifier: &*NSString::from_str(category)];
                delay.map(|seconds| {
                    let class = AnyClass::get(c"UNTimeIntervalNotificationTrigger")
                        .expect("UserNotifications loaded");
                    msg_send![class, triggerWithTimeInterval: f64::from(seconds.get()), repeats: false]
                })
            });
        let request: Retained<AnyObject> = msg_send![
            request,
            requestWithIdentifier: &*NSString::from_str(&notification.id),
            content: &*content,
            trigger: trigger.as_deref()
        ];
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: an error of the call or nil.
            done(error.as_ref().map(|e| e.localizedDescription().to_string()));
        });
        let () = msg_send![
            center,
            addNotificationRequest: &*request,
            withCompletionHandler: &*done
        ];
    }
}

/// Removes the notification called `id`, pending and delivered.
fn close(id: &str) {
    let Some(center) = center() else { return };
    let ids = NSArray::from_retained_slice(&[NSString::from_str(id)]);
    // SAFETY: documented methods taking an array of identifiers.
    unsafe {
        let () = msg_send![&*center, removePendingNotificationRequestsWithIdentifiers: &*ids];
        let () = msg_send![&*center, removeDeliveredNotificationsWithIdentifiers: &*ids];
    }
}

/// Removes the notifications NSH showed ([`MARKER`]), pending and
/// delivered, whichever run showed them. The handlers run on a background
/// queue, which the center allows: it is thread-safe.
fn close_all(center: &Retained<AnyObject>) {
    let again = center.clone();
    let pending = RcBlock::new(move |requests: *mut NSArray<AnyObject>| {
        // SAFETY: the array the framework passes, or nil.
        let Some(requests) = (unsafe { requests.as_ref() }) else {
            return;
        };
        if let Some(ids) = marked(requests.iter()) {
            // SAFETY: a documented method taking an array of identifiers.
            let () = unsafe {
                msg_send![&*again, removePendingNotificationRequestsWithIdentifiers: &*ids]
            };
        }
    });
    let again = center.clone();
    let delivered = RcBlock::new(move |notifications: *mut NSArray<AnyObject>| {
        // SAFETY: the array the framework passes, or nil.
        let Some(notifications) = (unsafe { notifications.as_ref() }) else {
            return;
        };
        // SAFETY: a delivered notification's documented request.
        let requests = notifications
            .iter()
            .map(|n| -> Retained<AnyObject> { unsafe { msg_send![&*n, request] } });
        if let Some(ids) = marked(requests) {
            // SAFETY: a documented method taking an array of identifiers.
            let () =
                unsafe { msg_send![&*again, removeDeliveredNotificationsWithIdentifiers: &*ids] };
        }
    });
    // SAFETY: documented methods and their blocks' signatures.
    unsafe {
        let () =
            msg_send![&**center, getPendingNotificationRequestsWithCompletionHandler: &*pending];
        let () = msg_send![&**center, getDeliveredNotificationsWithCompletionHandler: &*delivered];
    }
}

/// The identifiers of the requests NSH made ([`MARKER`]), if any.
fn marked(
    requests: impl Iterator<Item = Retained<AnyObject>>,
) -> Option<Retained<NSArray<NSString>>> {
    let ids: Vec<Retained<NSString>> = requests
        .filter_map(|request| {
            // SAFETY: documented properties: a request's content and
            // identifier, the content's `userInfo`.
            unsafe {
                let content: Retained<AnyObject> = msg_send![&*request, content];
                let info: Option<Retained<NSDictionary>> = msg_send![&*content, userInfo];
                if !is_marked(&*info?) {
                    return None;
                }
                Some(msg_send![&*request, identifier])
            }
        })
        .collect();
    (!ids.is_empty()).then(|| NSArray::from_retained_slice(&ids))
}

#[cfg(target_os = "macos")]
fn set_badge(count: u32) {
    use objc2_app_kit::NSApplication;
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: `NSDockTile`'s documented property; nil clears the badge.
    unsafe {
        let tile: Retained<AnyObject> = msg_send![&*app, dockTile];
        let () = msg_send![&*tile, setBadgeLabel: label.as_deref()];
    }
}

#[cfg(not(target_os = "macos"))]
fn set_badge(count: u32) {
    let Some(center) = center() else { return };
    let done = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: an error of the call or nil.
        if let Some(error) = unsafe { error.as_ref() } {
            log::warn!(
                "notifications: cannot set the badge: {}",
                error.localizedDescription()
            );
        }
    });
    // SAFETY: documented selectors: `setBadgeCount:` from iOS 16, the
    // application's property (deprecated by it) before; on the main thread.
    unsafe {
        let responds: bool = msg_send![
            &*center,
            respondsToSelector: objc2::sel!(setBadgeCount:withCompletionHandler:)
        ];
        if responds {
            let () = msg_send![
                &*center,
                setBadgeCount: count as isize,
                withCompletionHandler: &*done
            ];
        } else if let Some(mtm) = objc2::MainThreadMarker::new() {
            let app = objc2_ui_kit::UIApplication::sharedApplication(mtm);
            let () = msg_send![&*app, setApplicationIconBadgeNumber: count as isize];
        }
    }
}

/// Reports a press to the app, or keeps it until the app listens.
fn pressed(press: NotificationPress) {
    let listener = LISTENER.with(|l| l.borrow().clone());
    match listener {
        Some(control) => {
            control.dispatch_event(ROOT_ID, EventKind::Notification, press.into_payload())
        }
        None => PRESSES.with(|p| p.borrow_mut().push(press)),
    }
}

fn answer_permission(control: &EngineControl, id: u32, permission: NotificationPermission) {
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

fn main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// Whether UserNotifications is loaded (it is not linked).
fn framework() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        load(c"/System/Library/Frameworks/UserNotifications.framework/UserNotifications")
    })
}

fn load(framework: &CStr) -> bool {
    // SAFETY: loads a system framework; the handle is never closed.
    let loaded = !unsafe { libc::dlopen(framework.as_ptr(), libc::RTLD_LAZY) }.is_null();
    if !loaded {
        log::error!("cannot load {}", framework.to_string_lossy());
    }
    loaded
}

#[cfg(test)]
mod tests {
    use objc2_foundation::NSDate;
    use serde_json::json;

    use super::*;

    fn dictionary(keys: &[&str], values: &[&AnyObject]) -> Retained<NSDictionary> {
        let keys: Vec<_> = keys.iter().map(|k| NSString::from_str(k)).collect();
        let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dictionary = NSDictionary::<NSString, AnyObject>::from_slices(&keys, values);
        // SAFETY: a dictionary of string keys is a dictionary of objects.
        unsafe { Retained::cast_unchecked(dictionary) }
    }

    #[test]
    fn an_icon_is_written_as_a_file_of_its_own() {
        // SAFETY: the bitmap allocates and owns its buffer.
        let bitmap = crate::canvas_image::bitmap_context(3, 2).expect("a bitmap");
        let image = objc2_core_graphics::CGBitmapContextCreateImage(Some(&bitmap)).expect("image");
        let (first, second) = (
            write_icon(&image, 1).unwrap(),
            write_icon(&image, 2).unwrap(),
        );
        assert_ne!(first, second);
        assert!(std::fs::read(&first).unwrap().starts_with(b"\x89PNG"));
        remove_icon(&first);
        // The framework may have moved it away.
        remove_icon(&first);
        assert!(!first.exists() && second.exists());
        remove_icon(&second);
    }

    #[test]
    fn the_presentation_in_front_is_the_options_it_names() {
        assert_eq!(Presentation::default().options(), 1 | 2 | 8 | 16);
        let hidden = Presentation::default()
            .banner(false)
            .list(false)
            .sound(false)
            .badge(false);
        assert_eq!(hidden.options(), 0);
        assert_eq!(
            Presentation::default().banner(false).sound(false).options(),
            1 | 8
        );
    }

    #[test]
    fn only_the_notifications_nsh_showed_are_marked() {
        let yes = NSNumber::new_bool(true);
        assert!(is_marked(&dictionary(&[MARKER], &[yes.as_ref()])));
        let aps = dictionary(&["alert"], &[NSString::from_str("Hi").as_ref()]);
        assert!(!is_marked(&dictionary(&["aps"], &[aps.as_ref()])));
        assert!(!is_marked(&dictionary(&[], &[])));
    }

    #[test]
    fn a_payload_keeps_its_values_as_json() {
        let alert = dictionary(
            &["title", "badge"],
            &[
                NSString::from_str("Ada").as_ref(),
                NSNumber::new_i32(3).as_ref(),
            ],
        );
        let aps = dictionary(&["alert"], &[alert.as_ref()]);
        let ids =
            NSArray::from_retained_slice(&[NSNumber::new_u64(u64::MAX), NSNumber::new_i64(-7)]);
        let numbers = NSDictionary::<NSNumber, AnyObject>::from_slices(
            &[&*NSNumber::new_i32(1)],
            &[NSString::from_str("not a string key").as_ref()],
        );
        let info = dictionary(
            &[
                "aps", "chat", "ids", "ratio", "unread", "read", "sent", "numbers",
            ],
            &[
                aps.as_ref(),
                NSString::from_str("42").as_ref(),
                ids.as_ref(),
                NSNumber::new_f64(0.5).as_ref(),
                NSNumber::new_bool(true).as_ref(),
                NSNumber::new_bool(false).as_ref(),
                NSDate::now().as_ref(),
                numbers.as_ref(),
            ],
        );
        assert_eq!(
            user_info_json(&info),
            json!({
                "aps": { "alert": { "title": "Ada", "badge": 3 } },
                "chat": "42",
                "ids": [u64::MAX, -7],
                "ratio": 0.5,
                "unread": true,
                "read": false,
                "sent": null,
                "numbers": {},
            })
        );
    }

    struct Recorder(Rc<RefCell<Vec<String>>>);

    impl ForeignNotificationHandler for Recorder {
        fn pressed(&self, notification: &ForeignNotification) {
            self.0.borrow_mut().push(notification.id.clone());
        }
    }

    /// Sets a handler that records the presses it hears.
    fn record() -> Rc<RefCell<Vec<String>>> {
        let pressed = Rc::new(RefCell::new(Vec::new()));
        replace_handler(Rc::new(Recorder(pressed.clone())));
        pressed
    }

    /// The presses that reached the app's `press` listeners (none listen in
    /// a test, so they wait).
    fn app_presses() -> Vec<NotificationPress> {
        PRESSES.with(|p| p.borrow().clone())
    }

    /// A remote notification's `userInfo`.
    fn remote() -> Retained<NSDictionary> {
        let aps = dictionary(&["alert"], &[NSString::from_str("Hi").as_ref()]);
        dictionary(
            &["aps", "chat"],
            &[aps.as_ref(), NSString::from_str("42").as_ref()],
        )
    }

    fn foreign(id: &str) -> ForeignNotification {
        ForeignNotification {
            id: id.into(),
            thread_id: "chat:42".into(),
            user_info: json!({ "chat": "42" }),
        }
    }

    #[test]
    fn a_press_of_nshs_own_notification_reaches_press() {
        let pressed = record();
        let yes = NSNumber::new_bool(true);
        let own = dictionary(&[MARKER], &[yes.as_ref()]);
        let received = Received::new("chat:42".into(), String::new(), Some(&own));
        assert_eq!(received, Received::Own("chat:42".into()));
        received.respond(DEFAULT_ACTION).unwrap().report();
        assert_eq!(app_presses(), [NotificationPress::new("chat:42", None)]);
        assert!(pressed.borrow().is_empty());
    }

    #[test]
    fn a_press_of_a_button_names_it_and_a_dismissal_is_no_press() {
        let own = || Received::Own("chat:42".into());
        own().respond("reply").unwrap().report();
        assert_eq!(
            app_presses(),
            [NotificationPress::new("chat:42", Some("reply".into()))]
        );
        assert_eq!(own().respond(DISMISS_ACTION), None);
    }

    #[test]
    fn a_category_is_named_after_its_buttons() {
        let actions = |reply: &str| {
            Notification::new("a", "T", "")
                .action("reply", reply)
                .action("mute", "Mute")
                .actions
        };
        let name = category_name(&actions("Reply"));
        assert_eq!(name, r#"nsh.actions:[["reply","Reply"],["mute","Mute"]]"#);
        assert_eq!(name, category_name(&actions("Reply")));
        assert_ne!(name, category_name(&actions("Answer")));
    }

    #[test]
    fn the_center_holds_a_category_with_its_buttons() {
        assert!(framework());
        let notification = Notification::new("a", "T", "")
            .action("reply", "Reply")
            .action("mute", "Mute");
        let category = category(&notification.actions).expect("a category");
        // SAFETY: documented properties of a category and its actions.
        unsafe {
            let id: Retained<NSString> = msg_send![&*category, identifier];
            assert_eq!(id.to_string(), category_name(&notification.actions));
            let actions: Retained<NSArray<AnyObject>> = msg_send![&*category, actions];
            let actions: Vec<(String, String, usize)> = actions
                .iter()
                .map(|a| {
                    let id: Retained<NSString> = msg_send![&*a, identifier];
                    let title: Retained<NSString> = msg_send![&*a, title];
                    (id.to_string(), title.to_string(), msg_send![&*a, options])
                })
                .collect();
            assert_eq!(
                actions,
                [
                    ("reply".into(), "Reply".into(), FOREGROUND),
                    ("mute".into(), "Mute".into(), FOREGROUND)
                ]
            );
        }
    }

    #[test]
    fn cleaning_drops_only_categories_of_nsh_that_nothing_uses() {
        let used = HashSet::from(["nsh.actions:used".to_owned()]);
        let keeps = |id| keeps(id, "nsh.actions:new", Some(&used));
        assert!(keeps("a third-party SDK's"));
        assert!(keeps("nsh.actions:used"));
        assert!(keeps("nsh.actions:new"));
        assert!(!keeps("nsh.actions:gone"));
        assert!(super::keeps("nsh.actions:gone", "nsh.actions:new", None));
    }

    #[test]
    fn commands_behind_a_notification_wait_for_its_buttons() {
        let ran = Rc::new(RefCell::new(Vec::new()));
        let run = |name: &'static str| {
            let ran = ran.clone();
            move || ran.borrow_mut().push(name)
        };
        in_order(run("before"));
        assert_eq!(*ran.borrow(), ["before"]);
        in_order({
            let show = run("show");
            move || wait_for_buttons(show)
        });
        in_order(run("close"));
        in_order({
            let show = run("show again");
            move || wait_for_buttons(show)
        });
        in_order(run("last"));
        assert_eq!(*ran.borrow(), ["before"]);
        buttons_registered();
        assert_eq!(*ran.borrow(), ["before", "show", "close"]);
        buttons_registered();
        assert_eq!(
            *ran.borrow(),
            ["before", "show", "close", "show again", "last"]
        );
    }

    #[test]
    fn a_press_of_another_notification_reaches_the_handler_not_press() {
        let pressed = record();
        let received = Received::new("4F1C".into(), "chat:42".into(), Some(&remote()));
        assert_eq!(
            received,
            Received::Foreign(ForeignNotification {
                id: "4F1C".into(),
                thread_id: "chat:42".into(),
                user_info: json!({ "aps": { "alert": "Hi" }, "chat": "42" }),
            })
        );
        received.respond(DEFAULT_ACTION).unwrap().report();
        assert_eq!(*pressed.borrow(), ["4F1C"]);
        assert!(app_presses().is_empty());
    }

    #[test]
    fn dismissing_another_notification_reaches_no_one() {
        let pressed = record();
        let received = Received::new("4F1C".into(), String::new(), Some(&remote()));
        assert_eq!(received.respond(DISMISS_ACTION), None);
        let received = Received::new("4F1C".into(), String::new(), Some(&remote()));
        assert_eq!(received.respond("reply"), None);
        assert!(pressed.borrow().is_empty());
        assert!(app_presses().is_empty());
    }

    #[test]
    fn a_notification_without_user_info_is_another() {
        assert_eq!(
            Received::new("x".into(), String::new(), None),
            Received::Foreign(ForeignNotification {
                id: "x".into(),
                thread_id: String::new(),
                user_info: json!({}),
            })
        );
    }

    #[test]
    fn a_press_before_the_handler_waits_for_it() {
        // The press that starts the app comes before a late handler.
        foreign_pressed(foreign("first"));
        let pressed = Rc::new(RefCell::new(Vec::new()));
        assert!(!replace_handler(Rc::new(Recorder(pressed.clone()))));
        assert_eq!(*pressed.borrow(), ["first"]);
        foreign_pressed(foreign("second"));
        assert_eq!(*pressed.borrow(), ["first", "second"]);
        assert!(app_presses().is_empty());
        // Another handler replaces it.
        assert!(replace_handler(Rc::new(Recorder(Rc::default()))));
    }

    struct Quiet;

    impl ForeignNotificationHandler for Quiet {
        fn presentation(&self, _: &ForeignNotification) -> Presentation {
            Presentation::default().banner(false).sound(false)
        }

        fn pressed(&self, _: &ForeignNotification) {}
    }

    #[test]
    fn the_handler_decides_how_another_notification_shows_in_front() {
        let notification = foreign("any");
        assert_eq!(present(None, &notification), Presentation::default());
        let recorder: &dyn ForeignNotificationHandler = &Recorder(Rc::default());
        assert_eq!(
            present(Some(recorder), &notification),
            Presentation::default()
        );
        assert_eq!(
            present(
                Some(&Quiet as &dyn ForeignNotificationHandler),
                &notification
            ),
            Presentation::default().banner(false).sound(false)
        );
    }

    struct Replacing(Rc<RefCell<Vec<String>>>);

    impl ForeignNotificationHandler for Replacing {
        fn pressed(&self, notification: &ForeignNotification) {
            self.0.borrow_mut().push(notification.id.clone());
            replace_handler(Rc::new(Recorder(self.0.clone())));
        }
    }

    #[test]
    fn a_handler_may_set_another_while_it_runs() {
        let pressed = Rc::new(RefCell::new(Vec::new()));
        replace_handler(Rc::new(Replacing(pressed.clone())));
        foreign_pressed(foreign("first"));
        foreign_pressed(foreign("second"));
        assert_eq!(*pressed.borrow(), ["first", "second"]);
    }

    #[test]
    #[should_panic(expected = "main thread")]
    fn setting_a_handler_off_the_main_thread_panics() {
        set_foreign_handler(Recorder(Rc::default()));
    }
}
