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

//! Native Win32 embedding of an isolated `<PluginSurface>` sub-surface.

#[cfg(feature = "js")]
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

#[cfg(feature = "js")]
use nsh_core::space_bridge::SpaceBridgeSink;
use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, PluginSurfaceProps, Size, geometry::Points,
    platform::Environment,
};
#[cfg(feature = "js")]
use nsh_engine::EngineControl;
use nsh_engine::Tokens;
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{DestroyWindow, IsWindow, SW_HIDE, ShowWindow},
};

use crate::{
    AppOptions, AppView,
    native::Placement,
    surface::Surface,
    view::{Hosted, NshView, WeakView},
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
    env
}

struct State {
    app_view: Option<Rc<AppView>>,
    props: Option<PluginSurfaceProps>,
    running: bool,
    props_dirty: bool,
    size: Size<Points>,
}

/// Native host for one `<PluginSurface>` node on Windows.
pub(crate) struct PluginSurfaceHost {
    id: NodeId,
    parent: Weak<Surface>,
    view: WeakView,
    parent_hwnd: Cell<Option<HWND>>,
    placement: Placement,
    closed: Cell<bool>,
    state: RefCell<State>,
}

impl PluginSurfaceHost {
    pub(crate) fn new(surface: &Rc<Surface>, view: &NshView) -> Rc<Self> {
        let frame = view.state().frame;
        Rc::new(Self {
            id: view.id(),
            parent: Rc::downgrade(surface),
            view: view.downgrade(),
            parent_hwnd: Cell::new(None),
            placement: Placement::default(),
            closed: Cell::new(false),
            state: RefCell::new(State {
                app_view: None,
                props: None,
                running: false,
                props_dirty: false,
                size: frame.size,
            }),
        })
    }

    pub(crate) fn id(&self) -> NodeId {
        self.id
    }

    pub(crate) fn view(&self) -> Option<NshView> {
        self.view.upgrade()
    }

