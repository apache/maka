//! `nsh/base`'s `MenuButton` on iOS: a transparent `UIButton` over the
//! app's content whose `UIMenu` is its primary action
//! (`showsMenuAsPrimaryAction`, iOS 14), so a tap, VoiceOver's activation
//! or a hardware keyboard's opens the system's menu at once, without asking
//! JS. The menu is made from the `items` prop as it changes, an open one
//! included; a chosen action emits `select` with the app's id, or
//! `selectOpen` when it keeps the menu open (`closeOnSelect` false). The
//! menu grows out of the app's content around the button (its preview),
//! which UIKit hides while the menu is up, as it does a system button.
//!
//! The button is what VoiceOver reaches inside the element (named by
//! `accessibilityLabel`, with `accessibilityHint` describing its action):
//! the app's content under it is drawn, not read twice.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use nsh_core::JsonValue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::ProtocolObject,
};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSProcessInfo, NSString};
use objc2_ui_kit::{
    UIAction, UIButton, UIColor, UIContextMenuConfiguration,
    UIContextMenuConfigurationElementOrder, UIContextMenuInteraction,
    UIContextMenuInteractionAnimating, UIControl, UIImage, UIInteraction, UIMenu, UIMenuElement,
    UIMenuElementAttributes, UIMenuElementState, UIMenuOptions, UIPreviewParameters, UIResponder,
    UIScrollView, UITargetedPreview, UIView, UIWindow,
};

use crate::component::{ComponentContext, ComponentFactory, NativeComponent};

/// One entry of the menu as the props give it (`ContextMenu`'s system menu
/// reads the same items: `system_context_menu.rs`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Entry {
    id: String,
    label: String,
    /// An action's second line (`UIMenuElement.subtitle`); empty: none.
    subtitle: String,
    icon: String,
    checked: Option<bool>,
    disabled: bool,
    destructive: bool,
    /// Choosing it leaves the menu open (`closeOnSelect` false).
    keeps_open: bool,
    items: Vec<Entry>,
    inline: bool,
    /// Its actions are one choice (`UIMenuOptions.singleSelection`).
    single_selection: bool,
}

/// How deep submenus nest: past it, an entry's `items` are dropped, so a
/// prop nested without end cannot exhaust the main thread's stack while the
/// menu is parsed and made.
const MAX_DEPTH: usize = 8;

/// The entries of an `items` prop; anything but objects is skipped.
pub(crate) fn parse_items(items: &[JsonValue]) -> Vec<Entry> {
    parse_level(items, 0)
}

