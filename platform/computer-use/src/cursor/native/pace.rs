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

//! Lines run in a few milliseconds each, which no eye can follow. The display shows them one by
//! one, a little behind the goal, and catches up when many wait.
use super::{activity::Activity, hand, panel};
use std::{
    collections::VecDeque,
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

/// Half of the time that a line gets to be seen: it starts, and it is over.
const BEAT: Duration = Duration::from_millis(130);
/// How far the display may fall behind.
const LAG: Duration = Duration::from_millis(1200);

pub(super) fn show(activity: Activity) {
    static STAGE: OnceLock<mpsc::Sender<Activity>> = OnceLock::new();
    let stage = STAGE.get_or_init(|| {
        let (send, activities) = mpsc::channel();
        std::thread::Builder::new()
            .name("maka-goal-pace".into())
            .spawn(move || work(&activities))
            .expect("spawn the pace of the goal display");
        send
    });
    let _ = stage.send(activity);
}

fn takes_a_beat(activity: &Activity) -> bool {
    matches!(
        activity,
        Activity::Start { .. } | Activity::Settle { .. } | Activity::End { .. }
    )
}

fn work(activities: &mpsc::Receiver<Activity>) {
    let mut waiting = VecDeque::new();
    let mut last = Instant::now();
    while let Some(next) = waiting.pop_front().or_else(|| activities.recv().ok()) {
        waiting.extend(activities.try_iter());
        // A new goal does not wait for the end of the one before.
        if let Some(begin) = waiting
            .iter()
            .rposition(|activity| matches!(activity, Activity::Begin { .. }))
        {
            waiting.drain(..begin);
            continue;
        }
        if takes_a_beat(&next) {
            let beats = 1 + waiting.iter().filter(|a| takes_a_beat(a)).count() as u32;
            std::thread::sleep(BEAT.min(LAG / beats).saturating_sub(last.elapsed()));
            last = Instant::now();
        }
        hand::show(&next);
        panel::show(next);
    }
}
