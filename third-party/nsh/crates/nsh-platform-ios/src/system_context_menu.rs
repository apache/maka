//! `nsh/base`'s `ContextMenu` given `items`, on iOS: the system's context
//! menu (`UIContextMenuInteraction`), made from the mounted items, which
//! change an open one too, and answered natively; the trigger is what the
//! system lifts, or the app's preview when it has one. JS hears about it
//! afterwards: `open`, then a chosen action's `select` with the app's id
//! (or `previewPress`), then `close`; an action that keeps the menu open is a `selectOpen`, told at
//! once.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use nsh_core::JsonValue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::ProtocolObject,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSCopying, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    NSLineBreakMode, NSTextAlignment, UIBezierPath, UIColor, UIContextMenuConfiguration,
    UIContextMenuInteraction, UIContextMenuInteractionAnimating,
    UIContextMenuInteractionAppearance, UIContextMenuInteractionCommitAnimating,
    UIContextMenuInteractionCommitStyle, UIContextMenuInteractionDelegate, UIFont,
    UIFontTextStyleBody, UIInteraction, UILabel, UIMenu, UIMenuElement, UIPreviewParameters,
    UIResponder, UITargetedPreview, UIView, UIViewAutoresizing, UIViewController, UIWindow,
};

use crate::{
    component::{ComponentContext, ComponentFactory, NativeComponent},
    decor::PreviewBorder,
    press::PressAt,
    system_menu_button::{
        Choose, Chosen, Entry, keep_item_order, parse_items, update_open, whole_menu,
    },
    text_view::TextView,
};

/// One opening of the menu. UIKit runs a chosen action's handler around
/// the dismissal, in no order it promises, so the choice waits here for the
/// dismissal and both are told together, the choice first.
#[derive(Default)]
struct Opening {
    /// The chosen action's id (or the preview pressed), not told yet.
    chosen: RefCell<Option<Choice>>,
    link: Option<Link>,
    /// The dismissal was told: a choice now is told at once.
    ended: Cell<bool>,
}

/// What the user chose in the menu.
enum Choice {
    /// An action.
    Action(Chosen),
    /// The app's preview.
    Preview,
}

impl Choice {
    fn tell(self, context: &ComponentContext) {
        match self {
            Choice::Action(chosen) => chosen.tell(context),
            Choice::Preview => context.emit("previewPress", JsonValue::Null),
        }
    }
}

pub(crate) struct Ivars {
    entries: RefCell<Vec<Entry>>,
    web_entries: RefCell<Vec<Entry>>,
    relative_entries: RefCell<Vec<Entry>>,
    title: RefCell<String>,
    disabled: Cell<bool>,
    /// The app gives a preview (`ContextMenu`'s `preview`).
    previews: Cell<bool>,
    open_text_link: Cell<bool>,
    /// The menu is up: from `willDisplay` to `willEnd`.
    shown: Cell<bool>,
    /// The items changed since the opening's menu was made, before it was
    /// up.
    stale: Cell<bool>,
    /// Menus going away: from `willEnd` until their `close` is told, after
    /// the dismissal animation. No menu opens meanwhile (#3158).
    ending: Rc<Ending>,
    context: ComponentContext,
    /// The interaction and the view it is on.
    interaction: RefCell<Option<(Retained<UIContextMenuInteraction>, Weak<UIView>)>>,
    /// The trigger the current menu is about: its preview.
    trigger: RefCell<Option<Weak<UIView>>>,
    /// Temporary border stroke swapped onto the lifted trigger for iOS 26+.
    preview_border: RefCell<Option<PreviewBorder>>,
    /// The opening the last configuration made, until its menu ends.
    opening: RefCell<Option<Rc<Opening>>>,
    preview_controller: RefCell<Option<Weak<UIViewController>>>,
}

