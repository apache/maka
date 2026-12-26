//! The list `nsh/base`'s choices open: `Select`'s and `Combobox`'s, its
//! state machine and how it presents itself, with no look.
//!
//! `gpui-base`'s `Select` and `Combobox` are thin roots (the combobox
//! role, a controlled `open`, the keys that open them and move the focus
//! into the content); the highlight, the search and the groups live in
//! `gpui-component`'s `SearchableList`, a styled layer NSH does not have.
//! So the unstyled state machine is here:
//!
//! - **The model** (pure, tested on its own): the rows the items show for
//!   a query ([`Shown`]: a case-insensitive substring of the titles or
//!   keywords, in their order; adjacent items of one `group` form a
//!   section under a header, and a section with no match goes), the moves
//!   of the highlight between the enabled items ([`Shown::step`]: around
//!   the ends, by a page, to the first or the last), typeahead
//!   ([`Typeahead`], [`Shown::find_typed`]: the next enabled item whose
//!   title starts with what was typed in the last second) and where the
//!   highlight goes when the items change ([`Shown::follow`]).
//! - **Its cost**: what every query needs of the items (their titles and
//!   keywords in lower case, their sections, their rows' keys hashed) is
//!   made once per change of the items ([`Index`]); a query that holds the
//!   last one (a character typed) searches only its matches; a row's item
//!   and the highlight's moves are looked up by bisection; a move of the
//!   highlight notifies the two rows it leaves and reaches
//!   ([`Listbox::is_highlighted`]).
//! - **[`Listbox`]**: that state in signals, the keys bound while the list
//!   is open ([`Listbox::bind_keys`]), revealing the highlighted row once
//!   per move (only when it is not wholly in view: the wheel can scroll
//!   past it afterwards), telling screen readers (the highlighted row
//!   takes the screen reader's focus; while a search field edits, its
//!   title is announced instead, so the field keeps the focus) and the
//!   pointer's highlight, which moves only when the pointer did (a row
//!   scrolled under a still pointer does not take it from the keyboard).
//!   The query is the search field's, or the app's when it sets one
//!   ([`Query`], `Select`'s and `Combobox`'s `query`); each opening starts
//!   from its default, a new query highlights its first enabled match, and
//!   only a list with a search field filters by it.
//! - **[`present`]**: on the desktops a popup anchored to the trigger
//!   (`placement`, `align`, `offset`, `margin`), at least as wide as the
//!   trigger and never taller than the room on its side; on touch screens
//!   a sheet at the bottom over a backdrop, with `Menu`'s motion. The rows
//!   are a virtualized list in the popup's scroll view (`viewport:
//!   parent`), so the popup is as tall as its rows up to that room and a
//!   list of thousands makes only the rows in view; the highlighted row is
//!   `focus:` (projected: the keyboard's focus stays on the trigger or the
//!   search field), the selected ones `selected:` (and selected for screen
//!   readers; [`Hooks::selected`] says which: the select's one value, the
//!   combobox's set), a disabled one `disabled:`; the app's `header` above
//!   them and the search field, and a footer part below them (the
//!   combobox's, [`Footer`]), stay in place while the rows scroll. The
//!   app's `renderItem` gets what an item is ([`SelectEntry`]), never its state, so a row's drawing is
//!   made once per item and a move of the highlight or a choice draws
//!   nothing again (the content follows the row's states with `group-*:`
//!   classes).
//!
//! Choosing is the component's ([`Hooks::choose`]): the select closes, a
//! combobox of several values toggles the item and stays open.

use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    hash::{Hash, Hasher},
    rc::Rc,
    time::Duration,
};

use nsh_core::{
    AccessibilityValue,
    element::{InputPartStyle, Style, TextPartStyle, input},
    keymap::{OverFocused, When},
    prelude::*,
    time::{Instant, now},
};
use rustc_hash::FxHasher;
use unicode_width::UnicodeWidthStr;

use crate::{
    popup::{self, DropdownFrame, OpenChangeReason, Presence},
    select::{SelectEntry, SelectGroup, SelectItem},
    terminal::{MENU_CHECK, MENU_UNCHECKED, is_terminal},
};

/// How long typeahead keeps what was typed before it starts again.
const TYPEAHEAD_RESET: Duration = Duration::from_millis(1000);

/// The rows a page moves by before the list says how many show.
const PAGE: usize = 10;

/// How many signals the highlight is spread over for the rows to read
/// ([`Listbox::is_highlighted`]): more than the rows a popup shows.
const LIT: usize = 32;

/// A row is in view when this much of it shows (a row wholly in view, give
/// or take rounding).
const IN_VIEW: Percentage = Percentage(0.995);

/// A row of the list: the header of a section, or an item (its index among
/// the items).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    /// The header of the section of items whose `group` is `title`, the
    /// first of which is item `first`.
    Header { title: SharedString, first: usize },
    /// Item `0`.
    Item(usize),
}

/// What the list keeps of its items for every query, made again only when
/// the items change: a keystroke in the search field folds no title and
/// hashes no key.
#[derive(Debug)]
struct Index {
    /// Each item's title, then each of its keywords on a line of its own,
    /// in lower case: what queries match (a query is one line, so it never
    /// spans two of them) and typeahead (which starts on the title).
    folded: Box<[Box<str>]>,
    /// The first item of each item's section (adjacent items of one
    /// `group`).
    section: Box<[u32]>,
    /// Each item's row key, hashed.
    keys: Box<[u64]>,
}

impl Index {
    fn new(items: &[SelectItem]) -> Self {
        let mut start = 0;
        let section = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                if i > 0 && items[i - 1].group != item.group {
                    start = i as u32;
                }
                start
            })
            .collect();
        let folded = items
            .iter()
            .map(|item| {
                let mut text = crate::fold::fold(&item.title);
                for keyword in &item.keywords {
                    text.push('\n');
                    crate::fold::push(&mut text, keyword);
                }
                text.into_boxed_str()
            })
            .collect();
        Self {
            folded,
            section,
            keys: items.iter().map(|i| hash(&(1u8, &i.value))).collect(),
        }
    }
}

/// The [`Index`] of the items now, compared by identity: a new one is
/// another, and no title is compared again.
#[derive(Clone)]
struct Indexed(Rc<Index>);

impl PartialEq for Indexed {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut h = FxHasher::default();
    value.hash(&mut h);
    h.finish()
}

/// The items whose folded text holds `query` (folded; every item for an
/// empty one), in their order: among `among` when given (the matches of a
/// query this one holds, which hold all of its matches).
fn matching(index: &Index, query: &str, among: Option<&[u32]>) -> Vec<u32> {
    let hit = |i: &u32| query.is_empty() || index.folded[*i as usize].contains(query);
    match among {
        Some(among) => among.iter().copied().filter(hit).collect(),
        None => (0..index.folded.len() as u32).filter(hit).collect(),
    }
}

/// The last query the rows were made for, and its matches: a query that
/// holds it (one more character typed) searches only them.
struct Narrow {
    index: Rc<Index>,
    query: String,
    matches: Vec<u32>,
}

/// The rows the items show for a query, with what the highlight's moves
/// look up in them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Shown {
    /// The rows: the items whose title or a keyword holds the query,
    /// ignoring case (every item for an empty one), in their order; a
    /// header before the first shown item of each section (adjacent items
    /// of the same `group`), none for a section with no item shown or no
    /// group.
    pub(crate) rows: Vec<Row>,
    /// The items shown, `(row, item)`, in order (both increase).
    items: Vec<(u32, u32)>,
    /// The enabled ones among them.
    enabled: Vec<(u32, u32)>,
    /// The rows' keys, hashed, so rows keep their sizes as the query
    /// changes.
    keys: Vec<u64>,
}

impl Shown {
    /// The rows of `matches` (indices of `items`, increasing).
    fn new(items: &[SelectItem], index: &Index, matches: &[u32]) -> Self {
        let mut shown = Self {
            rows: Vec::with_capacity(matches.len()),
            items: Vec::with_capacity(matches.len()),
            enabled: Vec::with_capacity(matches.len()),
            keys: Vec::with_capacity(matches.len()),
        };
        let mut section = None;
        for &i in matches {
            let (item, start) = (&items[i as usize], index.section[i as usize]);
            if section != Some(start) {
                section = Some(start);
                // The section's first item, shown or not, so that its
                // header keeps its key (and the app's drawing of it)
                // whatever the query hides.
                if let Some(title) = &item.group {
                    shown.keys.push(hash(&(0u8, title, start)));
                    shown.rows.push(Row::Header {
                        title: title.clone(),
                        first: start as usize,
                    });
                }
            }
            let row = shown.rows.len() as u32;
            shown.rows.push(Row::Item(i as usize));
            shown.keys.push(index.keys[i as usize]);
            shown.items.push((row, i));
            if !item.disabled {
                shown.enabled.push((row, i));
            }
        }
        shown
    }

    /// The rows `items` show for `query`, made at once.
    #[cfg(test)]
    pub(crate) fn of(items: &[SelectItem], query: &str) -> Self {
        let index = Index::new(items);
        Self::new(
            items,
            &index,
            &matching(&index, &crate::fold::fold(query), None),
        )
    }

    /// The row of item `item`, if it is shown.
    pub(crate) fn row_of(&self, item: usize) -> Option<usize> {
        let at = self
            .items
            .binary_search_by_key(&(item as u32), |&(_, i)| i)
            .ok()?;
        Some(self.items[at].0 as usize)
    }

