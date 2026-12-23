//! Accessibility: a UI Automation provider tree over the views, with
//! control types, names and states from the views' `ViewProps` and text.
//!
//! Windows asks the window for its accessible tree with `WM_GETOBJECT`
//! ([`get_object`]); the answer is the root of a server-side provider tree
//! ([`uia`]): one provider per exposed view, made on demand and holding
//! only the surface's key and the node id, so nothing assistive
//! technologies keep alive holds a view (a node that is gone answers
//! `UIA_E_ELEMENTNOTAVAILABLE`).
//!
//! Which views are elements ([`part`], as the Linux backend decides which
//! widgets have a role): text views, labelled images, inputs, scroll
//! views, views with press handlers, labelled views and every view with an
//! `accessibilityRole`. Other views are plain containers: they are
//! flattened, their elements becoming children of the nearest element
//! above. `accessibilityElementsHidden`, `importantForAccessibility:
//! "no-hide-descendants"`, `visibility: hidden` (as in a browser) and
//! screens below the top of a stack hide a whole subtree;
//! `importantForAccessibility: "no"` / `accessible={false}` only the view
//! itself.
//!
//! Buttons, links, checkboxes, tabs, ... and `accessible={true}` views
//! group their content, as iOS and Android do: texts, images and groups
//! inside them are not separate elements but name the element when it has
//! no `accessibilityLabel` ([`name_of`]); controls inside them (a switch in
//! a row) stay elements.
//!
//! Each element gets a control type ([`control_for`]: the
//! `accessibilityRole`'s, `Text` for text views, `Button` for views with
//! press handlers, `Image` for labelled images, `Group` for other labelled
//! views), its `testID` as the automation id, its `accessibilityHint` as
//! help text, its `accessibilityDescription` as its full description
//! (ARIA's `aria-description`, as browsers expose it), and the patterns
//! its role and state call for: Invoke
//! (presses; [`activate`] sends the press as a tap would, or the
//! `activate` action), Toggle (`accessibilityState.checked`),
//! ExpandCollapse (`expanded`), SelectionItem (tabs, radios, options,
//! `selected`), RangeValue (the `accessibilityValue` of sliders, progress
//! bars, ...), Value (inputs) and Scroll (scroll views).
//!
//! Events are raised only while a client listens (`UiaClientsAreListening`,
//! checked once per batch): the mount hooks queue the views a batch
//! changed, and [`batch_applied`] compares what each now exposes with what
//! was exposed last ([`Applied`]; `ViewProps` also carries touch
//! properties, and `Text` items come again on every relayout), raising
//! property changes, a structure change when views came or went, and a
//! notification for changed labels and texts in live regions
//! (`accessibilityLiveRegion`; UIA's equivalent of announcements).

mod uia;

use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{
    Accessibility, AccessibilityRole as Role, AttributedText, Checked, EventKind, EventMask,
    LiveRegion, MountBatch, MountItem, NodeId, ViewKind, ViewStyle,
};
use rustc_hash::FxHashMap;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

use crate::{
    surface::Surface,
    view::{NshView, ViewState},
};

/// What accessibility last exposed for a view (kept while clients listen).
#[derive(Debug, Default)]
pub(crate) struct Applied {
    /// The exposed description; `None` until it was first compared.
    spec: Option<Box<Spec>>,
    /// The text a text view's name was taken from.
    text: Option<Arc<AttributedText>>,
    /// The document, its UTF-16 length, and selection an editor's keyboard sink stood for.
    editor: Option<(Arc<str>, u32, (u32, u32))>,
}

/// Whether `s` is an editor's keyboard sink ([`editor_text`]), without
/// reading its text.
pub(crate) fn is_editor_sink(s: &ViewState) -> bool {
    s.props
        .accessibility
        .value
        .as_ref()
        .is_some_and(|v| v.text_selection.is_some())
}

/// The unclamped document text and selection (UTF-16 offsets) an editor's
/// keyboard sink stands for, without scanning the string to count UTF-16 units.
pub(crate) fn editor_raw_text(s: &ViewState) -> Option<(Arc<str>, (u32, u32))> {
    let v = s.props.accessibility.value.as_ref()?;
    let sel = v.text_selection?;
    let text = v.text.clone().unwrap_or_else(|| Arc::from(""));
    Some((text, sel))
}

/// The document text and selection (UTF-16 offsets) an editor's keyboard
/// sink stands for (`AccessibilityValue::text_selection`, nsh#5292): the
/// sink's own text is the keyboard's context, so UI Automation reads the
/// document instead, through the sink's Text and Value patterns.
pub(crate) fn editor_text(s: &ViewState) -> Option<(Arc<str>, (u32, u32))> {
    let (text, (a, b)) = editor_raw_text(s)?;
    let len = text.encode_utf16().count() as u32;
    Some((text, (a.min(len), b.min(len))))
}

/// The text, the access and the kind of password of an input, for the
/// Value pattern ([`crate::text_input::accessible_value`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FieldValue {
    /// The text (empty for secure fields: assistive technologies must not
    /// read it).
    pub(crate) text: String,
    /// The field cannot be edited.
    pub(crate) read_only: bool,
    /// A secure (password) field.
    pub(crate) password: bool,
    /// The selection (UTF-16 offsets; the caret when empty).
    pub(crate) selection: (u32, u32),
}

