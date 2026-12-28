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

//! Reads a window that tells Accessibility nothing: an app that draws its own interface, such as
//! a chat app, shows a person a full window and gives a program an empty one. The window's picture
//! is taken alone, also while other windows cover it. The model of the goal is shown the
//! picture. Where macOS recognises the texts in it on this Mac, lines can also name them;
//! `BAKADIVE_READER` set to `model` leaves that out. The picture is kept nowhere.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hasher};
use std::ptr::NonNull;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{Encode, Encoding, class, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDataProvider, CGImage};
use objc2_foundation::{NSArray, NSDictionary, NSLocale, NSNumber, NSString};

use super::tree::{Node, Snapshot, Value, clean};
use crate::sight::{self, Area, Pixels};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

/// The role of a part of a window that was told apart in its picture.
pub const PANE: &str = "AXDrawnPane";

/// What the model is told of a window that was read from its picture.
pub const NOTE: &str = "(this window draws itself: its texts were read from a picture, so a letter may be wrong, and only what is in view is here. \
                        When this message has a picture, it is that window: where the two differ the picture is right, and what you see in it counts as read, so answer from it with say in your own words, without a read line. After a click that brings what you need, look comes right after it: you get the next picture. \
                        click \"Text\" presses that place, also a mark as click image \"icon 2\"; click at X,Y \"Name\" presses a place that has no text here, in thousandths of the picture's width and height. \
                        To tell what a list, an article or a chat has, more of it is out of view: \
                        read part \"part 3 from the left\" down 5 reads that part over five screens and gives all of it as {1}. Do not scroll and look for that. Then look: you see {1} and answer from it; or say \"{1}\" in the same reply when the goal wants all of the text as it is. \
                        When you read some of what the goal asks for, end with say and name what you could not find: stop is only for when you read nothing of it. \
                        It names no fields: a chat that a click just opened has the keyboard, so type \"words\" comes right after it and \\n sends; \
                        for another field, click the text in it before you type. In a chat, what is marked (at the right) is what the person wrote)";
/// The name of the place where most windows with a chat have the field for a message. An empty
/// field shows no text to press.
pub const BOTTOM: &str = "empty place at the bottom";
/// What a line is told whose keys did nothing in such a window.
pub const NO_KEYBOARD: &str = ". Click where the text goes, as click image \"empty place at the bottom\" for the message of a chat or the text that a field shows, and type again";

/// The same when the picture may not be taken.
pub const NOT_ALLOWED: &str = "(this window draws itself and tells nothing to Accessibility. It can be read only with the Screen Recording permission, which the person gives in System Settings)";

/// A text or a mark of the picture, in the screen's points.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    text: String,
    frame: CGRect,
    /// The letters have few pixels: about every second line of such print is misread.
    small: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Reading {
    /// The left and the right edge of each part that has a ground of its own, from the left.
    panes: Vec<(f64, f64)>,
    texts: Vec<Seen>,
    /// Pictures without a text in a narrow part, as the icons of a bar at the side.
    icons: Vec<CGRect>,
}

/// The last picture that was read: a window that shows the same is not read twice.
#[derive(Default)]
pub struct Eyes {
    last: RefCell<Option<(u32, CGRect, u64, Reading)>>,
    /// The window that draws itself, when the last copy was of one.
    window: Cell<Option<(u32, CGRect)>>,
    /// That window as the model was last shown it.
    shown: RefCell<Option<(u32, Pixels)>>,
    /// Pictures of the screens that the last line went through.
    screens: RefCell<Vec<Vec<u8>>>,
}

/// What the model is told of such a window when only the model reads its picture.
const LOOK_AT_IT: &str = "(this window draws itself and tells nothing to Accessibility: you see it in the picture of this message, as it is now. No line can name what is in it. \
                          Give the place in the picture, in thousandths of its width and height from the top left, and what stands there: \
                          click at X,Y \"Name\" presses it, scroll at X,Y down 3 scrolls that part. Measure X and Y in the picture each time. A chat that a click just opened has the keyboard, so type \"words\" comes right after it and \\n sends; for another field, click at it before you type. \
                          What you see in the picture counts as read: answer from it with say, in your own words, and with no read line. After a click that brings what you need, look comes right after it: you get the next picture. \
                          To tell what a list, an article or a chat has, more of it is out of view: read at X,Y down 5 goes through five screens of that part and you get a picture of each)";

/// Whether a window of some size says next to nothing about what fills it.
pub fn is_hollow(nodes: &[Node]) -> bool {
    /// Elements that say or do something. A self-drawn window has a few, such as its title.
    const FEW: usize = 6;
    /// The share of the window that they cover at most.
    const COVERED: f64 = 0.15;
    let Some(window) = nodes.first() else {
        return false;
    };
    let size = window.frame.size;
    if !matches!(window.role.as_str(), "AXWindow" | "AXSheet")
        || size.width < 240.0
        || size.height < 200.0
    {
        return false;
    }
    let title_bar = |node: &Node| {
        matches!(
            node.subrole.as_str(),
            "AXCloseButton" | "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton"
        )
    };
    let layout = |node: &Node| {
        matches!(
            node.role.as_str(),
            "AXGroup" | "AXUnknown" | "AXScrollArea" | "AXSplitGroup" | "AXToolbar" | "AXImage"
        ) && node.name().is_empty()
    };
    let mut told = 0;
    let mut covered = 0.0;
    for node in &nodes[1..] {
        if node.is("AXWebArea") {
            return false;
        }
        if title_bar(node) || layout(node) || !node.on_screen {
            continue;
        }
        told += 1;
        covered += node.frame.size.width * node.frame.size.height;
        if told > FEW {
            return false;
        }
    }
    covered <= COVERED * size.width * size.height
}