    /// Whether item `item` is shown and enabled.
    fn is_enabled(&self, item: usize) -> bool {
        self.enabled
            .binary_search_by_key(&(item as u32), |&(_, i)| i)
            .is_ok()
    }

    /// Where the highlight goes from item `from` (none, or one that is
    /// disabled or not shown: from its place) by `by`, among the enabled
    /// items shown; `None` when none is.
    pub(crate) fn step(&self, from: Option<usize>, by: Move) -> Option<usize> {
        let at = from.and_then(|f| self.row_of(f)).map(|r| r as u32);
        step_among(&self.enabled, at, by)
    }

    /// The enabled item `typed` jumps to from item `from`: the first one,
    /// going on from `from` and around, whose title (`folded`, the
    /// [`Index`]'s) starts with it. The same character typed again moves
    /// on to the next title starting with it, as native lists do; more
    /// characters keep the item while it still matches.
    fn find_typed(&self, folded: &[Box<str>], from: Option<usize>, typed: &str) -> Option<usize> {
        let at = from.and_then(|f| self.row_of(f)).map(|r| r as u32);
        find_typed_among(&self.enabled, at, folded, typed)
    }

    /// Where the highlight goes when the items or the rows change: to the
    /// item of `value` while it is shown and enabled, else to the first
    /// enabled item.
    pub(crate) fn follow(&self, items: &[SelectItem], value: &str) -> Option<usize> {
        self.enabled
            .iter()
            .find(|(_, i)| items[*i as usize].value == value)
            .or_else(|| self.enabled.first())
            .map(|(_, i)| *i as usize)
    }
}

/// Where the highlight goes by `by` among `order` (the enabled items
/// shown, `(row, item)`, both increasing) from the item on row `at` (none,
/// or a row that is no enabled item's: from its place); `None` when no
/// item is enabled. `Select`'s and `Command`'s lists share it.
pub(crate) fn step_among(order: &[(u32, u32)], at: Option<u32>, by: Move) -> Option<usize> {
    let last = order.len().checked_sub(1)?;
    // How many of them are before `at`, and whether it is one.
    let (before, on) = match at {
        Some(row) => {
            let before = order.partition_point(|(r, _)| *r < row);
            (before, order.get(before).is_some_and(|(r, _)| *r == row))
        }
        None => (0, false),
    };
    let k = match (by, at) {
        (Move::First, _) | (Move::Next | Move::PageDown(_), None) => 0,
        (Move::Last, _) | (Move::Previous | Move::PageUp(_), None) => last,
        (Move::Next, Some(_)) => {
            let next = if on { before + 1 } else { before };
            if next > last { 0 } else { next }
        }
        (Move::Previous, Some(_)) => before.checked_sub(1).unwrap_or(last),
        (Move::PageDown(n), Some(_)) => {
            // Off an item, the one before its place is one move back, so
            // one fewer is left to go (none before the first: `before` is 0).
            let moves = if on { n.max(1) } else { n.max(1) - 1 };
            (before + moves).min(last)
        }
        (Move::PageUp(n), Some(_)) => before.saturating_sub(n.max(1)),
    };
    Some(order[k].1 as usize)
}

/// The enabled item of `order` (as [`step_among`]'s) `typed` jumps to from
/// the item on row `at`: the first one, going on from it and around, whose
/// `folded` text starts with it. The same character typed again moves on
/// to the next one starting with it, as native lists do; more characters
/// keep the item while it still matches.
pub(crate) fn find_typed_among(
    order: &[(u32, u32)],
    at: Option<u32>,
    folded: &[Box<str>],
    typed: &str,
) -> Option<usize> {
    let mut chars = typed.chars();
    let first = chars.next()?;
    let repeated = chars.all(|c| c == first);
    let prefix = if repeated {
        &typed[..first.len_utf8()]
    } else {
        typed
    };
    let start = match at {
        // A repeated character moves on; a longer prefix starts at the
        // item it is on.
        Some(row) if repeated => order.partition_point(|(r, _)| *r <= row),
        Some(row) => order.partition_point(|(r, _)| *r < row),
        None => 0,
    };
    (0..order.len())
        .map(|k| order[(start + k) % order.len()].1 as usize)
        .find(|&i| folded[i].starts_with(prefix))
}

/// A move of the highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    /// The next enabled item, the first after the last.
    Next,
    /// The previous enabled item, the last before the first.
    Previous,
    /// The first enabled item.
    First,
    /// The last enabled item.
    Last,
    /// This many enabled items on, stopping at the last.
    PageDown(usize),
    /// This many enabled items back, stopping at the first.
    PageUp(usize),
}

/// What was typed for typeahead: the characters typed less than a second
/// apart.
#[derive(Debug, Default)]
pub(crate) struct Typeahead {
    typed: String,
    at: Option<Instant>,
}

impl Typeahead {
    /// `c` typed at `at`: what was typed since the last pause. A space
    /// goes on what is being typed (`new y`), but starts nothing: alone it
    /// matches no item.
    pub(crate) fn push(&mut self, c: char, at: Instant) -> &str {
        if self
            .at
            .is_none_or(|last| at.duration_since(last) > TYPEAHEAD_RESET)
        {
            self.typed.clear();
        }
        if c == ' ' && self.typed.is_empty() {
            self.at = None;
            return &self.typed;
        }
        self.at = Some(at);
        self.typed
            .extend(crate::fold::chars(c.encode_utf8(&mut [0; 4])));
        &self.typed
    }

    /// Starts again.
    pub(crate) fn clear(&mut self) {
        self.typed.clear();
        self.at = None;
    }
}

/// What moved the highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    /// A key (or the list opening, or a query): the row is revealed and
    /// screen readers are told.
    Keyboard,
    /// The pointer: the row is under it already.
    Pointer,
}

/// Where the query comes from: the app's `query` when it sets one, else
/// the search field's, which each opening starts at `default`.
#[derive(Clone, Copy)]
pub(crate) struct Query {
    /// The app's query (controlled), if it sets one.
    pub(crate) controlled: Prop<Option<SharedString>>,
    /// What each opening starts with while the app sets none.
    pub(crate) default: Prop<Option<SharedString>>,
}

/// The row of a list's highlighted item, while it is rendered: the active
/// descendant of the field that keeps the keyboard focus (a select's
/// trigger, a combo box's input, a search field), which names it so
/// screen readers read it as the highlight moves (`Listbox`'s, and
/// `Command`'s).
#[derive(Clone, Copy)]
pub(crate) struct ActiveRow(Signal<Option<(usize, ElementRef)>>);

impl ActiveRow {
    pub(crate) fn new() -> Self {
        Self(signal(None))
    }

    /// The row of item `highlight`, the highlighted one (tracked).
    pub(crate) fn of(self, highlight: Option<usize>) -> Option<ElementRef> {
        let lit = highlight?;
        self.0
            .get()
            .filter(|&(item, _)| item == lit)
            .map(|(_, row)| row)
    }

    /// Row `row` is the active one while `lit` gives the item it shows,
    /// highlighted (tracked); it gives that up as the highlight leaves it
    /// (or the row shows another item), unless the row the highlight went
    /// to took it already.
    pub(crate) fn follow(self, row: ElementRef, lit: impl Fn() -> Option<usize> + 'static) {
        effect(move || {
            let lit = lit();
            untracked(|| match lit {
                Some(i) => {
                    self.0.set(Some((i, row)));
                }
                None => {
                    if self
                        .0
                        .with(|a| a.is_some_and(|(_, current)| current == row))
                    {
                        self.0.set(None);
                    }
                }
            });
        });
    }
}

/// The list's state: its rows for the query, the highlighted item, and
/// what reveals it.
#[derive(Clone, Copy)]
pub(crate) struct Listbox {
    pub(crate) items: Prop<Vec<SelectItem>>,
    pub(crate) searchable: Prop<bool>,
    query_props: Query,
    /// What the search field holds, while the app sets no query.
    own_query: Signal<String>,
    /// What the items keep for every query.
    index: Memo<Indexed>,
    /// The rows for the query.
    pub(crate) shown: Memo<Shown>,
    /// The highlighted item, by its index among the items.
    pub(crate) highlight: Signal<Option<usize>>,
    /// The highlight as each row reads it ([`Listbox::is_highlighted`]).
    lit: Stored<[Signal<Option<usize>>; LIT]>,
    /// Its value, which the highlight follows when the items change.
    highlighted: Stored<Option<SharedString>>,
    /// The list is open (between [`Listbox::opened`] and
    /// [`Listbox::closed`]).
    open: Stored<bool>,
    /// Its popup or sheet is there (between [`Listbox::arrived`] and
    /// [`Listbox::gone`]), on its way out too.
    there: Stored<bool>,
    /// The rows wholly in view, as the list last said.
    visible: Stored<Option<(usize, usize)>>,
    /// A row to reveal once the list says what is in view.
    reveal: Stored<Option<usize>>,
    /// The list, which scrolls the popup to a row.
    list: ElementRef,
    /// Where the pointer last was over the rows.
    pointer: Stored<Option<Point<Points>>>,
    /// The item the pointer highlighted, until a key moves the highlight:
    /// the pointer leaving its row takes the highlight with it.
    pointed: Stored<Option<usize>>,
    typeahead: Stored<Typeahead>,
    /// The item whose row takes the screen reader's focus once it shows.
    pub(crate) a11y: Signal<Option<usize>>,
    /// The highlighted item's row: what the focused field names as its
    /// active descendant ([`Listbox::active_row`]).
    active_row: ActiveRow,
    /// The listbox (the rows' scroll view), which the field controls.
    pub(crate) listbox: ElementRef,
}

