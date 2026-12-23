//! Event values retain the native public shape without serializing JS.
use nsh_core::{
    EventPayload, PayloadValue,
    element::{JsHost, PropError},
    geometry::{Bounds, Point, Points, Size},
};

use super::{bindings::Bindings, values::Value};
/// An input's text as `onChange`'s `{ value }`.
pub(crate) fn value(text: &str) -> Result<Value, PropError> {
    object([("value", Value::string(text)?)])
}

/// `value` as the one field `key` of an event's object.
pub(crate) fn wrap(key: &'static str, value: Value) -> Result<Value, PropError> {
    object([(key, value)])
}

/// A video's `onLoad` payload: `{ duration, size: { width, height } }` of the
/// platforms' `duration`, `width` and `height`, as nsh-js nests them.
pub(crate) fn video_load(fields: &[(&'static str, PayloadValue)]) -> Result<Value, PropError> {
    let out = Value::object()?;
    let size = Value::object()?;
    for (key, value) in fields {
        match *key {
            "width" | "height" => size.set(key, &scalar(value)?)?,
            _ => out.set(key, &scalar(value)?)?,
        }
    }
    out.set("size", &size)?;
    Ok(out)
}

fn object(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Result<Value, PropError> {
    let out = Value::object()?;
    for (key, value) in fields {
        out.set(key, &value)?;
    }
    Ok(out)
}
fn number(value: impl Into<f64>) -> Value {
    Value::number(value.into())
}
fn boolean(value: bool) -> Value {
    Value(if value { 3 } else { 2 })
}
fn point(p: Point<Points>) -> Result<Value, PropError> {
    object([("x", number(p.x.0)), ("y", number(p.y.0))])
}
fn size(s: Size<Points>) -> Result<Value, PropError> {
    object([("width", number(s.width.0)), ("height", number(s.height.0))])
}
fn bounds(b: Bounds<Points>) -> Result<Value, PropError> {
    object([("origin", point(b.origin)?), ("size", size(b.size)?)])
}
fn modifiers(m: &nsh_core::keymap::Modifiers) -> Result<Value, PropError> {
    object([
        ("control", boolean(m.ctrl)),
        ("alt", boolean(m.alt)),
        ("shift", boolean(m.shift)),
        ("platform", boolean(m.cmd)),
        ("altGraph", boolean(m.alt_graph)),
    ])
}
fn scalar(v: &PayloadValue) -> Result<Value, PropError> {
    Ok(match v {
        PayloadValue::Number(n) => number(*n),
        PayloadValue::Bool(b) => boolean(*b),
        PayloadValue::Str(s) => Value::string(s)?,
        PayloadValue::Null => Value(1),
        PayloadValue::Point(p) => point(*p)?,
        PayloadValue::Size(s) => size(*s)?,
        PayloadValue::Bounds(b) => bounds(*b)?,
    })
}
fn strings(items: &[String]) -> Result<Value, PropError> {
    Value::array(
        items
            .iter()
            .map(|s| Value::string(s))
            .collect::<Result<Vec<_>, _>>()?,
    )
}
/// The MIME type of each file `uris` names, as the native JS host reports.
fn file_mime_types(uris: &[String]) -> Vec<String> {
    uris.iter()
        .map(|uri| nsh_core::platform::file_mime_type(uri).to_owned())
        .collect()
}

/// A drop destination's drag event, as nsh-js builds it: `{ value }`, with
/// where the pointer is in it for `onDragOver` and `onDrop` (`x`, `y`,
/// `width`, `height`). The value is a new
/// one equal to the app's; `undefined` for a Rust one.
pub(super) fn drag_event(
    host: &Bindings,
    kind: nsh_core::EventKind,
    drag: &nsh_core::DragEvent,
) -> Result<Value, PropError> {
    let value = match drag.value.json() {
        Some(json) => Value(host.json(json)?.0[0] as u32),
        None => Value(0),
    };
    let mut fields = vec![("value", value)];
    match kind {
        nsh_core::EventKind::DragOver | nsh_core::EventKind::Drop => fields.extend([
            ("x", number(drag.position.x.0)),
            ("y", number(drag.position.y.0)),
            ("width", number(drag.size.width.0)),
            ("height", number(drag.size.height.0)),
        ]),
        _ => {}
    }
    object(fields)
}

pub(super) fn payload(host: &Bindings, payload: &EventPayload) -> Result<Value, PropError> {
    Ok(match payload {
        // The web opens no windows of the app's own.
        EventPayload::None | EventPayload::Window(_) => Value(0),
        EventPayload::Value(v) => scalar(v)?,
        EventPayload::Map(fields) => object(
            fields
                .iter()
                .map(|(k, v)| scalar(v).map(|v| (*k, v)))
                .collect::<Result<Vec<_>, _>>()?,
        )?,
        EventPayload::Layout(b) => object([("bounds", bounds(*b)?)])?,
        EventPayload::Press(p) => object([
            ("position", point(p.position)?),
            ("pagePosition", point(p.page_position)?),
            ("modifiers", modifiers(&p.modifiers)?),
            ("clickCount", number(p.clicks)),
        ])?,
        EventPayload::Mouse(m) => object([
            ("position", point(m.position)?),
            ("pagePosition", point(m.page_position)?),
            ("modifiers", modifiers(&m.modifiers)?),
            (
                "pressedButton",
                match m.pressed_button {
                    Some(button) => Value::string(button.name())?,
                    // `null`, as `PayloadValue::Null`.
                    None => Value(1),
                },
            ),
            (
                "button",
                match m.button {
                    Some(button) => Value::string(button.name())?,
                    // `null`, as `PayloadValue::Null`.
                    None => Value(1),
                },
            ),
        ])?,
        EventPayload::AuxClick(a) => {
            let out = object([
                ("position", point(a.position)?),
                ("pagePosition", point(a.page_position)?),
                ("modifiers", modifiers(&a.modifiers)?),
                ("button", Value::string(a.button.name())?),
            ])?;
            if let Some(native_button) = a.button.native_button() {
                out.set("nativeButton", &number(native_button))?;
            }
            out
        }
        EventPayload::Pinch(p) => object([
            ("position", point(p.position)?),
            ("pagePosition", point(p.page_position)?),
            ("delta", number(p.delta.0)),
            ("phase", Value::string(p.phase.name())?),
            ("modifiers", modifiers(&p.modifiers)?),
        ])?,
        EventPayload::Key(event) => object([
            ("key", Value::string(event.key.as_str())?),
            ("code", Value::string(event.code.as_str())?),
            ("modifiers", modifiers(&event.modifiers)?),
            ("repeat", boolean(event.repeat)),
            ("defaultPrevented", boolean(event.default_prevented)),
            ("timestamp", number(event.timestamp)),
            ("cancelled", boolean(event.cancelled)),
            ("isComposing", boolean(event.is_composing)),
        ])?,
        EventPayload::Wheel(w) => {
            let (dx, dy) = w.delta.xy();
            object([
                ("position", point(w.position)?),
                ("pagePosition", point(w.page_position)?),
                ("delta", object([("x", number(dx)), ("y", number(dy))])?),
                ("deltaMode", Value::string(w.delta.mode_name())?),
                ("modifiers", modifiers(&w.modifiers)?),
            ])?
        }
        EventPayload::ContextMenu(p) => object([
            ("position", point(p.position)?),
            ("pagePosition", point(p.page_position)?),
            ("modifiers", modifiers(&p.modifiers)?),
            (
                "pointerType",
                match p.pointer_type {
                    Some(pointer) => Value::string(pointer.name())?,
                    // `null`, as `PayloadValue::Null`.
                    None => Value(1),
                },
            ),
        ])?,
        EventPayload::FileDrop(uris) => object([
            ("uris", strings(uris)?),
            ("mimeTypes", strings(&file_mime_types(uris))?),
            ("files", Value::array(Vec::new())?),
            ("links", Value::array(Vec::new())?),
        ])?,
        EventPayload::FileDropAt {
            uris,
            page_position,
        } => object([
            ("uris", strings(uris)?),
            ("mimeTypes", strings(&file_mime_types(uris))?),
            ("files", Value::array(Vec::new())?),
            ("links", Value::array(Vec::new())?),
            ("pagePosition", point(*page_position)?),
        ])?,
        // `PickedFile`s: each read one's `File` shares the dropped bytes.
        EventPayload::FileContents(drop) => {
            let mut files = Vec::new();
            for file in &drop.files {
                let read = file.status != nsh_core::picker::PickedStatus::TooLarge;
                let js_file = if read {
                    Value(
                        host.new_file(&file.data, &file.mime, &file.name, file.last_modified)?
                            .0[0] as u32,
                    )
                } else {
                    Value(1)
                };
                files.push(object([
                    ("file", js_file),
                    ("name", Value::string(&file.name)?),
                    ("type", Value::string(&file.mime)?),
                    ("size", number(file.len as f64)),
                    (
                        "status",
                        Value::string(if read { "read" } else { "tooLarge" })?,
                    ),
                ])?);
            }
            let mut mime_types = file_mime_types(&drop.uris);
            mime_types.extend(drop.mime_types.iter().cloned());
            let out = object([
                ("uris", strings(&drop.uris)?),
                ("mimeTypes", strings(&mime_types)?),
                ("files", Value::array(files)?),
                ("links", strings(&drop.links)?),
            ])?;
            if let Some(at) = drop.page_position {
                out.set("pagePosition", &point(at)?)?;
            }
            out
        }
        EventPayload::Drag(drag) => drag_event(host, nsh_core::EventKind::Drop, drag)?,
        EventPayload::TextDrop(drop) => object([
            ("text", Value::string(&drop.text)?),
            ("html", Value::string(&drop.html)?),
            ("pagePosition", point(drop.page_position)?),
        ])?,
        EventPayload::Paste(paste) => {
            let mut files = Vec::new();
            for file in &paste.files {
                files.push(Value(
                    host.file(&file.data, &file.mime, &file.name, None)?.0[0] as u32,
                ));
            }
            let too_large = paste
                .too_large
                .iter()
                .map(|file| {
                    object([
                        ("name", Value::string(&file.name)?),
                        ("type", Value::string(&file.mime)?),
                        ("size", number(file.len as f64)),
                    ])
                })
                .collect::<Result<Vec<_>, _>>()?;
            object([
                ("text", Value::string(&paste.text)?),
                ("html", Value::string(&paste.html)?),
                ("files", Value::array(files)?),
                ("tooLarge", Value::array(too_large)?),
                ("uris", strings(&paste.uris)?),
            ])?
        }
        EventPayload::Picked { id, .. }
        | EventPayload::FileRequest { id, .. }
        | EventPayload::CanvasImage { id, .. }
        | EventPayload::Audio { id, .. } => object([("id", number(*id))])?,
        EventPayload::Native { name, data } => object([
            ("name", Value::string(name)?),
            ("data", Value(host.json(data)?.0[0] as u32)),
        ])?,
        EventPayload::Json(value) => Value(host.json(value)?.0[0] as u32),
        EventPayload::TextLayout(lines) => {
            let mut values = Vec::new();
            for l in lines {
                values.push(object([
                    ("text", Value::string(&l.text)?),
                    (
                        "bounds",
                        bounds(Bounds {
                            origin: Point::new(l.x, l.y),
                            size: Size::new(l.width, l.height),
                        })?,
                    ),
                    ("ascender", number(l.ascender.0)),
                    ("descender", number(l.descender.0)),
                    ("capHeight", number(l.cap_height.0)),
                    ("xHeight", number(l.x_height.0)),
                ])?);
            }
            object([("lines", Value::array(values)?)])?
        }
        EventPayload::Pan {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        }
        | EventPayload::PanCancelled {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        } => {
            let out = object([
                (
                    "cancelled",
                    boolean(matches!(payload, EventPayload::PanCancelled { .. })),
                ),
                ("origin", point(*origin)?),
                ("translation", point(*translation)?),
                (
                    "velocity",
                    object([("x", number(*velocity_x)), ("y", number(*velocity_y))])?,
                ),
            ])?;
            // The bound values, those of the axes `pan` binds.
            if value_x.is_some() || value_y.is_some() {
                let value = object([])?;
                if let Some(x) = value_x {
                    value.set("x", &number(x.0))?;
                }
                if let Some(y) = value_y {
                    value.set("y", &number(y.0))?;
                }
                out.set("value", &value)?;
            }
            out
        }
        EventPayload::Scroll(offset) => object([("offset", point(*offset)?)])?,
        EventPayload::Image(size) => object([(
            "size",
            object([
                ("width", number(size.width.0 as f64)),
                ("height", number(size.height.0 as f64)),
            ])?,
        )])?,
        EventPayload::Error { message } => object([("message", Value::string(message)?)])?,
        EventPayload::Text { text, .. } => object([("text", Value::string(text)?)])?,
        EventPayload::Touch(touch) => {
            let mut points = Vec::new();
            for p in &touch.points {
                points.push(object([
                    ("identifier", number(p.id)),
                    ("target", number(p.target)),
                    ("path", Value::array(p.path.iter().map(|id| number(*id)))?),
                    ("pageX", number(p.page.x.0)),
                    ("pageY", number(p.page.y.0)),
                    ("locationX", number(p.location.x.0)),
                    ("locationY", number(p.location.y.0)),
                    ("changed", boolean(p.changed)),
                    ("timestamp", number(touch.timestamp)),
                    ("pointerType", Value::string(p.pointer_type.name())?),
                    ("pressure", number(p.pressure)),
                    ("tiltX", number(p.tilt_x)),
                    ("tiltY", number(p.tilt_y)),
                    ("eraser", boolean(p.eraser)),
                    ("barrel", boolean(p.barrel)),
                    (
                        "coalesced",
                        Value::array(
                            p.coalesced
                                .iter()
                                .map(|c| {
                                    object([
                                        ("pageX", number(c.page.x.0)),
                                        ("pageY", number(c.page.y.0)),
                                        ("locationX", number(c.location.x.0)),
                                        ("locationY", number(c.location.y.0)),
                                        ("pressure", number(c.pressure)),
                                        ("tiltX", number(c.tilt_x)),
                                        ("tiltY", number(c.tilt_y)),
                                        ("timestamp", number(c.timestamp)),
                                    ])
                                })
                                .collect::<Result<Vec<_>, _>>()?,
                        )?,
                    ),
                ])?);
            }
            object([
                (
                    "phase",
                    Value::string(match touch.phase {
                        nsh_core::TouchPhase::Start => "start",
                        nsh_core::TouchPhase::Move => "move",
                        nsh_core::TouchPhase::End => "end",
                        nsh_core::TouchPhase::Cancel => "cancel",
                    })?,
                ),
                ("timestamp", number(touch.timestamp)),
                ("activated", touch.activated.map_or(Value(0), number)),
                ("points", Value::array(points)?),
            ])?
        }
        EventPayload::Binary(bytes) => Value::bytes(bytes)?,
    })
}
