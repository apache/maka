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

//! Native UIKit embedding of an isolated `<PluginSurface>` sub-surface.

#[cfg(feature = "js")]
use std::sync::Arc;

#[cfg(feature = "js")]
use nsh_core::space_bridge::SpaceBridgeSink;
use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, PluginSurfaceProps, Size, geometry::Points,
    platform::Environment,
};
use nsh_engine::{EngineControl, Tokens};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_ui_kit::{UIColor, UIView, UIViewAutoresizing};

use crate::{
    native_view::NshView,
    surface::{Surface, SurfaceOptions},
};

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

fn child_environment(parent_env: Environment, size: Size<Points>) -> Environment {
    let mut env = parent_env;
    env.window = size;
    env.safe_area = Default::default();
    env
}

/// Native host for one `<PluginSurface>` node on iOS.
pub(crate) struct PluginSurfaceHost {
    id: NodeId,
    parent_control: EngineControl,
    pub(crate) container: Retained<NshView>,
    surface: Surface,
    props: Option<PluginSurfaceProps>,
    running: bool,
    props_dirty: bool,
    size: Size<Points>,
    parent_env: Environment,
    host_tokens: Option<Tokens>,
}

impl PluginSurfaceHost {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        id: NodeId,
        parent_control: EngineControl,
        parent_env: Environment,
        host_tokens: Option<Tokens>,
    ) -> Self {
        let container = NshView::new(mtm);
        container.setClipsToBounds(true);
        let options = SurfaceOptions {
            cache: nsh_engine::CacheOptions::off(),
            support_dir: None,
            storage: None,
            ui_sets: Some(vec![nsh_base::registry()]),
            ..SurfaceOptions::default()
        };
        let surface = Surface::new_plugin_child(mtm, CGRect::ZERO, options);
        surface
            .view()
            .setBackgroundColor(Some(&UIColor::clearColor()));
        surface.view().setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        surface.set_host_tokens(host_tokens.clone());
        surface.set_environment_override(child_environment(parent_env, Size::default()));
        let err_control = parent_control.clone();
        surface.set_error_handler(move |message| {
            err_control.dispatch_event(
                id,
                EventKind::Error,
                EventPayload::Error {
                    message: message.to_owned(),
                },
            );
        });
        container.addSubview(surface.view());
        Self {
            id,
            parent_control,
            container,
            surface,
            props: None,
            running: false,
            props_dirty: false,
            size: Size::default(),
            parent_env,
            host_tokens,
        }
    }

    pub(crate) fn container_view(&self) -> &UIView {
        &self.container
    }

    pub(crate) fn set(&mut self, props: &PluginSurfaceProps, size: Size<Points>) {
        if self.props.as_ref() != Some(props) {
            self.props = Some(props.clone());
            self.props_dirty = true;
        }
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.size = size;
        }
    }

    pub(crate) fn detach(&mut self) {
        self.running = false;
        self.surface.stop();
    }

    pub(crate) fn reconcile(&mut self, attached: bool, size: Size<Points>) {
        if !attached {
            if self.running {
                self.detach();
            }
            return;
        }
        let valid_size = size.width.0 > 0.0 && size.height.0 > 0.0;
        let size_changed = valid_size && size != self.size;
        if valid_size {
            self.size = size;
            self.sync_child_frame(size);
        }
        let has_source = self.props.as_ref().is_some_and(|p| p.source.is_some());
        if !has_source {
            if self.running {
                self.detach();
            }
            self.props_dirty = false;
            return;
        }
        if !self.running || self.props_dirty {
            self.props_dirty = false;
            self.start_child();
            return;
        }
        if size_changed {
            self.apply_size(self.size);
        }
    }

    fn sync_child_frame(&self, size: Size<Points>) {
        let target = CGRect::new(
            CGPoint::ZERO,
            CGSize::new(f64::from(size.width.0), f64::from(size.height.0)),
        );
        if self.surface.view().frame() != target {
            self.surface.view().setFrame(target);
        }
    }

    fn start_child(&mut self) {
        let Some(props) = self.props.as_ref() else {
            return;
        };
        self.running = true;
        #[cfg(not(feature = "js"))]
        {
            self.emit_error("plugin surface requires the `js` feature".into());
        }
        #[cfg(feature = "js")]
        {
            let bridge: Arc<dyn SpaceBridgeSink> = Arc::new(ParentBridgeSink {
                control: self.parent_control.clone(),
                id: self.id,
            });
            let ready_control = self.parent_control.clone();
            let ready_id = self.id;
            let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                ready_control.dispatch_event(ready_id, EventKind::Ready, EventPayload::None);
            });
            let env = child_environment(self.parent_env, self.size);
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                props,
                self.size,
                env,
                vec![nsh_base::registry()],
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => {
                    self.sync_child_frame(self.size);
                    self.surface.set_host_tokens(self.host_tokens.clone());
                    self.surface.set_environment_override(env);
                    self.surface.load_with_config(config);
                }
                Err(message) => {
                    self.surface.stop();
                    self.emit_error(message);
                }
            }
        }
    }

    fn apply_size(&self, size: Size<Points>) {
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.sync_child_frame(size);
            self.surface.resize_plugin(size);
            self.surface
                .set_environment_override(child_environment(self.parent_env, size));
        }
    }

    pub(crate) fn send_message(&self, data: JsonValue) {
        self.surface.control(|c| c.send_space_message(data));
    }

    pub(crate) fn send_binary(&self, bytes: Vec<u8>) {
        self.surface.control(|c| c.send_space_binary(bytes));
    }

    pub(crate) fn resized(&mut self, size: Size<Points>) {
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.size = size;
            self.sync_child_frame(size);
            if self.running {
                self.apply_size(size);
            }
        }
    }

    pub(crate) fn sync_environment(&mut self, env: Environment) {
        self.parent_env = env;
        self.surface
            .set_environment_override(child_environment(env, self.size));
    }

    pub(crate) fn sync_tokens(&mut self, tokens: Option<Tokens>) {
        self.host_tokens = tokens.clone();
        self.surface.set_host_tokens(tokens);
    }

    fn emit_error(&self, message: String) {
        self.parent_control.dispatch_event(
            self.id,
            EventKind::Error,
            EventPayload::Error { message },
        );
    }
}

impl Drop for PluginSurfaceHost {
    fn drop(&mut self) {
        self.surface.stop();
        self.surface.view().removeFromSuperview();
    }
}
