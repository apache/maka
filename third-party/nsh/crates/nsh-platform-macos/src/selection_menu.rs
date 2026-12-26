//! The target of Copy and Select All in the menu of a secondary click on
//! selectable text or in a selectable view ([`crate::text::context_menu`]).
//! The root view's own `copy:` and `selectAll:` are the Edit menu's: the
//! focused view's key bindings take them first, then the selection made
//! last, wherever it is. The menu's act on what was clicked instead, once it
//! closed, as on Windows and Linux. The items keep AppKit's standard
//! actions, which it shows its icons for.

use std::cell::Cell;

use nsh_core::desktop::MenuRole;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
    sel,
};
use objc2_app_kit::NSMenuItem;
use objc2_foundation::{NSObject, NSObjectProtocol};

pub(crate) struct SelectionMenu {
    /// What was clicked has the selection: Copy is enabled.
    selected: bool,
    chosen: Cell<Option<MenuRole>>,
}

define_class!(
    /// Records which of the two was chosen.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SelectionMenu]
    #[name = "NshSelectionMenuTarget"]
    pub(crate) struct SelectionMenuTarget;

    unsafe impl NSObjectProtocol for SelectionMenuTarget {}

    impl SelectionMenuTarget {
        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            self.ivars().chosen.set(Some(MenuRole::Copy));
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            self.ivars().chosen.set(Some(MenuRole::SelectAll));
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> Bool {
            Bool::new(self.ivars().selected || item.action() != Some(sel!(copy:)))
        }
    }
);

impl SelectionMenuTarget {
    /// A target for the menu of what was clicked, which has the selection
    /// (`selected`) or not.
    pub(crate) fn new(mtm: MainThreadMarker, selected: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SelectionMenu {
            selected,
            chosen: Cell::new(None),
        });
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// The role chosen, once the menu closed.
    pub(crate) fn chosen(&self) -> Option<MenuRole> {
        self.ivars().chosen.take()
    }
}