/// The query now: the app's, else the field's (tracked).
fn query_of(props: Query, own: Signal<String>) -> String {
    match props.controlled.get() {
        Some(q) => q.to_string(),
        None => own.get(),
    }
}

impl Listbox {
    pub(crate) fn new(
        items: Prop<Vec<SelectItem>>,
        searchable: Prop<bool>,
        filterable: Prop<bool>,
        query: Query,
    ) -> Self {
        let own_query = signal(String::new());
        let index = computed(move || Indexed(Rc::new(items.with(|items| Index::new(items)))));
        let narrow = stored(None::<Narrow>);
        let shown = computed(move || {
            let index = index.get().0;
            // Without a search field or with filtering off, nothing filters:
            // neither what the field held nor the app's query (as `Command`'s).
            let query = match searchable.get() && filterable.get() {
                true => crate::fold::fold(&query_of(query, own_query)),
                false => String::new(),
            };
            items.with(|items| {
                narrow.with(|last| {
                    let among = last
                        .as_ref()
                        .filter(|n| {
                            Rc::ptr_eq(&n.index, &index) && query.contains(n.query.as_str())
                        })
                        .map(|n| n.matches.as_slice());
                    let matches = matching(&index, &query, among);
                    let shown = Shown::new(items, &index, &matches);
                    *last = (!query.is_empty()).then(|| Narrow {
                        index: index.clone(),
                        query,
                        matches,
                    });
                    shown
                })
            })
        });
        let lb = Self {
            items,
            searchable,
            query_props: query,
            own_query,
            index,
            shown,
            highlight: signal(None),
            lit: stored(std::array::from_fn(|_| signal(None))),
            highlighted: stored(None),
            open: stored(false),
            there: stored(false),
            visible: stored(None),
            reveal: stored(None),
            list: element_ref(),
            pointer: stored(None),
            pointed: stored(None),
            typeahead: stored(Typeahead::default()),
            a11y: signal(None),
            active_row: ActiveRow::new(),
            listbox: element_ref(),
        };
        // Other items (or rows): the highlight follows its value while it
        // is shown and enabled, else goes to the first enabled item. With
        // no highlight it stays none (a press opened the list, the pointer
        // left its row), unless no item was enabled before: items that
        // come to a list with none (a query that matched nothing until the
        // app's search answered) highlight the first.
        let was_empty = stored(None::<bool>);
        effect(move || {
            lb.items.with(|_| ());
            lb.shown.with(|_| ());
            untracked(|| {
                let empty = lb.shown.with(|shown| shown.enabled.is_empty());
                let value = lb.highlighted.get();
                let was = was_empty.replace(Some(empty));
                if value.is_none() && was != Some(true) {
                    return;
                }
                let next = lb.items.with(|items| {
                    lb.shown.with(|shown| {
                        let Some(value) = &value else {
                            return shown.step(None, Move::First);
                        };
                        let here = lb
                            .highlight
                            .get_untracked()
                            .filter(|&i| shown.is_enabled(i))
                            .filter(|&i| items[i].value == *value);
                        here.or_else(|| shown.follow(items, value))
                    })
                });
                // Always update `highlighted` to match `next`'s current item value;
                // `set_highlight` itself skips signal writes when the index is unchanged.
                lb.set_highlight(next, Via::Pointer);
            });
        });
        // The search field went away (searchable turned off, the list
        // open or not): what it held is dropped, so the field starts empty
        // when it comes back.
        effect(move || {
            if !lb.searchable.get() {
                untracked(|| {
                    if !lb.own_query.get().is_empty() {
                        lb.own_query.set(String::new());
                    }
                });
            }
        });
        // The app's query changed while the list is open with its search
        // field (it followed the field, or set its own): as a typed one,
        // the first match.
        let last = stored(None::<SharedString>);
        effect(move || {
            let now = query.controlled.get();
            if last.replace(now.clone()) == now
                || now.is_none()
                || !lb.open.get()
                || !lb.searchable.get_untracked()
            {
                return;
            }
            untracked(|| lb.highlight_first());
        });
        lb
    }

    /// The query now (tracked): what the search field shows and the rows
    /// match.
    pub(crate) fn query(self) -> String {
        query_of(self.query_props, self.own_query)
    }

    /// The field's query at each opening: the default, else none.
    fn default_query(self) -> String {
        self.query_props
            .default
            .get_untracked()
            .map(|q| q.to_string())
            .unwrap_or_default()
    }

    /// The item's value, if there is such an item.
    fn value_of(self, item: usize) -> Option<SharedString> {
        self.items
            .with_untracked(|items| items.get(item).map(|i| i.value.clone()))
    }

    /// Highlights `item`: by a key, it is revealed and screen readers hear
    /// of it.
    pub(crate) fn set_highlight(self, item: Option<usize>, via: Via) {
        if via == Via::Keyboard {
            self.pointed.replace(None);
        }
        self.highlighted
            .replace(item.and_then(|i| self.value_of(i)));
        let was = self.highlight.get_untracked();
        if was != item {
            batch(|| {
                if let Some(was) = was {
                    self.lit_of(was).set(None);
                }
                if let Some(item) = item {
                    self.lit_of(item).set(Some(item));
                }
                self.highlight.set(item);
            });
        }
        if via == Via::Keyboard
            && let Some(item) = item
        {
            self.reveal(item);
            self.tell_screen_reader(item);
        }
    }

    /// The signal of [`Listbox::lit`] that holds `item` while it is
    /// highlighted.
    fn lit_of(self, item: usize) -> Signal<Option<usize>> {
        self.lit.with(|lit| lit[item % LIT])
    }

    /// Whether `item` is highlighted (tracked): a move notifies only the
    /// readers of its two items' signals, the rows that changed (with the
    /// rows in view fewer than [`LIT`] items apart), as Solid's
    /// `createSelector` does.
    fn is_highlighted(self, item: usize) -> bool {
        self.lit_of(item).get() == Some(item)
    }

    /// Moves the highlight by a key.
    pub(crate) fn move_by(self, by: Move) {
        let next = self
            .shown
            .with_untracked(|shown| shown.step(self.highlight.get_untracked(), by));
        if next.is_some() {
            self.set_highlight(next, Via::Keyboard);
        }
    }

    /// The enabled item a key `c` typed jumps to from `from`.
    pub(crate) fn typed(self, c: char, from: Option<usize>) -> Option<usize> {
        let at = now();
        self.typeahead.with(|t| {
            let typed = t.push(c, at);
            self.index.with_untracked(|index| {
                self.shown
                    .with_untracked(|shown| shown.find_typed(&index.0.folded, from, typed))
            })
        })
    }

    /// How many rows a page is: the rows wholly in view.
    fn page(self) -> usize {
        self.visible
            .get()
            .map_or(PAGE, |(first, last)| last + 1 - first)
            .max(1)
    }

    /// The list opens: the query (its default), the pointer and typeahead
    /// start again, and the item `initial` picks from the rows and the
    /// items is highlighted (revealed, and told to screen readers).
    pub(crate) fn opened(self, initial: impl FnOnce(&Shown, &[SelectItem]) -> Option<usize>) {
        self.own_query.set(self.default_query());
        self.open.replace(true);
        self.pointer.replace(None);
        self.visible.replace(None);
        self.reveal.replace(None);
        self.a11y.set(None);
        self.typeahead.with(Typeahead::clear);
        let item = self
            .items
            .with_untracked(|items| self.shown.with_untracked(|shown| initial(shown, items)));
        self.set_highlight(item, Via::Keyboard);
    }

    /// The list closed. Its query stays until the list is gone
    /// ([`Listbox::gone`]): on its way out (the app's ending look, a
    /// sheet sliding down) it shows the rows it showed, not every item
    /// again.
    pub(crate) fn closed(self) {
        self.open.replace(false);
        self.pointed.replace(None);
        if !self.there.get() {
            self.own_query.set(self.default_query());
        }
        self.a11y.set(None);
        self.typeahead.with(Typeahead::clear);
    }

    /// Its popup or sheet is all there.
    fn arrived(self) {
        self.there.replace(true);
    }

    /// Its popup or sheet is gone: unless it opened again, the query goes
    /// back to its default (what a combobox's input shows while closed).
    fn gone(self) {
        self.there.replace(false);
        if !self.open.get() {
            self.own_query.set(self.default_query());
        }
    }

    /// The user typed `query` in the search field: while the app sets no
    /// query it is the field's, and the highlight goes to the first
    /// enabled item it shows (an app's query does the same once it
    /// follows).
    pub(crate) fn edited(self, query: &str) {
        if self.query_props.controlled.get_untracked().is_some() {
            return;
        }
        self.own_query.set(query.to_owned());
        self.highlight_first();
    }

    /// Highlights the first enabled item the rows show, as a key would.
    fn highlight_first(self) {
        let first = self
            .shown
            .with_untracked(|shown| shown.step(None, Move::First));
        self.set_highlight(first, Via::Keyboard);
    }

    /// Item `item` comes into view, once: scrolled to the nearer edge when
    /// it is not wholly there.
    fn reveal(self, item: usize) {
        let Some(row) = self.shown.with_untracked(|shown| shown.row_of(item)) else {
            return;
        };
        match self.visible.get() {
            Some(visible) => self.scroll_to(row, visible),
            // Not laid out yet: once the list says what shows.
            None => {
                self.reveal.replace(Some(row));
            }
        }
    }

