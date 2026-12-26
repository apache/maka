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
//! bars, ...), Value (inputs), Scroll (scroll views), and Grid / GridItem /
//! Table / TableItem (tables, grids, rows, cells, and column headers).
//!
//! Events are raised only while a client listens (`UiaClientsAreListening`,
//! checked once per batch): the mount hooks queue the views a batch
//! changed, and [`batch_applied`] compares what each now exposes with what
//! was exposed last ([`Applied`]; `ViewProps` also carries touch
//! properties, and `Text` items come again on every relayout), raising
//! property changes, a structure change when views came or went, and a
//! notification for changed labels and texts in live regions
//! (`accessibilityLiveRegion`; UIA's equivalent of announcements).

mod table;
mod text_spans;
mod uia;

use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{
    Accessibility, AccessibilityCurrent, AccessibilityRole as Role, AttributedText, Checked,
    EventKind, EventMask, LiveRegion, MountBatch, MountItem, NodeId, ROOT_ID, ViewKind, ViewStyle,
    desktop::WindowControl,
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
    /// Cached split of `text` into inline links and plain stretches.
    text_spans: Option<Rc<text_spans::Snapshot>>,
    /// The inline spans last exposed (identity and spoken label).
    spans: Vec<(text_spans::SpanId, String)>,
    /// The document, its UTF-16 length, and selection an editor's keyboard sink stood for.
    editor: Option<(Arc<str>, u32, (u32, u32))>,
    /// The alert text last resolved for this view (cleared when hidden or empty).
    alert_said: Option<Box<str>>,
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
    /// `UIA_DataGridControlTypeId`.
    Grid,
    /// `UIA_TableControlTypeId`.
    Table,
    /// A data item read as "row".
    Row,
    /// `UIA_DataItemControlTypeId` (a table or grid cell).
    Cell,
    /// `UIA_HeaderItemControlTypeId`.
    ColumnHeader,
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
            Control::Row => "row",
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
    current: Option<AccessibilityCurrent>,
    level: Option<u32>,
    /// The minimum, maximum and current value of a range.
    range: Option<(f64, f64, f64)>,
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
        Role::Grid => Control::Grid,
        Role::Table => Control::Table,
        Role::Row => Control::Row,
        Role::Cell => Control::Cell,
        Role::ColumnHeader => Control::ColumnHeader,
        Role::RowGroup | Role::Group => Control::Group,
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
    if text_spans::separate_text(s) {
        return Part::Element(Control::Group);
    }
    match control_for(
        a,
        s.kind,
        is_pressable(s.events) || s.props.window_control.is_some(),
    ) {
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
    if text_spans::separate_text(&s) {
        return None;
    }
    if let Some(label) = &s.props.accessibility.label {
        return Some(label.to_string());
    }
    if let Some(t) = &s.text {
        // Hidden runs are not read.
        return Some(t.text.visible_text().into_owned());
    }
    let gather = match part(&s) {
        // Column headers gather fallback text for UIA header-item queries
        // without folding their children out of the accessibility tree.
        Part::Element(c) => groups(&s, c) || c == Control::ColumnHeader,
        _ => false,
    };
    drop(s);
    if !gather {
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

/// The live region setting of `a`: an alert defaults to assertive, as
/// ARIA's `alert` implies.
fn live_of(a: &Accessibility) -> LiveRegion {
    match a.live_region {
        LiveRegion::None if a.role == Role::Alert => LiveRegion::Assertive,
        live => live,
    }
}

fn spec_of(s: &ViewState) -> Spec {
    let a = &s.props.accessibility;
    let part = part(s);
    let control = match part {
        Part::Element(c) => Some(c),
        _ => None,
    };
    let name = if text_spans::separate_text(s) {
        None
    } else {
        a.label
            .clone()
            .or_else(|| s.text.as_ref().map(|t| Arc::from(&*t.text.visible_text())))
    };
    Spec {
        part,
        name,
        help: help_of(a, control),
        description: a.description.clone(),
        disabled: a.state.disabled,
        selected: is_selected(a, control),
        checked: toggled_as(a, control),
        expanded: a.state.expanded,
        busy: a.state.busy,
        invalid: a.state.invalid,
        current: a.state.current,
        level: a.level,
        range: control.and_then(|c| range_of(a, c)),
        controls: a.controls.clone(),
        live: live_of(a),
    }
}

/// Whether `s` names itself through `accessibilityLabel` or its own text,
/// rather than aggregating descendant content.
fn has_own_name(s: &ViewState) -> bool {
    s.props.accessibility.label.is_some() || s.text.is_some()
}

/// The exposed alert whose spoken text includes `view`: `view` itself when it
/// is an alert, else the nearest unlabelled exposed alert around `view` whose
/// `content_name` reaches `view`.
fn alert_for(view: &NshView) -> Option<NshView> {
    if view
        .try_state()
        .is_some_and(|s| part(&s) == Part::Element(Control::Alert))
    {
        return Some(view.clone());
    }
    // Only content views can contribute to an ancestor alert's `content_name`.
    let is_content = view.try_state().is_some_and(|s| match part(&s) {
        Part::Flat => true,
        Part::Element(c) => c.is_content(),
        Part::Hidden => false,
    });
    if !is_content {
        return None;
    }
    let mut at = view.parent_view();
    while let Some(v) = at {
        let state = v.try_state()?;
        match part(&state) {
            Part::Element(Control::Alert) => {
                let uses_content = !has_own_name(&state);
                drop(state);
                return uses_content.then_some(v);
            }
            Part::Hidden => return None,
            // Controls are separate elements; `content_name` does not enter them.
            Part::Element(c) if !c.is_content() => return None,
            // An ancestor with its own label or text shadows its descendants in `content_name`.
            _ if has_own_name(&state) => return None,
            _ => {}
        }
        drop(state);
        at = v.parent_view();
    }
    None
}

/// What an alert reads: its label (or its own text), else the texts and
/// labels of its content; and how urgently.
fn alert_text(alert: &NshView) -> Option<(String, LiveRegion)> {
    let (own, live) = {
        let s = alert.try_state()?;
        let a = &s.props.accessibility;
        let own = a
            .label
            .as_deref()
            .map(str::to_owned)
            .or_else(|| s.text.as_ref().map(|t| t.text.visible_text().into_owned()));
        (own, live_of(a))
    };
    let text = match own {
        Some(text) => text,
        None => {
            let mut name = String::new();
            content_name(alert, &mut name);
            name
        }
    };
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some((text, live))
}

/// Whether `text` is worth reading: not empty, nor what was already said
/// in the batch, nor what an alert deleted in the batch read (it moved).
fn worth_reading(text: &str, said: &[String], gone: &[String]) -> bool {
    let text = text.trim();
    !text.is_empty() && !said.iter().chain(gone).any(|s| s.trim() == text)
}

/// The element that sets the live region `view` is in.
fn live_root(view: &NshView) -> Option<NshView> {
    let mut v = Some(view.clone());
    while let Some(cur) = v {
        let live = cur
            .try_state()
            .map_or(LiveRegion::None, |s| live_of(&s.props.accessibility));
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
            .map_or(LiveRegion::None, |s| live_of(&s.props.accessibility));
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
    /// Texts announced directly in this batch (`Command::Announce`).
    said: Vec<String>,
    /// Texts read by alerts deleted in this batch (for moved alerts).
    gone: Vec<String>,
}

/// Notifications collected while comparing a batch's dirty views.
#[derive(Default)]
struct BatchEvents {
    structure: bool,
    alerts: Vec<NshView>,
    live: Vec<(NshView, Option<NshView>, String, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focused {
    View(NodeId),
    TextSpan(NodeId, text_spans::SpanId),
}

/// Who gives an element the accessibility focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusedBy {
    /// The app (`AccessibilityFocus`), as it does for the current row of a
    /// tree that keeps the keyboard itself.
    App,
    /// An assistive technology (UIA's `SetFocus`).
    Client,
}

/// The currently focused accessibility target (a view or an inline text span).
pub(crate) enum FocusedItem {
    View(NshView),
    TextSpan(NshView, text_spans::SpanId),
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::default();
    /// The element given the accessibility focus (`AccessibilityFocus`,
    /// UIA's `SetFocus`) since the keyboard focus last moved in its window, by
    /// `(surface key, window root id)`: it comes before the keyboard focus,
    /// and goes when that moves ([`focus_changed`]), is asked for again
    /// ([`keyboard_focus_kept`]) or gets a key ([`key_pressed`]). What the app
    /// marks inside the control with the keyboard stays through the last two.
    static FOCUS: RefCell<FxHashMap<(u64, NodeId), (Focused, FocusedBy)>> = RefCell::default();
    /// What `GetFocus` answered when a focus event was last raised, by
    /// `(surface key, window root id)`: the end of a batch raises
    /// `UIA_AutomationFocusChangedEventId` when a focused element's resolved
    /// `accessibilityActiveDescendant` differs from it. An element the app
    /// marks inside the control with the keyboard is not on record here, though
    /// its event names it ([`focus`]).
    static REPORTED_FOCUS: RefCell<FxHashMap<(u64, NodeId), NodeId>> = RefCell::default();
}

#[cfg(test)]
thread_local! {
    /// A test acts as if a client listened, on a machine without one.
    static LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True when an assistive technology listens to UIA events.
fn clients_listening() -> bool {
    #[cfg(test)]
    if LISTENING.get() {
        return true;
    }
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
            p.said.clear();
            p.gone.clear();
            REPORTED_FOCUS.with_borrow_mut(FxHashMap::clear);
        }
    });
}

/// `MountItem::Delete`: remembers what a deleted alert last read so an alert
/// rebuilt elsewhere in the same batch is not announced again, even if its
/// children were deleted first.
pub(crate) fn deleted(view: &NshView) {
    if !PENDING.with_borrow(|p| p.listening) {
        return;
    }
    if let Some(text) = deleted_alert_text(view) {
        PENDING.with_borrow_mut(|p| p.gone.push(text));
    }
}

/// The text a deleted alert last read: its recorded announcement when it has
/// one (independent of child deletion order), else its current alert text.
fn deleted_alert_text(view: &NshView) -> Option<String> {
    let (is_alert, last_said) = {
        let s = view.try_state()?;
        (
            part(&s) == Part::Element(Control::Alert),
            s.access.alert_said.as_deref().map(str::to_owned),
        )
    };
    if !is_alert {
        return None;
    }
    last_said.or_else(|| alert_text(view).map(|(text, _)| text))
}

/// Resolves queued alerts after a batch finishes, deduplicating them and
/// skipping hidden alerts or texts already announced or moved in the batch.
fn resolve_alerts(
    alerts: &[NshView],
    said: &[String],
    gone: &[String],
) -> Vec<(NshView, String, bool)> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for alert in alerts {
        if seen.contains(alert) {
            continue;
        }
        seen.push(alert.clone());
        let is_alert = alert
            .try_state()
            .is_some_and(|s| part(&s) == Part::Element(Control::Alert));
        if !is_alert || !matches!(exposed(alert), Ok(Some(ref e)) if e == alert) {
            if let Some(mut s) = alert.try_state_mut() {
                s.access.alert_said = None;
            }
            continue;
        }
        let Some((text, live)) = alert_text(alert) else {
            if let Some(mut s) = alert.try_state_mut() {
                s.access.alert_said = None;
            }
            continue;
        };
        if alert
            .try_state()
            .is_some_and(|s| s.access.alert_said.as_deref() == Some(text.as_str()))
        {
            continue;
        }
        if let Some(mut s) = alert.try_state_mut() {
            s.access.alert_said = Some(text.clone().into_boxed_str());
        }
        if live != LiveRegion::None && worth_reading(&text, said, gone) {
            out.push((alert.clone(), text, live == LiveRegion::Assertive));
        }
    }
    out
}

/// A batch was applied: raises the events for what it changed.
pub(crate) fn batch_applied(surface: &Rc<Surface>) {
    uia::clear_sibling_cache();
    let (structure, mut dirty, said, gone) = PENDING.with_borrow_mut(|p| {
        if !p.listening {
            return (false, Vec::new(), Vec::new(), Vec::new());
        }
        (
            std::mem::take(&mut p.structure),
            std::mem::take(&mut p.dirty),
            std::mem::take(&mut p.said),
            std::mem::take(&mut p.gone),
        )
    });
    if dirty.is_empty() && !structure {
        return;
    }
    dirty.sort_by_key(|v| v.try_state().map_or(0, |s| s.id));
    dirty.dedup();
    let mut events = BatchEvents {
        structure,
        ..Default::default()
    };
    for view in &dirty {
        update(Some(surface), view, &mut events);
    }
    for (alert, text, assertive) in resolve_alerts(&events.alerts, &said, &gone) {
        uia::live_region_changed(surface, &alert);
        uia::notify(surface, Some(&alert), &text, assertive);
    }
    for (view, root, said, assertive) in events.live {
        if let Some(e) = root {
            uia::live_region_changed(surface, &e);
        }
        uia::notify(surface, Some(&view), &said, assertive);
    }
    if events.structure {
        uia::structure_changed(surface);
    }
    for view in collect_active_descendant_focus_changes(surface) {
        uia::focus_changed(surface, &view);
    }
}

/// Compares what `view` exposes with what it exposed last, raises immediate
/// UIA property changes when `surface` is given, and records batch-level
/// structure, alert, and live-region events in `out`.
fn update(surface: Option<&Rc<Surface>>, view: &NshView, out: &mut BatchEvents) {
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
        if spec.part != Part::Element(Control::Alert) {
            s.access.alert_said = None;
        }
        let mut text_changed = false;
        let mut text_appeared = false;
        let mut text = None;
        if let Some(drawn) = &s.text {
            let old = s.access.text.replace(drawn.text.clone());
            if old
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, &drawn.text))
            {
                s.access.text_spans = None;
            }
            match old {
                Some(old) => {
                    if !Arc::ptr_eq(&old, &drawn.text)
                        && old.visible_text() != drawn.text.visible_text()
                    {
                        text_changed = true;
                        text = Some(drawn.text.visible_text().into_owned());
                    }
                }
                None => {
                    let visible = drawn.text.visible_text();
                    if !visible.trim().is_empty() {
                        text_appeared = true;
                        text = Some(visible.into_owned());
                    }
                }
            }
        }
        let spec_changed = s.access.spec.as_deref() != Some(&spec);
        if spec_changed {
            s.access.text_spans = None;
        }
        let now_spans = if text_spans::has_spans(s)
            && let Some(drawn) = &s.text
        {
            text_spans::build_parts(&drawn.text, text_spans::separate_text(s))
                .into_iter()
                .map(|part| (part.id, part.label))
                .collect()
        } else {
            Vec::new()
        };
        let span_structure_changed = s.access.spans.len() != now_spans.len()
            || s.access
                .spans
                .iter()
                .zip(&now_spans)
                .any(|((old_id, _), (new_id, _))| old_id != new_id);
        let span_name_changes = if !span_structure_changed {
            s.access
                .spans
                .iter()
                .zip(&now_spans)
                .filter(|((_, old_label), (_, new_label))| old_label != new_label)
                .map(|((id, old_label), (_, new_label))| {
                    (*id, old_label.clone(), new_label.clone())
                })
                .collect()
        } else {
            Vec::new()
        };
        let spans_changed = span_structure_changed || !span_name_changes.is_empty();
        s.access.spans = now_spans;
        if !spec_changed && !text_changed && !text_appeared && !spans_changed {
            (editor, None)
        } else {
            let old = s.access.spec.replace(Box::new(spec.clone()));
            (
                editor,
                Some((
                    spec,
                    old,
                    text_changed,
                    text_appeared,
                    text,
                    span_structure_changed,
                    span_name_changes,
                )),
            )
        }
    };
    // An editor's document or selection moved: the sink's Text pattern
    // reads them, so it reports the change (the sink's own edits do not).
    if let Some(surface) = surface
        && let Some(((doc, _), text, selection)) = editor
    {
        if text {
            uia::field_text_changed(surface, view, &doc);
        }
        if selection || text {
            uia::field_selection_changed(surface, view);
        }
    }
    let Some((
        spec,
        old,
        text_changed,
        text_appeared,
        text,
        span_structure_changed,
        span_name_changes,
    )) = rest
    else {
        return;
    };
    let Some(old) = old else {
        if spec.part == Part::Element(Control::Alert) {
            out.alerts.push(view.clone());
        } else if (text_appeared || spec.name.as_deref().is_some_and(|n| !n.trim().is_empty()))
            && let Some(alert) = alert_for(view)
        {
            out.alerts.push(alert);
        }
        return;
    };
    let Ok(element) = exposed(view) else {
        out.structure |= old.part != spec.part || span_structure_changed;
        return;
    };
    out.structure |= old.part != spec.part || span_structure_changed;
    if let Some(surface) = surface {
        match element {
            Some(e) if e == *view => {
                uia::changed(surface, view, &exposed_of(&old), &exposed_of(&spec));
                if !span_structure_changed {
                    for (span_id, old_name, new_name) in span_name_changes {
                        uia::span_name_changed(surface, view, span_id, &old_name, &new_name);
                    }
                }
                if (old.name != spec.name || text_changed)
                    && let Some(parent) = parent_element(view)
                    && part_of(&parent) == Part::Element(Control::ColumnHeader)
                    && parent.try_state().is_some_and(|ps| !has_own_name(&ps))
                {
                    uia::name_changed(surface, &parent);
                }
            }
            // Folded into an element: its name follows this one's text.
            Some(e) if old.name != spec.name || text_changed => uia::name_changed(surface, &e),
            _ => {}
        }
    }
    let label_changed = old.name != spec.name;
    // An alert that appears or changes content is read whole after the
    // batch finishes, using its label or aggregated child text. Labelled
    // alerts keep per-child live updates for descendant text or label changes.
    if spec.part == Part::Element(Control::Alert) && old.part != Part::Element(Control::Alert) {
        out.alerts.push(view.clone());
    } else if label_changed || text_changed {
        if let Some(alert) = alert_for(view) {
            out.alerts.push(alert);
        } else {
            let live = live_region(view);
            if live != LiveRegion::None {
                let said = text.or_else(|| spec.name.as_deref().map(str::to_owned));
                if let Some(said) = said.filter(|s| !s.is_empty()) {
                    // UIA's own live region event, which Narrator and NVDA
                    // read from the element, and the notification for clients
                    // that only follow those.
                    out.live.push((
                        view.clone(),
                        live_root(view),
                        said,
                        live == LiveRegion::Assertive,
                    ));
                }
            }
        }
    }
}