fn parse_level(items: &[JsonValue], depth: usize) -> Vec<Entry> {
    items
        .iter()
        .filter_map(JsonValue::as_object)
        .map(|item| {
            let text = |key: &str| {
                item.get(key)
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let flag = |key: &str| item.get(key).and_then(JsonValue::as_bool).unwrap_or(false);
            Entry {
                id: text("id"),
                label: text("label"),
                subtitle: text("subtitle"),
                icon: text("icon"),
                checked: item.get("checked").and_then(JsonValue::as_bool),
                disabled: flag("disabled"),
                destructive: flag("destructive"),
                keeps_open: item.get("closeOnSelect").and_then(JsonValue::as_bool) == Some(false),
                items: if depth + 1 < MAX_DEPTH {
                    parse_level(
                        item.get("items")
                            .and_then(JsonValue::as_array)
                            .map_or(&[], |v| v),
                        depth + 1,
                    )
                } else {
                    Vec::new()
                },
                inline: flag("inline"),
                single_selection: flag("singleSelection"),
            }
        })
        .collect()
}

/// Whether the system can leave a menu open after a choice: iOS 16's
/// `keepsMenuPresented`. A Mac shows its own menus, for Catalyst and for an
/// iPad app alike, and those close on every choice.
fn can_stay_open() -> bool {
    !cfg!(target_abi = "macabi")
        && !NSProcessInfo::processInfo().isiOSAppOnMac()
        && objc2::available!(ios = 16.0)
}

/// An action's attributes: a disabled submenu disables what it holds.
fn attributes(entry: &Entry, disabled: bool) -> UIMenuElementAttributes {
    let mut attributes = UIMenuElementAttributes::empty();
    if entry.disabled || disabled {
        attributes |= UIMenuElementAttributes::Disabled;
    }
    if entry.destructive {
        attributes |= UIMenuElementAttributes::Destructive;
    }
    attributes
}

/// A submenu's or a section's options.
fn options(entry: &Entry) -> UIMenuOptions {
    let mut options = UIMenuOptions::empty();
    if entry.inline {
        options |= UIMenuOptions::DisplayInline;
    }
    // iOS 15, the deployment target: its actions are one choice, the one
    // the app's `checked` turns on.
    if entry.single_selection {
        options |= UIMenuOptions::SingleSelection;
    }
    options
}

fn symbol(name: &str) -> Option<Retained<UIImage>> {
    if name.is_empty() {
        return None;
    }
    let image = UIImage::systemImageNamed(&NSString::from_str(name));
    if image.is_none() {
        log::warn!(target: "js", "menu: no SF Symbol is named `{name}`");
    }
    image
}

/// Lists the items of the menus `shower` shows top to bottom in the order
/// given, wherever the menu opens. UIKit's default order (`.automatic`)
/// keeps the first item nearest to where the menu comes from, so a menu
/// opening upward from a trigger near the screen's bottom would list them,
/// and each inline section's, reversed. `shower` is a `UIButton`, a
/// `UIBarButtonItem` or a `UIContextMenuConfiguration`; their
/// `preferredMenuElementOrder` is iOS 16's, and iOS 15 offers no fixed
/// order, so menus there keep UIKit's.
pub(crate) fn keep_item_order(shower: &NSObject) {
    if shower.respondsToSelector(objc2::sel!(setPreferredMenuElementOrder:)) {
        // SAFETY: callers pass only the three classes above, which declare
        // this setter alike, taking the order (an NSInteger enum); checked
        // to exist on this iOS.
        let () = unsafe {
            msg_send![
                shower,
                setPreferredMenuElementOrder: UIContextMenuConfigurationElementOrder::Fixed
            ]
        };
    }
}

/// A chosen action.
pub(crate) struct Chosen {
    /// The app's id.
    pub(crate) id: String,
    /// It is one of a single-selection menu's own.
    pub(crate) single: bool,
    /// The menu stays open after it.
    pub(crate) stays_open: bool,
}

impl Chosen {
    /// Tells the app, by the event that says whether the menu stays open.
    pub(crate) fn tell(self, context: &ComponentContext) {
        if self.stays_open {
            STAYED_OPEN.fetch_add(1, Ordering::Relaxed);
        }
        let event = if self.stays_open {
            "selectOpen"
        } else {
            "select"
        };
        context.emit(event, JsonValue::from(self.id));
    }
}

/// How many choices left their menu open: the test agent sees by it that a
/// choice was made though the menu did not go (`agent.rs`).
pub(crate) static STAYED_OPEN: AtomicU64 = AtomicU64::new(0);

/// What a chosen action does.
pub(crate) type Choose = Rc<dyn Fn(Chosen)>;

/// The identifiers of the elements of `entries` under the menu `under`: the
/// app's id, else the label, so the same item in new items has the same one
/// wherever it moved. UIKit then changes an open menu's rows rather than
/// replacing them, and an open submenu is found again ([`find`]). Entries of
/// one name (sections without id and label) are told apart by which of them
/// each is, not by its place, which other entries change.
fn identifiers(under: &str, entries: &[Entry]) -> Vec<String> {
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| {
            if entry.id.is_empty() {
                &*entry.label
            } else {
                &*entry.id
            }
        })
        .collect();
    names
        .iter()
        .enumerate()
        .map(
            |(i, name)| match names[..i].iter().filter(|other| *other == name).count() {
                0 => format!("{under}\u{1f}{name}"),
                nth => format!("{under}\u{1f}{name}\u{1f}{nth}"),
            },
        )
        .collect()
}