    fn scroll_to(self, row: usize, (first, last): (usize, usize)) {
        if (first..=last).contains(&row) {
            return;
        }
        if row < first {
            // Up to the item, with its section's header when it is the
            // first of its section.
            let header = row.checked_sub(1).filter(|&r| {
                self.shown
                    .with_untracked(|s| matches!(s.rows.get(r), Some(Row::Header { .. })))
            });
            self.list.scroll_to_index(
                header.unwrap_or(row) as u32,
                Percentage(0.0),
                px(0.0),
                false,
            );
        } else {
            self.list
                .scroll_to_index(row as u32, Percentage(1.0), px(0.0), false);
        }
    }

    /// The rows wholly in view changed.
    fn viewable(self, items: &ViewableItems) {
        self.visible.replace(items.viewable);
        if let Some(visible) = items.viewable
            && let Some(row) = self.reveal.replace(None)
        {
            self.scroll_to(row, visible);
        }
    }

    /// The highlighted item's row while it is rendered (tracked): the
    /// active descendant of the field that keeps the keyboard focus (the
    /// trigger, the input, the search field).
    pub(crate) fn active_row(self) -> Option<ElementRef> {
        self.active_row.of(self.highlight.get())
    }

    /// Screen readers hear of item `item`: where they follow the field's
    /// active descendant ([`Listbox::active_row`]), from that alone; else
    /// its row takes their focus, or, while a search field edits (moving
    /// the focus would leave it), its title is announced.
    fn tell_screen_reader(self, item: usize) {
        if !untracked(screen_reader) || reads_active_descendants() {
            return;
        }
        if self.searchable.get_untracked() {
            if let Some(title) = self
                .items
                .with_untracked(|items| items.get(item).map(|i| i.title.clone()))
            {
                announce_for_accessibility(title.to_string());
            }
        } else {
            self.a11y.set(Some(item));
        }
    }

    /// The pointer moved over item `item`'s row to `at` (in the root
    /// view): it is highlighted, unless the pointer is where it was (a row
    /// scrolled under a still pointer).
    fn hovered(self, item: usize, at: Point<Points>) {
        if self.pointer.replace(Some(at)) == Some(at) {
            return;
        }
        let enabled = self
            .items
            .with_untracked(|items| items.get(item).is_some_and(|i| !i.disabled));
        if enabled {
            // Only a highlight the pointer moved here is the pointer's:
            // brushing over the row a key highlighted leaves it the key's.
            if self.highlight.get_untracked() != Some(item) {
                self.pointed.replace(Some(item));
                self.set_highlight(Some(item), Via::Pointer);
            }
        } else {
            self.unpointed();
        }
    }

    /// The pointer left the row of item `item`: the highlight it gave that
    /// row goes with it, as `Menu`'s does (the desktops' lists show no row
    /// highlighted then, and Return chooses nothing). A highlight a key
    /// gave stays.
    fn left(self, item: usize) {
        self.pointer.replace(None);
        if self.pointed.get() == Some(item) {
            self.unpointed();
        }
    }

    /// The highlight the pointer gave, if it is still the pointer's, goes.
    fn unpointed(self) {
        if let Some(item) = self.pointed.replace(None)
            && self.highlight.get_untracked() == Some(item)
        {
            self.set_highlight(None, Via::Pointer);
        }
    }

    /// The highlight jumps by typeahead to the item `c` typed (with what
    /// was typed before it) leads to.
    pub(crate) fn type_ahead(self, c: char) {
        let from = self.highlight.get_untracked();
        if let Some(item) = self.typed(c, from) {
            self.set_highlight(Some(item), Via::Keyboard);
        }
    }

    /// Binds the keys of the open list while `open` holds: Up and Down
    /// move the highlight (around the ends), Home and End to the first and
    /// the last, Page Up and Down by a page, Return chooses (`choose`, with
    /// the highlighted item), and without a search field Space chooses too.
    /// With a search field they fire while it edits (Home and End stay its
    /// own). Typeahead is [`bind_typeahead`]'s.
    pub(crate) fn bind_keys(self, open: impl Fn() -> bool + 'static, choose: Rc<dyn Fn(usize)>) {
        effect(move || {
            if !open() {
                return;
            }
            let searchable = self.searchable.get();
            let when = if searchable {
                When::Always
            } else {
                When::NotEditing
            };
            let bind = |keys: &str, when: When, repeat: bool, f: Rc<dyn Fn()>| {
                on_key_with(
                    keys,
                    KeyOptions {
                        when,
                        repeat,
                        // The open list's: Return and Space choose in it
                        // while its trigger has the focus.
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| f(),
                );
            };
            let moves = [
                ("up", Move::Previous, when),
                ("down", Move::Next, when),
                ("home", Move::First, When::NotEditing),
                ("end", Move::Last, When::NotEditing),
            ];
            for (keys, by, when) in moves {
                bind(keys, when, true, Rc::new(move || self.move_by(by)));
            }
            bind(
                "pageup",
                when,
                true,
                Rc::new(move || self.move_by(Move::PageUp(self.page()))),
            );
            bind(
                "pagedown",
                when,
                true,
                Rc::new(move || self.move_by(Move::PageDown(self.page()))),
            );
            let accept = {
                let choose = choose.clone();
                Rc::new(move || {
                    if let Some(item) = self.highlight.get_untracked() {
                        choose(item);
                    }
                })
            };
            bind("enter", when, false, accept.clone());
            if !searchable {
                bind("space", When::NotEditing, false, accept);
            }
        });
    }
}

/// Takes typed characters while `active` holds, to `typed` with each
/// character: what a key types on the layout in use, in its case (Shift's
/// capitals, a French layout's `é`, a Russian one's `ж`), not while a text
/// input edits or an input method composes (`on_key_char`). Bound once
/// for as long as it holds, so a trigger's typeahead and its open list's
/// (one `active`) bind nothing again as the list opens and closes.
///
/// While a string is being typed (a character taken less than typeahead's
/// pause ago) Space goes on it too, before the focused control's or the
/// list's own Space, as WAI-ARIA's typeahead has it: `new z` reaches
/// `New Zealand` rather than choosing at the space. What `active` reads
/// changing (the list opening or closing, the focus moving) ends the
/// string, as the components then start typeahead again.
pub(crate) fn bind_typeahead(active: impl Fn() -> bool + 'static, typed: Rc<dyn Fn(char)>) {
    bind_typeahead_when(active, || When::NotEditing, typed);
}

/// [`bind_typeahead`] taking the characters (and Space while a string is
/// being typed) as `when` says: [`When::Always`] while a text input
/// outside the list keeps editing under a list that takes its keys (a
/// menu the pointer opened over a field), [`When::NotEditing`] otherwise.
/// What `when` reads changing binds them again, with the string kept.
pub(crate) fn bind_typeahead_when(
    active: impl Fn() -> bool + 'static,
    when: impl Fn() -> When + 'static,
    typed: Rc<dyn Fn(char)>,
) {
    let active = Rc::new(active);
    let when = computed(when);
    let typing = signal(false);
    let pause = stored(None::<Spawned<()>>);
    {
        let active = active.clone();
        effect(move || {
            active();
            untracked(|| {
                if let Some(task) = pause.replace(None) {
                    task.cancel();
                }
                typing.set(false);
            });
        });
    }
    let took: Rc<dyn Fn(char)> = Rc::new(move |c| {
        typed(c);
        if !typing.get_untracked() {
            typing.set(true);
        }
        let task = set_timeout(TYPEAHEAD_RESET, move || {
            pause.replace(None);
            typing.set(false);
        });
        if let Some(task) = pause.replace(Some(task)) {
            task.cancel();
        }
    });
    let active = computed(move || active());
    {
        let took = took.clone();
        effect(move || {
            if !active.get() {
                return;
            }
            let took = took.clone();
            on_key_char(
                KeyOptions {
                    when: when.get(),
                    repeat: false,
                    ..Default::default()
                },
                move |text| {
                    for c in text.chars() {
                        took(c);
                    }
                },
            );
        });
    }
    effect(move || {
        if !active.get() || !typing.get() {
            return;
        }
        let took = took.clone();
        on_key_with(
            "space",
            KeyOptions {
                when: when.get(),
                repeat: false,
                // Over the focused control's press (a trigger's, an
                // item's) and over the Space the components bind
                // themselves (choosing, opening a submenu), however newly
                // they bound it.
                for_focus: true,
                over_focused: OverFocused::Always,
                ..Default::default()
            },
            move |_| took(' '),
        );
    });
}

/// Binds Tab and Shift+Tab while the list is `open`, wherever the focus
/// is (the trigger, an input, a search field): `close` closes the list
/// without taking the focus back, and the key goes on, so the focus moves
/// to the next or previous control as Tab moves it (ARIA's combobox). The
/// list would cover where the focus went. A key, not the focus leaving:
/// on macOS the popup is a window of its own, and a press on it takes the
/// key window from the trigger's before the press chooses.
pub(crate) fn bind_tab_out(open: impl Fn() -> bool + 'static, close: Rc<dyn Fn()>) {
    effect(move || {
        if !open() {
            return;
        }
        for key in ["tab", "shift+tab"] {
            let close = close.clone();
            on_key_with(
                key,
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: true,
                    ..Default::default()
                },
                move |_| close(),
            );
        }
    });
}

