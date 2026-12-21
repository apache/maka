use std::{cell::RefCell, collections::HashMap, sync::Arc};

use nsh_core::{Command, JsonValue};
use ratatui_core::{buffer::Buffer, layout::Rect};

/// An embedding app's native terminal content, drawn inside its assigned area.
pub trait NativeComponent {
    /// Draws into the surface's buffer, within `area`.
    fn render(&mut self, area: Rect, buffer: &mut Buffer);

    /// Applies changed properties; `None` removes a property.
    fn set_props(&mut self, props: &[(Arc<str>, Option<JsonValue>)]);

    /// Handles a command; returns false if it has no meaning for this component.
    fn command(&mut self, command: &Command) -> bool;
}

/// Creates a separate native widget for each mounted instance.
pub type ComponentFactory = Box<dyn Fn() -> Box<dyn NativeComponent>>;

/// The components registered with a view: what the app's crate registers
/// into ([`crate::set_components`]), then [`crate::AppView::register_component`].
#[derive(Default)]
pub struct Components {
    factories: RefCell<HashMap<String, ComponentFactory>>,
}

impl std::fmt::Debug for Components {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set()
            .entries(self.factories.borrow().keys())
            .finish()
    }
}

impl Components {
    /// Registers `factory` under `name` (replacing an earlier one). Names
    /// under `nsh/` are NSH's own: registering one logs a warning and
    /// changes nothing.
    pub fn register(&self, name: &str, factory: ComponentFactory) {
        if nsh_core::platform::is_reserved_component(name) {
            log::warn!("native component `{name}` is not registered: names under `nsh/` are NSH's");
            return;
        }
        self.factories.borrow_mut().insert(name.into(), factory);
    }

    /// A new widget of the component registered as `name`, if there is one.
    pub(crate) fn make(&self, name: &str) -> Option<Box<dyn NativeComponent>> {
        self.factories.borrow().get(name).map(|factory| factory())
    }
}