impl Eyes {
    /// Adds what the picture of the window shows to a copy of its tree. A text that the app tells
    /// itself is not added again.
    pub fn fill(&self, snapshot: &mut Snapshot, window: u32) {
        // SAFETY: takes no arguments.
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            snapshot.nodes[0].drawn = Some(NOT_ALLOWED);
            return;
        }
        let frame = snapshot.nodes[0].frame;
        self.window.set(Some((window, frame)));
        if !system_reads() {
            let first = snapshot.nodes.len();
            let state = autoreleasepool(|_| Some(print(&pixels_of(&*capture(window)?)?)));
            let node = Node {
                role: PANE.into(),
                title: "picture".into(),
                id: state.map(|state| state.to_string()).unwrap_or_default(),
                enabled: true,
                on_screen: true,
                clip: frame,
                frame,
                parent: Some(0),
                end: first + 1,
                drawn: Some(LOOK_AT_IT),
                ..Node::default()
            };
            snapshot.elements.push(snapshot.elements[0].clone());
            snapshot.nodes.push(node);
            snapshot.nodes[0].end = first + 1;
            snapshot.nodes[0].drawn = Some(LOOK_AT_IT);
            return;
        }
        let Some(reading) = autoreleasepool(|_| self.look(window, frame)) else {
            return;
        };
        let told = |text: &str| {
            snapshot.nodes.iter().any(|node| {
                node.name() == text
                    || matches!(&node.value, Some(Value::Text(value)) if value == text)
            })
        };
        let texts: Vec<Seen> = reading
            .texts
            .into_iter()
            .filter(|seen| !told(&seen.text))
            .collect();
        if texts.is_empty() {
            return;
        }
        add(snapshot, &Reading { texts, ..reading });
    }

    /// Forgets the window: the next copy may be of one that tells what it shows.
    pub fn leave(&self) {
        self.window.set(None);
    }

    /// The pictures that go with what the model is told next, and whether the window shows the
    /// same as when the model saw it last.
    pub fn pictures(&self) -> (Vec<Vec<u8>>, bool) {
        let screens = self.screens.take();
        let Some((window, _)) = self.window.get() else {
            return (Vec::new(), false);
        };
        autoreleasepool(|_| {
            let image = still(window)?;
            let now = pixels_of(&image)?;
            let same = self.shown.borrow().as_ref().is_some_and(|(of, was)| {
                *of == window && now.changed(was) * FEW < now.width * now.height
            });
            self.shown.replace(Some((window, now)));
            if screens.is_empty() {
                Some((vec![jpeg(&image)?], same))
            } else {
                Some((screens, false))
            }
        })
        .unwrap_or_default()
    }

    /// Whether the window draws itself and nothing of it can be seen.
    pub fn is_hidden(&self) -> bool {
        self.window
            .get()
            .is_some_and(|(window, frame)| autoreleasepool(|_| is_hidden(window, frame)))
    }

    /// The picture of the window as it is now, to tell later what a press did.
    pub fn state(&self) -> Option<Pixels> {
        let (window, _) = self.window.get()?;
        autoreleasepool(|_| pixels_of(&*capture(window)?))
    }

    /// Whether a press at `place` has shown something since `before`: what stands around the place
    /// differs, or more of the window than a clock or a count that goes on.
    pub fn answered(&self, before: &Pixels, place: CGPoint) -> bool {
        const AROUND: f64 = 24.0;
        const SOME: usize = 30;
        let (Some((_, frame)), Some(now)) = (self.window.get(), self.state()) else {
            return true;
        };
        let scale = now.width as f64 / frame.size.width;
        let (x, y) = (place.x - frame.origin.x, place.y - frame.origin.y);
        let at = |points: f64| (points * scale).max(0.0) as usize;
        let around = Area {
            left: at(x - AROUND),
            top: at(y - AROUND),
            right: at(x + AROUND),
            bottom: at(y + AROUND),
        };
        now.changed_in(before, around) > SOME || now.changed(before) * FEW >= now.width * now.height
    }

    /// Whether a place is in a list beside the main part: a press there opens something, and what
    /// is typed next goes into it.
    pub fn is_in_list(&self, before: &Pixels, place: CGPoint) -> bool {
        let Some((_, frame)) = self.window.get() else {
            return false;
        };
        let scale = frame.size.width / before.width as f64;
        let panes = panes(&before.edges((40.0 / scale) as usize), scale, frame);
        let wide = |pane: &(f64, f64)| pane.1 - pane.0;
        let widest = panes.iter().map(wide).fold(0.0, f64::max);
        panes
            .iter()
            .find(|(left, right)| (*left..*right).contains(&place.x))
            .is_some_and(|pane| wide(pane) > BAR && wide(pane) < widest)
    }

    /// Whether the window is one that only a picture shows.
    pub fn is_only_seen(&self) -> bool {
        !system_reads() && self.window.get().is_some()
    }

    /// Keeps a picture of the window as it is now, for `pictures`.
    pub fn keep_screen(&self) -> bool {
        self.window.get().is_some_and(|(window, _)| {
            autoreleasepool(|_| {
                let picture = still(window).and_then(|image| jpeg(&image));
                picture.is_some_and(|picture| {
                    let mut screens = self.screens.borrow_mut();
                    let new = screens.last() != Some(&picture);
                    if new {
                        screens.push(picture);
                    }
                    new
                })
            })
        })
    }

    /// Adds what stands at a place of the picture to a copy of its window, under the name that
    /// the line gives it, and returns where in the copy it is.
    pub fn spot(&self, snapshot: &mut Snapshot, at: (u16, u16), name: &str) -> Option<usize> {
        let (window, frame) = self.window.get()?;
        let pixels = autoreleasepool(|_| pixels_of(&*capture(window)?))?;
        let scale = pixels.width as f64 / frame.size.width;
        let share = |at: u16, of: usize| f64::from(at) / 1000.0 * of as f64;
        let place = (share(at.0, pixels.width), share(at.1, pixels.height));
        let blocks = pixels.blocks(pixels.whole(), scale);
        let (x, y) = sight::snap(&blocks, place, name, scale).map_or(place, |block| block.middle());
        const HALF: f64 = 6.0;
        let index = snapshot.nodes.len();
        snapshot.nodes.push(Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text(name.to_owned())),
            enabled: true,
            on_screen: true,
            clip: frame,
            frame: CGRect {
                origin: CGPoint {
                    x: frame.origin.x + x / scale - HALF,
                    y: frame.origin.y + y / scale - HALF,
                },
                size: CGSize {
                    width: 2.0 * HALF,
                    height: 2.0 * HALF,
                },
            },
            parent: Some(0),
            end: index + 1,
            drawn: Some(NOTE),
            ..Node::default()
        });
        snapshot.elements.push(snapshot.elements[0].clone());
        snapshot.nodes[0].end = index + 1;
        Some(index)
    }

    fn look(&self, window: u32, frame: CGRect) -> Option<Reading> {
        let image = capture(window)?;
        let pixels = pixels_of(&image)?;
        let print = print(&pixels);
        if let Some((.., reading)) = self
            .last
            .borrow()
            .as_ref()
            .filter(|(of, at, was, _)| (*of, *at, *was) == (window, frame, print))
        {
            return Some(reading.clone());
        }
        let scale = frame.size.width / pixels.width as f64;
        let mut texts = recognise(&image, frame)?;
        texts.retain(|seen| !seen.text.is_empty());
        let edges = pixels.edges((40.0 / scale) as usize);
        let panes = panes(&edges, scale, frame);
        // Only a bar at the side is searched for icons: elsewhere pictures are photographs.
        let icons = panes
            .iter()
            .filter(|(left, right)| right - left <= BAR)
            .flat_map(|&(left, right)| {
                let across = |x: f64| ((x - frame.origin.x) / scale) as usize;
                pixels
                    .marks(
                        across(left) + 2,
                        across(right).saturating_sub(2),
                        (40.0 / scale) as usize,
                    )
                    .into_iter()
                    .map(move |(x, y, width, height)| CGRect {
                        origin: CGPoint {
                            x: frame.origin.x + x as f64 * scale,
                            y: frame.origin.y + y as f64 * scale,
                        },
                        size: CGSize {
                            width: width as f64 * scale,
                            height: height as f64 * scale,
                        },
                    })
            })
            .filter(|icon| {
                (10.0..=56.0).contains(&icon.size.width)
                    && (10.0..=56.0).contains(&icon.size.height)
            })
            .collect::<Vec<_>>();
        // An icon that was taken for a letter is an icon.
        let on = |icon: &CGRect, seen: &Seen| {
            super::contains(icon, super::center(&seen.frame)) && seen.text.chars().count() <= 2
        };
        texts.retain(|seen| !icons.iter().any(|icon| on(icon, seen)));
        let reading = Reading {
            panes,
            texts,
            icons,
        };
        self.last
            .replace(Some((window, frame, print, reading.clone())));
        Some(reading)
    }
}

