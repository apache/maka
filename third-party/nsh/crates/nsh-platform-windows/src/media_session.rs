//! System Media Transport Controls (`Command::MediaSession`, `nsh`'s
//! `MediaSession`): `Windows.Media.SystemMediaTransportControls` bound to the
//! surface's top-level `HWND` through `ISystemMediaTransportControlsInterop`.

use std::cell::RefCell;

use nsh_core::{
    EventKind, ROOT_ID,
    media_session::{
        MediaMetadata, MediaSessionAction, MediaSessionActions, MediaSessionCommand,
        MediaSessionPlaybackState,
    },
};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    },
    Win32::{
        Foundation::HWND,
        System::WinRT::ISystemMediaTransportControlsInterop,
        UI::WindowsAndMessaging::{GA_ROOT, GetAncestor},
    },
    core::{HSTRING, Ref, Result},
};

use crate::surface::Surface;

/// One surface's System Media Transport Controls connection.
#[derive(Default)]
pub(crate) struct Session(RefCell<State>);

#[derive(Default)]
struct State {
    metadata: Option<MediaMetadata>,
    playback: MediaSessionPlaybackState,
    actions: MediaSessionActions,
    controls: Option<Attached>,
}

struct Attached {
    hwnd: HWND,
    smtc: SystemMediaTransportControls,
    token: i64,
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = self.smtc.RemoveButtonPressed(self.token);
        reset_controls(&self.smtc);
    }
}

fn reset_controls(smtc: &SystemMediaTransportControls) {
    if let Ok(updater) = smtc.DisplayUpdater() {
        let _ = updater.ClearAll();
        let _ = updater.Update();
    }
    let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
    let _ = smtc.SetIsPlayEnabled(false);
    let _ = smtc.SetIsPauseEnabled(false);
    let _ = smtc.SetIsStopEnabled(false);
    let _ = smtc.SetIsEnabled(false);
}

impl Session {
    /// Clears the surface's media session when an app stops or is replaced.
    pub(crate) fn clear(&self) {
        let mut state = self.0.borrow_mut();
        state.metadata = None;
        state.playback = MediaSessionPlaybackState::None;
        state.actions = MediaSessionActions::default();
        state.controls = None;
    }
}

/// Applies `command` to `surface`'s System Media Transport Controls.
pub(crate) fn command(surface: &Surface, command: &MediaSessionCommand) {
    let mut state = surface.media_session.0.borrow_mut();
    match command {
        MediaSessionCommand::SetMetadata(metadata) => {
            state.metadata = metadata.clone();
        }
        MediaSessionCommand::SetPlaybackState(playback) => {
            state.playback = *playback;
        }
        MediaSessionCommand::SetActions(actions) => {
            state.actions = *actions;
        }
        _ => return,
    }
    if let Err(error) = sync(surface, &mut state) {
        log::warn!("mediaSession: {error}");
    }
}

fn top_window(surface: &Surface) -> Option<HWND> {
    let hwnd = surface.hwnd();
    if hwnd.is_invalid() {
        return None;
    }
    // SAFETY: plain call on a live window handle; `GetAncestor` returns null
    // when `hwnd` is invalid.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    Some(if root.is_invalid() { hwnd } else { root })
}

fn map_button(button: SystemMediaTransportControlsButton) -> Option<MediaSessionAction> {
    if button == SystemMediaTransportControlsButton::Play {
        Some(MediaSessionAction::Play)
    } else if button == SystemMediaTransportControlsButton::Pause {
        Some(MediaSessionAction::Pause)
    } else if button == SystemMediaTransportControlsButton::Stop {
        Some(MediaSessionAction::Stop)
    } else {
        None
    }
}

fn map_status(playback: MediaSessionPlaybackState, has_metadata: bool) -> MediaPlaybackStatus {
    match playback {
        MediaSessionPlaybackState::Playing => MediaPlaybackStatus::Playing,
        MediaSessionPlaybackState::Paused => MediaPlaybackStatus::Paused,
        MediaSessionPlaybackState::None if has_metadata => MediaPlaybackStatus::Stopped,
        MediaSessionPlaybackState::None => MediaPlaybackStatus::Closed,
        _ => MediaPlaybackStatus::Closed,
    }
}

fn attach(surface: &Surface, hwnd: HWND) -> Result<Attached> {
    let interop = windows::core::factory::<
        SystemMediaTransportControls,
        ISystemMediaTransportControlsInterop,
    >()?;
    // SAFETY: `hwnd` is a live top-level window of this process.
    let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }?;
    let ui = surface.ui_thread();
    let key = surface.key();
    let handler = TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(
        move |_sender: Ref<SystemMediaTransportControls>,
              args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let Some(action) = map_button(args.Button()?) else {
                return Ok(());
            };
            let deliver = move || {
                if let Some(surface) = Surface::by_key(key) {
                    surface.event(ROOT_ID, EventKind::MediaSession, action.payload());
                }
            };
            if ui.is_current() {
                deliver();
            } else {
                ui.invoke(deliver);
            }
            Ok(())
        },
    );
    let token = smtc.ButtonPressed(&handler)?;
    Ok(Attached { hwnd, smtc, token })
}

