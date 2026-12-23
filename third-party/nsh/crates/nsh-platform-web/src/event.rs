//! The payloads of the page's events (`nsh_event`): the JSON object
//! `web/nsh.js` sends with an event, as the core's [`EventPayload`].
//!
//! Depends on nothing of the browser: `tests/text` builds it on the host.

use std::{cell::RefCell, collections::HashSet};

use nsh_core::{
    EventKind, EventPayload, PayloadValue, Points,
    geometry::{DevicePixels, point, size},
};

/// `value`, the JSON payload of a `kind` event, as the core takes it.
/// `None` when the payload names something this build does not know, such as
/// a mouse button's name it cannot report: the event is dropped rather than
/// reported as another one.
pub(crate) fn payload(kind: EventKind, value: serde_json::Value) -> Option<EventPayload> {
    let num = |k: &str| value.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let text = |k: &str| {
        value
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let payload = match kind {
        EventKind::ScrollEnd
        | EventKind::ScrollDragStart
        | EventKind::ScrollDragEnd
        | EventKind::MomentumStart
        | EventKind::MomentumEnd => EventPayload::Scroll(point(Points(num("x")), Points(num("y")))),
        // A video's and a web view's loads carry more than an image's.
        EventKind::Load if value.get("duration").is_none() && value.get("url").is_none() => {
            // `naturalWidth` / `naturalHeight`: whole pixels.
            EventPayload::Image(size(
                DevicePixels(num("width") as i32),
                DevicePixels(num("height") as i32),
            ))
        }
        EventKind::Ready => EventPayload::None,
        EventKind::Error => EventPayload::Error {
            message: text("message"),
        },
        // `{ position, pagePosition, modifiers, pressedButton }`, as handlers
        // get it.
        EventKind::MouseEnter | EventKind::MouseLeave | EventKind::MouseMove => {
            let (position, page_position, modifiers) = pointer_at(&value);
            let pressed_button = value
                .get("pressedButton")
                .and_then(|v| v.as_str())
                .and_then(mouse_button);
            EventPayload::Mouse(with_pointer(
                nsh_core::MouseEvent::new(position, page_position, modifiers, pressed_button),
                &value,
            ))
        }
        // `{ position, pagePosition, delta, phase, modifiers }`, as
        // handlers get it.
        EventKind::Pinch => {
            let (position, page_position, modifiers) = pointer_at(&value);
            EventPayload::Pinch(nsh_core::PinchEvent::new(
                position,
                page_position,
                nsh_core::geometry::Percentage(num("delta")),
                nsh_core::PinchPhase::from_name(&text("phase")).unwrap_or_default(),
                modifiers,
            ))
        }
        // `{ position, pagePosition, delta, deltaMode, modifiers }`, as
        // handlers get it.
        EventKind::Wheel => {
            let (position, page_position, modifiers) = pointer_at(&value);
            let d = |c: &str| {
                value
                    .get("delta")
                    .and_then(|p| p.get(c))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32
            };
            let (dx, dy) = (d("x"), d("y"));
            let delta = if value.get("deltaMode").and_then(|v| v.as_str()) == Some("lines") {
                nsh_core::WheelDelta::Lines(point(dx, dy))
            } else {
                nsh_core::WheelDelta::Points(point(Points(dx), Points(dy)))
            };
            EventPayload::Wheel(nsh_core::WheelEvent::new(
                position,
                page_position,
                delta,
                modifiers,
            ))
        }
        // `{ position, pagePosition, modifiers, button }`, as handlers get
        // it.
        EventKind::MouseUp => {
            let (position, page_position, modifiers) = pointer_at(&value);
            EventPayload::Mouse(with_pointer(
                nsh_core::MouseEvent::released(
                    position,
                    page_position,
                    modifiers,
                    // A keyboard or scripted release names no button; the
                    // primary one is the release that `onPressUp` pairs with. A
                    // name this build does not know is no release to report: the
                    // `?` drops the event instead of reading it as the primary
                    // button.
                    match value.get("button").and_then(|v| v.as_str()) {
                        None => nsh_core::MouseButton::Left,
                        Some(name) => mouse_button(name)?,
                    },
                ),
                &value,
            ))
        }
        // `{ position, pagePosition, modifiers, button, nativeButton? }`, as
        // handlers get it.
        EventKind::AuxClick => {
            let (position, page_position, modifiers) = pointer_at(&value);
            let button = match value.get("button").and_then(|v| v.as_str())? {
                "right" => nsh_core::AuxClickButton::Right,
                "middle" => nsh_core::AuxClickButton::Middle,
                "back" => nsh_core::AuxClickButton::Back,
                "forward" => nsh_core::AuxClickButton::Forward,
                "other" => {
                    let n = value.get("nativeButton").and_then(|v| {
                        v.as_u64().or_else(|| {
                            let f = v.as_f64()?;
                            (f.is_finite()
                                && f >= 0.0
                                && f.fract() == 0.0
                                && f <= f64::from(u32::MAX))
                            .then_some(f as u64)
                        })
                    })?;
                    nsh_core::AuxClickButton::Other(u32::try_from(n).ok()?)
                }
                _ => return None,
            };
            EventPayload::AuxClick(nsh_core::AuxClickEvent::new(
                position,
                page_position,
                modifiers,
                button,
            ))
        }
        EventKind::ContextMenu
        | EventKind::Press
        | EventKind::LongPress
        | EventKind::PressDown
        | EventKind::PressUp
            if kind == EventKind::ContextMenu || value.get("pagePosition").is_some() =>
        {
            // `{ position, pagePosition, modifiers }` (presses: and
            // `clicks`; a context menu: and `pointerType`), as handlers get
            // it.
            let (position, page_position, modifiers) = pointer_at(&value);
            if kind != EventKind::ContextMenu {
                EventPayload::Press(nsh_core::PressEvent {
                    position,
                    page_position,
                    modifiers,
                    clicks: (num("clicks") as u32).max(1),
                })
            } else {
                EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
                    position,
                    page_position,
                    modifiers,
                    // `null`: the keyboard or an assistive technology.
                    value
                        .get("pointerType")
                        .and_then(|v| v.as_str())
                        .and_then(nsh_core::PointerType::from_name),
                ))
            }
        }
        EventKind::ChangeText | EventKind::SubmitEditing => EventPayload::Text {
            text: text("text"),
            count: num("count") as u32,
        },
        // `{ bounds: { origin, size } }`, as handlers get it.
        EventKind::CaretMove => {
            let caret = value.get("bounds");
            let n = |part: &str, c: &str| {
                caret
                    .and_then(|v| v.get(part))
                    .and_then(|v| v.get(c))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32
            };
            EventPayload::caret(nsh_core::Bounds {
                origin: point(Points(n("origin", "x")), Points(n("origin", "y"))),
                size: size(Points(n("size", "width")), Points(n("size", "height"))),
            })
        }
        // `{ id, event, ... }`: what a sound or a player reported
        // (`nsh.js`'s `audioEvent`; durations and positions in seconds).
        #[cfg(all(target_arch = "wasm32", feature = "browser-core"))]
        EventKind::Audio => crate::decode_audio_payload(&value),
        #[cfg(not(all(target_arch = "wasm32", feature = "browser-core")))]
        EventKind::Audio => audio_payload(&value),
        EventKind::Host => EventPayload::Json(value),
        // `{ name, data }`: what a registered component's `emit` sent.
        EventKind::NativeEvent => EventPayload::Native {
            name: text("name").into(),
            data: value.get("data").cloned().unwrap_or_default(),
        },
        _ => match &value {
            // Every field goes through: a key the page sends is one the
            // event declares (`onOpenUrl`'s `opened`, `onRequestClose`'s
            // `reason`, ...), and a list of known keys here would drop
            // the next one added to `nsh.js`.
            serde_json::Value::Object(map) => EventPayload::Map(
                map.iter()
                    .filter_map(|(k, v)| {
                        let v = match v {
                            serde_json::Value::Number(n) => {
                                PayloadValue::Number(n.as_f64().unwrap_or(0.0))
                            }
                            serde_json::Value::Bool(b) => PayloadValue::Bool(*b),
                            serde_json::Value::String(s) => PayloadValue::Str(s.clone()),
                            // A box (`{ origin, size }`): a selection's
                            // `bounds`.
                            serde_json::Value::Object(_) => PayloadValue::Bounds(box_of(v)?),
                            _ => return None,
                        };
                        Some((key(k), v))
                    })
                    .collect(),
            ),
            _ => EventPayload::None,
        },
    };
    Some(payload)
}

