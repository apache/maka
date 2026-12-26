//! The runtime's modules written in Rust: `nsh/android`'s `BackHandler`,
//! `nsh/mobile`'s `AppSettings`,
//! `nsh/accessibility`'s commands, `nsh/device`'s `openUrl`, `nsh`'s
//! `Image` and `WebView` functions, all of `nsh/clipboard`, `nsh/picker`, `nsh`'s `Share`,
//! `UrlScheme`, `setFpsEnabled` and `nsh/storage`,
//! `nsh/desktop`'s `Application`, the surface-independent `os` metadata,
//! `net`'s sockets, `websocket`'s connections, `fs/promises`' files and
//! `nsh/host`'s calls. Their JS face is made
//! from their specs like a UI set's (`nsh-js` `components.rs`), and so are
//! their declarations ([`crate::element::declarations`]); `nsh-js` adds what has
//! to run in JS (the app's listeners, reactive accessors).

use std::sync::OnceLock;

use crate::element::Registry;

mod accessibility;
mod android;
mod app_settings;
mod audio;
mod clipboard;
mod desktop;
mod desktop_files;
mod device;
mod extensions;
mod fonts;
mod fps;
pub(crate) mod fs;
mod haptics;
mod host;
mod image;
mod media_session;
mod net;
mod notifications;
mod os;
mod picker;
mod process;
mod storage;
mod updater;
mod url_scheme;
mod websocket;
mod webview;

pub use extensions::{ExtensionInfo, ExtensionState};
pub use fs::grant_user_files;
pub use updater::{
    AndroidInstallOutcome, AndroidUpdater, PackageVersion, UpdatePrompt, UpdatePromptOptions,
    UpdaterHost, UpdaterSink, UpdaterTransport, prompt_for_update, set_android_updater,
    set_update_presenter, set_updater_transport, updater_transport,
};

/// Whether this build has `nsh/updater` (the `updater` feature), so
/// [`UpdaterHost::host_profile`] exists. `nsh-engine` checks it at compile
/// time: a platform that turns on `nsh-core/updater` without
/// `nsh-engine/updater` would check updates against the default profile
/// (no runtime parts) and refuse packages the launcher runs (#6671).
#[doc(hidden)]
pub const UPDATER: bool = cfg!(feature = "updater");

/// The [`crate::element::Quotas`] kind WebSockets count under: the `websocket`
/// module's connections and the global `WebSocket`'s (`nsh-js`) share
/// [`MAX_WEBSOCKETS`] per VM.
pub const WEBSOCKETS: &str = "websocket.connections";
/// WebSockets open or connecting at once in one VM, of both APIs.
pub const MAX_WEBSOCKETS: usize = 32;

/// The `fs/promises` runtime module's registry. Included in [`registries`] on
/// every target unless the `fs-gate` feature leaves it to the web runtime's
/// `nsh_std_fs` gate.
#[doc(hidden)]
pub fn fs_registry() -> Registry {
    let mut fs = Registry::runtime("fs/promises");
    fs.module::<fs::Fs>();
    fs
}

/// The runtime's Rust modules, one registry per JS module (its
/// [`Registry::namespace`]: `nsh/android`).
pub fn registries() -> &'static [Registry] {
    static REGISTRIES: OnceLock<Vec<Registry>> = OnceLock::new();
    REGISTRIES.get_or_init(|| {
        let mut desktop = Registry::runtime("nsh/desktop");
        desktop
            .module::<desktop::Application>()
            .module::<desktop_files::DesktopFiles>()
            .module::<desktop_files::FileDialog>();
        // `nsh`'s modules written in Rust; the rest of `nsh` is `nsh-js`'s.
        let mut nsh = Registry::runtime("nsh");
        nsh.module::<crate::element::Keyboard>()
            .module::<image::Image>()
            .module::<device::Device>()
            .module::<fonts::Fonts>()
            .module::<accessibility::Accessibility>()
            .module::<clipboard::Clipboard>()
            .module::<picker::Picker>()
            .module::<notifications::Notifications>()
            .module::<url_scheme::UrlScheme>()
            .module::<webview::WebView>()
            .module::<storage::Storage>()
            .module::<host::Host>()
            .module::<fps::Fps>()
            // The environment's accessors and hooks, made by `nsh-js`.
            .reexport(&["safeArea", "safeAreaInsets", "keyboardFrame"], &[]);
        #[cfg(not(feature = "audio-gate"))]
        nsh.class::<audio::Sound>().class::<audio::AudioPlayer>();
        #[cfg(not(feature = "media-session-gate"))]
        nsh.module::<media_session::MediaSession>();
        let mut mobile = Registry::runtime("nsh/mobile");
        mobile
            .register::<crate::mobile::TabBar>()
            .register::<crate::mobile::TabView>()
            .module::<android::BackHandler>()
            .module::<haptics::Haptics>()
            .module::<app_settings::AppSettings>();
        let mut os = Registry::runtime("os");
        os.module::<os::Os>();
        let mut process = Registry::runtime("process");
        process
            .module::<process::Process>()
            .native_values(&["nextTick"]);
        let mut net = Registry::runtime("net");
        net.module::<net::Net>();
        let websocket = {
            let mut websocket = Registry::runtime("websocket");
            websocket.module::<websocket::WebSocket>();
            websocket
        };
        let mut updater = Registry::runtime("nsh/updater");
        updater.module::<updater::Updater>();
        #[allow(unused_mut)]
        let mut list = vec![nsh, desktop, mobile, os, net, process, websocket, updater];
        #[cfg(not(feature = "fs-gate"))]
        list.push(fs_registry());
        list
    })
}