/// The identifier of a whole menu.
const ROOT: &str = "nsh.menu";

/// A whole menu of `entries` titled `title`.
pub(crate) fn whole_menu(
    title: &str,
    entries: &[Entry],
    choose: &Choose,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    let children = level(ROOT, entries, false, false, choose, mtm);
    UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::from_str(title),
        None,
        Some(&NSString::from_str(ROOT)),
        UIMenuOptions::empty(),
        &children,
        mtm,
    )
}

/// Shows `menu` ([`whole_menu`]) in place of the menu `interaction` has
/// open, each submenu open in it by its new self; nothing when none is.
pub(crate) fn update_open(interaction: &UIContextMenuInteraction, menu: &UIMenu) {
    let menu = menu.retain();
    let block = RcBlock::new(move |shown: NonNull<UIMenu>| -> NonNull<UIMenu> {
        // SAFETY: UIKit passes a menu that lives through the call.
        let id = unsafe { shown.as_ref() }.identifier();
        // A submenu gone from the items stays as it was until it closes.
        find(&menu, &id).map_or(shown, |new| {
            // SAFETY: as above.
            let new = renewed(unsafe { shown.as_ref() }, &new);
            // A block returns its object autoreleased.
            NonNull::new(Retained::autorelease_return(new)).unwrap_or(shown)
        })
    });
    let before: Vec<_> = lists(interaction)
        .into_iter()
        .map(|list| (list.contentOffset(), list))
        .collect();
    // SAFETY: the block returns a valid menu: the one passed, or one the
    // autorelease pool keeps for the caller.
    unsafe { interaction.updateVisibleMenuWithBlock(&block) };
    // UIKit shows the changed menu in a new list, beside the old one it
    // fades out, and scrolls it to center the row chosen last: the new list
    // goes back to where the user had scrolled, before it is first drawn.
    for list in lists(interaction) {
        if before.iter().any(|(_, old)| *old == list) {
            continue;
        }
        let place = list.superview();
        if let Some((offset, _)) = before.iter().find(|(_, old)| old.superview() == place) {
            let last = (list.contentSize().height + list.adjustedContentInset().bottom
                - list.bounds().size.height)
                .max(0.0);
            list.setContentOffset(CGPoint::new(offset.x, offset.y.min(last)));
        }
    }
}

/// The lists of the menus `interaction` has open: the scroll views of the
/// view UIKit lays them out in, over all others in the window.
fn lists(interaction: &UIContextMenuInteraction) -> Vec<Retained<UIScrollView>> {
    fn walk(view: &UIView, out: &mut Vec<Retained<UIScrollView>>) {
        if let Some(list) = view.downcast_ref::<UIScrollView>() {
            out.push(list.retain());
            return;
        }
        for sub in view.subviews().iter() {
            walk(&sub, out);
        }
    }
    let mut out = Vec::new();
    let window = interaction.view().and_then(|view| view.window());
    if let Some(top) = window.and_then(|window| window.subviews().lastObject()) {
        walk(&top, &mut out);
    }
    out
}

/// `new` made of the elements `shown` has already, changed to say what the
/// new ones say: UIKit changes the rows of the elements it knows in place,
/// and blanks and fades in the whole menu for others, even with the same
/// identifiers.
fn renewed(shown: &UIMenu, new: &UIMenu) -> Retained<UIMenu> {
    let known = shown.children();
    let children: Vec<Retained<UIMenuElement>> = new
        .children()
        .iter()
        .map(|child| {
            if let Some(action) = child.downcast_ref::<UIAction>() {
                let known = known
                    .iter()
                    .filter_map(|known| known.downcast::<UIAction>().ok())
                    .find(|known| known.identifier().isEqualToString(&action.identifier()));
                if let Some(known) = known
                    && keeps_open(&known) == keeps_open(action)
                {
                    known.setTitle(&action.title());
                    known.setSubtitle(action.subtitle().as_deref());
                    known.setImage(action.image().as_deref());
                    known.setAttributes(action.attributes());
                    known.setState(action.state());
                    return Retained::into_super(known);
                }
            } else if let Some(menu) = child.downcast_ref::<UIMenu>() {
                let known = known
                    .iter()
                    .filter_map(|known| known.downcast::<UIMenu>().ok())
                    .find(|known| known.identifier().isEqualToString(&menu.identifier()));
                if let Some(known) = known
                    && known.options() == menu.options()
                {
                    return Retained::into_super(renewed(&known, menu));
                }
            }
            child
        })
        .collect();
    new.menuByReplacingChildren(&NSArray::from_retained_slice(&children))
}

