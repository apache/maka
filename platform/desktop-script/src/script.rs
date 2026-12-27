/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! The command language. One command per line, so a model can stream it and each line can run
//! as soon as its newline arrives.
//!
//! ```text
//! open "Calculator"            open or switch to an app; later lines act on its front window
//! click "Save"                 press the control with that name
//! click button "7" #2          optional role before the name, optional #n to pick among equals
//! click "Enable" in "Sync"     the one in the row, box or section that shows that text
//! type "12+34="                type into whatever has the keyboard in the target app
//! type field "Name" "Ada"      replace the text of that field
//! key cmd+s                    press a key or chord
//! select "due on Friday"       select that text inside a field, for the command that follows
//! select line 1                select a whole line of a field's text; `line last` is its last line
//! menu "File > New"            choose a menu bar item
//! menu "View > Ruler" on       bring a menu item with a check mark to on or off
//! scroll down 3                scroll the window; `scroll "List" down 3` scrolls that element
//! read "Display"               report the value of an element; it becomes {1}, {2}, ...
//! read field "Memo" line 1     report one line of the text of an element
//! type "{1+2}"                 `type` and `say` compute with read values: + - * / and brackets
//! look                         report an outline of the window; a bare `read` does the same
//! look "Total"                 report the parts of the window that say that text, also out of view
//! wait "Saved" 3000            wait until that text is on the screen, at most so many ms
//! rightclick "notes.md"         list the context menu of an element; the menu closes again
//! rightclick "notes.md" "Tags > Green"   choose an item of the context menu
//! window "Notes" move 40 60     put the top left corner of that window at a place of the screen
//! window size 900 600          give the window that the script works in a size
//! say "The result is {1}"      the answer for the person; ends the script
//! stop "The file is not there"  the lines could not reach the goal, and why; ends the script
//! ```
//!
//! Every command that names an element waits for it to appear, so scripts need no sleeps.

use serde::{Deserialize, Serialize};

/// Names an element by what a person would call it. `role` narrows by kind, `within` by the
/// row, box or section that the element stands in, and `index` (from 1) picks among elements
/// that match equally well.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    pub role: Option<String>,
    pub name: String,
    pub index: Option<u32>,
    /// A text of the part of the window that holds the element: `field "Qty" in "Folders"`.
    #[serde(default)]
    pub within: Option<String>,
    /// The place in the last picture of the window, in thousandths of its width and height:
    /// `at 192,250 "Name"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(u16, u16)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Open {
        app: String,
    },
    Click {
        target: Selector,
    },
    /// `field` is `None` for keystrokes at the keyboard focus.
    Type {
        field: Option<Selector>,
        text: String,
    },
    Key {
        chord: String,
    },
    /// `to` asks for a state of an item with a check mark: nothing is pressed if it has it.
    Menu {
        path: Vec<String>,
        #[serde(default)]
        to: Option<bool>,
    },
    Scroll {
        target: Option<Selector>,
        direction: Direction,
        amount: u32,
    },
    /// `target` is `None` for an outline of the whole window. `line` asks for one line of the
    /// value of an element.
    Read {
        target: Option<Selector>,
        #[serde(default)]
        line: Option<Line>,
    },
    /// The value of a part of the window that shows more when it is scrolled down, over so many
    /// screens. `target` is `None` for the largest part.
    Gather {
        target: Option<Selector>,
        screens: u32,
    },
    Wait {
        text: String,
        timeout_ms: Option<u64>,
    },
    Say {
        text: String,
    },
    /// The goal is not done, or done only in part, and this is why. Ends the script as `say`
    /// does, and without a claim that the goal is reached.
    Stop {
        reason: String,
    },
    /// Opens the context menu of an element and chooses the item at the end of `path` in it.
    /// With an empty path it lists the items and closes the menu again.
    Context {
        target: Selector,
        path: Vec<String>,
    },
    /// Shows the parts of the window that say a text, wherever they are in it.
    Find {
        text: String,
    },
    /// Selects a part of the text of a field, so that a command of the menus or a key applies to
    /// it. `field` is `None` for the one field of the window that holds the text, or for the
    /// text with the keyboard when a line is asked for.
    Select {
        field: Option<Selector>,
        span: Span,
    },
    /// Moves a window of the app or gives it a size. `title` is `None` for the window that the
    /// script works in.
    Window {
        title: Option<String>,
        frame: Frame,
    },
}