/// `value` as a box, when it is one: `{ origin: { x, y }, size: { width,
/// height } }`, as handlers get a `Bounds`.
fn box_of(value: &serde_json::Value) -> Option<nsh_core::Bounds<Points>> {
    let n = |part: &str, c: &str| Some(Points(value.get(part)?.get(c)?.as_f64()? as f32));
    Some(nsh_core::Bounds {
        origin: point(n("origin", "x")?, n("origin", "y")?),
        size: size(n("size", "width")?, n("size", "height")?),
    })
}

/// `name` as the static payload key the core takes: each distinct key is
/// allocated once and kept, a handful of names `nsh.js` uses.
fn key(name: &str) -> &'static str {
    thread_local! {
        static KEYS: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
    }
    KEYS.with(|keys| {
        let mut keys = keys.borrow_mut();
        if let Some(key) = keys.get(name) {
            return *key;
        }
        let key: &'static str = Box::leak(name.into());
        keys.insert(key);
        key
    })
}

/// The pointer of a mouse or press payload: its `position`, `pagePosition`
/// and `modifiers`.
fn pointer_at(
    value: &serde_json::Value,
) -> (
    nsh_core::Point<Points>,
    nsh_core::Point<Points>,
    nsh_core::keymap::Modifiers,
) {
    let at = |k: &str| {
        let p = value.get(k);
        let n = |c: &str| {
            p.and_then(|p| p.get(c))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32
        };
        point(Points(n("x")), Points(n("y")))
    };
    let flag = |k: &str| {
        value
            .get("modifiers")
            .and_then(|m| m.get(k))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };
    let modifiers = nsh_core::keymap::Modifiers {
        ctrl: flag("control"),
        alt: flag("alt"),
        shift: flag("shift"),
        cmd: flag("platform"),
        alt_graph: false,
    };
    (at("position"), at("pagePosition"), modifiers)
}

