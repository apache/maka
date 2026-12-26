//! An `AudioPlayer`'s `data:` URI or blob's bytes: the platforms' players
//! open neither, so the bytes go to a temporary file ([`super::temp_media`])
//! and the platform gets that file's path. An [`crate::audio::AudioBackend`]
//! gets the source as written.
//!
//! The platform hears of the player only once its file is there.

use rustc_hash::FxHashMap;

use super::{
    Core,
    temp_media::{Bytes, TempFile, WriteError, Written, is_data_uri},
};
use crate::{
    audio::{AudioCommand, AudioError, AudioEvent, AudioSink, PlayerSettings},
    element::task::Action,
    image::ImageData,
};

/// By player id, which a process never reuses.
#[derive(Default)]
pub(super) struct Players(FxHashMap<u32, Player>);

struct Player {
    /// `None` once they are in the file.
    bytes: Option<Bytes>,
    settings: PlayerSettings,
    /// What the platform gets after the `Open`.
    queued: Vec<AudioCommand>,
    sink: AudioSink,
    state: State,
}

enum State {
    /// Nothing asked to load, or the last write failed.
    Idle,
    Writing,
    Ready {
        _file: TempFile,
    },
}

/// A player's file written off the engine thread, or why not.
pub(crate) struct AudioWritten {
    id: u32,
    result: Written,
}

impl<M: crate::TextEngine> Core<M> {
    /// Takes over the `Open` of a player that needs a file (`true`).
    pub(super) fn open_from_file(
        &mut self,
        command: &AudioCommand,
        blob: Option<(String, ImageData)>,
        sink: &AudioSink,
    ) -> bool {
        let AudioCommand::Open { id, src, settings } = command else {
            return false;
        };
        if self.audio.is_some() {
            return false;
        }
        let bytes = match blob {
            Some((mime, data)) => Bytes::Blob { data, mime },
            None if is_data_uri(src) => Bytes::Data(src.as_str().into()),
            None => return false,
        };
        let player = Player {
            bytes: Some(bytes),
            settings: *settings,
            queued: Vec::new(),
            sink: sink.clone(),
            state: State::Idle,
        };
        self.audio_players.0.insert(*id, player);
        true
    }

    /// Keeps a command of a player whose file is not there yet (`true`). The
    /// first `Preload` or `Resume` starts the write: nothing loads before.
    pub(super) fn hold_audio(&mut self, command: &AudioCommand) -> bool {
        let id = command.id();
        let Some(player) = self.audio_players.0.get_mut(&id) else {
            return false;
        };
        if matches!(player.state, State::Ready { .. }) {
            return false;
        }
        match command {
            AudioCommand::Close { .. } => {
                self.audio_players.0.remove(&id);
                return true;
            }
            AudioCommand::Set { settings, .. } => {
                player.settings = *settings;
                return true;
            }
            AudioCommand::Seek { .. }
                if matches!(player.queued.last(), Some(AudioCommand::Seek { .. })) =>
            {
                player.queued.pop();
            }
            _ => {}
        }
        if player.queued.last() != Some(command) {
            player.queued.push(command.clone());
        }
        if matches!(player.state, State::Idle)
            && matches!(
                command,
                AudioCommand::Preload { .. } | AudioCommand::Resume { .. }
            )
            && let Some(bytes) = player.bytes.clone()
        {
            player.state = State::Writing;
            self.write_temp(bytes, move |result| {
                Action::AudioWritten(AudioWritten { id, result })
            });
        }
        true
    }

    pub(super) fn audio_written(&mut self, written: AudioWritten) {
        let AudioWritten { id, result } = written;
        // Closed meanwhile: the file goes with the result.
        let Some(player) = self.audio_players.0.get_mut(&id) else {
            return;
        };
        match result {
            Ok((path, file)) => {
                player.state = State::Ready { _file: file };
                player.bytes = None;
                let open = AudioCommand::Open {
                    id,
                    src: path.to_string(),
                    settings: player.settings,
                };
                let queued = std::mem::take(&mut player.queued);
                let sink = player.sink.clone();
                for command in std::iter::once(open).chain(queued) {
                    self.send_audio(command, &sink);
                }
            }
            // The next `play()` tries again.
            Err(err) => {
                player.state = State::Idle;
                player.queued.clear();
                let error = match err {
                    WriteError::Decode(_) => AudioError::NotSupported,
                    _ => AudioError::Failed,
                };
                player.sink.send(AudioEvent::Failed {
                    error,
                    message: err.message("audio"),
                });
            }
        }
    }

    /// Player `id` closed: its file goes.
    pub(super) fn release_audio(&mut self, id: u32) {
        self.audio_players.0.remove(&id);
    }
}
