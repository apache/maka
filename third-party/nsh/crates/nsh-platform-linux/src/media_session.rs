//! MPRIS v2.2 system media controls on Linux (`Command::MediaSession`, `nsh`'s
//! `MediaSession`): exports `/org/mpris/MediaPlayer2` (`org.mpris.MediaPlayer2`
//! and `org.mpris.MediaPlayer2.Player`) on the session D-Bus through GIO, with
//! no extra crate dependencies.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use gtk4::{self as gtk, gio, glib, prelude::*};
use nsh_core::{
    EventKind, ROOT_ID,
    media_session::{
        MediaMetadata, MediaSessionAction, MediaSessionActions, MediaSessionCommand,
        MediaSessionPlaybackState,
    },
};
use nsh_engine::EngineControl;

use crate::surface::Surface;

const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
const CURRENT_TRACK: &str = "/org/mpris/MediaPlayer2/Track/current";

const XML: &str = r#"<node>
  <interface name="org.mpris.MediaPlayer2">
    <method name="Raise"/>
    <method name="Quit"/>
    <property name="CanQuit" type="b" access="read"/>
    <property name="CanRaise" type="b" access="read"/>
    <property name="HasTrackList" type="b" access="read"/>
    <property name="Identity" type="s" access="read"/>
    <property name="DesktopEntry" type="s" access="read"/>
    <property name="SupportedUriSchemes" type="as" access="read"/>
    <property name="SupportedMimeTypes" type="as" access="read"/>
  </interface>
  <interface name="org.mpris.MediaPlayer2.Player">
    <method name="Next"/>
    <method name="Previous"/>
    <method name="Pause"/>
    <method name="PlayPause"/>
    <method name="Stop"/>
    <method name="Play"/>
    <method name="Seek"><arg name="Offset" type="x" direction="in"/></method>
    <method name="SetPosition">
      <arg name="TrackId" type="o" direction="in"/>
      <arg name="Position" type="x" direction="in"/>
    </method>
    <method name="OpenUri"><arg name="Uri" type="s" direction="in"/></method>
    <signal name="Seeked"><arg name="Position" type="x"/></signal>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="Rate" type="d" access="readwrite"/>
    <property name="Metadata" type="a{sv}" access="read"/>
    <property name="Volume" type="d" access="readwrite"/>
    <property name="Position" type="x" access="read"/>
    <property name="MinimumRate" type="d" access="read"/>
    <property name="MaximumRate" type="d" access="read"/>
    <property name="CanGoNext" type="b" access="read"/>
    <property name="CanGoPrevious" type="b" access="read"/>
    <property name="CanPlay" type="b" access="read"/>
    <property name="CanPause" type="b" access="read"/>
    <property name="CanSeek" type="b" access="read"/>
    <property name="CanControl" type="b" access="read"/>
  </interface>
</node>"#;

struct Published {
    bus: gio::DBusConnection,
    registrations: Vec<gio::RegistrationId>,
    owner: gio::OwnerId,
}

