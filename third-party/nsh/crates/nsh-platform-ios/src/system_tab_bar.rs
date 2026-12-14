//! `nsh/mobile`'s `TabBar` on iOS: a `UITabBar` with the system appearance.
//! The app places it and decides what each tab shows; the component reports
//! its intrinsic height while its container owns its frame. SVG icons are
//! rasterized off the main thread and tinted by UIKit as template images. A
//! tab's selected icon is its item's `selectedImage`, which UIKit swaps in as
//! the selection moves, so selecting a tab never sets the items again.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::OnceLock,
};

use dispatch2::{
    DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier, MainThreadBound,
};
use nsh_core::JsonValue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::ProtocolObject,
    sel,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString, ns_string,
};
use objc2_ui_kit::{
    NSFontAttributeName, NSForegroundColorAttributeName, NSObjectUIAccessibility, UIColor,
    UIControlState, UIEdgeInsets, UIFont, UIImage, UIImageOrientation, UIImageRenderingMode,
    UIResponder, UIScreen, UITabBar, UITabBarDelegate, UITabBarItem, UITraitEnvironment,
    UIUserInterfaceSizeClass, UIView,
};

use crate::component::{ComponentContext, ComponentFactory, NativeComponent};

/// What the delegate and the bar share: the items to show and which is
/// selected, for the bar to lay them out again when it gets its width.
struct BarIvars {
    items: Rc<RefCell<Vec<Retained<UITabBarItem>>>>,
    selected: Cell<usize>,
    /// `labelVisibility` is `"hidden"`.
    labels_hidden: Cell<bool>,
    /// Identifies the list an outstanding icon batch belongs to.
    icon_generation: Cell<u64>,
    /// The drawn SVG icons of the current tabs, selected ones included, by
    /// markup and display scale (`None`: it could not be drawn): a new list
    /// reuses them at once, so a change of a badge or a title does not blank
    /// them while they are drawn again.
    svg_icons: RefCell<SvgIcons>,
    /// The size the items were last laid out at: an element is made before
    /// the layout that sizes it, so the first `setItems:` lands at width 0
    /// and draws nothing until the bar is laid out again; and a bar left
    /// to its intrinsic height is first laid out at the height it has out
    /// of a window, too short for the titles, which stay missing when it
    /// grows to the height it reports there.
    laid_out: Cell<(f64, f64)>,
    height: Cell<f64>,
    visibility: crate::bottom_bar::Visibility,
    /// The state the transform was last set for: a layout pass must not set it
    /// again, or it ends a running animation (a snap, not a slide).
    applied: Cell<bool>,
    context: ComponentContext,
}

define_class!(
    /// A `UITabBar` that shows its items once it has a width to lay them out
    /// in.
    #[unsafe(super(UITabBar, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BarIvars]
    struct NshTabBar;

    impl NshTabBar {
        /// Shows the items, once the bar has a width (a turn after the
        /// layout that gave it one).
        #[unsafe(method(nshShowItems))]
        fn nsh_show_items(&self) {
            show(self, &self.ivars().items.borrow(), self.ivars().selected.get());
        }

        /// `hidesBottomBarWhenPushed` (called by the navigation stack inside
        /// its transition): off the bottom, or back where the app put it.
        #[unsafe(method(nshSetBottomHidden:))]
        fn set_bottom_hidden(&self, hidden: bool) {
            self.put_bottom_hidden(hidden);
        }

        /// Hides the bar once it has moved out of sight (see
        /// `hide_when_out_of_sight`).
        #[unsafe(method(nshHideWhenOutOfSight))]
        fn nsh_hide_when_out_of_sight(&self) {
            self.hide_when_out_of_sight();
        }

        /// A bar makes its item views once it is in a window: the items set
        /// before that draw nothing.
        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: forwarding UIView's callback to its superclass on the main thread.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            show(self, &self.ivars().items.borrow(), self.ivars().selected.get());
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // UIKit can give the bar its natural height before the host is
            // sized. Flexible-height autoresizing then adds the host's height
            // to that initial size; fill the host exactly instead.
            // Setting a frame while a transform is applied makes UIKit move the
            // view somewhere else (frame and transform do not mix): while the
            // navigation stack keeps the bar out of sight, its frame is already
            // the host's, so leave it alone.
            if !self.bottom_bar_hidden()
                && let Some(host) = self.superview()
            {
                let frame = host.bounds();
                if self.frame() != frame {
                    self.setFrame(frame);
                }
            }
            // SAFETY: the superclass' own layout.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            let width = self.bounds().size.width;
            let height = self.sizeThatFits(CGSize::new(width, f64::INFINITY)).height;
            if height != self.ivars().height.replace(height) {
                self.ivars().context.set_size(0.0, height as f32);
            }
            if self.bottom_bar_hidden() != self.ivars().applied.get() {
                self.apply_bottom_hidden();
            }
            let size = (width, self.bounds().size.height);
            if !lays_out_items_again(self.ivars().laid_out.get(), size) {
                return;
            }
            self.ivars().laid_out.set(size);
            // Items laid out while the bar had no width, or less height, keep
            // no labels: give them up and set them again for the size it has
            // now.
            self.setItems(None);
            // After the layout pass: items set inside it are not laid out.
            // SAFETY: this zero-argument selector is defined on this class above.
            // NSObject retains the receiver until the main run loop invokes it.
            let _: () = unsafe {
                msg_send![
                    self,
                    performSelector: sel!(nshShowItems),
                    withObject: std::ptr::null::<NSObject>(),
                    afterDelay: 0.0f64
                ]
            };
        }
    }
);