/// The states of a spec UIA raises changes for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Exposed {
    /// The exposed control type.
    pub(crate) control: Option<Control>,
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
    /// The element's `aria-current` state.
    pub(crate) current: Option<AccessibilityCurrent>,
    /// Heading or tree item level.
    pub(crate) level: Option<u32>,
    /// A range's minimum, maximum and current value.
    pub(crate) range: Option<(f64, f64, f64)>,
    /// Controlled elements (`accessibilityControls`).
    pub(crate) controls: Vec<NodeId>,
}

fn exposed_of(s: &Spec) -> Exposed {
    Exposed {
        control: match s.part {
            Part::Element(c) => Some(c),
            _ => None,
        },
        name: s.name.clone(),
        help: s.help.clone(),
        description: s.description.clone(),
        enabled: !s.disabled,
        selected: s.selected,
        checked: s.checked,
        expanded: s.expanded,
        busy: s.busy,
        invalid: s.invalid,
        current: s.current,
        level: s.level,
        range: s.range,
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

fn record_reported_focus(surface: &Surface, window: NodeId, id: NodeId) {
    REPORTED_FOCUS.with_borrow_mut(|r| {
        r.insert((surface.key(), window), id);
    });
}

fn keyboard_focus_owner_in(surface: &Surface, window: NodeId) -> Option<NshView> {
    crate::text_input::focused_in(surface, window)
        .or_else(|| crate::keyboard::focused_in(surface, window))
}

/// The element or inline text span holding the accessibility focus in
/// `window`, before any `accessibilityActiveDescendant` redirect: the one that
/// got it last. The keyboard focus stays where it is while the accessibility
/// focus is on an element the keyboard cannot reach. What the app marks inside
/// the control with the keyboard (a tree's current row) leaves it on that
/// control: a list reuses its rows' nodes, so the mark may be another row's by
/// now.
fn focus_owner_in(surface: &Surface, window: NodeId) -> Option<FocusedItem> {
    let keyboard = keyboard_focus_owner_in(surface, window);
    match (explicit_focus_in(surface, window), keyboard) {
        (Some((FocusedItem::View(view), by)), Some(owner)) if is_mark_inside(&owner, &view, by) => {
            Some(FocusedItem::View(owner))
        }
        (Some((item, _)), _) => Some(item),
        (None, keyboard) => keyboard.map(FocusedItem::View),
    }
}

/// Whether `view`, focused `by` the app, only marks a part of `owner`, the
/// control with the keyboard.
fn is_mark_inside(owner: &NshView, view: &NshView, by: FocusedBy) -> bool {
    by == FocusedBy::App && uia::is_within(owner, view)
}

/// The element or inline text span of [`FOCUS`] in `window`, while it is
/// exposed there and no modal covers it.
fn explicit_focus_in(surface: &Surface, window: NodeId) -> Option<(FocusedItem, FocusedBy)> {
    let (target, by) = FOCUS.with_borrow(|f| f.get(&(surface.key(), window)).copied())?;
    let (Focused::View(id) | Focused::TextSpan(id, _)) = target;
    let view = surface.try_view(id)?;
    let element = match exposed(&view) {
        Ok(Some(e)) => e,
        _ => return None,
    };
    if crate::app_window::window_of(surface, &element) != window
        || uia::is_behind_modal(surface, &element)
    {
        return None;
    }
    let item = match target {
        Focused::View(_) => FocusedItem::View(element),
        Focused::TextSpan(_, span) => {
            if element != view || text_spans::resolve(&view, span).is_none() {
                return None;
            }
            FocusedItem::TextSpan(view, span)
        }
    };
    Some((item, by))
}

/// The exposed active descendant named by `view`, when valid and visible in
/// `view`'s window outside any covering modal or system dialog.
pub(crate) fn active_descendant(surface: &Surface, view: &NshView) -> Option<NshView> {
    let id = view.try_state()?.props.accessibility.active_descendant?;
    if id == view.id() {
        return None;
    }
    let target = surface.try_view(id)?;
    let element = match exposed(&target) {
        Ok(Some(e)) => e,
        _ => return None,
    };
    if element == *view {
        return None;
    }
    let window = crate::app_window::window_of(surface, view);
    if crate::app_window::window_of(surface, &element) != window {
        return None;
    }
    if crate::system::dialog_shown_in(surface, window) {
        return None;
    }
    if uia::is_behind_modal(surface, &element) {
        return None;
    }
    Some(element)
}

/// The element UIA treats as focused for `owner`: its valid active
/// descendant when present, else `owner` itself.
pub(crate) fn effective_focus(surface: &Surface, owner: &NshView) -> NshView {
    active_descendant(surface, owner).unwrap_or_else(|| owner.clone())
}

/// Returns focused elements whose resolved active-descendant target changed
/// in this batch and updates `REPORTED_FOCUS`.
fn collect_active_descendant_focus_changes(surface: &Surface) -> Vec<NshView> {
    let mut out = Vec::new();
    for window in std::iter::once(ROOT_ID).chain(crate::app_window::ids(surface)) {
        if crate::system::dialog_shown_in(surface, window)
            || crate::keyboard::is_activation_deferred(surface, window)
            || uia::is_prompt_focused(surface, window)
        {
            continue;
        }
        // An inline text span has no active descendant.
        let Some(FocusedItem::View(owner)) = focus_owner_in(surface, window) else {
            REPORTED_FOCUS.with_borrow_mut(|r| {
                r.remove(&(surface.key(), window));
            });
            continue;
        };
        let now = effective_focus(surface, &owner);
        let now_id = now.id();
        let prev = REPORTED_FOCUS.with_borrow_mut(|r| r.insert((surface.key(), window), now_id));
        let should_notify = match prev {
            Some(prev_id) => prev_id != now_id,
            None => now_id != owner.id(),
        };
        if should_notify {
            out.push(now);
        }
    }
    out
}

/// `AccessibilityFocus` or a client's `SetFocus`: the view gets the
/// accessibility focus. A mark inside the control with the keyboard is
/// announced too, but that control stays on record as the focus: with the mark
/// there, the end of the batch would announce the whole control over it.
pub(crate) fn focus(surface: &Rc<Surface>, view: &NshView, by: FocusedBy) {
    let element = match exposed(view) {
        Ok(Some(e)) => e,
        _ => return,
    };
    let id = element.id();
    let window = crate::app_window::window_of(surface, &element);
    FOCUS.with_borrow_mut(|f| f.insert((surface.key(), window), (Focused::View(id), by)));
    if clients_listening() && !uia::is_behind_modal(surface, &element) {
        let owner = keyboard_focus_owner_in(surface, window)
            .filter(|owner| is_mark_inside(owner, &element, by));
        let now = effective_focus(surface, owner.as_ref().unwrap_or(&element));
        record_reported_focus(surface, window, now.id());
        uia::focus_changed(surface, &effective_focus(surface, &element));
    }
}

/// Gives UI Automation's accessibility focus to inline `span` inside `view`.
pub(crate) fn focus_span(surface: &Rc<Surface>, view: &NshView, span: text_spans::SpanId) {
    let Ok(Some(element)) = exposed(view) else {
        return;
    };
    if element != *view || text_spans::resolve(view, span).is_none() {
        return;
    }
    let window = crate::app_window::window_of(surface, view);
    let target = Focused::TextSpan(view.id(), span);
    FOCUS.with_borrow_mut(|f| f.insert((surface.key(), window), (target, FocusedBy::Client)));
    REPORTED_FOCUS.with_borrow_mut(|r| r.remove(&(surface.key(), window)));
    if clients_listening() {
        uia::span_focus_changed(surface, view, span);
    }
}

/// Clears any explicit accessibility focus recorded for `window` without
/// raising a UIA focus event (used when restoring focus in an inactive window).
pub(crate) fn clear_focus(surface: &Surface, window: NodeId) {
    FOCUS.with_borrow_mut(|f| f.remove(&(surface.key(), window)));
    REPORTED_FOCUS.with_borrow_mut(|r| r.remove(&(surface.key(), window)));
}

/// The keyboard focus moved to `view` (a text field or custom control): tells
/// assistive technologies. Called by the modules that move it.
pub(crate) fn focus_changed(surface: &Rc<Surface>, view: &NshView) {
    let window = crate::app_window::window_of(surface, view);
    FOCUS.with_borrow_mut(|f| f.remove(&(surface.key(), window)));
    if clients_listening()
        && let Ok(Some(element)) = exposed(view)
    {
        let target = effective_focus(surface, &element);
        record_reported_focus(surface, window, target.id());
        uia::focus_changed(surface, &target);
    } else {
        REPORTED_FOCUS.with_borrow_mut(|r| r.remove(&(surface.key(), window)));
    }
}

/// `view` was given the keyboard focus it already has (a press, `focus()`): the
/// accessibility focus comes back to it, unless it is there already, as while
/// the app marks an element inside `view` (a tree's current row), which keeps
/// its mark. An element that got the focus and shows no more loses it for good.
pub(crate) fn keyboard_focus_kept(surface: &Rc<Surface>, view: &NshView) {
    let window = crate::app_window::window_of(surface, view);
    if FOCUS.with_borrow(|f| !f.contains_key(&(surface.key(), window)))
        || explicit_focus_in(surface, window).is_some()
            && matches!(focus_owner_in(surface, window), Some(FocusedItem::View(v)) if v == *view)
    {
        return;
    }
    focus_changed(surface, view);
}

/// A key other than a modifier went to the window with the input: the control
/// that has the keyboard there uses it, so the accessibility focus comes back
/// to that control, and follows its active descendant from then on.
pub(crate) fn key_pressed(surface: &Rc<Surface>) {
    let window = surface.input_root().id();
    if FOCUS.with_borrow(|f| !f.contains_key(&(surface.key(), window)))
        || crate::system::dialog_shown_in(surface, window)
    {
        return;
    }
    if let Some(owner) = keyboard_focus_owner_in(surface, window)
        && !uia::is_behind_modal(surface, &owner)
        && !matches!(focus_owner_in(surface, window), Some(FocusedItem::View(v)) if v == owner)
    {
        focus_changed(surface, &owner);
    }
}

/// The element with keyboard focus in `window`, redirected to its valid
/// `accessibilityActiveDescendant`.
pub(crate) fn keyboard_focused_in(surface: &Surface, window: NodeId) -> Option<NshView> {
    let owner = keyboard_focus_owner_in(surface, window)?;
    Some(effective_focus(surface, &owner))
}

/// The element or inline text span with the accessibility focus in `window`
/// (`ROOT_ID` for the main window, or an app window's root id), an element
/// redirected to its valid `accessibilityActiveDescendant`.
pub(crate) fn focused_item_in(surface: &Surface, window: NodeId) -> Option<FocusedItem> {
    Some(match focus_owner_in(surface, window)? {
        FocusedItem::View(owner) => FocusedItem::View(effective_focus(surface, &owner)),
        span => span,
    })
}

/// The element with the accessibility focus (the input window's first, else
/// any window's).
#[cfg(feature = "dev")]
pub(crate) fn focused(surface: &Surface) -> Option<NshView> {
    if let Some(item) = focused_item_in(surface, surface.input_root().id()) {
        return Some(match item {
            FocusedItem::View(view) | FocusedItem::TextSpan(view, _) => view,
        });
    }
    if let Some(field) = crate::text_input::focused(surface) {
        return Some(effective_focus(surface, &field));
    }
    if let Some(view) = crate::keyboard::focused_any(surface) {
        return Some(effective_focus(surface, &view));
    }
    let ids: Vec<NodeId> = FOCUS.with_borrow(|f| {
        f.iter()
            .filter(|((k, _), _)| *k == surface.key())
            .map(|(_, (target, _))| match *target {
                Focused::View(id) | Focused::TextSpan(id, _) => id,
            })
            .collect()
    });
    for id in ids {
        if let Some(view) = surface.view(id)
            && let Ok(Some(element)) = exposed(&view)
        {
            return Some(effective_focus(surface, &element));
        }
    }
    None
}

/// Has assistive technologies read `text` (`announce`).
#[allow(dead_code, reason = "system.rs calls it for `Command::Announce`")]
pub(crate) fn announce(surface: &Rc<Surface>, text: &str) {
    if clients_listening() {
        PENDING.with_borrow_mut(|p| {
            if p.listening {
                p.said.push(text.to_owned());
            }
        });
        uia::notify(surface, None, text, false);
    }
}

/// Drops cached UIA sibling lists after an overlay change.
pub(crate) fn clear_sibling_cache() {
    uia::clear_sibling_cache();
}

/// A drawn alert dialog or action sheet opened over `surface`: updates UIA
/// structure and moves focus to its input field or default button (or dialog).
pub(crate) fn system_dialog_shown(
    surface: &Rc<Surface>,
    serial: u64,
    focus: Option<crate::system::DialogFocus>,
) {
    uia::clear_sibling_cache();
    if !clients_listening() {
        return;
    }
    uia::structure_changed(surface);
    uia::system_dialog_focus_changed(surface, serial, focus);
}

/// Keyboard or UIA focus moved within an active drawn dialog.
pub(crate) fn system_dialog_focus_changed(
    surface: &Rc<Surface>,
    serial: u64,
    focus: Option<crate::system::DialogFocus>,
) {
    if clients_listening() {
        uia::system_dialog_focus_changed(surface, serial, focus);
    }
}

/// The text, selection, or required-button enabled state of an active drawn
/// dialog's input changed.
pub(crate) fn system_dialog_input_changed(
    surface: &Rc<Surface>,
    serial: u64,
    value: Option<&str>,
    selection_changed: bool,
    enabled_changes: &[(usize, bool)],
) {
    if clients_listening() {
        uia::system_dialog_input_changed(
            surface,
            serial,
            value,
            selection_changed,
            enabled_changes,
        );
    }
}

/// A drawn alert dialog or action sheet closed in `window`: updates UIA
/// structure and restores focus to any underlying dialog or view.
pub(crate) fn system_dialog_closed(surface: &Rc<Surface>, window: NodeId) {
    uia::clear_sibling_cache();
    if !clients_listening() {
        return;
    }
    uia::structure_changed(surface);
    if let Some(next) = crate::system::active_dialog(surface, window) {
        uia::system_dialog_focus_changed(surface, next.serial, next.focus);
    } else if let Some(item) = focused_item_in(surface, window) {
        match item {
            FocusedItem::View(view) => {
                record_reported_focus(surface, window, view.id());
                uia::focus_changed(surface, &view);
            }
            FocusedItem::TextSpan(view, span) => uia::span_focus_changed(surface, &view, span),
        }
    }
}

/// All drawn dialogs of `surface` were cleared on shutdown.
pub(crate) fn system_dialog_cleared(surface: &Surface) {
    uia::clear_sibling_cache();
    if !clients_listening() {
        return;
    }
    if let Some(surface) = Surface::by_key(surface.key()) {
        uia::structure_changed(&surface);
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
        let window = crate::app_window::window_of(surface, &view);
        record_reported_focus(surface, window, view.id());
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

/// Activates an inline link span inside `view` as a tap would, emitting
/// `onPressDown`, `onPressUp`, and `onPress` on `node` when subscribed.
pub(crate) fn activate_span(surface: &Surface, view: &NshView, node: NodeId) -> bool {
    let events = {
        let Some(s) = view.try_state() else {
            return false;
        };
        if s.props.accessibility.state.disabled {
            return false;
        }
        let Some(drawn) = &s.text else {
            return false;
        };
        let Some(link) = drawn
            .text
            .links
            .iter()
            .find(|link| link.node == node && link.events.contains(EventKind::Press))
        else {
            return false;
        };
        link.events
    };
    for kind in [EventKind::PressDown, EventKind::PressUp, EventKind::Press] {
        if events.contains(kind) {
            surface.event(node, kind, nsh_core::EventPayload::None);
        }
    }
    true
}

/// Carries out the owning window's caption control action for a
/// `windowControl` view, taking the same route as a pointer press.
fn activate_window_control(surface: &Surface, view: &NshView, control: WindowControl) -> bool {
    let window = crate::app_window::window_of(surface, view);
    let hwnd = if window == ROOT_ID {
        surface.hwnd()
    } else {
        let Some(hwnd) = crate::app_window::hwnd_of(surface, window) else {
            return false;
        };
        hwnd
    };
    crate::chrome::window_control(surface, hwnd, control)
}

/// Sends the accessibility action `name` if the view declares it, else
/// (with `press`) activates its `windowControl` or sends a press if it has
/// press handlers.
fn action_or_press(surface: &Surface, view: &NshView, name: &str, press: bool) -> bool {
    let (id, has_action, pressable, disabled, window_control) = {
        let s = view.state();
        (
            s.id,
            s.props
                .accessibility
                .actions
                .iter()
                .any(|a| &*a.name == name),
            s.events.contains(EventKind::Press),
            s.props.accessibility.state.disabled,
            s.props.window_control,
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
    } else if press
        && !disabled
        && let Some(control) = window_control
    {
        activate_window_control(surface, view, control)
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
    fn table_and_grid_roles_and_header_names() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        for (role, control) in [
            (Role::Table, Control::Table),
            (Role::Grid, Control::Grid),
            (Role::Row, Control::Row),
            (Role::Cell, Control::Cell),
            (Role::ColumnHeader, Control::ColumnHeader),
            (Role::RowGroup, Control::Group),
        ] {
            assert_eq!(
                control_for(&with_role(role), ViewKind::View, false),
                Some(control),
                "{role:?}"
            );
            // Declared table roles win over press handlers.
            assert_eq!(
                control_for(&with_role(role), ViewKind::View, true),
                Some(control),
                "{role:?} pressable"
            );
        }
        assert_eq!(Control::Row.localized(), Some("row"));
        assert_eq!(Control::Grid.localized(), None);
        assert_eq!(Control::Table.localized(), None);
        assert_eq!(Control::ColumnHeader.localized(), None);

        // An unlabelled column header gathers its text name while keeping
        // the child text reachable; an unlabelled cell leaves its name empty.
        let header = view(2, ViewKind::View, with_role(Role::ColumnHeader));
        let header_text = text(4, "Price");
        header.insert_before(&root, None);
        header_text.insert_before(&header, None);
        assert_eq!(name_of(&header).as_deref(), Some("Price"));
        assert_eq!(ids(&element_children(&header, false)), [4]);
        assert_eq!(exposed(&header_text), Ok(Some(header_text.clone())));

        let cell = view(6, ViewKind::View, with_role(Role::Cell));
        let cell_text = text(8, "42");
        cell.insert_before(&root, None);
        cell_text.insert_before(&cell, None);
        assert_eq!(name_of(&cell), None);
        assert_eq!(ids(&element_children(&cell, false)), [8]);
        assert_eq!(exposed(&cell_text), Ok(Some(cell_text)));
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

    #[test]
    fn window_control_exposes_button_without_press_listener() {
        let close = view(2, ViewKind::View, Accessibility::default());
        close.state_mut().props.window_control = Some(WindowControl::Close);
        assert_eq!(part(&close.state()), Part::Element(Control::Button));

        close.state_mut().props.accessibility.accessible = Some(false);
        assert_eq!(part(&close.state()), Part::Flat);

        close.state_mut().props.accessibility.accessible = None;
        close.state_mut().style.hidden = true;
        assert_eq!(part(&close.state()), Part::Hidden);

        close.state_mut().style.hidden = false;
        close.state_mut().props.accessibility.role = Role::Link;
        assert_eq!(part(&close.state()), Part::Element(Control::Hyperlink));
    }

    #[test]
    fn activate_window_control_close_reports_close_button_reason_and_respects_guards() {
        use nsh_core::desktop::CloseReason;
        use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_CLOSE};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd = crate::app_window::tests::open_test_window(surface, 7, None);
        let root = crate::app_window::root_view(surface, 7).unwrap();
        let shell = crate::window::shell(hwnd).unwrap();

        let control = view(20, ViewKind::View, Accessibility::default());
        control.state_mut().props.window_control = Some(WindowControl::Close);
        control.insert_before(&root, None);

        assert!(activate(surface, &control));
        let mut msg = MSG::default();
        // SAFETY: reads queued WM_CLOSE on the test window owned by this thread.
        let got =
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE) }.as_bool();
        assert!(got);
        assert_eq!(shell.take_close_reason(), CloseReason::CloseButton);

        control.state_mut().props.accessibility.state.disabled = true;
        assert!(!activate(surface, &control));
        // SAFETY: verifies no extra WM_CLOSE was posted for a disabled control.
        let got_disabled =
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE) }.as_bool();
        assert!(!got_disabled);
        assert!(!shell.close_caption.get());

        control.state_mut().props.accessibility.state.disabled = false;
        let mut attrs = shell.attrs();
        attrs.closable = false;
        shell.set(attrs);
        assert!(!activate(surface, &control));
        // SAFETY: verifies no WM_CLOSE was posted when closable is false.
        let got_blocked =
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE) }.as_bool();
        assert!(!got_blocked);
        assert!(!shell.close_caption.get());

        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn activate_window_control_maximize_honors_full_screen_and_attributes() {
        use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd = crate::app_window::tests::open_test_window(surface, 7, None);
        let root = crate::app_window::root_view(surface, 7).unwrap();
        let shell = crate::window::shell(hwnd).unwrap();

        let control = view(20, ViewKind::View, Accessibility::default());
        control.state_mut().props.window_control = Some(WindowControl::Maximize);
        control.insert_before(&root, None);

        let mut attrs = shell.attrs();
        attrs.maximizable = false;
        shell.set(attrs);
        assert!(!activate(surface, &control));
        // SAFETY: plain query on a live window handle.
        assert!(!unsafe { IsZoomed(hwnd) }.as_bool());

        attrs.maximizable = true;
        shell.set(attrs);
        crate::window::set_full_screen(hwnd, true);
        assert!(crate::window::is_full_screen(hwnd));
        assert!(!activate(surface, &control));
        assert!(crate::window::is_full_screen(hwnd));
        // SAFETY: plain query on a live window handle.
        assert!(!unsafe { IsZoomed(hwnd) }.as_bool());

        crate::window::set_full_screen(hwnd, false);
        control.state_mut().props.window_control = Some(WindowControl::Minimize);
        attrs.minimizable = false;
        shell.set(attrs);
        assert!(!activate(surface, &control));

        attrs.minimizable = true;
        shell.set(attrs);
        assert!(activate(surface, &control));

        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    fn set_text(v: &NshView, s: &str) {
        crate::text::set(
            v,
            &Arc::new(AttributedText {
                text: s.into(),
                ..Default::default()
            }),
            &nsh_core::TextLayout(Arc::new(())),
            Default::default(),
        );
    }

    fn run_batch(
        dirty: &[NshView],
        said: &[String],
        gone: &[String],
    ) -> (Vec<(NshView, String, bool)>, BatchEvents) {
        let mut events = BatchEvents::default();
        for view in dirty {
            update(None, view, &mut events);
        }
        let alerts = resolve_alerts(&events.alerts, said, gone);
        (alerts, events)
    }

    #[test]
    fn alert_defaults_to_assertive_live_region_and_respects_explicit_polite() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(2, ViewKind::View, with_role(Role::Alert));
        let child = text(4, "Upload failed");
        alert.insert_before(&root, None);
        child.insert_before(&alert, None);

        assert_eq!(live_region(&alert), LiveRegion::Assertive);
        assert_eq!(live_region(&child), LiveRegion::Assertive);
        assert_eq!(live_root(&alert), Some(alert.clone()));
        assert_eq!(live_root(&child), Some(alert.clone()));
        assert_eq!(spec_of(&alert.state()).live, LiveRegion::Assertive);

        alert.state_mut().props.accessibility.live_region = LiveRegion::Polite;
        assert_eq!(live_region(&alert), LiveRegion::Polite);
        assert_eq!(live_region(&child), LiveRegion::Polite);
        assert_eq!(spec_of(&alert.state()).live, LiveRegion::Polite);
    }

    #[test]
    fn alert_announces_child_text_on_first_mount_and_updates() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(2, ViewKind::View, with_role(Role::Alert));
        let first = text(4, "Upload failed");
        let second = text(6, "Try again");
        let button = pressable(8, Accessibility::default());
        let retry = text(10, "Retry");
        alert.insert_before(&root, None);
        first.insert_before(&alert, None);
        second.insert_before(&alert, None);
        button.insert_before(&alert, None);
        retry.insert_before(&button, None);

        // First mount queues both alert and child texts, but emits one assertive announcement.
        let (alerts, events) = run_batch(&[alert.clone(), first.clone(), second.clone()], &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload failed Try again".to_owned(), true)]
        );
        assert!(events.live.is_empty());

        // Child text change re-announces the whole alert without duplicating per-child live events.
        set_text(&second, "Check network");
        let (alerts, events) = run_batch(std::slice::from_ref(&second), &[], &[]);
        assert_eq!(
            alerts,
            vec![(
                alert.clone(),
                "Upload failed Check network".to_owned(),
                true
            )]
        );
        assert!(events.live.is_empty());

        // Unrelated prop change on the alert does not re-announce.
        alert.state_mut().props.accessibility.state.busy = true;
        let (alerts, events) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert!(alerts.is_empty());
        assert!(events.live.is_empty());

        // Hidden alert stays quiet until shown again.
        alert.state_mut().style.hidden = true;
        set_text(&first, "Saved later");
        let (alerts, _) = run_batch(&[alert.clone(), first.clone()], &[], &[]);
        assert!(alerts.is_empty());

        alert.state_mut().style.hidden = false;
        let (alerts, _) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Saved later Check network".to_owned(), true)]
        );
    }

    #[test]
    fn alert_skips_announcement_when_already_said_or_moved_in_batch() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(2, ViewKind::View, with_role(Role::Alert));
        let message = text(4, "Connection lost");
        alert.insert_before(&root, None);
        message.insert_before(&alert, None);

        assert!(worth_reading("Connection lost", &[], &[]));
        assert!(!worth_reading("   ", &[], &[]));
        assert!(!worth_reading(
            "Connection lost",
            &["Connection lost".to_owned()],
            &[]
        ));
        assert!(!worth_reading(
            "Connection lost",
            &[],
            &[" Connection lost ".to_owned()]
        ));

        let (alerts, _) = run_batch(
            &[alert.clone(), message.clone()],
            &["Connection lost".to_owned()],
            &[],
        );
        assert!(alerts.is_empty());

        let moved = view(6, ViewKind::View, with_role(Role::Alert));
        let moved_message = text(8, "Connection lost");
        moved.insert_before(&root, None);
        moved_message.insert_before(&moved, None);
        let (alerts, _) = run_batch(
            &[moved, moved_message],
            &[],
            &["Connection lost".to_owned()],
        );
        assert!(alerts.is_empty());
    }

    #[test]
    fn labelled_alert_announces_changing_child_through_live_region_without_repeating_label() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(
            2,
            ViewKind::View,
            Accessibility {
                role: Role::Alert,
                live_region: LiveRegion::Polite,
                ..labelled("Upload failed")
            },
        );
        let child = text(4, "Retrying in 5s");
        alert.insert_before(&root, None);
        child.insert_before(&alert, None);

        let (alerts, events) = run_batch(&[alert.clone(), child.clone()], &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload failed".to_owned(), false)]
        );
        assert!(events.live.is_empty());

        set_text(&child, "Retrying in 4s");
        let (alerts, events) = run_batch(std::slice::from_ref(&child), &[], &[]);
        assert!(alerts.is_empty());
        assert_eq!(
            events.live,
            vec![(
                child.clone(),
                Some(alert.clone()),
                "Retrying in 4s".to_owned(),
                false,
            )]
        );

        set_text(&child, "Retrying in 3s");
        let (alerts, events) = run_batch(std::slice::from_ref(&child), &[], &[]);
        assert!(alerts.is_empty());
        assert_eq!(
            events.live,
            vec![(
                child,
                Some(alert.clone()),
                "Retrying in 3s".to_owned(),
                false,
            )]
        );

        alert.state_mut().props.accessibility.label = Some("Upload timed out".into());
        let (alerts, events) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload timed out".to_owned(), false)]
        );
        assert!(events.live.is_empty());

        alert.state_mut().props.accessibility.label = Some("  Upload timed out  ".into());
        let (alerts, events) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert!(alerts.is_empty());
        assert!(events.live.is_empty());
    }

    #[test]
    fn unlabelled_alert_skips_unchanged_rerender_and_rereads_after_hiding_or_clearing() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(2, ViewKind::View, with_role(Role::Alert));
        let first = text(4, "Upload");
        let second = text(6, "failed");
        alert.insert_before(&root, None);
        first.insert_before(&alert, None);
        second.insert_before(&alert, None);

        let (alerts, events) = run_batch(&[alert.clone(), first.clone(), second.clone()], &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload failed".to_owned(), true)]
        );
        assert!(events.live.is_empty());

        // Re-rendering the children to the same combined trimmed text stays quiet.
        set_text(&first, "Upload failed");
        set_text(&second, "");
        let (alerts, events) = run_batch(&[first.clone(), second.clone()], &[], &[]);
        assert!(alerts.is_empty());
        assert!(events.live.is_empty());

        // Hiding clears the remembered text so showing it again re-announces.
        alert.state_mut().style.hidden = true;
        let (alerts, _) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert!(alerts.is_empty());

        alert.state_mut().style.hidden = false;
        let (alerts, _) = run_batch(std::slice::from_ref(&alert), &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload failed".to_owned(), true)]
        );

        // Clearing the alert text resets it so the same text announces again later.
        set_text(&first, "");
        let (alerts, _) = run_batch(std::slice::from_ref(&first), &[], &[]);
        assert!(alerts.is_empty());

        set_text(&first, "Upload failed");
        let (alerts, _) = run_batch(std::slice::from_ref(&first), &[], &[]);
        assert_eq!(alerts, vec![(alert, "Upload failed".to_owned(), true)]);
    }

    #[test]
    fn deleted_alert_keeps_last_announced_text_when_children_deleted_first() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let alert = view(2, ViewKind::View, with_role(Role::Alert));
        let message = text(4, "Connection lost");
        alert.insert_before(&root, None);
        message.insert_before(&alert, None);

        let (alerts, _) = run_batch(&[alert.clone(), message.clone()], &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Connection lost".to_owned(), true)]
        );

        message.unparent();
        assert!(alert_text(&alert).is_none());
        let gone = deleted_alert_text(&alert).expect("deleted alert text");
        assert_eq!(gone, "Connection lost");

        let moved = view(6, ViewKind::View, with_role(Role::Alert));
        let moved_message = text(8, "Connection lost");
        moved.insert_before(&root, None);
        moved_message.insert_before(&moved, None);
        let (alerts, _) = run_batch(&[moved, moved_message], &[], &[gone]);
        assert!(alerts.is_empty());
    }

    #[test]
    fn spec_tracks_level_current_and_range_bounds() {
        let heading = view(
            2,
            ViewKind::View,
            Accessibility {
                role: Role::Header,
                level: Some(1),
                ..Default::default()
            },
        );
        let a = spec_of(&heading.state());
        heading.state_mut().props.accessibility.level = Some(3);
        let b = spec_of(&heading.state());
        assert_ne!(a, b);
        assert_eq!(a.level, Some(1));
        assert_eq!(b.level, Some(3));

        let nav = view(
            4,
            ViewKind::View,
            Accessibility {
                role: Role::Link,
                state: AccessibilityState {
                    current: None,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let a = spec_of(&nav.state());
        nav.state_mut().props.accessibility.state.current = Some(AccessibilityCurrent::Page);
        let b = spec_of(&nav.state());
        assert_ne!(a, b);
        assert_eq!(b.current, Some(AccessibilityCurrent::Page));

        let slider = view(
            6,
            ViewKind::View,
            Accessibility {
                role: Role::Adjustable,
                value: Some(AccessibilityValue {
                    min: Some(0.0),
                    max: Some(100.0),
                    now: Some(50.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let a = spec_of(&slider.state());
        slider.state_mut().props.accessibility.value = Some(AccessibilityValue {
            min: Some(10.0),
            max: Some(200.0),
            now: Some(50.0),
            ..Default::default()
        });
        let b = spec_of(&slider.state());
        assert_ne!(a, b);
        assert_eq!(a.range, Some((0.0, 100.0, 50.0)));
        assert_eq!(b.range, Some((10.0, 200.0, 50.0)));
    }

    fn set_linked_text(v: &NshView, s: &str, links: Vec<nsh_core::TextLink>) {
        let mut attr = AttributedText::default();
        attr.push(s, nsh_core::ResolvedTextStyle::default());
        attr.links = links;
        crate::text::set(
            v,
            &Arc::new(attr),
            &nsh_core::TextLayout(Arc::new(())),
            Default::default(),
        );
    }

    fn press_link(start: u32, end: u32, node: NodeId) -> nsh_core::TextLink {
        let mut events = EventMask::default();
        events.set(EventKind::Press, true);
        nsh_core::TextLink {
            start,
            end,
            node,
            events,
            focus_stop: true,
        }
    }

    #[test]
    fn inline_links_rules_for_body_heading_labelled_pressable_button_and_alert() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        // Unlabelled plain body text becomes a nameless Group.
        let body = view(2, ViewKind::Text, Accessibility::default());
        set_linked_text(&body, "See docs now", vec![press_link(4, 8, 10)]);
        assert_eq!(part(&body.state()), Part::Element(Control::Group));
        assert_eq!(name_of(&body), None);
        assert!(text_spans::separate_text(&body.state()));
        assert!(text_spans::has_spans(&body.state()));

        // Heading keeps its role and full text name, exposing only links.
        let heading = view(4, ViewKind::Text, with_role(Role::Header));
        set_linked_text(&heading, "Heading Guide", vec![press_link(8, 13, 11)]);
        assert_eq!(part(&heading.state()), Part::Element(Control::Heading));
        assert_eq!(name_of(&heading).as_deref(), Some("Heading Guide"));
        assert!(!text_spans::separate_text(&heading.state()));
        assert!(text_spans::has_spans(&heading.state()));

        // App-labelled text keeps its label and Text role, exposing only links.
        let labelled_text = view(6, ViewKind::Text, labelled("Summary"));
        set_linked_text(&labelled_text, "Shown Guide", vec![press_link(6, 11, 12)]);
        assert_eq!(part(&labelled_text.state()), Part::Element(Control::Text));
        assert_eq!(name_of(&labelled_text).as_deref(), Some("Summary"));
        assert!(!text_spans::separate_text(&labelled_text.state()));
        assert!(text_spans::has_spans(&labelled_text.state()));

        // Pressable text view stays one element without child spans.
        let press_text = pressable(8, Accessibility::default());
        press_text.state_mut().kind = ViewKind::Text;
        set_linked_text(&press_text, "Open Guide", vec![press_link(5, 10, 13)]);
        assert_eq!(part(&press_text.state()), Part::Element(Control::Text));
        assert_eq!(name_of(&press_text).as_deref(), Some("Open Guide"));
        assert!(!text_spans::separate_text(&press_text.state()));
        assert!(!text_spans::has_spans(&press_text.state()));

        // accessible={true} groups the text and disables child spans.
        let grouped = view(
            10,
            ViewKind::Text,
            Accessibility {
                accessible: Some(true),
                ..Default::default()
            },
        );
        set_linked_text(&grouped, "Read Guide", vec![press_link(5, 10, 14)]);
        assert_eq!(part(&grouped.state()), Part::Element(Control::Text));
        assert_eq!(name_of(&grouped).as_deref(), Some("Read Guide"));
        assert!(!text_spans::has_spans(&grouped.state()));

        // Inside a Button, a linked Text folds into the button's name.
        let button = pressable(12, Accessibility::default());
        let btn_text = view(14, ViewKind::Text, Accessibility::default());
        set_linked_text(&btn_text, "See docs", vec![press_link(4, 8, 15)]);
        button.insert_before(&root, None);
        btn_text.insert_before(&button, None);
        assert_eq!(name_of(&button).as_deref(), Some("See docs"));
        assert!(element_children(&button, false).is_empty());

        // An unlabelled column header is named by its linked Text, which stays
        // an element with its links.
        let header = view(20, ViewKind::View, with_role(Role::ColumnHeader));
        let header_text = view(22, ViewKind::Text, Accessibility::default());
        set_linked_text(&header_text, "Price help", vec![press_link(6, 10, 17)]);
        header.insert_before(&root, None);
        header_text.insert_before(&header, None);
        assert_eq!(name_of(&header).as_deref(), Some("Price help"));
        assert_eq!(ids(&element_children(&header, false)), [22]);
        assert_eq!(part(&header_text.state()), Part::Element(Control::Group));

        // Inside an unlabelled Alert, a linked Text still announces whole text.
        let alert = view(16, ViewKind::View, with_role(Role::Alert));
        let alert_msg = view(18, ViewKind::Text, Accessibility::default());
        set_linked_text(
            &alert_msg,
            "Upload failed: Retry",
            vec![press_link(15, 20, 19)],
        );
        alert.insert_before(&root, None);
        alert_msg.insert_before(&alert, None);
        let (alerts, _) = run_batch(&[alert.clone(), alert_msg.clone()], &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert.clone(), "Upload failed: Retry".to_owned(), true)]
        );
        set_linked_text(
            &alert_msg,
            "Upload failed: Retry now",
            vec![press_link(15, 24, 19)],
        );
        let (alerts, _) = run_batch(std::slice::from_ref(&alert_msg), &[], &[]);
        assert_eq!(
            alerts,
            vec![(alert, "Upload failed: Retry now".to_owned(), true)]
        );
    }

    #[test]
    fn inline_link_updates_distinguish_structure_and_in_place_label_changes() {
        let root = view(0, ViewKind::View, Accessibility::default());
        root.set_invalidate(Rc::new(|_| {}));

        let body = view(2, ViewKind::Text, Accessibility::default());
        body.insert_before(&root, None);
        set_linked_text(&body, "Read Guide", vec![]);
        let mut events = BatchEvents::default();
        update(None, &body, &mut events);
        assert!(!events.structure);

        // Adding a link with identical visible text triggers a structure update.
        set_linked_text(&body, "Read Guide", vec![press_link(5, 10, 20)]);
        let mut events = BatchEvents::default();
        update(None, &body, &mut events);
        assert!(events.structure);

        // Renaming a link while keeping the same SpanId avoids a structure update.
        set_linked_text(&body, "Read Docs", vec![press_link(5, 9, 20)]);
        let mut events = BatchEvents::default();
        update(None, &body, &mut events);
        assert!(!events.structure);
        assert_eq!(
            body.state().access.spans,
            vec![
                (
                    text_spans::SpanId {
                        node: None,
                        ordinal: 0,
                    },
                    "Read ".to_owned()
                ),
                (
                    text_spans::SpanId {
                        node: Some(20),
                        ordinal: 0,
                    },
                    "Docs".to_owned()
                ),
            ]
        );

        // Removing the link triggers a structure update again.
        set_linked_text(&body, "Read Docs", vec![]);
        let mut events = BatchEvents::default();
        update(None, &body, &mut events);
        assert!(events.structure);
        assert!(body.state().access.spans.is_empty());
    }
}
