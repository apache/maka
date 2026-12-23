//! `nsh`'s `MediaSession`: system media controls (`navigator.mediaSession`
//! shape, [`crate::media_session`]). Needs the `mediaSession` capability when
//! the app declares capabilities: reading `metadata` or `playbackState` returns
//! the current value (`null` / `"none"`), while setting `metadata` or
//! `playbackState` or calling `setActionHandler` throws `ERR_ACCESS_DENIED`
//! without it.

use std::{cell::RefCell, rc::Rc};

use crate::{
    element::{
        Arg, CallCx, Callback, ClassDef, JsError, JsIn, JsKind, Local, PropError, System, TsTypes,
        module,
    },
    media_session::{MediaMetadata, MediaSessionAction, MediaSessionPlaybackState},
};

fn granted(sys: &System) -> Result<(), JsError> {
    if sys.access.allows_media_session() {
        return Ok(());
    }
    Err(JsError::access_denied(
        "media session is not granted: add `\"mediaSession\": true` to capabilities in nsh.json",
        "mediaSession",
        "",
    ))
}

/// System media controls: Now Playing / Control Center, the notification
/// shade, SMTC, MPRIS, `navigator.mediaSession` and headset transport keys.
#[module]
pub(crate) struct MediaSession;

#[module]
impl MediaSession {
    /// What the app plays (`{ title, artist?, album? }`), or `null` when
    /// cleared. Setting it throws `ERR_ACCESS_DENIED` when the `mediaSession`
    /// capability is not granted.
    #[getter]
    pub(crate) fn metadata(sys: System) -> Option<MediaMetadata> {
        sys.media_session.metadata()
    }

    #[setter]
    pub(crate) fn set_metadata(
        metadata: Option<MediaMetadata>,
        sys: System,
        cx: CallCx<'_>,
    ) -> Result<(), JsError> {
        granted(&sys)?;
        sys.media_session.set_metadata(metadata.clone());
        cx.start(async move {
            crate::element::set_media_metadata_from_js(metadata);
        });
        Ok(())
    }

    /// How playback stands: `"playing"`, `"paused"` or `"none"`. Setting it
    /// throws `ERR_ACCESS_DENIED` when the `mediaSession` capability is not
    /// granted.
    #[getter]
    pub(crate) fn playback_state(sys: System) -> MediaSessionPlaybackState {
        sys.media_session.playback_state()
    }

    #[setter]
    pub(crate) fn set_playback_state(
        state: MediaSessionPlaybackState,
        sys: System,
        cx: CallCx<'_>,
    ) -> Result<(), JsError> {
        granted(&sys)?;
        sys.media_session.set_playback_state(state);
        cx.start(async move {
            crate::element::set_media_playback_state_from_js(state);
        });
        Ok(())
    }

    /// Sets or clears (`null`) the handler for transport `action` (`"play"`,
    /// `"pause"` or `"stop"`). Calling it again for the same action replaces
    /// the previous handler. Throws `ERR_ACCESS_DENIED` when the
    /// `mediaSession` capability is not granted.
    pub(crate) fn set_action_handler(
        action: MediaSessionAction,
        handler: ActionHandler,
        sys: System,
        cx: CallCx<'_>,
    ) -> Result<(), JsError> {
        granted(&sys)?;
        let handlers = sys.locals.get::<Handlers>();
        let enabled = handler.0.is_some();
        *handlers.slot(action).borrow_mut() = handler.0;
        let weak = Rc::downgrade(&handlers);
        let forward = enabled.then(|| -> Rc<dyn Fn()> {
            Rc::new(move || {
                if let Some(handlers) = weak.upgrade()
                    && let Some(callback) = handlers.slot(action).borrow().clone()
                {
                    callback.post(());
                }
            })
        });
        cx.start(async move {
            crate::element::set_media_action_from_js(action, forward);
        });
        Ok(())
    }
}

/// Required `(() => void) | null` parameter of `MediaSession.setActionHandler`:
/// accepts a function or `null` (rejecting omitted / `undefined` arguments).
pub(crate) struct ActionHandler(Option<Callback<()>>);

impl Arg for ActionHandler {
    fn ts_type(types: &mut TsTypes) -> String {
        <Option<Callback<()>> as Arg>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() == JsKind::Null {
            return Ok(Self(None));
        }
        Callback::from_js(value)
            .map(|cb| Self(Some(cb)))
            .map_err(|_| value.expected("a function or null"))
    }

    fn classes(_out: &mut Vec<&'static ClassDef>) {}
}

/// One VM's `MediaSession.setActionHandler` callbacks, cleared when the VM
/// closes so QuickJS references do not outlive their runtime.
#[derive(Default)]
struct Handlers([RefCell<Option<Callback<()>>>; 3]);

impl Handlers {
    fn slot(&self, action: MediaSessionAction) -> &RefCell<Option<Callback<()>>> {
        &self.0[action.index()]
    }
}

impl Local for Handlers {
    fn close(&self) {
        for slot in &self.0 {
            *slot.borrow_mut() = None;
        }
    }
}
