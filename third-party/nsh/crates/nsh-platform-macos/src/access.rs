//! Accessibility: roles, labels, values and states of views for VoiceOver
//! (`NSAccessibility`), from the views' `ViewProps` and text.
//!
//! Every [`NshView`] is an `NSView`, which implements `NSAccessibility`
//! with settable attributes; this module sets them. Each view gets:
//!
//! - a role ([`role_for`]): the `accessibilityRole`'s, static text for
//!   text views, a button for views with press handlers, an image for
//!   labelled images, a group for other labelled views, none otherwise (the
//!   view is no element then, and VoiceOver goes through to its children);
//! - its label (`accessibilityLabel`; a text view's text is its value, as
//!   VoiceOver reads static text), its help (`accessibilityDescription`
//!   and `accessibilityHint`, as WebKit gives `aria-description` the help),
//!   its value (`accessibilityValue`: a range for range roles, the text
//!   otherwise; the checked state of checkable roles) and its states
//!   (`accessibilityState`);
//! - buttons, links, tabs, checkboxes, radios, switches, menu items,
//!   options and tree items fold their content into their name, and so
//!   does `accessible={true}`: VoiceOver reaches only the controls inside
//!   them, and one without a label is named by the texts and labels of
//!   its content ([`content_label`]; static text's value,
//!   [`content_value`]), as on Windows and GPUI;
//!   `accessibilityElementsHidden` hides it and its subtree, and so does
//!   `visibility: hidden`, as in a browser (only its layer is hidden, which
//!   VoiceOver does not see);
//! - its `testID` as its accessibility identifier (what UI tests find).
//!
//! A scroll view is a scroll area (`AXScrollArea`) with a scroll bar on its
//! axis whose value is where it is scrolled to ([`scroll_bar`]).
//!
//! Its screen frame follows the layer tree, including ancestor transforms
//! and scroll containers, rather than AppKit's untransformed view frames.
//! A scroll view's children, and a list's in its parent's viewport, are
//! read in the order they are on screen ([`in_reading_order`]).
//!
//! Live regions are emulated by announcing a changed label or text
//! (`NSAccessibilityAnnouncementRequestedNotification`). An alert
//! (`role="alert"`) is an assertive live region read whole, as a browser
//! reads ARIA's: as it appears and when its content changes, once the
//! batch is in ([`batch_applied`]), unless the app announced the same text
//! in that batch, or the batch deleted an alert that read it (the app
//! rebuilt that alert under another parent: it moved);
//! `AXPress` presses a view that takes presses, or performs its
//! `activate` action, as Return does when it has the keyboard focus
//! (`crate::input::accessibility_press`); `increment` and `decrement` are
//! the element's `AXIncrement` and `AXDecrement`, and its other
//! `accessibilityActions` are its custom actions ([`custom_actions`]).
//!
//! Every update is diffed against what was last given to AppKit
//! ([`Applied`]): `ViewProps` also carries touch properties, and `Text`
//! items come again on every relayout.

pub(crate) mod scroll_bar;
pub(crate) mod table;
pub(crate) mod text_spans;

use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

use dispatch2::DispatchQueue;
use nsh_core::{
    Accessibility, AccessibilityRole as Role, AttributedText, Checked, EventKind, EventMask,
    EventPayload, LiveRegion, MountBatch, NodeId, PayloadValue, Point, Points, ViewKind, ViewStyle,
    geometry::Axis, scroll::reading_order,
};
use objc2::{
    AnyThread, MainThreadMarker, MainThreadOnly, Message, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityAnnouncementKey,
    NSAccessibilityAnnouncementRequestedNotification, NSAccessibilityCustomAction,
    NSAccessibilityLayoutChangedNotification, NSAccessibilityPostNotificationWithUserInfo,
    NSAccessibilityPriorityKey, NSAccessibilityPriorityLevel, NSAccessibilityUIElementsKey, NSView,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSRect, NSString};

use crate::view::{NshView, ViewState, superview};

/// What text accessibility reads, omitting inline views' placeholder characters.
fn spoken(text: &AttributedText) -> std::borrow::Cow<'_, str> {
    if text.attachments.is_empty() {
        text.visible_text()
    } else {
        std::borrow::Cow::Owned(text.text_without_attachments(0..text.len_utf16()))
    }
}

/// Runs `request`, one of the `NSAccessibility` methods NSH implements, on
/// the main thread and returns its answer.
///
/// AppKit answers clients in other processes (VoiceOver, UI tests) on the
/// main thread, but an `AXUIElement` client in this process on the client's
/// own thread: an app that hit-tests or reads its own windows from a
/// background thread runs these methods there. The views' state is the main
/// thread's (a `RefCell`), which the main thread may hold to change at that
/// moment, so the request waits for the main queue. The crate's unit tests
/// make views on libtest's threads, with no main queue running: there it
/// runs in place.
pub(crate) fn on_main<R>(request: impl FnOnce() -> R) -> R {
    if cfg!(test) || MainThreadMarker::new().is_some() {
        return request();
    }
    /// The request and its answer, which only the main thread uses while
    /// this thread waits for it.
    struct Waited<T>(T);
    // SAFETY: `exec_sync` returns only after the main thread ran the
    // request: the values move to it and back, and are never used by two
    // threads at once.
    unsafe impl<T> Send for Waited<T> {}
    let request = Waited(request);
    let mut answer = Waited(None);
    let slot = &mut answer;
    DispatchQueue::main().exec_sync(move || {
        let request = request;
        slot.0 = Some((request.0)());
    });
    answer
        .0
        .expect("the main queue runs the request before exec_sync returns")
}

/// The drawn bounds in AppKit screen coordinates. Convert through the
/// layer tree first: NSView's conversions omit layer transforms. The
/// outermost layer-backed view bridges back to window coordinates, also
/// when the surface is embedded in another view.
pub(crate) fn frame(view: &NSView) -> Option<NSRect> {
    if let Some(layer) = leaf_layer(view) {
        let size = view.frame().size;
        let rect = NSRect::new(objc2_foundation::NSPoint::new(0.0, 0.0), size);
        return frame_in(view, &layer, rect);
    }
    frame_of(view, view.layer()?.bounds())
}

/// The layer that shows `view` when it is a leaf (#2066): its layer in its
/// parent's (a cell leaf's box, a text's content layer), with its origin at
/// the view's. Its view's own layer is in no layer tree, so converting from
/// it drops every ancestor's offset (#4314).
fn leaf_layer(view: &NSView) -> Option<Retained<objc2_quartz_core::CALayer>> {
    NshView::from_ns(view)
        .filter(NshView::is_leaf_layer)
        .and_then(|v| v.shown_layer())
}

/// `children` (AppKit's accessibility children of `view`) with `view`'s
/// leaves (#2066), which are in no view hierarchy for AppKit to list. A
/// plain one (a row with a rule) is no element: as AppKit does for a view,
/// the elements inside it are listed in its place.
pub(crate) fn with_leaves(
    view: &NshView,
    children: Option<Retained<NSArray>>,
) -> Option<Retained<NSArray>> {
    fn list(leaf: &NshView, out: &mut Vec<Retained<AnyObject>>) {
        if leaf.try_state().is_some_and(|s| is_plain(&s)) {
            // Its own leaves, read through the same way.
            out.extend(
                leaf.ns()
                    .accessibilityChildren()
                    .iter()
                    .flat_map(|c| c.iter()),
            );
        } else {
            out.push(AsRef::<AnyObject>::as_ref(leaf.ns()).retain());
        }
    }
    if let Some(all) = view.mixed_children() {
        // In their order: the AppKit children that are views of its
        // children go where those are.
        let kids: Vec<Retained<AnyObject>> = children.iter().flat_map(|c| c.iter()).collect();
        let mut out: Vec<Retained<AnyObject>> = Vec::with_capacity(kids.len() + all.len());
        let mut used = vec![false; kids.len()];
        for child in &all {
            let ns: &NSView = child.ns();
            if child.is_leaf_layer() {
                list(child, &mut out);
                continue;
            }
            for (i, k) in kids.iter().enumerate() {
                if used[i] {
                    continue;
                }
                let inside = k
                    .downcast_ref::<NSView>()
                    .map(Message::retain)
                    .or_else(|| text_spans::owner(k))
                    .is_some_and(|v| v.isDescendantOf(ns));
                if inside {
                    used[i] = true;
                    out.push(k.clone());
                }
            }
        }
        out.extend(
            kids.iter()
                .zip(used)
                .filter(|(_, u)| !u)
                .map(|(k, _)| k.clone()),
        );
        return Some(NSArray::from_retained_slice(&out));
    }
    let leaves = view.leaf_children();
    if leaves.is_empty() {
        return children;
    }
    let mut out: Vec<Retained<AnyObject>> = children.iter().flat_map(|c| c.iter()).collect();
    for leaf in &leaves {
        list(leaf, &mut out);
    }
    Some(NSArray::from_retained_slice(&out))
}

/// The view in the window hierarchy that `view` is drawn in: itself, or
/// for a leaf (#2066), the parent whose layer its layer is in.
fn hosting(view: &NSView) -> Retained<NSView> {
    // A leaf's parent may be a leaf too (a cell's text, #2066).
    let mut at = view.retain();
    while let Some(parent) = NshView::from_ns(&at)
        .filter(NshView::is_leaf_layer)
        .and_then(|v| v.parent_view())
    {
        at = AsRef::<NSView>::as_ref(parent.ns()).retain();
    }
    at
}

/// A rectangle of a view in AppKit screen coordinates, including layer transforms.
pub(crate) fn frame_of(view: &NSView, rect: NSRect) -> Option<NSRect> {
    match leaf_layer(view) {
        Some(layer) => frame_in(view, &layer, rect),
        None => frame_in(view, &*view.layer()?, rect),
    }
}

/// [`frame_of`] for a rectangle of `layer`, which shows `view`.
fn frame_in(view: &NSView, layer: &objc2_quartz_core::CALayer, rect: NSRect) -> Option<NSRect> {
    let host = hosting(view);
    let window = host.window()?;
    let mut outer = host.clone();
    let mut parent = superview(&host);
    while let Some(view) = parent {
        parent = superview(&view);
        if view.layer().is_some() {
            outer = view;
        }
    }
    let bounds = layer.convertRect_toLayer(rect, outer.layer().as_deref());
    Some(window.convertRectToScreen(outer.convertRect_toView(bounds, None)))
}

/// What was last given to AppKit for one view.
#[derive(Debug, Default)]
pub(crate) struct Applied {
    /// The applied description; `None` until the first update.
    spec: Option<Box<Spec>>,
    /// The text a text view's label was taken from.
    text: Option<Arc<AttributedText>>,
    /// The `testID` set as the identifier.
    pub(crate) test_id: Option<Arc<str>>,
    /// Whether the view was an accessibility element last time: AppKit is
    /// only called for a role or a hidden flag that changed, since writing
    /// all fifteen attributes per changed text is what a ticking table
    /// spends most of its main-thread time on.
    ax: AxState,
    /// `spec` is not on the view's attributes yet ([`settle`]).
    pending: bool,
    /// Stable, non-view columns, created only when an AX client asks.
    columns: Vec<Retained<table::Column>>,
    /// Inline text elements, created only when an AX client asks.
    text_spans: Option<std::rc::Rc<text_spans::Snapshot>>,
    /// A scroll area's scroll bar, created only when an AX client asks.
    scroll_bar: Option<Retained<scroll_bar::ScrollBar>>,
    /// The active descendant last told of ([`relations_changed`]).
    active: Option<nsh_core::NodeId>,
}