/// Whether choosing `action` leaves the menu open: its handler tells so, and
/// is its own for good.
fn keeps_open(action: &UIAction) -> bool {
    action
        .attributes()
        .contains(UIMenuElementAttributes::KeepsMenuPresented)
}

/// The menu identified by `id` in `menu`, itself included.
fn find(menu: &UIMenu, id: &NSString) -> Option<Retained<UIMenu>> {
    if menu.identifier().isEqualToString(id) {
        return Some(menu.retain());
    }
    menu.children()
        .iter()
        .filter_map(|child| child.downcast::<UIMenu>().ok())
        .find_map(|child| find(&child, id))
}

/// The elements of the menu identified by `under`; `single` when that menu
/// is a single selection.
fn level(
    under: &str,
    entries: &[Entry],
    disabled: bool,
    single: bool,
    choose: &Choose,
    mtm: MainThreadMarker,
) -> Retained<NSArray<UIMenuElement>> {
    let can_stay_open = can_stay_open();
    let made: Vec<Retained<UIMenuElement>> = entries
        .iter()
        .zip(identifiers(under, entries))
        .map(|(entry, identifier)| {
            let image = symbol(&entry.icon);
            if entry.items.is_empty() {
                let id = entry.id.clone();
                let choose = choose.clone();
                let stays_open = entry.keeps_open && can_stay_open;
                let handler = RcBlock::new(move |_: NonNull<UIAction>| {
                    choose(Chosen {
                        id: id.clone(),
                        single,
                        stays_open,
                    })
                });
                // SAFETY: the handler is a block UIKit copies and runs on
                // the main thread once the menu closes with this action, or
                // at once when the action keeps the menu open.
                let action = unsafe {
                    UIAction::actionWithTitle_image_identifier_handler(
                        &NSString::from_str(&entry.label),
                        image.as_deref(),
                        Some(&NSString::from_str(&identifier)),
                        RcBlock::as_ptr(&handler),
                        mtm,
                    )
                };
                let mut attributes = attributes(entry, disabled);
                if stays_open {
                    attributes |= UIMenuElementAttributes::KeepsMenuPresented;
                }
                action.setAttributes(attributes);
                // iOS 15, the deployment target.
                if !entry.subtitle.is_empty() {
                    action.setSubtitle(Some(&NSString::from_str(&entry.subtitle)));
                }
                if let Some(checked) = entry.checked {
                    action.setState(if checked {
                        UIMenuElementState::On
                    } else {
                        UIMenuElementState::Off
                    });
                }
                Retained::into_super(action)
            } else {
                let children = level(
                    &identifier,
                    &entry.items,
                    disabled || entry.disabled,
                    entry.single_selection,
                    choose,
                    mtm,
                );
                let menu = UIMenu::menuWithTitle_image_identifier_options_children(
                    &NSString::from_str(&entry.label),
                    image.as_deref(),
                    Some(&NSString::from_str(&identifier)),
                    options(entry),
                    &children,
                    mtm,
                );
                Retained::into_super(menu)
            }
        })
        .collect();
    NSArray::from_retained_slice(&made)
}

/// A button's menu while it is open.
#[derive(Default)]
struct Shown {
    /// The menu is up: from `willDisplay` to `willEnd`, not while it goes,
    /// when new items are the next opening's.
    up: Cell<bool>,
    /// The menu made last while one was up, the button's from the next
    /// opening on: given to the button at once, UIKit closes the open
    /// menu's submenu.
    next: RefCell<Option<Retained<UIMenu>>>,
}

