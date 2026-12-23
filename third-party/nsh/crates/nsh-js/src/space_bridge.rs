/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! `SpaceBridge`: the minimal controlled global primitive injected into a
//! sandboxed `<PluginSurface>` QuickJS VM.
//!
//! Exposes only four frozen methods on `globalThis.SpaceBridge`:
//! - `postMessage(data)` — sends a JSON-compatible value to the parent
//! - `postBinary(bytes)` — sends raw `Uint8Array` / `ArrayBuffer` bytes without JSON
//! - `onMessage(handler)` — subscribes to parent JSON messages (drains early inbox)
//! - `onBinary(handler)` — subscribes to parent binary `Uint8Array` frames (drains early inbox)

use std::{
    cell::{Cell, RefCell},
    ffi::CString,
    sync::Arc,
};

use nsh_core::{
    JsonValue,
    space_bridge::{MAX_SPACE_BINARY_BYTES, SpaceBridgeInbox, SpaceBridgeSink},
};
use rquickjs::{Ctx as RqCtx, qjs};

use crate::web::js::{
    self, Args, Ctx, R, Raw, Throw, UNDEFINED, V, closure, range_error, type_error,
};

struct Listener {
    id: u32,
    f: V,
}

/// Per-context `SpaceBridge` state.
#[derive(Default)]
pub(crate) struct SpaceBridgeState {
    sink: RefCell<Option<Arc<dyn SpaceBridgeSink>>>,
    message_listeners: RefCell<Vec<Listener>>,
    binary_listeners: RefCell<Vec<Listener>>,
    message_inbox: RefCell<SpaceBridgeInbox<JsonValue>>,
    binary_inbox: RefCell<SpaceBridgeInbox<Vec<u8>>>,
    next_id: Cell<u32>,
}

impl SpaceBridgeState {
    /// Releases all JS listener handles and the host sink before context teardown.
    pub(crate) fn free_all(&self) {
        self.sink.borrow_mut().take();
        drop(std::mem::take(&mut *self.message_listeners.borrow_mut()));
        drop(std::mem::take(&mut *self.binary_listeners.borrow_mut()));
        let _ = self.message_inbox.borrow_mut().drain().count();
        let _ = self.binary_inbox.borrow_mut().drain().count();
    }
}

fn bridge_state<'a>(cx: Ctx) -> &'a SpaceBridgeState {
    // SAFETY: projection of live context state.
    unsafe { &(*crate::state::state(cx)).space_bridge }
}

fn define_frozen(cx: Ctx, obj: Raw, key: &str, value: V) -> R<()> {
    let Ok(name) = CString::new(key) else {
        return Err(Throw);
    };
    // SAFETY: live context and object; `JS_DefinePropertyValueStr` takes ownership of `value.take()`.
    let rc = unsafe {
        qjs::JS_DefinePropertyValueStr(
            cx,
            obj,
            name.as_ptr(),
            value.take(),
            qjs::JS_PROP_ENUMERABLE as i32,
        )
    };
    if rc < 0 { Err(Throw) } else { Ok(()) }
}

/// Installs the frozen `globalThis.SpaceBridge` object for a plugin sandbox.
pub(crate) fn install(cx: &RqCtx<'_>, sink: Arc<dyn SpaceBridgeSink>) -> rquickjs::Result<()> {
    let raw = cx.as_raw().as_ptr();
    *bridge_state(raw).sink.borrow_mut() = Some(sink);
    let obj = js::new_object(raw).map_err(|_| rquickjs::Error::Exception)?;
    let add = |name: &str, f: fn(Ctx, &[V], Args<'_>) -> R<V>| -> rquickjs::Result<()> {
        let func = closure(raw, Vec::new(), f).map_err(|_| rquickjs::Error::Exception)?;
        define_frozen(raw, obj.raw(), name, func).map_err(|_| rquickjs::Error::Exception)
    };
    add("postMessage", post_message)?;
    add("postBinary", post_binary)?;
    add("onMessage", on_message)?;
    add("onBinary", on_binary)?;
    let global = js::global(raw);
    let freeze = js::get(raw, global.raw(), "Object")
        .and_then(|o| js::get(raw, o.raw(), "freeze"))
        .map_err(|_| rquickjs::Error::Exception)?;
    let _ = js::call(raw, freeze.raw(), UNDEFINED, &[obj.raw()])
        .map_err(|_| rquickjs::Error::Exception)?;
    define_frozen(raw, global.raw(), "SpaceBridge", obj).map_err(|_| rquickjs::Error::Exception)
}

fn post_message(cx: Ctx, _: &[V], args: Args<'_>) -> R<V> {
    let Some(sink) = bridge_state(cx).sink.borrow().clone() else {
        return Ok(V::own(cx, UNDEFINED));
    };
    let raw_arg = args.get(0);
    // SAFETY: `raw_arg` is a live borrowed JSValue; dup so Value owns a ref.
    let json = unsafe {
        let rq_cx = RqCtx::from_raw(std::ptr::NonNull::new_unchecked(cx));
        let val = rquickjs::Value::from_raw(rq_cx, qjs::JS_DupValue(cx, raw_arg));
        crate::protocol::to_json(&val)
    }
    .map_err(|e| match e {
        rquickjs::Error::Exception => Throw,
        other => range_error(cx, &format!("SpaceBridge.postMessage: {other}")),
    })?;
    sink.post_message(json);
    Ok(V::own(cx, UNDEFINED))
}