/// Which of its children VoiceOver reaches through a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reached {
    /// AppKit's.
    All,
    /// The controls among AppKit's, inside its content too ([`controls`]):
    /// the view folds its content into its name (a button, a tab,
    /// `accessible={true}`).
    Controls,
    /// None (`accessibilityElementsHidden`, `visibility: hidden`).
    None,
}

/// Which of its children VoiceOver reaches through the view of `s`.
///
/// The view answers them itself: `setAccessibilityChildren:` cannot be
/// undone, as `nil` leaves the view without children rather than with
/// AppKit's again, so a subtree shown again stayed out of reach.
pub(crate) fn reached(s: &ViewState) -> Reached {
    let Some(spec) = s.access().and_then(|a| a.spec.as_deref()) else {
        return Reached::All;
    };
    if spec.hidden {
        Reached::None
    } else if spec.grouped {
        Reached::Controls
    } else {
        Reached::All
    }
}

/// The controls among `children` (AppKit's of a view that folds its
/// content): its content (texts, images, groups) is in its name instead,
/// and the controls inside that content are reached in its place, as the
/// Windows and GPUI backends fold it.
pub(crate) fn controls(children: Option<Retained<NSArray>>) -> Retained<NSArray> {
    let mut out: Vec<Retained<AnyObject>> = Vec::new();
    fn gather(children: Option<Retained<NSArray>>, out: &mut Vec<Retained<AnyObject>>) {
        for child in children.iter().flat_map(|c| c.iter()) {
            if text_spans::is_static(&child) {
                continue;
            }
            let content = child.downcast_ref::<NSView>().filter(|view| {
                NshView::from_ns(view)
                    .is_some_and(|v| v.try_state().is_some_and(|s| is_content(&s)))
            });
            match content {
                Some(view) => gather(view.accessibilityChildren(), out),
                None => out.push(child),
            }
        }
    }
    gather(children, &mut out);
    NSArray::from_retained_slice(&out)
}

/// AppKit's accessibility `children` of `view` in the order they are on
/// screen, for a scroll view (along its axis) and a list in its parent's
/// viewport (`ViewProps::screen_order`, along the list's), as the other
/// desktop backends read them ([`reading_order`]): a list recycles its
/// cells, so its subviews are not in their rows' order. Each element goes
/// by the frame of the child view it is in (AppKit's children are the
/// elements inside the subviews that are none). Any other view's children,
/// and those with an element that is no view of a child, stay in tree
/// order.
pub(crate) fn in_reading_order(
    view: &NshView,
    children: Option<Retained<NSArray>>,
) -> Option<Retained<NSArray>> {
    let axis = view.try_state().and_then(|s| match &s.scroll {
        Some(scroll) if scroll.horizontal => Some(Axis::Horizontal),
        Some(_) => Some(Axis::Vertical),
        None => s.props().screen_order,
    });
    let (Some(axis), Some(list)) = (axis, children.as_ref()) else {
        return children;
    };
    if list.count() < 2 {
        return children;
    }
    let mut keyed = Vec::with_capacity(list.count());
    for child in list.iter() {
        let native = child
            .downcast_ref::<NSView>()
            .map(Message::retain)
            .or_else(|| text_spans::owner(&child));
        let Some(origin) = native.as_deref().and_then(|v| child_origin(view, v)) else {
            return children;
        };
        keyed.push((origin, child));
    }
    reading_order(axis, &mut keyed, |(origin, _)| *origin);
    let ordered: Vec<Retained<AnyObject>> = keyed.into_iter().map(|(_, child)| child).collect();
    Some(NSArray::from_retained_slice(&ordered))
}

/// The frame origin of the child of `parent` that `view` is or is in.
fn child_origin(parent: &NshView, view: &NSView) -> Option<Point<Points>> {
    let container = parent.container();
    let mut at = view.retain();
    loop {
        // A leaf (#2066) is in no view hierarchy.
        if let Some(leaf) = NshView::from_ns(&at).filter(NshView::is_leaf_layer) {
            let above = leaf.parent_view()?;
            if std::ptr::eq(above.ns(), parent.ns()) {
                break;
            }
            at = above.ns().retain();
            continue;
        }
        let above = superview(&at)?;
        if std::ptr::eq(&*above, &*container) {
            break;
        }
        at = above;
    }
    let child = NshView::from_ns(&at)?;
    child.try_state().map(|s| s.frame.origin)
}

/// The one of `children`, the accessibility children of `view`, whose
/// frame holds `point` and that is drawn over the others there. The
/// children are in reading order ([`in_reading_order`]), also those
/// AppKit lists in place of a view that is no element.
pub(crate) fn drawn_at(
    view: &NshView,
    children: &NSArray,
    point: objc2_foundation::NSPoint,
) -> Option<Retained<AnyObject>> {
    children
        .iter()
        .filter(|c| {
            // SAFETY: an accessibility child implements NSAccessibility.
            let frame: NSRect = unsafe { msg_send![&**c, accessibilityFrame] };
            objc2_foundation::NSPointInRect(point, frame)
        })
        .map(|c| (drawn(view, &c), c))
        .reduce(|top, c| if c.0 > top.0 { c } else { top })
        .map(|(_, c)| c)
}

/// Where Core Animation draws `element`, an accessibility child of `view`:
/// for each layer on the way down from the view's to the one showing the
/// element, its place among its siblings (`zPosition`, then order). A
/// later place is drawn over an earlier one. `None`, below the others,
/// for an element that is no view of NSH's (a scroll bar, a hosted AppKit
/// view).
fn drawn(view: &NshView, element: &AnyObject) -> Option<Vec<(f64, usize)>> {
    let mut layer = NshView::from_ns(element.downcast_ref::<NSView>()?)?.shown_layer()?;
    let top = view.shown_layer()?;
    let mut places = Vec::new();
    while !std::ptr::eq(&*layer, &*top) {
        let parent = layer.superlayer()?;
        // SAFETY: a main-thread read of the layer tree.
        let siblings = unsafe { parent.sublayers() }?;
        let at = siblings.iter().position(|l| std::ptr::eq(&*l, &*layer))?;
        places.push((layer.zPosition(), at));
        layer = parent;
    }
    places.reverse();
    Some(places)
}

/// True when the view of `s` is content an element folds into its name.
fn is_content(s: &ViewState) -> bool {
    s.access()
        .and_then(|a| a.spec.as_ref())
        .is_some_and(|spec| !spec.hidden && spec.role.is_content())
}

/// True when the view of `s` is no element: the elements inside it are
/// listed in its place, by AppKit or for a leaf by [`with_leaves`].
fn is_plain(s: &ViewState) -> bool {
    s.access()
        .and_then(|a| a.spec.as_ref())
        .is_none_or(|spec| spec.role == Ax::Generic)
}

/// The name of a view that folds its content and has no label of its own,
/// as its label: the texts and labels inside it ([`gather_name`]). Static
/// text (an option, a tree item) reads it as its value instead
/// ([`content_value`]).
pub(crate) fn content_label(view: &NshView) -> Option<String> {
    folded_name(view, false)
}

/// [`content_label`] for the elements that read their name as their value
/// ([`Ax::reads_value`]), as [`spec_for`] puts a label there: VoiceOver
/// reads static text's value. A value the app gives comes after it, as
/// after a label.
pub(crate) fn content_value(view: &NshView) -> Option<String> {
    folded_name(view, true)
}

/// The folded name of `view`, if it goes to its value (`as_value`) or else
/// its label: none when the view does not fold its content, or has a label
/// of its own (already its label or its value).
fn folded_name(view: &NshView, as_value: bool) -> Option<String> {
    let value_text = {
        let s = view.try_state()?;
        if reached(&s) != Reached::Controls || s.props().accessibility.label.is_some() {
            return None;
        }
        if s.access()?.spec.as_deref()?.role.reads_value() != as_value {
            return None;
        }
        s.props()
            .accessibility
            .value
            .as_ref()
            .and_then(|v| v.text.as_deref())
            .map(str::to_owned)
    };
    let mut name = String::new();
    gather_name(view.ns(), &mut name);
    if name.is_empty() {
        return None;
    }
    Some(match value_text.filter(|_| as_value) {
        Some(v) => format!("{name}, {v}"),
        None => name,
    })
}

/// The longest name gathered from content.
const MAX_NAME: usize = 1000;

/// Appends the texts and labels of `view`'s content to `out`.
fn gather_name(view: &NSView, out: &mut String) {
    let leaves = NshView::from_ns(view)
        .map(|v| v.leaf_children())
        .unwrap_or_default();
    let leaves = leaves
        .iter()
        .map(|l| AsRef::<NSView>::as_ref(l.ns()).retain());
    for child in view.subviews().iter().chain(leaves) {
        if out.len() >= MAX_NAME {
            return;
        }
        let Some(nsh) = NshView::from_ns(&child) else {
            // A container of ours (a scroll view's content): what is in it.
            gather_name(&child, out);
            continue;
        };
        let Some(s) = nsh.try_state() else { continue };
        let own = match s.access().and_then(|a| a.spec.as_deref()) {
            Some(spec) if spec.hidden => continue,
            // Controls inside are elements of their own.
            Some(spec) if spec.role != Ax::Generic && !spec.role.is_content() => continue,
            _ => s
                .props()
                .accessibility
                .label
                .as_deref()
                .map(str::to_owned)
                .or_else(|| s.text.as_ref().map(|t| spoken(&t.text).into_owned())),
        };
        drop(s);
        match own {
            Some(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(text);
                }
            }
            None => gather_name(&child, out),
        }
    }
}

/// The accessible name of `view`: its `accessibilityLabel`, a text view's text,
/// else (for grouping elements) the texts and labels inside it.
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub(crate) fn name_of(view: &NshView) -> Option<String> {
    if view.ns().isHidden() {
        return None;
    }
    let s = view.try_state()?;
    if s.style().hidden || s.props().accessibility.hidden {
        return None;
    }
    if let Some(label) = &s.props().accessibility.label {
        return Some(label.to_string());
    }
    if let Some(t) = &s.text {
        return Some(t.text.text.clone());
    }
    let role = role_for(&s.props().accessibility, s.kind, is_pressable(s.events));
    let grouping = (s.props().accessibility.accessible != Some(false)
        && matches!(
            role,
            Ax::Button
                | Ax::Toggle
                | Ax::Link
                | Ax::CheckBox
                | Ax::Switch
                | Ax::Radio
                | Ax::Tab
                | Ax::MenuItem
                | Ax::Option
                | Ax::TreeItem
        ))
        || (s.props().accessibility.accessible == Some(true) && s.kind != ViewKind::Text);
    drop(s);
    if !grouping {
        return None;
    }
    let mut name = String::new();
    content_name(view, &mut name);
    (!name.is_empty()).then_some(name)
}

