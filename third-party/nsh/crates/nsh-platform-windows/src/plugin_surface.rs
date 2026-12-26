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

//! DirectComposition embedding of an isolated `<PluginSurface>` sub-surface.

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
    Foundation::HWND,
    Graphics::DirectComposition::IDCompositionVisual2,
    UI::WindowsAndMessaging::{DestroyWindow, HWND_MESSAGE},
};

use crate::{
    AppOptions, AppView,
    compose::{Placement, Portal},
    input::{self, PointerEvent, PointerKind, WheelEvent},
    surface::Surface,
    view::{Hosted, ItemPointer, NshView, WeakView},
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
    props_dirty: bool,
    size: Size<Points>,
}

/// Native host for one `<PluginSurface>` node on Windows.
pub(crate) struct PluginSurfaceHost {
    id: NodeId,
    parent: Weak<Surface>,
    view: WeakView,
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
            closed: Cell::new(false),
            state: RefCell::new(State {
                app_view: None,
                props: None,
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

    fn make_view(&self, parent: &Surface, view: &NshView) -> windows::core::Result<Rc<AppView>> {
        let window = crate::app_window::window_of(parent, view);
        let composition = if window == nsh_core::ROOT_ID {
            parent.compose()?
        } else {
            crate::app_window::compose(parent, window)?.1
        };
        let portal = Portal::new(composition)?;
        let app_view = AppView::new(Some(HWND_MESSAGE), AppOptions::default())?;
        let child = app_view.surface();
        let portal = child.portal.get_or_init(|| portal);
        *child.base.borrow_mut() = Some(portal.subtree());
        crate::text_input::window_focus(child, false);
        let size = self.state.borrow().size;
        *child.host_tokens.borrow_mut() = parent.host_tokens.borrow().clone();
        child.set_environment(child_environment(parent.environment.get(), size));
        let id = self.id;
        let parent_weak = self.parent.clone();
        child.set_error_handler(Box::new(move |message| {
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
        Ok(app_view)
    }

    pub(crate) fn child(&self) -> Option<Rc<Surface>> {
        self.state
            .borrow()
            .app_view
            .as_ref()
            .map(|app| app.surface().clone())
    }

    pub(crate) fn set(&self, props: &PluginSurfaceProps) {
        let mut st = self.state.borrow_mut();
        if st.props.as_ref() != Some(props) {
            st.props = Some(props.clone());
            st.props_dirty = true;
        }
    }

    pub(crate) fn detach(&self) {
        if self.composed()
            && let (Some(parent), Some(view)) = (self.parent.upgrade(), self.view())
        {
            crate::keyboard::blur(&parent, &view);
        }
        let app = self.state.borrow_mut().app_view.take();
        if let Some(app) = app {
            let owner = app.surface().display_hwnd();
            app.surface().portal.get().expect("plugin portal").hidden();
            // SAFETY: this thread owns the message-only HWND. WM_DESTROY
            // stops the engine, ticker and editors before releasing the sink.
            if let Err(err) = unsafe { DestroyWindow(app.hwnd()) } {
                log::error!("plugin surface: cannot destroy dispatcher: {err}");
            }
            drop(app);
            if let Some(parent) = self.parent.upgrade() {
                crate::app_window::invalidate_owner(&parent, owner);
            }
        }
    }

    pub(crate) fn close(&self) {
        self.closed.set(true);
        self.detach();
    }

    pub(crate) fn reconcile(&self, attached: bool, size: Size<Points>) {
        let has_source = self
            .state
            .borrow()
            .props
            .as_ref()
            .is_some_and(|p| p.source.is_some());
        if self.closed.get() || !attached || !has_source {
            self.detach();
            return;
        }
        let Some(parent) = self.parent.upgrade() else {
            return;
        };
        let Some(view) = self.view() else { return };
        let (owner, scale) = crate::app_window::window_showing(&parent, &view);
        let dirty = {
            let mut st = self.state.borrow_mut();
            if size.width.0 > 0.0 && size.height.0 > 0.0 {
                st.size = size;
            }
            std::mem::take(&mut st.props_dirty)
        };
        if !dirty
            && let Some(child) = self.child()
            && child.display_hwnd() == owner
        {
            self.apply_size(&child, scale);
            return;
        }
        self.detach();
        self.start_child(&parent, &view, scale);
    }

    fn start_child(&self, parent: &Rc<Surface>, view: &NshView, scale: f32) {
        let app_view = match self.make_view(parent, view) {
            Ok(app) => app,
            Err(err) => {
                self.emit_error(format!("cannot compose plugin surface: {err}"));
                return;
            }
        };
        self.state.borrow_mut().app_view = Some(app_view.clone());
        self.apply_size(app_view.surface(), scale);
        crate::app_window::invalidate_owner(parent, app_view.surface().display_hwnd());
        #[cfg(not(feature = "js"))]
        {
            self.emit_error("plugin surface requires the `js` feature".into());
        }
        #[cfg(feature = "js")]
        {
            let (props, size) = {
                let st = self.state.borrow();
                (st.props.clone().expect("plugin source"), st.size)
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
            let ready_control = parent_control;
            let ready_id = self.id;
            let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                ready_control.dispatch_event(ready_id, EventKind::Ready, EventPayload::None);
            });
            let env = app_view.surface().environment.get();
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                &props,
                size,
                env,
                vec![nsh_base::registry()],
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => app_view.load_with_config(config),
                Err(message) => {
                    self.detach();
                    self.emit_error(message);
                }
            }
        }
    }

    fn apply_size(&self, child: &Rc<Surface>, scale: f32) {
        let size = self.state.borrow().size;
        let pixels = (
            (size.width.0 * scale).round() as u32,
            (size.height.0 * scale).round() as u32,
        );
        if pixels != child.pixel_size() || scale != child.scale() {
            child.resized(pixels, scale);
        }
    }

    pub(crate) fn send_message(&self, data: JsonValue) {
        if let Some(child) = self.child() {
            child.control(|c| c.send_space_message(data));
        }
    }

    pub(crate) fn send_binary(&self, bytes: Vec<u8>) {
        if let Some(child) = self.child() {
            child.control(|c| c.send_space_binary(bytes));
        }
    }

    pub(crate) fn sync_environment(&self, mut env: Environment) {
        if let Some(child) = self.child() {
            env.pixel_ratio = child.scale();
            child.set_environment(child_environment(env, self.state.borrow().size));
        }
    }

    pub(crate) fn sync_tokens(&self, tokens: Option<Tokens>) {
        if let Some(child) = self.child() {
            *child.host_tokens.borrow_mut() = tokens.clone();
            child.control(|c| c.set_tokens(tokens));
        }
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

    fn composed(&self) -> bool {
        self.state.borrow().app_view.is_some()
    }

    fn visual(&self) -> Option<IDCompositionVisual2> {
        Some(self.child()?.portal.get()?.visual().clone())
    }

    fn compose_at_in(
        &self,
        owner: HWND,
        at: Option<&Placement>,
        clips: &[crate::compose::RoundedClip],
    ) -> bool {
        let Some(child) = self.child() else {
            return false;
        };
        let portal = child.portal.get().expect("plugin portal");
        if portal.owner() != owner {
            return false;
        }
        let previous = portal.placement();
        let Some(at) = at else {
            if let (Some(parent), Some(view)) = (self.parent.upgrade(), self.view()) {
                crate::keyboard::blur(&parent, &view);
            }
            portal.hidden();
            child.visibility_changed();
            return false;
        };
        let Some(parent) = self.parent.upgrade() else {
            return false;
        };
        let Some(view) = self.view().filter(NshView::attached) else {
            return false;
        };
        let (window, scale) = crate::app_window::window_showing(&parent, &view);
        if window != owner {
            return false;
        }
        portal.place(at, clips);
        self.apply_size(&child, scale);
        if previous.is_none() {
            child.visibility_changed();
        } else if child
            .swap
            .borrow()
            .as_ref()
            .is_some_and(crate::gfx::SwapChain::stale)
        {
            child.invalidate_after_device_lost();
        }
        if previous.as_ref() != Some(at) {
            crate::text_input::focused_scrolled(&child);
        }
        true
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        x >= 0.0 && y >= 0.0 && x < size.0 && y < size.1 && self.child().is_some_and(|s| s.placed())
    }

    fn raw(&self) -> bool {
        self.composed()
    }

    fn pointer(&self, e: &ItemPointer) -> bool {
        let (Some(parent), Some(child)) = (self.parent.upgrade(), self.child()) else {
            return false;
        };
        if e.kind == PointerKind::Down
            && let Some(view) = self.view()
        {
            crate::window::take_keyboard(child.display_hwnd());
            crate::keyboard::focus_pointer(&parent, &view);
        }
        input::pointer(
            &child,
            PointerEvent {
                kind: e.kind,
                x: e.x,
                y: e.y,
                button: e.button,
                buttons: if e.touch || e.pen {
                    0
                } else {
                    parent.input.mouse_buttons.get()
                },
                pointer: e.pointer,
                touch: e.touch,
                pen: e.pen,
                time: child.clock(),
                modifiers: e.modifiers,
                clicks: e.clicks,
            },
        );
        true
    }

    fn wheel(&self, x: f32, y: f32, event: &WheelEvent) -> bool {
        let Some(child) = self.child() else {
            return false;
        };
        input::wheel(
            &child,
            WheelEvent {
                x,
                y,
                time: child.clock(),
                ..*event
            },
        );
        true
    }

    fn cursor(&self, x: f32, y: f32) -> Option<input::Cursor> {
        Some(input::cursor(&self.child()?, x, y))
    }

    fn focus(&self, direction: nsh_core::FocusDirection) -> bool {
        let Some(child) = self.child() else {
            return false;
        };
        crate::text_input::window_focus(&child, true);
        if direction != nsh_core::FocusDirection::Programmatic {
            input::tab_from(
                &child,
                None,
                direction == nsh_core::FocusDirection::Backward,
            );
        }
        true
    }

    fn blur(&self) {
        if let Some(child) = self.child() {
            input::cancel_active(&child);
            crate::text_input::blur_all(&child);
            crate::keyboard::blur_window(&child, nsh_core::ROOT_ID);
            crate::text_input::window_focus(&child, false);
        }
    }
}

impl Drop for PluginSurfaceHost {
    fn drop(&mut self) {
        self.close();
    }
}