impl NshTabBar {
    /// Puts the bar where its element is (`false`) or a screen below the
    /// bottom of it (`true`), as a layer transform so the frame stays the
    /// app's.
    /// Either of the two, as UIKit's bar is hidden while its tab bar
    /// controller or the page showing says so.
    /// Navigation updates only its own reason; the app keeps ownership of
    /// `TabBar.hidden` across pushes, pops and option updates.
    fn put_bottom_hidden(&self, hidden: bool) {
        self.ivars().visibility.set_navigation(hidden);
        self.apply_bottom_hidden();
    }

    fn bottom_bar_hidden(&self) -> bool {
        self.ivars().visibility.hidden()
    }

    fn apply_bottom_hidden(&self) {
        let hidden = self.bottom_bar_hidden();
        self.ivars().applied.set(hidden);
        // The offset alone does not hide everything: a host the app
        // collapsed leaves the bar no height to move by, and UIKit draws a
        // tab's badge outside the bar's bounds, so the badge stays on screen
        // (#5147). Show the bar before it slides back in; hide it once it is
        // out of sight.
        if !hidden {
            self.setHidden(false);
        }
        // Far enough to clear whatever inset the app left below the bar.
        let offset = if hidden {
            self.bounds().size.height + 200.0
        } else {
            0.0
        };
        // The view's own transform, not its layer's: UIKit scrubs a view
        // animation with an interactive transition (the swipe back follows the
        // finger) only for view properties.
        let transform = objc2_core_foundation::CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: offset,
        };
        self.setTransform(transform);
        if hidden {
            self.hide_when_out_of_sight();
        }
        // Back in place: the frame may have been left stale while hidden.
        if !hidden
            && let Some(host) = self.superview()
            && self.frame() != host.bounds()
        {
            self.setFrame(host.bounds());
        }
    }

    /// Hides a bar that is to stay out of sight, once it no longer moves:
    /// hiding it in the middle of the navigation stack's slide (or a swipe
    /// back the finger is still scrubbing) would cut the slide short.
    fn hide_when_out_of_sight(&self) {
        if !self.bottom_bar_hidden() {
            return;
        }
        let moving = UIView::inheritedAnimationDuration(self.mtm()) > 0.0
            || self
                .layer()
                .animationKeys()
                .is_some_and(|keys| keys.count() > 0);
        if !moving {
            self.setHidden(true);
            return;
        }
        // SAFETY: this zero-argument selector is defined on this class above.
        // NSObject retains the receiver until the main run loop invokes it.
        let _: () = unsafe {
            msg_send![
                self,
                performSelector: sel!(nshHideWhenOutOfSight),
                withObject: std::ptr::null::<NSObject>(),
                afterDelay: 0.1f64
            ]
        };
    }

    fn new(
        mtm: MainThreadMarker,
        items: Rc<RefCell<Vec<Retained<UITabBarItem>>>>,
        context: ComponentContext,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(BarIvars {
            items,
            selected: Cell::new(0),
            labels_hidden: Cell::new(false),
            icon_generation: Cell::new(0),
            svg_icons: RefCell::default(),
            laid_out: Cell::new((0.0, 0.0)),
            height: Cell::new(0.0),
            visibility: Default::default(),
            applied: Cell::new(false),
            context,
        });
        // SAFETY: `UITabBar`'s initializer is `UIView`'s `initWithFrame:`;
        // a bar made with `init` has no item views. The element's layout
        // sets the frame again.
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// Whether a bar laid out at `size` (width, height) sets its items again,
/// having last laid them out at `last`: once it has a width, each time its
/// size changes.
fn lays_out_items_again(last: (f64, f64), size: (f64, f64)) -> bool {
    size.0 >= 1.0 && size != last
}

/// Drawn SVG icons by markup and display scale (its bits); `None` for
/// markup that could not be drawn.
type SvgIcons = HashMap<(String, u64), Option<Retained<UIImage>>>;

/// One tab as the app gave it (`TabBarItem`:
/// `{ title, icon, svg, selectedIcon, selectedSvg, badge }`).
#[derive(Debug, Default, PartialEq)]
struct Tab {
    title: String,
    /// An SF Symbol's name, empty for none.
    icon: String,
    /// SVG markup, empty for none.
    svg: String,
    /// The selected state's SF Symbol, empty for none.
    selected_icon: String,
    /// The selected state's SVG markup, empty for none.
    selected_svg: String,
    /// Its badge: a text, `""` for one with no text, `None` for none.
    badge: Option<String>,
}

/// The tabs of an `items` prop. Missing or non-string fields are treated as absent.
fn parse_items(items: &[JsonValue]) -> Vec<Tab> {
    let text = |item: &JsonValue, key: &str| {
        item.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    items
        .iter()
        .map(|item| Tab {
            title: text(item, "title"),
            icon: text(item, "icon"),
            svg: text(item, "svg"),
            selected_icon: text(item, "selectedIcon"),
            selected_svg: text(item, "selectedSvg"),
            badge: item
                .get("badge")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        })
        .collect()
}

/// Fits the SVG into a 24-point icon slot and lets UIKit tint its alpha mask.
fn svg_image(svg: &str, scale: f64) -> Option<Retained<UIImage>> {
    let pixels = (24.0 * scale).round() as u32;
    let raster = nsh_core::svg::rasterize(svg.as_bytes(), pixels).ok()?;
    let image = crate::image::rgba_image(&raster)?;
    Some(
        UIImage::imageWithCGImage_scale_orientation(&image, scale, UIImageOrientation::Up)
            .imageWithRenderingMode(UIImageRenderingMode::AlwaysTemplate),
    )
}

fn symbol_image(name: &str) -> Option<Retained<UIImage>> {
    if name.is_empty() {
        return None;
    }
    UIImage::systemImageNamed(&NSString::from_str(name))
}

/// The `tint` prop: the theme's `primary` as the core's hex (`None`: the
/// system's).
fn parse_tint(value: Option<&JsonValue>) -> Option<nsh_core::Color> {
    let hex = value?.as_str()?;
    nsh_core::Hsla::parse_hex(hex)
        .ok()
        .map(nsh_core::Color::from)
}

/// Which of a tab's images an SVG drawn in the background fills in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// `image`.
    Normal,
    /// `selectedImage`.
    Selected,
}

/// A tab's image from its symbol and SVG (either may be empty): the drawn
/// SVG from `drawn` or `cached` (keeping it in `drawn`), else the symbol.
/// An SVG not drawn yet is queued in `pending` for `slot` of tab `index`,
/// the symbol standing in meanwhile.
fn tab_image(
    symbol: &str,
    svg: String,
    scale: f64,
    (index, slot): (usize, Slot),
    cached: &SvgIcons,
    drawn: &mut SvgIcons,
    pending: &mut Vec<(usize, Slot, String)>,
) -> Option<Retained<UIImage>> {
    if svg.is_empty() {
        return symbol_image(symbol);
    }
    let key = (svg, scale.to_bits());
    if let Some(image) = drawn.get(&key).or(cached.get(&key)).cloned() {
        drawn.insert(key, image.clone());
        image.or_else(|| symbol_image(symbol))
    } else {
        pending.push((index, slot, key.0));
        symbol_image(symbol)
    }
}

/// Shows `items` on `bar`, with `selected` chosen.
fn show(bar: &NshTabBar, items: &[Retained<UITabBarItem>], selected: usize) {
    if items.is_empty() {
        // An empty list empties the bar: the items it holds belong to a list
        // that is gone, and a bar left holding them keeps them showing and
        // tappable.
        let none = NSArray::new();
        bar.setItems(Some(&none));
        bar.setSelectedItem(None);
        return;
    }
    place_images(bar, items);
    let array = NSArray::from_retained_slice(items);
    bar.setItems(Some(&array));
    bar.setNeedsLayout();
    // An index past the tabs selects none.
    bar.setSelectedItem(items.get(selected).map(|item| &**item));
}

/// How far UIKit's classic tab bar leaves an untitled item's image above the
/// middle of its tab in the stacked layout: measured on the iOS 26.5
/// simulator with `UIDesignRequiresCompatibility` (14 px at 3x).
const CLASSIC_UNTITLED_IMAGE_DROP: f64 = 14.0 / 3.0;

/// Centers the items' images when the titles are hidden. The classic bar's
/// stacked layout (compact width) keeps an untitled item's image where it
/// sits above a title; its inline layout (regular width) and Liquid Glass
/// center it already. Called whenever the items are shown, which a change
/// of the bar's size (and so of its size class) does again.
fn place_images(bar: &NshTabBar, items: &[Retained<UITabBarItem>]) {
    let stacked_classic = bar.ivars().labels_hidden.get()
        && classic_bar()
        // SAFETY: a plain getter on the main thread.
        && unsafe { bar.traitCollection().horizontalSizeClass() }
            == UIUserInterfaceSizeClass::Compact;
    let drop = if stacked_classic {
        CLASSIC_UNTITLED_IMAGE_DROP
    } else {
        0.0
    };
    let insets = UIEdgeInsets {
        top: drop,
        left: 0.0,
        bottom: -drop,
        right: 0.0,
    };
    for item in items {
        if item.imageInsets() != insets {
            item.setImageInsets(insets);
        }
    }
}

/// Whether UIKit draws its classic tab bar: before iOS 26, or on iOS 26 for
/// an app whose `Info.plist` sets `UIDesignRequiresCompatibility`.
fn classic_bar() -> bool {
    static CLASSIC: OnceLock<bool> = OnceLock::new();
    *CLASSIC.get_or_init(|| {
        !crate::visual::has_glass()
            || NSBundle::mainBundle()
                .objectForInfoDictionaryKey(ns_string!("UIDesignRequiresCompatibility"))
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_some_and(|value| value.boolValue())
    })
}

struct DelegateIvars {
    context: ComponentContext,
}

define_class!(
    /// Reports the tab the user chose, by its index (the item's tag).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct TabDelegate;

    unsafe impl NSObjectProtocol for TabDelegate {}

    unsafe impl UITabBarDelegate for TabDelegate {
        #[unsafe(method(tabBar:didSelectItem:))]
        fn did_select(&self, _bar: &UITabBar, item: &UITabBarItem) {
            self.ivars()
                .context
                // The index itself (the core's `TabBarEvent::Change`; JS hears
                // `onChange({ index })`).
                .emit("change", serde_json::json!(item.tag() as u32));
        }
    }
);

impl TabDelegate {
    fn new(mtm: MainThreadMarker, context: ComponentContext) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars { context });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// The glyph of a badge with no text: a dot, drawn in the badge's red on a
/// clear badge. Header bar buttons draw theirs the same way.
pub(crate) const DOT_GLYPH: &str = "\u{25CF}";

/// The size of the dot's glyph: a 7 pt dot, as small as Android's.
pub(crate) const DOT_FONT_SIZE: f64 = 9.0;

/// Shows a badge with no text as a small dot. UIKit draws an empty badge as
/// large as a one-digit one whatever its font, but sizes a badge with text
/// to the text: the dot is a glyph in the badge's red on a clear badge, in
/// the place UIKit gives badges.
fn set_dot_badge(item: &UITabBarItem) {
    item.setBadgeValue(Some(&NSString::from_str(DOT_GLYPH)));
    item.setBadgeColor(Some(&UIColor::clearColor()));
    // SAFETY: immutable UIKit constants.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let font = UIFont::systemFontOfSize(DOT_FONT_SIZE);
    let color = UIColor::systemRedColor();
    let attributes = NSDictionary::from_retained_objects(
        &keys,
        &[
            Retained::into_super(Retained::into_super(font)),
            Retained::into_super(Retained::into_super(color)),
        ],
    );
    for state in [UIControlState::Normal, UIControlState::Selected] {
        // SAFETY: a valid text attributes dictionary.
        unsafe { item.setBadgeTextAttributes_forState(Some(&attributes), state) };
    }
}

/// The tab bar of one `TabBar` element.
pub(crate) struct SystemTabBar {
    bar: Retained<NshTabBar>,
    items: Rc<RefCell<Vec<Retained<UITabBarItem>>>>,
    /// The current tabs' titles, in order: the items' titles, or with the
    /// labels hidden their VoiceOver labels.
    titles: Vec<String>,
    mtm: MainThreadMarker,
    _delegate: Retained<TabDelegate>,
}

/// Shows `title` under `item`'s icon, or with `hidden` gives it to VoiceOver
/// alone: an item with no title is still a tab VoiceOver names.
fn set_title(item: &UITabBarItem, title: &str, hidden: bool, mtm: MainThreadMarker) {
    let title = NSString::from_str(title);
    if hidden {
        item.setTitle(None);
        item.setAccessibilityLabel(Some(&title), mtm);
    } else {
        item.setTitle(Some(&title));
        item.setAccessibilityLabel(None, mtm);
    }
}

impl SystemTabBar {
    /// Makes the items from the tabs the app gave and shows them, with the
    /// current selection.
    fn rebuild(&mut self, tabs: Vec<Tab>) {
        let ivars = self.bar.ivars();
        let generation = ivars.icon_generation.get().wrapping_add(1);
        ivars.icon_generation.set(generation);
        let scale = self.display_scale();
        let mut cached = ivars.svg_icons.take();
        let mut drawn = HashMap::new();
        let mut pending = Vec::new();
        self.titles = tabs.iter().map(|tab| tab.title.clone()).collect();
        let items: Vec<_> = tabs
            .into_iter()
            .enumerate()
            .map(|(index, tab)| {
                let Tab {
                    title,
                    icon,
                    svg,
                    selected_icon,
                    selected_svg,
                    badge,
                } = tab;
                let image = tab_image(
                    &icon,
                    svg,
                    scale,
                    (index, Slot::Normal),
                    &cached,
                    &mut drawn,
                    &mut pending,
                );
                // None: UIKit shows `image` for the selected state too, also
                // while a selected SVG with no named fallback is being drawn.
                let selected_image = tab_image(
                    &selected_icon,
                    selected_svg,
                    scale,
                    (index, Slot::Selected),
                    &cached,
                    &mut drawn,
                    &mut pending,
                );
                let item = UITabBarItem::initWithTitle_image_tag(
                    UITabBarItem::alloc(self.mtm),
                    None,
                    image.as_deref(),
                    index as isize,
                );
                set_title(&item, &title, ivars.labels_hidden.get(), self.mtm);
                // Drawn as a template, tinted as `image` is.
                if let Some(selected_image) = selected_image {
                    item.setSelectedImage(Some(&selected_image));
                }
                // The system's badge, in its color; VoiceOver says it with
                // the tab. An empty text is a small dot.
                match badge.as_deref() {
                    Some("") => set_dot_badge(&item),
                    Some(badge) => item.setBadgeValue(Some(&NSString::from_str(badge))),
                    None => {}
                }
                item
            })
            .collect();
        // Only the current tabs' icons are kept.
        cached.clear();
        ivars.svg_icons.replace(drawn);
        *self.items.borrow_mut() = items;
        let items = self.items.borrow();
        show(&self.bar, &items, ivars.selected.get());
        drop(items);
        if pending.is_empty() {
            return;
        }

        let bar = MainThreadBound::new(Weak::new(&*self.bar), self.mtm);
        DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::Default,
        ))
        .exec_async(move || {
            let images: Vec<_> = pending
                .into_iter()
                .map(|(index, slot, svg)| {
                    let image = svg_image(&svg, scale);
                    (index, slot, svg, image)
                })
                .collect();
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue");
                let Some(bar) = bar.into_inner(mtm).load() else {
                    return;
                };
                let ivars = bar.ivars();
                if ivars.icon_generation.get() != generation {
                    return;
                }
                let items = ivars.items.borrow();
                let mut cache = ivars.svg_icons.borrow_mut();
                for (index, slot, svg, image) in images {
                    if let Some(image) = image.as_deref() {
                        match slot {
                            Slot::Normal => items[index].setImage(Some(image)),
                            Slot::Selected => items[index].setSelectedImage(Some(image)),
                        }
                    }
                    cache.insert((svg, scale.to_bits()), image);
                }
            });
        });
    }

    /// The bar's display scale, the screen's before the bar has inherited
    /// its window's traits.
    fn display_scale(&self) -> f64 {
        // SAFETY: reading the bar's traits on the main thread.
        let scale = unsafe { self.bar.traitCollection().displayScale() };
        if scale > 0.0 {
            return scale;
        }
        #[allow(deprecated)]
        self.bar.window().map_or_else(
            || UIScreen::mainScreen(self.mtm).scale(),
            |window| window.screen().scale(),
        )
    }
}