/// One pixel of so many may differ: a clock or a count that goes on is no effect.
const FEW: usize = 400;

/// The widest bar of icons, in points.
const BAR: f64 = 100.0;

/// The parts of a window between edges that run from its top to its bottom.
fn panes(edges: &[usize], scale: f64, frame: CGRect) -> Vec<(f64, f64)> {
    const NARROWEST: f64 = 40.0;
    let end = frame.origin.x + frame.size.width;
    let mut panes = Vec::new();
    let mut left = frame.origin.x;
    for right in edges
        .iter()
        .map(|&x| frame.origin.x + x as f64 * scale)
        .chain([end])
    {
        if right - left >= NARROWEST {
            panes.push((left, right));
            left = right;
        }
    }
    if let Some(last) = panes.last_mut() {
        last.1 = end;
    }
    if panes.len() > 1 { panes } else { Vec::new() }
}

/// Puts what was seen into the copy after what the app told, in the order that a person reads:
/// part by part from the left, and in each part line by line.
fn add(snapshot: &mut Snapshot, reading: &Reading) {
    let window = snapshot.elements[0].clone();
    let nodes = drawn(&snapshot.nodes[0], snapshot.nodes.len(), reading);
    snapshot
        .elements
        .extend(nodes.iter().map(|_| window.clone()));
    snapshot.nodes.extend(nodes);
    snapshot.nodes[0].end = snapshot.nodes.len();
    snapshot.nodes[0].drawn = Some(NOTE);
}

/// How far over the lower edge of a window the field for a message is pressed, in points.
const FROM_BOTTOM: f64 = 50.0;

fn drawn(window: &Node, first: usize, reading: &Reading) -> Vec<Node> {
    let whole = [(
        window.frame.origin.x,
        window.frame.origin.x + window.frame.size.width,
    )];
    let panes = if reading.panes.is_empty() {
        &whole[..]
    } else {
        &reading.panes[..]
    };
    let mut nodes: Vec<Node> = Vec::new();
    let mut icon = 0;
    for (number, &(left, right)) in panes.iter().enumerate() {
        let inside =
            |frame: &CGRect| (left..right).contains(&(frame.origin.x + frame.size.width / 2.0));
        let icons = reading
            .icons
            .iter()
            .filter(|frame| inside(frame))
            .map(|frame| Seen {
                text: String::new(),
                frame: *frame,
                small: false,
            });
        let mut seen: Vec<Seen> = reading
            .texts
            .iter()
            .filter(|seen| inside(&seen.frame))
            .cloned()
            .chain(icons)
            .collect();
        if seen.is_empty() {
            continue;
        }
        in_lines(&mut seen);
        let widest = panes.iter().all(|pane| pane.1 - pane.0 <= right - left);
        let place = CGPoint {
            x: (left + right) / 2.0,
            y: window.frame.origin.y + window.frame.size.height - FROM_BOTTOM,
        };
        let near = |seen: &Seen| {
            (seen.frame.origin.y + seen.frame.size.height / 2.0 - place.y).abs() < 14.0
                && (seen.frame.origin.x..seen.frame.origin.x + seen.frame.size.width)
                    .contains(&place.x)
        };
        let bottom = widest && !seen.iter().any(near);
        let clip = CGRect {
            origin: CGPoint {
                x: left,
                y: window.frame.origin.y,
            },
            size: CGSize {
                width: right - left,
                height: window.frame.size.height,
            },
        };
        let node = |role: &str, frame: CGRect, parent: usize| Node {
            role: role.into(),
            enabled: true,
            on_screen: true,
            clip,
            frame,
            parent: Some(parent),
            drawn: Some(NOTE),
            ..Node::default()
        };
        let mut parent = 0;
        let pane = nodes.len();
        if panes.len() > 1 {
            parent = first + pane;
            nodes.push(Node {
                title: format!("part {} from the left", number + 1),
                ..node(PANE, clip, 0)
            });
        }
        for seen in seen {
            let end = first + nodes.len() + 1;
            nodes.push(if seen.text.is_empty() {
                icon += 1;
                Node {
                    title: format!("icon {icon}"),
                    end,
                    ..node("AXImage", seen.frame, parent)
                }
            } else {
                Node {
                    value: Some(Value::Text(seen.text)),
                    end,
                    drawn: Some(if seen.small { SMALL } else { NOTE }),
                    ..node("AXStaticText", seen.frame, parent)
                }
            });
        }
        if bottom {
            let end = first + nodes.len() + 1;
            let frame = CGRect {
                origin: CGPoint {
                    x: place.x - 10.0,
                    y: place.y - 10.0,
                },
                size: CGSize {
                    width: 20.0,
                    height: 20.0,
                },
            };
            nodes.push(Node {
                title: BOTTOM.into(),
                end,
                ..node("AXImage", frame, parent)
            });
        }
        if parent > 0 {
            nodes[pane].end = first + nodes.len();
        }
    }
    nodes
}

/// Sorts texts into lines from the top, and each line from the left.
fn in_lines(seen: &mut [Seen]) {
    let middle = |seen: &Seen| seen.frame.origin.y + seen.frame.size.height / 2.0;
    seen.sort_by(|a, b| middle(a).total_cmp(&middle(b)));
    let mut start = 0;
    while start < seen.len() {
        let reach = middle(&seen[start]) + seen[start].frame.size.height / 2.0;
        let end = start
            + seen[start..]
                .iter()
                .take_while(|other| middle(other) < reach)
                .count()
                .max(1);
        seen[start..end].sort_by(|a, b| a.frame.origin.x.total_cmp(&b.frame.origin.x));
        start = end;
    }
}