#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
fn content_name(view: &NshView, out: &mut String) {
    for child in view.child_views() {
        if child.ns().isHidden() {
            continue;
        }
        let Some(s) = child.try_state() else { continue };
        if s.style().hidden || s.props().accessibility.hidden {
            continue;
        }
        let role = role_for(&s.props().accessibility, s.kind, is_pressable(s.events));
        if !matches!(
            role,
            Ax::Generic | Ax::Text | Ax::Heading | Ax::Image | Ax::Group | Ax::Timer | Ax::Status
        ) {
            continue;
        }
        let own = s
            .props()
            .accessibility
            .label
            .as_deref()
            .or(s.text.as_ref().map(|t| t.text.text.as_str()));
        match own {
            Some(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(text);
                }
            }
            None => {
                drop(s);
                content_name(&child, out);
            }
        }
    }
}

/// What `apply` last wrote, field by field.
///
/// Each attribute is its own entry: AppKit lets every one of them change while
/// the role stays put (a slider becomes disabled, a checkbox becomes checked, a
/// container's children are hidden). Grouping them under the role would leave
/// VoiceOver reporting the old state.
#[derive(Debug, Clone, PartialEq, Default)]
struct AxState {
    element: bool,
    hidden: bool,
    role: Option<u8>,
    help: Option<String>,
    label: Option<String>,
    /// The value and its description, as one comparable pair: a range's
    /// `text` changes without `now` changing.
    value: (ValueKind, Option<String>),
    /// `None` until first written, so the first value always reaches AppKit:
    /// a view has no `AXEnabled` until one is set, and a client reads that
    /// as neither enabled nor disabled.
    enabled: Option<bool>,
    selected: bool,
    expanded: bool,
    /// The content is invalid (`AXInvalid`, which [`invalid`] answers).
    invalid: bool,
    /// A tree item's depth below the top (AppKit's disclosure level).
    disclosure: Option<u32>,
    /// The value's lower and upper bounds.
    range: (Option<u64>, Option<u64>),
}

/// The kinds of element nsh makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ax {
    /// No element.
    Generic,
    Button,
    /// A button that stays on or off (`accessibilityState.pressed`).
    Toggle,
    Link,
    Text,
    /// A text field.
    TextField,
    Image,
    Group,
    Heading,
    Slider,
    CheckBox,
    Switch,
    Radio,
    RadioGroup,
    ComboBox,
    Menu,
    MenuBar,
    MenuItem,
    Progress,
    ScrollBar,
    /// A scroll view.
    ScrollArea,
    SpinButton,
    Tab,
    TabList,
    Toolbar,
    List,
    /// An option of a listbox.
    Option,
    Grid,
    Row,
    Cell,
    Search,
    Alert,
    Status,
    Timer,
    /// A landmark of a section (ARIA's `region`).
    Region,
    /// A landmark of navigation (ARIA's `navigation`).
    Navigation,
    /// An item of a tree.
    TreeItem,
    /// A dialog (ARIA's `dialog`).
    Dialog,
    /// An alert dialog (ARIA's `alertdialog`).
    AlertDialog,
    /// The content of a tab (ARIA's `tabpanel`).
    TabPanel,
    /// A view standing for the window's close button (`windowControl`).
    CloseButton,
    /// ... its minimize button.
    MinimizeButton,
    /// ... its zoom (maximize) button.
    ZoomButton,
}

impl Ax {
    /// Elements that fold their content into their name, as a button reads
    /// the text inside it (and as a browser makes these ARIA roles'
    /// children presentational).
    fn folds(self) -> bool {
        matches!(
            self,
            Ax::Button
                | Ax::CloseButton
                | Ax::MinimizeButton
                | Ax::ZoomButton
                | Ax::Toggle
                | Ax::Link
                | Ax::CheckBox
                | Ax::Radio
                | Ax::Switch
                | Ax::Tab
                | Ax::MenuItem
                | Ax::Option
                | Ax::TreeItem
        )
    }

    /// Elements that are static text for AppKit, which VoiceOver reads by
    /// their value: their label is given as their value ([`spec_for`]).
    fn reads_value(self) -> bool {
        matches!(self, Ax::Text | Ax::Heading | Ax::Option | Ax::TreeItem)
    }

    /// Elements that are content: an element that folds its content
    /// reads them in its name.
    fn is_content(self) -> bool {
        matches!(
            self,
            Ax::Text | Ax::Heading | Ax::Image | Ax::Group | Ax::Timer | Ax::Status
        )
    }
}

/// A view's value.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    None,
    /// Read as text.
    Text(String),
    /// A checked state (0, 1, 2: mixed).
    Checked(i32),
    /// A range.
    Range {
        min: Option<f32>,
        max: Option<f32>,
        now: Option<f32>,
        text: Option<Arc<str>>,
    },
}

/// Everything set on a view's accessibility attributes.
#[derive(Debug, Clone, PartialEq)]
struct Spec {
    role: Ax,
    label: Option<String>,
    help: Option<String>,
    value: Value,
    disabled: bool,
    selected: bool,
    expanded: Option<bool>,
    /// The content does not pass the app's checks (ARIA's `aria-invalid`).
    invalid: bool,
    /// A tree item's level (1 at the top).
    level: Option<u32>,
    /// Hidden with its subtree.
    hidden: bool,
    /// One element: its children are not exposed.
    grouped: bool,
}

/// The alerts to read once the batch being applied is in, what was
/// announced while it was applied, and what the alerts it deleted read.
#[derive(Default)]
struct Pending {
    alerts: Vec<NshView>,
    said: Vec<String>,
    gone: Vec<String>,
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::default();
    /// Whether any view has been an alert: until one is, a changed text
    /// does not look for one around it.
    static ANY_ALERT: Cell<bool> = const { Cell::new(false) };
    /// Whether an accessibility client has asked a view anything ([`settle`]).
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

/// Writes what is known of `view` on its attributes, if [`update`] left
/// that for later; every accessibility method of the view calls it first.
///
/// Writing the attributes of a text takes AppKit longer than all else
/// accessibility does for it, and most apps run with nobody to read them:
/// until a client first asks, views only note what they are. From then on
/// each change is written as it comes, as a client that listens expects.
pub(crate) fn settle(view: &NshView) {
    ASKED.set(true);
    write_pending(view);
}

/// Whether an accessibility client has asked any view anything.
pub(crate) fn asked() -> bool {
    ASKED.get()
}

/// As though no client had asked yet: tests can share a thread.
#[cfg(test)]
pub(crate) fn forget_asked() {
    ASKED.set(false);
}

/// [`settle`] for the children AppKit lists of `view` itself, which may
/// read theirs without asking the methods they override.
pub(crate) fn settle_children(view: &NshView) {
    settle(view);
    for child in view.child_views() {
        write_pending(&child);
    }
}

/// Writes `view`'s description on its attributes if it is not there yet.
fn write_pending(view: &NshView) {
    // A client may ask while the view's state changes: the change that
    // holds it writes the attributes, or the next question does.
    let Some(mut s) = view.try_state_mut() else {
        return;
    };
    let Some(access) = s.access.as_deref_mut().filter(|a| a.pending) else {
        return;
    };
    // First: a client can ask again from inside AppKit's setters.
    access.pending = false;
    let Some(spec) = access.spec.as_deref().cloned() else {
        return;
    };
    let was = access.ax.clone();
    drop(s);
    let written = apply(view.ns(), &spec, &was);
    view.state_mut().access_mut().ax = written;
}

/// A batch is about to be applied. (AppKit takes roles at any time, so
/// views get theirs with their props.)
pub(crate) fn prepare(_batch: &MountBatch) {
    PENDING.with_borrow_mut(|p| *p = Pending::default());
}

/// The batch is in: reads the alerts that appeared or changed in it,
/// whole, now that their content is there too. An alert the app announced
/// itself in the batch (its text, `announceForAccessibility`) is not read
/// again, nor one that takes the place of an alert the batch deleted with
/// the same text: the app moved it, rebuilding it under another parent in
/// one update (a toast stack drawn in the topmost modal as one opens).
pub(crate) fn batch_applied() {
    let Pending { alerts, said, gone } = PENDING.with_borrow_mut(std::mem::take);
    let mut read: Vec<&NshView> = Vec::new();
    for alert in &alerts {
        if read.iter().any(|r| r.ns() == alert.ns()) || !is_shown(alert) {
            continue;
        }
        read.push(alert);
        let Some((text, live)) = alert_text(alert) else {
            continue;
        };
        if worth_reading(&text, &said, &gone) {
            announce(alert.ns(), &text, priority(live));
        }
    }
}

/// `MountItem::Delete`: an alert the batch deletes keeps what it read, for
/// an alert it moved to ([`batch_applied`]).
pub(crate) fn deleted(view: &NshView) {
    if !ANY_ALERT.get()
        || !view
            .try_state()
            .is_some_and(|s| s.props().accessibility.role == Role::Alert)
    {
        return;
    }
    if let Some((text, _)) = alert_text(view) {
        PENDING.with_borrow_mut(|p| p.gone.push(text));
    }
}

/// What an alert reads: its label (a text view's text), else the texts and
/// labels of its content; and how urgently.
fn alert_text(alert: &NshView) -> Option<(String, LiveRegion)> {
    let (label, live) = {
        let s = alert.try_state()?;
        let label = s
            .access()
            .and_then(|a| a.spec.as_deref())
            .and_then(|spec| spec.label.clone());
        (label, live(&s.props().accessibility))
    };
    let text = label.or_else(|| {
        let mut name = String::new();
        gather_name(alert.ns(), &mut name);
        Some(name)
    })?;
    Some((text, live))
}

/// Whether `text` is worth reading: not empty, nor what was already said
/// in the batch, nor what an alert the batch deleted read (the alert moved).
fn worth_reading(text: &str, said: &[String], gone: &[String]) -> bool {
    let text = text.trim();
    !text.is_empty() && !said.iter().chain(gone).any(|s| s.trim() == text)
}

/// Whether `view` is in a window with nothing around it hidden from
/// VoiceOver.
fn is_shown(view: &NshView) -> bool {
    if view.ns().window().is_none() {
        return false;
    }
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.try_state().is_some_and(|s| {
            s.access()
                .and_then(|a| a.spec.as_deref())
                .is_some_and(|spec| spec.hidden)
        }) {
            return false;
        }
        at = v.parent_view();
    }
    true
}

/// `view` or the nearest view around it that is an alert.
fn alert_around(view: &NshView) -> Option<NshView> {
    if !ANY_ALERT.get() {
        return None;
    }
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.try_state()
            .is_some_and(|s| s.props().accessibility.role == Role::Alert)
        {
            return Some(v);
        }
        at = v.parent_view();
    }
    None
}

