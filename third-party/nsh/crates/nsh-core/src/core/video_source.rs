//! A `<Video>`'s `blob:` URL or `data:` URI: players open neither, so the
//! bytes go to a temporary file ([`super::temp_media`]) off the engine
//! thread, and the platform gets that file's path.
//!
//! `nsh-js` hands a `blob:` URL over as a [`Prop::Source`] with its bytes,
//! the URI being the URL followed by [`TYPE`] and the blob's media type.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{
    Core, Key, dirty,
    temp_media::{Bytes, TempFile, Written, is_data_uri},
};
use crate::{
    Command, EventKind, EventPayload, NativeProp, NativeProps, NodeId, PayloadValue, Prop,
    WebSource, element::task::Action,
};

/// Ends the URL in the URI of a blob's source.
const TYPE: &str = "#nsh-type=";

#[derive(Default)]
pub(super) struct Videos {
    /// The last file asked for: a `NodeId` may be another node's by the
    /// time its file is written.
    serial: u64,
    nodes: FxHashMap<NodeId, Video>,
}

struct Video {
    origin: Origin,
    state: State,
}

#[derive(PartialEq)]
enum Origin {
    Blob(Arc<str>),
    Data(Arc<str>),
}

enum State {
    Writing { serial: u64, seek: Option<Command> },
    Ready { _file: TempFile },
    Failed,
}

/// A file written off the engine thread, or why not.
pub(crate) struct VideoWritten {
    id: NodeId,
    serial: u64,
    result: Written,
}

impl<M: crate::TextEngine> Core<M> {
    /// Takes over a source prop of video `key` that needs a file (`None`);
    /// gives back the prop to apply otherwise, dropping the file the video
    /// had.
    pub(super) fn video_source(&mut self, key: Key, prop: Prop) -> Option<Prop> {
        let id = self.nodes[key as usize].id;
        let current = self.videos.nodes.get(&id).map(|v| &v.origin);
        let (origin, bytes) = match &prop {
            Prop::Source(Some(source)) if let Some(data) = &source.data => {
                let (url, mime) = source.uri.rsplit_once(TYPE).unwrap_or((&source.uri, ""));
                let bytes = Bytes::Blob {
                    data: data.clone(),
                    mime: mime.to_owned(),
                };
                (Origin::Blob(url.into()), bytes)
            }
            // Refused (`check_prop`): the video has no source.
            Prop::Source(_) => {
                self.videos.nodes.remove(&id);
                return Some(Prop::Native(NativeProp::Src(None)));
            }
            Prop::Native(NativeProp::Src(Some(uri)) | NativeProp::Source(WebSource::Uri(uri))) => {
                if is_data_uri(uri) {
                    (Origin::Data(uri.clone()), Bytes::Data(uri.clone()))
                } else if matches!(current, Some(Origin::Blob(url)) if url == uri) {
                    // Set again after it was revoked: its bytes are here.
                    return None;
                } else {
                    self.videos.nodes.remove(&id);
                    return Some(prop);
                }
            }
            Prop::Native(NativeProp::Src(None) | NativeProp::Source(_)) => {
                self.videos.nodes.remove(&id);
                return Some(prop);
            }
            _ => return Some(prop),
        };
        if current != Some(&origin) {
            self.write_video(id, origin, bytes);
            self.set_video_path(key, None);
        }
        None
    }

    fn write_video(&mut self, id: NodeId, origin: Origin, bytes: Bytes) {
        self.videos.serial += 1;
        let serial = self.videos.serial;
        let state = State::Writing { serial, seek: None };
        self.videos.nodes.insert(id, Video { origin, state });
        self.write_temp(bytes, move |result| {
            Action::VideoWritten(VideoWritten { id, serial, result })
        });
    }

    fn set_video_path(&mut self, key: Key, path: Option<Arc<str>>) {
        let rare = self.nodes[key as usize].rare.as_deref_mut();
        if let Some(NativeProps::Video(props)) = rare.and_then(|r| r.control.as_deref_mut())
            && props.source != path
        {
            props.source = path;
            self.mark(key, dirty::NATIVE);
        }
    }

    pub(super) fn video_written(&mut self, written: VideoWritten) {
        let VideoWritten { id, serial, result } = written;
        let Ok(key) = self.key(id) else {
            return;
        };
        let Some(video) = self.videos.nodes.get_mut(&id) else {
            return;
        };
        let State::Writing {
            serial: wanted,
            seek,
        } = &mut video.state
        else {
            return;
        };
        if *wanted != serial {
            return;
        }
        let seek = seek.take();
        match result.map_err(|e| (e.message("video"), e.code())) {
            Ok((path, file)) => {
                video.state = State::Ready { _file: file };
                self.set_video_path(key, Some(path));
                // Commands go out after the props of their commit.
                self.commands.extend(seek.map(|seek| (id, seek)));
            }
            Err((message, code)) => {
                video.state = State::Failed;
                log::warn!(target: "js", "{message}");
                let mut fields = vec![("message", PayloadValue::Str(message))];
                fields.extend(code.map(|c| ("code", PayloadValue::Str(c.into()))));
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::Error,
                    EventPayload::Map(fields),
                ));
            }
        }
    }

    /// Keeps a seek of video `key` while its file is written, the last one:
    /// the player has no source to seek in yet.
    pub(super) fn hold_seek(&mut self, key: Key, command: &Command) -> bool {
        if !matches!(command, Command::Seek(_)) {
            return false;
        }
        let id = self.nodes[key as usize].id;
        match self.videos.nodes.get_mut(&id).map(|v| &mut v.state) {
            Some(State::Writing { seek, .. }) => {
                *seek = Some(command.clone());
                true
            }
            _ => false,
        }
    }

    /// How many files were asked for.
    #[cfg(test)]
    pub(super) fn videos_written(&self) -> u64 {
        self.videos.serial
    }

    /// Video `id` went: so does its file.
    pub(super) fn release_video(&mut self, id: NodeId) {
        self.videos.nodes.remove(&id);
    }
}
