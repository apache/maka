//! The gutter's line numbers ([`EditorLineNumbers`]): the editor's own, or
//! texts the app's function gives, asked only for the lines whose rows are
//! made, and the width that holds them.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt,
    rc::Rc,
};

use nsh_core::{
    element::{
        Arg, Callback, IntoProp, JsHost, JsIn, JsKind, JsOwned, JsValue, PropError, Reactive,
        TsTypes, measure_text,
    },
    geometry::{Points, px},
    prelude::*,
};

use super::controller::{Ed, text_width};

/// An `Editor`'s line numbers (`lineNumbers`): `true` the lines from 1,
/// `false` none, a function the text it gives each line.
///
/// The function takes the line as the editor counts it, from 0
/// (`onLineNumberPress`), and is called for the lines in and around the
/// view, the first and the last. Set another function for other texts; a
/// Rust one also runs again when a signal it read changes, so it only reads.
#[derive(Clone, Default)]
#[non_exhaustive]
pub enum EditorLineNumbers {
    /// None (`false`).
    None,
    /// The lines from 1 (`true`).
    #[default]
    Lines,
    /// The app's JS function.
    Js(Callback<u32, SharedString>),
    /// A Rust function ([`EditorLineNumbers::from_fn`]).
    Rust(Rc<dyn Fn(u32) -> SharedString>),
}

impl EditorLineNumbers {
    /// The text `f` gives each line, counted from 0 (Rust).
    pub fn from_fn<S: Into<SharedString>>(f: impl Fn(u32) -> S + 'static) -> Self {
        EditorLineNumbers::Rust(Rc::new(move |line| f(line).into()))
    }

    /// Whether the gutter has line numbers.
    pub(super) fn shown(&self) -> bool {
        !matches!(self, EditorLineNumbers::None)
    }

    /// Whether a function gives the texts.
    fn custom(&self) -> bool {
        matches!(self, EditorLineNumbers::Js(_) | EditorLineNumbers::Rust(_))
    }
}

impl From<bool> for EditorLineNumbers {
    fn from(shown: bool) -> Self {
        if shown {
            EditorLineNumbers::Lines
        } else {
            EditorLineNumbers::None
        }
    }
}

impl fmt::Debug for EditorLineNumbers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EditorLineNumbers::None => "None",
            EditorLineNumbers::Lines => "Lines",
            EditorLineNumbers::Js(_) => "Js",
            EditorLineNumbers::Rust(_) => "Rust",
        })
    }
}