/// Reads the alert `alert` once the batch is in.
fn read_when_applied(alert: NshView) {
    PENDING.with_borrow_mut(|p| p.alerts.push(alert));
}

/// The live region an element is: its `accessibilityLiveRegion`, else an
/// assertive one for an alert, as ARIA's `alert` implies.
fn live(a: &Accessibility) -> LiveRegion {
    match a.live_region {
        LiveRegion::None if a.role == Role::Alert => LiveRegion::Assertive,
        live => live,
    }
}

/// Whether an element described by `old` and now by `new` appeared as an
/// alert: added, shown again, or given the role.
fn appears(old: Option<&Spec>, new: &Spec) -> bool {
    new.role == Ax::Alert && !new.hidden && old.is_none_or(|o| o.role != Ax::Alert || o.hidden)
}

/// A view was created: it is no element until its props say so, which is
/// already what an `NSView` answers (`isAccessibilityElement` is `false`).
/// Writing it anyway stores the value in AppKit's attribute table, a cost
/// every view of a page paid when it mounted.
pub(crate) fn created() {
    table::invalidate();
}

/// The view's props changed.
pub(crate) fn props_changed(view: &NshView) {
    let test_id = {
        let s = view.state();
        let id = &s.props().test_id;
        let current = s.access().and_then(|a| a.test_id.as_ref());
        (id.as_ref() != current).then(|| id.clone())
    };
    if let Some(id) = test_id {
        let ns = id.as_deref().map(NSString::from_str);
        view.ns().setAccessibilityIdentifier(ns.as_deref());
        view.state_mut().access_mut().test_id = id;
    }
    update(view);
    relations_changed(view);
}

/// The view `id` names in `view`'s surface.
fn named(view: &NshView, id: Option<nsh_core::NodeId>) -> Option<NshView> {
    let surface = view.surface()?;
    let mounter = surface.mounter.try_borrow().ok()?;
    mounter.views.get(&id?).cloned()
}

/// The view that is active inside `view` while it keeps the focus
/// (`accessibilityActiveDescendant`): its `AXSelectedChildren`, as WebKit
/// and Chromium answer for an ARIA active descendant.
pub(crate) fn active_descendant(view: &NshView) -> Option<Retained<AnyObject>> {
    let id = view.try_state()?.props().accessibility.active_descendant;
    named(view, id)
        .map(|v| Retained::into_super(Retained::into_super(Retained::into_super(v.ns().retain()))))
}

/// The views whose content `view` controls (`accessibilityControls`), in
/// declaration order: its `AXLinkedUIElements`, as WebKit gives ARIA's
/// `aria-controls`.
pub(crate) fn controlled(view: &NshView) -> Option<Retained<NSArray>> {
    let state = view.try_state()?;
    let controls = &state.props().accessibility.controls;
    if controls.is_empty() {
        return None;
    }
    let surface = view.surface()?;
    let mounter = surface.mounter.try_borrow().ok()?;
    let elements: Vec<Retained<AnyObject>> = controls
        .iter()
        .filter_map(|id| mounter.views.get(id))
        .map(|v| Retained::into_super(Retained::into_super(Retained::into_super(v.ns().retain()))))
        .collect();
    (!elements.is_empty()).then(|| NSArray::from_retained_slice(&elements))
}

/// What an input's editor answers as the element of the input
/// ([`editor_field`]).
pub(crate) struct EditorField {
    /// The input's label.
    pub(crate) label: Option<Arc<str>>,
    /// The input's hint.
    pub(crate) help: Option<String>,
    /// The input is disabled.
    pub(crate) disabled: bool,
    /// The input's content is invalid.
    pub(crate) invalid: bool,
    /// The text the input stands for, when it is another view's keyboard
    /// sink (an editor's): its own text is the keyboard's context.
    pub(crate) text: Option<SinkText>,
}

/// The text of an editor whose input is only its keyboard sink, as the
/// editor gives it ([`nsh_core::AccessibilityValue::text_selection`],
/// nsh#5292): the element is the text box the input's parent is, with the
/// editor's text, selection and selection's rects.
pub(crate) struct SinkText {
    /// The editor's text.
    pub(crate) value: Arc<str>,
    /// The selection in it, UTF-16 offsets.
    pub(crate) selection: (u32, u32),
    /// The selection's rects, relative to the input.
    pub(crate) rects: Arc<[nsh_core::geometry::Bounds<Points>]>,
    /// The input.
    pub(crate) input: Retained<NSView>,
    /// The input's parent: the text box.
    pub(crate) parent: Retained<NSView>,
}

impl SinkText {
    /// The text box's frame on screen.
    pub(crate) fn frame(&self) -> Option<NSRect> {
        frame(&self.parent)
    }

    /// The UTF-16 length of the text.
    pub(crate) fn len(&self) -> usize {
        self.value.encode_utf16().count()
    }

    /// The text of the UTF-16 `range`, clamped to the text.
    pub(crate) fn string_for(&self, start: usize, len: usize) -> String {
        let units: Vec<u16> = self.value.encode_utf16().skip(start).take(len).collect();
        String::from_utf16_lossy(&units)
    }

    /// Where the UTF-16 range `start..start + len` is drawn, on screen: the
    /// selection's rects for the selection or a caret at either of its
    /// ends (what an accessibility client asks to draw by the caret), else
    /// none, as the editor gives no rects for other text.
    pub(crate) fn frame_for(&self, start: usize, len: usize) -> Option<NSRect> {
        let (from, to) = (self.selection.0 as usize, self.selection.1 as usize);
        let at_selection =
            (start == from && start + len == to) || (len == 0 && (start == from || start == to));
        if !at_selection {
            return None;
        }
        let mut rects = self.rects.iter();
        let first = *rects.next()?;
        let b = rects.fold(first, |a, b| a.union(b));
        let rect = NSRect::new(
            objc2_foundation::NSPoint::new(b.origin.x.0 as f64, b.origin.y.0 as f64),
            objc2_foundation::NSSize::new(b.size.width.0 as f64, b.size.height.0 as f64),
        );
        frame_of(&self.input, rect)
    }
}

/// An input with no role, or a text box or combo box role: its editor
/// (the field or text view that keeps the keyboard focus) is the element
/// VoiceOver is on, with the input's name and state, as a web page's
/// `<input>` is; the input view is no element of its own ([`base_role`]).
pub(crate) fn editor_field(view: &NshView) -> Option<EditorField> {
    let s = view.try_state()?;
    let a = &s.props().accessibility;
    if s.kind != ViewKind::Input || !editor_is_element(a.role) {
        return None;
    }
    Some(EditorField {
        label: a.label.clone(),
        help: a.help_text(None),
        disabled: a.state.disabled,
        invalid: a.state.invalid,
        text: a.value.as_ref().and_then(|v| {
            Some(SinkText {
                value: v.text.clone()?,
                selection: v.text_selection?,
                rects: v.text_selection_rects.clone(),
                input: view.ns().retain(),
                parent: superview(view.ns())?,
            })
        }),
    })
}

/// Whether an input with `role` is exposed through its editor
/// ([`editor_field`]) rather than through the input view.
fn editor_is_element(role: Role) -> bool {
    matches!(role, Role::None | Role::Textbox | Role::Combobox)
}

/// What a combo box's field answers ([`combobox_field`]).
pub(crate) struct ComboboxField {
    /// Its list is open.
    pub(crate) expanded: bool,
    /// Its active descendant.
    pub(crate) active: Option<Retained<AnyObject>>,
    /// The views it controls.
    pub(crate) controls: Option<Retained<NSArray>>,
}

/// An input that is a combo box (`role="combobox"`): its field, which
/// keeps the keyboard focus, is the combo box VoiceOver is on, as WebKit's
/// editable combo box is ([`editor_field`]).
pub(crate) fn combobox_field(view: &NshView) -> Option<ComboboxField> {
    let expanded = {
        let s = view.try_state()?;
        let a = &s.props().accessibility;
        if s.kind != ViewKind::Input || a.role != Role::Combobox {
            return None;
        }
        a.state.expanded == Some(true)
    };
    Some(ComboboxField {
        expanded,
        active: active_descendant(view),
        controls: controlled(view),
    })
}

/// The view's active descendant changed: VoiceOver, which stays on the
/// focused element, hears of its selected children changing and reads the
/// one now active (`NSAccessibilitySelectedChildrenChangedNotification`,
/// as WebKit and Chromium post for a combo box's active descendant).
fn relations_changed(view: &NshView) {
    let active = view.state().props().accessibility.active_descendant;
    if view.state().access().and_then(|a| a.active) == active {
        return;
    }
    view.state_mut().access_mut().active = active;
    if active.is_none() {
        return;
    }
    let element = crate::text_input::accessibility_element(view);
    // A text field's notifications go out from its cell: AppKit passes on
    // none posted on the field itself.
    let cell = element
        .downcast_ref::<objc2_app_kit::NSControl>()
        .and_then(|f| f.cell());
    let from: &AnyObject = match &cell {
        Some(cell) => cell,
        None => &element,
    };
    // SAFETY: a notification AppKit defines, on a live element.
    unsafe {
        objc2_app_kit::NSAccessibilityPostNotification(
            from,
            objc2_app_kit::NSAccessibilitySelectedChildrenChangedNotification,
        )
    };
}

/// The view's event listeners changed: views with press handlers are
/// buttons.
pub(crate) fn events_changed(view: &NshView) {
    update(view);
}

/// The view's style changed: `visibility` hides or shows its subtree.
pub(crate) fn style_changed(view: &NshView, old: &ViewStyle) {
    if view.state().style().hidden != old.hidden {
        update(view);
    }
}

/// A text view's text changed.
pub(crate) fn text_changed(view: &NshView) {
    let first = {
        let mut s = view.state_mut();
        let s = &mut *s;
        let Some(drawn) = &s.text else { return };
        let text = drawn.text.clone();
        let access = s.access_mut();
        let old = access.text.replace(text.clone());
        if old.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &text)) {
            access.text_spans = None;
        }
        match old {
            Some(old)
                if Arc::ptr_eq(&old, &text)
                    || (old.links == text.links
                        && old
                            .visible_text()
                            .chars()
                            .filter(|&c| c != nsh_core::ATTACHMENT_CHAR)
                            .eq(text
                                .visible_text()
                                .chars()
                                .filter(|&c| c != nsh_core::ATTACHMENT_CHAR))) =>
            {
                return;
            }
            old => old.is_none(),
        }
    };
    let changed = update(view);
    // Inside an alert: the alert is read whole, a new text too (content
    // added to an alert that was there).
    if let Some(alert) = alert_around(view) {
        read_when_applied(alert);
    } else if changed && !first {
        announce_live(view);
    }
}

/// `MountItem::AccessibilityLabel`: the view's label changed, and nothing
/// else. The label is kept in the view's props, so that the next
/// `ViewProps` diffs against it; a label of a live region is announced.
pub(crate) fn label(view: &NshView, label: &Option<Arc<str>>) {
    {
        let mut s = view.state_mut();
        if s.props().accessibility.label == *label {
            return;
        }
        s.props_mut().accessibility.label = label.clone();
    }
    update(view);
}