define_class!(
    /// A `ContextMenu`'s component view: no room, no touches, the delegate
    /// of the interaction it puts on the view around the trigger.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct NshContextMenu;

    impl NshContextMenu {
        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: calling the superclass implementation.
            let () = unsafe { msg_send![super(self), didMoveToWindow] };
            if self.window().is_some() {
                self.attach();
            }
        }

        // Leaving the window: the interaction leaves the view it is on, which
        // may stay (the component removed while the element around it
        // stays). Its superviews are still attached here.
        #[unsafe(method(willMoveToWindow:))]
        fn will_move_to_window(&self, window: Option<&UIWindow>) {
            if window.is_none() {
                self.detach();
            }
            // SAFETY: calling the superclass implementation.
            let () = unsafe { msg_send![super(self), willMoveToWindow: window] };
        }
    }

    unsafe impl NSObjectProtocol for NshContextMenu {}

    unsafe impl UIContextMenuInteractionDelegate for NshContextMenu {
        #[unsafe(method_id(contextMenuInteraction:configurationForMenuAtLocation:))]
        fn configuration_for_menu(
            &self,
            interaction: &UIContextMenuInteraction,
            location: CGPoint,
        ) -> Option<Retained<UIContextMenuConfiguration>> {
            self.configuration(interaction, location)
        }

        #[unsafe(method_id(contextMenuInteraction:configuration:highlightPreviewForItemWithIdentifier:))]
        fn highlight_preview(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
            _identifier: &ProtocolObject<dyn NSCopying>,
        ) -> Option<Retained<UITargetedPreview>> {
            self.preview()
        }

        #[unsafe(method_id(contextMenuInteraction:configuration:dismissalPreviewForItemWithIdentifier:))]
        fn dismissal_preview(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
            _identifier: &ProtocolObject<dyn NSCopying>,
        ) -> Option<Retained<UITargetedPreview>> {
            self.preview()
        }

        // Before iOS 16 the system asks for the previews without an item.
        #[unsafe(method_id(contextMenuInteraction:previewForHighlightingMenuWithConfiguration:))]
        fn highlighting_preview(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
        ) -> Option<Retained<UITargetedPreview>> {
            self.preview()
        }

        #[unsafe(method_id(contextMenuInteraction:previewForDismissingMenuWithConfiguration:))]
        fn dismissing_preview(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
        ) -> Option<Retained<UITargetedPreview>> {
            self.preview()
        }

        // The preview pressed: the menu goes (the app decides what the
        // press does), and the press is told with the dismissal, as a
        // chosen action is.
        #[unsafe(method(contextMenuInteraction:willPerformPreviewActionForMenuWithConfiguration:animator:))]
        fn will_perform_preview_action(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
            animator: &ProtocolObject<dyn UIContextMenuInteractionCommitAnimating>,
        ) {
            animator.setPreferredCommitStyle(UIContextMenuInteractionCommitStyle::Dismiss);
            if let Some(opening) = self.ivars().opening.borrow().clone() {
                opening.choose(Choice::Preview, &self.ivars().context);
            }
        }

        #[unsafe(method(contextMenuInteraction:willDisplayMenuForConfiguration:animator:))]
        fn will_display(
            &self,
            interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
            _animator: Option<&ProtocolObject<dyn UIContextMenuInteractionAnimating>>,
        ) {
            let ivars = self.ivars();
            ivars.shown.set(true);
            if ivars.stale.take() {
                self.update_soon();
            }
            // Rich: a held finger, the lifted preview; compact: the
            // secondary button's menu at the pointer.
            let by = if interaction.menuAppearance() == UIContextMenuInteractionAppearance::Compact
            {
                "pointer"
            } else {
                "touch"
            };
            ivars.context.emit("open", JsonValue::from(by));
        }

        #[unsafe(method(contextMenuInteraction:willEndForConfiguration:animator:))]
        fn will_end(
            &self,
            _interaction: &UIContextMenuInteraction,
            _configuration: &UIContextMenuConfiguration,
            animator: Option<&ProtocolObject<dyn UIContextMenuInteractionAnimating>>,
        ) {
            let ivars = self.ivars();
            ivars.shown.set(false);
            self.end_preview();
            let ending = ivars.ending.clone();
            ending.begin();
            // Told once the menu went, a turn later, by when a chosen
            // action's handler has run: its `select` goes first, in the same
            // turn, so JS always hears the choice before the dismissal. A
            // handler running later still is told at once, after it.
            let (context, opening, mtm) = (ivars.context.clone(), ivars.opening.take(), self.mtm());
            let preview_border = Rc::new(RefCell::new(ivars.preview_border.take()));
            let close = move || {
                let context = context.clone();
                let opening = MainThreadBound::new(opening.clone(), mtm);
                let preview_border = MainThreadBound::new(preview_border.clone(), mtm);
                let ending = MainThreadBound::new(ending.clone(), mtm);
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("main queue");
                    let ending = ending.into_inner(mtm);
                    let opening = opening.into_inner(mtm);
                    let preview_border = preview_border.into_inner(mtm);
                    if let Some(border) = preview_border.borrow_mut().take() {
                        border.restore();
                    }
                    if let Some(opening) = opening {
                        opening.ended.set(true);
                        if let Some(choice) = opening.chosen.take() {
                            opening.tell(choice, &context);
                        }
                    }
                    context.emit("close", JsonValue::Null);
                    ending.finish();
                });
            };
            match animator {
                Some(animator) => animator.addCompletion(&RcBlock::new(close)),
                None => close(),
            }
        }
    }
);

