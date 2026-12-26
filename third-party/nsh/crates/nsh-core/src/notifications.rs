//! System notifications and the app's badge (`nsh`'s `Notifications`).
//!
//! The app asks the core ([`crate::element::notification_permission`],
//! [`crate::element::show_notification`], ...), and the core asks the
//! platform with [`Command::Notification`](crate::Command::Notification)s on
//! the root ([`NotificationCommand`]), which it answers with the root's
//! [`EventKind::Notification`](crate::EventKind::Notification)
//! ([`NotificationEvent`] gives its payload's fields). Where
//! [`Environment::notifications`](crate::platform::Environment::notifications)
//! is false the core answers itself: `unavailable`, nothing shown.
//!
//! A notification the user pressed is reported the same way, without a
//! request. The press can start the app, so the platform keeps what it has
//! until the core sends [`NotificationCommand::Listen`], which it does once
//! the app listens, and the core keeps presses until the app's listener
//! takes them.
//!
//! The badge is a command of its own and is not answered: it works without a
//! notification on macOS (the Dock's tile) and in an installed web app; iOS
//! needs the user's permission, and Android has no count to set (launchers
//! mark an app that has notifications showing).

use rustc_hash::FxHashMap;

use crate::{
    EventPayload, ImageSource, PayloadValue,
    element::{ImageSrc, JsObject, PropEnum},
};

/// Whether the user lets the app show notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum NotificationPermission {
    /// The user was not asked yet.
    #[default]
    Default,
    /// Notifications show.
    Granted,
    /// The user refused: only the system's settings change that.
    Denied,
    /// This platform or build shows none.
    Unavailable,
}

impl NotificationPermission {
    /// Its name in the platforms' answers.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Unavailable => "unavailable",
        }
    }

    /// The permission named `name` ([`Self::as_str`]).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Default,
            Self::Granted,
            Self::Denied,
            Self::Unavailable,
        ]
        .into_iter()
        .find(|p| p.as_str() == name)
    }
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Notification {
    /// The app's name for it: showing another with the same id replaces
    /// it, and a press reports it.
    pub id: String,
    /// Its title.
    pub title: String,
    /// Its text, `""` for none.
    pub body: String,
    /// Shows it without a sound or vibration, as the web's `silent` does.
    pub silent: bool,
    /// A sound the app ships, played instead of the system's default: its
    /// asset path (`sounds/ding.caf`, no `asset:/`). [`Self::silent`] wins
    /// over it, and a platform that cannot play it plays the default. See
    /// [`Self::sound`].
    pub sound: Option<String>,
    /// The image beside its text, such as the sender's photo. See
    /// [`Self::icon`].
    pub icon: Option<ImageSource>,
    /// Its buttons, in order, the most important first: systems show only
    /// the first few. See [`Self::action`].
    pub actions: Vec<NotificationAction>,
}

/// A button of a notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
#[prop(exact)]
#[non_exhaustive]
pub struct NotificationAction {
    /// What `press` reports as its `action`: the app's name for it, never
    /// the label, which changes with the app's language.
    pub id: String,
    /// What it says.
    pub label: String,
}

/// A press of a notification or of one of its buttons.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
#[non_exhaustive]
pub struct NotificationPress {
    /// The notification's `id`.
    pub id: String,
    /// The pressed button's `id`, or `null` for the notification itself.
    #[prop(nullable)]
    pub action: Option<String>,
}

impl NotificationPress {
    /// A press of the notification called `id`, on its button `action` or on
    /// the notification itself.
    #[doc(hidden)]
    pub fn new(id: impl Into<String>, action: Option<String>) -> Self {
        Self {
            id: id.into(),
            action,
        }
    }

    /// The payload a platform reports it with
    /// ([`EventKind::Notification`](crate::EventKind::Notification)).
    #[doc(hidden)]
    pub fn into_payload(self) -> EventPayload {
        let mut fields = vec![(NotificationEvent::PRESSED, PayloadValue::Str(self.id))];
        if let Some(action) = self.action {
            fields.push((NotificationEvent::ACTION, PayloadValue::Str(action)));
        }
        EventPayload::Map(fields)
    }
}