/// Moves VoiceOver and, for an input or a stop of Tab, keyboard focus to `view`.
pub(crate) fn focus(view: &NshView) {
    if view.kind() == ViewKind::Input {
        crate::text_input::focus(view);
    } else if crate::input::is_key_stop(view)
        && let Some(window) = view.key_window()
    {
        crate::popup::make_first_responder(&window, Some(view.ns()));
    }
    // An input's element is its editor (`editor_field`).
    let element = crate::text_input::accessibility_element(view);
    let elements = NSArray::from_slice(&[AsRef::<AnyObject>::as_ref(&*element)]);
    // SAFETY: immutable AppKit constants; the user info holds the elements
    // VoiceOver moves to, as the notification documents.
    unsafe {
        let info = NSDictionary::from_slices(
            &[NSAccessibilityUIElementsKey],
            &[AsRef::<AnyObject>::as_ref(&*elements)],
        );
        NSAccessibilityPostNotificationWithUserInfo(
            view.ns().as_ref(),
            NSAccessibilityLayoutChangedNotification,
            Some(&info),
        );
    }
}

/// Has VoiceOver read `text` (`announce`, live
/// regions).
pub(crate) fn announce(element: &NSView, text: &str, priority: NSAccessibilityPriorityLevel) {
    PENDING.with_borrow_mut(|p| p.said.push(text.to_owned()));
    let text = NSString::from_str(text);
    let priority = NSNumber::new_isize(priority.0);
    // SAFETY: immutable AppKit constants with values of their documented
    // types (a string, a priority number).
    unsafe {
        let info = NSDictionary::from_slices(
            &[NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey],
            &[
                AsRef::<AnyObject>::as_ref(&*text),
                AsRef::<AnyObject>::as_ref(&*priority),
            ],
        );
        // Announcements are the application's.
        let app = objc2_app_kit::NSApplication::sharedApplication(element.mtm());
        NSAccessibilityPostNotificationWithUserInfo(
            app.as_ref(),
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}

/// Brings what AppKit knows of the view up to date; true if its label
/// changed.
fn update(view: &NshView) -> bool {
    let (spec, old, live, previous) = {
        let mut s = view.state_mut();
        let s = &mut *s;
        let a = &s.props().accessibility;
        let pressable = is_pressable(s.events);
        // Hidden runs are not read.
        let text = s.text.as_ref().map(|t| spoken(&t.text));
        let mut spec = spec_for(a, s.kind, pressable, text.as_deref(), s.style().hidden);
        if let Some(control) = s.props().window_control
            && !spec.hidden
        {
            spec.role = window_button(control);
        }
        if text_spans::separate_text(s) {
            // Inline links and plain stretches are separate elements in
            // document order. Reading the complete parent duplicates them.
            spec.role = Ax::Generic;
        }
        if s.access().and_then(|acc| acc.spec.as_deref()) == Some(&spec) {
            return false;
        }
        let live_region = a.live_region;
        let old = s.access.as_deref_mut().and_then(|acc| acc.spec.take());
        let asked = ASKED.get();
        let access = s.access_mut();
        let previous = asked.then(|| access.ax.clone());
        // Before AppKit's setters: a client they tell of the change reads
        // the new description ([`reached`], [`invalid`]).
        access.spec = Some(Box::new(spec.clone()));
        access.pending = !asked;
        (spec, old, live_region, previous)
    };
    // Release `view`'s state borrow before mutating AppKit accessibility
    // properties: active accessibility clients can query `ViewObj` methods
    // synchronously from inside AppKit's setters and notifications.
    if let Some(previous) = previous {
        let written = apply(view.ns(), &spec, &previous);
        view.state_mut().access_mut().ax = written;
    } else {
        table::invalidate();
    }
    let appeared = appears(old.as_deref(), &spec);
    if spec.role == Ax::Alert {
        ANY_ALERT.set(true);
    }
    let label_changed = old.is_some_and(|o| o.label != spec.label);
    let is_text = view.state().text.is_some();
    let label = spec.label;
    if appeared {
        read_when_applied(view.clone());
    } else if label_changed && !is_text {
        // A label changed in an alert: the alert is read whole.
        if let Some(alert) = alert_around(view) {
            read_when_applied(alert);
        } else if live != LiveRegion::None
            && let Some(label) = &label
        {
            announce(view.ns(), label, priority(live));
        }
    }
    label_changed
}

/// Views with press handlers are buttons.
fn is_pressable(events: EventMask) -> bool {
    events.contains(EventKind::Press) || events.contains(EventKind::LongPress)
}

/// Writes what changed of `spec` on `view`'s attributes, and returns what it
/// wrote.
///
/// AppKit has no "unchanged" notion here: every setter stores an object in
/// its attribute table. A price that changes every frame would otherwise
/// rewrite all fifteen attributes of its text block per frame — measured at
/// 182 µs of main-thread time in a 40-row table, half the frame's mount cost.
fn apply(view: &NSView, spec: &Spec, was: &AxState) -> AxState {
    let element = spec.role != Ax::Generic && !spec.hidden;
    let label: Option<String> = spec.label.as_deref().map(str::to_owned);
    let help: Option<String> = spec.help.as_deref().map(str::to_owned);

    // The value and its description, as `accessibilityValue` and
    // `accessibilityValueDescription` take them.
    let (value, description): (Option<Retained<AnyObject>>, Option<String>) = match &spec.value {
        Value::None => (None, None),
        Value::Text(t) => (Some(NSString::from_str(t).into()), None),
        Value::Checked(c) => (Some(NSNumber::new_i32(*c).into()), None),
        Value::Range { now, text, .. } => (
            now.map(|v| NSNumber::new_f64(v as f64)).map(Into::into),
            text.as_deref().map(str::to_owned),
        ),
    };
    let (min, max) = match &spec.value {
        Value::Range { min, max, .. } => (
            min.map(|v| v.to_bits() as u64),
            max.map(|v| v.to_bits() as u64),
        ),
        _ => (None, None),
    };
    let enabled = !spec.disabled;
    let selected = spec.selected;
    let expanded = spec.expanded.unwrap_or(false);
    let disclosure = spec
        .level
        .filter(|_| spec.role == Ax::TreeItem)
        .map(|l| l.saturating_sub(1));

    // The role group: a different role is a different kind of element.
    if was.element != element
        || was.hidden != spec.hidden
        || was.role != Some(spec.role as u8)
        || was.help != help
    {
        table::invalidate();
        view.setAccessibilityElement(element);
        view.setAccessibilityHidden(spec.hidden);
        let (role_name, subrole) = ax_role(spec.role);
        view.setAccessibilityRole(role_name.as_deref());
        view.setAccessibilitySubrole(subrole.as_deref());
        view.setAccessibilityHelp(help.as_deref().map(NSString::from_str).as_deref());
    }
    if was.range != (min, max) {
        // SAFETY: the bounds take numbers.
        unsafe {
            view.setAccessibilityMinValue(
                min.map(|v| NSNumber::new_f64(f32::from_bits(v as u32) as f64))
                    .as_deref()
                    .map(|n| n.as_ref()),
            );
            view.setAccessibilityMaxValue(
                max.map(|v| NSNumber::new_f64(f32::from_bits(v as u32) as f64))
                    .as_deref()
                    .map(|n| n.as_ref()),
            );
        }
    }
    if was.label.as_deref() != label.as_deref() {
        let text = label.as_deref().map(NSString::from_str);
        view.setAccessibilityLabel(text.as_deref());
    }
    if was.value != (value_kind(&spec.value), description.clone()) {
        // SAFETY: the value attributes take numbers or strings.
        unsafe { view.setAccessibilityValue(value.as_deref()) };
        view.setAccessibilityValueDescription(
            description.as_deref().map(NSString::from_str).as_deref(),
        );
    }
    if was.enabled != Some(enabled) {
        view.setAccessibilityEnabled(enabled);
    }
    if was.selected != selected {
        view.setAccessibilitySelected(selected);
    }
    if was.expanded != expanded {
        view.setAccessibilityExpanded(expanded);
    }
    let invalid = element && spec.invalid;
    if was.invalid != invalid && was.role.is_some() {
        // SAFETY: a view, with WebKit's and Chromium's name for the
        // notification of a changed `AXInvalid`.
        unsafe {
            objc2_app_kit::NSAccessibilityPostNotification(
                view.as_ref(),
                &NSString::from_str("AXInvalidStatusChanged"),
            )
        };
    }
    if was.disclosure != disclosure {
        view.setAccessibilityDisclosureLevel(disclosure.unwrap_or(0) as isize);
    }
    AxState {
        element,
        hidden: spec.hidden,
        role: Some(spec.role as u8),
        help,
        label,
        value: (value_kind(&spec.value), description),
        enabled: Some(enabled),
        selected,
        expanded,
        invalid,
        disclosure,
        range: (min, max),
    }
}

/// The name of the attribute [`invalid`] answers: WebKit's and Chromium's
/// for ARIA's `aria-invalid`, which VoiceOver reads ("invalid data").
/// NSAccessibility has no setter for it, so the view answers it itself.
pub(crate) const INVALID_ATTRIBUTE: &str = "AXInvalid";

/// Whether the element of the view of `s` reports its content invalid
/// (`accessibilityState.invalid`; [`INVALID_ATTRIBUTE`]).
pub(crate) fn invalid(s: &ViewState) -> bool {
    s.access()
        .and_then(|a| a.spec.as_deref())
        .is_some_and(|spec| spec.invalid && spec.role != Ax::Generic && !spec.hidden)
}

/// Whether `name` is one of the standard actions this backend performs
/// itself: `activate` is `AXPress`, and `increment` / `decrement` are
/// `AXIncrement` / `AXDecrement`. Other names are custom actions.
fn is_standard_action(name: &str) -> bool {
    matches!(name, "activate" | "increment" | "decrement")
}

/// Whether the view offers `name` to assistive technologies: it declares
/// it and is not disabled.
pub(crate) fn offers(view: &NshView, name: &str) -> bool {
    view.try_state().is_some_and(|s| {
        !s.props().accessibility.state.disabled
            && s.props()
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == name)
    })
}

/// Performs the action `name` the view declares, if it is enabled: reports
/// it to the app with `onAccessibilityAction`. True when the view declares
/// it, whether or not it is enabled, so that a disabled element does not
/// fall through to AppKit's own handling of the event.
pub(crate) fn perform_named(view: &NshView, name: &str) -> bool {
    let (declared, disabled) = match view.try_state() {
        Some(s) => (
            s.props()
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == name),
            s.props().accessibility.state.disabled,
        ),
        None => return false,
    };
    if !declared {
        return false;
    }
    if !disabled && let Some(surface) = view.surface() {
        send_action(&surface, view.id(), name);
    }
    true
}