/// The restricted runtime registries exposed inside a `<PluginSurface>`
/// sandbox: UI/rendering primitives and audio only, physically excluding
/// host bridges, desktop/mobile controls, filesystem, process, OS, network,
/// clipboard, picker, storage, notifications, and web views.
pub fn sandbox_registries() -> &'static [Registry] {
    static SANDBOX_REGISTRIES: OnceLock<Vec<Registry>> = OnceLock::new();
    SANDBOX_REGISTRIES.get_or_init(|| {
        let mut nsh = Registry::runtime("nsh");
        nsh.module::<crate::element::Keyboard>()
            .module::<image::Image>()
            .module::<fonts::Fonts>()
            .module::<accessibility::Accessibility>()
            .reexport(&["safeArea", "safeAreaInsets", "keyboardFrame"], &[]);
        #[cfg(not(feature = "audio-gate"))]
        nsh.class::<audio::Sound>().class::<audio::AudioPlayer>();
        vec![nsh]
    })
}

/// The `nsh` runtime's `Sound` and `AudioPlayer` classes as their own
/// registry, installed by the web runtime's `nsh_feature_audio` gate when
/// `audio-gate` leaves them out of [`registries`].
#[doc(hidden)]
pub fn audio_registry() -> Registry {
    let mut nsh = Registry::runtime("nsh");
    nsh.class::<audio::Sound>().class::<audio::AudioPlayer>();
    nsh
}

/// The `nsh` runtime's `MediaSession` module as its own registry, installed
/// by the web runtime's `nsh_feature_media_session` gate when
/// `media-session-gate` leaves it out of [`registries`].
#[doc(hidden)]
pub fn media_session_registry() -> Registry {
    let mut nsh = Registry::runtime("nsh");
    nsh.module::<media_session::MediaSession>();
    nsh
}

#[cfg(test)]
mod tests {
    /// Every export TS sees has a doc comment (the declarations show it).
    #[test]
    fn every_export_is_documented() {
        let audio = super::audio_registry();
        for registry in super::registries().iter().chain(std::iter::once(&audio)) {
            assert_eq!(
                registry.undocumented(),
                Vec::<String>::new(),
                "{:?}",
                registry.namespace()
            );
        }
        let fs = super::fs_registry();
        assert_eq!(fs.undocumented(), Vec::<String>::new(), "fs/promises");
    }

    #[test]
    fn fs_registry_follows_fs_gate_feature() {
        let fs = super::fs_registry();
        assert_eq!(fs.namespace(), Some("fs/promises"));
        let in_registries = super::registries()
            .iter()
            .any(|r| r.namespace() == Some("fs/promises"));
        assert_eq!(in_registries, !cfg!(feature = "fs-gate"));
    }

    #[test]
    fn audio_registry_follows_audio_gate_feature() {
        let audio = super::audio_registry();
        assert_eq!(audio.namespace(), Some("nsh"));
        let audio_classes: Vec<&str> = audio.class_specs().iter().map(|c| c.name).collect();
        assert!(audio_classes.contains(&"Sound"));
        assert!(audio_classes.contains(&"AudioPlayer"));

        let nsh = super::registries()
            .iter()
            .find(|r| r.namespace() == Some("nsh"))
            .expect("nsh runtime registry");
        let has_sound = nsh.class_specs().iter().any(|c| c.name == "Sound");
        let has_player = nsh.class_specs().iter().any(|c| c.name == "AudioPlayer");
        assert_eq!(has_sound, !cfg!(feature = "audio-gate"));
        assert_eq!(has_player, !cfg!(feature = "audio-gate"));
    }
}