#[derive(Default)]
struct State {
    surface: Option<Weak<Surface>>,
    control: Option<EngineControl>,
    metadata: Option<MediaMetadata>,
    playback: MediaSessionPlaybackState,
    actions: MediaSessionActions,
    published: Option<Published>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Applies `command` for `surface` and `control`. On the main thread.
pub(crate) fn command(
    control: &EngineControl,
    surface: &Rc<Surface>,
    command: &MediaSessionCommand,
) {
    let mut changed: HashMap<&'static str, glib::Variant> = HashMap::new();
    let active = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let another_owner = s
            .surface
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|cur| !Rc::ptr_eq(&cur, surface));
        let is_clearing = matches!(
            command,
            MediaSessionCommand::SetMetadata(None)
                | MediaSessionCommand::SetPlaybackState(MediaSessionPlaybackState::None)
        ) || matches!(command, MediaSessionCommand::SetActions(a) if !a.any());
        if another_owner && is_clearing {
            // A non-owning surface clearing its session leaves the active
            // surface's MPRIS publication intact.
            return s.metadata.is_some()
                || s.playback != MediaSessionPlaybackState::None
                || s.actions.any();
        }
        if another_owner {
            s.metadata = None;
            s.playback = MediaSessionPlaybackState::None;
            s.actions = MediaSessionActions::default();
            changed.insert("Metadata", metadata_variant(None));
            changed.insert(
                "PlaybackStatus",
                playback_status(MediaSessionPlaybackState::None).to_variant(),
            );
            changed.insert("CanPlay", false.to_variant());
            changed.insert("CanPause", false.to_variant());
        }
        s.surface = Some(Rc::downgrade(surface));
        s.control = Some(control.clone());
        match command {
            MediaSessionCommand::SetMetadata(metadata) => {
                s.metadata = metadata.clone();
                changed.insert("Metadata", metadata_variant(s.metadata.as_ref()));
            }
            MediaSessionCommand::SetPlaybackState(playback) => {
                s.playback = *playback;
                changed.insert("PlaybackStatus", playback_status(s.playback).to_variant());
            }
            MediaSessionCommand::SetActions(actions) => {
                s.actions = *actions;
                changed.insert("CanPlay", s.actions.play.to_variant());
                changed.insert("CanPause", s.actions.pause.to_variant());
            }
            _ => {}
        }
        s.metadata.is_some() || s.playback != MediaSessionPlaybackState::None || s.actions.any()
    });

    if !active {
        unpublish();
        return;
    }

    let already_published = STATE.with(|s| s.borrow().published.is_some());
    if !already_published {
        let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            Ok(bus) => bus,
            Err(error) => {
                log::warn!("nsh: no session bus for MPRIS media session: {error}");
                return;
            }
        };
        let (app_id, _) = crate::notifications::app();
        if let Some(published) = publish(&bus, &app_id) {
            STATE.with(|s| s.borrow_mut().published = Some(published));
        }
    } else if !changed.is_empty() {
        let bus = STATE.with(|s| s.borrow().published.as_ref().map(|p| p.bus.clone()));
        if let Some(bus) = bus {
            let args = properties_changed_args(changed);
            let _ = bus.emit_signal(
                None,
                MPRIS_PATH,
                PROPERTIES_INTERFACE,
                "PropertiesChanged",
                Some(&args),
            );
        }
    }
}

/// Releases the MPRIS session if `surface` owns it.
pub(crate) fn clear(surface: &Surface) {
    let owns = STATE
        .try_with(|s| {
            s.borrow()
                .surface
                .as_ref()
                .is_some_and(|w| ptr_eq(w, surface))
        })
        .unwrap_or(false);
    if owns {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.surface = None;
            s.control = None;
            s.metadata = None;
            s.playback = MediaSessionPlaybackState::None;
            s.actions = MediaSessionActions::default();
        });
        unpublish();
    }
}

fn ptr_eq(weak: &Weak<Surface>, surface: &Surface) -> bool {
    std::ptr::eq(weak.as_ptr(), surface)
}

fn unpublish() {
    let published = STATE.with(|s| s.borrow_mut().published.take());
    if let Some(published) = published {
        for id in published.registrations {
            let _ = published.bus.unregister_object(id);
        }
        gio::bus_unown_name(published.owner);
    }
}

fn publish(bus: &gio::DBusConnection, app_id: &str) -> Option<Published> {
    let info = gio::DBusNodeInfo::for_xml(XML).ok()?;
    let mut registrations = Vec::new();
    for interface_name in [ROOT_INTERFACE, PLAYER_INTERFACE] {
        let interface = info.lookup_interface(interface_name)?;
        let registration = bus
            .register_object(MPRIS_PATH, &interface)
            .method_call(|_, _, _, interface, method, _params, invocation| {
                match interface {
                    Some(ROOT_INTERFACE) => root_call(method),
                    Some(PLAYER_INTERFACE) => player_call(method),
                    _ => {}
                }
                invocation.return_value(None);
            })
            // GIO validates `interface` and `property` against `XML` before
            // invoking `get_property`.
            .property(|_, _, _, interface, property| match interface {
                ROOT_INTERFACE => root_property(property),
                PLAYER_INTERFACE => player_property(property),
                _ => "".to_variant(),
            })
            .set_property(|_, _, _, _, _, _| true)
            .build();
        match registration {
            Ok(id) => registrations.push(id),
            Err(error) => {
                log::warn!("nsh: cannot publish MPRIS object: {error}");
                for id in registrations {
                    let _ = bus.unregister_object(id);
                }
                return None;
            }
        }
    }
    let name = bus_name(app_id, std::process::id());
    let owner = gio::bus_own_name_on_connection(
        bus,
        &name,
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, lost| log::debug!("nsh: could not own MPRIS bus name {lost}"),
    );
    Some(Published {
        bus: bus.clone(),
        registrations,
        owner,
    })
}