impl Notification {
    /// A notification called `id`, titled `title`, with `body`.
    pub fn new(id: impl Into<String>, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            body: body.into(),
            silent: false,
            sound: None,
            icon: None,
            actions: Vec::new(),
        }
    }

    /// Adds a button saying `label`, which a press reports as `id`
    /// ([`NotificationPress::action`]). Buttons show in the order they are
    /// added, the first few of them: put the important ones first. Pressing
    /// one brings the app to the front and removes the notification, as
    /// pressing the notification does. Where the system shows none (the web,
    /// a Linux daemon without the `actions` capability) the notification
    /// shows without them.
    pub fn action(mut self, id: impl Into<String>, label: impl Into<String>) -> Self {
        self.actions.push(NotificationAction {
            id: id.into(),
            label: label.into(),
        });
        self
    }

    /// Shows it without a sound or vibration ([`Self::silent`]).
    pub fn silent(mut self, silent: bool) -> Self {
        self.silent = silent;
        self
    }

    /// Plays the app's sound `path` (an asset path, `asset:/` optional)
    /// instead of the system's default ([`Self::sound`]). `nsh package`
    /// copies the app's sounds where the system plays them from: macOS and
    /// iOS read `.caf`, `.aiff` and `.wav` files of at most 30 s by file
    /// name (so names must differ), Android `.ogg`, `.mp3` and `.wav` as raw
    /// resources (by name, lowercased, other characters as `_`), Linux the
    /// file itself. Windows (unpackaged) and the web play the default.
    pub fn sound(mut self, path: impl Into<String>) -> Self {
        let path: String = path.into();
        let path = path.strip_prefix("asset:").unwrap_or(&path);
        let path = path.trim_start_matches('/');
        self.sound = (!path.is_empty()).then(|| path.to_owned());
        self
    }

    /// The image beside its text, such as the sender's photo: a file the app
    /// ships (`asset!`), a file path, a `data:` URI or a URL, which the app
    /// may load as it may an image view's. An empty one is none.
    ///
    /// macOS and iOS show it as a thumbnail beside the app's own icon,
    /// Android as the large icon, Windows before the text; a Linux desktop
    /// may show it, or not, or in place of the app's icon, and Safari shows
    /// none.
    ///
    /// The notification waits for its image, so one from the network shows
    /// it later. One that does not load leaves the notification without it.
    pub fn icon(mut self, src: impl Into<ImageSrc>) -> Self {
        self.icon = src.into().menu_icon();
        self
    }

    /// The sound to play: [`Self::sound`] unless [`Self::silent`].
    pub fn sound_path(&self) -> Option<&str> {
        if self.silent {
            None
        } else {
            self.sound.as_deref()
        }
    }

    /// The sound's file name, `path`'s last component: Apple platforms
    /// play it by that, from the app's `Library/Sounds`.
    pub fn sound_file_name(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }

    /// The Android raw resource name of the sound at `path`
    /// ([`Self::sound_file_name`]).
    pub fn sound_resource_name(path: &str) -> String {
        let file = Self::sound_file_name(path);
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let mut name: String = stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            name.insert(0, '_');
        }
        name
    }
}

/// What the core asks of the platform (on the root,
/// [`crate::Command::Notification`]). Sent only where
/// [`Environment::notifications`](crate::platform::Environment::notifications)
/// holds, but for [`Self::SetBadge`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum NotificationCommand {
    /// Report the permission as request `id`; with `ask`, ask the user
    /// first when they were not asked yet.
    Permission {
        /// The request.
        id: u32,
        /// Show the system's prompt when it has not shown yet.
        ask: bool,
    },
    /// Show `notification` and report whether the system took it as
    /// request `id`.
    Show {
        /// The request.
        id: u32,
        /// What to show.
        notification: Notification,
    },
    /// Remove the notification called this, shown or waiting to show.
    Close(String),
    /// Remove every notification of the app's, shown or waiting to show,
    /// those an earlier run of the app left included where the platform
    /// can reach them.
    CloseAll,
    /// Report the notifications the user presses, those pressed before now
    /// (which started the app) first.
    Listen,
    /// Shows `count` on the app's icon; 0 clears it. Where the platform has
    /// no badge, nothing happens.
    SetBadge(u32),
}