define_class!(
    /// The transparent button over a `MenuButton`'s content: inside its
    /// element it is all VoiceOver reaches.
    #[unsafe(super(UIButton, UIControl, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Shown]
    struct NshMenuButton;

    impl NshMenuButton {
        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: calling the superclass implementation.
            let () = unsafe { msg_send![super(self), didMoveToWindow] };
            // Its superview is the component's container, whose superview
            // is the element holding the app's content beside it.
            if self.window().is_some()
                && let Some(element) = self.superview().and_then(|c| c.superview())
            {
                let me: &UIView = self;
                let only = NSArray::<UIView>::from_slice(&[me]);
                // SAFETY: `accessibilityElements` is UIAccessibilityContainer's
                // NSArray property, which every NSObject has.
                let () = unsafe { msg_send![&*element, setAccessibilityElements: &*only] };
            }
        }

        // Leaving the window (the component removed while its element
        // stays, or the element itself going): the element must stop
        // listing the button, or it keeps it alive and VoiceOver keeps
        // reaching a button no longer there. Its superviews are still
        // attached here, unlike in `didMoveToWindow`.
        #[unsafe(method(willMoveToWindow:))]
        fn will_move_to_window(&self, window: Option<&UIWindow>) {
            if window.is_none()
                && let Some(element) = self.superview().and_then(|c| c.superview())
            {
                // SAFETY: `accessibilityElements` is UIAccessibilityContainer's
                // NSArray property, which every NSObject has.
                let listed: Option<Retained<NSArray<NSObject>>> =
                    unsafe { msg_send![&*element, accessibilityElements] };
                let listed: Vec<*const NSObject> = listed
                    .map(|a| a.iter().map(|o| Retained::as_ptr(&o)).collect())
                    .unwrap_or_default();
                let me: &NSObject = self;
                if lists_only(&listed, me) {
                    // Nil gives the element back UIKit's own derivation.
                    let none: Option<&NSArray<NSObject>> = None;
                    // SAFETY: as above; nil is the property's default.
                    let () = unsafe { msg_send![&*element, setAccessibilityElements: none] };
                }
            }
            // SAFETY: calling the superclass implementation.
            let () = unsafe { msg_send![super(self), willMoveToWindow: window] };
        }

        // The menu grows out of the trigger the app drew, not the
        // transparent button over it: UIKit hides the view of the preview
        // it morphs into the menu (iOS 26) or lifts beside it while the
        // menu is up, without touching its alpha or `hidden`, which stay
        // the mounter's. With the button as the preview, the app's trigger
        // stayed in place and showed through the menu's glass. UIButton
        // answers only these (pre-iOS 16) names, which UIKit asks a
        // delegate without the newer ones.
        #[unsafe(method_id(contextMenuInteraction:previewForHighlightingMenuWithConfiguration:))]
        fn highlighting_preview(
            &self,
            interaction: &UIContextMenuInteraction,
            configuration: &UIContextMenuConfiguration,
        ) -> Option<Retained<UITargetedPreview>> {
            // SAFETY: calling the superclass implementation (UIControl's
            // delegate method, declared for subclasses to override).
            let button: Option<Retained<UITargetedPreview>> = unsafe {
                msg_send![
                    super(self),
                    contextMenuInteraction: interaction,
                    previewForHighlightingMenuWithConfiguration: configuration
                ]
            };
            self.trigger_preview().or(button)
        }

        // UIKit asks for each opening's menu, the button's.
        #[unsafe(method_id(contextMenuInteraction:configurationForMenuAtLocation:))]
        fn configuration_for_menu(
            &self,
            interaction: &UIContextMenuInteraction,
            location: CGPoint,
        ) -> Option<Retained<UIContextMenuConfiguration>> {
            let next = self.ivars().next.take();
            if let Some(menu) = next {
                self.setMenu(Some(&menu));
            }
            // SAFETY: calling the superclass implementation (UIControl's
            // delegate method, declared for subclasses to override).
            unsafe {
                msg_send![
                    super(self),
                    contextMenuInteraction: interaction,
                    configurationForMenuAtLocation: location
                ]
            }
        }

        #[unsafe(method(contextMenuInteraction:willDisplayMenuForConfiguration:animator:))]
        fn will_display(
            &self,
            interaction: &UIContextMenuInteraction,
            configuration: &UIContextMenuConfiguration,
            animator: Option<&ProtocolObject<dyn UIContextMenuInteractionAnimating>>,
        ) {
            self.ivars().up.set(true);
            // SAFETY: calling the superclass implementation (UIControl's
            // delegate method, declared for subclasses to override).
            let () = unsafe {
                msg_send![
                    super(self),
                    contextMenuInteraction: interaction,
                    willDisplayMenuForConfiguration: configuration,
                    animator: animator
                ]
            };
        }

        #[unsafe(method(contextMenuInteraction:willEndForConfiguration:animator:))]
        fn will_end(
            &self,
            interaction: &UIContextMenuInteraction,
            configuration: &UIContextMenuConfiguration,
            animator: Option<&ProtocolObject<dyn UIContextMenuInteractionAnimating>>,
        ) {
            self.ivars().up.set(false);
            // SAFETY: as above.
            let () = unsafe {
                msg_send![
                    super(self),
                    contextMenuInteraction: interaction,
                    willEndForConfiguration: configuration,
                    animator: animator
                ]
            };
        }

        // The menu goes back into the same view it came from.
        #[unsafe(method_id(contextMenuInteraction:previewForDismissingMenuWithConfiguration:))]
        fn dismissing_preview(
            &self,
            interaction: &UIContextMenuInteraction,
            configuration: &UIContextMenuConfiguration,
        ) -> Option<Retained<UITargetedPreview>> {
            // SAFETY: as above.
            let button: Option<Retained<UITargetedPreview>> = unsafe {
                msg_send![
                    super(self),
                    contextMenuInteraction: interaction,
                    previewForDismissingMenuWithConfiguration: configuration
                ]
            };
            self.trigger_preview().or(button)
        }
    }
);