/// The dismissals under way: begun at `willEnd`, finished once their
/// animation completed and `close` was told.
///
/// A hold while one is under way gets no menu: UIKit would ask for a lifted
/// preview of the trigger the dismissal is still animating, and lift a black
/// square around the touch instead. The hold after it opens as usual.
#[derive(Default)]
struct Ending(Cell<usize>);

impl Ending {
    fn begin(&self) {
        self.0.set(self.0.get() + 1);
    }

    fn finish(&self) {
        self.0.set(self.0.get().saturating_sub(1));
    }

    fn under_way(&self) -> bool {
        self.0.get() > 0
    }
}

struct Link {
    view: Weak<TextView>,
    node: nsh_core::NodeId,
    href: String,
    point: CGPoint,
}

// Presentation only. A filename may carry a :line[:column] suffix.
fn relative_link(href: &str) -> bool {
    let raw = href.split(['?', '#']).next().unwrap_or_default();
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') {
        return false;
    }
    let Some((name, rest)) = raw.split_once(':') else {
        return true;
    };
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    {
        return true;
    }
    (name.contains('.') || name.starts_with(|c: char| c.is_ascii_uppercase()))
        && rest.split(':').count() <= 2
        && rest
            .split(':')
            .all(|n| n.bytes().all(|c| c.is_ascii_digit()) && !n.trim_start_matches('0').is_empty())
}

// Only a link with an enabled menu takes the area's long press.
pub(crate) fn handles_link(area: &UIView, at: CGPoint) -> bool {
    let Some(link) = Link::at(area, at) else {
        return false;
    };
    let mut parent = link.view.load().and_then(|v| v.superview());
    while let Some(view) = parent {
        if view.interactions().iter().any(|interaction| {
            let object: &objc2::runtime::AnyObject = (*interaction).as_ref();
            let Some(delegate) = object
                .downcast_ref::<UIContextMenuInteraction>()
                .and_then(|menu| menu.delegate())
            else {
                return false;
            };
            let object: &objc2::runtime::AnyObject = (*delegate).as_ref();
            object.downcast_ref::<NshContextMenu>().is_some_and(|menu| {
                let ivars = menu.ivars();
                ivars.open_text_link.get()
                    && !ivars.disabled.get()
                    && !ivars.entries.borrow().is_empty()
            })
        }) {
            return true;
        }
        if std::ptr::eq(&*view, area) {
            break;
        }
        parent = view.superview();
    }
    false
}

impl Link {
    fn at(host: &UIView, location: CGPoint) -> Option<Self> {
        let view = host
            .hitTest_withEvent(location, None)?
            .downcast::<TextView>()
            .ok()?;
        if view.has_selection() || view.has_area_highlight() {
            return None;
        }
        let point = view.convertPoint_fromView(location, Some(host));
        let link = view.link_at(point)?;
        let text = view.text()?;
        let index = text.links.iter().position(|l| l.node == link.node)?;
        let href = text
            .link_href(index)
            .filter(|href| !href.trim().is_empty())?;
        Some(Self {
            view: Weak::from_retained(&view),
            node: link.node,
            href: href.to_owned(),
            point,
        })
    }