fn root_call(method: &str) {
    if method == "Raise" {
        let surface = STATE.with(|s| s.borrow().surface.as_ref().and_then(Weak::upgrade));
        if let Some(surface) = surface {
            if surface.standalone.get() {
                crate::window::reopen(&surface);
            } else if let Some(window) = surface.root.root().and_downcast::<gtk::Window>() {
                window.present();
            }
        }
    }
}

fn player_call(method: &str) {
    let dispatch = STATE.with(|s| {
        let s = s.borrow();
        let control = s.control.clone()?;
        let action = match method {
            "Play" if s.actions.play => MediaSessionAction::Play,
            "Pause" if s.actions.pause => MediaSessionAction::Pause,
            "Stop" if s.actions.stop => MediaSessionAction::Stop,
            "PlayPause" => s.actions.toggle(s.playback)?,
            _ => return None,
        };
        Some((control, action))
    });
    if let Some((control, action)) = dispatch {
        control.dispatch_event(ROOT_ID, EventKind::MediaSession, action.payload());
    }
}

fn root_property(property: &str) -> glib::Variant {
    let (app_id, app_name) = crate::notifications::app();
    match property {
        "CanQuit" => false.to_variant(),
        "CanRaise" => true.to_variant(),
        "HasTrackList" => false.to_variant(),
        "Identity" => {
            if !app_name.is_empty() {
                app_name.to_variant()
            } else if !app_id.is_empty() {
                app_id.to_variant()
            } else {
                "nsh".to_variant()
            }
        }
        "DesktopEntry" => app_id
            .strip_suffix(".desktop")
            .unwrap_or(&app_id)
            .to_variant(),
        "SupportedUriSchemes" | "SupportedMimeTypes" => Vec::<String>::new().to_variant(),
        _ => "".to_variant(),
    }
}

fn player_property(property: &str) -> glib::Variant {
    STATE.with(|s| {
        let s = s.borrow();
        match property {
            "PlaybackStatus" => playback_status(s.playback).to_variant(),
            "Rate" | "MinimumRate" | "MaximumRate" | "Volume" => 1.0f64.to_variant(),
            "Metadata" => metadata_variant(s.metadata.as_ref()),
            "Position" => 0i64.to_variant(),
            "CanGoNext" | "CanGoPrevious" | "CanSeek" => false.to_variant(),
            "CanPlay" => s.actions.play.to_variant(),
            "CanPause" => s.actions.pause.to_variant(),
            "CanControl" => true.to_variant(),
            _ => "".to_variant(),
        }
    })
}

const fn playback_status(playback: MediaSessionPlaybackState) -> &'static str {
    match playback {
        MediaSessionPlaybackState::Playing => "Playing",
        MediaSessionPlaybackState::Paused => "Paused",
        MediaSessionPlaybackState::None => "Stopped",
        _ => "Stopped",
    }
}

fn metadata_variant(metadata: Option<&MediaMetadata>) -> glib::Variant {
    let mut map: HashMap<&'static str, glib::Variant> = HashMap::with_capacity(4);
    let track_path = if metadata.is_some() {
        CURRENT_TRACK
    } else {
        NO_TRACK
    };
    let track_id = glib::variant::ObjectPath::try_from(track_path).expect("valid MPRIS track path");
    map.insert("mpris:trackid", track_id.to_variant());
    if let Some(meta) = metadata {
        map.insert("xesam:title", meta.title.as_str().to_variant());
        if let Some(artist) = &meta.artist {
            // MPRIS v2.2 specifies `xesam:artist` as `as` (array of strings).
            map.insert("xesam:artist", vec![artist.as_str()].to_variant());
        }
        if let Some(album) = &meta.album {
            map.insert("xesam:album", album.as_str().to_variant());
        }
    }
    map.to_variant()
}