/// Sends `onAccessibilityAction` with `name` for `id`.
pub(crate) fn send_action(surface: &crate::surface::Surface, id: NodeId, name: &str) {
    surface.event(
        id,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str(name.to_owned()))]),
    );
}

/// The view's custom actions: its `accessibilityActions` other than the
/// standard ones ([`is_standard_action`]), each named by its `label` (or
/// its name) in VoiceOver's actions rotor.
///
/// The handler reports the action's declared name, not the label, so a
/// label that follows the app's language changes while the name its
/// `onAccessibilityAction` hears stays. It holds the surface weakly, so the
/// view and its actions do not keep the surface alive.
pub(crate) fn custom_actions(
    view: &NshView,
) -> Option<Retained<NSArray<NSAccessibilityCustomAction>>> {
    let state = view.try_state()?;
    let surface = view.surface().map(|s| std::rc::Rc::downgrade(&s));
    let id = state.id;
    let actions: Vec<Retained<NSAccessibilityCustomAction>> = state
        .props()
        .accessibility
        .actions
        .iter()
        .filter(|action| !is_standard_action(&action.name))
        .map(|action| {
            let name = action.name.clone();
            let label = NSString::from_str(action.label.as_deref().unwrap_or(&action.name));
            let surface = surface.clone();
            let handler: block2::RcBlock<dyn Fn() -> Bool> = block2::RcBlock::new(move || {
                let sent = surface
                    .as_ref()
                    .and_then(std::rc::Weak::upgrade)
                    .is_some_and(|surface| {
                        send_action(&surface, id, &name);
                        true
                    });
                Bool::from(sent)
            });
            let handler: &block2::DynBlock<dyn Fn() -> Bool> = &handler;
            // AppKit copies the block; the label is an NSString and the
            // handler matches the block's documented signature.
            NSAccessibilityCustomAction::initWithName_handler(
                NSAccessibilityCustomAction::alloc(),
                &label,
                Some(handler),
            )
        })
        .collect();
    (!actions.is_empty()).then(|| NSArray::from_retained_slice(&actions))
}

/// AppKit's action names for a view, with `AXPress`, `AXIncrement` and
/// `AXDecrement` added while it offers those actions (its role may not
/// suggest them: an image that steps through its points).
pub(crate) fn action_names(
    view: &NshView,
    names: Retained<NSArray<NSString>>,
) -> Retained<NSArray<NSString>> {
    let mut names = names;
    let (increment, decrement, activate) = match view.try_state() {
        Some(s) if !s.props().accessibility.state.disabled => (
            s.props()
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == "increment"),
            s.props()
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == "decrement"),
            s.props()
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == "activate"),
        ),
        _ => return names,
    };
    // SAFETY: immutable AppKit action names.
    let standard = unsafe {
        [
            (increment, objc2_app_kit::NSAccessibilityIncrementAction),
            (decrement, objc2_app_kit::NSAccessibilityDecrementAction),
            (activate, objc2_app_kit::NSAccessibilityPressAction),
        ]
    };
    for (add, name) in standard {
        if add && !names.iter().any(|existing| existing.isEqualToString(name)) {
            // SAFETY: an array of action names, which are strings.
            names = unsafe { msg_send![&*names, arrayByAddingObject: name] };
        }
    }
    names
}

/// The value as it compares: which kind of value AppKit was given, and its
/// contents — without the description (`apply` compares that next to it).
///
/// The kind matters as much as the contents: a checkbox's value must be an
/// `NSNumber`, and `accessibilityValue={{ text: "1" }}` on a view that later
/// becomes `checked` keeps the same contents while changing what AppKit must
/// be handed. Comparing the contents alone left the `NSString` in place.
#[derive(Debug, Clone, PartialEq, Default)]
enum ValueKind {
    #[default]
    None,
    Text(String),
    Checked(i32),
    Range(Option<u64>),
}

fn value_kind(v: &Value) -> ValueKind {
    match v {
        Value::None => ValueKind::None,
        Value::Text(t) => ValueKind::Text(t.clone()),
        Value::Checked(c) => ValueKind::Checked(*c),
        // The bits, so NaN compares equal to itself.
        Value::Range { now, .. } => ValueKind::Range(now.map(|n| n.to_bits() as u64)),
    }
}

/// The AppKit role and subrole of `role`.
fn ax_role(role: Ax) -> (Option<Retained<NSString>>, Option<Retained<NSString>>) {
    use objc2_app_kit::*;
    let named = |s: &'static str| Some(NSString::from_str(s));
    // SAFETY: immutable AppKit constants.
    let constant = |s: &'static NSString| Some(Retained::from(s));
    // SAFETY: immutable AppKit constants.
    unsafe {
        match role {
            Ax::Generic => (None, None),
            Ax::Button => (constant(NSAccessibilityButtonRole), None),
            // WebKit's toggle button (ARIA's `aria-pressed`): a checkbox
            // whose value is on or off, read as "toggle button".
            Ax::Toggle => (
                constant(NSAccessibilityCheckBoxRole),
                constant(NSAccessibilityToggleSubrole),
            ),
            Ax::Link => (constant(NSAccessibilityLinkRole), None),
            Ax::Text => (constant(NSAccessibilityStaticTextRole), None),
            Ax::TextField => (constant(NSAccessibilityTextFieldRole), None),
            Ax::Image => (constant(NSAccessibilityImageRole), None),
            Ax::Group => (constant(NSAccessibilityGroupRole), None),
            // WebKit's role for headings, which VoiceOver's rotor lists.
            Ax::Heading => (named("AXHeading"), None),
            Ax::Slider => (constant(NSAccessibilitySliderRole), None),
            Ax::CheckBox => (constant(NSAccessibilityCheckBoxRole), None),
            Ax::Switch => (
                constant(NSAccessibilityCheckBoxRole),
                constant(NSAccessibilitySwitchSubrole),
            ),
            Ax::Radio => (constant(NSAccessibilityRadioButtonRole), None),
            Ax::RadioGroup => (constant(NSAccessibilityRadioGroupRole), None),
            Ax::ComboBox => (constant(NSAccessibilityComboBoxRole), None),
            Ax::Menu => (constant(NSAccessibilityMenuRole), None),
            Ax::MenuBar => (constant(NSAccessibilityMenuBarRole), None),
            Ax::MenuItem => (constant(NSAccessibilityMenuItemRole), None),
            Ax::Progress => (constant(NSAccessibilityProgressIndicatorRole), None),
            Ax::ScrollBar => (constant(NSAccessibilityScrollBarRole), None),
            Ax::ScrollArea => (constant(NSAccessibilityScrollAreaRole), None),
            Ax::SpinButton => (constant(NSAccessibilityIncrementorRole), None),
            Ax::Tab => (
                constant(NSAccessibilityRadioButtonRole),
                constant(NSAccessibilityTabButtonSubrole),
            ),
            Ax::TabList => (constant(NSAccessibilityTabGroupRole), None),
            Ax::Toolbar => (constant(NSAccessibilityToolbarRole), None),
            Ax::List => (constant(NSAccessibilityListRole), None),
            // WebKit's and Chromium's role for ARIA's `option`: AppKit's
            // rows are a table's or an outline's (they need the table's
            // columns and row index), and its menu items a menu's; an option
            // of a list is static text that reports `AXSelected`.
            Ax::Option => (constant(NSAccessibilityStaticTextRole), None),
            // VoiceOver navigates tables by row and column. Like WebKit,
            // use AXTable for both table and grid semantics.
            Ax::Grid => (constant(NSAccessibilityTableRole), None),
            Ax::Row => (constant(NSAccessibilityRowRole), None),
            Ax::Cell => (constant(NSAccessibilityCellRole), None),
            Ax::Search => (
                constant(NSAccessibilityTextFieldRole),
                constant(NSAccessibilitySearchFieldSubrole),
            ),
            // ARIA's landmark subroles, as WebKit maps them.
            Ax::Alert => (
                constant(NSAccessibilityGroupRole),
                named("AXApplicationAlert"),
            ),
            Ax::Status => (
                constant(NSAccessibilityGroupRole),
                named("AXApplicationStatus"),
            ),
            Ax::Timer => (
                constant(NSAccessibilityGroupRole),
                named("AXApplicationTimer"),
            ),
            Ax::Region => (
                constant(NSAccessibilityGroupRole),
                named("AXLandmarkRegion"),
            ),
            Ax::Navigation => (
                constant(NSAccessibilityGroupRole),
                named("AXLandmarkNavigation"),
            ),
            // As WebKit maps ARIA's `dialog` and `alertdialog`: VoiceOver
            // says "web dialog" / "alert dialog" and the label as it
            // enters.
            Ax::Dialog => (
                constant(NSAccessibilityGroupRole),
                named("AXApplicationDialog"),
            ),
            Ax::AlertDialog => (
                constant(NSAccessibilityGroupRole),
                named("AXApplicationAlertDialog"),
            ),
            // As AccessKit (and WebKit) map ARIA's `tabpanel`.
            Ax::TabPanel => (constant(NSAccessibilityGroupRole), named("AXTabPanel")),
            // As an option: AppKit's outline rows need the outline's rows
            // and columns; an item of a tree is static text that reports
            // its expanded state and its disclosure level.
            Ax::TreeItem => (constant(NSAccessibilityStaticTextRole), None),
            // As AppKit's own window buttons.
            Ax::CloseButton => (
                constant(NSAccessibilityButtonRole),
                constant(NSAccessibilityCloseButtonSubrole),
            ),
            Ax::MinimizeButton => (
                constant(NSAccessibilityButtonRole),
                constant(NSAccessibilityMinimizeButtonSubrole),
            ),
            Ax::ZoomButton => (
                constant(NSAccessibilityButtonRole),
                constant(NSAccessibilityZoomButtonSubrole),
            ),
        }
    }
}

/// What to give AppKit for a view of `kind` with accessibility `a`;
/// `invisible` for `visibility: hidden`, which hides the subtree as
/// `accessibilityElementsHidden` does: what is not drawn is not read either.
fn spec_for(
    a: &Accessibility,
    kind: ViewKind,
    pressable: bool,
    text: Option<&str>,
    invisible: bool,
) -> Spec {
    let role = role_for(a, kind, pressable);
    let label = a.label.as_deref().or(text).map(str::to_owned);
    let checkable = matches!(
        role,
        Ax::CheckBox | Ax::Switch | Ax::Radio | Ax::MenuItem | Ax::Button | Ax::Tab | Ax::Toggle
    );
    let value_text = a.value.as_ref().and_then(|v| v.text.as_deref());
    // A toggle button's value is its pressed state.
    let checked = match role {
        Ax::Toggle => a.state.pressed,
        _ => a.state.checked,
    };
    let (label, value) = match (role, &a.value, checked) {
        (r, Some(v), _) if is_range(r) => (
            label,
            Value::Range {
                min: v.min,
                max: v.max,
                now: v.now,
                text: v.text.clone(),
            },
        ),
        (_, _, Some(c)) if checkable => (
            label,
            Value::Checked(match c {
                Checked::False => 0,
                Checked::True => 1,
                Checked::Mixed => 2,
            }),
        ),
        // VoiceOver reads static text's value, not its label.
        (r, _, _) if r.reads_value() => (
            None,
            label.map_or(Value::None, |l| match value_text {
                Some(v) => Value::Text(format!("{l}, {v}")),
                None => Value::Text(l),
            }),
        ),
        (_, _, _) => (
            label,
            value_text.map_or(Value::None, |v| Value::Text(v.to_owned())),
        ),
    };
    Spec {
        role,
        label,
        help: a.help_text(None),
        value,
        disabled: a.state.disabled,
        selected: a.state.selected,
        expanded: a.state.expanded,
        invalid: a.state.invalid,
        level: a.level,
        hidden: a.hidden || invisible,
        grouped: (a.accessible == Some(true) || role.folds()) && kind != ViewKind::Text,
    }
}