    fn choose(&self, choice: Choice, context: &ComponentContext) {
        // The menu may outlive a recycled row or a streaming edit.
        let Some(view) = self.view.load() else { return };
        let Some(text) = view.text() else { return };
        let Some((index, link)) = text
            .links
            .iter()
            .enumerate()
            .find(|(_, l)| l.node == self.node)
        else {
            return;
        };
        if view.window().is_none() || text.link_href(index) != Some(self.href.as_str()) {
            return;
        }
        if let Choice::Action(chosen) = choice
            && chosen.id != "open"
        {
            context.emit(
                "linkSelect",
                serde_json::json!({ "id": chosen.id, "url": self.href }),
            );
            return;
        }
        if let Some(target) = view.keyboard_target() {
            target.link_event(
                link,
                nsh_core::EventKind::Press,
                view.id(),
                PressAt {
                    in_window: view.convertPoint_toView(self.point, None),
                    modifiers: 0,
                    clicks: 1,
                },
            );
        }
    }
}

impl Opening {
    fn tell(&self, choice: Choice, context: &ComponentContext) {
        if let Some(link) = &self.link {
            link.choose(choice, context);
        } else {
            choice.tell(context);
        }
    }

    /// The user chose: told now when the dismissal was, else with it.
    fn choose(&self, choice: Choice, context: &ComponentContext) {
        if self.ended.get() {
            self.tell(choice, context);
        } else {
            self.chosen.replace(Some(choice));
        }
    }
}