/// A line of texts as a part of the window shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub text: String,
    middle: f64,
    /// The lower edge of the part cuts the line, or may.
    cut: bool,
    small: bool,
}

impl Row {
    pub fn is_cut(&self) -> bool {
        self.cut
    }
}

/// The name of the widest part when it shows the item of this row of a list already: it has the
/// name of the row as its heading. A press on the row can lead back to the start of what is open,
/// and it can close it.
pub fn shown_already(nodes: &[Node], index: usize) -> Option<String> {
    /// How far below the top of the window a heading stands at most, in points.
    const HEADING: f64 = 70.0;
    let node = &nodes[index];
    let panes: Vec<usize> = (0..nodes.len()).filter(|&at| nodes[at].is(PANE)).collect();
    let wide = |at: usize| nodes[at].frame.size.width;
    let &main = panes
        .iter()
        .max_by(|a, b| wide(**a).total_cmp(&wide(**b)))?;
    let row_pane = node
        .parent
        .filter(|&parent| node.is("AXStaticText") && panes.contains(&parent) && parent < main)?;
    let name = node.value_text()?;
    let name = name.trim();
    // Two rows of one name are two items, as results of a search are.
    let only = (row_pane..nodes[row_pane].end)
        .filter(|&at| {
            nodes[at]
                .value_text()
                .is_some_and(|text| text.trim() == name)
        })
        .count()
        == 1;
    let heads = |text: &str| {
        text.trim().strip_prefix(name).is_some_and(|rest| {
            let rest = rest.trim();
            rest.is_empty()
                || rest.starts_with(['(', '（'])
                    && rest.ends_with([')', '）'])
                    && rest.chars().any(|c| c.is_ascii_digit())
                    && !rest.chars().any(char::is_alphabetic)
        })
    };
    let shown = only
        && !name.is_empty()
        && (main..nodes[main].end)
            .filter(|&at| nodes[at].is("AXStaticText"))
            .filter(|&at| nodes[at].frame.origin.y < nodes[0].frame.origin.y + HEADING)
            .any(|at| nodes[at].value_text().is_some_and(|text| heads(&text)));
    shown.then(|| nodes[main].title.clone())
}

/// The lines that the part of a window shows, from the top.
pub fn rows(nodes: &[Node], pane: usize) -> Vec<Row> {
    const EDGE: f64 = 6.0;
    let clip = if nodes[pane].is(PANE) {
        nodes[pane].frame
    } else {
        nodes[0].frame
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut reach = f64::MIN;
    // The person's own message stands alone on its line at the right.
    let mut own: Vec<bool> = Vec::new();
    for index in (pane..nodes[pane].end)
        .filter(|&index| nodes[index].drawn.is_some() && nodes[index].is("AXStaticText"))
    {
        let node = &nodes[index];
        let Some(text) = node.value_text() else {
            continue;
        };
        let middle = node.frame.origin.y + node.frame.size.height / 2.0;
        let cut =
            node.frame.origin.y + node.frame.size.height > clip.origin.y + clip.size.height - EDGE;
        match rows
            .last_mut()
            .filter(|row| middle < reach && middle >= row.middle - node.frame.size.height)
        {
            Some(row) => {
                row.text = format!("{} {text}", row.text);
                row.cut |= cut;
                row.small |= is_small(node);
                own.pop();
                own.push(false);
            }
            None => {
                reach = middle + node.frame.size.height / 2.0;
                rows.push(Row {
                    text,
                    middle,
                    cut,
                    small: is_small(node),
                });
                own.push(at_right(nodes, index));
            }
        }
    }
    for row in rows
        .iter_mut()
        .zip(own)
        .filter_map(|(row, own)| own.then_some(row))
    {
        row.text.push_str(crate::runner::AT_THE_RIGHT);
    }
    for row in rows.iter_mut().filter(|row| row.small) {
        row.text.push_str(crate::runner::SMALL_PRINT);
    }
    rows
}

/// What a part shows now that it did not show before it was scrolled down. The way that the
/// lines went is told by those that both show, so a line that stands twice in a list is kept
/// twice, and one that stands still, as a heading does, is no news.
pub fn news(before: &[Row], now: &[Row]) -> Vec<Row> {
    const SAME_PLACE: f64 = 3.0;
    let still = |row: &Row| {
        before.iter().any(|was| {
            (was.middle - row.middle).abs() < SAME_PLACE
                && super::select::reads_alike(&was.text, &row.text)
        })
    };
    let went: Vec<f64> = now
        .iter()
        .filter(|row| !still(row))
        .flat_map(|row| {
            before
                .iter()
                .filter(|was| super::select::reads_alike(&was.text, &row.text))
                .map(|was| was.middle - row.middle)
        })
        .filter(|way| *way > SAME_PLACE)
        .collect();
    let votes = |way: f64| {
        went.iter()
            .filter(|other| (**other - way).abs() < SAME_PLACE)
            .count()
    };
    let way = went.iter().copied().max_by_key(|&way| votes(way));
    let stands = |was: &&Row| {
        now.iter().any(|row| {
            (was.middle - row.middle).abs() < SAME_PLACE
                && super::select::reads_alike(&was.text, &row.text)
        })
    };
    let last = before
        .iter()
        .filter(|was| !was.cut && !stands(was))
        .map(|was| was.middle)
        .fold(f64::MIN, f64::max);
    now.iter()
        .filter(|row| !still(row) && way.is_none_or(|way| row.middle + way > last + SAME_PLACE))
        .cloned()
        .collect()
}

/// The least width of a part that can show a chat.
const CHAT: f64 = 320.0;

/// Whether a text stands at the right side of its part, as the person's own messages do in a chat.
pub fn at_right(nodes: &[Node], index: usize) -> bool {
    let node = &nodes[index];
    let Some(pane) = node
        .parent
        .map(|parent| nodes[parent].frame)
        .filter(|_| node.drawn.is_some() && node.is("AXStaticText"))
    else {
        return false;
    };
    if pane.size.width < CHAT {
        return false;
    }
    let before = node.frame.origin.x - pane.origin.x;
    let after = pane.origin.x + pane.size.width - node.frame.origin.x - node.frame.size.width;
    before > 0.15 * pane.size.width && after < 0.5 * before && after < 0.3 * pane.size.width
}

/// How often the window shows the end of a text, letter pair by letter pair: a field shows the
/// end of what was typed, and one letter of it may be misread.
pub fn shows_end(nodes: &[Node], text: &str) -> usize {
    const END: usize = 12;
    let plain = |text: &str| {
        text.to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<Vec<char>>()
    };
    let end = plain(text);
    let end = &end[end.len().saturating_sub(END)..];
    nodes
        .iter()
        .filter_map(Node::value_text)
        .filter(|shown| {
            let shown = plain(shown);
            let pairs = end
                .windows(2)
                .filter(|pair| shown.windows(2).any(|other| other == *pair))
                .count();
            if end.len() < 2 {
                end.iter().all(|c| shown.contains(c))
            } else {
                pairs * 2 > end.len() - 1 || pairs + 1 == shown.len() && pairs >= 3
            }
        })
        .count()
}

/// The words that stand beside a field for a secret.
const SECRETS: &[&str] = &[
    "密码",
    "密碼",
    "验证码",
    "驗證碼",
    "口令",
    "password",
    "passcode",
    "passwort",
    "mot de passe",
    "contraseña",
    "パスワード",
    "비밀번호",
];

pub fn names_a_secret(text: &str) -> bool {
    let text = text.to_lowercase();
    text.chars().count() <= 24 && SECRETS.iter().any(|secret| text.contains(secret))
}

/// Whether a text of the picture names a field for a secret.
pub fn asks_for_secret(nodes: &[Node]) -> bool {
    nodes
        .iter()
        .filter(|node| node.drawn.is_some())
        .filter_map(Node::value_text)
        .any(|text| names_a_secret(&text))
}

/// The picture of one window without its shadow, in the screen's own resolution.
fn capture(window: u32) -> Option<CFRetained<CGImage>> {
    picture(window, 0)
}

/// The same with one pixel for each point, for the person to look at. A window has a picture
/// while others cover it. `None` without the permission to record the screen, which this does
/// not ask for.
pub fn glance(window: u32) -> Option<CFRetained<CGImage>> {
    const NOMINAL_RESOLUTION: u32 = 1 << 4;
    // SAFETY: plain query without arguments.
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return None;
    }
    picture(window, NOMINAL_RESOLUTION)
}

