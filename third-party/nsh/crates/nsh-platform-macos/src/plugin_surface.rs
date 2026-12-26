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

//! Native AppKit embedding of an isolated `<PluginSurface>` sub-surface.
//!
//! Each `<PluginSurface>` owns a child [`AppView`] running its own sandboxed
//! engine and QuickJS VM, embedded directly inside the parent [`NshView`] so
//! layout, clipping, corner radii, theme tokens, input dispatch, and teardown
//! work natively through AppKit and Core Animation.

use std::rc::{Rc, Weak};
#[cfg(feature = "js")]
use std::sync::Arc;

#[cfg(feature = "js")]
use nsh_core::space_bridge::SpaceBridgeSink;
use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, PluginSurfaceProps, Size, geometry::Points,
    platform::Environment,
};
#[cfg(feature = "js")]
use nsh_engine::EngineControl;
use nsh_engine::Tokens;
use objc2_app_kit::NSView;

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

/// Native host for one `<PluginSurface>` node on macOS.
pub(crate) struct PluginSurfaceHost {
    id: NodeId,
    parent: Weak<Surface>,
    app_view: Rc<AppView>,
    /// Latest props retained across `Remove` -> `Insert` re-attachments.
    props: Option<PluginSurfaceProps>,
    /// Whether `app_view` is currently running a child engine.
    running: bool,
    /// Set when `self.props` changed and needs a fresh child load.
    props_dirty: bool,
    /// Last laid-out bounds size of this `<PluginSurface>`.
    size: Size<Points>,
}

impl PluginSurfaceHost {
    /// Creates an empty embedded child [`AppView`] filling `view`.
    pub(crate) fn new(surface: &Rc<Surface>, view: &NshView) -> Self {
        let frame = view.state().frame;
        let options = AppOptions {
            size: (
                frame.size.width.0.max(0.0) as i32,
                frame.size.height.0.max(0.0) as i32,
            ),
            transparent: true,
            ..AppOptions::default()
        };
        let app_view = AppView::new(surface.mtm, options);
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
        crate::native::fill(view, &app_view.view());
        Self {
            id,
            parent,
            app_view,
            props: None,
            running: false,
            props_dirty: false,
            size: frame.size,
        }
    }

    /// Whether `candidate` is this plugin surface's embedded container.
    pub(crate) fn is(&self, candidate: &NSView) -> bool {
        std::ptr::eq(&*self.app_view.view(), candidate)
    }

    /// The embedded child container view inside this `<PluginSurface>`'s host view.
    pub(crate) fn container(&self) -> objc2::rc::Retained<NSView> {
        self.app_view.view()
    }

    /// Records updated `<PluginSurface>` props. Actual start/reload happens in
    /// [`Self::reconcile`] at end-of-batch once attachment and laid-out size
    /// are known (or immediately if a bridge command arrives in the same batch).
    pub(crate) fn set(&mut self, props: &PluginSurfaceProps, size: Size<Points>) {
        if self.props.as_ref() != Some(props) {
            self.props = Some(props.clone());
            self.props_dirty = true;
        }
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.size = size;
        }
    }

    /// Immediately stops the child engine/VM on `Remove` or modal fade-out
    /// (without waiting for `Delete`, JS GC, or removal animations), while
    /// retaining `self.props` so a later `Insert` cleanly restarts the plugin.
    pub(crate) fn detach(&mut self) {
        self.running = false;
        crate::pointer_lock::unlock_surface(self.app_view.surface());
        self.app_view.stop();
    }

    /// Reconciles attachment, laid-out viewport size, and props without
    /// cloning `props.source` on steady-state batches or bridge commands.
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

    fn start_child(&mut self) {
        if self.props.is_none() {
            return;
        }
        self.running = true;
        #[cfg(not(feature = "js"))]
        {
            self.emit_error("plugin surface requires the `js` feature".into());
        }
        #[cfg(feature = "js")]
        {
            let Some(props) = self.props.as_ref() else {
                return;
            };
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
            let mut registry = nsh_base::registry();
            if let Some(media) = &props.media {
                registry.gpu_renderer_source(nsh_core::gpu::MEDIA_SURFACE, media.clone());
            }
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                props,
                self.size,
                env,
                vec![registry],
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => {
                    *self.app_view.surface().host_tokens.borrow_mut() =
                        parent.host_tokens.borrow().clone();
                    self.app_view.surface().set_environment(env);
                    self.app_view.load_with_config(config);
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
            self.app_view.surface().resized(size.width.0, size.height.0);
            if let Some(parent) = self.parent.upgrade() {
                self.app_view
                    .surface()
                    .set_environment(child_environment(parent.environment.get(), size));
            }
        }
    }

    /// Forwards a parent `postMessage(json)` command to the child VM.
    pub(crate) fn send_message(&self, data: JsonValue) {
        self.app_view
            .surface()
            .control(|c| c.send_space_message(data));
    }

    /// Forwards a parent `postBinary(Uint8Array)` command to the child VM.
    pub(crate) fn send_binary(&self, bytes: Vec<u8>) {
        self.app_view
            .surface()
            .control(|c| c.send_space_binary(bytes));
    }

    /// Propagates the laid-out viewport size into the child surface.
    pub(crate) fn resized(&mut self, size: Size<Points>) {
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            self.size = size;
            if self.running {
                self.apply_size(size);
            }
        }
    }

    /// Propagates parent environment updates (color scheme, locale, scale),
    /// preserving this child surface's own laid-out `env.window`.
    pub(crate) fn sync_environment(&self, env: Environment) {
        self.app_view
            .surface()
            .set_environment(child_environment(env, self.size));
    }

    /// Propagates parent theme token overrides into the child surface.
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
        // Stop the child engine thread and reclaim its QuickJS VM immediately
        // before detaching the embedded container view.
        self.app_view.stop();
        self.app_view.view().removeFromSuperview();
    }
}