/// The element a view standing for a window button (`windowControl`) is.
fn window_button(control: nsh_core::desktop::WindowControl) -> Ax {
    use nsh_core::desktop::WindowControl;
    match control {
        WindowControl::Close => Ax::CloseButton,
        WindowControl::Minimize => Ax::MinimizeButton,
        WindowControl::Maximize => Ax::ZoomButton,
    }
}

/// The element a view of `kind` is, with press handlers or not.
fn role_for(a: &Accessibility, kind: ViewKind, pressable: bool) -> Ax {
    let role = base_role(a, kind, pressable);
    // A button with a pressed state is a toggle button, as browsers make
    // ARIA's `aria-pressed`.
    if role == Ax::Button && a.state.pressed.is_some() {
        Ax::Toggle
    } else {
        role
    }
}

/// [`role_for`], whatever the pressed state.
fn base_role(a: &Accessibility, kind: ViewKind, pressable: bool) -> Ax {
    match a.role {
        Role::None => match kind {
            ViewKind::Text => Ax::Text,
            ViewKind::Image if a.label.is_some() => Ax::Image,
            // The input's editor is its element (`editor_field`).
            ViewKind::Input => Ax::Generic,
            _ if a.accessible == Some(false) => Ax::Generic,
            // An input that hears presses (a combobox's) is still its
            // field, which is the text field VoiceOver reads, not a
            // button around it.
            _ if pressable && kind != ViewKind::Input => Ax::Button,
            ViewKind::Scroll => Ax::ScrollArea,
            _ if a.label.is_some() || a.accessible == Some(true) => Ax::Group,
            _ => Ax::Generic,
        },
        Role::Button | Role::ImageButton | Role::KeyboardKey => Ax::Button,
        Role::Link => Ax::Link,
        Role::Search => Ax::Search,
        // The input's editor is the text field (`editor_field`).
        Role::Textbox if kind == ViewKind::Input => Ax::Generic,
        Role::Textbox => Ax::TextField,
        Role::Image => Ax::Image,
        Role::Text => Ax::Text,
        Role::Adjustable => Ax::Slider,
        Role::Header => Ax::Heading,
        Role::Summary | Role::Status => Ax::Status,
        Role::Alert => Ax::Alert,
        Role::Checkbox => Ax::CheckBox,
        // An input's field is the combo box (`editor_field`).
        Role::Combobox if kind == ViewKind::Input => Ax::Generic,
        Role::Combobox => Ax::ComboBox,
        Role::Menu => Ax::Menu,
        Role::Menubar => Ax::MenuBar,
        Role::Menuitem | Role::MenuItemCheckbox | Role::MenuItemRadio => Ax::MenuItem,
        Role::Progressbar => Ax::Progress,
        Role::Radio => Ax::Radio,
        Role::Radiogroup => Ax::RadioGroup,
        Role::Scrollbar => Ax::ScrollBar,
        Role::Spinbutton => Ax::SpinButton,
        Role::Switch => Ax::Switch,
        Role::Tab => Ax::Tab,
        Role::Tablist => Ax::TabList,
        Role::Timer => Ax::Timer,
        Role::Toolbar => Ax::Toolbar,
        // A listbox is a list, as WebKit and Chromium map ARIA's `listbox`.
        Role::List | Role::Listbox => Ax::List,
        Role::Option => Ax::Option,
        Role::Grid | Role::Table => Ax::Grid,
        Role::Row => Ax::Row,
        // AppKit has no separate column-header role: a header is a cell
        // referenced by the table's and column's header attributes.
        Role::Cell | Role::ColumnHeader => Ax::Cell,
        Role::RowGroup | Role::Group => Ax::Group,
        Role::Region => Ax::Region,
        Role::Navigation => Ax::Navigation,
        // A tree is a list of its items, as a listbox is (see `TreeItem`).
        Role::Tree => Ax::List,
        Role::TreeItem => Ax::TreeItem,
        Role::Dialog => Ax::Dialog,
        Role::AlertDialog => Ax::AlertDialog,
        Role::TabPanel => Ax::TabPanel,
    }
}

/// Roles whose value is a range.
fn is_range(role: Ax) -> bool {
    matches!(
        role,
        Ax::Slider | Ax::Progress | Ax::SpinButton | Ax::ScrollBar
    )
}

/// How urgently a live region's change is announced.
fn priority(live: LiveRegion) -> NSAccessibilityPriorityLevel {
    match live {
        LiveRegion::Assertive => NSAccessibilityPriorityLevel::High,
        _ => NSAccessibilityPriorityLevel::Medium,
    }
}