impl NshContextMenu {
    fn new(mtm: MainThreadMarker, context: ComponentContext) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            entries: RefCell::default(),
            web_entries: RefCell::default(),
            relative_entries: RefCell::default(),
            title: RefCell::default(),
            disabled: Cell::new(false),
            previews: Cell::new(false),
            open_text_link: Cell::new(false),
            shown: Cell::new(false),
            stale: Cell::new(false),
            ending: Rc::default(),
            context,
            interaction: RefCell::default(),
            trigger: RefCell::default(),
            preview_border: RefCell::default(),
            opening: RefCell::default(),
            preview_controller: RefCell::default(),
        });
        // SAFETY: UIView's designated initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setUserInteractionEnabled(false);
        this
    }

    /// The view the interaction goes on: the one around the component's
    /// container and its preview (`ContextMenu`'s wrapper), which holds the
    /// trigger; and the wrapper.
    fn host(&self) -> Option<(Retained<UIView>, Retained<UIView>)> {
        let container = self.superview()?;
        let wrapper = container.superview()?;
        let host = wrapper.superview()?;
        Some((host, wrapper))
    }

    /// The app's preview, laid out out of sight beside the component's
    /// container: the holder's content.
    fn preview_view(&self) -> Option<Retained<UIView>> {
        let container = self.superview()?;
        let wrapper = container.superview()?;
        let holder = wrapper
            .subviews()
            .iter()
            .find(|view| !std::ptr::eq::<UIView>(&**view, &*container))?;
        let preview = holder.subviews().firstObject()?;
        let size = preview.bounds().size;
        (preview.window().is_some() && size.width >= 1.0 && size.height >= 1.0).then_some(preview)
    }

    /// Puts the interaction on the view around the trigger, moving it there
    /// from where it was.
    fn attach(&self) {
        let Some((host, _)) = self.host() else { return };
        let ivars = self.ivars();
        let on_host = ivars
            .interaction
            .borrow()
            .as_ref()
            .and_then(|(_, view)| view.load())
            .is_some_and(|view| std::ptr::eq::<UIView>(&*view, &*host));
        if on_host {
            return;
        }
        self.detach();
        let mtm = self.mtm();
        let interaction = UIContextMenuInteraction::initWithDelegate(
            UIContextMenuInteraction::alloc(mtm),
            ProtocolObject::from_ref(self),
        );
        // SAFETY: UIView's `addInteraction:` with a UIInteraction; the view
        // keeps it, the interaction keeps its delegate weakly.
        let () = unsafe { msg_send![&*host, addInteraction: &*interaction] };
        ivars
            .interaction
            .replace(Some((interaction, Weak::from_retained(&host))));
    }

    fn detach(&self) {
        self.end_preview();
        self.restore_preview_border();
        if let Some((interaction, view)) = self.ivars().interaction.take()
            && let Some(view) = view.load()
        {
            // SAFETY: UIView's `removeInteraction:` with one it holds.
            let () = unsafe { msg_send![&*view, removeInteraction: &*interaction] };
        }
    }

    fn restore_preview_border(&self) {
        if let Some(border) = self.ivars().preview_border.take() {
            border.restore();
        }
    }

    /// The menu about the trigger at `location` (in the interaction's view),
    /// none when the menu is disabled or empty, the last one is still going
    /// away, or nothing is there.
    fn configuration(
        &self,
        interaction: &UIContextMenuInteraction,
        location: CGPoint,
    ) -> Option<Retained<UIContextMenuConfiguration>> {
        let ivars = self.ivars();
        if ivars.disabled.get() || ivars.ending.under_way() || ivars.entries.borrow().is_empty() {
            return None;
        }
        let host = interaction.view()?;
        let (_, wrapper) = self.host()?;
        self.restore_preview_border();
        let mtm = self.mtm();
        let link = if ivars.open_text_link.get() {
            Some(Link::at(&host, location)?)
        } else {
            None
        };
        let trigger = if let Some(link) = &link {
            Retained::into_super(Retained::into_super(link.view.load()?))
        } else {
            drawn(trigger_at(&host, &wrapper, location)?)
        };
        ivars.trigger.replace(Some(Weak::from_retained(&trigger)));
        let caption = link.as_ref().map(|link| {
            nsh_core::open_url::preview_origin(&link.href)
                .unwrap_or_else(|| ivars.title.borrow().clone())
        });
        let opening = Rc::new(Opening {
            link,
            ..Opening::default()
        });
        ivars.opening.replace(Some(opening.clone()));
        ivars.stale.set(false);
        let menu = self.menu(&opening, caption.is_none());
        // The menu is made now, from the items mounted beforehand; the
        // system's suggested elements are left out, as the app's menu is
        // all it shows.
        let provider = RcBlock::new(move |_: NonNull<NSArray<UIMenuElement>>| {
            Retained::as_ptr(&menu).cast_mut()
        });
        // The app's preview, asked for once the finger held long enough
        // (it is made when the finger went down): a picture of it, as it
        // is then. None (the trigger lifts) when it is not laid out yet.
        let this = Weak::from_retained(&self.retain());
        let content = (caption.is_some() || ivars.previews.get()).then(|| {
            RcBlock::new(move || -> *mut UIViewController {
                let Some(menu) = this.load() else {
                    return std::ptr::null_mut();
                };
                if let Some(caption) = &caption {
                    let label = UILabel::new(mtm);
                    label.setText(Some(&NSString::from_str(caption)));
                    label.setTextAlignment(NSTextAlignment::Center);
                    label.setNumberOfLines(0);
                    label.setLineBreakMode(NSLineBreakMode::ByCharWrapping);
                    // SAFETY: UIKit's immutable text style and a non-null font.
                    unsafe {
                        label.setFont(Some(&UIFont::preferredFontForTextStyle(
                            UIFontTextStyleBody,
                        )));
                    }

                    let controller = UIViewController::new(mtm);
                    let height = label.sizeThatFits(CGSize::new(260., 320.)).height.ceil();
                    let size = CGSize::new(292., height + 40.);
                    let card = UIView::new(mtm);
                    card.setFrame(CGRect::new(CGPoint::ZERO, size));
                    card.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
                    label.setFrame(CGRect::new(
                        CGPoint::new(16., 20.),
                        CGSize::new(260., height),
                    ));
                    label.setAutoresizingMask(
                        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
                    );
                    card.addSubview(&label);
                    controller.setView(Some(&card));
                    controller.setPreferredContentSize(size);
                    return Retained::autorelease_return(controller);
                }
                let Some(controller) = menu.preview_view().and_then(|view| picture(&view, mtm))
                else {
                    return std::ptr::null_mut();
                };
                menu.end_preview();
                menu.ivars()
                    .preview_controller
                    .replace(Some(Weak::from_retained(&controller)));
                menu.ivars().context.emit("previewShow", JsonValue::Null);
                Retained::autorelease_return(controller)
            })
        });
        // SAFETY: no identifier (the system makes one), a preview provider
        // block (or none: the trigger is the preview, `preview`) and an
        // action provider block, both copied by the configuration; the
        // menu the action provider returns is kept alive by its block, and
        // the system retains it.
        let configuration = unsafe {
            UIContextMenuConfiguration::configurationWithIdentifier_previewProvider_actionProvider(
                None,
                content
                    .as_ref()
                    .map_or(std::ptr::null_mut(), RcBlock::as_ptr),
                RcBlock::as_ptr(&provider),
                mtm,
            )
        };
        keep_item_order(&configuration);
        Some(configuration)
    }

    fn end_preview(&self) {
        if self.ivars().preview_controller.take().is_some() {
            self.ivars().context.emit("previewHide", JsonValue::Null);
        }
    }

    fn refresh_preview(&self) {
        let Some(controller) = self
            .ivars()
            .preview_controller
            .borrow()
            .as_ref()
            .and_then(Weak::load)
        else {
            return;
        };
        let Some(source) = self.preview_view() else {
            return;
        };
        let Some(image) = preview_image(&source) else {
            return;
        };
        let size = source.bounds().size;
        // SAFETY: picture() installs a UIImageView as this controller's view.
        let () =
            unsafe { msg_send![&*controller.view().expect("preview view"), setImage: &*image] };
        controller.setPreferredContentSize(size);
    }

    /// The menu of the items for `opening`.
    fn menu(&self, opening: &Rc<Opening>, show_title: bool) -> Retained<UIMenu> {
        let ivars = self.ivars();
        let mtm = self.mtm();
        let choose: Choose = {
            let (opening, context) = (opening.clone(), ivars.context.clone());
            let this = Weak::from_retained(&self.retain());
            Rc::new(move |chosen: Chosen| {
                if !chosen.stays_open {
                    return opening.choose(Choice::Action(chosen), &context);
                }
                let single = chosen.single;
                chosen.tell(&context);
                // UIKit moves a single-selection menu's check itself: made
                // again, on the main queue's next turn, the menu shows the
                // app's.
                if single && let Some(this) = this.load() {
                    this.update_soon();
                }
            })
        };
        let specialized = opening.link.as_ref().and_then(|link| {
            if nsh_core::open_url::preview_origin(&link.href).is_some() {
                Some(ivars.web_entries.borrow())
            } else if relative_link(&link.href) {
                Some(ivars.relative_entries.borrow())
            } else {
                None
            }
        });
        let entries = specialized
            .filter(|items| !items.is_empty())
            .unwrap_or_else(|| ivars.entries.borrow());
        let title = ivars.title.borrow();
        whole_menu(if show_title { &title } else { "" }, &entries, &choose, mtm)
    }

    /// New items or a new title: an open menu shows them; without items it
    /// closes.
    fn update_shown(&self) {
        let ivars = self.ivars();
        if !ivars.shown.get() {
            ivars.stale.set(true);
            return;
        }
        let opening = ivars.opening.borrow().clone();
        let interaction = ivars.interaction.borrow().as_ref().map(|(i, _)| i.clone());
        let (Some(opening), Some(interaction)) = (opening, interaction) else {
            return;
        };
        if ivars.entries.borrow().is_empty() {
            interaction.dismissMenu();
        } else {
            let show_title = ivars.preview_controller.borrow().is_none();
            update_open(&interaction, &self.menu(&opening, show_title));
        }
    }

    /// [`Self::update_shown`] on the main queue's next turn.
    fn update_soon(&self) {
        let this = MainThreadBound::new(Weak::from_retained(&self.retain()), self.mtm());
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("the main queue");
            if let Some(menu) = this.into_inner(mtm).load() {
                menu.update_shown();
            }
        });
    }

    /// The trigger as the system lifts it: itself, clipped to its outline
    /// (each corner as drawn), on the system's platter behind what it
    /// leaves transparent.
    fn preview(&self) -> Option<Retained<UITargetedPreview>> {
        let trigger = self.ivars().trigger.borrow().as_ref()?.load()?;
        trigger.window()?;
        if !self
            .ivars()
            .preview_border
            .borrow()
            .as_ref()
            .is_some_and(|b| b.matches(&trigger))
        {
            self.restore_preview_border();
            self.ivars()
                .preview_border
                .replace(PreviewBorder::take(&trigger));
        }
        let mtm = self.mtm();
        let parameters = UIPreviewParameters::new(mtm);
        if self.ivars().open_text_link.get() {
            let view = trigger.downcast_ref::<TextView>()?;
            let opening = self.ivars().opening.borrow();
            let link = opening.as_ref()?.link.as_ref()?;
            let span = view.link_at(link.point)?;
            if span.node != link.node {
                return None;
            }
            let path = UIBezierPath::bezierPath();
            for (rect, ..) in view.range_rects(span.start as usize, span.end as usize) {
                path.appendPath(&UIBezierPath::bezierPathWithRect(rect));
            }
            parameters.setVisiblePath(Some(&path));
        } else {
            parameters.setVisiblePath(Some(&crate::decor::outline(&trigger)));
        }
        Some(UITargetedPreview::initWithView_parameters(
            UITargetedPreview::alloc(mtm),
            &trigger,
            &parameters,
        ))
    }
}