/// The UIA control types nsh's elements take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    /// `UIA_ButtonControlTypeId`.
    Button,
    /// `UIA_HyperlinkControlTypeId`.
    Hyperlink,
    /// `UIA_EditControlTypeId`.
    Edit,
    /// An edit field read as "search box".
    SearchBox,
    /// `UIA_ImageControlTypeId`.
    Image,
    /// `UIA_TextControlTypeId`.
    Text,
    /// A text read as "heading" (with a heading level).
    Heading,
    /// `UIA_SliderControlTypeId`.
    Slider,
    /// `UIA_StatusBarControlTypeId`.
    Status,
    /// A group read as "alert".
    Alert,
    /// `UIA_CheckBoxControlTypeId`.
    CheckBox,
    /// `UIA_ComboBoxControlTypeId`.
    ComboBox,
    /// `UIA_MenuControlTypeId`.
    Menu,
    /// `UIA_MenuBarControlTypeId`.
    MenuBar,
    /// `UIA_MenuItemControlTypeId`.
    MenuItem,
    /// `UIA_ProgressBarControlTypeId`.
    ProgressBar,
    /// `UIA_RadioButtonControlTypeId`.
    RadioButton,
    /// A group read as "radio group".
    RadioGroup,
    /// `UIA_ScrollBarControlTypeId`.
    ScrollBar,
    /// `UIA_SpinnerControlTypeId`.
    Spinner,
    /// A button read as "toggle switch" (WinUI's `ToggleSwitch`).
    Switch,
    /// `UIA_TabItemControlTypeId`.
    TabItem,
    /// `UIA_TabControlTypeId`.
    TabList,
    /// A text read as "timer".
    Timer,
    /// `UIA_ToolBarControlTypeId`.
    ToolBar,
    /// `UIA_ListControlTypeId`.
    List,
    /// `UIA_ListItemControlTypeId`.
    ListItem,
    /// A group read as "grid" (UIA's data grids need the Grid pattern).
    Grid,
    /// `UIA_GroupControlTypeId`.
    Group,
    /// `UIA_PaneControlTypeId` (scroll views).
    Pane,
    /// A group that is a region landmark (ARIA's `region`).
    Region,
    /// A group that is a navigation landmark (ARIA's `navigation`).
    Navigation,
    /// `UIA_TreeControlTypeId`.
    Tree,
    /// `UIA_TreeItemControlTypeId`.
    TreeItem,
    /// A pane read as "dialog", with `UIA_IsDialogPropertyId` (ARIA's
    /// `dialog`, as browsers map it).
    Dialog,
    /// A pane read as "alert dialog", with `UIA_IsDialogPropertyId`
    /// (ARIA's `alertdialog`).
    AlertDialog,
    /// A pane read as "tab panel" (ARIA's `tabpanel`, a pane in browsers
    /// and AccessKit).
    TabPanel,
}

impl Control {
    /// Content folded into the name of an element that groups it.
    fn is_content(self) -> bool {
        matches!(
            self,
            Control::Text
                | Control::Heading
                | Control::Image
                | Control::Group
                | Control::Timer
                | Control::Status
        )
    }

    /// Controls that group their content (a button reads the text inside
    /// it).
    fn groups(self) -> bool {
        matches!(
            self,
            Control::Button
                | Control::Hyperlink
                | Control::CheckBox
                | Control::RadioButton
                | Control::Switch
                | Control::TabItem
                | Control::MenuItem
                | Control::ListItem
                | Control::TreeItem
        )
    }

    /// Controls whose value is a range (the RangeValue pattern).
    fn is_range(self) -> bool {
        matches!(
            self,
            Control::Slider | Control::ProgressBar | Control::Spinner | Control::ScrollBar
        )
    }

    /// Controls that take the keyboard focus.
    fn focusable(self) -> bool {
        matches!(
            self,
            Control::Button
                | Control::Hyperlink
                | Control::Edit
                | Control::SearchBox
                | Control::Slider
                | Control::CheckBox
                | Control::ComboBox
                | Control::MenuItem
                | Control::RadioButton
                | Control::Spinner
                | Control::Switch
                | Control::TabItem
                | Control::ListItem
                | Control::TreeItem
        )
    }

    /// What the control is called where UIA's name for its control type
    /// does not fit.
    fn localized(self) -> Option<&'static str> {
        Some(match self {
            Control::SearchBox => "search box",
            Control::Heading => "heading",
            Control::Alert => "alert",
            Control::RadioGroup => "radio group",
            Control::Switch => "toggle switch",
            Control::Timer => "timer",
            Control::Grid => "grid",
            Control::Dialog => "dialog",
            Control::AlertDialog => "alert dialog",
            Control::TabPanel => "tab panel",
            _ => return None,
        })
    }
}

/// How a view takes part in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// Neither it nor its subtree is exposed.
    Hidden,
    /// A plain container: its elements belong to the element above.
    Flat,
    /// An element.
    Element(Control),
}

/// Everything exposed of an element that changes are raised for.
#[derive(Debug, Clone, PartialEq)]
struct Spec {
    part: Part,
    /// Its own name (label or text; a grouping element's name from its
    /// content is followed through its texts' changes).
    name: Option<Arc<str>>,
    help: Option<String>,
    /// The full description (`accessibilityDescription`).
    description: Option<Arc<str>>,
    disabled: bool,
    selected: bool,
    checked: Option<Checked>,
    expanded: Option<bool>,
    busy: bool,
    invalid: bool,
    /// The current value of a range.
    now: Option<f32>,
    /// Controlled elements (`accessibilityControls`).
    controls: Vec<NodeId>,
    live: LiveRegion,
}

/// Views with press handlers are buttons.
fn is_pressable(events: EventMask) -> bool {
    events.contains(EventKind::Press) || events.contains(EventKind::LongPress)
}

/// The control type of a view of `kind`, with press handlers or not;
/// `None` for plain containers.
pub(crate) fn control_for(a: &Accessibility, kind: ViewKind, pressable: bool) -> Option<Control> {
    if a.accessible == Some(false) {
        return None;
    }
    Some(match a.role {
        Role::None => match kind {
            ViewKind::Text => Control::Text,
            ViewKind::Input => Control::Edit,
            ViewKind::Image if a.label.is_some() => Control::Image,
            _ if pressable => Control::Button,
            _ if a.label.is_some() || a.accessible == Some(true) => Control::Group,
            ViewKind::Scroll => Control::Pane,
            _ => return None,
        },
        Role::Button | Role::ImageButton | Role::KeyboardKey => Control::Button,
        Role::Link => Control::Hyperlink,
        Role::Search => Control::SearchBox,
        Role::Textbox => Control::Edit,
        Role::Image => Control::Image,
        Role::Text => Control::Text,
        Role::Adjustable => Control::Slider,
        Role::Header => Control::Heading,
        Role::Summary | Role::Status => Control::Status,
        Role::Alert => Control::Alert,
        Role::Checkbox => Control::CheckBox,
        Role::Combobox => Control::ComboBox,
        Role::Menu => Control::Menu,
        Role::Menubar => Control::MenuBar,
        Role::Menuitem | Role::MenuItemCheckbox | Role::MenuItemRadio => Control::MenuItem,
        Role::Progressbar => Control::ProgressBar,
        Role::Radio => Control::RadioButton,
        Role::Radiogroup => Control::RadioGroup,
        Role::Scrollbar => Control::ScrollBar,
        Role::Spinbutton => Control::Spinner,
        Role::Switch => Control::Switch,
        Role::Tab => Control::TabItem,
        Role::Tablist => Control::TabList,
        Role::Timer => Control::Timer,
        Role::Toolbar => Control::ToolBar,
        // A listbox is UIA's list, as browsers map ARIA's `listbox`.
        Role::List | Role::Listbox => Control::List,
        Role::Option => Control::ListItem,
        Role::Grid | Role::Table => Control::Grid,
        Role::Row | Role::Cell | Role::ColumnHeader | Role::RowGroup | Role::Group => {
            Control::Group
        }
        Role::Region => Control::Region,
        Role::Navigation => Control::Navigation,
        Role::Tree => Control::Tree,
        Role::TreeItem => Control::TreeItem,
        Role::Dialog => Control::Dialog,
        Role::AlertDialog => Control::AlertDialog,
        Role::TabPanel => Control::TabPanel,
    })
}