/// The parts and placement the list takes from its component's props.
#[derive(Clone, Copy)]
pub(crate) struct Parts {
    /// Where the popup goes and its parts.
    pub(crate) frame: DropdownFrame,
    pub(crate) list_class: Prop<Option<SharedString>>,
    pub(crate) list_style: Prop<Style>,
    pub(crate) item_class: Prop<Option<SharedString>>,
    pub(crate) item_style: Prop<TextPartStyle>,
    pub(crate) group_class: Prop<Option<SharedString>>,
    pub(crate) group_style: Prop<Style>,
    /// The app's content above the search field and the rows (`header`).
    pub(crate) header: Prop<Option<Slot>>,
    /// The search field above the rows, while the list is searchable
    /// (`Select`'s); none when the component's own field searches
    /// (`Combobox`'s input).
    pub(crate) search: Option<SearchField>,
    pub(crate) render_item: Prop<Option<Renderer<SelectEntry>>>,
    pub(crate) render_group: Prop<Option<Renderer<SelectGroup>>>,
    pub(crate) empty: Prop<Option<Slot>>,
    /// A search is under way: `empty` waits and the listbox is busy for
    /// screen readers (`Combobox`'s `loading`).
    pub(crate) loading: Prop<bool>,
    /// The content below the rows, in a part of its own (`Combobox`'s
    /// `footer`); none for `Select`.
    pub(crate) footer: Option<Footer>,
    /// Desktops: the list opens with its selected item over the trigger
    /// (`Select`'s on macOS, as the system's pop-up buttons and shadcn/ui's
    /// item-aligned select), else on a side of it (`Select`'s elsewhere,
    /// `Combobox`'s). The view the size of that row it lays over.
    pub(crate) cover: Option<popup::Cover>,
}

/// The search field's parts.
#[derive(Clone, Copy)]
pub(crate) struct SearchField {
    pub(crate) class: Prop<Option<SharedString>>,
    pub(crate) style: Prop<InputPartStyle>,
    pub(crate) placeholder: Prop<Option<SharedString>>,
    /// What screen readers call it.
    pub(crate) accessibility_label: Prop<Option<SharedString>>,
    /// The id UI tests find it by.
    pub(crate) test_id: Prop<Option<SharedString>>,
}

/// The part below the rows and what it holds.
#[derive(Clone, Copy)]
pub(crate) struct Footer {
    pub(crate) content: Prop<Option<Slot>>,
    pub(crate) class: Prop<Option<SharedString>>,
    pub(crate) style: Prop<Style>,
}

/// What the list asks of its component.
#[derive(Clone)]
pub(crate) struct Hooks {
    /// Whether it is open (tracked).
    pub(crate) open: Rc<dyn Fn() -> bool>,
    /// Whether the item of this value is selected now (tracked): the
    /// select's value, or one of the combobox's.
    pub(crate) selected: Rc<dyn Fn(&SharedString) -> bool>,
    /// Choose item `0` (an enabled one: the list checks).
    pub(crate) choose: Rc<dyn Fn(usize)>,
    /// The user typed this in the search field (`onQueryChange`).
    pub(crate) query_changed: Rc<dyn Fn(&str)>,
    /// The user tried to close it, for this reason.
    pub(crate) dismiss: Rc<dyn Fn(OpenChangeReason)>,
    /// It is all there (`true`) or all gone (`false`).
    pub(crate) shown: Rc<dyn Fn(bool)>,
    /// The desktops: it closed and starts to go; where the keyboard focus
    /// goes from the popup it is given ([`Presence::back`]).
    pub(crate) back: Rc<dyn Fn(ElementRef)>,
    /// As a popup: the popup was placed (`Overlay::on_position`).
    pub(crate) position: Rc<dyn Fn(&OverlayPosition)>,
}

/// The list while it is open, in its component's dropdown
/// ([`popup::dropdown`]).
pub(crate) fn present(
    lb: Listbox,
    anchor: ElementRef,
    width: Signal<Option<Points>>,
    parts: Parts,
    hooks: Hooks,
) -> AnyElement {
    let frame = parts.frame;
    let presence = Presence {
        open: hooks.open.clone(),
        dismiss: hooks.dismiss.clone(),
        shown: {
            let shown = hooks.shown.clone();
            Rc::new(move |there| {
                if there {
                    lb.arrived();
                } else {
                    lb.gone();
                }
                shown(there);
            })
        },
        back: hooks.back.clone(),
        position: Some(hooks.position.clone()),
    };
    popup::dropdown(
        anchor,
        width,
        parts.cover,
        frame,
        presence,
        Rc::new(move |sheet| content(lb, width, sheet, parts, hooks.clone())),
    )
}

/// What the popup or sheet holds: the app's header, the search field, the
/// rows, the `empty` slot while no item shows, and the footer. `width` is
/// the trigger's.
fn content(
    lb: Listbox,
    width: Signal<Option<Points>>,
    sheet: bool,
    parts: Parts,
    hooks: Hooks,
) -> Vec<AnyElement> {
    let query_changed = hooks.query_changed.clone();
    let field = parts.search;
    let search = when(
        move || field.is_some() && lb.searchable.get(),
        move || {
            let query_changed = query_changed.clone();
            let field = field.expect("a search field");
            input()
                .value(move || lb.query())
                .accessibility_active_descendant(move || lb.active_row())
                .accessibility_controls(Some(lb.listbox))
                .placeholder(move || {
                    field
                        .placeholder
                        .get()
                        .map(|p| p.to_string())
                        .unwrap_or_default()
                })
                .optional_label(field.accessibility_label)
                .when_some(field.test_id.get_untracked(), |f, id| f.test_id(&id))
                // The desktops type into it at once; a touch screen's
                // keyboard comes when the user asks.
                .auto_focus(!sheet)
                // A filter matches what is typed, as in a combobox.
                .auto_correct(false)
                .app_class(field.class)
                .inline_style(move || field.style.get())
                .on_change(move |text: &str| {
                    lb.edited(text);
                    query_changed(text);
                })
        },
    );
    let rows = {
        let hooks = hooks.clone();
        list(
            move || lb.shown.with(|s| s.rows.len()),
            move |at| row(lb, parts, hooks.clone(), at),
        )
        .keys(move || lb.shown.with(|s| s.keys.clone()))
        .viewport(ListViewport::Parent)
        .viewability(Viewability {
            item_visible_threshold: Some(IN_VIEW),
            ..Viewability::default()
        })
        .on_viewable_items_change(move |v: &ViewableItems| lb.viewable(v))
        .element_ref(&lb.list)
    };
    // A terminal's rows are whole titles, a blank Cell and their mark, one
    // row each:
    // the list is as wide as the widest (its rows are made as they come
    // into view, so they tell no width), and the popup with it.
    let widest = move || {
        lb.items.with(|items| {
            items
                .iter()
                .map(|i| measure_text("", &format!("{} {MENU_CHECK}", i.title)))
                .fold(Points::ZERO, Points::max)
        })
    };
    let list = scroll()
        .role(AccessibilityRole::Listbox)
        .element_ref(&lb.listbox)
        .accessibility_state(move || AccessibilityState {
            busy: parts.loading.get(),
            ..AccessibilityState::default()
        })
        .flex_shrink(1.0)
        .min_h(px(0.0))
        // An option acts on the first tap while the software keyboard is
        // up (a combobox's own field, or an input outside): it does not
        // only dismiss the keyboard.
        .keyboard_taps(KeyboardTaps::Handled)
        .when(is_terminal(), |v| v.min_w(move || Length::from(widest())))
        .app_class(parts.list_class)
        .inline_style(parts.list_style)
        .child(rows);
    // A popup fits its items, not what else it holds: what `empty` and the
    // footer say often follows the query (`Create "…"`), and the popup would
    // change its width under the user's typing; a header's title longer
    // than every row would widen it past its trigger's side of the window.
    // They are as wide as the popup's inside, which a margin as wide takes
    // back from what they ask of it.
    let fitted = !is_terminal() && !sheet;
    let inside = signal(None::<Points>);
    let given = move || inside.get().or(width.get()).unwrap_or_default();
    // While a search is under way no item showing is no answer yet, not
    // no match.
    let empty = when(
        move || lb.shown.with(|s| s.rows.is_empty()) && !parts.loading.get(),
        move || {
            parts.empty.place(move |e| match fitted {
                true => e
                    .w(move || Length::from(given()))
                    .me(move || Length::from(-given())),
                false => e,
            })
        },
    );
    // A terminal draws a rule under the field, as `Command` does: its
    // border is no Cell there, and the query would run into the first row.
    let rule = when(
        move || field.is_some() && lb.searchable.get() && crate::terminal::is_terminal(),
        crate::terminal::rule_line,
    );
    let sizer = fitted.then(|| sizer(lb, width, inside, parts));
    let mut content = vec![
        parts.header.place(move |h| match fitted {
            true => h
                .w(move || Length::from(given()))
                .me(move || Length::from(-given())),
            false => h,
        }),
        search.into_element(),
        rule.into_element(),
        list.into_element(),
        empty.into_element(),
    ];
    content.extend(sizer);
    if let Some(footer) = parts.footer {
        let part = when(
            move || footer.content.with(Option::is_some),
            move || {
                view()
                    .app_class(footer.class)
                    .inline_style(footer.style)
                    .child(footer.content.place(|c| c))
            },
        );
        content.push(match fitted {
            true => view()
                .w(move || Length::from(given()))
                .me(move || Length::from(-given()))
                .child(part)
                .into_element(),
            false => part.into_element(),
        });
    }
    content
}

/// What `renderItem` draws of `entry`, under a key of its own for `place`.
/// In the row's content box: it fills the row and shrinks to it, so the
/// app's `min-w-0` / `flex-1` / a clamped text hold.
fn drawn_item(parts: Parts, place: &'static str, entry: Memo<Option<SelectEntry>>) -> AnyElement {
    dynamic(move || {
        let render = parts.render_item.get()?;
        let entry = entry.get()?;
        Some(
            render
                .render(format!("{place}:{}", entry.index), entry)
                .flex_auto(),
        )
    })
}