/// One line of a text that has several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Line {
    /// Counted from 1.
    Nth(u32),
    Last,
}

impl Line {
    /// The line of `text` that is meant, without its line break. The last line is the last one
    /// that holds text: a document may end with empty lines.
    pub fn of<'a>(&self, text: &'a str) -> Option<&'a str> {
        let mut lines = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line));
        match *self {
            Self::Nth(n) => lines.nth(n.checked_sub(1)? as usize).filter(|line| {
                !line.is_empty()
                    || n as usize <= text.trim_end_matches(['\n', '\r']).split('\n').count()
            }),
            Self::Last => lines.rev().find(|line| !line.trim().is_empty()),
        }
    }

    /// Where the line starts in `text` and how long it is, in bytes.
    pub fn range(&self, text: &str) -> Option<(usize, usize)> {
        let line = self.of(text)?;
        Some((line.as_ptr() as usize - text.as_ptr() as usize, line.len()))
    }
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Nth(n) => write!(f, "line {n}"),
            Self::Last => f.write_str("the last line"),
        }
    }
}

/// The part of a text that a `select` line asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Span {
    Text(String),
    Line(Line),
}

/// What a `window` line asks of a window, in points of the screen from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frame {
    /// The place of the window's top left corner.
    Move {
        x: i32,
        y: i32,
    },
    Size {
        width: u32,
        height: u32,
    },
}

impl Command {
    /// Commands that change nothing on the desktop.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Command::Read { .. }
                | Command::Wait { .. }
                | Command::Say { .. }
                | Command::Stop { .. }
                | Command::Find { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Quoted(String),
}

fn tokens(line: &str) -> Result<Vec<Token>, ParseError> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' || c == '“' {
            chars.next();
            let curly = c == '“';
            let mut text = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    '\\' => match chars.next() {
                        Some('n') => text.push('\n'),
                        Some('t') => text.push('\t'),
                        Some(other) => text.push(other),
                        None => break,
                    },
                    '"' => {
                        closed = true;
                        break;
                    }
                    '”' if curly => {
                        closed = true;
                        break;
                    }
                    other => text.push(other),
                }
            }
            if !closed {
                return Err(ParseError("a quoted text has no closing quote".into()));
            }
            out.push(Token::Quoted(text));
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                word.push(c);
                chars.next();
            }
            out.push(Token::Word(word));
        }
    }
    Ok(out)
}

/// Reads `[role] ["name"] [#n] [in "part"]` from the front of `rest` and returns what follows it.
/// `192,250`, and what models write for it: `192, 250` and `(192,250)`.
fn spot(rest: &[Token]) -> Result<((u16, u16), &[Token]), ParseError> {
    let words = rest
        .iter()
        .take(2)
        .map_while(|token| match token {
            Token::Word(word) => Some(word.as_str()),
            Token::Quoted(_) => None,
        })
        .collect::<Vec<_>>();
    (1..=words.len())
        .find_map(|used| {
            let text = words[..used].join(" ");
            let mut numbers = text
                .split(|c: char| !c.is_ascii_digit())
                .filter(|part| !part.is_empty())
                .map(str::parse::<u16>);
            let place = (numbers.next()?.ok()?, numbers.next()?.ok()?);
            (numbers.next().is_none() && place.0 <= 1000 && place.1 <= 1000)
                .then_some((place, &rest[used..]))
        })
        .ok_or_else(|| {
            ParseError(
                "at takes a place in the picture, from 0,0 at its top left to 1000,1000, and then what stands there in quotes: at X,Y \"Name\"".into(),
            )
        })
}