impl NshMenuButton {
    /// A custom button (`UIButtonType::Custom`), as `initWithFrame:` makes.
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Shown::default());
        // SAFETY: UIButton's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] }
    }

    /// The trigger the app drew (the element around the button's
    /// container) as the menu's preview: clipped to its outline, on no
    /// platter, as UIButton's own preview of itself is.
    fn trigger_preview(&self) -> Option<Retained<UITargetedPreview>> {
        let element = self.superview()?.superview()?;
        element.window()?;
        let mtm = self.mtm();
        let parameters = UIPreviewParameters::new(mtm);
        parameters.setBackgroundColor(Some(&UIColor::clearColor()));
        parameters.setVisiblePath(Some(&crate::decor::outline(&element)));
        Some(UITargetedPreview::initWithView_parameters(
            UITargetedPreview::alloc(mtm),
            &element,
            &parameters,
        ))
    }
}

/// Whether `listed` (an element's `accessibilityElements`) is exactly the
/// list the button set: only then is it the button's to clear, so a list
/// the app or another view set since is left alone.
fn lists_only<T>(listed: &[*const T], me: *const T) -> bool {
    matches!(listed, [only] if *only == me)
}

struct SystemMenuButton {
    button: Retained<NshMenuButton>,
    source: Rc<Source>,
    mtm: MainThreadMarker,
}

impl SystemMenuButton {
    /// Gives the button the menu of its entries and title.
    fn make_menu(&self) {
        let made = &self.source.made;
        made.set(made.get() + 1);
        set_menu(&self.button, &self.source, self.mtm);
    }
}

/// What a button's menu is made of: the props as they are now.
struct Source {
    entries: RefCell<Vec<Entry>>,
    title: RefCell<String>,
    /// How many menus the props made ([`set_menu`]).
    made: Cell<u64>,
    context: ComponentContext,
}

