//! System media controls (`nsh`'s `MediaSession`): Now Playing / Control
//! Center and `MPRemoteCommandCenter` on iOS and macOS, `MediaSession` and a
//! `MediaStyle` notification on Android, SMTC on Windows, MPRIS over D-Bus on
//! Linux, and `navigator.mediaSession` on the web.
//!
//! The core sends [`Command::MediaSession`](crate::Command::MediaSession) on
//! [`ROOT_ID`](crate::ROOT_ID) where
//! [`Environment::media_session`](crate::platform::Environment::media_session)
//! holds and [`Access::allows_media_session`](crate::access::Access::allows_media_session)
//! grants it; the platform reports transport presses back as the root's
//! [`EventKind::MediaSession`](crate::EventKind::MediaSession).

use std::sync::{Arc, Mutex};

use crate::{
    EventPayload, PayloadValue,
    element::{JsObject, PropEnum},
};

/// The payload key of [`EventKind::MediaSession`](crate::EventKind::MediaSession):
/// the [`MediaSessionAction::as_str`] name of the control pressed.
pub const ACTION: &str = "action";

/// What the app plays (`nsh`'s `MediaSession.metadata`,
/// [`set_media_metadata`](crate::prelude::set_media_metadata)).
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
#[prop(exact)]
#[non_exhaustive]
pub struct MediaMetadata {
    /// Its title.
    pub title: String,
    /// Its artist.
    #[prop(skip_none)]
    pub artist: Option<String>,
    /// Its album.
    #[prop(skip_none)]
    pub album: Option<String>,
}

impl MediaMetadata {
    /// Track metadata with `title` and no artist or album.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            artist: None,
            album: None,
        }
    }

    /// Sets the track's artist.
    pub fn artist(mut self, artist: impl Into<String>) -> Self {
        self.artist = Some(artist.into());
        self
    }

    /// Sets the track's album.
    pub fn album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(album.into());
        self
    }
}

/// How the app's playback stands (`nsh`'s `MediaSession.playbackState`,
/// [`set_media_playback_state`](crate::prelude::set_media_playback_state)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
#[non_exhaustive]
pub enum MediaSessionPlaybackState {
    /// Nothing plays or is paused.
    #[default]
    None,
    /// Media is playing.
    Playing,
    /// Media is paused.
    Paused,
}

impl MediaSessionPlaybackState {
    /// Its JS name (`"none"`, `"playing"`, `"paused"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Playing => "playing",
            Self::Paused => "paused",
        }
    }

    /// Parses a [`Self::as_str`] name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "playing" => Self::Playing,
            "paused" => Self::Paused,
            _ => return None,
        })
    }
}

/// A transport control the user pressed in the system's media controls
/// (`nsh`'s `MediaSession.setActionHandler`,
/// [`set_media_action_handler`](crate::prelude::set_media_action_handler)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
#[non_exhaustive]
pub enum MediaSessionAction {
    /// Start or resume playback.
    #[default]
    Play,
    /// Pause playback.
    Pause,
    /// Stop playback.
    Stop,
}

impl MediaSessionAction {
    /// Every supported transport action, in index order.
    pub const ALL: [Self; 3] = [Self::Play, Self::Pause, Self::Stop];

    /// Its JS and protocol name (`"play"`, `"pause"`, `"stop"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Stop => "stop",
        }
    }

    /// Parses a [`Self::as_str`] name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "play" => Self::Play,
            "pause" => Self::Pause,
            "stop" => Self::Stop,
            _ => return None,
        })
    }

    /// Slot index in `[0..3)`.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Play => 0,
            Self::Pause => 1,
            Self::Stop => 2,
        }
    }

    /// The [`EventKind::MediaSession`](crate::EventKind::MediaSession) payload
    /// reporting this action.
    pub fn payload(self) -> EventPayload {
        EventPayload::Map(vec![(ACTION, PayloadValue::Str(self.as_str().to_owned()))])
    }

    /// Reads the action from an [`EventKind::MediaSession`](crate::EventKind::MediaSession)
    /// payload.
    pub fn from_payload(payload: &EventPayload) -> Option<Self> {
        let EventPayload::Map(entries) = payload else {
            return None;
        };
        entries.iter().find_map(|(k, v)| match v {
            PayloadValue::Str(name) if *k == ACTION => Self::from_name(name),
            _ => None,
        })
    }
}

/// Which transport actions the app handles ([`MediaSessionCommand::SetActions`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MediaSessionActions {
    /// [`MediaSessionAction::Play`] has a handler.
    pub play: bool,
    /// [`MediaSessionAction::Pause`] has a handler.
    pub pause: bool,
    /// [`MediaSessionAction::Stop`] has a handler.
    pub stop: bool,
}

impl MediaSessionActions {
    /// Creates an enabled-actions mask for `play`, `pause` and `stop`.
    pub const fn new(play: bool, pause: bool, stop: bool) -> Self {
        Self { play, pause, stop }
    }

    /// Whether at least one transport action has a handler.
    pub const fn any(self) -> bool {
        self.play || self.pause || self.stop
    }