/// The keymap's modifiers of a key's bits: 1 Ctrl, 2 Alt, 4 Shift, 8 Meta, 16
/// AltGraph (`getModifierState`), as `nsh_key`, `nsh_key_typed` and
/// `nsh_key_event` take them.
pub(crate) fn key_modifiers(bits: u32) -> nsh_core::keymap::Modifiers {
    nsh_core::keymap::Modifiers {
        ctrl: bits & 1 != 0,
        alt: bits & 2 != 0,
        shift: bits & 4 != 0,
        cmd: bits & 8 != 0,
        alt_graph: bits & 16 != 0,
    }
}

/// The core's event of a key transition the page reported: its `key` and
/// `code` as given, with `modifiers` (AltGraph among them, as the native
/// backends report it), `repeat` and `time`.
#[allow(
    clippy::field_reassign_with_default,
    reason = "nsh_core::keyboard::KeyEvent is #[non_exhaustive]: its default, then its fields"
)]
pub(crate) fn key_event(
    key: String,
    code: String,
    modifiers: nsh_core::keymap::Modifiers,
    repeat: bool,
    time: f64,
) -> nsh_core::keyboard::KeyEvent {
    let mut event = nsh_core::keyboard::KeyEvent::default();
    event.key = nsh_core::element::SharedString::from(key);
    event.code = nsh_core::element::SharedString::from(code);
    event.modifiers = modifiers;
    event.repeat = repeat;
    event.timestamp = time;
    event
}

/// The button a mouse payload's `pressedButton` names (`nsh.js` names the
/// first of the DOM's `buttons` bits held).
fn mouse_button(name: &str) -> Option<nsh_core::MouseButton> {
    Some(match name {
        "left" => nsh_core::MouseButton::Left,
        "right" => nsh_core::MouseButton::Right,
        "middle" => nsh_core::MouseButton::Middle,
        "back" => nsh_core::MouseButton::Back,
        "forward" => nsh_core::MouseButton::Forward,
        _ => return None,
    })
}