/// Gives `button` the menu of `source`, the one it has open included. UIKit
/// moves a single-selection menu's check itself and the button keeps its
/// menu, so a choice there makes the menu again, which shows the app's
/// checks; on the main queue's next turn (the chosen action belongs to the
/// menu it replaces), and only while no newer items made another since the
/// choice. An open menu keeps its actions ([`renewed`]), so their handlers
/// read `source` as they run.
fn set_menu(button: &NshMenuButton, source: &Rc<Source>, mtm: MainThreadMarker) {
    let again = (Weak::new(button), source.clone());
    let choose: Choose = Rc::new(move |chosen: Chosen| {
        let source = &again.1;
        let (single, made) = (chosen.single, source.made.get());
        chosen.tell(&source.context);
        if single {
            let again = MainThreadBound::new(again.clone(), mtm);
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue");
                let (button, source) = again.into_inner(mtm);
                if source.made.get() == made
                    && let Some(button) = button.load()
                {
                    set_menu(&button, &source, mtm);
                }
            });
        }
    });
    let menu = whole_menu(
        &source.title.borrow(),
        &source.entries.borrow(),
        &choose,
        mtm,
    );
    let shown = button.ivars();
    if shown.up.get()
        && let Some(interaction) = button.contextMenuInteraction()
    {
        shown.next.replace(Some(menu.clone()));
        if source.entries.borrow().is_empty() {
            interaction.dismissMenu();
        } else {
            update_open(&interaction, &menu);
        }
    } else {
        shown.next.take();
        button.setMenu(Some(&menu));
    }
}

impl NativeComponent for SystemMenuButton {
    fn view(&self) -> &UIView {
        &self.button
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "items" => {
                let entries = parse_items(value.and_then(JsonValue::as_array).map_or(&[], |v| v));
                if entries != *self.source.entries.borrow() {
                    self.source.entries.replace(entries);
                    self.make_menu();
                }
            }
            "title" => {
                let title = value
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if title != *self.source.title.borrow() {
                    self.source.title.replace(title);
                    self.make_menu();
                }
            }
            "disabled" => {
                let disabled = value.and_then(JsonValue::as_bool).unwrap_or(false);
                self.button.setEnabled(!disabled);
            }
            "accessibilityLabel" => {
                let label = value.and_then(JsonValue::as_str).map(NSString::from_str);
                // SAFETY: `accessibilityLabel` is UIAccessibility's NSString
                // property, which every NSObject has.
                let () =
                    unsafe { msg_send![&*self.button, setAccessibilityLabel: label.as_deref()] };
            }
            "accessibilityHint" => {
                let hint = value.and_then(JsonValue::as_str).map(NSString::from_str);
                // SAFETY: `accessibilityHint` is UIAccessibility's NSString
                // property, which every NSObject has. Nil clears the hint.
                let () = unsafe { msg_send![&*self.button, setAccessibilityHint: hint.as_deref()] };
            }
            _ => {}
        }
    }
}

/// Makes the button of each `MenuButton` element
/// (`nsh_core::platform::MENU_BUTTON_COMPONENT`), which every surface has
/// (`Components::default`).
pub(crate) fn factory() -> ComponentFactory {
    Rc::new(|context: ComponentContext| {
        let mtm = MainThreadMarker::new().expect("the menu button is made on the main thread");
        let button = NshMenuButton::new(mtm);
        button.setShowsMenuAsPrimaryAction(true);
        keep_item_order(&button);
        let component = SystemMenuButton {
            button,
            source: Rc::new(Source {
                entries: RefCell::default(),
                title: RefCell::default(),
                made: Cell::new(0),
                context,
            }),
            mtm,
        };
        component.make_menu();
        Box::new(component) as Box<dyn NativeComponent>
    })
}

#[cfg(test)]
mod tests {
    use objc2_ui_kit::UIMenuOptions;
    use serde_json::json;

    use super::{Entry, MAX_DEPTH, identifiers, lists_only, options, parse_items};

    #[test]
    fn only_the_buttons_own_list_is_cleared_on_removal() {
        let (me, other) = (1u8, 2u8);
        let (me, other) = (&me as *const u8, &other as *const u8);
        assert!(lists_only(&[me], me));
        assert!(!lists_only(&[], me));
        assert!(!lists_only(&[other], me));
        assert!(!lists_only(&[me, other], me));
    }

