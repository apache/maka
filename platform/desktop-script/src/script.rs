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
//! type "12+34="                type into whatever has the keyboard in the target app
//! type field "Name" "Ada"      replace the text of that field
//! key cmd+s                    press a key or chord
//! menu "File > New"            choose a menu bar item
//! menu "View > Ruler" on       bring a menu item with a check mark to on or off
//! scroll down 3                scroll the window; `scroll "List" down 3` scrolls that element
//! read "Display"               report the value of an element; it becomes {1}, {2}, ...
//! look                         report an outline of the window; a bare `read` does the same
//! wait "Saved" 3000            wait until that text is on the screen, at most so many ms
//! say "The result is {1}"      the answer for the person; ends the script
//! ```
//!
//! Every command that names an element waits for it to appear, so scripts need no sleeps.

use serde::{Deserialize, Serialize};

/// Names an element by what a person would call it. `role` narrows by kind, `index` (from 1)
/// picks among elements that match equally well.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    pub role: Option<String>,
    pub name: String,
    pub index: Option<u32>,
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
    /// `target` is `None` for an outline of the whole window.
    Read {
        target: Option<Selector>,
    },
    Wait {
        text: String,
        timeout_ms: Option<u64>,
    },
    Say {
        text: String,
    },
}

impl Command {
    /// Commands that change nothing on the desktop.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Command::Read { .. } | Command::Wait { .. } | Command::Say { .. }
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

/// Reads `[role] ["name"] [#n]` from the front of `rest` and returns what follows it.
fn selector(rest: &[Token]) -> Result<(Selector, &[Token]), ParseError> {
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
    let (index, rest) = match rest {
        [Token::Word(word), tail @ ..] if word.starts_with('#') => {
            let n = word[1..]
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| ParseError(format!("{word} is not a position such as #2")))?;
            (Some(n), tail)
        }
        _ => (None, rest),
    };
    Ok((Selector { role, name, index }, rest))
}

fn nothing_left(rest: &[Token], verb: &str) -> Result<(), ParseError> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(ParseError(format!("too many words after {verb}")))
    }
}

/// Parses one line. `Ok(None)` for a blank line, a comment (`#` or `//`) or a Markdown fence,
/// which models add around scripts.
pub fn parse_line(line: &str) -> Result<Option<Command>, ParseError> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with("//") || line.starts_with("```")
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
                }),
                text: text.clone(),
            },
            _ => {
                let (field, rest) = selector(rest)?;
                let [Token::Quoted(text)] = rest else {
                    return Err(ParseError(
                        "type takes the text in quotes, after an optional field".into(),
                    ));
                };
                Command::Type {
                    field: Some(field),
                    text: text.clone(),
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
            let path: Vec<String> = path.split('>').map(|part| part.trim().to_owned()).collect();
            if path.iter().any(String::is_empty) {
                return Err(wrong());
            }
            Command::Menu { path, to }
        }
        "scroll" => {
            let (target, rest) = match rest {
                [Token::Quoted(_), ..] | [Token::Word(_), Token::Quoted(_), ..] => {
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
        "look" => {
            nothing_left(rest, "look")?;
            Command::Read { target: None }
        }
        "read" => {
            if rest.is_empty() {
                Command::Read { target: None }
            } else {
                let (target, rest) = selector(rest)?;
                nothing_left(rest, "read")?;
                Command::Read {
                    target: Some(target),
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
        "say" | "done" => match rest {
            [Token::Quoted(text)] => Command::Say { text: text.clone() },
            _ => return Err(ParseError("say takes one text in quotes".into())),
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
                    }),
                    text: "Ada \"L\"".into(),
                },
            ),
            (
                "key Cmd+S",
                Command::Key {
                    chord: "cmd+s".into(),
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
            ("look", Command::Read { target: None }),
            (
                "scroll down",
                Command::Scroll {
                    target: None,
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
            ("read", Command::Read { target: None }),
            (
                r#"read "Display""#,
                Command::Read {
                    target: Some(name("Display")),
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
        ];
        for (line, expected) in cases {
            assert_eq!(parse_line(line).unwrap().as_ref(), Some(expected), "{line}");
        }
    }

    #[test]
    fn skips_what_models_add_around_scripts() {
        for line in ["", "   ", "# note", "// note", "```", "```text"] {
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