/// What `renderGroup` draws of a section's title and its first item, under
/// a key of its own for `place`. In the header's box, as a child of its
/// own: it fills and shrinks to the header (a view's default is
/// `shrink-0`).
fn drawn_group(
    parts: Parts,
    place: &'static str,
    group: Memo<Option<(SharedString, usize)>>,
) -> AnyElement {
    dynamic(move || {
        let render = parts.render_group.get()?;
        let (title, first) = group.get()?;
        Some(
            render
                .render(format!("{place}:{first}"), SelectGroup { title })
                .flex_auto(),
        )
    })
}

/// How many of the longest titles [`widest`] measures.
const MEASURED: usize = 8;

/// Which of `titles` is the widest: the longest few by columns (a CJK
/// character is two), measured. A list of thousands shapes no more text
/// than that.
fn widest<'a>(titles: impl Iterator<Item = (usize, &'a str)>) -> Option<usize> {
    let mut longest = BinaryHeap::with_capacity(MEASURED + 1);
    for (at, title) in titles {
        longest.push(Reverse((title.width(), Reverse(at), title)));
        if longest.len() > MEASURED {
            longest.pop();
        }
    }
    longest
        .into_iter()
        .map(|Reverse((_, Reverse(at), title))| (measure_text("", title), Reverse(at)))
        .max_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.1.cmp(&b.1)))
        .map(|(_, Reverse(at))| at)
}

/// What gives a popup its width: its rows are made as they come into view,
/// so they tell none. Rows of no height, unseen and unheard, drawn as the
/// item with the widest title and the header with the widest are. Of all
/// the items rather than the ones the query leaves: the list keeps its
/// width while the user types, as it does while they scroll.
///
/// It is at least as wide as the trigger (`width`) too. The popup has that
/// as its minimum already, unless the app's style sets another (`min-w-32`,
/// meant as one more floor): then this makes up for it, inside the popup's
/// padding and border. `inside` is told how wide the popup's inside is.
fn sizer(
    lb: Listbox,
    width: Signal<Option<Points>>,
    inside: Signal<Option<Points>>,
    parts: Parts,
) -> AnyElement {
    let floor = signal(Points::ZERO);
    let entry = computed(move || {
        lb.items.with(|items| {
            let at = widest(items.iter().map(|i| &*i.title).enumerate())?;
            Some(SelectEntry::of(&items[at], at))
        })
    });
    let group = computed(move || {
        lb.items.with(|items| {
            let at = widest(items.iter().enumerate().filter_map(|(at, item)| {
                let title = item.group.as_ref()?;
                let first = at == 0 || items[at - 1].group.as_ref() != Some(title);
                first.then_some((at, &**title))
            }))?;
            Some((items[at].group.clone()?, at))
        })
    });
    let custom_item = computed(move || parts.render_item.with(Option::is_some));
    let custom_group = computed(move || parts.render_group.with(Option::is_some));
    let grouped = computed(move || group.with(Option::is_some));
    view()
        .flex_col()
        .h(px(0.0))
        .overflow_hidden()
        .pointer_events(PointerEvents::None)
        .accessible(false)
        .accessibility_elements_hidden(true)
        .self_stretch()
        .on_layout(move |frame: &Bounds<Points>| {
            inside.set(Some(frame.size.width));
            let sides = frame.origin.x * 2.0;
            let trigger = width.get_untracked().unwrap_or_default();
            if frame.size.width + sides + px(0.5) < trigger {
                floor.set(trigger - sides);
            }
        })
        .child(view().w(move || Length::from(floor.get())))
        .child(
            view()
                .flex_shrink(0.0)
                .focusable(false)
                .app_class(parts.item_class)
                .inline_style(move || parts.item_style.get())
                .child(dynamic(move || match custom_item.get() {
                    true => drawn_item(parts, "sizer", entry),
                    false => text(move || {
                        entry.with(|e| e.as_ref().map(|e| e.title.clone()).unwrap_or_default())
                    })
                    .into_element(),
                })),
        )
        .child(when(
            move || grouped.get(),
            move || {
                view()
                    .flex_shrink(0.0)
                    .focusable(false)
                    .app_class(parts.group_class)
                    .inline_style(parts.group_style)
                    .child(dynamic(move || match custom_group.get() {
                        true => drawn_group(parts, "sizer", group),
                        false => text(move || {
                            group.with(|g| g.as_ref().map(|g| g.0.clone()).unwrap_or_default())
                        })
                        .into_element(),
                    }))
            },
        ))
        .into_element()
}

/// The row the list shows at `at`: a section's header or an item.
fn row(lb: Listbox, parts: Parts, hooks: Hooks, at: Position) -> AnyElement {
    let entry = computed(move || lb.shown.with(|s| s.rows.get(at.index()).cloned()));
    let header = computed(move || matches!(entry.get(), Some(Row::Header { .. })));
    dynamic(move || {
        if header.get() {
            header_row(entry, parts)
        } else {
            item_row(lb, entry, parts, hooks.clone())
        }
    })
}

/// A section's header: the app's `renderGroup`, else its title.
fn header_row(entry: Memo<Option<Row>>, parts: Parts) -> AnyElement {
    let group = computed(move || match entry.get() {
        Some(Row::Header { title, first }) => Some((title, first)),
        _ => None,
    });
    // A terminal's header is its title, one row (`crate::terminal`).
    let terminal = is_terminal();
    let custom = computed(move || !terminal && parts.render_group.with(Option::is_some));
    view()
        .role(AccessibilityRole::Header)
        .focusable(false)
        .when(!terminal, |v| {
            v.app_class(parts.group_class)
                .inline_style(parts.group_style)
        })
        .child(dynamic(move || {
            if custom.get() {
                return drawn_group(parts, "group", group);
            }
            // A terminal's header reads apart from the rows under it:
            // bold, in the muted foreground.
            text(move || group.get().map(|(title, _)| title).unwrap_or_default())
                .when(terminal, |t| {
                    t.font_weight(FontWeight::BOLD)
                        .text_color(|| crate::theme::theme().muted_foreground)
                })
                .into_element()
        }))
        .into_element()
}