fn sync(surface: &Surface, state: &mut State) -> Result<()> {
    let active = state.metadata.is_some()
        || state.playback != MediaSessionPlaybackState::None
        || state.actions.any();
    if !active {
        state.controls = None;
        return Ok(());
    }
    let Some(hwnd) = top_window(surface) else {
        return Ok(());
    };
    if state.controls.as_ref().is_none_or(|c| c.hwnd != hwnd) {
        state.controls = Some(attach(surface, hwnd)?);
    }
    let smtc = &state.controls.as_ref().expect("attached").smtc;
    smtc.SetIsEnabled(true)?;
    smtc.SetIsPlayEnabled(state.actions.play)?;
    smtc.SetIsPauseEnabled(state.actions.pause)?;
    smtc.SetIsStopEnabled(state.actions.stop)?;
    smtc.SetPlaybackStatus(map_status(state.playback, state.metadata.is_some()))?;

    let updater = smtc.DisplayUpdater()?;
    match &state.metadata {
        Some(metadata) => {
            updater.SetType(MediaPlaybackType::Music)?;
            let music = updater.MusicProperties()?;
            music.SetTitle(&HSTRING::from(&metadata.title))?;
            music.SetArtist(&HSTRING::from(metadata.artist.as_deref().unwrap_or("")))?;
            music.SetAlbumTitle(&HSTRING::from(metadata.album.as_deref().unwrap_or("")))?;
            updater.Update()?;
        }
        None => {
            updater.ClearAll()?;
            updater.Update()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

    use super::*;
    use crate::app::{AppOptions, AppView};

    #[test]
    fn maps_transport_buttons_and_playback_statuses() {
        assert_eq!(
            map_button(SystemMediaTransportControlsButton::Play),
            Some(MediaSessionAction::Play)
        );
        assert_eq!(
            map_button(SystemMediaTransportControlsButton::Pause),
            Some(MediaSessionAction::Pause)
        );
        assert_eq!(
            map_button(SystemMediaTransportControlsButton::Stop),
            Some(MediaSessionAction::Stop)
        );
        assert_eq!(map_button(SystemMediaTransportControlsButton::Next), None);

        assert_eq!(
            map_status(MediaSessionPlaybackState::Playing, false),
            MediaPlaybackStatus::Playing
        );
        assert_eq!(
            map_status(MediaSessionPlaybackState::Paused, true),
            MediaPlaybackStatus::Paused
        );
        assert_eq!(
            map_status(MediaSessionPlaybackState::None, true),
            MediaPlaybackStatus::Stopped
        );
        assert_eq!(
            map_status(MediaSessionPlaybackState::None, false),
            MediaPlaybackStatus::Closed
        );
    }

    #[test]
    fn smtc_updates_metadata_playback_and_actions_on_a_window_and_resets_on_clear() {
        let view = AppView::new(
            None,
            AppOptions {
                size: (240, 160),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = view.surface();
        assert!(!surface.environment.get().media_session);

        // Headless Windows Server runners may omit the SMTC media broker.
        let probe = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()
        .and_then(|interop| {
            // SAFETY: the test's own live top-level window.
            unsafe { interop.GetForWindow::<SystemMediaTransportControls>(view.hwnd()) }
        });
        if let Err(error) = probe {
            log::info!("skipping window-bound SMTC test (service unavailable): {error}");
            // SAFETY: the test's own window.
            let _ = unsafe { DestroyWindow(view.hwnd()) };
            return;
        }

        command(
            surface,
            &MediaSessionCommand::SetMetadata(Some(
                MediaMetadata::new("Nightfall")
                    .artist("Signal")
                    .album("Horizons"),
            )),
        );
        command(
            surface,
            &MediaSessionCommand::SetPlaybackState(MediaSessionPlaybackState::Playing),
        );
        command(
            surface,
            &MediaSessionCommand::SetActions(MediaSessionActions::new(true, true, false)),
        );

        {
            let state = surface.media_session.0.borrow();
            let smtc = &state.controls.as_ref().expect("SMTC attached").smtc;
            assert!(smtc.IsEnabled().unwrap());
            assert!(smtc.IsPlayEnabled().unwrap());
            assert!(smtc.IsPauseEnabled().unwrap());
            assert!(!smtc.IsStopEnabled().unwrap());
            assert_eq!(smtc.PlaybackStatus().unwrap(), MediaPlaybackStatus::Playing);
            let music = smtc.DisplayUpdater().unwrap().MusicProperties().unwrap();
            assert_eq!(music.Title().unwrap(), "Nightfall");
            assert_eq!(music.Artist().unwrap(), "Signal");
            assert_eq!(music.AlbumTitle().unwrap(), "Horizons");
        }

        // Clearing everything detaches and disables SMTC.
        command(surface, &MediaSessionCommand::SetMetadata(None));
        command(
            surface,
            &MediaSessionCommand::SetPlaybackState(MediaSessionPlaybackState::None),
        );
        command(
            surface,
            &MediaSessionCommand::SetActions(MediaSessionActions::default()),
        );
        assert!(surface.media_session.0.borrow().controls.is_none());

        let interop = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()
        .unwrap();
        // SAFETY: the test's own live top-level window.
        let smtc: SystemMediaTransportControls =
            unsafe { interop.GetForWindow(view.hwnd()) }.unwrap();
        assert!(!smtc.IsEnabled().unwrap());

        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(view.hwnd()) };
    }
}
