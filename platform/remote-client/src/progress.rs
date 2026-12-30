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

use std::{cell::RefCell, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DialStage {
    WebSocket,
    Ticket,
    Endpoint,
    Route,
    PairInfo,
    Redeem,
    Channel,
    SendConnect,
    WaitConnected,
    Validate,
}

// The scope encloses the dial timeout, not vice versa. A timeout drops the
// inner future but leaves the caller its progress, even across concurrent dials.
struct Progress {
    current: DialStage,
    direct: Option<bool>,
    since: Instant,
    completed: Vec<(DialStage, u128)>,
}

impl Progress {
    fn finish(&mut self, now: Instant) {
        self.completed
            .push((self.current, (now - self.since).as_millis()));
    }
}

tokio::task_local! {
    static CURRENT: RefCell<Progress>;
}

impl DialStage {
    pub(crate) fn enter(self) {
        let _ = CURRENT.try_with(|cell| {
            let mut progress = cell.borrow_mut();
            if progress.current != self {
                let now = Instant::now();
                progress.finish(now);
                progress.current = self;
                progress.since = now;
            }
        });
    }

    pub(crate) fn note_path(link: &crate::link::Link) {
        let _ = CURRENT.try_with(|cell| {
            cell.borrow_mut().direct = link.path_summary().map(|p| p.direct);
        });
    }

    pub async fn observe<F: Future>(self, dial: F) -> (F::Output, Vec<(Self, u128)>, Option<bool>) {
        let start = Progress {
            current: self,
            direct: None,
            since: Instant::now(),
            completed: Vec::new(),
        };
        CURRENT
            .scope(RefCell::new(start), async {
                let result = dial.await;
                let (timings, direct) = CURRENT.with(|cell| {
                    let mut progress = cell.borrow_mut();
                    progress.finish(Instant::now());
                    (std::mem::take(&mut progress.completed), progress.direct)
                });
                (result, timings, direct)
            })
            .await
    }
}

#[tokio::test]
async fn timeout_preserves_the_last_stage_across_concurrent_dials() {
    let stalled =
        DialStage::Endpoint.observe(tokio::time::timeout(std::time::Duration::ZERO, async {
            DialStage::WaitConnected.enter();
            std::future::pending::<()>().await;
        }));
    let other = DialStage::Ticket.observe(async {
        DialStage::Route.enter();
        tokio::task::yield_now().await;
    });
    let ((result, steps, _), (_, other_steps, _)) = tokio::join!(biased; stalled, other);
    assert!(result.is_err());
    assert!(matches!(
        steps.as_slice(),
        [(DialStage::Endpoint, _), (DialStage::WaitConnected, _)]
    ));
    assert!(matches!(
        other_steps.as_slice(),
        [(DialStage::Ticket, _), (DialStage::Route, _)]
    ));
}
