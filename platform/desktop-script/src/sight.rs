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

//! The pixels of a window's picture. A model that is shown the picture tells about where a thing
//! stands; the pixels tell where exactly, so that a press lands on it.

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl Area {
    pub fn middle(&self) -> (f64, f64) {
        (
            (self.left + self.right) as f64 / 2.0,
            (self.top + self.bottom) as f64 / 2.0,
        )
    }
}

/// A picture with four bytes to a pixel.
pub struct Pixels {
    pub bytes: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// The bytes of one line.
    pub row: usize,
}

impl Pixels {
    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let at = y * self.row + x * 4;
        [self.bytes[at], self.bytes[at + 1], self.bytes[at + 2]]
    }

    /// How many pixels a person would see to differ from `before`.
    pub fn changed(&self, before: &Pixels) -> usize {
        self.changed_in(before, self.whole())
    }

    /// The same in one part of the picture.
    pub fn changed_in(&self, before: &Pixels, part: Area) -> usize {
        const SEEN: u32 = 24;
        if (self.width, self.height) != (before.width, before.height) {
            return self.width * self.height;
        }
        (part.top..part.bottom.min(self.height))
            .map(|y| {
                let line = |of: &Pixels| y * of.row..y * of.row + of.width * 4;
                if self.bytes[line(self)] == before.bytes[line(before)] {
                    return 0;
                }
                (part.left..part.right.min(self.width))
                    .filter(|&x| apart(self.at(x, y), before.at(x, y)) > SEEN)
                    .count()
            })
            .sum()
    }

    pub fn whole(&self) -> Area {
        Area {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    /// The lines of print and the marks inside `area`: connected ink, where letters that stand
    /// up to a letter's width apart are one. `scale` is the pixels to a point.
    pub fn blocks(&self, area: Area, scale: f64) -> Vec<Area> {
        /// Points to a cell of the coarse grid that is searched.
        const CELL: f64 = 2.0;
        /// Cells without ink that part two texts on a line.
        const GAP: usize = 5;
        const INK: u32 = 90;
        let cell = ((CELL * scale) as usize).max(1);
        let columns = (area.right - area.left).div_ceil(cell);
        let lines = (area.bottom - area.top).div_ceil(cell);
        let mut ink = vec![false; columns * lines];
        for y in area.top + 1..area.bottom {
            for x in area.left + 1..area.right {
                let here = self.at(x, y);
                if apart(here, self.at(x - 1, y)) > INK || apart(here, self.at(x, y - 1)) > INK {
                    ink[(y - area.top) / cell * columns + (x - area.left) / cell] = true;
                }
            }
        }
        for line in ink.chunks_mut(columns) {
            let mut last: Option<usize> = None;
            for x in 0..columns {
                if !line[x] {
                    continue;
                }
                if let Some(last) = last.filter(|last| x - last <= GAP) {
                    line[last..x].fill(true);
                }
                last = Some(x);
            }
        }
        let mut blocks = Vec::new();
        let mut queue = Vec::new();
        for start in 0..ink.len() {
            if !ink[start] {
                continue;
            }
            ink[start] = false;
            queue.push(start);
            let (mut left, mut top, mut right, mut bottom) = (columns, lines, 0, 0);
            while let Some(at) = queue.pop() {
                let (x, y) = (at % columns, at / columns);
                (left, top) = (left.min(x), top.min(y));
                (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
                let near = [
                    (x > 0).then(|| at - 1),
                    (x + 1 < columns).then_some(at + 1),
                    (y > 0).then(|| at - columns),
                    (y + 1 < lines).then_some(at + columns),
                ];
                for next in near.into_iter().flatten() {
                    if ink[next] {
                        ink[next] = false;
                        queue.push(next);
                    }
                }
            }
            blocks.push(Area {
                left: area.left + left * cell,
                top: area.top + top * cell,
                right: (area.left + right * cell).min(area.right),
                bottom: (area.top + bottom * cell).min(area.bottom),
            });
        }
        blocks
    }
}

fn apart(a: [u8; 3], b: [u8; 3]) -> u32 {
    a.iter().zip(b).map(|(a, b)| u32::from(a.abs_diff(b))).sum()
}

/// The print or the mark that is meant by a place in the picture and a name: the one that holds
/// the place, or else the nearest one, where one about as wide as the name comes first. `None`
/// when nothing stands near: the place itself is meant then.
pub fn snap(blocks: &[Area], place: (f64, f64), name: &str, scale: f64) -> Option<Area> {
    /// How far off a model's place is at most, in points.
    const FAR: f64 = 26.0;
    /// The height of a mark that a press is for, in points. What is higher is a photograph or a frame.
    const HIGHEST: f64 = 60.0;
    let off = |at: f64, from: usize, to: usize| (from as f64 - at).max(at - to as f64).max(0.0);
    blocks
        .iter()
        .filter_map(|block| {
            let height = (block.bottom - block.top) as f64;
            if !(5.0 * scale..=HIGHEST * scale).contains(&height) {
                return None;
            }
            let across = off(place.0, block.left, block.right) / scale;
            let down = off(place.1, block.top, block.bottom) / scale;
            let far = across.hypot(down);
            let width = letters(name) * height.min(18.0 * scale);
            let unlike = ((block.right - block.left) as f64 / width).ln().abs();
            (far <= FAR).then_some((far + 6.0 * unlike, *block))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, block)| block)
}

/// The width of a text in letters as wide as they are high.
fn letters(text: &str) -> f64 {
    text.chars()
        .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
        .sum::<f64>()
        .max(0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(width: usize, height: usize) -> Pixels {
        Pixels {
            bytes: vec![255; width * height * 4],
            width,
            height,
            row: width * 4,
        }
    }

    /// Print: strokes two pixels wide with two between them.
    fn print(pixels: &mut Pixels, area: Area) {
        for y in area.top..area.bottom {
            for x in (area.left..area.right).filter(|x| x % 4 < 2) {
                let at = y * pixels.row + x * 4;
                pixels.bytes[at..at + 3].fill(0);
            }
        }
    }

    fn area(left: usize, top: usize, right: usize, bottom: usize) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_text_gets_the_place_of_its_print_and_not_of_the_print_beside_it() {
        let mut pixels = blank(400, 200);
        let (name, time, line) = (
            area(20, 20, 84, 36),
            area(300, 20, 340, 36),
            area(20, 44, 180, 58),
        );
        for part in [name, time, line] {
            print(&mut pixels, part);
        }
        let blocks = pixels.blocks(pixels.whole(), 1.0);
        assert_eq!(blocks.len(), 3);
        let near = |place, name| snap(&blocks, place, name, 1.0).map(|block| block.middle());
        let close = |found: Option<(f64, f64)>, print: Area| {
            let ((x, y), (at, line)) = (found.unwrap(), print.middle());
            (x - at).abs() < 4.0 && (y - line).abs() < 4.0
        };
        assert!(close(near((40.0, 38.0), "周末爬山"), name));
        assert!(close(near((60.0, 41.0), "那就九点地铁口见吧好"), line));
        assert!(close(near((322.0, 30.0), "10:02"), time));
        assert_eq!(near((240.0, 150.0), "发送"), None);
    }
}