/// An item's row: the app's `renderItem`, else its title.
fn item_row(lb: Listbox, entry: Memo<Option<Row>>, parts: Parts, hooks: Hooks) -> AnyElement {
    let index = computed(move || match entry.get() {
        Some(Row::Item(i)) => Some(i),
        _ => None,
    });
    let item = computed(move || {
        index
            .get()
            .and_then(|i| lb.items.with(|items| items.get(i).cloned()))
    });
    // What `renderItem` draws: the item, never its state, so a move of the
    // highlight or a choice draws nothing again.
    let entry = computed(move || {
        let i = index.get()?;
        item.with(|it| it.as_ref().map(|it| SelectEntry::of(it, i)))
    });
    let disabled = computed(move || item.with(|i| i.as_ref().is_some_and(|i| i.disabled)));
    let highlighted = computed(move || index.get().is_some_and(|i| lb.is_highlighted(i)));
    let is_selected = hooks.selected.clone();
    let selected =
        computed(move || item.with(|i| i.as_ref().is_some_and(|i| is_selected(&i.value))));
    let me = element_ref();
    lb.active_row
        .follow(me, move || index.get().filter(|_| highlighted.get()));
    // A key moved the highlight here: the screen reader's focus follows.
    effect(move || {
        let Some(i) = index.get() else { return };
        if lb.a11y.get() == Some(i) {
            untracked(|| {
                me.set_accessibility_focus();
                lb.a11y.set(None);
            });
        }
    });
    let desktop = is_desktop();
    let downed = stored(false);
    let choose = move |hooks: &Hooks| {
        if !(hooks.open)() {
            return;
        }
        if let Some(i) = index.get_untracked()
            && !disabled.get_untracked()
        {
            (hooks.choose)(i);
        }
    };
    let (down, tap) = (hooks.clone(), hooks);
    // A terminal's row is the item's title after the chosen mark, one
    // full-width row the terminal marks while highlighted
    // (`crate::terminal`): neither the app's drawing nor its row style.
    let terminal = is_terminal();
    let custom = computed(move || !terminal && parts.render_item.with(Option::is_some));
    view()
        .role(AccessibilityRole::Option)
        .focusable(false)
        .disabled(disabled)
        .label(move || item.with(|i| i.as_ref().map(|i| i.title.clone()).unwrap_or_default()))
        .accessibility_state(move || AccessibilityState {
            selected: selected.get(),
            disabled: disabled.get(),
            ..AccessibilityState::default()
        })
        .project_focused(highlighted)
        .when(!terminal, |v| {
            v.app_class(parts.item_class)
                .inline_style(move || parts.item_style.get())
        })
        .element_ref(&me)
        // The pointer highlights a row, as long as no button is down.
        .on_mouse_move(move |e: &MouseEvent| {
            if e.pressed_button.is_none()
                && let Some(i) = index.get_untracked()
            {
                lb.hovered(i, e.page_position);
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            if let Some(i) = index.get_untracked() {
                lb.left(i);
            }
        })
        // The desktops choose as the button goes down, so a search field
        // keeps the keyboard focus; the press that ends it chooses nothing
        // more (a screen reader's activation is a press alone).
        .on(EventKind::PressDown, move |_: &EventPayload| {
            if desktop {
                downed.replace(true);
                choose(&down);
            }
        })
        .on_press(move || {
            if !downed.replace(false) {
                choose(&tap);
            }
        })
        .child(dynamic(move || {
            if custom.get() {
                return drawn_item(parts, "item", entry);
            }
            let title = text(move || {
                item.with(|i| i.as_ref().map(|i| i.title.clone()).unwrap_or_default())
            });
            match terminal {
                // The title from the row's start, the terminal's check at
                // its end on the chosen rows, as a menu's checked items:
                // the highlight is elsewhere once a key moves it. The mark
                // is a Cell of its own after a blank one, blank itself on
                // the other rows, so every title starts in one column.
                true => view()
                    .flex_row()
                    .flex_grow(1.0)
                    .child(title)
                    .child(
                        text(move || {
                            let mark = if selected.get() {
                                MENU_CHECK
                            } else {
                                MENU_UNCHECKED
                            };
                            SharedString::from(format!(" {mark}"))
                        })
                        .ml(auto()),
                    )
                    .into_element(),
                false => title.into_element(),
            }
        }))
        // The selected row as the popup opens: a view over it, which the
        // popup lays over the trigger.
        .when_some(parts.cover, |row, cover| {
            row.child(when(
                move || selected.get() && cover.on.get(),
                move || {
                    view()
                        .absolute()
                        .inset_0()
                        .focusable(false)
                        .pointer_events(PointerEvents::None)
                        .element_ref(&cover.view)
                        .on_layout(move |_: &Bounds<Points>| cover.shown.set(true))
                },
            ))
        })
        .into_element()
}

/// The accessibility value of a trigger: the titles of the selected items
/// (`values`, in their order; the select's one), joined by `, `; none
/// while no item is.
pub(crate) fn selected_titles(
    items: &[SelectItem],
    values: &[SharedString],
) -> Option<AccessibilityValue> {
    let titles: Vec<&str> = match values {
        [] => return None,
        [single] => items
            .iter()
            .find(|i| i.value == *single)
            .map(|i| vec![i.title.as_str()])
            .unwrap_or_default(),
        many => {
            let mut by_value =
                rustc_hash::FxHashMap::with_capacity_and_hasher(items.len(), Default::default());
            for item in items {
                by_value
                    .entry(item.value.as_str())
                    .or_insert(item.title.as_str());
            }
            many.iter()
                .filter_map(|v| by_value.get(v.as_str()).copied())
                .collect()
        }
    };
    if titles.is_empty() {
        return None;
    }
    Some(AccessibilityValue {
        text: Some(titles.join(", ").into()),
        ..AccessibilityValue::default()
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_core::time::Instant;

    use super::{Index, Move, Row, Shown, Typeahead, matching, selected_titles};
    use crate::select::SelectItem;

    fn item(value: &'static str, title: &'static str) -> SelectItem {
        SelectItem::new(value, title)
    }

    /// Fruits in two sections and vegetables with none, one disabled.
    fn items() -> Vec<SelectItem> {
        vec![
            item("apple", "Apple").group("Fruits"),
            item("banana", "Banana").group("Fruits").disabled(true),
            item("blueberry", "Blueberry").group("Fruits"),
            item("carrot", "Carrot").group("Vegetables"),
            item("celery", "Celery").group("Vegetables"),
            item("rice", "Rice"),
        ]
    }

    fn rows(items: &[SelectItem], query: &str) -> Vec<Row> {
        Shown::of(items, query).rows
    }

    fn header(title: &'static str, first: usize) -> Row {
        Row::Header {
            title: title.into(),
            first,
        }
    }

    #[test]
    fn sections_are_adjacent_items_of_a_group() {
        let items = items();
        assert_eq!(
            rows(&items, ""),
            [
                header("Fruits", 0),
                Row::Item(0),
                Row::Item(1),
                Row::Item(2),
                header("Vegetables", 3),
                Row::Item(3),
                Row::Item(4),
                Row::Item(5),
            ]
        );
        // The same group again after another is a section of its own.
        let split = vec![
            item("a", "A").group("G"),
            item("b", "B").group("H"),
            item("c", "C").group("G"),
        ];
        assert_eq!(
            rows(&split, ""),
            [
                header("G", 0),
                Row::Item(0),
                header("H", 1),
                Row::Item(1),
                header("G", 2),
                Row::Item(2),
            ]
        );
    }

    #[test]
    fn a_query_keeps_matching_items_in_order_and_drops_empty_sections() {
        let items = items();
        // Case-insensitive, anywhere in the title.
        assert_eq!(
            rows(&items, "ER"),
            [
                header("Fruits", 0),
                Row::Item(2),
                header("Vegetables", 3),
                Row::Item(4),
            ]
        );
        assert_eq!(rows(&items, "rice"), [Row::Item(5)]);
        assert!(rows(&items, "zucchini").is_empty());
    }

    #[test]
    fn a_query_matches_keywords_as_well_as_titles_and_never_spans_them() {
        let items = vec![
            item("apple", "Apple")
                .group("Fruits")
                .keywords(["orchard", "Honeycrisp"]),
            item("carrot", "Carrot")
                .group("Vegetables")
                .keywords(["root", "orange"]),
            item("rice", "Rice").keywords(["grain"]),
        ];
        // Case-insensitive match against keywords; empty sections go.
        assert_eq!(
            rows(&items, "ROOT"),
            [header("Vegetables", 1), Row::Item(1)]
        );
        assert_eq!(rows(&items, "honey"), [header("Fruits", 0), Row::Item(0)]);
        // Matches across both title ("Carrot") and keywords ("orchard") keep
        // item order.
        assert_eq!(
            rows(&items, "ar"),
            [
                header("Fruits", 0),
                Row::Item(0),
                header("Vegetables", 1),
                Row::Item(1),
            ]
        );
        // A query never spans a title and a keyword, or two keywords.
        assert!(rows(&items, "carrot root").is_empty());
        assert!(rows(&items, "root orange").is_empty());
        // Narrowing stays exact when matching keywords.
        let index = Index::new(&items);
        let first = matching(&index, "r", None);
        assert_eq!(
            matching(&index, "root", Some(&first)),
            matching(&index, "root", None)
        );
        assert_eq!(matching(&index, "root", Some(&first)), [1]);
    }

    #[test]
    fn typeahead_starts_on_the_title_and_ignores_keywords() {
        let items = vec![
            item("apple", "Apple").keywords(["orchard"]),
            item("carrot", "Carrot").keywords(["root", "orange"]),
        ];
        let (shown, index) = (Shown::of(&items, ""), Index::new(&items));
        assert_eq!(shown.find_typed(&index.folded, None, "c"), Some(1));
        assert_eq!(shown.find_typed(&index.folded, None, "ro"), None);
        assert_eq!(shown.find_typed(&index.folded, None, "or"), None);
    }

    #[test]
    fn moves_skip_disabled_items_and_wrap_around() {
        let items = items();
        let shown = Shown::of(&items, "");
        let go = |from, by| shown.step(from, by);
        assert_eq!(go(None, Move::Next), Some(0));
        assert_eq!(go(None, Move::Previous), Some(5));
        // Banana is disabled.
        assert_eq!(go(Some(0), Move::Next), Some(2));
        assert_eq!(go(Some(2), Move::Previous), Some(0));
        // Around the ends.
        assert_eq!(go(Some(5), Move::Next), Some(0));
        assert_eq!(go(Some(0), Move::Previous), Some(5));
        assert_eq!(go(Some(3), Move::First), Some(0));
        assert_eq!(go(Some(0), Move::Last), Some(5));
        // From a disabled item: on from its place.
        assert_eq!(go(Some(1), Move::Next), Some(2));
        assert_eq!(go(Some(1), Move::Previous), Some(0));
        // Nothing enabled: nowhere.
        let off = vec![item("x", "X").disabled(true)];
        assert_eq!(Shown::of(&off, "").step(None, Move::Next), None);
    }

    #[test]
    fn pages_move_by_enabled_items_and_stop_at_the_ends() {
        let items = items();
        let shown = Shown::of(&items, "");
        let go = |from, by| shown.step(from, by);
        // Enabled: 0, 2, 3, 4, 5.
        assert_eq!(go(Some(0), Move::PageDown(2)), Some(3));
        assert_eq!(go(Some(3), Move::PageDown(10)), Some(5));
        assert_eq!(go(Some(5), Move::PageUp(3)), Some(2));
        assert_eq!(go(Some(2), Move::PageUp(10)), Some(0));
        assert_eq!(go(None, Move::PageDown(3)), Some(0));
        assert_eq!(go(None, Move::PageUp(3)), Some(5));
        // From the disabled banana: as from its place.
        assert_eq!(go(Some(1), Move::PageDown(1)), Some(2));
        assert_eq!(go(Some(1), Move::PageUp(1)), Some(0));
    }

    #[test]
    fn a_page_up_from_a_disabled_last_item_counts_from_its_place() {
        let items = vec![
            item("a", "A"),
            item("b", "B"),
            item("c", "C"),
            item("d", "D").disabled(true),
        ];
        let shown = Shown::of(&items, "");
        let go = |from, by| shown.step(from, by);
        // Enabled: 0, 1, 2. The disabled item stands after all of them, so
        // a page of one is what Previous is: the item before its place.
        assert_eq!(go(Some(3), Move::Previous), Some(2));
        assert_eq!(go(Some(3), Move::PageUp(1)), Some(2));
        assert_eq!(go(Some(3), Move::PageUp(2)), Some(1));
        assert_eq!(go(Some(3), Move::PageUp(10)), Some(0));
    }

    #[test]
    fn a_page_down_from_before_the_first_enabled_item_counts_from_its_place() {
        // A disabled first item: the first enabled one is one move on, as
        // Next goes to it.
        let items = vec![
            item("a", "A").disabled(true),
            item("b", "B"),
            item("c", "C"),
            item("d", "D"),
        ];
        let shown = Shown::of(&items, "");
        assert_eq!(shown.step(Some(0), Move::Next), Some(1));
        assert_eq!(shown.step(Some(0), Move::PageDown(1)), Some(1));
        assert_eq!(shown.step(Some(0), Move::PageDown(2)), Some(2));
    }

    #[test]
    fn typeahead_finds_the_next_title_starting_with_what_was_typed() {
        let items = items();
        let (shown, index) = (Shown::of(&items, ""), Index::new(&items));
        let find = |from, typed| shown.find_typed(&index.folded, from, typed);
        // `c` from nothing: Carrot; again: Celery; again: around.
        assert_eq!(find(None, "c"), Some(3));
        assert_eq!(find(Some(3), "c"), Some(4));
        assert_eq!(find(Some(4), "cc"), Some(3));
        // A longer prefix keeps the item while it matches.
        assert_eq!(find(Some(3), "ce"), Some(4));
        assert_eq!(find(Some(4), "cel"), Some(4));
        // Disabled items are skipped (Banana), case is ignored.
        assert_eq!(find(Some(0), "b"), Some(2));
        assert_eq!(find(None, "r"), Some(5));
        assert_eq!(find(None, "z"), None);
    }

    #[test]
    fn typeahead_starts_again_after_a_pause() {
        let start = Instant::now();
        let mut t = Typeahead::default();
        assert_eq!(t.push('C', start), "c");
        assert_eq!(t.push('e', start + Duration::from_millis(500)), "ce");
        assert_eq!(t.push('l', start + Duration::from_millis(2000)), "l");
        t.clear();
        assert_eq!(t.push('x', start + Duration::from_millis(2100)), "x");
    }

    #[test]
    fn a_space_goes_on_what_is_typed_but_starts_nothing() {
        let start = Instant::now();
        let mut t = Typeahead::default();
        assert_eq!(t.push(' ', start), "");
        assert_eq!(t.push('N', start), "n");
        assert_eq!(t.push(' ', start + Duration::from_millis(300)), "n ");
        assert_eq!(t.push('z', start + Duration::from_millis(600)), "n z");
        // After a pause, a space is no start of a new string.
        assert_eq!(t.push(' ', start + Duration::from_millis(2000)), "");
        assert_eq!(t.push('y', start + Duration::from_millis(2100)), "y");
    }

    #[test]
    fn the_highlight_follows_its_value_else_goes_to_the_first_enabled_item() {
        let items = items();
        let shown = Shown::of(&items, "");
        assert_eq!(shown.follow(&items, "celery"), Some(4));
        // Gone, or disabled: the first enabled item.
        assert_eq!(shown.follow(&items, "kiwi"), Some(0));
        assert_eq!(shown.follow(&items, "banana"), Some(0));
        // Items replaced: Celery moved.
        let moved = vec![item("celery", "Celery"), item("kiwi", "Kiwi")];
        assert_eq!(Shown::of(&moved, "").follow(&moved, "celery"), Some(0));
        // Filtered out: the first enabled match.
        let filtered = Shown::of(&items, "b");
        assert_eq!(filtered.follow(&items, "apple"), Some(2));
    }

    #[test]
    fn a_longer_query_searches_only_the_matches_of_the_one_it_holds() {
        let items = (0..300)
            .map(|i| SelectItem::new(format!("v{i}"), format!("Item {i}")))
            .collect::<Vec<_>>();
        let index = Index::new(&items);
        let mut last = matching(&index, "1", None);
        for query in ["12", "item 12", "item 120"] {
            let narrowed = matching(&index, query, Some(&last));
            assert_eq!(narrowed, matching(&index, query, None), "{query}");
            last = narrowed;
        }
        assert_eq!(last, [120]);
    }

    #[test]
    fn rows_know_their_items_and_keys() {
        let items = items();
        let shown = Shown::of(&items, "");
        assert_eq!(shown.row_of(0), Some(1));
        assert_eq!(shown.row_of(3), Some(5));
        assert_eq!(Shown::of(&items, "c").row_of(0), None);
        // A header's key stays as the query hides its section's first item;
        // an item's is its value's.
        let all = &shown.keys;
        let some = &Shown::of(&items, "blue").keys;
        assert_eq!(some, &[all[0], all[3]]);
        assert_eq!(all.len(), shown.rows.len());
    }

    #[test]
    fn search_matches_the_turkish_i_letters_as_case_pairs() {
        let items = vec![
            item("izmir", "İzmir"),
            item("isparta", "Isparta"),
            item("ilik", "ılık"),
            item("istanbul", "İstanbul"),
        ];
        let titles = |query: &str| {
            Shown::of(&items, query)
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::Item(i) => Some(items[*i].title.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let all = vec!["İzmir", "Isparta", "ılık", "İstanbul"];
        assert_eq!(titles("i"), all);
        assert_eq!(titles("ı"), all);
        assert_eq!(titles("is"), ["Isparta", "İstanbul"]);
        assert_eq!(titles("İs"), ["Isparta", "İstanbul"]);
        // Typeahead folds what is typed the same way.
        let mut t = Typeahead::default();
        assert_eq!(t.push('İ', Instant::now()), "i");
    }

    /// `cargo test --release -p nsh-base --lib bench_select_search --
    /// --ignored --nocapture`: a query typed a character at a time into a
    /// list of 10 000 items, against folding every title per keystroke as
    /// the list did before.
    #[test]
    #[ignore]
    fn bench_select_search() {
        use std::{hint::black_box, time::Instant};

        let items = (0..10_000)
            .map(|i| SelectItem::new(format!("v{i}"), format!("Item {i} of the list")))
            .collect::<Vec<_>>();
        let query = "item 12";
        let rounds = 50;
        let folding = Instant::now();
        for _ in 0..rounds {
            for end in 1..=query.len() {
                let q = query[..end].to_lowercase();
                let rows = items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.title.to_lowercase().contains(&q))
                    .map(|(i, _)| Row::Item(i))
                    .collect::<Vec<_>>();
                black_box(rows);
            }
        }
        let folding = folding.elapsed() / (rounds * query.len() as u32);
        let index = Index::new(&items);
        let narrowing = Instant::now();
        for _ in 0..rounds {
            let mut last: Option<Vec<u32>> = None;
            for end in 1..=query.len() {
                let matches = matching(&index, &query[..end], last.as_deref());
                black_box(Shown::new(&items, &index, &matches));
                last = Some(matches);
            }
        }
        let narrowing = narrowing.elapsed() / (rounds * query.len() as u32);
        println!(
            "select search, 10 000 items, per keystroke: folding every title {folding:?}, \
             indexed and narrowed {narrowing:?}"
        );
    }

    #[test]
    fn a_triggers_value_is_the_selected_titles_in_their_order() {
        let items = items();
        let text = |values: &[&'static str]| {
            let values = values.iter().map(|&v| v.into()).collect::<Vec<_>>();
            selected_titles(&items, &values).and_then(|v| v.text.map(|t| t.to_string()))
        };
        assert_eq!(text(&["carrot"]).as_deref(), Some("Carrot"));
        assert_eq!(text(&["rice", "apple"]).as_deref(), Some("Rice, Apple"));
        // Values no item has are left out; none at all is no value.
        assert_eq!(text(&["kiwi", "celery"]).as_deref(), Some("Celery"));
        assert_eq!(text(&[]), None);
        assert_eq!(text(&["kiwi"]), None);
        // Duplicate item values keep the first matching item's title.
        let mut dup = items;
        dup.push(item("apple", "Second Apple"));
        let values = ["rice", "apple"]
            .into_iter()
            .map(Into::into)
            .collect::<Vec<_>>();
        assert_eq!(
            selected_titles(&dup, &values).and_then(|v| v.text.map(|t| t.to_string())),
            Some("Rice, Apple".to_owned())
        );
    }

    /// `cargo test --release -p nsh-base --lib bench_selected_titles --
    /// --ignored --nocapture`: resolving selected item titles across 1 000 to
    /// 10 000 items for single- and multi-select.
    #[test]
    #[ignore]
    fn bench_selected_titles() {
        use std::{hint::black_box, time::Instant};

        for (n_items, n_selected) in [
            (1_000usize, 1usize),
            (1_000, 50),
            (1_000, 200),
            (5_000, 200),
            (10_000, 200),
        ] {
            let items: Vec<SelectItem> = (0..n_items)
                .map(|i| SelectItem::new(format!("val-{i:05}"), format!("Item {i:05}")))
                .collect();
            let step = (n_items / n_selected).max(1);
            let values: Vec<_> = (0..n_selected)
                .map(|k| format!("val-{:05}", (k * step) % n_items).into())
                .collect();

            for _ in 0..3 {
                black_box(selected_titles(&items, &values));
            }
            let mut times = Vec::new();
            for _ in 0..31 {
                let t0 = Instant::now();
                let out = selected_titles(&items, &values);
                times.push(t0.elapsed());
                black_box(out);
            }
            times.sort();
            let med = times[times.len() / 2];
            println!(
                "selected_titles ({n_items} items, {n_selected} selected): median {:.4}ms",
                med.as_secs_f64() * 1000.0,
            );
        }
    }
}