/// The toggle state of `a` (the Toggle pattern's): a checkable element's
/// checked state, else a toggle button's pressed state.
pub(crate) fn toggled(a: &Accessibility) -> Option<Checked> {
    a.state.checked.or(a.state.pressed)
}

/// The toggle state of an element of type `control`: none for a radio
/// button, which UI Automation's RadioButton type reports through
/// SelectionItem alone (its `checked` is [`is_selected`]).
pub(crate) fn toggled_as(a: &Accessibility, control: Option<Control>) -> Option<Checked> {
    if control == Some(Control::RadioButton) {
        None
    } else {
        toggled(a)
    }
}

/// Whether an element of type `control` is selected: its `selected`
/// state, or a radio button's `checked`.
pub(crate) fn is_selected(a: &Accessibility, control: Option<Control>) -> bool {
    a.state.selected
        || (control == Some(Control::RadioButton) && a.state.checked == Some(Checked::True))
}

/// How the view of `s` takes part in the tree (its own state only).
pub(crate) fn part(s: &ViewState) -> Part {
    let a = &s.props.accessibility;
    // `visibility: hidden` takes the subtree out, as a browser does: what
    // is not drawn is not read either.
    if s.concealed || s.style.hidden || a.hidden {
        return Part::Hidden;
    }
    match control_for(a, s.kind, is_pressable(s.events)) {
        Some(c) => Part::Element(c),
        None => Part::Flat,
    }
}

/// True when the element folds its content into its name.
fn groups(s: &ViewState, control: Control) -> bool {
    control.groups() || s.props.accessibility.accessible == Some(true)
}

/// The view's part, `Hidden` while its state is borrowed elsewhere.
fn part_of(view: &NshView) -> Part {
    view.try_state().map_or(Part::Hidden, |s| part(&s))
}

/// The elements under `view` (it excluded), in reading order (a scroll
/// view's content as it is on screen), as the
/// children of the element `view` is (or the root): plain containers are
/// looked through, hidden subtrees skipped, and inside a grouping element
/// its content is folded into it.
pub(crate) fn children(view: &NshView, grouping: bool, out: &mut Vec<NshView>) {
    view.with_children_in_reading_order(|kids| {
        for child in kids {
            match part_of(child) {
                Part::Hidden => {}
                Part::Flat => children(child, grouping, out),
                Part::Element(c) if grouping && c.is_content() => {}
                Part::Element(_) => out.push(child.clone()),
            }
        }
    });
}

/// The children of the element `view` is.
pub(crate) fn element_children(view: &NshView, root: bool) -> Vec<NshView> {
    let grouping = !root
        && view.try_state().is_some_and(|s| match part(&s) {
            Part::Element(c) => groups(&s, c),
            _ => false,
        });
    let mut out = Vec::new();
    children(view, grouping, &mut out);
    out
}

/// The element `view` belongs to in the tree: itself when it is exposed,
/// else the element that folds it (or `None`, for the root, when it is in
/// no element); `Err` when it is hidden or detached.
pub(crate) fn exposed(view: &NshView) -> Result<Option<NshView>, ()> {
    let mut chain = Vec::new();
    let mut at = Some(view.clone());
    while let Some(v) = at {
        at = v.parent_view();
        if at.is_none() {
            // The root: it must be a surface's.
            if !v.attached() {
                return Err(());
            }
            break;
        }
        chain.push(v);
    }
    // From the top: the outermost grouping element folds everything
    // inside it but controls.
    let mut found: Option<NshView> = None;
    let mut folding = false;
    for v in chain.iter().rev() {
        let Some(s) = v.try_state() else {
            return Err(());
        };
        match part(&s) {
            Part::Hidden => return Err(()),
            Part::Flat => {}
            Part::Element(c) if folding && c.is_content() => {}
            Part::Element(c) => {
                found = Some(v.clone());
                folding = groups(&s, c);
            }
        }
    }
    Ok(found)
}

/// The parent element of the exposed element `view`, `None` for the root.
pub(crate) fn parent_element(view: &NshView) -> Option<NshView> {
    let mut at = view.parent_view();
    while let Some(v) = at {
        let parent = v.parent_view();
        parent.as_ref()?;
        if matches!(part_of(&v), Part::Element(_)) {
            return Some(v);
        }
        at = parent;
    }
    None
}

/// The name of an element: its `accessibilityLabel`, a text view's text,
/// else (for elements that group their content) the texts and labels
/// inside it.
pub(crate) fn name_of(view: &NshView) -> Option<String> {
    let s = view.try_state()?;
    if let Some(label) = &s.props.accessibility.label {
        return Some(label.to_string());
    }
    if let Some(t) = &s.text {
        // Hidden runs are not read.
        return Some(t.text.visible_text().into_owned());
    }
    let grouping = match part(&s) {
        Part::Element(c) => groups(&s, c),
        _ => false,
    };
    drop(s);
    if !grouping {
        return None;
    }
    let mut name = String::new();
    content_name(view, &mut name);
    (!name.is_empty()).then_some(name)
}

/// The longest name gathered from content.
const MAX_NAME: usize = 1000;

/// Appends the texts and labels of `view`'s content to `out`.
fn content_name(view: &NshView, out: &mut String) {
    view.with_children(|kids| {
        for child in kids {
            if out.len() >= MAX_NAME {
                return;
            }
            let Some(s) = child.try_state() else { continue };
            let own = match part(&s) {
                Part::Hidden => continue,
                // Controls inside are elements of their own.
                Part::Element(c) if !c.is_content() => continue,
                _ => s
                    .props
                    .accessibility
                    .label
                    .as_deref()
                    .map(std::borrow::Cow::Borrowed)
                    .or_else(|| s.text.as_ref().map(|t| t.text.visible_text())),
            };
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
                    content_name(child, out);
                }
            }
        }
    });
}

/// The help text: a value that is not a range's, and the hint.
pub(crate) fn help_of(a: &Accessibility, control: Option<Control>) -> Option<String> {
    let ranged = control.is_some_and(Control::is_range);
    let value_text = a
        .value
        .as_ref()
        // An editor's document is its text, not help.
        .filter(|v| v.text_selection.is_none())
        .and_then(|v| v.text.as_deref())
        .filter(|_| !ranged);
    match (value_text, a.hint.as_deref()) {
        (Some(v), Some(h)) => Some(format!("{v}. {h}")),
        (Some(t), None) | (None, Some(t)) => Some(t.to_owned()),
        (None, None) => None,
    }
}

