//! Drag and drop inside the app: what a drag carries ([`DragValue`]), what
//! a drop destination takes ([`CanDrop`]) and what the views hear
//! ([`DragEvent`]).
//!
//! Any view is a drag source while it has a value (TSX `dragValue`, Rust
//! [`Interactive::drag_value`](crate::element::Interactive::drag_value)),
//! and a drop destination while it listens to `onDrop`
//! ([`Interactive::on_drop`](crate::element::Interactive::on_drop)), next
//! to the file drops from outside the app (`onFileDrop`). The core runs
//! the drag (`core/drag.rs`): no platform code takes part, so it behaves
//! the same on every backend and headless.
//!
//! The value stays in the app's process: it is never serialized for
//! another window or application. A drag to another window or out of the
//! app would carry a transferable payload of its own, apart from this one.

use std::{any::Any, fmt, rc::Rc, sync::Arc};

use crate::{
    JsonValue,
    element::{Callback, JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes},
    geometry::{Point, Points, Size},
};

/// What a drag carries from its source to the drop destinations: any value.
/// A JS app's is its JSON value ([`DragValue::json`]: a new JS value equal
/// to it reaches JS's listeners); Rust reads its own back with
/// [`DragValue::downcast_ref`]. Clones share it.
#[derive(Clone)]
pub struct DragValue(Arc<dyn Any + Send + Sync>);

impl DragValue {
    /// A drag of `value`.
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// The value, when it is a `T`.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }

    /// The value a JS app dragged, as JSON.
    pub fn json(&self) -> Option<&JsonValue> {
        self.downcast_ref()
    }
}

/// JSON's `null`.
impl Default for DragValue {
    fn default() -> Self {
        Self::new(JsonValue::Null)
    }
}

/// Two values are the same value, not equal ones.
impl PartialEq for DragValue {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for DragValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.json() {
            Some(json) => write!(f, "DragValue({json})"),
            None => f.write_str("DragValue(..)"),
        }
    }
}

/// A JS value is kept as its JSON value; JS gets a new value equal to it
/// back, and `undefined` for one Rust made.
impl JsValue for DragValue {
    fn ts_type(_types: &mut TsTypes) -> String {
        "unknown".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        JsonValue::from_js(value).map(Self::new)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self.json() {
            Some(json) => json.to_js(host),
            None => Ok(JsOwned::new(host, host.undefined())),
        }
    }
}

/// Whether a drop destination takes a drag's value (TSX `canDrop`, GPUI's
/// `can_drop`): asked once per drag, when the drag starts or when the
/// destination comes into the view during it. A Rust function answers at
/// once; the app's JS function in the next JS turn, and until it answers
/// the destination takes nothing.
#[derive(Clone)]
pub struct CanDrop(Asked);

#[derive(Clone)]
enum Asked {
    Rust(Rc<dyn Fn(&DragValue) -> bool>),
    Js(Callback<DragValue, bool>),
}

/// What [`CanDrop::ask`] gives: the answer, or the JS call that brings it.
pub(crate) enum Answer {
    Now(bool),
    Later(crate::element::Answer<Result<bool, String>>),
}

impl CanDrop {
    /// The values `f` says.
    pub fn new(f: impl Fn(&DragValue) -> bool + 'static) -> Self {
        Self(Asked::Rust(Rc::new(f)))
    }

    /// The app's JS function.
    pub(crate) fn js(f: Callback<DragValue, bool>) -> Self {
        Self(Asked::Js(f))
    }

    /// Asks whether it takes `value`.
    pub(crate) fn ask(&self, value: &DragValue) -> Answer {
        match &self.0 {
            Asked::Rust(f) => Answer::Now(f(value)),
            Asked::Js(f) => Answer::Later(f.call_async(value.clone())),
        }
    }
}

impl<F: Fn(&DragValue) -> bool + 'static> From<F> for CanDrop {
    fn from(f: F) -> Self {
        Self::new(f)
    }
}

/// Two predicates are the same Rust function; JS functions always differ,
/// as they are read only when a drag starts.
impl PartialEq for CanDrop {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Asked::Rust(a), Asked::Rust(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl fmt::Debug for CanDrop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Asked::Rust(_) => f.write_str("CanDrop(Rust)"),
            Asked::Js(_) => f.write_str("CanDrop(Js)"),
        }
    }
}

/// A drag over a drop destination: its value and, for
/// `onDragOver` and `onDrop`, where the pointer is in it.
///
/// `position` is the pointer in the destination, in logical points from
/// the top left corner of its border box as laid out (scrolling counted,
/// its transforms not), and `size` that box's size: what an insertion line
/// before or after it compares (`position.y < size.height / 2`). Both are
/// zero for the other events.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DragEvent {
    /// What the drag carries.
    pub value: DragValue,
    /// The pointer in the destination (`onDragOver`, `onDrop`).
    pub position: Point<Points>,
    /// The destination's size (`onDragOver`, `onDrop`).
    pub size: Size<Points>,
}

impl DragEvent {
    /// An event of a drag of `value`.
    pub fn new(value: DragValue) -> Self {
        Self {
            value,
            ..Self::default()
        }
    }

    /// With the pointer at `position` in a destination of `size`.
    pub fn at(mut self, position: Point<Points>, size: Size<Points>) -> Self {
        self.position = position;
        self.size = size;
        self
    }
}