    /// Whether `action` has a handler.
    pub const fn get(self, action: MediaSessionAction) -> bool {
        match action {
            MediaSessionAction::Play => self.play,
            MediaSessionAction::Pause => self.pause,
            MediaSessionAction::Stop => self.stop,
        }
    }

    /// Marks `action` as handled (`true`) or cleared (`false`).
    pub fn set(&mut self, action: MediaSessionAction, enabled: bool) {
        match action {
            MediaSessionAction::Play => self.play = enabled,
            MediaSessionAction::Pause => self.pause = enabled,
            MediaSessionAction::Stop => self.stop = enabled,
        }
    }

    /// Chooses the [`MediaSessionAction`] for a combined play/pause transport
    /// key (headset single-press, Apple `togglePlayPauseCommand`, MPRIS
    /// `PlayPause`).
    pub const fn toggle(self, playback: MediaSessionPlaybackState) -> Option<MediaSessionAction> {
        if matches!(playback, MediaSessionPlaybackState::Playing) && self.pause {
            Some(MediaSessionAction::Pause)
        } else if self.play {
            Some(MediaSessionAction::Play)
        } else if self.pause {
            Some(MediaSessionAction::Pause)
        } else {
            None
        }
    }
}

/// What the core asks the platform's media session to show or listen to
/// ([`crate::Command::MediaSession`], on [`crate::ROOT_ID`]).
///
/// Sent only where [`Environment::media_session`](crate::platform::Environment::media_session)
/// holds and [`Access::allows_media_session`](crate::access::Access::allows_media_session)
/// grants it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaSessionCommand {
    /// Sets or clears (`None`) the track metadata.
    SetMetadata(Option<MediaMetadata>),
    /// Sets the playback state.
    SetPlaybackState(MediaSessionPlaybackState),
    /// Updates which transport actions have handlers.
    SetActions(MediaSessionActions),
}

impl Default for MediaSessionCommand {
    fn default() -> Self {
        Self::SetPlaybackState(MediaSessionPlaybackState::None)
    }
}

/// The engine's shared media session snapshot, read synchronously by
/// `MediaSession.metadata` / `MediaSession.playbackState` in JS and
/// [`media_metadata`](crate::prelude::media_metadata) /
/// [`media_playback_state`](crate::prelude::media_playback_state) in Rust.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct MediaSessionCell(Arc<Mutex<(Option<MediaMetadata>, MediaSessionPlaybackState)>>);

impl MediaSessionCell {
    pub(crate) fn metadata(&self) -> Option<MediaMetadata> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    pub(crate) fn set_metadata(&self, metadata: Option<MediaMetadata>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0 = metadata;
    }

    pub(crate) fn playback_state(&self) -> MediaSessionPlaybackState {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    pub(crate) fn set_playback_state(&self, state: MediaSessionPlaybackState) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1 = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_builders_and_defaults() {
        let empty = MediaMetadata::default();
        assert_eq!(empty.title, "");
        assert_eq!(empty.artist, None);
        assert_eq!(empty.album, None);

        let track = MediaMetadata::new("Midnight Drive")
            .artist("Aurora")
            .album("Skylines");
        assert_eq!(track.title, "Midnight Drive");
        assert_eq!(track.artist.as_deref(), Some("Aurora"));
        assert_eq!(track.album.as_deref(), Some("Skylines"));
    }

    #[test]
    fn playback_states_and_actions_round_trip() {
        for state in [
            MediaSessionPlaybackState::None,
            MediaSessionPlaybackState::Playing,
            MediaSessionPlaybackState::Paused,
        ] {
            assert_eq!(
                MediaSessionPlaybackState::from_name(state.as_str()),
                Some(state)
            );
        }
        assert_eq!(MediaSessionPlaybackState::from_name("stopped"), None);

        let mut mask = MediaSessionActions::default();
        assert!(!mask.any());
        for action in MediaSessionAction::ALL {
            assert_eq!(MediaSessionAction::from_name(action.as_str()), Some(action));
            assert_eq!(
                MediaSessionAction::from_payload(&action.payload()),
                Some(action)
            );
            mask.set(action, true);
            assert!(mask.get(action));
            assert!(mask.any());
        }
        assert_eq!(MediaSessionAction::from_name("seekto"), None);
        assert_eq!(MediaSessionAction::from_payload(&EventPayload::None), None);

        let both = MediaSessionActions::new(true, true, false);
        assert_eq!(
            both.toggle(MediaSessionPlaybackState::Playing),
            Some(MediaSessionAction::Pause)
        );
        assert_eq!(
            both.toggle(MediaSessionPlaybackState::Paused),
            Some(MediaSessionAction::Play)
        );
        assert_eq!(
            both.toggle(MediaSessionPlaybackState::None),
            Some(MediaSessionAction::Play)
        );
        assert_eq!(
            MediaSessionActions::new(true, false, false).toggle(MediaSessionPlaybackState::Playing),
            Some(MediaSessionAction::Play)
        );
        assert_eq!(
            MediaSessionActions::new(false, true, false).toggle(MediaSessionPlaybackState::Paused),
            Some(MediaSessionAction::Pause)
        );
        assert_eq!(
            MediaSessionActions::new(false, false, true).toggle(MediaSessionPlaybackState::Playing),
            None
        );
    }
}
