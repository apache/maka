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
use super::{executor_cache::ExecutorViewPair, sql::bind_u64, *};
use maka_agent_facts::{
    history_snapshot::SnapshotPosition,
    tool_call::{ToolHistoryStage, ToolStageReducer, ToolStageResolution},
};
use rusqlite::params;
use std::collections::{BTreeMap, btree_map::Entry};
use tokio_util::sync::CancellationToken;

pub(super) type Resolution = ToolStageResolution<SnapshotPosition>;
pub(super) type Resolutions = BTreeMap<String, Resolution>;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub through: i64,
    pub admission: i64,
}

pub(super) struct Request {
    pub ids: Vec<String>,
    pub admission: u64,
    pub stop: CancellationToken,
    pub runs: BTreeMap<RunId, ExecutorViewPair>,
}

pub(super) struct Runs {
    seeded: BTreeMap<RunId, ExecutorViewPair>,
    loaded: Vec<(RunId, ExecutorViewPair)>,
}

pub(super) struct Output {
    pub resolutions: Resolutions,
    pub loaded: Vec<(RunId, ExecutorViewPair)>,
}

impl Request {
    pub(super) fn empty(self) -> Output {
        Output {
            resolutions: self
                .ids
                .into_iter()
                .map(|id| (id, ToolStageReducer::default().finish()))
                .collect(),
            loaded: Vec::new(),
        }
    }

    pub(super) fn resolve(
        self,
        c: &Connection,
        sql: &str,
        source: &dyn rusqlite::ToSql,
        through: u64,
        mut executor: impl FnMut(
            &mut Runs,
            &str,
            Bounds,
            &CancellationToken,
        ) -> Result<Option<Resolution>, StoreError>,
        mut stage: impl FnMut(
            &rusqlite::Row<'_>,
            &str,
        )
            -> Result<Option<(SnapshotPosition, ToolHistoryStage)>, StoreError>,
    ) -> Result<Output, StoreError> {
        let mut statement = c.prepare_cached(sql)?;
        let bounds = Bounds {
            through: bind_u64(through)?,
            admission: bind_u64(self.admission)?,
        };
        let mut resolutions = BTreeMap::new();
        let mut runs = Runs {
            seeded: self.runs,
            loaded: Vec::new(),
        };
        for id in self.ids {
            check_cancelled(&self.stop)?;
            if let Some(resolved) = executor(&mut runs, &id, bounds, &self.stop)? {
                resolutions.insert(id, resolved);
                continue;
            }
            let mut rows =
                statement.query(params![source, id, bounds.through, bounds.admission])?;
            let mut reducer = ToolStageReducer::default();
            while !reducer.is_collision() {
                check_cancelled(&self.stop)?;
                let Some(row) = rows.next()? else { break };
                if let Some((position, stage)) = stage(row, &id)? {
                    reducer.observe(position, Some(stage));
                }
            }
            resolutions.insert(id, reducer.finish());
        }
        Ok(Output {
            resolutions,
            loaded: runs.loaded,
        })
    }
}

pub(super) fn check_cancelled(stop: &CancellationToken) -> Result<(), StoreError> {
    if stop.is_cancelled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "agent_history_cancelled",
        )
        .into());
    }
    Ok(())
}

pub(super) fn executor_positions(
    runs: &mut Runs,
    run: RunId,
    id: &str,
    load: impl FnOnce() -> Result<ExecutorViewPair, StoreError>,
    mut position: impl FnMut((u64, FactId)) -> Result<SnapshotPosition, StoreError>,
) -> Result<Resolution, StoreError> {
    let (_, transcript) = match runs.seeded.entry(run) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let pair = load()?;
            runs.loaded.push((run, pair.clone()));
            entry.insert(pair)
        }
    };
    Ok(match transcript.tool_stages(id) {
        Some(ToolStageResolution::Collision) => ToolStageResolution::Collision,
        Some(ToolStageResolution::Resolved { call, winner }) => ToolStageResolution::Resolved {
            call: call.map(&mut position).transpose()?,
            winner: winner.map(position).transpose()?,
        },
        None => ToolStageResolution::Resolved {
            call: None,
            winner: None,
        },
    })
}