fn selector(rest: &[Token]) -> Result<(Selector, &[Token]), ParseError> {
    if let [Token::Word(word), tail @ ..] = rest
        && word.eq_ignore_ascii_case("at")
    {
        let (at, tail) = spot(tail)?;
        let (name, tail) = match tail {
            [Token::Quoted(name), tail @ ..] => (name.clone(), tail),
            _ => (String::new(), tail),
        };
        let place = Selector {
            role: None,
            name,
            index: None,
            within: None,
            at: Some(at),
        };
        return Ok((place, tail));
    }
    let (role, rest) = match rest {
        [Token::Word(role), ..] if !role.starts_with('#') => {
            (Some(role.to_lowercase()), &rest[1..])
        }
        _ => (None, rest),
    };
    // A kind without a name stands for any element of that kind: `read field`, `click button #2`.
    let (name, rest) = match rest {
        [Token::Quoted(name), rest @ ..] => (name.clone(), rest),
        _ if role.is_some() => (String::new(), rest),
        _ => {
            return Err(ParseError(
                "expected the name of an element in quotes".into(),
            ));
        }
    };
    let place = |rest: &'_ [Token]| -> Result<(Option<u32>, usize), ParseError> {
        match rest {
            [Token::Word(word), ..] if word.starts_with('#') => {
                let n = word[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| ParseError(format!("{word} is not a position such as #2")))?;
                Ok((Some(n), 1))
            }
            _ => Ok((None, 0)),
        }
    };
    let (index, used) = place(rest)?;
    let rest = &rest[used..];
    // The part of the window that holds the element. A model also writes `of` and `inside`.
    let (within, rest) = match rest {
        [Token::Word(word), Token::Quoted(part), tail @ ..]
            if matches!(
                word.to_lowercase().as_str(),
                "in" | "of" | "inside" | "within"
            ) =>
        {
            (Some(part.clone()), tail)
        }
        // The kind of the part says nothing that its name does not: `in row "Folders"`.
        [
            Token::Word(word),
            Token::Word(_),
            Token::Quoted(part),
            tail @ ..,
        ] if matches!(
            word.to_lowercase().as_str(),
            "in" | "of" | "inside" | "within"
        ) =>
        {
            (Some(part.clone()), tail)
        }
        _ => (None, rest),
    };
    let (index, rest) = match (index, place(rest)?) {
        (None, (Some(n), used)) => (Some(n), &rest[used..]),
        (index, _) => (index, rest),
    };
    Ok((
        Selector {
            role,
            name,
            index,
            within,
            at: None,
        },
        rest,
    ))
}

/// Reads `line N`, `line first` or `line last` from the end of a `read` or `select` line.
fn line_pick(rest: &[Token]) -> Result<Option<Line>, ParseError> {
    let [Token::Word(word), Token::Word(which)] = rest else {
        return Ok(None);
    };
    if !word.eq_ignore_ascii_case("line") {
        return Ok(None);
    }
    let which = which.to_lowercase();
    match which.trim_start_matches('#') {
        "last" | "-1" => Ok(Some(Line::Last)),
        "first" => Ok(Some(Line::Nth(1))),
        number => match number.parse::<u32>() {
            Ok(n) if n > 0 => Ok(Some(Line::Nth(n))),
            _ => Err(ParseError(format!(
                "{which} is not the number of a line: write line 1, line 2 or line last"
            ))),
        },
    }
}

/// Reads `down` or `down N` from the end of a `read` line.
fn screens(rest: &[Token]) -> Result<Option<u32>, ParseError> {
    match rest {
        [Token::Word(word)] if word.eq_ignore_ascii_case("down") => Ok(Some(5)),
        [Token::Word(word), Token::Word(n)] if word.eq_ignore_ascii_case("down") => {
            match n.parse::<u32>() {
                Ok(n) if n > 0 => Ok(Some(n.min(30))),
                _ => Err(ParseError(format!("{n} is not a number of screens"))),
            }
        }
        _ => Ok(None),
    }
}

