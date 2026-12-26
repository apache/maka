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

//! Native Android embedding of an isolated `<PluginSurface>` sub-surface.

#[cfg(feature = "js")]
use std::sync::Arc;

use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{jfloat, jint, jlong},
};
#[cfg(feature = "js")]
use nsh_core::space_bridge::SpaceBridgeSink;
use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, PluginSurfaceLimits, PluginSurfaceProps, Size,
    geometry::{Points, px},
    platform::Environment,
};
#[cfg(feature = "js")]
use nsh_engine::EngineControl;

use crate::host::host;

#[cfg(feature = "js")]
struct ParentBridgeSink {
    control: EngineControl,
    id: NodeId,
}

#[cfg(feature = "js")]
impl SpaceBridgeSink for ParentBridgeSink {
    fn post_message(&self, data: JsonValue) {
        self.control
            .dispatch_event(self.id, EventKind::Message, EventPayload::Json(data));
    }

    fn post_binary(&self, bytes: Vec<u8>) {
        self.control
            .dispatch_event(self.id, EventKind::Binary, EventPayload::Binary(bytes));
    }
}

pub(crate) fn child_environment(parent_env: Environment, size: Size<Points>) -> Environment {
    let mut env = parent_env;
    env.window = size;
    env.safe_area = Default::default();
    env
}

fn opt_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Option<String> {
    if value.is_null() {
        return None;
    }
    env.get_string(value).ok().map(String::from)
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pluginStart<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    parent_handle: jlong,
    id: jint,
    child_handle: jlong,
    source: JString<'local>,
    content_hash: JString<'local>,
    heap_mb: jint,
    stack_kb: jint,
    cpu_budget_ms: jint,
    width_dp: jfloat,
    height_dp: jfloat,
) {
    if parent_handle == 0 || child_handle == 0 {
        return;
    }
    // SAFETY: Java passes live parent and child NshView handles.
    let parent = unsafe { host(parent_handle) };
    // SAFETY: Java passes live parent and child NshView handles.
    let child = unsafe { host(child_handle) };
    let node_id = id as NodeId;
    let source = opt_jstring(&mut env, &source);
    let content_hash = opt_jstring(&mut env, &content_hash);
    let props = PluginSurfaceProps {
        source,
        content_hash,
        media: None,
        limits: PluginSurfaceLimits {
            heap_mb: (heap_mb >= 0).then_some(heap_mb as u32),
            stack_kb: (stack_kb >= 0).then_some(stack_kb as u32),
            cpu_budget_ms: (cpu_budget_ms >= 0).then_some(cpu_budget_ms as u32),
        },
    };
    let size = Size::new(px(width_dp.max(0.0)), px(height_dp.max(0.0)));
    let Some(parent_control) = parent.control() else {
        return;
    };
    child.set_plugin_error_target(Some((parent_control.clone(), node_id)));
    parent.register_plugin_child(node_id, child.clone());
    #[cfg(not(feature = "js"))]
    {
        let _ = (props, size);
        parent_control.dispatch_event(
            node_id,
            EventKind::Error,
            EventPayload::Error {
                message: "plugin surface requires the `js` feature".into(),
            },
        );
    }
    #[cfg(feature = "js")]
    {
        let bridge: Arc<dyn SpaceBridgeSink> = Arc::new(ParentBridgeSink {
            control: parent_control.clone(),
            id: node_id,
        });
        let ready_control = parent_control.clone();
        let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            ready_control.dispatch_event(node_id, EventKind::Ready, EventPayload::None);
        });
        let child_env = child_environment(parent.current_environment(), size);
        match nsh_engine::plugin_surface::prepare_plugin_surface(
            &props,
            size,
            child_env,
            vec![nsh_base::registry()],
            bridge,
            Some(on_ready),
        ) {
            Ok(config) => {
                child.set_host_tokens_from_parent(parent.current_host_tokens());
                child.set_viewport_and_environment(size, child_env);
                child.load_with_config(config);
            }
            Err(message) => {
                child.stop();
                parent_control.dispatch_event(
                    node_id,
                    EventKind::Error,
                    EventPayload::Error { message },
                );
            }
        }
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pluginStop(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    parent_handle: jlong,
    id: jint,
    child_handle: jlong,
) {
    if parent_handle != 0 {
        // SAFETY: live parent handle passed by Java.
        let parent = unsafe { host(parent_handle) };
        parent.unregister_plugin_child(id as NodeId);
    }
    if child_handle != 0 {
        // SAFETY: live child handle passed by Java.
        let child = unsafe { host(child_handle) };
        child.stop();
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pluginResize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    parent_handle: jlong,
    child_handle: jlong,
    width_dp: jfloat,
    height_dp: jfloat,
) {
    if child_handle == 0 || width_dp <= 0.0 || height_dp <= 0.0 {
        return;
    }
    // SAFETY: live child handle passed by Java.
    let child = unsafe { host(child_handle) };
    let size = Size::new(px(width_dp), px(height_dp));
    let env = if parent_handle != 0 {
        // SAFETY: live parent handle passed by Java.
        let parent = unsafe { host(parent_handle) };
        child_environment(parent.current_environment(), size)
    } else {
        child_environment(child.current_environment(), size)
    };
    child.resize_plugin(size, env);
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pluginSendMessage<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    child_handle: jlong,
    json: JString<'local>,
) {
    if child_handle == 0 || json.is_null() {
        return;
    }
    let Ok(text) = env.get_string(&json) else {
        return;
    };
    let Ok(data) = serde_json::from_str::<JsonValue>(&String::from(text)) else {
        return;
    };
    // SAFETY: live child handle passed by Java.
    let child = unsafe { host(child_handle) };
    if let Some(control) = child.control() {
        control.send_space_message(data);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pluginSendBinary<'local>(
    env: JNIEnv<'local>,
    _: JClass<'local>,
    child_handle: jlong,
    data: JByteArray<'local>,
) {
    if child_handle == 0 || data.is_null() {
        return;
    }
    let Ok(bytes) = env.convert_byte_array(data) else {
        return;
    };
    // SAFETY: live child handle passed by Java.
    let child = unsafe { host(child_handle) };
    if let Some(control) = child.control() {
        control.send_space_binary(bytes);
    }
}