impl NativeComponent for SystemTabBar {
    fn view(&self) -> &UIView {
        &self.bar
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        // `TabBar`'s own props arrive as `$items` and `$selectedIndex`.
        match (name.strip_prefix('$').unwrap_or(name), value) {
            ("items", value) => {
                let items = value.and_then(JsonValue::as_array);
                self.rebuild(items.map(|items| parse_items(items)).unwrap_or_default());
            }
            ("labelVisibility", value) => {
                // Removed (or a name this backend does not know): visible,
                // the default.
                let hidden = value.and_then(JsonValue::as_str) == Some("hidden");
                if hidden == self.bar.ivars().labels_hidden.replace(hidden) {
                    return;
                }
                // The items stay: only their titles change, as with a
                // selection.
                let items = self.items.borrow();
                for (item, title) in items.iter().zip(&self.titles) {
                    set_title(item, title, hidden, self.mtm);
                }
                place_images(&self.bar, &items);
                self.bar.setNeedsLayout();
            }
            ("hidden", value) => {
                let hidden = value.and_then(JsonValue::as_bool).unwrap_or(false);
                // The visible stack owns the other hiding reason.
                self.bar.ivars().visibility.set_app(hidden);
                self.bar.apply_bottom_hidden();
            }
            ("selectedIndex", value) => {
                // Removed (or not a whole number): the first tab, the default.
                let selected = value.and_then(JsonValue::as_u64).unwrap_or(0) as usize;
                self.bar.ivars().selected.set(selected);
                let items = self.items.borrow();
                // Only the selection: the items and their layout stay.
                self.bar
                    .setSelectedItem(items.get(selected).map(|item| &**item));
            }
            ("tint", value) => {
                // The bar draws its selected item in its `tintColor`.
                let tint = parse_tint(value).map(|c| {
                    let (r, g, b, a) = c.to_f64();
                    UIColor::colorWithRed_green_blue_alpha(r, g, b, a)
                });
                // SAFETY: a plain setter on the main thread; `None` restores
                // the inherited tint.
                unsafe { self.bar.setTintColor(tint.as_deref()) };
            }
            _ => {}
        }
    }
}