fn nothing_left(rest: &[Token], verb: &str) -> Result<(), ParseError> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(ParseError(format!("too many words after {verb}")))
    }
}

/// Parses one line. `Ok(None)` for a blank line, a comment (`#` or `//`), a Markdown fence, which
/// models add around scripts, or the markup of a tool call (`<...>`), which a model writes when it
/// takes the commands for tools: no command starts with that sign.
pub fn parse_line(line: &str) -> Result<Option<Command>, ParseError> {
    let line = line.trim();
    if line.is_empty()
        || line.starts_with('#')
        || line.starts_with("//")
        || line.starts_with("```")
        || line.starts_with('<')
    {
        return Ok(None);
    }
    let tokens = tokens(line)?;
    let Some((Token::Word(verb), rest)) = tokens.split_first() else {
        return Err(ParseError(
            "a line starts with a command such as click or type".into(),
        ));
    };
    let verb = verb.to_lowercase();
    let command = match verb.as_str() {
        "open" => match rest {
            [Token::Quoted(app)] | [Token::Word(app)] => Command::Open { app: app.clone() },
            _ => return Err(ParseError("open takes one app name in quotes".into())),
        },
        "click" | "press" | "tap" => {
            let (target, rest) = selector(rest)?;
            nothing_left(rest, "click")?;
            Command::Click { target }
        }
        "type" => match rest {
            [Token::Quoted(text)] => Command::Type {
                field: None,
                text: text.clone(),
            },
            [Token::Word(role), Token::Quoted(text)] => Command::Type {
                field: Some(Selector {
                    role: Some(role.to_lowercase()),
                    name: String::new(),
                    index: None,
                    within: None,
                    at: None,
                }),
                text: text.clone(),
            },
            _ => {
                let (field, rest) = selector(rest)?;
                let text = match rest {
                    [Token::Quoted(text)] => text.clone(),
                    // The state of a switch, as `menu` takes it.
                    [Token::Word(state)]
                        if matches!(state.to_lowercase().as_str(), "on" | "off") =>
                    {
                        state.to_lowercase()
                    }
                    _ => {
                        return Err(ParseError(
                            "type takes the text in quotes, after an optional field".into(),
                        ));
                    }
                };
                Command::Type {
                    field: Some(field),
                    text,
                }
            }
        },
        "key" => match rest {
            [Token::Word(chord)] | [Token::Quoted(chord)] => Command::Key {
                chord: chord.to_lowercase(),
            },
            _ => {
                return Err(ParseError(
                    "key takes one key or chord such as cmd+s".into(),
                ));
            }
        },
        "menu" => {
            let wrong = || {
                ParseError(
                    "menu takes a path such as \"File > New\", and on or off after it for a switch"
                        .into(),
                )
            };
            let (path, to) = match rest {
                [Token::Quoted(path)] => (path, None),
                [Token::Quoted(path), Token::Word(state)] if state.eq_ignore_ascii_case("on") => {
                    (path, Some(true))
                }
                [Token::Quoted(path), Token::Word(state)] if state.eq_ignore_ascii_case("off") => {
                    (path, Some(false))
                }
                _ => return Err(wrong()),
            };
            // A model ends a path with > to ask what a submenu holds: the engine answers that.
            let path = path.trim().trim_end_matches('>');
            let path: Vec<String> = path.split('>').map(|part| part.trim().to_owned()).collect();
            if path.iter().any(String::is_empty) {
                return Err(wrong());
            }
            Command::Menu { path, to }
        }
        "scroll" => {
            let is_direction = |word: &str| {
                matches!(
                    word.to_lowercase().as_str(),
                    "up" | "down" | "left" | "right"
                )
            };
            let (target, rest) = match rest {
                // Without an element the window scrolls, and a model may say so.
                [Token::Word(kind), tail @ ..]
                    if matches!(kind.to_lowercase().as_str(), "window" | "page")
                        && matches!(tail, [Token::Word(_), ..]) =>
                {
                    (None, tail)
                }
                [Token::Quoted(_), ..] | [Token::Word(_), Token::Quoted(_), ..] => {
                    let (target, rest) = selector(rest)?;
                    (Some(target), rest)
                }
                [Token::Word(word), ..] if word.eq_ignore_ascii_case("at") => {
                    let (target, rest) = selector(rest)?;
                    (Some(target), rest)
                }
                // A kind without a name, as in `scroll webarea down`.
                [Token::Word(kind), Token::Word(direction), ..]
                    if !is_direction(kind) && is_direction(direction) =>
                {
                    let (target, rest) = selector(rest)?;
                    (Some(target), rest)
                }
                _ => (None, rest),
            };
            let (direction, rest) = match rest {
                [Token::Word(word), tail @ ..] => (
                    match word.to_lowercase().as_str() {
                        "up" => Direction::Up,
                        "down" => Direction::Down,
                        "left" => Direction::Left,
                        "right" => Direction::Right,
                        other => {
                            return Err(ParseError(format!(
                                "{other} is not up, down, left or right"
                            )));
                        }
                    },
                    tail,
                ),
                _ => return Err(ParseError("scroll takes up, down, left or right".into())),
            };
            let amount = match rest {
                [] => 3,
                [Token::Word(n)] => n
                    .parse::<u32>()
                    .map_err(|_| ParseError(format!("{n} is not a number of steps")))?,
                _ => return Err(ParseError("too many words after scroll".into())),
            };
            Command::Scroll {
                target,
                direction,
                amount,
            }
        }
        "select" => {
            if let [Token::Quoted(text)] = rest
                && !text.is_empty()
            {
                Command::Select {
                    field: None,
                    span: Span::Text(text.clone()),
                }
            } else if let Some(line) = line_pick(rest)? {
                Command::Select {
                    field: None,
                    span: Span::Line(line),
                }
            } else {
                let (field, rest) = selector(rest)?;
                let span = match (rest, line_pick(rest)?) {
                    (_, Some(line)) => Span::Line(line),
                    ([Token::Quoted(text)], None) => Span::Text(text.clone()),
                    _ => return Err(ParseError("select takes the text to select in quotes, or line 1, after an optional field; click selects a row".into())),
                };
                Command::Select {
                    field: Some(field),
                    span,
                }
            }
        }
        "look" | "find" => match rest {
            [Token::Quoted(text)] if !text.trim().is_empty() => {
                Command::Find { text: text.clone() }
            }
            _ => {
                nothing_left(rest, "look")?;
                Command::Read {
                    target: None,
                    line: None,
                }
            }
        },
        "read" => {
            if rest.is_empty() {
                Command::Read {
                    target: None,
                    line: None,
                }
            } else if let Some(screens) = screens(rest)? {
                Command::Gather {
                    target: None,
                    screens,
                }
            } else {
                let (target, rest) = selector(rest)?;
                if let Some(screens) = screens(rest)? {
                    return Ok(Some(Command::Gather {
                        target: Some(target),
                        screens,
                    }));
                }
                let line = line_pick(rest)?;
                if line.is_none() {
                    nothing_left(rest, "read")?;
                }
                Command::Read {
                    target: Some(target),
                    line,
                }
            }
        }
        "wait" => match rest {
            [Token::Quoted(text)] => Command::Wait {
                text: text.clone(),
                timeout_ms: None,
            },
            [Token::Quoted(text), Token::Word(ms)] => Command::Wait {
                text: text.clone(),
                timeout_ms: Some(
                    ms.parse::<u64>()
                        .map_err(|_| ParseError(format!("{ms} is not a time in milliseconds")))?,
                ),
            },
            _ => {
                return Err(ParseError(
                    "wait takes a text in quotes and an optional time in ms".into(),
                ));
            }
        },
        "rightclick" | "right-click" | "contextmenu" => {
            let (target, rest) = selector(rest)?;
            let path = match rest {
                [] => Vec::new(),
                [Token::Quoted(path)] => path.trim().trim_end_matches('>').split('>').map(|part| part.trim().to_owned()).collect(),
                _ => return Err(ParseError("rightclick takes an element, and after it an optional item of its menu in quotes".into())),
            };
            if path.iter().any(String::is_empty) {
                return Err(ParseError(
                    "rightclick takes an item such as \"Rename\" or \"Tags > Green\"".into(),
                ));
            }
            Command::Context { target, path }
        }
        "window" => {
            let wrong = || {
                ParseError("window takes move X Y or size WIDTH HEIGHT, after an optional title in quotes: window \"Notes\" size 900 600".into())
            };
            let (title, rest) = match rest {
                [Token::Quoted(title), tail @ ..] => (Some(title.clone()), tail),
                _ => (None, rest),
            };
            let number = |token: &Token| match token {
                Token::Word(word) => word
                    .trim_matches(|c: char| matches!(c, ',' | '(' | ')' | 'x' | '×'))
                    .parse::<i32>()
                    .ok(),
                Token::Quoted(_) => None,
            };
            let [Token::Word(what), a, b] = rest else {
                return Err(wrong());
            };
            let (Some(a), Some(b)) = (number(a), number(b)) else {
                return Err(wrong());
            };
            let frame = match what.to_lowercase().as_str() {
                "move" | "at" | "to" | "position" => Frame::Move { x: a, y: b },
                "size" | "resize" if a > 0 && b > 0 => Frame::Size {
                    width: a as u32,
                    height: b as u32,
                },
                _ => return Err(wrong()),
            };
            Command::Window { title, frame }
        }
        "say" | "done" => match rest {
            [Token::Quoted(text)] => Command::Say { text: text.clone() },
            _ => return Err(ParseError("say takes one text in quotes".into())),
        },
        "stop" => match rest {
            [Token::Quoted(reason)] => Command::Stop {
                reason: reason.clone(),
            },
            _ => {
                return Err(ParseError(
                    "stop takes one text in quotes: why the goal is not done".into(),
                ));
            }
        },
        other => return Err(ParseError(format!("{other} is not a command"))),
    };
    Ok(Some(command))
}