/// A range's minimum, maximum and current value (the RangeValue pattern),
/// or `None` when the element has no range.
pub(crate) fn range_of(a: &Accessibility, control: Control) -> Option<(f64, f64, f64)> {
    if !control.is_range() {
        return None;
    }
    let v = a.value.as_ref()?;
    let min = v.min.unwrap_or(0.0) as f64;
    let max = v.max.map_or(100.0f64.max(min), |m| m as f64);
    let now = v.now? as f64;
    Some((min, max.max(min), now.clamp(min, max.max(min))))
}

fn spec_of(s: &ViewState) -> Spec {
    let a = &s.props.accessibility;
    let part = part(s);
    let control = match part {
        Part::Element(c) => Some(c),
        _ => None,
    };
    Spec {
        part,
        name: a
            .label
            .clone()
            .or_else(|| s.text.as_ref().map(|t| Arc::from(&*t.text.visible_text()))),
        help: help_of(a, control),
        description: a.description.clone(),
        disabled: a.state.disabled,
        selected: is_selected(a, control),
        checked: toggled_as(a, control),
        expanded: a.state.expanded,
        busy: a.state.busy,
        invalid: a.state.invalid,
        now: a.value.as_ref().and_then(|v| v.now),
        controls: a.controls.clone(),
        live: a.live_region,
    }
}

/// The element that sets the live region `view` is in.
fn live_root(view: &NshView) -> Option<NshView> {
    let mut v = Some(view.clone());
    while let Some(cur) = v {
        let live = cur
            .try_state()
            .map_or(LiveRegion::None, |s| s.props.accessibility.live_region);
        if live != LiveRegion::None
            && let Ok(Some(e)) = exposed(&cur)
            && e == cur
        {
            return Some(e);
        }
        v = cur.parent_view();
    }
    // A region without an element of its own (a plain view): the element
    // that changed in it.
    exposed(view).ok().flatten()
}

/// The live region a view is in.
pub(crate) fn live_region(view: &NshView) -> LiveRegion {
    let mut at = Some(view.clone());
    while let Some(v) = at {
        let live = v
            .try_state()
            .map_or(LiveRegion::None, |s| s.props.accessibility.live_region);
        if live != LiveRegion::None {
            return live;
        }
        at = v.parent_view();
    }
    LiveRegion::None
}

/// What changed in a batch, for [`batch_applied`].
#[derive(Default)]
struct Pending {
    /// A client listens: the batch is followed.
    listening: bool,
    /// Views came, went or moved.
    structure: bool,
    /// Views whose exposed state may have changed.
    dirty: Vec<NshView>,
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::default();
    /// The element given the accessibility focus (`AccessibilityFocus`,
    /// UIA's `SetFocus`), by `(surface key, window root id)`.
    static FOCUS: RefCell<FxHashMap<(u64, NodeId), NodeId>> = RefCell::default();
}

/// True when an assistive technology listens to UIA events.
fn clients_listening() -> bool {
    // SAFETY: plain call.
    unsafe { windows::Win32::UI::Accessibility::UiaClientsAreListening() }.as_bool()
}

/// Queues `view` for comparison when a client listens.
fn mark(view: &NshView) {
    PENDING.with_borrow_mut(|p| {
        if p.listening {
            p.dirty.push(view.clone());
        }
    });
}

/// A batch is about to be applied: follows it if a client listens.
pub(crate) fn prepare(batch: &MountBatch) {
    let listening = clients_listening();
    let structure = listening
        && batch.items.iter().any(|item| {
            matches!(
                item,
                MountItem::Create { .. }
                    | MountItem::Insert { .. }
                    | MountItem::Remove { .. }
                    | MountItem::Delete { .. }
            )
        });
    PENDING.with_borrow_mut(|p| {
        p.listening = listening;
        p.structure |= structure;
        if !listening {
            p.dirty.clear();
        }
    });
}

/// A batch was applied: raises the events for what it changed.
pub(crate) fn batch_applied(surface: &Rc<Surface>) {
    uia::clear_sibling_cache();
    let (structure, mut dirty) = PENDING.with_borrow_mut(|p| {
        if !p.listening {
            return (false, Vec::new());
        }
        (
            std::mem::take(&mut p.structure),
            std::mem::take(&mut p.dirty),
        )
    });
    if dirty.is_empty() && !structure {
        return;
    }
    dirty.sort_by_key(|v| v.try_state().map_or(0, |s| s.id));
    dirty.dedup();
    let mut structure = structure;
    for view in &dirty {
        structure |= update(surface, view);
    }
    if structure {
        uia::structure_changed(surface);
    }
}

/// Compares what `view` exposes with what it exposed last and raises the
/// changes; true when the tree's structure changed.
fn update(surface: &Rc<Surface>, view: &NshView) -> bool {
    let (editor, rest) = {
        let mut s = view.state_mut();
        let s = &mut *s;
        let doc = editor_raw_text(s).map(|(text, (a, b))| {
            let len = match &s.access.editor {
                Some((was, was_len, _)) if Arc::ptr_eq(was, &text) => *was_len,
                _ => text.encode_utf16().count() as u32,
            };
            (text, len, (a.min(len), b.min(len)))
        });
        let editor = match (&s.access.editor, &doc) {
            (Some((was_text, _, was_sel)), Some((now_text, _, now_sel))) => {
                let text_changed = !Arc::ptr_eq(was_text, now_text) && was_text != now_text;
                let sel_changed = was_sel != now_sel;
                if text_changed || sel_changed {
                    Some(((now_text.clone(), *now_sel), text_changed, sel_changed))
                } else {
                    None
                }
            }
            _ => None,
        };
        s.access.editor = doc;
        let spec = spec_of(s);
        let mut text_changed = false;
        let mut text = None;
        if let Some(drawn) = &s.text {
            let old = s.access.text.replace(drawn.text.clone());
            if let Some(old) = old
                && !Arc::ptr_eq(&old, &drawn.text)
                && old.visible_text() != drawn.text.visible_text()
            {
                text_changed = true;
                text = Some(drawn.text.visible_text().into_owned());
            }
        }
        if s.access.spec.as_deref() == Some(&spec) && !text_changed {
            (editor, None)
        } else {
            let old = s.access.spec.replace(Box::new(spec.clone()));
            (editor, Some((spec, old, text_changed, text)))
        }
    };
    // An editor's document or selection moved: the sink's Text pattern
    // reads them, so it reports the change (the sink's own edits do not).
    if let Some(((doc, _), text, selection)) = editor {
        if text {
            uia::field_text_changed(surface, view, &doc);
        }
        if selection || text {
            uia::field_selection_changed(surface, view);
        }
    }
    let Some((spec, old, text_changed, text)) = rest else {
        return false;
    };
    let Some(old) = old else {
        return false;
    };
    let Ok(element) = exposed(view) else {
        return old.part != spec.part;
    };
    let structure = old.part != spec.part;
    match element {
        Some(e) if e == *view => uia::changed(surface, view, &exposed_of(&old), &exposed_of(&spec)),
        // Folded into an element: its name follows this one's text.
        Some(e) if old.name != spec.name => uia::name_changed(surface, &e),
        _ => {}
    }
    let label_changed = old.name != spec.name;
    // An alert that appears is read by itself, as on macOS and the web:
    // its name, the label or else its texts. Its changes afterwards are
    // the live region's (`#2816`), at the priority the app asks for.
    if spec.part == Part::Element(Control::Alert)
        && old.part != Part::Element(Control::Alert)
        && let Some(said) = spec
            .name
            .as_deref()
            .map(str::to_owned)
            .filter(|said| !said.is_empty())
    {
        uia::notify(surface, Some(view), &said, true);
    }
    if label_changed || text_changed {
        let live = live_region(view);
        if live != LiveRegion::None {
            let said = text.or_else(|| spec.name.as_deref().map(str::to_owned));
            if let Some(said) = said.filter(|s| !s.is_empty()) {
                // UIA's own live region event, which Narrator and NVDA
                // read from the element, and the notification for clients
                // that only follow those.
                if let Some(e) = live_root(view) {
                    uia::live_region_changed(surface, &e);
                }
                uia::notify(surface, Some(view), &said, live == LiveRegion::Assertive);
            }
        }
    }
    structure
}