/// The fields of a platform's [`EventKind::Notification`](crate::EventKind::Notification)
/// payload (an [`EventPayload::Map`](crate::EventPayload::Map)).
#[non_exhaustive]
pub struct NotificationEvent;

impl NotificationEvent {
    /// The answered request (a number), with [`Self::PERMISSION`] or
    /// [`Self::SHOWN`].
    pub const ID: &'static str = "id";
    /// The permission's name ([`NotificationPermission::as_str`]).
    pub const PERMISSION: &'static str = "permission";
    /// Whether the system took the notification (a boolean).
    pub const SHOWN: &'static str = "shown";
    /// The id of the notification the user pressed.
    pub const PRESSED: &'static str = "pressed";
    /// With [`Self::PRESSED`], the id of the button the user pressed; absent
    /// for the notification itself.
    pub const ACTION: &'static str = "action";
}

/// The notifications waiting for their icons ([`Notification::icon`]), for
/// the backends that load them: one that the app has shown again, or closed,
/// since is not shown once its icon arrives. No API of apps'.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct WaitingIcons {
    next: u64,
    /// The load that shows each notification, by its id.
    latest: FxHashMap<String, u64>,
}

impl WaitingIcons {
    /// The notification `id` waits for an icon, in place of one that
    /// waited before: the load that shows it.
    pub fn wait(&mut self, id: &str) -> u64 {
        self.next += 1;
        self.latest.insert(id.to_owned(), self.next);
        self.next
    }

    /// Whether `load` still shows the notification `id`.
    pub fn is_waiting(&self, id: &str, load: u64) -> bool {
        self.latest.get(id) == Some(&load)
    }

    /// The icon of `load` arrived, or failed: whether it still shows the
    /// notification `id`, which no longer waits.
    pub fn take(&mut self, id: &str, load: u64) -> bool {
        let waiting = self.is_waiting(id, load);
        if waiting {
            self.latest.remove(id);
        }
        waiting
    }

    /// The notification `id` is closed, or shown without an icon: none
    /// that waited shows.
    pub fn forget(&mut self, id: &str) {
        self.latest.remove(id);
    }