fn post_binary(cx: Ctx, _: &[V], args: Args<'_>) -> R<V> {
    let Some(sink) = bridge_state(cx).sink.borrow().clone() else {
        return Ok(V::own(cx, UNDEFINED));
    };
    let bytes = match js::buffer_source_bounded(cx, args.get(0), MAX_SPACE_BINARY_BYTES) {
        None => {
            return Err(type_error(
                cx,
                "SpaceBridge.postBinary: expected a Uint8Array, ArrayBufferView, or ArrayBuffer",
            ));
        }
        Some(Err(len)) => {
            return Err(range_error(
                cx,
                &format!(
                    "SpaceBridge.postBinary: frame of {len} bytes exceeds limit of {MAX_SPACE_BINARY_BYTES} bytes"
                ),
            ));
        }
        Some(Ok(bytes)) => bytes,
    };
    sink.post_binary(bytes);
    Ok(V::own(cx, UNDEFINED))
}

fn on_message(cx: Ctx, _: &[V], args: Args<'_>) -> R<V> {
    let cb = args.get(0);
    if !js::is_function(cx, cb) {
        return Err(type_error(
            cx,
            "SpaceBridge.onMessage: handler must be a function",
        ));
    }
    let state = bridge_state(cx);
    let id = state.next_id.get().wrapping_add(1).max(1);
    state.next_id.set(id);
    let had_listeners = !state.message_listeners.borrow().is_empty();
    state.message_listeners.borrow_mut().push(Listener {
        id,
        f: V::dup(cx, cb),
    });
    if !had_listeners && !state.message_inbox.borrow().is_empty() {
        let queued: Vec<JsonValue> = state.message_inbox.borrow_mut().drain().collect();
        for data in queued {
            // Listener throws are handled inside delivery. Only JSON conversion can fail here.
            if deliver_message(cx, &data).is_err() {
                js::report_exception(cx);
            }
        }
    }
    closure(cx, Vec::new(), move |cx, _, _| {
        bridge_state(cx)
            .message_listeners
            .borrow_mut()
            .retain(|l| l.id != id);
        Ok(V::own(cx, UNDEFINED))
    })
}

fn on_binary(cx: Ctx, _: &[V], args: Args<'_>) -> R<V> {
    let cb = args.get(0);
    if !js::is_function(cx, cb) {
        return Err(type_error(
            cx,
            "SpaceBridge.onBinary: handler must be a function",
        ));
    }
    let state = bridge_state(cx);
    let id = state.next_id.get().wrapping_add(1).max(1);
    state.next_id.set(id);
    let had_listeners = !state.binary_listeners.borrow().is_empty();
    state.binary_listeners.borrow_mut().push(Listener {
        id,
        f: V::dup(cx, cb),
    });
    if !had_listeners && !state.binary_inbox.borrow().is_empty() {
        let queued: Vec<Vec<u8>> = state.binary_inbox.borrow_mut().drain().collect();
        for bytes in queued {
            // Listener throws are handled inside delivery. Only Uint8Array allocation can fail here.
            if deliver_binary(cx, &bytes).is_err() {
                js::report_exception(cx);
            }
        }
    }
    closure(cx, Vec::new(), move |cx, _, _| {
        bridge_state(cx)
            .binary_listeners
            .borrow_mut()
            .retain(|l| l.id != id);
        Ok(V::own(cx, UNDEFINED))
    })
}

/// Delivers a parent-sent JSON message to guest `SpaceBridge.onMessage` listeners,
/// or buffers it in the bounded inbox if no listener is registered yet.
pub(crate) fn deliver_message(cx: Ctx, data: &JsonValue) -> R<()> {
    let state = bridge_state(cx);
    let listeners: Vec<V> = state
        .message_listeners
        .borrow()
        .iter()
        .map(|l| V::dup(cx, l.f.raw()))
        .collect();
    if listeners.is_empty() {
        state.message_inbox.borrow_mut().push(data.clone());
        return Ok(());
    }
    let js_val = V::checked(cx, crate::host::json_to_js(cx, data))?;
    for listener in listeners {
        let threw = crate::reactive::call_listener(cx, listener.raw(), js_val.raw());
        let failed = crate::reactive::finish_listener(cx);
        if threw || failed {
            // A handler's error reports and goes on, as the DOM dispatch
            // reports a listener that threw (`web::event`): the listeners
            // after it still hear the message.
            js::report_exception(cx);
        }
    }
    Ok(())
}

/// Delivers a parent-sent raw binary frame to guest `SpaceBridge.onBinary` listeners
/// as a native `Uint8Array`, or buffers it in the bounded inbox if no listener is registered yet.
pub(crate) fn deliver_binary(cx: Ctx, bytes: &[u8]) -> R<()> {
    let state = bridge_state(cx);
    let listeners: Vec<V> = state
        .binary_listeners
        .borrow()
        .iter()
        .map(|l| V::dup(cx, l.f.raw()))
        .collect();
    if listeners.is_empty() {
        state.binary_inbox.borrow_mut().push(bytes.to_vec());
        return Ok(());
    }
    for listener in listeners {
        let arr = js::uint8_array(cx, bytes)?;
        let threw = crate::reactive::call_listener(cx, listener.raw(), arr.raw());
        let failed = crate::reactive::finish_listener(cx);
        if threw || failed {
            // As in `deliver_message`: the error reports and the listeners
            // after it still hear the frame.
            js::report_exception(cx);
        }
    }
    Ok(())
}