/// The states of a spec UIA raises changes for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Exposed {
    /// The name.
    pub(crate) name: Option<Arc<str>>,
    /// The help text.
    pub(crate) help: Option<String>,
    /// The full description.
    pub(crate) description: Option<Arc<str>>,
    /// Enabled.
    pub(crate) enabled: bool,
    /// Selected.
    pub(crate) selected: bool,
    /// The toggle state.
    pub(crate) checked: Option<Checked>,
    /// Expanded or collapsed.
    pub(crate) expanded: Option<bool>,
    /// Busy.
    pub(crate) busy: bool,
    /// The content does not pass the app's checks.
    pub(crate) invalid: bool,
    /// A range's value.
    pub(crate) now: Option<f32>,
    /// Controlled elements (`accessibilityControls`).
    pub(crate) controls: Vec<NodeId>,
}

fn exposed_of(s: &Spec) -> Exposed {
    Exposed {
        name: s.name.clone(),
        help: s.help.clone(),
        description: s.description.clone(),
        enabled: !s.disabled,
        selected: s.selected,
        checked: s.checked,
        expanded: s.expanded,
        busy: s.busy,
        invalid: s.invalid,
        now: s.now,
        controls: s.controls.clone(),
    }
}

/// A view was made.
pub(crate) fn created(view: &NshView) {
    let _ = view;
}

/// The view's props changed.
pub(crate) fn props_changed(view: &NshView) {
    mark(view);
}

/// The view's events changed: views with press handlers are buttons.
pub(crate) fn events_changed(view: &NshView) {
    mark(view);
}

/// The view's text changed.
pub(crate) fn text_changed(view: &NshView) {
    mark(view);
}

/// The view's style changed: `visibility` hides or shows its subtree.
pub(crate) fn style_changed(view: &NshView, old: &ViewStyle) {
    if view.state().style.hidden != old.hidden {
        mark(view);
    }
}

/// `AccessibilityLabel`: the view's label changed, and nothing else. The
/// label is kept in the view's props, so that the next `ViewProps` diffs
/// against it.
pub(crate) fn label(view: &NshView, label: &Option<Arc<str>>) {
    {
        let mut s = view.state_mut();
        if s.props.accessibility.label == *label {
            return;
        }
        s.props.accessibility.label = label.clone();
    }
    mark(view);
}

/// An input's text changed (an edit, a commit, a value set).
pub(crate) fn field_text_changed(surface: &Rc<Surface>, view: &NshView, value: &str) {
    if clients_listening() {
        uia::field_text_changed(surface, view, value);
    }
}

/// An input's caret or selection moved.
pub(crate) fn field_selection_changed(surface: &Rc<Surface>, view: &NshView) {
    if clients_listening() {
        uia::field_selection_changed(surface, view);
    }
}

/// `AccessibilityFocus`: the view gets the accessibility focus.
pub(crate) fn focus(surface: &Rc<Surface>, view: &NshView) {
    let element = match exposed(view) {
        Ok(Some(e)) => e,
        _ => return,
    };
    let id = element.id();
    let window = crate::app_window::window_of(surface, &element);
    FOCUS.with_borrow_mut(|f| f.insert((surface.key(), window), id));
    if clients_listening() {
        uia::focus_changed(surface, &element);
    }
}

/// Clears any explicit accessibility focus recorded for `window` without
/// raising a UIA focus event (used when restoring focus in an inactive window).
pub(crate) fn clear_focus(surface: &Surface, window: NodeId) {
    FOCUS.with_borrow_mut(|f| f.remove(&(surface.key(), window)));
}

/// The keyboard focus moved to `view` (a text field or custom control): tells
/// assistive technologies. Called by the modules that move it.
pub(crate) fn focus_changed(surface: &Rc<Surface>, view: &NshView) {
    let window = crate::app_window::window_of(surface, view);
    FOCUS.with_borrow_mut(|f| f.remove(&(surface.key(), window)));
    if clients_listening()
        && let Ok(Some(element)) = exposed(view)
    {
        uia::focus_changed(surface, &element);
    }
}

/// The element with the accessibility focus in `window` (`ROOT_ID` for the
/// main window, or an app window's root id).
pub(crate) fn focused_in(surface: &Surface, window: NodeId) -> Option<NshView> {
    if let Some(field) = crate::text_input::focused_in(surface, window) {
        return Some(field);
    }
    // A focusable custom view with the keyboard focus is the focused
    // element too, in its own window.
    if let Some(view) = crate::keyboard::focused_in(surface, window) {
        return Some(view);
    }
    let id = FOCUS.with_borrow(|f| f.get(&(surface.key(), window)).copied())?;
    let view = surface.view(id)?;
    let element = match exposed(&view) {
        Ok(Some(e)) => e,
        _ => return None,
    };
    (crate::app_window::window_of(surface, &element) == window).then_some(element)
}