fn picture(window: u32, options: u32) -> Option<CFRetained<CGImage>> {
    const ONLY_THIS_WINDOW: u32 = 1 << 3;
    const WITHOUT_SHADOW: u32 = 1 << 0;
    type Capture = unsafe extern "C-unwind" fn(CGRect, u32, u32, u32) -> *mut CGImage;
    // SAFETY: a lookup by name. The function left the headers of newer SDKs and not the system.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
    let found = NonNull::new(found)?;
    // SAFETY: the symbol is a function with this signature.
    let capture: Capture = unsafe { std::mem::transmute::<*mut c_void, Capture>(found.as_ptr()) };
    let null = CGRect {
        origin: CGPoint {
            x: f64::INFINITY,
            y: f64::INFINITY,
        },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    };
    // SAFETY: plain arguments; the image comes with a +1 retain count.
    let image = unsafe { capture(null, ONLY_THIS_WINDOW, window, WITHOUT_SHADOW | options) };
    // SAFETY: see above.
    NonNull::new(image).map(|image| unsafe { CFRetained::from_raw(image) })
}

/// Whether nothing of a window can be seen: others cover it, or it is minimised or on another
/// desktop. Some apps that draw themselves then keep each press for the moment they are seen.
pub fn is_hidden(window: u32, frame: CGRect) -> bool {
    const ON_SCREEN: u32 = 1 << 0;
    /// So many places across and down are looked at.
    const PLACES: usize = 24;
    let Some(windows) = windows(ON_SCREEN) else {
        return false;
    };
    let number = |of: &Info, key: &str| {
        of.objectForKey(&NSString::from_str(key))?
            .downcast::<NSNumber>()
            .ok()
    };
    let is_it =
        |of: &Info| number(of, "kCGWindowNumber").is_some_and(|number| number.as_u32() == window);
    // From the front to the back.
    let Some(at) = windows.iter().position(|of| is_it(&of)) else {
        return true;
    };
    let above: Vec<CGRect> = windows
        .iter()
        .take(at)
        // Panels that float over all apps, such as our own, are not solid.
        .filter(|of| number(of, "kCGWindowLayer").is_some_and(|layer| layer.as_i64() == 0))
        .filter(|of| number(of, "kCGWindowAlpha").is_some_and(|alpha| alpha.as_f64() > 0.99))
        .filter_map(|of| {
            let bounds = of.objectForKey(&NSString::from_str("kCGWindowBounds"))?;
            let bounds = bounds.downcast::<NSDictionary>().ok()?;
            // SAFETY: the window server keys the bounds of a window by strings.
            let bounds = unsafe { Retained::cast_unchecked::<Info>(bounds) };
            let side = |key: &str| number(&bounds, key).map(|number| number.as_f64());
            Some(CGRect {
                origin: CGPoint {
                    x: side("X")?,
                    y: side("Y")?,
                },
                size: CGSize {
                    width: side("Width")?,
                    height: side("Height")?,
                },
            })
        })
        .collect();
    (0..PLACES * PLACES).all(|place| {
        let share = |at: usize| (at as f64 + 0.5) / PLACES as f64;
        let point = CGPoint {
            x: frame.origin.x + share(place % PLACES) * frame.size.width,
            y: frame.origin.y + share(place / PLACES) * frame.size.height,
        };
        above.iter().any(|over| super::contains(over, point))
    })
}

type Info = NSDictionary<NSString, AnyObject>;

/// What the window server tells of the windows, from the front to the back.
fn windows(options: u32) -> Option<Retained<NSArray<Info>>> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C-unwind" {
        fn CGWindowListCopyWindowInfo(options: u32, window: u32) -> *mut NSArray<Info>;
    }
    // SAFETY: plain arguments; the list comes with a +1 retain count, and each window in it is a
    // dictionary with strings as keys.
    unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(options, 0)) }
}

/// A picture as an argument of a message.
#[repr(transparent)]
struct Picture<'a>(&'a CGImage);

// SAFETY: a transparent wrapper of a pointer to an image, which is what the encoding says.
unsafe impl Encode for Picture<'_> {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

/// The texts of a picture that covers `frame`.
/// The height of a line of print, in pixels, up to which it is often misread: six points on a
/// display with two pixels to the point. Vision's own certainty does not tell: it is as high for
/// lines that it misread.
const SMALL_PIXELS: f64 = 12.5;

/// The note of a node that was read from small print.
const SMALL: &str = "small print";

/// Whether the text of a node was read from small print, such as that in a picture of a message.
pub fn is_small(node: &Node) -> bool {
    node.drawn == Some(SMALL)
}

