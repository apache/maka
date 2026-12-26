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

use std::{collections::BTreeSet, time::Instant};

/// Paired tool intervals share one clock, including when multiple tools run concurrently.
#[derive(Default)]
pub(crate) struct ToolIntervals {
    open: BTreeSet<String>,
    since: u64,
    waited: u64,
    incomplete: bool,
}

impl ToolIntervals {
    pub(crate) fn start(&mut self, id: &str, at: Option<u64>) {
        if self.open.is_empty() {
            match at {
                Some(at) => self.since = at,
                None => self.incomplete = true,
            }
        }
        self.open.insert(id.to_owned());
    }

    pub(crate) fn end(&mut self, id: &str, at: Option<u64>) {
        if !self.open.remove(id) {
            self.incomplete = true;
        } else if self.open.is_empty() {
            match at
                .and_then(|end| end.checked_sub(self.since))
                .and_then(|ms| self.waited.checked_add(ms))
            {
                Some(total) => self.waited = total,
                None => self.incomplete = true,
            }
        }
    }

    pub(crate) fn unmeasured_tool(&mut self) {
        self.incomplete = true;
    }

    pub(crate) fn model_ms(&self, total: u64) -> Option<u64> {
        if self.incomplete || !self.open.is_empty() {
            return None;
        }
        total.checked_sub(self.waited).filter(|ms| *ms > 0)
    }

    pub(crate) fn snapshot_model_ms(&self, now: u64) -> Option<u64> {
        if self.incomplete {
            return None;
        }
        let waited = if self.open.is_empty() {
            self.waited
        } else {
            let active = now.checked_sub(self.since)?;
            self.waited.checked_add(active)?
        };
        now.checked_sub(waited).filter(|ms| *ms > 0)
    }
}

pub(crate) struct ModelTime {
    start: Instant,
    waits: ToolIntervals,
    finished: BTreeSet<String>,
}

impl ModelTime {
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
            waits: ToolIntervals::default(),
            finished: BTreeSet::new(),
        }
    }
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    pub(crate) fn tool_started(&mut self, id: &str) {
        self.waits.start(id, Some(self.now()));
    }
    pub(crate) fn tool_finished(&mut self, id: &str) {
        self.waits.end(id, Some(self.now()));
    }
    pub(crate) fn observe_tool(&mut self, id: &str, terminal: bool) {
        if terminal {
            if self.waits.open.contains(id) {
                self.tool_finished(id);
            }
            self.finished.insert(id.to_owned());
        } else if !self.finished.contains(id) && !self.waits.open.contains(id) {
            self.tool_started(id);
        }
    }
    pub(crate) fn unmeasured_tool(&mut self) {
        self.waits.unmeasured_tool();
    }
    pub(crate) fn millis(&self) -> Option<u64> {
        self.waits.model_ms(self.now())
    }
    pub(crate) fn snapshot_millis(&self) -> Option<u64> {
        self.waits.snapshot_model_ms(self.now())
    }
}

#[cfg(test)]
mod tests {
    use super::ToolIntervals;

    #[test]
    fn snapshot_deducts_open_tool_window_without_relaxing_terminal_model_ms() {
        let mut intervals = ToolIntervals::default();
        intervals.start("t1", Some(30));
        assert_eq!(intervals.model_ms(80), None);
        assert_eq!(intervals.snapshot_model_ms(80), Some(30));
        intervals.end("t1", Some(100));
        assert_eq!(intervals.model_ms(140), Some(70));
        intervals.start("t2", Some(140));
        assert_eq!(intervals.model_ms(190), None);
        assert_eq!(intervals.snapshot_model_ms(190), Some(70));
        intervals.unmeasured_tool();
        assert_eq!(intervals.snapshot_model_ms(220), None);
    }
}
