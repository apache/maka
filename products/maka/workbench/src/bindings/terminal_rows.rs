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

//! Dirty-row canvas slot placement so scrolling repaints only changed rows.

use super::terminal_paint::RowPaint;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub(super) struct Drawn {
    pub paint: Rc<RowPaint>,
    key: u64,
}

impl Drawn {
    pub(super) fn new(paint: Rc<RowPaint>) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        paint.dim_overlay.hash(&mut h);
        for t in &paint.texts {
            (
                t.col, t.cells, &t.text, t.fg.r, t.fg.g, t.fg.b, t.bold, t.italic,
            )
                .hash(&mut h);
        }
        for &(col, cells, c) in &paint.bgs {
            (col, cells, c.r, c.g, c.b).hash(&mut h);
        }
        for d in &paint.decorations {
            (
                d.col,
                d.cells,
                d.color.r,
                d.color.g,
                d.color.b,
                d.underline as u8,
            )
                .hash(&mut h);
        }
        for b in &paint.boxes {
            (b.col, b.c, b.color.r, b.color.g, b.color.b).hash(&mut h);
        }
        Self {
            key: h.finish(),
            paint,
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.key == other.key
            && (Rc::ptr_eq(&self.paint, &other.paint) || self.paint.draws_as(&other.paint))
    }

    fn blank(&self) -> bool {
        self.paint.texts.is_empty()
            && self.paint.bgs.is_empty()
            && self.paint.decorations.is_empty()
            && self.paint.boxes.is_empty()
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Placement {
    pub shift: i64,
    pub from: Vec<Option<usize>>,
}

pub(super) fn place(old: &[Drawn], new: &[Drawn]) -> Placement {
    let shift = compute_shift(old, new);
    let mut from = vec![None; new.len()];
    let mut taken = vec![false; old.len()];
    let mut rest = Vec::new();

    for (y, row) in new.iter().enumerate() {
        match usize::try_from(y as i64 + shift) {
            Ok(i) if i < old.len() && old[i].same(row) => {
                taken[i] = true;
                from[y] = Some(i);
            }
            _ => rest.push(y),
        }
    }
    if rest.is_empty() {
        return Placement { shift, from };
    }

    let mut equal: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, row) in old.iter().enumerate().rev() {
        if !taken[i] {
            equal.entry(row.key).or_default().push(i);
        }
    }
    rest.retain(|&y| {
        let Some(list) = equal.get_mut(&new[y].key) else {
            return true;
        };
        let Some(at) = list.iter().rposition(|&i| old[i].same(&new[y])) else {
            return true;
        };
        let i = list.remove(at);
        taken[i] = true;
        from[y] = Some(i);
        false
    });

    rest.retain(|&y| match usize::try_from(y as i64 + shift) {
        Ok(i) if i < old.len() && !taken[i] => {
            taken[i] = true;
            from[y] = Some(i);
            false
        }
        _ => true,
    });

    let mut free = (0..old.len()).filter(|&i| !taken[i]);
    for y in rest {
        from[y] = free.next();
    }
    Placement { shift, from }
}

fn compute_shift(old: &[Drawn], new: &[Drawn]) -> i64 {
    if old.len() == new.len() && old.iter().zip(new).all(|(a, b)| a.same(b)) {
        return 0;
    }
    let mut at: HashMap<u64, Option<usize>> = HashMap::new();
    for (i, row) in old.iter().enumerate().filter(|(_, r)| !r.blank()) {
        at.entry(row.key)
            .and_modify(|e| *e = None)
            .or_insert(Some(i));
    }
    let mut votes: HashMap<i64, usize> = HashMap::new();
    for (y, row) in new.iter().enumerate() {
        if let Some(Some(i)) = at.get(&row.key) {
            *votes.entry(*i as i64 - y as i64).or_default() += 1;
        }
    }
    votes
        .into_iter()
        .max_by_key(|&(d, n)| (n, -d.abs(), d))
        .map_or(0, |(d, _)| d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::terminal_paint::{Rgb, TextRun};

    fn row(text: &str) -> Drawn {
        Drawn::new(Rc::new(RowPaint {
            bgs: Vec::new(),
            texts: vec![TextRun {
                col: 0,
                cells: text.len() as u16,
                text: text.to_owned(),
                fg: Rgb {
                    r: 200,
                    g: 200,
                    b: 200,
                },
                bold: false,
                italic: false,
                centred: false,
            }],
            decorations: Vec::new(),
            boxes: Vec::new(),
            dim_overlay: false,
            plain_text: text.to_owned(),
        }))
    }

    #[test]
    fn scrolling_reuses_unchanged_rows_with_shift() {
        let old = vec![row("line 0"), row("line 1"), row("line 2"), row("line 3")];
        let new = vec![row("line 1"), row("line 2"), row("line 3"), row("line 4")];
        let p = place(&old, &new);
        assert_eq!(p.shift, 1);
        assert_eq!(p.from[0], Some(1));
        assert_eq!(p.from[1], Some(2));
        assert_eq!(p.from[2], Some(3));
        assert_eq!(p.from[3], Some(0));
    }
}