fn recognise(image: &CGImage, frame: CGRect) -> Option<Vec<Seen>> {
    const SURE: f32 = 0.3;
    let preferred = NSLocale::preferredLanguages();
    let preferred: Vec<String> = (0..preferred.count())
        .map(|at| preferred.objectAtIndex(at).to_string())
        .collect();
    let languages: Vec<_> = languages(&preferred)
        .into_iter()
        .map(NSString::from_str)
        .collect();
    let languages = NSArray::from_retained_slice(&languages);
    // SAFETY: Vision's documented messages with arguments of their types; `perform` runs the
    // request before it returns.
    unsafe {
        let request: Retained<AnyObject> = msg_send![class!(VNRecognizeTextRequest), new];
        let () = msg_send![&request, setRecognitionLevel: 0isize];
        let () = msg_send![&request, setUsesLanguageCorrection: false];
        let () = msg_send![&request, setRecognitionLanguages: &*languages];
        let options = NSDictionary::<NSString, AnyObject>::new();
        let handler: *mut AnyObject = msg_send![class!(VNImageRequestHandler), alloc];
        let handler: *mut AnyObject =
            msg_send![handler, initWithCGImage: Picture(image), options: &*options];
        let handler = Retained::from_raw(handler)?;
        let requests = NSArray::from_retained_slice(std::slice::from_ref(&request));
        let done: bool = msg_send![&handler, performRequests: &*requests, error: std::ptr::null_mut::<*mut AnyObject>()];
        if !done {
            return None;
        }
        let results: Option<Retained<NSArray<AnyObject>>> = msg_send![&request, results];
        let mut texts = Vec::new();
        let mut certain = Vec::new();
        let results = results?;
        for at in 0..results.count() {
            let found = results.objectAtIndex(at);
            let best: Retained<NSArray<AnyObject>> = msg_send![&found, topCandidates: 1usize];
            let Some(best) = best.firstObject() else {
                continue;
            };
            let text: Retained<NSString> = msg_send![&best, string];
            let sure: f32 = msg_send![&best, confidence];
            let part: CGRect = msg_send![&found, boundingBox];
            let text = clean(&text.to_string()).trim().to_owned();
            // The mark of the place in a field comes and goes.
            if matches!(text.as_str(), "|" | "丨" | "I" | "l")
                || sure < SURE
                || sure == SURE && text.chars().count() < 2
            {
                continue;
            }
            // Vision counts from the bottom left, as a share of the picture.
            let place = CGPoint {
                x: frame.origin.x + part.origin.x * frame.size.width,
                y: frame.origin.y + (1.0 - part.origin.y - part.size.height) * frame.size.height,
            };
            let size = CGSize {
                width: part.size.width * frame.size.width,
                height: part.size.height * frame.size.height,
            };
            texts.push(Seen {
                text,
                frame: CGRect {
                    origin: place,
                    size,
                },
                small: part.size.height * CGImage::height(Some(image)) as f64 <= SMALL_PIXELS,
            });
            // A larger text is read more surely than a small one that was read as sure.
            certain.push(f64::from(sure) * 1000.0 + size.height);
        }
        agree(&mut texts, &certain);
        Some(texts)
    }
}

/// The languages to read, the person's first. Each script more costs certainty in the others, so
/// only Chinese and English are read on every Mac.
fn languages(preferred: &[String]) -> Vec<&'static str> {
    const KNOWN: &[(&str, &str)] = &[
        ("zh-hant", "zh-Hant"),
        ("zh-hk", "zh-Hant"),
        ("zh-tw", "zh-Hant"),
        ("zh", "zh-Hans"),
        ("ja", "ja-JP"),
        ("ko", "ko-KR"),
        ("fr", "fr-FR"),
        ("de", "de-DE"),
        ("es", "es-ES"),
        ("it", "it-IT"),
        ("pt", "pt-BR"),
        ("ru", "ru-RU"),
        ("en", "en-US"),
    ];
    let known = |name: &String| {
        KNOWN
            .iter()
            .find(|(start, _)| name.to_lowercase().starts_with(start))
            .map(|(_, language)| *language)
    };
    let mut languages: Vec<&str> = Vec::new();
    for language in preferred
        .iter()
        .filter_map(known)
        .chain(["zh-Hans", "en-US"])
    {
        if !languages.contains(&language)
            && !(language == "zh-Hans" && languages.contains(&"zh-Hant"))
        {
            languages.push(language);
        }
    }
    languages
}

/// Gives a name that stands in the window twice one spelling: two texts of the same length that
/// differ in one letter of four or more are one name, and one of them was misread. A number is
/// never changed for another.
fn agree(texts: &mut [Seen], certain: &[f64]) {
    const LETTERS: usize = 4;
    for at in 0..texts.len() {
        let mine: Vec<char> = texts[at].text.chars().collect();
        let better = (0..texts.len())
            .filter(|&other| certain[other] > certain[at])
            .find(|&other| {
                let theirs: Vec<char> = texts[other].text.chars().collect();
                let apart: Vec<(&char, &char)> =
                    mine.iter().zip(&theirs).filter(|(a, b)| a != b).collect();
                mine.len() >= LETTERS
                    && mine.len() == theirs.len()
                    && matches!(apart[..], [(a, b)] if !a.is_ascii() && !b.is_ascii())
            });
        if let Some(better) = better {
            texts[at].text = texts[better].text.clone();
        }
    }
}

/// Loads the recogniser ahead of need: its first use takes about half a second.
pub fn warm_up() {
    std::thread::spawn(|| {
        autoreleasepool(|_| {
            // SAFETY: takes no arguments.
            if unsafe { CGPreflightScreenCaptureAccess() }
                && let Some(blank) = blank()
            {
                drop(recognise(&blank, CGRect::default()));
            }
        });
    });
}

fn blank() -> Option<CFRetained<CGImage>> {
    use objc2_core_graphics::{CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace};
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: Core Graphics allocates the memory of the bitmap itself. 5: alpha that is skipped, first.
    let context =
        unsafe { CGBitmapContextCreate(std::ptr::null_mut(), 64, 64, 8, 0, Some(&space), 5) }?;
    CGBitmapContextCreateImage(Some(&context))
}

fn pixels_of(image: &CGImage) -> Option<Pixels> {
    let image = Some(image);
    let (width, height, row) = (
        CGImage::width(image),
        CGImage::height(image),
        CGImage::bytes_per_row(image),
    );
    let bytes = CGDataProvider::data(CGImage::data_provider(image).as_deref())?.to_vec();
    (CGImage::bits_per_pixel(image) == 32 && width > 0 && bytes.len() >= row * height).then_some(
        Pixels {
            bytes,
            width,
            height,
            row,
        },
    )
}