/// A controller showing a picture of `view` at its size: what the system
/// lifts beside the menu.
fn picture(view: &UIView, mtm: MainThreadMarker) -> Option<Retained<UIViewController>> {
    let bounds = view.bounds();
    let image = preview_image(view)?;
    // SAFETY: UIImageView accepts the UIImage returned by the renderer.
    let shown: Retained<UIView> = unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIImageView")?;
        msg_send![msg_send![class, alloc], initWithImage: &*image]
    };
    let controller = UIViewController::new(mtm);
    shown.setFrame(bounds);
    shown.setContentMode(objc2_ui_kit::UIViewContentMode::ScaleAspectFit);
    controller.setView(Some(&shown));
    controller.setPreferredContentSize(bounds.size);
    Some(controller)
}

fn preview_image(view: &UIView) -> Option<Retained<objc2::runtime::AnyObject>> {
    view.layoutIfNeeded();
    let bounds = view.bounds();
    // SAFETY: the renderer invokes the drawing block on this main thread.
    unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIGraphicsImageRenderer")?;
        let renderer: Retained<objc2::runtime::AnyObject> =
            msg_send![msg_send![class, alloc], initWithBounds: bounds];
        let source = view.retain();
        let draw = RcBlock::new(move |_context: *mut objc2::runtime::AnyObject| {
            let _: bool =
                msg_send![&*source, drawViewHierarchyInRect: bounds, afterScreenUpdates: true];
        });
        msg_send![&*renderer, imageWithActions: &*draw]
    }
}