fn properties_changed_args(changed: HashMap<&'static str, glib::Variant>) -> glib::Variant {
    (PLAYER_INTERFACE, changed, Vec::<String>::new()).to_variant()
}

/// Builds a valid D-Bus well-known MPRIS bus name
/// (`org.mpris.MediaPlayer2.<player>.instance<pid>`).
fn bus_name(app_id: &str, pid: u32) -> String {
    let raw = app_id
        .rsplit('.')
        .find(|part| !part.is_empty())
        .unwrap_or("nsh");
    let mut player = String::with_capacity(raw.len() + 1);
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            if player.is_empty() && (ch.is_ascii_digit() || ch == '-') {
                player.push('_');
            }
            player.push(ch);
        } else {
            player.push('_');
        }
    }
    if player.is_empty() {
        player.push_str("nsh");
    }
    format!("org.mpris.MediaPlayer2.{player}.instance{pid}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introspection_xml_parses_both_mpris_interfaces() {
        let info = gio::DBusNodeInfo::for_xml(XML).expect("valid MPRIS XML");
        assert!(info.lookup_interface(ROOT_INTERFACE).is_some());
        assert!(info.lookup_interface(PLAYER_INTERFACE).is_some());
    }

    #[test]
    fn metadata_follows_mpris_variant_types() {
        let empty = metadata_variant(None);
        assert_eq!(empty.type_().as_str(), "a{sv}");
        let empty_map = empty
            .get::<HashMap<String, glib::Variant>>()
            .expect("empty metadata dict");
        assert_eq!(empty_map["mpris:trackid"].type_().as_str(), "o");
        assert_eq!(empty_map["mpris:trackid"].str(), Some(NO_TRACK));

        let meta = MediaMetadata::new("Solstice")
            .artist("North")
            .album("Polar");
        let variant = metadata_variant(Some(&meta));
        assert_eq!(variant.type_().as_str(), "a{sv}");
        let map = variant
            .get::<HashMap<String, glib::Variant>>()
            .expect("metadata dict");
        assert_eq!(map["mpris:trackid"].str(), Some(CURRENT_TRACK));
        assert_eq!(
            map["xesam:title"].get::<String>().as_deref(),
            Some("Solstice")
        );
        assert_eq!(map["xesam:artist"].type_().as_str(), "as");
        assert_eq!(
            map["xesam:artist"].get::<Vec<String>>(),
            Some(vec!["North".to_owned()])
        );
        assert_eq!(map["xesam:album"].get::<String>().as_deref(), Some("Polar"));
    }

    #[test]
    fn properties_changed_signal_matches_dbus_signature() {
        let mut changed = HashMap::new();
        changed.insert("PlaybackStatus", "Playing".to_variant());
        changed.insert("CanPlay", true.to_variant());
        let args = properties_changed_args(changed);
        assert_eq!(args.type_().as_str(), "(sa{sv}as)");
        assert_eq!(
            args.child_value(0).get::<String>().as_deref(),
            Some(PLAYER_INTERFACE)
        );
    }

    #[test]
    fn bus_names_sanitize_arbitrary_app_ids() {
        assert_eq!(
            bus_name("com.longbridge.gallery", 42),
            "org.mpris.MediaPlayer2.gallery.instance42"
        );
        assert_eq!(
            bus_name("com.example.9lives", 7),
            "org.mpris.MediaPlayer2._9lives.instance7"
        );
        assert_eq!(bus_name("", 1), "org.mpris.MediaPlayer2.nsh.instance1");
    }

    #[test]
    fn play_pause_and_status_mapping() {
        assert_eq!(
            playback_status(MediaSessionPlaybackState::Playing),
            "Playing"
        );
        assert_eq!(playback_status(MediaSessionPlaybackState::Paused), "Paused");
        assert_eq!(playback_status(MediaSessionPlaybackState::None), "Stopped");

        let both = MediaSessionActions::new(true, true, false);
        assert_eq!(
            both.toggle(MediaSessionPlaybackState::Playing),
            Some(MediaSessionAction::Pause)
        );
        assert_eq!(
            both.toggle(MediaSessionPlaybackState::Paused),
            Some(MediaSessionAction::Play)
        );
    }
}