fn print(pixels: &Pixels) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(&pixels.bytes);
    hasher.finish()
}

/// Whether macOS reads the texts of a picture too. The model sees the picture in any case.
pub fn system_reads() -> bool {
    !std::env::var("BAKADIVE_READER").is_ok_and(|reader| reader == "model")
}

/// The window once it shows the same twice, or after a moment: a model is not shown the middle
/// of an animation.
fn still(window: u32) -> Option<CFRetained<CGImage>> {
    const LOOKS: usize = 8;
    let state = |image: &CGImage| pixels_of(image).map(|pixels| print(&pixels));
    let mut image = capture(window)?;
    let mut was = state(&image)?;
    for _ in 0..LOOKS {
        std::thread::sleep(std::time::Duration::from_millis(50));
        image = capture(window)?;
        let now = state(&image)?;
        if now == was {
            break;
        }
        was = now;
    }
    Some(image)
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(
        data: *mut c_void,
        kind: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGImageDestinationAddImage(to: *mut c_void, image: *const CGImage, options: *const c_void);
    fn CGImageDestinationFinalize(to: *mut c_void) -> bool;
}

/// The picture as a JPEG file, no side longer than a model makes use of.
fn jpeg(image: &CGImage) -> Option<Vec<u8>> {
    use objc2_core_foundation::{CFMutableData, CFString};
    use objc2_foundation::NSNumber;
    const LONGEST: i32 = 2048;
    let limit: Retained<NSDictionary<NSString, NSNumber>> = NSDictionary::from_slices(
        &[&*NSString::from_str("kCGImageDestinationImageMaxPixelSize")],
        &[&*NSNumber::new_i32(LONGEST)],
    );
    let data = CFMutableData::new(None, 0)?;
    let kind = CFString::from_static_str("public.jpeg");
    // SAFETY: ImageIO's documented calls with live objects of their types; the destination is
    // released once, here.
    unsafe {
        let to = CGImageDestinationCreateWithData(
            CFRetained::as_ptr(&data).as_ptr().cast(),
            CFRetained::as_ptr(&kind).as_ptr().cast(),
            1,
            std::ptr::null(),
        );
        let to = NonNull::new(to)?;
        let to = CFRetained::from_raw(to.cast::<objc2_core_foundation::CFType>());
        let raw: *mut c_void = CFRetained::as_ptr(&to).as_ptr().cast();
        CGImageDestinationAddImage(raw, image, Retained::as_ptr(&limit).cast());
        CGImageDestinationFinalize(raw).then(|| data.to_vec())
    }
}

impl Pixels {
    /// Where the ground changes from one column to the next in most lines below `top`.
    pub(super) fn edges(&self, top: usize) -> Vec<usize> {
        const LINES: usize = 160;
        const MOST_LINES: f64 = 0.7;
        const APART: usize = 16;
        let step = (self.height.saturating_sub(top) / LINES).max(1);
        let lines: Vec<usize> = (top..self.height).step_by(step).collect();
        let mut edges: Vec<usize> = Vec::new();
        for x in 1..self.width {
            let change = lines
                .iter()
                .filter(|&&y| differ(self.at(x - 1, y), self.at(x, y), 6))
                .count();
            if change as f64 >= MOST_LINES * lines.len() as f64
                && edges.last().is_none_or(|last| x - last > APART)
            {
                edges.push(x);
            }
        }
        edges
    }

    /// The marks on the ground of a narrow part, one under the other: left, top, width, height.
    pub(super) fn marks(
        &self,
        left: usize,
        right: usize,
        top: usize,
    ) -> Vec<(usize, usize, usize, usize)> {
        /// Lines of ground that part two marks.
        const GAP: usize = 8;
        if right <= left {
            return Vec::new();
        }
        let mut marks: Vec<(usize, usize, usize, usize)> = Vec::new();
        for y in top..self.height {
            let ground = self.at(left, y);
            let mut on = (left..right).filter(|&x| differ(ground, self.at(x, y), 24));
            let Some(first) = on.next() else { continue };
            let last = on.next_back().unwrap_or(first);
            match marks.last_mut().filter(|mark| y - (mark.1 + mark.3) < GAP) {
                Some(mark) => {
                    let end = (mark.0 + mark.2).max(last + 1);
                    mark.0 = mark.0.min(first);
                    mark.2 = end - mark.0;
                    mark.3 = y + 1 - mark.1;
                }
                None => marks.push((first, y, last + 1 - first, 1)),
            }
        }
        marks
    }
}

fn differ(a: [u8; 3], b: [u8; 3], least: u32) -> bool {
    a.iter()
        .zip(b)
        .map(|(a, b)| u32::from(a.abs_diff(b)))
        .sum::<u32>()
        >= least
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        CGRect {
            origin: CGPoint { x, y },
            size: CGSize { width, height },
        }
    }

    fn seen(text: &str, x: f64, y: f64) -> Seen {
        Seen {
            text: text.into(),
            frame: rect(x, y, 14.0 * text.chars().count() as f64, 16.0),
            small: false,
        }
    }

    fn window() -> Node {
        Node {
            role: "AXWindow".into(),
            frame: rect(100.0, 50.0, 900.0, 600.0),
            on_screen: true,
            end: 1,
            ..Node::default()
        }
    }

    #[test]
    fn a_chat_that_is_open_is_told_by_its_heading_and_small_print_is_marked() {
        let shown = |heading: &str, second: &str| {
            let reading = Reading {
                panes: vec![(100.0, 160.0), (160.0, 400.0), (400.0, 1000.0)],
                texts: vec![
                    seen("Core", 200.0, 120.0),
                    seen(second, 200.0, 190.0),
                    seen(heading, 420.0, 66.0),
                    Seen {
                        small: true,
                        ..seen("Core", 420.0, 300.0)
                    },
                ],
                icons: Vec::new(),
            };
            let mut nodes = vec![window()];
            nodes.extend(drawn(&window(), 1, &reading));
            nodes
        };
        let row = |nodes: &[Node]| {
            (0..nodes.len())
                .find(|&at| nodes[at].value_text().as_deref() == Some("Core"))
                .unwrap()
        };
        for (heading, second, open) in [
            ("Core", "Li", true),
            ("Core （31）", "Li", true),
            ("Core (ops)", "Li", false),
            ("Li", "Li", false),
            ("Core", "Core", false),
        ] {
            let nodes = shown(heading, second);
            assert_eq!(
                shown_already(&nodes, row(&nodes)).is_some(),
                open,
                "{heading} {second}"
            );
        }
        let nodes = shown("Core", "Li");
        let main = (0..nodes.len()).rfind(|&at| nodes[at].is(PANE)).unwrap();
        let texts: Vec<String> = rows(&nodes, main).into_iter().map(|row| row.text).collect();
        assert_eq!(texts, ["Core", "Core (small print, may be misread)"]);
    }

    #[test]
    fn a_window_that_tells_next_to_nothing_is_hollow_and_a_document_or_a_page_is_not() {
        let node = |role: &str, title: &str, frame| Node {
            role: role.into(),
            title: title.into(),
            frame,
            on_screen: true,
            ..Node::default()
        };
        let close = Node {
            subrole: "AXCloseButton".into(),
            ..node("AXButton", "", rect(100.0, 50.0, 14.0, 14.0))
        };
        let title = node("AXStaticText", "Chat", rect(500.0, 55.0, 60.0, 16.0));
        assert!(is_hollow(&[window(), close.clone(), title.clone()]));
        assert!(!is_hollow(&[
            window(),
            close.clone(),
            node("AXTextArea", "", rect(100.0, 80.0, 900.0, 570.0))
        ]));
        assert!(!is_hollow(&[
            window(),
            close,
            title.clone(),
            node("AXWebArea", "", rect(100.0, 80.0, 0.0, 0.0))
        ]));
        let mut told = vec![window()];
        told.extend((0..7).map(|_| title.clone()));
        assert!(!is_hollow(&told));
    }

    #[test]
    fn what_was_seen_stands_part_by_part_and_line_by_line() {
        let reading = Reading {
            panes: vec![(100.0, 160.0), (160.0, 400.0), (400.0, 1000.0)],
            texts: vec![
                seen("10:24", 350.0, 101.0),
                seen("later", 440.0, 300.0),
                seen("Family", 220.0, 100.0),
                seen("first", 440.0, 90.0),
                seen("mine", 900.0, 200.0),
            ],
            icons: vec![rect(118.0, 110.0, 24.0, 22.0)],
        };
        let nodes = [vec![window()], drawn(&window(), 1, &reading)].concat();
        let says: Vec<String> = nodes[1..]
            .iter()
            .map(|node| node.value_text().unwrap_or_else(|| node.name().to_owned()))
            .collect();
        assert_eq!(
            says,
            [
                "part 1 from the left",
                "icon 1",
                "part 2 from the left",
                "Family",
                "10:24",
                "part 3 from the left",
                "first",
                "mine",
                "later",
                BOTTOM
            ]
        );
        assert_eq!((nodes[1].end, nodes[3].end, nodes[6].end), (3, 6, 11));
        assert_eq!((nodes[4].parent, nodes[6].parent), (Some(3), Some(0)));
        let right: Vec<usize> = (0..nodes.len())
            .filter(|&index| at_right(&nodes, index))
            .collect();
        assert_eq!(right, [8]);
    }

    #[test]
    fn a_list_that_is_read_over_several_screens_gives_each_line_once() {
        let row = |text: &str, middle: f64| Row {
            text: text.into(),
            middle,
            cut: false,
            small: false,
        };
        let first = [
            row("Official accounts", 20.0),
            row("Tiger Sniff 10:24", 100.0),
            row("An era ends", 120.0),
            row("Local guide 9:10", 180.0),
            Row {
                cut: true,
                ..row("Ha1f a li", 200.0)
            },
        ];
        let second = [
            row("Official accounts", 20.0),
            row("An era ends.", 60.0),
            row("Local guide 9:10", 120.0),
            row("Half a line", 140.0),
            row("Local guide 9:10", 200.0),
        ];
        let texts = |rows: Vec<Row>| rows.into_iter().map(|row| row.text).collect::<Vec<_>>();
        assert_eq!(
            texts(news(&first, &second)),
            ["Half a line", "Local guide 9:10"]
        );
        assert!(news(&second, &second).is_empty());
    }

    #[test]
    fn typed_text_is_found_by_its_end_though_a_letter_was_misread() {
        let said = |text: &str| Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text(text.into())),
            ..Node::default()
        };
        let nodes = [said("我明天晩到十分钟"), said("发送（S）"), said("在的")];
        assert_eq!(shows_end(&nodes, "我明天晚到十分钟\n"), 1);
        assert_eq!(shows_end(&nodes, "收到，谢谢"), 0);
        assert_eq!(shows_end(&nodes, "在的"), 1);
    }

    #[test]
    fn the_persons_languages_are_read_first_and_chinese_in_one_script() {
        let of = |names: &[&str]| {
            languages(
                &names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(of(&["zh-Hans-CN", "en-CN"]), ["zh-Hans", "en-US"]);
        assert_eq!(of(&["ja-JP"]), ["ja-JP", "zh-Hans", "en-US"]);
        assert_eq!(of(&["zh-Hant-HK", "en-HK"]), ["zh-Hant", "en-US"]);
    }

    #[test]
    fn a_name_that_was_read_two_ways_gets_the_spelling_of_the_surer_reading_and_a_number_keeps_its_own()
     {
        let mut texts = vec![
            seen("周未爬山群", 0.0, 0.0),
            seen("周末爬山群", 0.0, 40.0),
            seen("10:24", 0.0, 80.0),
            seen("10:21", 0.0, 120.0),
        ];
        agree(&mut texts, &[300.0, 1000.0, 300.0, 1000.0]);
        let says: Vec<&str> = texts.iter().map(|seen| seen.text.as_str()).collect();
        assert_eq!(says, ["周末爬山群", "周末爬山群", "10:24", "10:21"]);
    }

    #[test]
    fn parts_and_icons_are_told_by_their_ground() {
        // A bar 80 wide with two icons, and a part beside it with a word.
        let (width, height) = (400, 300);
        let mut bytes = vec![255u8; width * height * 4];
        let mut fill = |x: std::ops::Range<usize>, y: std::ops::Range<usize>, grey: u8| {
            y.for_each(|y| {
                x.clone()
                    .for_each(|x| bytes[(y * width + x) * 4..][..3].fill(grey))
            })
        };
        fill(0..80, 0..300, 220);
        fill(28..52, 60..84, 20);
        fill(28..52, 120..144, 20);
        fill(200..260, 100..112, 0);
        let pixels = Pixels {
            bytes,
            width,
            height,
            row: width * 4,
        };
        assert_eq!(pixels.edges(0), [80]);
        assert_eq!(
            pixels.marks(2, 78, 0),
            [(28, 60, 24, 24), (28, 120, 24, 24)]
        );
        assert_eq!(
            panes(&[80], 0.5, rect(10.0, 0.0, 200.0, 150.0)),
            [(10.0, 50.0), (50.0, 210.0)]
        );
    }
}