/// The trigger at `location` in `host`: its topmost subview there, other
/// than the component's wrapper.
fn trigger_at(host: &UIView, wrapper: &UIView, location: CGPoint) -> Option<Retained<UIView>> {
    let views: Vec<Retained<UIView>> = host.subviews().iter().collect();
    views.into_iter().rev().find(|view| {
        !std::ptr::eq::<UIView>(&**view, wrapper)
            && !view.isHidden()
            && contains(view.frame(), location)
    })
}

/// What `view` draws: through the views that draw nothing of their own
/// and only hold one subview, as the holder a TSX slot's element is put
/// in does. Such a view shows exactly what its subview draws (it clips
/// nothing, is opaque and untransformed), so the lift and its outline
/// follow the app's element, its corners and size included, not a plain
/// rectangle around it.
fn drawn(mut view: Retained<UIView>) -> Retained<UIView> {
    loop {
        let subviews = view.subviews();
        let ([only], layer) = (&subviews.to_vec()[..], view.layer()) else {
            return view;
        };
        // SAFETY: a snapshot of the sublayers and whether the layer has
        // contents, read on the main thread; neither is kept.
        let (sublayers, contents) = unsafe {
            (
                layer.sublayers().map_or(0, |s| s.count()),
                layer.contents().is_some(),
            )
        };
        let plain = sublayers == 1
            && !contents
            && layer.mask().is_none()
            && !layer.masksToBounds()
            && layer.cornerRadius() == 0.0
            && layer.borderWidth() == 0.0
            && layer.shadowOpacity() == 0.0
            && layer.opacity() == 1.0
            && layer.transform().is_identity()
            && layer
                .backgroundColor()
                .is_none_or(|c| objc2_core_graphics::CGColor::alpha(Some(&c)) == 0.0);
        if !plain || only.isHidden() {
            return view;
        }
        view = only.clone();
    }
}