/// The same Rust function; a JS function set again is asked again
/// (`TickFormat`).
impl PartialEq for EditorLineNumbers {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (EditorLineNumbers::None, EditorLineNumbers::None)
            | (EditorLineNumbers::Lines, EditorLineNumbers::Lines) => true,
            (EditorLineNumbers::Rust(a), EditorLineNumbers::Rust(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// TS: `boolean | ((line: number) => string)`.
impl JsValue for EditorLineNumbers {
    fn ts_type(_types: &mut TsTypes) -> String {
        "boolean | ((line: number) => string)".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.is_nullish() {
            return Ok(EditorLineNumbers::default());
        }
        if let Some(shown) = value.as_bool() {
            return Ok(shown.into());
        }
        match value.kind() {
            JsKind::Function => {
                <Callback<u32, SharedString> as Arg>::from_js(value).map(EditorLineNumbers::Js)
            }
            _ => Err(value.expected("a boolean or a function of a line")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(match self {
            EditorLineNumbers::None => JsOwned::new(host, host.new_bool(false)),
            EditorLineNumbers::Lines => JsOwned::new(host, host.new_bool(true)),
            // A function stays the app's: it is not handed back.
            EditorLineNumbers::Js(_) | EditorLineNumbers::Rust(_) => {
                JsOwned::new(host, host.undefined())
            }
        })
    }
}

/// How a handle of a `bool` is this prop (`.line_numbers(shown)`), as it
/// was while the prop was a `bool`.
#[doc(hidden)]
pub struct PropShown(());

macro_rules! shown_handles {
    ($($handle:ident),*) => {$(
        impl IntoProp<EditorLineNumbers, PropShown> for $handle<bool> {
            fn into_prop(self) -> Reactive<EditorLineNumbers> {
                Reactive::Bound(Rc::new(move || self.get().into()))
            }
        }
    )*};
}

shown_handles!(Signal, ReadSignal, Memo, Prop);

impl IntoProp<EditorLineNumbers, PropShown> for Reactive<bool> {
    fn into_prop(self) -> Reactive<EditorLineNumbers> {
        match self {
            Reactive::Static(shown) => Reactive::Static(shown.into()),
            Reactive::Bound(shown) => Reactive::Bound(Rc::new(move || shown().into())),
        }
    }
}

/// The texts of lines, by line.
type Texts = Rc<HashMap<u32, SharedString>>;

/// What the gutter shows for its lines.
#[derive(Clone, Copy)]
pub(super) struct LineNumbers {
    /// The texts the app's function gave; `None` for the editor's own.
    texts: Memo<Option<Texts>>,
    /// The width of the numbers (0: none).
    pub(super) width: Memo<Points>,
}

impl LineNumbers {
    pub(super) fn new(ed: &Ed) -> Self {
        let numbers = ed.props.line_numbers;
        // Counts the functions set: how wide one's texts are says nothing
        // of the next one's.
        let count = Cell::new(0_u32);
        let function = computed(move || {
            numbers.with(|_| ());
            count.set(count.get().wrapping_add(1));
            count.get()
        });
        let (texts, settled) = texts(ed, function);
        let ed = ed.clone();
        let ruler = RefCell::new(Ruler::default());
        let widest = RefCell::new(Widest::default());
        let width = computed(move || {
            ed.text_rev.get();
            if !numbers.with(EditorLineNumbers::shown) {
                return px(0.0);
            }
            let (function, settled) = (function.get(), settled.get());
            let st = ed.st.borrow();
            let mut ruler = ruler.borrow_mut();
            ruler.set_font(st.font.css());
            let lines = st.buffer.line_count().max(1);
            let two_digits = ruler.zero * 2.0;
            let width = texts.with(|texts| match texts {
                Some(texts) if !texts.is_empty() => {
                    let mut widest = widest.borrow_mut();
                    widest.of(texts, settled, function, lines, &mut ruler)
                }
                _ => ruler.zero * (lines.ilog10() + 1) as f32,
            });
            let width = width.max(two_digits);
            // Whole points: the text engines of AppKit, UIKit and Win32 round
            // a measured width up, so a number laid out in the exact width
            // of its digits is a fraction too wide and shows as "…".
            width.ceil()
        });
        Self { texts, width }
    }

    /// The text of the line numbered `number` (from 1; tracked). Empty
    /// while the app's JS function has not answered for it yet.
    pub(super) fn text(&self, number: usize) -> SharedString {
        self.texts.with(|texts| match texts {
            None => number.to_string().into(),
            Some(texts) => texts.get(&(number as u32 - 1)).cloned().unwrap_or_default(),
        })
    }
}

/// The width of the widest text of one function, which only grows while the
/// text has as many lines and they have the same texts: the lines asked are
/// those in and around the view, so a width following them would move the
/// text sideways as a wide one scrolls away, and with soft wrap each width
/// wraps other lines into the view, back and forth. Nor does it shrink for
/// the texts a JS function still owes: a new line at the end would narrow the
/// gutter for the batch before its text is there.
#[derive(Default)]
struct Widest {
    texts: Texts,
    /// Which function's they are.
    function: u32,
    lines: usize,
    css: String,
    zero: Points,
    width: Points,
}

impl Widest {
    /// The width that holds `texts`, which are all there once `settled`.
    fn of(
        &mut self,
        texts: &Texts,
        settled: bool,
        function: u32,
        lines: usize,
        ruler: &mut Ruler,
    ) -> Points {
        let same = |(line, text): (&u32, &SharedString)| {
            self.texts.get(line).is_none_or(|before| before == text)
        };
        let as_before = self.function == function && self.lines == lines && texts.iter().all(same);
        let font = self.css == ruler.css && self.zero == ruler.zero;
        let now = texts.values().map(|text| ruler.width(text));
        let now = now.fold(px(0.0), Points::max);
        self.width = if font && (as_before || !settled) {
            self.width.max(now)
        } else {
            now
        };
        self.css.clone_from(&ruler.css);
        self.zero = ruler.zero;
        if settled {
            self.function = function;
            self.lines = lines;
            self.texts = texts.clone();
        }
        self.width
    }
}

/// How wide texts are in the editor's font.
#[derive(Default)]
struct Ruler {
    css: String,
    /// The width of a digit.
    zero: Points,
    /// The font is monospaced: its texts are as wide as their characters
    /// are many, measured none.
    monospaced: bool,
    /// The texts measured, for the other fonts and characters.
    measured: HashMap<SharedString, Points>,
}

impl Ruler {
    /// The most texts `measured` holds.
    const MEASURED: usize = 4096;

    /// The texts are measured in `css` from now on. The digit is measured
    /// each time: a font registered late gives the same `css` other widths.
    fn set_font(&mut self, css: String) {
        let zero = text_width(&css, "0");
        if self.css == css && self.zero == zero {
            return;
        }
        self.zero = zero;
        let same = |text: &str| (text_width(&css, text) - self.zero).0.abs() < 0.05;
        self.monospaced = same("i") && same("W");
        self.measured.clear();
        self.css = css;
    }

    fn width(&mut self, text: &SharedString) -> Points {
        let plain = |c: char| c.is_ascii_graphic() || matches!(c, ' ' | '\u{a0}');
        if self.monospaced && text.chars().all(plain) {
            return self.zero * text.chars().count() as f32;
        }
        if let Some(&width) = self.measured.get(text) {
            return width;
        }
        if self.measured.len() >= Self::MEASURED {
            self.measured.clear();
        }
        let width = measure_text(&self.css, text);
        self.measured.insert(text.clone(), width);
        width
    }
}

/// The texts the app's function gives the lines [`asked_lines`] (`None`
/// without a function), and whether they are all there: at once for a Rust
/// function, in the next JS turn for a JS one. `function` counts the
/// functions set.
fn texts(ed: &Ed, function: Memo<u32>) -> (Memo<Option<Texts>>, Memo<bool>) {
    let numbers = ed.props.line_numbers;
    let lines = {
        let ed = ed.clone();
        computed(move || match numbers.with(EditorLineNumbers::custom) {
            true => asked_lines(&ed),
            false => Vec::new(),
        })
    };
    let answers = ask_js(numbers, function, lines);
    let texts = computed(move || match numbers.get() {
        EditorLineNumbers::None | EditorLineNumbers::Lines => None,
        EditorLineNumbers::Rust(f) => Some(lines.with(|lines| {
            let texts = lines.iter().map(|&line| (line, f(line)));
            Rc::new(texts.collect())
        })),
        EditorLineNumbers::Js(_) => Some(lines.with(|lines| Rc::new(answers.of(lines)))),
    });
    let settled = computed(move || {
        !numbers.with(|numbers| matches!(numbers, EditorLineNumbers::Js(_)))
            || lines.with(|lines| answers.all(function.get(), lines))
    });
    (texts, settled)
}

/// The lines a function is asked for (tracked): those of the rows made,
/// and the first and the last, which most often have the widest texts (the
/// highest number, the furthest from the caret), so the width holds from
/// the start.
fn asked_lines(ed: &Ed) -> Vec<u32> {
    ed.text_rev.get();
    let rows = ed.visible_rows();
    let st = ed.st.borrow();
    let last = st.buffer.line_count().saturating_sub(1);
    let mut lines: Vec<u32> = rows
        .map(|row| st.display.row(row))
        .filter(|row| row.first)
        .map(|row| row.line as u32)
        .chain([0, last as u32])
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// What the app's JS function answered for the lines wanted.
#[derive(Clone, Copy)]
struct Answers {
    texts: Stored<HashMap<u32, SharedString>>,
    /// The last function that answered (counted), and the lines it answered
    /// for: the other texts are the function's before.
    answered: Stored<(u32, HashSet<u32>)>,
    /// Set as new ones come.
    came: Signal<()>,
}

impl Answers {
    /// Those for `lines` (tracked).
    fn of(&self, lines: &[u32]) -> HashMap<u32, SharedString> {
        self.came.get();
        let text = |texts: &HashMap<u32, SharedString>, line: &u32| {
            texts.get(line).map(|text| (*line, text.clone()))
        };
        self.texts
            .with(|texts| lines.iter().filter_map(|line| text(texts, line)).collect())
    }

    /// Whether `function` answered for all of `lines` (tracked).
    fn all(&self, function: u32, lines: &[u32]) -> bool {
        self.came.get();
        self.answered.with(|(by, answered)| {
            *by == function && lines.iter().all(|line| answered.contains(line))
        })
    }
}

/// Asks the app's JS function about the lines it was not asked about yet,
/// all in the next JS turn: a scroll asks only the lines that came. What it
/// reads is not tracked (`Calendar`'s `disabledMatcher`): its answers stay
/// while it does, and another function is asked about all of them. A line
/// keeps the text it has until its answer comes, and loses it as it leaves.
fn ask_js(numbers: Prop<EditorLineNumbers>, function: Memo<u32>, lines: Memo<Vec<u32>>) -> Answers {
    let answers = Answers {
        texts: stored(HashMap::new()),
        answered: stored((0, HashSet::new())),
        came: signal_with((), SignalEquals::Never),
    };
    effect(move || {
        let EditorLineNumbers::Js(f) = numbers.get() else {
            answers.texts.with(HashMap::clear);
            return;
        };
        let function = function.get();
        // The lines wanted, which this function was asked about.
        let asked = stored(HashSet::<u32>::new());
        // Its answers come in even once other lines are wanted.
        let owner = Owner::current();
        effect(move || {
            let wanted: HashSet<u32> = lines.with(|lines| lines.iter().copied().collect());
            answers
                .texts
                .with(|texts| texts.retain(|line, _| wanted.contains(line)));
            answers
                .answered
                .with(|(_, answered)| answered.retain(|line| wanted.contains(line)));
            let before = asked.replace(wanted);
            let new: Vec<u32> = lines.with(|lines| {
                let new = lines.iter().filter(|line| !before.contains(line));
                new.copied().collect()
            });
            if new.is_empty() {
                return;
            }
            let results: Vec<_> = new.iter().map(|&line| f.call_async(line)).collect();
            owner.run(|| {
                spawn(async move {
                    let mut failed = None;
                    let mut texts = Vec::with_capacity(new.len());
                    for (line, result) in new.into_iter().zip(results) {
                        let text = result.await.unwrap_or_else(|error| {
                            failed.get_or_insert((line, error));
                            SharedString::default()
                        });
                        texts.push((line, text));
                    }
                    asked.with(|asked| texts.retain(|(line, _)| asked.contains(line)));
                    answers.answered.with(|(by, answered)| {
                        if *by != function {
                            *by = function;
                            answered.clear();
                        }
                        answered.extend(texts.iter().map(|(line, _)| *line));
                    });
                    answers.texts.with(|all| all.extend(texts));
                    // One for them all: a function that always throws would
                    // fill the log.
                    if let Some((line, error)) = failed {
                        log::error!(target: "js", "`lineNumbers` of line {line}: {error}");
                    }
                    answers.came.set(());
                });
            });
        });
    });
    answers
}