/// The element with the accessibility focus (the input window's first, else
/// any window's).
#[cfg(feature = "dev")]
pub(crate) fn focused(surface: &Surface) -> Option<NshView> {
    if let Some(view) = focused_in(surface, surface.input_root().id()) {
        return Some(view);
    }
    if let Some(field) = crate::text_input::focused(surface) {
        return Some(field);
    }
    if let Some(view) = crate::keyboard::focused_any(surface) {
        return Some(view);
    }
    let ids: Vec<NodeId> = FOCUS.with_borrow(|f| {
        f.iter()
            .filter(|((k, _), _)| *k == surface.key())
            .map(|(_, &id)| id)
            .collect()
    });
    for id in ids {
        if let Some(view) = surface.view(id)
            && let Ok(Some(element)) = exposed(&view)
        {
            return Some(element);
        }
    }
    None
}

/// Has assistive technologies read `text` (`announce`).
#[allow(dead_code, reason = "system.rs calls it for `Command::Announce`")]
pub(crate) fn announce(surface: &Rc<Surface>, text: &str) {
    if clients_listening() {
        uia::notify(surface, None, text, false);
    }
}

/// The dev host's update prompt showed: it is the window's last element,
/// and assistive technologies read that a build waits.
#[cfg(feature = "dev")]
pub(crate) fn dev_prompt_shown(surface: &Rc<Surface>) {
    if clients_listening() {
        uia::prompt_shown(surface);
    }
}

/// The dev host's update prompt went away; `focused` when it had the focus,
/// which goes back to the app's element.
#[cfg(feature = "dev")]
pub(crate) fn dev_prompt_hidden(surface: &Rc<Surface>, focused: bool) {
    if !clients_listening() {
        return;
    }
    uia::structure_changed(surface);
    if focused {
        dev_prompt_focus(surface, false);
    }
}

/// The dev host's update prompt took the keyboard focus (F6), or gave it
/// back to the app's element.
#[cfg(feature = "dev")]
pub(crate) fn dev_prompt_focus(surface: &Rc<Surface>, focused: bool) {
    if !clients_listening() {
        return;
    }
    if focused {
        uia::prompt_focused(surface);
    } else if let Some(view) = focused_view(surface) {
        uia::focus_changed(surface, &view);
    }
}

#[cfg(feature = "dev")]
fn focused_view(surface: &Surface) -> Option<NshView> {
    let view = focused(surface)?;
    exposed(&view).ok().flatten()
}

/// Activates an element as a tap would: its `activate` action when it
/// declares one, else a press. False when it has neither.
pub(crate) fn activate(surface: &Surface, view: &NshView) -> bool {
    action_or_press(surface, view, "activate", true)
}

/// Sends the accessibility action `name` if the view declares it, else
/// (with `press`) a press if it has press handlers.
fn action_or_press(surface: &Surface, view: &NshView, name: &str, press: bool) -> bool {
    let (id, has_action, pressable) = {
        let s = view.state();
        (
            s.id,
            s.props
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == name),
            s.events.contains(EventKind::Press),
        )
    };
    if has_action {
        surface.event(
            id,
            EventKind::AccessibilityAction,
            nsh_core::EventPayload::Map(vec![(
                "actionName",
                nsh_core::PayloadValue::Str(name.to_owned()),
            )]),
        );
        true
    } else if press && pressable {
        surface.event(id, EventKind::Press, nsh_core::EventPayload::None);
        true
    } else {
        false
    }
}

