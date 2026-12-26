//! NSH's official modules: features apps install with `nsh add` rather
//! than every app carrying them. `nsh-extra` is an nshm (an ordinary crate
//! with a `#[native_module]` entry) whose TSX specifier is `nsh-extra`, and
//! each module is a Cargo feature of it, off by default, so an app pays the
//! size, the system permissions and the store declarations of only the
//! modules it turns on:
//!
//! ```sh
//! nsh add nsh-extra --features camera
//! ```
//!
//! ```tsx
//! import { Camera } from "nsh-extra";
//!
//! if (await Camera.available()) {
//!   const photo = await Camera.takePhoto({ maxDimension: 2048 });
//! }
//! ```
//!
//! A Rust app depends on the crate with the features it uses and calls the
//! module's functions (`nsh_extra::camera::take_photo`).
//!
//! # Modules
//!
//! | Feature | Rust | TS | What it does |
//! |---|---|---|---|
//! | `camera` | [`camera`] | `Camera` | Photos taken with the system's camera (iOS, Android) |
//! | `location` | [`location`] | `Location` | The device's position, read once or watched, once the user allows it (macOS, iOS, Android, Windows, the web) |
//! | `photos` | [`photos`] | `Photos`, `PhotosPicker` | The user's recent photos, read once the user allows it, and the system's photo picker embedded in the layout (iOS) |
//! | `push` | [`push`] | `Push` | Remote notifications with any push service (iOS; Android through the service's binding) |
//! | `share` | [`share`] | `Share` | The system's share sheet: text, a link or local files the user sends to another app (iOS, Android, macOS, Windows, the web) |
//! | `speech` | [`speech`] | `Speech` | Speech recognized as the user talks, with interim transcripts (macOS, iOS, Android, Windows, the web) |
//!
//! A module is one feature, named as its Rust module (`camera`, `push`);
//! its TS namespace is that name in PascalCase (`Camera`, `Push`); its code
//! is one directory (`src/camera/`: the API in `mod.rs`, each platform's
//! part in its own file, on the platform crates' extension points); what it
//! needs of the packaged app (an `Info.plist` key, a manifest entry) is
//! declared under its feature in `[package.metadata.nsh.features.<name>]`
//! of `Cargo.toml`, which `nsh` merges into the app's when the feature is
//! on.

#[cfg(all(target_os = "android", any(feature = "location", feature = "speech")))]
mod android;
#[cfg(feature = "camera")]
pub mod camera;
#[cfg(feature = "location")]
pub mod location;
#[cfg(feature = "photos")]
pub mod photos;
#[cfg(feature = "push")]
pub mod push;
#[cfg(feature = "share")]
pub mod share;
#[cfg(feature = "speech")]
pub mod speech;

use nsh_core::prelude::*;

/// The set apps import from `nsh-extra`: the modules of the features on,
/// each recorded as the runtime part `extra-<module>`
/// ([`Registry::provides`]) so a host reports which of them it serves.
/// It runs on the main thread before the app launches, where a module sets
/// up what the launch already needs (`push` observes the app's delegate).
#[native_module("nsh-extra")]
fn native(registry: &mut Registry) {
    #[cfg(feature = "camera")]
    registry.module::<camera::Camera>().provides("extra-camera");
    #[cfg(feature = "location")]
    registry
        .module::<location::Location>()
        .provides("extra-location");
    #[cfg(feature = "photos")]
    {
        registry.module::<photos::Photos>();
        registry
            .register::<photos::PhotosPicker>()
            .provides("extra-photos");
    }
    #[cfg(feature = "push")]
    {
        push::install(registry);
        registry.module::<push::Push>().provides("extra-push");
    }
    #[cfg(feature = "share")]
    registry
        .module::<share::Share>()
        .fake(
            share::fake::NAME,
            std::sync::Arc::new(share::FakeShare::default()),
        )
        .provides("extra-share");
    #[cfg(feature = "speech")]
    registry
        .module::<speech::Speech>()
        .fake(
            speech::fake::NAME,
            std::sync::Arc::new(speech::FakeSpeech::default()),
        )
        .provides("extra-speech");
    let _ = registry;
}

/// Each module of the features on, registering what [`native`] registers
/// for it: the prebuilt release runner reaches each through a gate of its
/// own (`nsh_part_extra_<module>`, `crates/nsh-macos-app/src/main.rs`), so
/// `nsh package` links only the modules an app turns on. Keep in step with
/// [`native`].
#[doc(hidden)]
pub mod parts {
    #[allow(unused_imports)]
    use nsh_core::element::Registry;

    #[cfg(feature = "camera")]
    pub fn camera(registry: &mut Registry) {
        registry
            .module::<super::camera::Camera>()
            .provides("extra-camera");
    }

    #[cfg(feature = "location")]
    pub fn location(registry: &mut Registry) {
        registry
            .module::<super::location::Location>()
            .provides("extra-location");
    }

    #[cfg(feature = "photos")]
    pub fn photos(registry: &mut Registry) {
        registry.module::<super::photos::Photos>();
        registry
            .register::<super::photos::PhotosPicker>()
            .provides("extra-photos");
    }

    #[cfg(feature = "push")]
    pub fn push(registry: &mut Registry) {
        super::push::install(registry);
        registry
            .module::<super::push::Push>()
            .provides("extra-push");
    }

    #[cfg(feature = "share")]
    pub fn share(registry: &mut Registry) {
        use super::share;
        registry
            .module::<share::Share>()
            .fake(
                share::fake::NAME,
                std::sync::Arc::new(share::FakeShare::default()),
            )
            .provides("extra-share");
    }

    #[cfg(feature = "speech")]
    pub fn speech(registry: &mut Registry) {
        use super::speech;
        registry
            .module::<speech::Speech>()
            .fake(
                speech::fake::NAME,
                std::sync::Arc::new(speech::FakeSpeech::default()),
            )
            .provides("extra-speech");
    }
}

/// The native components of the features on, registered for each view the
/// hosts nsh builds make: the system's photo picker ([`photos::PhotosPicker`]).
#[cfg(feature = "photos")]
#[native_components(ios)]
fn components(components: &nsh_platform_ios::Components) {
    photos::register_components(components);
}

#[cfg(test)]
mod tests {
    use nsh_core::element::Registry;

    /// A module's part, as [`super::parts`] has them.
    type Part = fn(&mut Registry);

    /// The set and its parts provide `extra-<module>` for each module of
    /// the features on, a part a host reports (`nsh_engine::HOST_PARTS`).
    #[test]
    fn each_module_is_a_part() {
        let modules: &[(&str, Part)] = &[
            #[cfg(feature = "camera")]
            ("extra-camera", super::parts::camera),
            #[cfg(feature = "location")]
            ("extra-location", super::parts::location),
            #[cfg(feature = "photos")]
            ("extra-photos", super::parts::photos),
            #[cfg(feature = "push")]
            ("extra-push", super::parts::push),
            #[cfg(feature = "share")]
            ("extra-share", super::parts::share),
            #[cfg(feature = "speech")]
            ("extra-speech", super::parts::speech),
        ];
        let mut whole: Vec<&str> = super::registry().provided().to_vec();
        whole.sort();
        let mut expected: Vec<&str> = modules.iter().map(|(part, _)| *part).collect();
        expected.sort();
        assert_eq!(whole, expected);
        for (part, register) in modules {
            assert!(nsh_engine::HOST_PARTS.contains(part), "{part}");
            let mut set = Registry::ui_set("nsh-extra");
            register(&mut set);
            assert_eq!(set.provided(), [*part]);
        }
    }
}
