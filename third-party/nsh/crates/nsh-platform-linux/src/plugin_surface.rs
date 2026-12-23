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

//! Native GTK 4 embedding of an isolated `<PluginSurface>` sub-surface.

use std::rc::{Rc, Weak};
#[cfg(feature = "js")]
use std::sync::Arc;

use gtk::prelude::*;
use gtk4 as gtk;
#[cfg(feature = "js")]
use nsh_core::space_bridge::SpaceBridgeSink;
use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, PluginSurfaceProps, Size, geometry::Points,
    platform::Environment,
};
#[cfg(feature = "js")]
use nsh_engine::EngineControl;
use nsh_engine::Tokens;

use crate::{AppOptions, AppView, surface::Surface, view::NshView};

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
    env
}

/// Native host for one `<PluginSurface>` node on Linux.
pub(crate) struct PluginSurfaceHost {
    id: NodeId,
    parent: Weak<Surface>,
    app_view: Rc<AppView>,
    props: Option<PluginSurfaceProps>,
    running: bool,
    attempted: bool,
    props_dirty: bool,
    size: Size<Points>,
}

impl PluginSurfaceHost {
    pub(crate) fn new(surface: &Rc<Surface>, view: &NshView) -> Self {
        let frame = view.state().frame;
        let options = AppOptions {
            size: (
                frame.size.width.0.max(0.0) as i32,
                frame.size.height.0.max(0.0) as i32,
            ),
            ..AppOptions::default()
        };
        let app_view = AppView::new_plugin_child(options);
        *app_view.surface().host_tokens.borrow_mut() = surface.host_tokens.borrow().clone();
        app_view
            .surface()
            .set_environment(child_environment(surface.environment.get(), frame.size));
        let id = view.id();
        let parent = Rc::downgrade(surface);
        let parent_for_err = parent.clone();
        app_view
            .surface()
            .set_error_handler(Box::new(move |message| {
                if let Some(parent) = parent_for_err.upgrade() {
                    parent.control(|c| {
                        c.dispatch_event(
                            id,
                            EventKind::Error,
                            EventPayload::Error {
                                message: message.to_owned(),
                            },
                        );
                    });
                }
            }));
        crate::native::fill(view, &app_view.widget());
        Self {
            id,
            parent,
            app_view,
            props: None,
            running: false,
            attempted: false,
            props_dirty: false,
            size: frame.size,
        }
    }

    pub(crate) fn widget(&self) -> gtk::Widget {
        self.app_view.widget()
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
        self.attempted = false;
        self.app_view.stop();
    }

    pub(crate) fn reconcile(&mut self, attached: bool, size: Size<Points>) {
        if !attached {
            if self.running || self.attempted {
                self.detach();
            }
            return;
        }
        let valid_size = size.width.0 > 0.0 && size.height.0 > 0.0;
        let size_changed = valid_size && size != self.size;
        if valid_size {
            self.size = size;
        }
        let has_source = self.props.as_ref().is_some_and(|p| p.source.is_some());
        if !has_source {
            if self.running || self.attempted {
                self.detach();
            }
            self.props_dirty = false;
            return;
        }
        if !self.attempted || self.props_dirty {
            self.props_dirty = false;
            self.attempted = true;
            self.start_child();
            return;
        }
        if self.running && size_changed {
            self.apply_size(self.size);
        }
    }

    fn start_child(&mut self) {
        let Some(props) = self.props.as_ref() else {
            return;
        };
        self.running = false;
        #[cfg(not(feature = "js"))]
        {
            self.emit_error("plugin surface requires the `js` feature".into());
        }
        #[cfg(feature = "js")]
        {
            let Some(parent) = self.parent.upgrade() else {
                return;
            };
            let mut parent_control = None;
            parent.control(|c| parent_control = Some(c.clone()));
            let Some(parent_control) = parent_control else {
                return;
            };
            let bridge: Arc<dyn SpaceBridgeSink> = Arc::new(ParentBridgeSink {
                control: parent_control.clone(),
                id: self.id,
            });
            let ready_control = parent_control.clone();
            let ready_id = self.id;
            let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                ready_control.dispatch_event(ready_id, EventKind::Ready, EventPayload::None);
            });
            let env = child_environment(parent.environment.get(), self.size);
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                props,
                self.size,
                env,
                vec![nsh_base::registry()],
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => {
                    *self.app_view.surface().host_tokens.borrow_mut() =
                        parent.host_tokens.borrow().clone();
                    self.app_view.surface().set_environment(env);
                    match self.app_view.try_load_with_config(config) {
                        Ok(()) => {
                            self.running = true;
                        }
                        Err(message) => {
                            self.app_view.stop();
                            self.emit_error(message);
                        }
                    }
                }
                Err(message) => {
                    self.app_view.stop();
                    self.emit_error(message);
                }
            }
        }
    }

    fn apply_size(&self, size: Size<Points>) {
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.app_view
                .surface()
                .assume_size(size.width.0, size.height.0);
            if let Some(parent) = self.parent.upgrade() {
                self.app_view
                    .surface()
                    .set_environment(child_environment(parent.environment.get(), size));
            }
        }
    }

    pub(crate) fn send_message(&self, data: JsonValue) {
        self.app_view
            .surface()
            .control(|c| c.send_space_message(data));
    }

    pub(crate) fn send_binary(&self, bytes: Vec<u8>) {
        self.app_view
            .surface()
            .control(|c| c.send_space_binary(bytes));
    }

    pub(crate) fn resized(&mut self, size: Size<Points>) {
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.size = size;
            if self.running {
                self.apply_size(size);
            }
        }
    }

    pub(crate) fn sync_environment(&self, env: Environment) {
        self.app_view
            .surface()
            .set_environment(child_environment(env, self.size));
    }

    pub(crate) fn sync_tokens(&self, tokens: Option<Tokens>) {
        *self.app_view.surface().host_tokens.borrow_mut() = tokens.clone();
        self.app_view.surface().control(|c| c.set_tokens(tokens));
    }

    fn emit_error(&self, message: String) {
        if let Some(parent) = self.parent.upgrade() {
            parent.control(|c| {
                c.dispatch_event(self.id, EventKind::Error, EventPayload::Error { message });
            });
        }
    }
}

impl Drop for PluginSurfaceHost {
    fn drop(&mut self) {
        self.app_view.stop();
        let widget = self.app_view.widget();
        if widget.parent().is_some() {
            widget.unparent();
        }
    }
}