/// A text view's text changed: announces it if it is in a live region.
fn announce_live(view: &NshView) {
    let mut at = Some(view.clone());
    while let Some(v) = at {
        let live = v.state().props().accessibility.live_region;
        if live != LiveRegion::None {
            let text = view
                .state()
                .text
                .as_ref()
                .map(|t| spoken(&t.text).into_owned());
            if let Some(text) = text {
                announce(view.ns(), &text, priority(live));
            }
            return;
        }
        at = v.parent_view();
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{AccessibilityState, AccessibilityValue};

    use super::*;

    fn with_role(role: Role) -> Accessibility {
        Accessibility {
            role,
            ..Default::default()
        }
    }

    #[test]
    fn an_alert_is_an_assertive_live_region_read_as_it_appears() {
        // ARIA's `alert` is a live region of its own, an assertive one,
        // unless the app says otherwise.
        assert_eq!(live(&with_role(Role::Alert)), LiveRegion::Assertive);
        assert_eq!(live(&with_role(Role::Group)), LiveRegion::None);
        let polite = Accessibility {
            role: Role::Alert,
            live_region: LiveRegion::Polite,
            ..Default::default()
        };
        assert_eq!(live(&polite), LiveRegion::Polite);
        // It is read when it appears: added, shown again, or a view that
        // becomes one; not again for any other change of its own.
        let spec = |role, hidden| spec_for(&with_role(role), ViewKind::View, false, None, hidden);
        let alert = spec(Role::Alert, false);
        assert!(appears(None, &alert));
        assert!(appears(Some(&spec(Role::Alert, true)), &alert));
        assert!(appears(Some(&spec(Role::Group, false)), &alert));
        assert!(!appears(Some(&alert), &alert));
        assert!(!appears(None, &spec(Role::Alert, true)));
        assert!(!appears(None, &spec(Role::Group, false)));
    }

    #[test]
    fn an_alert_the_app_announced_in_the_same_batch_is_not_read_twice() {
        let said = ["Saved".to_owned()];
        assert!(!worth_reading("Saved", &said, &[]));
        assert!(!worth_reading(" Saved\n", &said, &[]));
        assert!(worth_reading("Could not save", &said, &[]));
        assert!(!worth_reading("  ", &[], &[]));
    }

    #[test]
    fn an_alert_moved_to_another_parent_is_not_read_again() {
        // The batch deleted an alert that read "Saved" and made one that
        // reads it under another parent: the app rebuilt it there.
        let gone = ["Saved ".to_owned()];
        assert!(!worth_reading("Saved", &[], &gone));
        // Another alert in its place is read.
        assert!(worth_reading("Could not save", &[], &gone));
    }

    #[test]
    fn roles() {
        let none = Accessibility::default();
        assert_eq!(role_for(&none, ViewKind::View, false), Ax::Generic);
        assert_eq!(role_for(&none, ViewKind::Text, false), Ax::Text);
        assert_eq!(role_for(&none, ViewKind::View, true), Ax::Button);
        assert_eq!(role_for(&none, ViewKind::Image, false), Ax::Generic);
        assert_eq!(role_for(&none, ViewKind::Scroll, false), Ax::ScrollArea);
        let not_element = Accessibility {
            accessible: Some(false),
            ..Default::default()
        };
        assert_eq!(role_for(&not_element, ViewKind::View, true), Ax::Generic);
        let labelled = Accessibility {
            label: Some("Logo".into()),
            ..Default::default()
        };
        assert_eq!(role_for(&labelled, ViewKind::Image, false), Ax::Image);
        assert_eq!(role_for(&labelled, ViewKind::View, false), Ax::Group);
        assert_eq!(role_for(&labelled, ViewKind::View, true), Ax::Button);
        // An input that hears presses is no button around its field.
        assert_eq!(role_for(&none, ViewKind::Input, true), Ax::Generic);
        assert_eq!(
            role_for(&labelled, ViewKind::Input, true),
            role_for(&labelled, ViewKind::Input, false)
        );
        assert_eq!(
            role_for(&with_role(Role::Header), ViewKind::Text, false),
            Ax::Heading
        );
        assert_eq!(
            role_for(&with_role(Role::Switch), ViewKind::View, false),
            Ax::Switch
        );
        assert_eq!(
            role_for(&with_role(Role::Listbox), ViewKind::View, false),
            Ax::List
        );
        assert_eq!(
            role_for(&with_role(Role::Option), ViewKind::View, true),
            Ax::Option
        );
        assert_eq!(
            role_for(&with_role(Role::Textbox), ViewKind::View, false),
            Ax::TextField
        );
        assert_eq!(
            role_for(&with_role(Role::Status), ViewKind::View, false),
            Ax::Status
        );
    }

    #[test]
    fn labels_and_values() {
        // A text view reads its text as its value unless it has a label.
        let s = spec_for(
            &Accessibility::default(),
            ViewKind::Text,
            false,
            Some("Title"),
            false,
        );
        assert_eq!(s.label, None);
        assert_eq!(s.value, Value::Text("Title".into()));
        let labelled = Accessibility {
            label: Some("Label".into()),
            hint: Some("Opens it".into()),
            ..Default::default()
        };
        let s = spec_for(&labelled, ViewKind::View, true, None, false);
        assert_eq!(s.role, Ax::Button);
        assert_eq!(s.label.as_deref(), Some("Label"));
        assert_eq!(s.help.as_deref(), Some("Opens it"));
        assert!(!s.invalid);
        // The description goes before the hint in the help.
        let described = Accessibility {
            label: Some("Delete file?".into()),
            role: Role::AlertDialog,
            description: Some("This can't be undone.".into()),
            ..Default::default()
        };
        let s = spec_for(&described, ViewKind::View, false, None, false);
        assert_eq!(s.help.as_deref(), Some("This can't be undone."));
        let both = Accessibility {
            description: Some("Plays the album".into()),
            ..labelled.clone()
        };
        let s = spec_for(&both, ViewKind::View, true, None, false);
        assert_eq!(s.help.as_deref(), Some("Plays the album. Opens it"));
        // A field whose content the app rejected (`AXInvalid`).
        let invalid = Accessibility {
            label: Some("Email".into()),
            state: AccessibilityState {
                invalid: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(spec_for(&invalid, ViewKind::View, false, None, false).invalid);
        // A labelled input is its editor's element, not one of its own
        // (`editor_field`), with no role or a text box's.
        for role in [Role::None, Role::Textbox, Role::Combobox] {
            let input = Accessibility {
                role,
                ..invalid.clone()
            };
            assert_eq!(
                spec_for(&input, ViewKind::Input, false, None, false).role,
                Ax::Generic,
                "{role:?}"
            );
        }
        let textbox = Accessibility {
            role: Role::Textbox,
            ..invalid.clone()
        };
        assert_eq!(
            spec_for(&textbox, ViewKind::View, false, None, false).role,
            Ax::TextField
        );

        let value = AccessibilityValue {
            min: Some(0.0),
            max: Some(10.0),
            now: Some(3.0),
            text: Some("3 of 10".into()),
            ..Default::default()
        };
        let slider = Accessibility {
            role: Role::Adjustable,
            value: Some(value.clone()),
            ..Default::default()
        };
        let s = spec_for(&slider, ViewKind::View, false, None, false);
        assert!(matches!(s.value, Value::Range { now: Some(3.0), .. }));
        let checkbox = Accessibility {
            role: Role::Checkbox,
            state: AccessibilityState {
                checked: Some(Checked::True),
                ..Default::default()
            },
            ..Default::default()
        };
        let s = spec_for(&checkbox, ViewKind::View, false, None, false);
        assert_eq!(s.value, Value::Checked(1));
        // Outside range roles the value is read as text.
        let button = Accessibility {
            role: Role::Button,
            value: Some(value),
            ..Default::default()
        };
        let s = spec_for(&button, ViewKind::View, false, None, false);
        assert_eq!(s.value, Value::Text("3 of 10".into()));
        // An option is static text: its label is read as its value, and it
        // reports its selected state.
        let option = Accessibility {
            role: Role::Option,
            label: Some("Apple".into()),
            state: AccessibilityState {
                selected: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let s = spec_for(&option, ViewKind::View, true, None, false);
        assert_eq!(s.role, Ax::Option);
        assert_eq!(s.label, None);
        assert_eq!(s.value, Value::Text("Apple".into()));
        assert!(s.selected);
    }
    /// The roles of gpui-base's structural components, and a button with a
    /// pressed state: a toggle button whose value is that state.
    #[test]
    fn structural_roles_and_toggle_buttons() {
        for (role, ax) in [
            (Role::Group, Ax::Group),
            (Role::Region, Ax::Region),
            (Role::Navigation, Ax::Navigation),
            (Role::Tree, Ax::List),
            (Role::TreeItem, Ax::TreeItem),
            (Role::MenuItemCheckbox, Ax::MenuItem),
            (Role::MenuItemRadio, Ax::MenuItem),
            (Role::Dialog, Ax::Dialog),
            (Role::AlertDialog, Ax::AlertDialog),
            (Role::TabPanel, Ax::TabPanel),
        ] {
            assert_eq!(role_for(&with_role(role), ViewKind::View, false), ax);
        }
        let toggle = |pressed| Accessibility {
            role: Role::Button,
            state: AccessibilityState {
                pressed,
                ..Default::default()
            },
            ..Default::default()
        };
        let s = spec_for(
            &toggle(Some(Checked::True)),
            ViewKind::View,
            true,
            None,
            false,
        );
        assert_eq!(s.role, Ax::Toggle);
        assert_eq!(s.value, Value::Checked(1));
        let s = spec_for(
            &toggle(Some(Checked::Mixed)),
            ViewKind::View,
            true,
            None,
            false,
        );
        assert_eq!(s.value, Value::Checked(2));
        // Without a pressed state it stays a button.
        let s = spec_for(&toggle(None), ViewKind::View, true, None, false);
        assert_eq!(s.role, Ax::Button);
        assert_eq!(s.value, Value::None);
        // A view with press handlers and a pressed state is one too.
        let pressable = Accessibility {
            state: AccessibilityState {
                pressed: Some(Checked::False),
                ..Default::default()
            },
            ..Default::default()
        };
        let s = spec_for(&pressable, ViewKind::View, true, None, false);
        assert_eq!(s.role, Ax::Toggle);
        assert_eq!(s.value, Value::Checked(0));
        // A tree item keeps its level for its disclosure level.
        let item = Accessibility {
            role: Role::TreeItem,
            label: Some("src".into()),
            level: Some(2),
            ..Default::default()
        };
        let s = spec_for(&item, ViewKind::View, true, None, false);
        assert_eq!(s.level, Some(2));
        assert_eq!(s.value, Value::Text("src".into()));
    }

    /// The reviewer's case: `accessibilityValue={{ text: "1" }}` on a view
    /// that later becomes checked. The contents are `1` both times; what
    /// AppKit must be handed changes from an NSString to an NSNumber.
    #[test]
    fn a_checkbox_value_compared_by_kind_not_contents() {
        let text_value = ValueKind::Text("1".into());
        let checked = ValueKind::Checked(1);
        assert_ne!(
            text_value, checked,
            "a checkbox's number must replace the string"
        );

        // The same contents on the same kind is unchanged.
        assert_eq!(ValueKind::Text("1".into()), ValueKind::Text("1".into()));
        assert_eq!(ValueKind::Checked(1), ValueKind::Checked(1));
    }

    /// Controls fold their content into their name, as on Windows and GPUI:
    /// a tab whose label is its text is one element, not the tab and the
    /// text again. Content, containers and text do not.
    #[test]
    fn controls_fold_their_content() {
        for (role, pressable) in [
            (Role::Tab, true),
            (Role::Button, false),
            (Role::None, true),
            (Role::Checkbox, false),
            (Role::Link, false),
            (Role::Switch, false),
        ] {
            let s = spec_for(&with_role(role), ViewKind::View, pressable, None, false);
            assert!(s.grouped, "{role:?}");
        }
        for role in [
            Role::None,
            Role::Header,
            Role::Tablist,
            Role::Grid,
            Role::Cell,
        ] {
            let s = spec_for(&with_role(role), ViewKind::View, false, None, false);
            assert!(!s.grouped, "{role:?}");
        }
        let text = spec_for(
            &with_role(Role::Button),
            ViewKind::Text,
            true,
            Some("Go"),
            false,
        );
        assert!(!text.grouped, "a text has no children to fold");
        // `accessible={true}` folds any view.
        let one = Accessibility {
            accessible: Some(true),
            ..Default::default()
        };
        assert!(spec_for(&one, ViewKind::View, false, None, false).grouped);
    }

    /// `visibility: hidden` hides the view and its subtree as
    /// `accessibilityElementsHidden` does, whatever the view is.
    #[test]
    fn a_hidden_style_hides_the_subtree() {
        let labelled = Accessibility {
            label: Some("Save".into()),
            ..Default::default()
        };
        let none = Accessibility::default();
        for (a, kind, pressable, text) in [
            (&labelled, ViewKind::View, true, None),
            (&none, ViewKind::Text, false, Some("Title")),
            (&none, ViewKind::View, false, None),
        ] {
            let shown = spec_for(a, kind, pressable, text, false);
            assert!(!shown.hidden, "{kind:?}");
            let hidden = spec_for(a, kind, pressable, text, true);
            assert!(hidden.hidden, "{kind:?}");
            assert_eq!(hidden.role, shown.role, "only hidden changes");
        }
    }

    /// A hidden container's `element` is false either way, so `hidden` has to
    /// be compared on its own: mounting hidden and then unhiding must reach
    /// AppKit, or its children stay out of reach.
    #[test]
    fn a_hidden_change_reaches_appkit_without_a_role_change() {
        let hidden = AxState {
            element: false,
            hidden: true,
            role: Some(Ax::Group as u8),
            ..Default::default()
        };
        let shown = AxState {
            hidden: false,
            ..hidden.clone()
        };
        assert_eq!(
            hidden.element, shown.element,
            "an accessible=false container is never an element"
        );
        assert_eq!(hidden.role, shown.role, "and its role does not change");
        assert_ne!(hidden, shown, "so hidden itself must differ");
    }

    /// AppKit can query `-[NshView accessibilityColumns]` synchronously while
    /// a caller holds `view.state()` (for example during an accessibility or
    /// style update). `table::columns` must yield `None` instead of panicking
    /// across the Objective-C FFI boundary with `RefCell already borrowed`,
    /// and build the columns normally once the borrow ends.
    #[test]
    fn table_columns_do_not_panic_when_state_is_borrowed() {
        let on_main = objc2::MainThreadMarker::new().is_some();
        // SAFETY: the marker is used only for a detached view hierarchy: this
        // test opens no window, starts no application or event monitor, and
        // keeps every view on this thread.
        let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
        let table = NshView::mounted(mtm, 10, ViewKind::View);
        let row = NshView::mounted(mtm, 11, ViewKind::View);
        row.insert_before(&table, None);
        table.state_mut().props_mut().accessibility.role = Role::Table;
        row.state_mut().props_mut().accessibility.role = Role::Row;
        if on_main {
            let cell = NshView::mounted(mtm, 12, ViewKind::View);
            cell.insert_before(&row, None);
            cell.state_mut().props_mut().accessibility.role = Role::Cell;
            update(&cell);
        }
        update(&row);
        update(&table);

        {
            let _held = table.state();
            assert!(super::table::columns(&table, false).is_none());
        }
        let cols = super::table::columns(&table, false).expect("table columns once unborrowed");
        assert_eq!(cols.len(), usize::from(on_main));
    }

    /// Nothing is written on a view's attributes until a client asks for
    /// one; what it then reads, and what changes after, is up to date.
    #[test]
    fn attributes_are_written_once_a_client_asks() {
        ASKED.set(false);
        // SAFETY: a detached view, on this thread alone.
        let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
        let view = NshView::mounted(mtm, 20, ViewKind::View);
        let relabel = |label: &str| {
            {
                let mut s = view.state_mut();
                let a = &mut s.props_mut().accessibility;
                a.role = Role::Button;
                a.label = Some(label.into());
            }
            update(&view);
        };
        let pending = || view.state().access().is_some_and(|a| a.pending);
        relabel("Save");
        assert!(pending(), "nobody asked");
        assert!(view.isAccessibilityElement());
        assert!(!pending());
        assert_eq!(view.accessibilityLabel().unwrap().to_string(), "Save");
        relabel("Saved");
        assert!(!pending(), "a client listens");
        assert_eq!(view.accessibilityLabel().unwrap().to_string(), "Saved");
        ASKED.set(false);
    }
}