    /// Every notification is closed.
    pub fn clear(&mut self) {
        self.latest.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_an_image_source() {
        let n = Notification::new("a", "T", "").icon("asset:/ada.png");
        assert_eq!(&*n.icon.unwrap().uri, "asset:/ada.png");
        assert_eq!(Notification::new("a", "T", "").icon("").icon, None);
        let inline = Notification::new("a", "T", "").icon("data:image/svg+xml,%3Csvg/%3E");
        assert!(inline.icon.unwrap().data.is_some(), "decoded once, here");
    }

    #[test]
    fn only_the_last_icon_of_an_id_shows_it() {
        let mut waiting = WaitingIcons::default();
        let first = waiting.wait("a");
        let second = waiting.wait("a");
        let other = waiting.wait("b");
        assert!(!waiting.take("a", first), "shown again since");
        assert!(waiting.is_waiting("a", second));
        assert!(waiting.take("a", second));
        assert!(!waiting.take("a", second), "once");
        waiting.forget("b");
        assert!(!waiting.take("b", other), "closed");
        let last = waiting.wait("c");
        waiting.clear();
        assert!(!waiting.take("c", last), "all closed");
    }

    #[test]
    fn a_sound_is_an_asset_path_that_silent_overrides() {
        let n = Notification::new("a", "T", "").sound("asset:/sounds/Ding.caf");
        assert_eq!(n.sound.as_deref(), Some("sounds/Ding.caf"));
        assert_eq!(n.sound_path(), Some("sounds/Ding.caf"));
        assert_eq!(n.clone().silent(true).sound_path(), None);
        assert_eq!(Notification::new("a", "T", "").sound("").sound, None);
        assert_eq!(Notification::sound_file_name("sounds/Ding.caf"), "Ding.caf");
    }

    #[test]
    fn a_press_names_its_button_only_when_there_is_one() {
        let n = Notification::new("a", "T", "")
            .action("reply", "Reply")
            .action("mute", "Mute");
        let ids: Vec<_> = n.actions.iter().map(|a| (&*a.id, &*a.label)).collect();
        assert_eq!(ids, [("reply", "Reply"), ("mute", "Mute")]);
        let id = (NotificationEvent::PRESSED, PayloadValue::Str("a".into()));
        let action = (NotificationEvent::ACTION, PayloadValue::Str("reply".into()));
        assert_eq!(
            NotificationPress::new("a", None).into_payload(),
            EventPayload::Map(vec![id.clone()])
        );
        assert_eq!(
            NotificationPress::new("a", Some("reply".into())).into_payload(),
            EventPayload::Map(vec![id, action])
        );
    }

    #[test]
    fn a_sound_s_android_name_is_a_valid_resource_name() {
        assert_eq!(
            Notification::sound_resource_name("sounds/New Message.ogg"),
            "new_message"
        );
        assert_eq!(Notification::sound_resource_name("1-up.wav"), "_1_up");
        assert_eq!(Notification::sound_resource_name("ding"), "ding");
    }
}

/// Where Windows keeps an app's notification registration under
/// `HKEY_CURRENT_USER`, derived from the app's id: `nsh-platform-windows`
/// writes these keys, and `nsh package`'s uninstaller (and
/// `--nsh-unregister`) removes them. Not public API.
#[doc(hidden)]
pub mod windows_registry {
    /// The argument a Windows app built with `run_app` takes to remove its
    /// notification registration and exit, for installers' uninstall steps.
    pub const UNREGISTER_ARG: &str = "--nsh-unregister";

    /// The key of the app's AppUserModelID registration.
    pub fn app_key(id: &str) -> String {
        format!("Software\\Classes\\AppUserModelId\\{id}")
    }

    /// The COM class that hears toast presses: derived from the id, so each
    /// app has its own and a run finds what an earlier one registered. A
    /// version 4 layout, in the RFC 4122 variant.
    pub fn class_id(id: &str) -> u128 {
        const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013B;
        const BASIS: u128 = 0x6C62_272E_07BB_0142_62B8_2175_6295_C58D;
        let hash = format!("nsh.notifications:{id}")
            .bytes()
            .fold(BASIS, |hash, byte| {
                (hash ^ u128::from(byte)).wrapping_mul(PRIME)
            });
        (hash & !(0xF_u128 << 76) & !(0x3_u128 << 62)) | (0x4_u128 << 76) | (0x2_u128 << 62)
    }

    /// The class as registry keys write it: `{XXXXXXXX-XXXX-...}`.
    pub fn class_key(id: &str) -> String {
        let bits = class_id(id);
        format!(
            "{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}",
            (bits >> 96) as u32,
            (bits >> 80) as u16,
            (bits >> 64) as u16,
            (bits >> 48) as u16,
            bits & 0xFFFF_FFFF_FFFF,
        )
    }

    /// The class's key, whose `LocalServer32` starts the app on a press.
    pub fn class_registry_key(id: &str) -> String {
        format!("Software\\Classes\\CLSID\\{}", class_key(id))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn keys_are_derived_from_the_id() {
            let class = class_key("com.example.hopper");
            assert_eq!(class.len(), 38);
            assert!(class.starts_with('{') && class.ends_with('}'));
            // Version 4, RFC 4122 variant.
            assert_eq!(&class[15..16], "4");
            assert!(matches!(&class[20..21], "8" | "9" | "A" | "B"));
            assert_eq!(class, class_key("com.example.hopper"));
            assert_ne!(class, class_key("com.example.other"));
            assert_eq!(
                app_key("com.example.hopper"),
                r"Software\Classes\AppUserModelId\com.example.hopper"
            );
            assert_eq!(
                class_registry_key("com.example.hopper"),
                format!(r"Software\Classes\CLSID\{class}")
            );
        }
    }
}