/// Makes the bar of each `TabBar` element (`nsh_core::platform::TAB_BAR_COMPONENT`),
/// which every surface has (`Components::default`).
pub(crate) fn factory() -> ComponentFactory {
    Rc::new(|context: ComponentContext| {
        let mtm = MainThreadMarker::new().expect("the tab bar is made on the main thread");
        let items = Rc::new(RefCell::new(Vec::new()));
        let bar = NshTabBar::new(mtm, items.clone(), context.clone());
        let delegate = TabDelegate::new(mtm, context.clone());
        bar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Box::new(SystemTabBar {
            bar,
            items,
            titles: Vec::new(),
            mtm,
            _delegate: delegate,
        }) as Box<dyn NativeComponent>
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        Slot, SvgIcons, Tab, lays_out_items_again, parse_items, parse_tint, svg_image,
        symbol_image, tab_image,
    };

    /// The items are laid out again for every new size once the bar has a
    /// width: a bar left to its intrinsic height grows from the height it
    /// has out of a window (49) to the one it reports in it (83), width
    /// unchanged, and only items laid out at that height show their titles.
    #[test]
    fn items_are_laid_out_again_when_the_bar_grows() {
        assert!(!lays_out_items_again((0.0, 0.0), (0.0, 49.0)));
        assert!(lays_out_items_again((0.0, 0.0), (430.0, 49.0)));
        assert!(lays_out_items_again((430.0, 49.0), (430.0, 83.0)));
        assert!(!lays_out_items_again((430.0, 83.0), (430.0, 83.0)));
        assert!(lays_out_items_again((430.0, 83.0), (932.0, 83.0)));
    }

    #[test]
    fn tabs_carry_their_titles_icons_svgs_and_badges() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 12'><path d='M0 0h24v12H0z'/></svg>";
        let tabs = parse_items(&[
            json!({ "title": "Records", "icon": "list.bullet", "svg": svg, "badge": "3" }),
            json!({ "title": "Stats", "svg": false, "badge": "" }),
            json!({ "title": "Home", "icon": "house", "selectedIcon": "house.fill", "selectedSvg": svg }),
        ]);
        assert_eq!(
            tabs,
            [
                Tab {
                    title: "Records".into(),
                    icon: "list.bullet".into(),
                    svg: svg.into(),
                    badge: Some("3".into()),
                    ..Tab::default()
                },
                Tab {
                    title: "Stats".into(),
                    badge: Some(String::new()),
                    ..Tab::default()
                },
                Tab {
                    title: "Home".into(),
                    icon: "house".into(),
                    selected_icon: "house.fill".into(),
                    selected_svg: svg.into(),
                    ..Tab::default()
                },
            ]
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_icons_fit_at_display_scale_as_templates() {
        use objc2_core_foundation::CGSize;
        use objc2_ui_kit::UIImageRenderingMode;

        let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 48 24'><path d='M0 0h48v24H0z'/></svg>";
        let image = svg_image(svg, 3.0).unwrap();
        // SAFETY: these properties are read on the thread that made the image.
        unsafe {
            assert_eq!(image.size(), CGSize::new(24.0, 12.0));
            assert_eq!(image.scale(), 3.0);
            assert_eq!(image.renderingMode(), UIImageRenderingMode::AlwaysTemplate);
        }
    }

    /// A tab's selected SVG is drawn and cached as its icon's is; one already
    /// drawn is shown at once and kept for the next list, a new one is
    /// queued for `selectedImage` with its symbol meanwhile.
    #[test]
    fn selected_svgs_are_cached_and_queued_beside_the_icons() {
        let scale = 2.0f64;
        let drawn_svg = "<svg drawn/>".to_string();
        let mut cached = SvgIcons::new();
        cached.insert((drawn_svg.clone(), scale.to_bits()), symbol_image("house"));
        let (mut drawn, mut pending) = (SvgIcons::new(), Vec::new());

        let image = tab_image(
            "",
            drawn_svg.clone(),
            scale,
            (0, Slot::Normal),
            &cached,
            &mut drawn,
            &mut pending,
        );
        assert!(image.is_some());
        let selected = tab_image(
            "house.fill",
            "<svg new/>".into(),
            scale,
            (0, Slot::Selected),
            &cached,
            &mut drawn,
            &mut pending,
        );
        // SAFETY: the property is read on the thread that fetched the image.
        assert!(unsafe { selected.unwrap().isSymbolImage() });
        assert!(
            tab_image(
                "",
                String::new(),
                scale,
                (1, Slot::Selected),
                &cached,
                &mut drawn,
                &mut pending
            )
            .is_none()
        );
        assert_eq!(pending, [(0, Slot::Selected, "<svg new/>".to_string())]);
        assert!(drawn.contains_key(&(drawn_svg, scale.to_bits())));
    }

    #[test]
    fn symbols_are_named_and_invalid_svgs_draw_nothing() {
        let symbol = symbol_image("house").unwrap();
        // SAFETY: the property is read on the thread that fetched the image.
        unsafe { assert!(symbol.isSymbolImage()) };
        assert!(symbol_image("").is_none());
        assert!(svg_image("<svg", 2.0).is_none());
    }

    /// The core's hex is the tint; anything else is none (the system's).
    #[test]
    fn the_tint_is_the_cores_hex_color() {
        assert_eq!(
            parse_tint(Some(&json!("#26251E"))),
            Some(nsh_core::Color(0x26251eff))
        );
        assert_eq!(
            parse_tint(Some(&json!("#EDECE600"))),
            Some(nsh_core::Color(0xedece600))
        );
        assert_eq!(parse_tint(Some(&json!(null))), None);
        assert_eq!(parse_tint(Some(&json!("primary"))), None);
        assert_eq!(parse_tint(None), None);
    }
}
