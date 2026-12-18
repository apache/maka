//! The edit menu an input opens (`Command::OpenEditMenu`): a component
//! drawing its own selection (`RichEditor`'s) on a right click. An
//! `NSMenu` at the pointer, its items titled in AppKit's own words. Paste
//! is the input's own paste (`paste:`, reported as `onPaste` as
//! Command+V's); the others are reported as [`EventKind::EditAction`].

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use nsh_core::{EditAction, EventKind, EventPayload, PayloadValue, desktop::MenuRole};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::{NSMenu, NSMenuItem};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSString};

use crate::{surface::Surface, view::NshView};

define_class!(
    /// The target of an edit menu's items: keeps the chosen item's tag
    /// (its action's index in [`ITEMS`]) for the menu's caller.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<isize>]
    #[name = "NshEditMenuTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(editMenuItemChosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            self.ivars().set(item.tag());
        }
    }
);

/// The menu's items, in AppKit's order (`NSTextView`'s context menu).
const ITEMS: [(EditAction, MenuRole); 4] = [
    (EditAction::Cut, MenuRole::Cut),
    (EditAction::Copy, MenuRole::Copy),
    (EditAction::Paste, MenuRole::Paste),
    (EditAction::SelectAll, MenuRole::SelectAll),
];

/// The edit menus asked for and closed, and the one open.
#[derive(Default)]
struct State {
    /// `OpenEditMenu`s received, of every surface.
    asked: Cell<u64>,
    /// By surface key, the `asked` count when its last `CloseEditMenu`
    /// came: a menu it asked for before then does not show.
    closed: RefCell<HashMap<u64, u64>>,
    /// The menu tracking now, and its surface's key.
    open: RefCell<Option<(u64, Retained<NSMenu>)>>,
}

thread_local! {
    static STATE: State = State::default();
}

/// The indices in [`ITEMS`] of the items offering `actions`, a separator
/// (`None`) before Select All when edits come before it.
fn layout(actions: &[EditAction]) -> Vec<Option<usize>> {
    let mut out = Vec::new();
    for (i, (action, _)) in ITEMS.iter().enumerate() {
        if !actions.contains(action) {
            continue;
        }
        if *action == EditAction::SelectAll && !out.is_empty() {
            out.push(None);
        }
        out.push(Some(i));
    }
    out
}

/// Opens input `view`'s edit menu at `bounds` (in the root view; its
/// origin, as a right click's menu is at the pointer), offering
/// `actions`. The menu tracks the mouse in a loop of its own: from the run
/// loop, not while the batch is applied (as `PopupMenu`'s).
pub(crate) fn open(
    surface: &Rc<Surface>,
    view: &NshView,
    bounds: nsh_core::Bounds<nsh_core::geometry::Points>,
    actions: &[EditAction],
) {
    close(surface);
    let items = layout(actions);
    if items.is_empty() {
        return;
    }
    let asked = STATE.with(|s| {
        let asked = s.asked.get() + 1;
        s.asked.set(asked);
        asked
    });
    let key = surface.key();
    let view = view.clone();
    let at = NSPoint::new(bounds.origin.x.0 as f64, bounds.origin.y.0 as f64);
    let block = block2::RcBlock::new(move || {
        let closed = STATE.with(|s| s.closed.borrow().get(&key).copied());
        if closed.is_some_and(|closed| closed >= asked) {
            return;
        }
        if let Some(surface) = Surface::with_key(key) {
            show(&surface, &view, &items, at);
        }
    });
    // SAFETY: the common modes' name is a constant of Foundation's.
    let modes =
        objc2_foundation::NSArray::from_slice(&[unsafe { objc2_foundation::NSRunLoopCommonModes }]);
    // SAFETY: the block runs on the main thread, where it was made.
    unsafe { objc2_foundation::NSRunLoop::mainRunLoop().performInModes_block(&modes, &block) };
}

/// Closes the edit menu an input of `surface` opened
/// (`Command::CloseEditMenu`), or keeps one it asked for from showing.
/// Another surface's menu stays.
pub(crate) fn close(surface: &Surface) {
    let key = surface.key();
    let open = STATE.with(|s| {
        s.closed.borrow_mut().insert(key, s.asked.get());
        s.open.borrow().clone()
    });
    if let Some((_, menu)) = open.filter(|(k, _)| *k == key) {
        menu.cancelTrackingWithoutAnimation();
    }
}

/// Whether an input's edit menu is open (the test agent).
#[cfg(feature = "dev")]
pub(crate) fn is_open() -> bool {
    STATE.with(|s| s.open.borrow().is_some())
}

/// Shows the menu of `items` ([`layout`]) at `at`; returns once it closed,
/// the chosen action done.
fn show(surface: &Rc<Surface>, view: &NshView, items: &[Option<usize>], at: NSPoint) {
    let mtm = surface.mtm;
    let root = crate::input::event_root(surface);
    let target = Target::alloc(mtm).set_ivars(Cell::new(-1));
    // SAFETY: NSObject's initializer.
    let target: Retained<Target> = unsafe { msg_send![super(target), init] };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for item in items {
        let Some(i) = *item else {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        };
        let label = ITEMS[i].1.label();
        let title = crate::text::appkit_title(label, label);
        // SAFETY: a new item with a selector its target answers.
        let ns = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&title),
                Some(sel!(editMenuItemChosen:)),
                &NSString::new(),
            )
        };
        // SAFETY: the target answers the action and outlives the menu
        // (held until it closed).
        unsafe { ns.setTarget(Some(&target)) };
        ns.setTag(i as isize);
        menu.addItem(&ns);
    }
    STATE.with(|s| *s.open.borrow_mut() = Some((surface.key(), menu.clone())));
    #[cfg(feature = "dev")]
    crate::chrome::set_open_menu(Some(menu.clone()));
    // Returns once the menu closed. The root view is flipped, as the
    // app's coordinates.
    menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(root.ns()));
    #[cfg(feature = "dev")]
    crate::chrome::set_open_menu(None);
    STATE.with(|s| s.open.borrow_mut().take());
    crate::input::cancel_pointer(surface);
    let chosen = target.ivars().get();
    let Some(&(action, _)) = usize::try_from(chosen).ok().and_then(|i| ITEMS.get(i)) else {
        return;
    };
    if action == EditAction::Paste {
        crate::text_input::paste(view);
        return;
    }
    surface.event(
        view.id(),
        EventKind::EditAction,
        EventPayload::Map(vec![(
            "action",
            PayloadValue::Str(nsh_core::element::PropEnum::js_name(&action).into()),
        )]),
    );
}

#[cfg(test)]
mod tests {
    use EditAction as A;

    use super::*;

    fn actions(items: &[Option<usize>]) -> Vec<Option<A>> {
        items.iter().map(|i| i.map(|i| ITEMS[i].0)).collect()
    }

    /// The items follow AppKit's order whatever order they are asked in,
    /// Select All set apart from the edits.
    #[test]
    fn layout_follows_appkit_order() {
        assert_eq!(
            actions(&layout(&[A::SelectAll, A::Paste, A::Copy, A::Cut])),
            [
                Some(A::Cut),
                Some(A::Copy),
                Some(A::Paste),
                None,
                Some(A::SelectAll)
            ]
        );
        assert_eq!(actions(&layout(&[A::Copy])), [Some(A::Copy)]);
        assert_eq!(actions(&layout(&[A::SelectAll])), [Some(A::SelectAll)]);
        assert!(layout(&[]).is_empty());
    }
}