/// Cuts a stream of text into lines, so that each can run when its newline arrives.
#[derive(Default)]
pub struct LineSplitter {
    pending: String,
}

impl LineSplitter {
    /// Adds a piece of streamed text and returns the lines it completed.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        self.pending.push_str(piece);
        let mut lines = Vec::new();
        while let Some(end) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=end).collect();
            lines.push(line.trim_end_matches(['\n', '\r']).to_owned());
        }
        lines
    }

    /// The last line, when the stream ended without a newline.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.pending);
        (!rest.trim().is_empty()).then_some(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str) -> Selector {
        Selector {
            role: None,
            name: name.into(),
            index: None,
            within: None,
            at: None,
        }
    }

    #[test]
    fn parses_every_command() {
        let cases: &[(&str, Command)] = &[
            (
                r#"open "Calculator""#,
                Command::Open {
                    app: "Calculator".into(),
                },
            ),
            (
                r#"click "Save""#,
                Command::Click {
                    target: name("Save"),
                },
            ),
            (
                r#"click button "7" #2"#,
                Command::Click {
                    target: Selector {
                        role: Some("button".into()),
                        name: "7".into(),
                        index: Some(2),
                        within: None,
                        at: None,
                    },
                },
            ),
            (
                r#"type "12+34=""#,
                Command::Type {
                    field: None,
                    text: "12+34=".into(),
                },
            ),
            (
                r#"type field "Name" "Ada \"L\"""#,
                Command::Type {
                    field: Some(Selector {
                        role: Some("field".into()),
                        name: "Name".into(),
                        index: None,
                        within: None,
                        at: None,
                    }),
                    text: "Ada \"L\"".into(),
                },
            ),
            (
                r#"click "Enable" in "Sync""#,
                Command::Click {
                    target: Selector {
                        role: None,
                        name: "Enable".into(),
                        index: None,
                        within: Some("Sync".into()),
                        at: None,
                    },
                },
            ),
            (
                r#"type field "Qty" in row "Folders" "52""#,
                Command::Type {
                    field: Some(Selector {
                        role: Some("field".into()),
                        name: "Qty".into(),
                        index: None,
                        within: Some("Folders".into()),
                        at: None,
                    }),
                    text: "52".into(),
                },
            ),
            (
                r#"click button of "Sync" #2"#,
                Command::Click {
                    target: Selector {
                        role: Some("button".into()),
                        name: String::new(),
                        index: Some(2),
                        within: Some("Sync".into()),
                        at: None,
                    },
                },
            ),
            (
                "key Cmd+S",
                Command::Key {
                    chord: "cmd+s".into(),
                },
            ),
            (
                r#"window "Payments" move 600 280"#,
                Command::Window {
                    title: Some("Payments".into()),
                    frame: Frame::Move { x: 600, y: 280 },
                },
            ),
            (
                "window size 950, 600",
                Command::Window {
                    title: None,
                    frame: Frame::Size {
                        width: 950,
                        height: 600,
                    },
                },
            ),
            (
                r#"menu "Window > Move & Resize >""#,
                Command::Menu {
                    path: vec!["Window".into(), "Move & Resize".into()],
                    to: None,
                },
            ),
            (
                "scroll window down 3",
                Command::Scroll {
                    target: None,
                    direction: Direction::Down,
                    amount: 3,
                },
            ),
            (
                r#"look "Total""#,
                Command::Find {
                    text: "Total".into(),
                },
            ),
            (
                r#"select "report""#,
                Command::Select {
                    field: None,
                    span: Span::Text("report".into()),
                },
            ),
            (
                r#"select field "Draft" "due on Friday""#,
                Command::Select {
                    field: Some(Selector {
                        role: Some("field".into()),
                        ..name("Draft")
                    }),
                    span: Span::Text("due on Friday".into()),
                },
            ),
            (
                "select line 1",
                Command::Select {
                    field: None,
                    span: Span::Line(Line::Nth(1)),
                },
            ),
            (
                r#"select field "Draft" line last"#,
                Command::Select {
                    field: Some(Selector {
                        role: Some("field".into()),
                        ..name("Draft")
                    }),
                    span: Span::Line(Line::Last),
                },
            ),
            (
                "select field line 2",
                Command::Select {
                    field: Some(Selector {
                        role: Some("field".into()),
                        ..name("")
                    }),
                    span: Span::Line(Line::Nth(2)),
                },
            ),
            (
                r#"read field "Memo" line 1"#,
                Command::Read {
                    target: Some(Selector {
                        role: Some("field".into()),
                        ..name("Memo")
                    }),
                    line: Some(Line::Nth(1)),
                },
            ),
            (
                "read field line last",
                Command::Read {
                    target: Some(Selector {
                        role: Some("field".into()),
                        ..name("")
                    }),
                    line: Some(Line::Last),
                },
            ),
            (
                r#"type switch "Airplane mode" on"#,
                Command::Type {
                    field: Some(Selector {
                        role: Some("switch".into()),
                        ..name("Airplane mode")
                    }),
                    text: "on".into(),
                },
            ),
            (
                r#"rightclick "notes.md""#,
                Command::Context {
                    target: name("notes.md"),
                    path: Vec::new(),
                },
            ),
            (
                r#"rightclick row "notes.md" "Tags > Green""#,
                Command::Context {
                    target: Selector {
                        role: Some("row".into()),
                        ..name("notes.md")
                    },
                    path: vec!["Tags".into(), "Green".into()],
                },
            ),
            (
                r#"menu "File > New""#,
                Command::Menu {
                    path: vec!["File".into(), "New".into()],
                    to: None,
                },
            ),
            (
                r#"menu "View > Ruler" off"#,
                Command::Menu {
                    path: vec!["View".into(), "Ruler".into()],
                    to: Some(false),
                },
            ),
            (
                "look",
                Command::Read {
                    target: None,
                    line: None,
                },
            ),
            (
                "scroll down",
                Command::Scroll {
                    target: None,
                    direction: Direction::Down,
                    amount: 3,
                },
            ),
            (
                "scroll webarea down 3",
                Command::Scroll {
                    target: Some(Selector {
                        role: Some("webarea".into()),
                        name: String::new(),
                        index: None,
                        within: None,
                        at: None,
                    }),
                    direction: Direction::Down,
                    amount: 3,
                },
            ),
            (
                r#"scroll "List" up 5"#,
                Command::Scroll {
                    target: Some(name("List")),
                    direction: Direction::Up,
                    amount: 5,
                },
            ),
            (
                "read",
                Command::Read {
                    target: None,
                    line: None,
                },
            ),
            (
                r#"read "Display""#,
                Command::Read {
                    target: Some(name("Display")),
                    line: None,
                },
            ),
            (
                r#"read "part 3 from the left" down 4"#,
                Command::Gather {
                    target: Some(name("part 3 from the left")),
                    screens: 4,
                },
            ),
            (
                "read down",
                Command::Gather {
                    target: None,
                    screens: 5,
                },
            ),
            (
                r#"wait "Saved" 3000"#,
                Command::Wait {
                    text: "Saved".into(),
                    timeout_ms: Some(3000),
                },
            ),
            (
                r#"say "It is {1}""#,
                Command::Say {
                    text: "It is {1}".into(),
                },
            ),
            (
                r#"say "结果是“{1}”。""#,
                Command::Say {
                    text: "结果是“{1}”。".into(),
                },
            ),
            (
                "say “好了”",
                Command::Say {
                    text: "好了".into(),
                },
            ),
            (
                r#"stop "The slider takes no value""#,
                Command::Stop {
                    reason: "The slider takes no value".into(),
                },
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(parse_line(line).unwrap().as_ref(), Some(expected), "{line}");
        }
    }

    #[test]
    fn a_line_of_a_text_is_counted_from_one_and_the_last_is_the_last_that_holds_text() {
        let text = "first\r\nsecond 苹果\nthird\n";
        assert_eq!(Line::Nth(1).of(text), Some("first"));
        assert_eq!(Line::Nth(2).of(text), Some("second 苹果"));
        assert_eq!(Line::Last.of(text), Some("third"));
        assert_eq!(Line::Nth(4).of(text), None);
        assert_eq!(Line::Nth(2).range(text), Some((7, "second 苹果".len())));
        assert_eq!(Line::Last.of("only"), Some("only"));
        assert_eq!(Line::Last.of("one\ntwo\n\n"), Some("two"));
        assert_eq!(Line::Nth(2).of("one\n\nthree"), Some(""));
        assert!(
            parse_line("read field line 0").is_err() && parse_line("select line next").is_err()
        );
    }

    #[test]
    fn skips_what_models_add_around_scripts() {
        for line in [
            "",
            "   ",
            "# note",
            "// note",
            "```",
            "```text",
            "<｜｜DSML｜｜ calls>",
            "</invoke>",
        ] {
            assert_eq!(parse_line(line).unwrap(), None, "{line:?}");
        }
    }

    #[test]
    fn rejects_malformed_lines() {
        for line in [
            r#"click"#,
            r#"click "a" extra"#,
            r#"type "a"#,
            "fly away",
            r#"click "a" #0"#,
            "scroll sideways",
        ] {
            assert!(parse_line(line).is_err(), "{line}");
        }
    }

    #[test]
    fn splits_a_stream_at_newlines() {
        let mut splitter = LineSplitter::default();
        assert!(splitter.push("open \"Calc").is_empty());
        assert_eq!(
            splitter.push("ulator\"\nclick \"7\"\r\nsay"),
            ["open \"Calculator\"", "click \"7\""]
        );
        assert_eq!(splitter.finish().as_deref(), Some("say"));
        assert_eq!(splitter.finish(), None);
    }
}