/// The payload of an `onAudio` event: `{ id, event, duration?, position?,
/// bytes?, truncated?, buffering?, error?, message? }`.
pub(crate) fn audio_payload(value: &serde_json::Value) -> EventPayload {
    use std::time::Duration;

    use nsh_core::audio::{AudioError, AudioEvent as E};
    let seconds = |k: &str| {
        value
            .get(k)
            .and_then(|v| v.as_f64())
            // `try_`: a time too large for a `Duration` is no time, not a
            // panic.
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
    };
    let id = value.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let name = value.get("event").and_then(|v| v.as_str()).unwrap_or("");
    let event = match name {
        "loaded" => E::Loaded {
            duration: seconds("duration").unwrap_or_default(),
            bytes: value.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
            truncated: value
                .get("truncated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        // `duration` is absent for a live stream (Infinity).
        "load" => E::Load {
            duration: seconds("duration"),
        },
        "playing" => E::Playing,
        "paused" => E::Paused,
        "progress" => E::Progress {
            position: seconds("position").unwrap_or_default(),
            duration: seconds("duration"),
        },
        "buffer" => E::Buffer {
            buffering: value
                .get("buffering")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        "ended" => E::Ended,
        "failed" => E::Failed {
            error: value
                .get("error")
                .and_then(|v| v.as_str())
                .and_then(AudioError::from_name)
                .unwrap_or(AudioError::Failed),
            message: value
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned(),
        },
        _ => return EventPayload::None,
    };
    EventPayload::Audio { id, event }
}

/// `event` with the pen fields of `value` (`pointerType`, `pressure`,
/// `tiltX`, `tiltY`), when it has them.
fn with_pointer(event: nsh_core::MouseEvent, value: &serde_json::Value) -> nsh_core::MouseEvent {
    let Some(kind) = value
        .get("pointerType")
        .and_then(|v| v.as_str())
        .and_then(nsh_core::PointerType::from_name)
    else {
        return event;
    };
    let num = |k: &str| value.get(k).and_then(|v| v.as_f64()).map(|v| v as f32);
    event.with_pointer(
        kind,
        num("pressure").unwrap_or(event.pressure),
        num("tiltX").unwrap_or(0.0),
        num("tiltY").unwrap_or(0.0),
    )
}

/// The event of a file or web-link drag (`enter`: `onFileDragEnter`) or drop
/// (`onFileDrop`) from `nsh_file_drop`'s JSON `{ mimeTypes, x, y, files,
/// links?, entered? }` and the read files' bytes in order.
///
/// Candidate `links` are classified only with [`nsh_core::platform::web_link`].
/// Browsers hide dragged data until the drop, so drag entry carries no links.
/// On a drop, any `File` takes precedence over `links` (a dragged web image
/// can offer both without tying them together); a drop with neither files nor
/// acceptable links emits no `onFileDrop`, and ends a provisionally entered
/// drag with `onFileDragLeave` when `entered` is true.
pub(crate) fn file_drop(
    enter: bool,
    value: &serde_json::Value,
    read: Vec<Vec<u8>>,
) -> Option<(EventKind, EventPayload)> {
    let text = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let num = |v: &serde_json::Value, k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
    let mut files = Vec::new();
    let mut read = read.into_iter();
    for file in value
        .get("files")
        .and_then(|f| f.as_array())
        .into_iter()
        .flatten()
    {
        let size = num(file, "size").max(0.0) as u64;
        let is_read = file.get("read").and_then(|r| r.as_bool()).unwrap_or(false);
        let mut picked = if is_read {
            let Some(data) = read.next() else {
                break;
            };
            nsh_core::picker::PickedFile::new(
                text(file, "name"),
                text(file, "type"),
                nsh_core::ImageData::new(data),
            )
        } else {
            nsh_core::picker::PickedFile::too_large(text(file, "name"), text(file, "type"), size)
        };
        let modified = num(file, "lastModified");
        if modified.is_finite() && modified > 0.0 {
            picked.last_modified =
                Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(modified as u64));
        }
        files.push(picked);
    }
    let mime_types: Vec<String> = value
        .get("mimeTypes")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect();
    if enter {
        let contents = nsh_core::FileContents::new(files, mime_types, None);
        return Some((
            EventKind::FileDragEnter,
            EventPayload::FileContents(Box::new(contents)),
        ));
    }
    let links: Vec<String> = if files.is_empty() {
        value
            .get("links")
            .and_then(|l| l.as_array())
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str())
            .filter_map(nsh_core::platform::web_link)
            .collect()
    } else {
        Vec::new()
    };
    if files.is_empty() && mime_types.is_empty() && links.is_empty() {
        return (value.get("entered").and_then(|v| v.as_bool()) == Some(true))
            .then_some((EventKind::FileDragLeave, EventPayload::None));
    }
    let at = point(
        Points(num(value, "x") as f32),
        Points(num(value, "y") as f32),
    );
    let contents = nsh_core::FileContents::new(files, mime_types, Some(at)).with_links(links);
    Some((
        EventKind::FileDrop,
        EventPayload::FileContents(Box::new(contents)),
    ))
}