    #[test]
    fn submenus_past_the_depth_limit_are_dropped() {
        let mut items = json!([{ "id": "leaf", "label": "Leaf" }]);
        for level in 0..MAX_DEPTH * 4 {
            items = json!([{ "id": format!("m{level}"), "label": "More", "items": items }]);
        }
        let mut entries = parse_items(items.as_array().unwrap());
        let mut depth = 0;
        while let Some(entry) = entries.first() {
            depth += 1;
            entries = entry.items.clone();
        }
        assert_eq!(depth, MAX_DEPTH);
    }

    #[test]
    fn entries_carry_sections_submenus_and_states() {
        let entries = parse_items(&[
            json!({ "id": "settings", "label": "Settings", "icon": "gearshape" }),
            json!({ "id": "", "label": "Language", "items": [
                { "id": "en", "label": "English", "subtitle": "Default", "checked": true },
            ] }),
            json!({ "id": "", "label": "", "inline": true, "items": [
                { "id": "delete", "label": "Delete", "destructive": true, "disabled": true },
            ] }),
        ]);
        assert_eq!(entries[0].icon, "gearshape");
        assert_eq!(entries[1].items[0].checked, Some(true));
        assert_eq!(entries[1].items[0].subtitle, "Default");
        assert_eq!(entries[0].subtitle, "");
        assert!(!entries[1].inline);
        assert!(entries[2].inline);
        assert_eq!(
            entries[2].items[0],
            Entry {
                id: "delete".into(),
                label: "Delete".into(),
                destructive: true,
                disabled: true,
                ..Entry::default()
            }
        );
    }

    /// An open submenu is found again when a row appears above it; items
    /// that say the same stay apart.
    #[test]
    fn an_element_keeps_its_identifier_wherever_it_moves() {
        let people =
            json!({ "id": "", "label": "People", "items": [{ "id": "ann", "label": "Ann" }] });
        let clear = json!({ "id": "clear", "label": "Clear" });
        let before = identifiers("m", &parse_items(std::slice::from_ref(&people)));
        let after = identifiers("m", &parse_items(&[clear.clone(), people.clone()]));
        assert_eq!(before[0], after[1]);
        let twice = identifiers("m", &parse_items(&[people.clone(), people.clone()]));
        assert_ne!(twice[0], twice[1]);
        let after = identifiers("m", &parse_items(&[clear, people.clone(), people]));
        assert_eq!(twice, after[1..]);
    }

    /// Only `closeOnSelect: false` keeps the menu open.
    #[test]
    fn an_entry_keeps_the_menu_open_when_it_says_so() {
        let entries = parse_items(&[
            json!({ "id": "unread", "label": "Unread", "closeOnSelect": false }),
            json!({ "id": "starred", "label": "Starred", "closeOnSelect": true }),
            json!({ "id": "clear", "label": "Clear" }),
        ]);
        let keeps: Vec<bool> = entries.iter().map(|e| e.keeps_open).collect();
        assert_eq!(keeps, [true, false, false]);
    }

    /// A section or submenu marked as one choice is a single-selection
    /// menu; the others keep independent checks.
    #[test]
    fn single_selection_menus_are_one_choice() {
        let entries = parse_items(&[
            json!({ "id": "", "label": "Sort by", "inline": true, "singleSelection": true, "items": [
                { "id": "name", "label": "Name", "checked": true },
            ] }),
            json!({ "id": "", "label": "Repeat", "singleSelection": true, "items": [
                { "id": "daily", "label": "Daily", "checked": false },
            ] }),
            json!({ "id": "", "label": "Show", "items": [
                { "id": "hidden", "label": "Hidden files", "checked": true },
            ] }),
        ]);
        assert_eq!(
            options(&entries[0]),
            UIMenuOptions::DisplayInline | UIMenuOptions::SingleSelection
        );
        assert_eq!(options(&entries[1]), UIMenuOptions::SingleSelection);
        assert_eq!(options(&entries[2]), UIMenuOptions::empty());
    }
}