    fn ensure_app_view(&self, parent: &Rc<Surface>, owner: HWND) -> Option<Rc<AppView>> {
        if self.closed.get() {
            return None;
        }
        if let Some(existing) = self.state.borrow().app_view.clone() {
            return Some(existing);
        }
        let size = self.state.borrow().size;
        let options = AppOptions {
            size: (size.width.0.max(1.0) as i32, size.height.0.max(1.0) as i32),
            ..AppOptions::default()
        };
        let parent_hwnd = (!owner.is_invalid()).then_some(owner);
        let app_view = match AppView::new(parent_hwnd, options) {
            Ok(view) => view,
            Err(err) => {
                log::error!("plugin surface: failed to create child window: {err}");
                self.emit_error(format!("failed to create plugin window: {err}"));
                return None;
            }
        };
        if let Some(owner) = parent_hwnd {
            self.parent_hwnd.set(Some(owner));
        }
        *app_view.surface().host_tokens.borrow_mut() = parent.host_tokens.borrow().clone();
        app_view
            .surface()
            .set_environment(child_environment(parent.environment.get(), size));
        let id = self.id;
        let parent_weak = self.parent.clone();
        app_view
            .surface()
            .set_error_handler(Box::new(move |message| {
                if let Some(parent) = parent_weak.upgrade() {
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
        // SAFETY: hide until the parent frame places and clips the child HWND.
        unsafe {
            let _ = ShowWindow(app_view.hwnd(), SW_HIDE);
        }
        self.state.borrow_mut().app_view = Some(app_view.clone());
        Some(app_view)
    }

    pub(crate) fn set(&self, props: &PluginSurfaceProps, size: Size<Points>) {
        let mut st = self.state.borrow_mut();
        if st.props.as_ref() != Some(props) {
            st.props = Some(props.clone());
            st.props_dirty = true;
        }
        if size.width.0 > 0.0 && size.height.0 > 0.0 {
            st.size = size;
        }
    }

    pub(crate) fn detach(&self) {
        let app_view = {
            let mut st = self.state.borrow_mut();
            st.running = false;
            st.app_view.clone()
        };
        if let Some(app_view) = app_view {
            app_view.stop();
            // SAFETY: plain hide on a live child HWND owned by `app_view`.
            unsafe {
                let _ = ShowWindow(app_view.hwnd(), SW_HIDE);
            }
            self.placement.clear();
        }
    }

    pub(crate) fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let app_view = {
            let mut st = self.state.borrow_mut();
            st.running = false;
            st.app_view.take()
        };
        self.placement.clear();
        self.parent_hwnd.set(None);
        if let Some(app_view) = app_view {
            app_view.stop();
            let hwnd = app_view.hwnd();
            // SAFETY: destroys the child HWND owned exclusively by this plugin host.
            unsafe {
                if !hwnd.is_invalid() && IsWindow(Some(hwnd)).as_bool() {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    pub(crate) fn reconcile(&self, attached: bool, size: Size<Points>) {
        if self.closed.get() || !attached {
            if self.state.borrow().running {
                self.detach();
            }
            return;
        }
        let (should_start, size_changed, next_size) = {
            let mut st = self.state.borrow_mut();
            let valid_size = size.width.0 > 0.0 && size.height.0 > 0.0;
            let size_changed = valid_size && size != st.size;
            if valid_size {
                st.size = size;
            }
            let has_source = st.props.as_ref().is_some_and(|p| p.source.is_some());
            if !has_source {
                let was_running = st.running;
                st.props_dirty = false;
                drop(st);
                if was_running {
                    self.detach();
                }
                return;
            }
            let start = !st.running || st.props_dirty;
            if start {
                st.props_dirty = false;
            }
            (start, size_changed, st.size)
        };
        if should_start {
            self.start_child();
        } else if size_changed {
            self.apply_size(next_size);
        }
    }

    fn start_child(&self) {
        let Some(parent) = self.parent.upgrade() else {
            return;
        };
        let props = match self.state.borrow().props.clone() {
            Some(p) => p,
            None => return,
        };
        let size = self.state.borrow().size;
        let owner = self
            .view
            .upgrade()
            .map(|v| crate::app_window::hwnd_showing(&parent, &v))
            .unwrap_or_else(|| parent.hwnd());
        let Some(app_view) = self.ensure_app_view(&parent, owner) else {
            return;
        };
        self.state.borrow_mut().running = true;
        #[cfg(not(feature = "js"))]
        {
            let _ = (props, size, app_view);
            self.emit_error("plugin surface requires the `js` feature".into());
        }
        #[cfg(feature = "js")]
        {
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
            let env = child_environment(parent.environment.get(), size);
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                &props,
                size,
                env,
                vec![nsh_base::registry()],
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => {
                    *app_view.surface().host_tokens.borrow_mut() =
                        parent.host_tokens.borrow().clone();
                    app_view.surface().set_environment(env);
                    app_view.load_with_config(config);
                    if let Some(view) = self.view.upgrade() {
                        view.changed();
                    }
                }
                Err(message) => {
                    app_view.stop();
                    self.state.borrow_mut().running = false;
                    self.emit_error(message);
                }
            }
        }
    }

    fn apply_size(&self, size: Size<Points>) {
        if size.width.0 <= 0.0 || size.height.0 <= 0.0 {
            return;
        }
        let Some(app_view) = self.state.borrow().app_view.clone() else {
            return;
        };
        if let Some(parent) = self.parent.upgrade() {
            let scale = parent.environment.get().pixel_ratio.max(1.0);
            let px_w = (size.width.0 * scale).round().max(1.0) as u32;
            let px_h = (size.height.0 * scale).round().max(1.0) as u32;
            app_view.surface().resized((px_w, px_h), scale);
            app_view
                .surface()
                .set_environment(child_environment(parent.environment.get(), size));
        }
    }

    pub(crate) fn send_message(&self, data: JsonValue) {
        if let Some(app_view) = self.state.borrow().app_view.clone() {
            app_view.surface().control(|c| c.send_space_message(data));
        }
    }

    pub(crate) fn send_binary(&self, bytes: Vec<u8>) {
        if let Some(app_view) = self.state.borrow().app_view.clone() {
            app_view.surface().control(|c| c.send_space_binary(bytes));
        }
    }

    pub(crate) fn resized(&self, size: Size<Points>) {
        if size.width.0 <= 0.0 || size.height.0 <= 0.0 {
            return;
        }
        let running = {
            let mut st = self.state.borrow_mut();
            st.size = size;
            st.running
        };
        if running {
            self.apply_size(size);
        }
    }

    pub(crate) fn sync_environment(&self, env: Environment) {
        let (app_view, size) = {
            let st = self.state.borrow();
            (st.app_view.clone(), st.size)
        };
        if let Some(app_view) = app_view {
            app_view
                .surface()
                .set_environment(child_environment(env, size));
        }
    }

    pub(crate) fn sync_tokens(&self, tokens: Option<Tokens>) {
        if let Some(app_view) = self.state.borrow().app_view.clone() {
            *app_view.surface().host_tokens.borrow_mut() = tokens.clone();
            app_view.surface().control(|c| c.set_tokens(tokens));
        }
    }

    pub(crate) fn reparent_if_closing(&self, closing_hwnd: HWND, main: HWND) {
        if self.parent_hwnd.get() != Some(closing_hwnd) {
            return;
        }
        let hwnd = self.state.borrow().app_view.as_ref().map(|v| v.hwnd());
        let reparented =
            hwnd.is_some_and(|child| !main.is_invalid() && crate::native::adopt(main, child));
        self.parent_hwnd.set(reparented.then_some(main));
        self.placement.clear();
    }

    fn emit_error(&self, message: String) {
        if let Some(parent) = self.parent.upgrade() {
            parent.control(|c| {
                c.dispatch_event(self.id, EventKind::Error, EventPayload::Error { message });
            });
        }
    }
}

impl Hosted for PluginSurfaceHost {
    fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

    fn placed_in(&self, owner: HWND, rect: Option<RECT>) {
        if self.closed.get() {
            return;
        }
        let Some(surface) = self.parent.upgrade() else {
            return;
        };
        let (app_view, running) = {
            let st = self.state.borrow();
            (st.app_view.clone(), st.running)
        };
        let Some(app_view) = app_view else {
            return;
        };
        let hwnd = app_view.hwnd();
        if rect.is_none() || !running {
            if self.parent_hwnd.get() != Some(owner) {
                return;
            }
            self.placement.apply(&surface, owner, None, hwnd, None);
            return;
        }
        let Some(view) = self.view.upgrade().filter(NshView::attached) else {
            return;
        };
        let parent = crate::app_window::hwnd_showing(&surface, &view);
        if parent != owner {
            return;
        }
        if self.parent_hwnd.get() != Some(parent) {
            if !crate::native::adopt(parent, hwnd) {
                self.placement.clear();
                return;
            }
            self.parent_hwnd.set(Some(parent));
            self.placement.clear();
        }
        self.placement
            .apply(&surface, owner, Some(&view), hwnd, rect);
    }

    fn placed(&self, rect: Option<RECT>) {
        let owner = self
            .parent
            .upgrade()
            .and_then(|s| {
                self.view
                    .upgrade()
                    .map(|v| crate::app_window::hwnd_showing(&s, &v))
            })
            .or_else(|| self.parent_hwnd.get())
            .unwrap_or_default();
        self.placed_in(owner, rect);
    }
}

impl Drop for PluginSurfaceHost {
    fn drop(&mut self) {
        self.close();
    }
}