fn contains(frame: objc2_core_foundation::CGRect, p: CGPoint) -> bool {
    p.x >= frame.origin.x
        && p.y >= frame.origin.y
        && p.x < frame.origin.x + frame.size.width
        && p.y < frame.origin.y + frame.size.height
}

struct SystemContextMenu {
    view: Retained<NshContextMenu>,
}

impl NativeComponent for SystemContextMenu {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        let ivars = self.view.ivars();
        match name {
            "items" | "webLinkItems" | "relativeLinkItems" => {
                let target = match name {
                    "webLinkItems" => &ivars.web_entries,
                    "relativeLinkItems" => &ivars.relative_entries,
                    _ => &ivars.entries,
                };
                let entries = parse_items(value.and_then(JsonValue::as_array).map_or(&[], |v| v));
                if entries != *target.borrow() {
                    target.replace(entries);
                    self.view.update_shown();
                }
            }
            "title" => {
                ivars.title.replace(
                    value
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
                self.view.update_shown();
            }
            "openTextLink" => ivars
                .open_text_link
                .set(value.and_then(JsonValue::as_bool).unwrap_or(false)),
            "preview" => {
                let enabled = value.and_then(JsonValue::as_bool).unwrap_or(false);
                ivars.previews.set(enabled);
                if !enabled {
                    if let Some(controller) = ivars
                        .preview_controller
                        .borrow()
                        .as_ref()
                        .and_then(Weak::load)
                    {
                        // SAFETY: the controller's view is a UIImageView.
                        let () = unsafe {
                            msg_send![&*controller.view().expect("preview view"), setImage: std::ptr::null::<objc2::runtime::AnyObject>()]
                        };
                    }
                    self.view.end_preview();
                }
            }
            "previewRevision" if value.is_some_and(|v| !v.is_null()) => {
                if ivars.preview_controller.borrow().is_some() {
                    let view = Weak::from_retained(&self.view);
                    let mtm = self.view.mtm();
                    let view = MainThreadBound::new(view, mtm);
                    DispatchQueue::main().exec_async(move || {
                        let mtm = MainThreadMarker::new().expect("main queue");
                        if let Some(view) = view.into_inner(mtm).load() {
                            view.refresh_preview();
                        }
                    });
                }
            }
            "disabled" => {
                ivars
                    .disabled
                    .set(value.and_then(JsonValue::as_bool).unwrap_or(false));
            }
            // The app closing it; the system has no way to open one.
            "open" => {
                if value.and_then(JsonValue::as_bool) == Some(false)
                    && ivars.shown.get()
                    && let Some((interaction, _)) = &*ivars.interaction.borrow()
                {
                    interaction.dismissMenu();
                }
            }
            _ => {}
        }
    }
}

/// Makes the component of each `ContextMenu` given `items`
/// (`nsh_core::platform::CONTEXT_MENU_COMPONENT`), which every surface has
/// (`Components::default`).
pub(crate) fn factory() -> ComponentFactory {
    Rc::new(|context: ComponentContext| {
        let mtm = MainThreadMarker::new().expect("the context menu is made on the main thread");
        Box::new(SystemContextMenu {
            view: NshContextMenu::new(mtm, context),
        }) as Box<dyn NativeComponent>
    })
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    use super::{Ending, contains};

    #[test]
    fn no_menu_opens_until_every_dismissal_finished() {
        let ending = Ending::default();
        assert!(!ending.under_way());
        // A hold during the first menu's dismissal animation.
        ending.begin();
        assert!(ending.under_way());
        // Two dismissals overlapping: the first finishing is not enough.
        ending.begin();
        ending.finish();
        assert!(ending.under_way());
        ending.finish();
        assert!(!ending.under_way());
        // A stray finish never leaves it stuck.
        ending.finish();
        assert!(!ending.under_way());
    }

    #[test]
    fn a_frame_holds_its_start_but_not_its_end() {
        let frame = CGRect::new(CGPoint::new(10.0, 20.0), CGSize::new(100.0, 40.0));
        assert!(contains(frame, CGPoint::new(10.0, 20.0)));
        assert!(contains(frame, CGPoint::new(109.0, 59.0)));
        assert!(!contains(frame, CGPoint::new(110.0, 30.0)));
        assert!(!contains(frame, CGPoint::new(50.0, 19.0)));
    }
}