/// `WM_GETOBJECT`: the root of window `window`'s provider tree for UI
/// Automation (`ROOT_ID`: the main window; each window of the app's own
/// exposes the tree of its dialog root).
pub(crate) fn get_object(
    surface: &Rc<Surface>,
    window: NodeId,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    uia::get_object(surface, window, hwnd, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use nsh_core::{AccessibilityState, AccessibilityValue, ViewProps};

    use super::*;

    fn with_role(role: Role) -> Accessibility {
        Accessibility {
            role,
            ..Default::default()
        }
    }

    fn labelled(label: &str) -> Accessibility {
        Accessibility {
            label: Some(label.into()),
            ..Default::default()
        }
    }

    /// An alert is exposed as one, named by its label or else its texts:
    /// what `update` reads when it announces one that appears.
    #[test]
    fn an_alert_is_exposed_as_an_alert_named_by_its_label_or_texts() {
        let alert = view(
            2,
            ViewKind::View,
            Accessibility {
                role: Role::Alert,
                ..labelled("Upload failed")
            },
        );
        let spec = spec_of(&alert.try_state().unwrap());
        assert_eq!(spec.part, Part::Element(Control::Alert));
        assert_eq!(spec.name.as_deref(), Some("Upload failed"));

        // Without a label, its text names it.
        let alert = view(4, ViewKind::View, with_role(Role::Alert));
        crate::text::set(
            &alert,
            &Arc::new(AttributedText {
                text: "Upload failed".into(),
                ..Default::default()
            }),
            &nsh_core::TextLayout(Arc::new(())),
            Default::default(),
        );
        let spec = spec_of(&alert.try_state().unwrap());
        assert_eq!(spec.part, Part::Element(Control::Alert));
        assert_eq!(spec.name.as_deref(), Some("Upload failed"));

        // A view with no alert role is not one.
        let plain = view(6, ViewKind::View, Accessibility::default());
        let spec = spec_of(&plain.try_state().unwrap());
        assert_ne!(spec.part, Part::Element(Control::Alert));
    }

    #[test]
    fn controls() {
        let none = Accessibility::default();
        assert_eq!(control_for(&none, ViewKind::View, false), None);
        assert_eq!(
            control_for(&none, ViewKind::Text, false),
            Some(Control::Text)
        );
        assert_eq!(
            control_for(&none, ViewKind::Input, false),
            Some(Control::Edit)
        );
        assert_eq!(
            control_for(&none, ViewKind::Scroll, false),
            Some(Control::Pane)
        );
        assert_eq!(
            control_for(&none, ViewKind::View, true),
            Some(Control::Button)
        );
        assert_eq!(control_for(&none, ViewKind::Image, false), None);
        let not_element = Accessibility {
            accessible: Some(false),
            ..Default::default()
        };
        assert_eq!(control_for(&not_element, ViewKind::View, true), None);
        let grouped = Accessibility {
            accessible: Some(true),
            ..Default::default()
        };
        assert_eq!(
            control_for(&grouped, ViewKind::View, false),
            Some(Control::Group)
        );
        let logo = labelled("Logo");
        assert_eq!(
            control_for(&logo, ViewKind::Image, false),
            Some(Control::Image)
        );
        assert_eq!(
            control_for(&logo, ViewKind::View, false),
            Some(Control::Group)
        );
        assert_eq!(
            control_for(&logo, ViewKind::View, true),
            Some(Control::Button)
        );
        for (role, control) in [
            (Role::Button, Control::Button),
            (Role::ImageButton, Control::Button),
            (Role::Link, Control::Hyperlink),
            (Role::Header, Control::Heading),
            (Role::Adjustable, Control::Slider),
            (Role::Checkbox, Control::CheckBox),
            (Role::Switch, Control::Switch),
            (Role::Tab, Control::TabItem),
            (Role::Tablist, Control::TabList),
            (Role::Search, Control::SearchBox),
            (Role::Textbox, Control::Edit),
            (Role::Status, Control::Status),
            (Role::Progressbar, Control::ProgressBar),
            (Role::List, Control::List),
            (Role::Radio, Control::RadioButton),
            (Role::Menuitem, Control::MenuItem),
            (Role::Listbox, Control::List),
            (Role::Option, Control::ListItem),
        ] {
            assert_eq!(
                control_for(&with_role(role), ViewKind::View, false),
                Some(control),
                "{role:?}"
            );
        }
        // An explicit role wins over the text view's.
        assert_eq!(
            control_for(&with_role(Role::Header), ViewKind::Text, false),
            Some(Control::Heading)
        );
        assert_eq!(Control::Switch.localized(), Some("toggle switch"));
        assert_eq!(Control::Button.localized(), None);
    }

    fn view(id: NodeId, kind: ViewKind, a: Accessibility) -> NshView {
        let v = NshView::new(id, kind);
        *v.state_mut().props = ViewProps {
            accessibility: a,
            ..Default::default()
        };
        v
    }

    fn text(id: NodeId, s: &str) -> NshView {
        let v = view(id, ViewKind::Text, Accessibility::default());
        crate::text::set(
            &v,
            &Arc::new(AttributedText {
                text: s.into(),
                ..Default::default()
            }),
            &nsh_core::TextLayout(Arc::new(())),
            Default::default(),
        );
        v
    }

    fn pressable(id: NodeId, a: Accessibility) -> NshView {
        let v = view(id, ViewKind::View, a);
        v.state_mut().events.set(EventKind::Press, true);
        v
    }

    fn ids(views: &[NshView]) -> Vec<NodeId> {
        views.iter().map(NshView::id).collect()
    }

    /// root
    /// ├ 2 plain
    /// │ ├ 4 text "Title"
    /// │ └ 6 button
    /// │   ├ 8 plain
    /// │   │ └ 10 text "Save"
    /// │   ├ 12 image labelled "icon"
    /// │   └ 14 switch "Auto"
    /// ├ 16 hidden
    /// │ └ 18 text "secret"
    /// └ 20 accessible={false}
    ///   └ 22 text "Footer"
    fn tree() -> (NshView, Vec<NshView>) {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));
        let plain = view(2, ViewKind::View, Accessibility::default());
        let title = text(4, "Title");
        let button = pressable(6, Accessibility::default());
        let inner = view(8, ViewKind::View, Accessibility::default());
        let save = text(10, "Save");
        let icon = view(12, ViewKind::Image, labelled("icon"));
        let switch = view(
            14,
            ViewKind::View,
            Accessibility {
                role: Role::Switch,
                label: Some("Auto".into()),
                ..Default::default()
            },
        );
        let hidden = view(
            16,
            ViewKind::View,
            Accessibility {
                hidden: true,
                ..Default::default()
            },
        );
        let secret = text(18, "secret");
        let no = view(
            20,
            ViewKind::View,
            Accessibility {
                accessible: Some(false),
                ..Default::default()
            },
        );
        let footer = text(22, "Footer");
        plain.insert_before(&root, None);
        title.insert_before(&plain, None);
        button.insert_before(&plain, None);
        inner.insert_before(&button, None);
        save.insert_before(&inner, None);
        icon.insert_before(&button, None);
        switch.insert_before(&button, None);
        hidden.insert_before(&root, None);
        secret.insert_before(&hidden, None);
        no.insert_before(&root, None);
        footer.insert_before(&no, None);
        let all = vec![
            plain, title, button, inner, save, icon, switch, hidden, secret, no, footer,
        ];
        (root, all)
    }

    fn find(all: &[NshView], id: NodeId) -> NshView {
        all.iter().find(|v| v.id() == id).unwrap().clone()
    }

    #[test]
    fn elements() {
        let (root, all) = tree();
        // Plain containers are flattened, hidden subtrees skipped.
        assert_eq!(ids(&element_children(&root, true)), [4, 6, 22]);
        // The button folds its text and image, keeps the switch.
        let button = find(&all, 6);
        assert_eq!(ids(&element_children(&button, false)), [14]);
        assert_eq!(exposed(&find(&all, 10)), Ok(Some(button.clone())));
        assert_eq!(exposed(&find(&all, 12)), Ok(Some(button.clone())));
        assert_eq!(exposed(&find(&all, 14)), Ok(Some(find(&all, 14))));
        assert_eq!(exposed(&find(&all, 18)), Err(()));
        assert_eq!(exposed(&find(&all, 2)), Ok(None));
        assert_eq!(parent_element(&find(&all, 14)), Some(button.clone()));
        assert_eq!(parent_element(&button), None);
        // A detached view is not available.
        let lone = text(30, "lone");
        assert_eq!(exposed(&lone), Err(()));
    }

    /// `visibility: hidden` takes the view and its subtree out of the tree,
    /// as a browser does, and showing it again brings them back.
    #[test]
    fn a_hidden_style_hides_the_subtree() {
        let (root, all) = tree();
        let plain = find(&all, 2);
        plain.state_mut().style.hidden = true;
        assert_eq!(part(&plain.state()), Part::Hidden);
        assert_eq!(ids(&element_children(&root, true)), [22]);
        assert_eq!(exposed(&find(&all, 4)), Err(()));
        assert_eq!(exposed(&find(&all, 10)), Err(()));
        // On an element itself.
        plain.state_mut().style.hidden = false;
        find(&all, 6).state_mut().style.hidden = true;
        assert_eq!(ids(&element_children(&root, true)), [4, 22]);
        assert_eq!(exposed(&find(&all, 14)), Err(()));
        find(&all, 6).state_mut().style.hidden = false;
        assert_eq!(ids(&element_children(&root, true)), [4, 6, 22]);
    }

    /// A list's recycled cells are read in the order they show, not in the
    /// order they were made (bound to rows further down as the list
    /// scrolled): a scroll view's content is read as it is on screen.
    #[test]
    fn a_scroll_views_content_is_read_in_screen_order() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));
        let list = view(2, ViewKind::Scroll, Accessibility::default());
        list.insert_before(&root, None);
        for (id, y) in [(4, 160.0), (6, 200.0), (8, 80.0), (10, 120.0)] {
            let cell = pressable(id, Accessibility::default());
            cell.state_mut().frame = crate::geom::rect(0.0, y, 100.0, 40.0);
            cell.insert_before(&list, None);
        }
        assert_eq!(ids(&element_children(&list, false)), [8, 10, 4, 6]);
        // Elsewhere the tree's order stays.
        assert_eq!(ids(&element_children(&root, true)), [2]);
        // A list in its parent's viewport is a plain view, looked through:
        // its cells are read in screen order too.
        list.unparent();
        let page = view(12, ViewKind::View, Accessibility::default());
        page.state_mut().props.screen_order = Some(nsh_core::geometry::Axis::Vertical);
        page.insert_before(&root, None);
        for cell in list.child_views() {
            cell.insert_before(&page, None);
        }
        assert_eq!(ids(&element_children(&root, true)), [8, 10, 4, 6]);
    }

    #[test]
    fn names() {
        let (_root, all) = tree();
        // From content: texts and labels, not the controls inside.
        assert_eq!(name_of(&find(&all, 6)).as_deref(), Some("Save icon"));
        assert_eq!(name_of(&find(&all, 4)).as_deref(), Some("Title"));
        assert_eq!(name_of(&find(&all, 14)).as_deref(), Some("Auto"));
        // A label wins over the content.
        find(&all, 6).state_mut().props.accessibility.label = Some("Store".into());
        assert_eq!(name_of(&find(&all, 6)).as_deref(), Some("Store"));
        // A label wins over a text view's text too.
        find(&all, 4).state_mut().props.accessibility.label = Some("Heading".into());
        assert_eq!(name_of(&find(&all, 4)).as_deref(), Some("Heading"));
        // Plain containers have no name.
        assert_eq!(name_of(&find(&all, 2)), None);
    }

    #[test]
    fn editor_sink_reads_its_document() {
        let sink = Accessibility {
            role: Role::Textbox,
            hint: Some("Notes".into()),
            value: Some(AccessibilityValue {
                text: Some("héllo world".into()),
                text_selection: Some((6, 99)),
                ..Default::default()
            }),
            ..Default::default()
        };
        // The document is the text, not help.
        assert_eq!(
            help_of(&sink, Some(Control::Edit)).as_deref(),
            Some("Notes")
        );
        let view = view(1, ViewKind::Input, Accessibility::default());
        assert_eq!(editor_text(&view.state()), None);
        view.state_mut().props.accessibility = sink;
        // The selection is clamped to the text (UTF-16 offsets).
        assert_eq!(
            editor_text(&view.state()),
            Some((Arc::from("héllo world"), (6, 11)))
        );
    }

    #[test]
    fn editor_sink_exposes_unicode_document_without_help_text() {
        let sink = Accessibility {
            role: Role::Textbox,
            hint: Some("Code".into()),
            value: Some(AccessibilityValue {
                text: Some("aé中😀z".into()),
                text_selection: Some((2, 5)),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(help_of(&sink, Some(Control::Edit)).as_deref(), Some("Code"));
        let view = view(2, ViewKind::Input, Accessibility::default());
        assert!(!is_editor_sink(&view.state()));
        assert_eq!(editor_text(&view.state()), None);
        view.state_mut().props.accessibility = sink;
        assert!(is_editor_sink(&view.state()));
        assert_eq!(
            editor_text(&view.state()),
            Some((Arc::from("aé中😀z"), (2, 5)))
        );
    }

    #[test]
    fn help_and_ranges() {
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
        assert_eq!(range_of(&slider, Control::Slider), Some((0.0, 10.0, 3.0)));
        assert_eq!(help_of(&slider, Some(Control::Slider)), None);
        // Outside range controls the value is part of the help text.
        let button = Accessibility {
            role: Role::Button,
            hint: Some("Plays".into()),
            value: Some(value),
            ..Default::default()
        };
        assert_eq!(range_of(&button, Control::Button), None);
        assert_eq!(
            help_of(&button, Some(Control::Button)).as_deref(),
            Some("3 of 10. Plays")
        );
        // The description is the full description, not part of the help.
        let described = Accessibility {
            description: Some("The whole album".into()),
            ..button.clone()
        };
        assert_eq!(
            help_of(&described, Some(Control::Button)).as_deref(),
            Some("3 of 10. Plays")
        );
        // Defaults: 0 to 100; the value is clamped; no value, no range.
        let progress = Accessibility {
            value: Some(AccessibilityValue {
                now: Some(140.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            range_of(&progress, Control::ProgressBar),
            Some((0.0, 100.0, 100.0))
        );
        let empty = Accessibility {
            value: Some(AccessibilityValue::default()),
            ..Default::default()
        };
        assert_eq!(range_of(&empty, Control::ProgressBar), None);
    }

    #[test]
    fn spec_changes() {
        let v = view(
            2,
            ViewKind::View,
            Accessibility {
                role: Role::Checkbox,
                state: AccessibilityState {
                    checked: Some(Checked::False),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let a = spec_of(&v.state());
        v.state_mut().props.accessibility.state.checked = Some(Checked::True);
        let b = spec_of(&v.state());
        assert_ne!(a, b);
        assert_eq!(a.part, Part::Element(Control::CheckBox));
        // Touch properties do not change what is exposed.
        v.state_mut().props.long_press_delay = Some(800.0);
        assert_eq!(spec_of(&v.state()), b);
    }

    /// The roles of gpui-base's structural components, and a button with
    /// a pressed state: its toggle state is that state.
    #[test]
    fn structural_roles_and_toggle_buttons() {
        let with_role = |role| Accessibility {
            role,
            ..Default::default()
        };
        for (role, control) in [
            (Role::Group, Control::Group),
            (Role::Region, Control::Region),
            (Role::Navigation, Control::Navigation),
            (Role::Tree, Control::Tree),
            (Role::TreeItem, Control::TreeItem),
            (Role::MenuItemCheckbox, Control::MenuItem),
            (Role::MenuItemRadio, Control::MenuItem),
            (Role::Dialog, Control::Dialog),
            (Role::AlertDialog, Control::AlertDialog),
            (Role::TabPanel, Control::TabPanel),
        ] {
            assert_eq!(
                control_for(&with_role(role), ViewKind::View, false),
                Some(control)
            );
        }
        let toggle = Accessibility {
            role: Role::Button,
            state: AccessibilityState {
                pressed: Some(Checked::True),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(toggled(&toggle), Some(Checked::True));
        assert_eq!(toggled(&with_role(Role::Button)), None);
    }
}
