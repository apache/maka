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

//! Whether the person is using the app that a script is about to act in, and how long a line
//! gives way to them. The person in another app is no conflict: scripts work in the background.

use std::time::Duration;

/// The person has left the app alone once nothing of theirs reached it for this long.
pub const QUIET: Duration = Duration::from_millis(1000);
/// How long one line waits for the person before the goal stops.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// How long a goal waits for the person to pass a check that only they can pass.
pub const WALL_PATIENCE: Duration = Duration::from_secs(120);
/// How often the goal looks whether the check is still there.
const WALL_LOOK: Duration = Duration::from_millis(500);

/// Waits while the desktop shows a check that only the person can pass. `Ok` is the time until it
/// was gone, which it is once two looks in a row do not find it: a check that loads a new puzzle
/// is away for a moment. `Err` is the time after which the wait gave up. Nothing is done to the
/// desktop but to look at it.
pub fn wait_out(
    desktop: &mut dyn crate::desktop::Desktop,
    bound: Duration,
) -> Result<Duration, Duration> {
    let mut waited = Duration::ZERO;
    let mut gone = 0;
    while waited < bound {
        let pause = WALL_LOOK.min(bound - waited);
        desktop.pause(pause);
        waited += pause;
        gone = if desktop.wall().is_some() {
            0
        } else {
            gone + 1
        };
        if gone == 2 {
            return Ok(waited);
        }
    }
    Err(waited)
}

/// What is known about the person at one moment. Times count back from that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Senses {
    /// Since the last key, button or wheel of the hardware, whichever app took it.
    pub hardware: Duration,
    /// The app the script acts in is in front, so it is the one that takes the hardware's input.
    pub in_front: bool,
    /// Since the last event that reached the app and that the script did not post.
    pub foreign: Option<Duration>,
}

impl Senses {
    /// How long ago the person last used the app; `None` when nothing shows that they did.
    pub fn in_app(&self) -> Option<Duration> {
        let hardware = self.in_front.then_some(self.hardware);
        match (hardware, self.foreign) {
            (Some(hardware), Some(foreign)) => Some(hardware.min(foreign)),
            (hardware, foreign) => hardware.or(foreign),
        }
    }

    pub fn used_within(&self, span: Duration) -> bool {
        self.in_app().is_some_and(|ago| ago < span)
    }
}

pub trait Person {
    fn senses(&mut self) -> Senses;
    fn pause(&mut self, time: Duration);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The person was not using the app.
    Free,
    /// They were, and then left it alone for `QUIET`. The window may not be as it was.
    Waited(Duration),
    /// They still are, after `PATIENCE`.
    Busy(Duration),
}

/// Waits while the person uses the app.
pub fn give_way(person: &mut dyn Person) -> Way {
    let mut waited = Duration::ZERO;
    loop {
        let Some(ago) = person.senses().in_app().filter(|ago| *ago < QUIET) else {
            return if waited.is_zero() {
                Way::Free
            } else {
                Way::Waited(waited)
            };
        };
        if waited >= PATIENCE {
            return Way::Busy(waited);
        }
        // The earliest moment at which they can have been quiet for long enough.
        let pause = (QUIET - ago)
            .min(PATIENCE - waited)
            .max(Duration::from_millis(10));
        person.pause(pause);
        waited += pause;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(time: u64) -> Duration {
        Duration::from_millis(time)
    }

    /// A person with a clock that only `pause` moves. `inputs` are the moments of their keys;
    /// `in_target` says whether those reach the script's app as events of their own, and
    /// `in_front` whether that app is the one in front.
    struct Scripted {
        now: Duration,
        inputs: Vec<Duration>,
        in_front: bool,
        in_target: bool,
        pauses: usize,
    }

    impl Scripted {
        fn new(inputs: impl IntoIterator<Item = u64>, in_front: bool, in_target: bool) -> Self {
            // The script starts 5 seconds in, so that an input can lie in its past.
            Self {
                now: ms(5000),
                inputs: inputs.into_iter().map(ms).collect(),
                in_front,
                in_target,
                pauses: 0,
            }
        }
    }

    impl Person for Scripted {
        fn senses(&mut self) -> Senses {
            let last = self
                .inputs
                .iter()
                .filter(|at| **at <= self.now)
                .max()
                .map(|at| self.now - *at);
            Senses {
                hardware: last.unwrap_or(Duration::MAX),
                in_front: self.in_front,
                foreign: last.filter(|_| self.in_target),
            }
        }

        fn pause(&mut self, time: Duration) {
            self.now += time;
            self.pauses += 1;
        }
    }

    #[test]
    fn the_person_in_another_app_is_no_conflict() {
        let mut person = Scripted::new((0..200).map(|key| 4000 + key * 100), false, false);
        assert_eq!(give_way(&mut person), Way::Free);
        assert_eq!(person.pauses, 0);
    }

    #[test]
    fn the_person_reading_the_app_in_front_is_no_conflict() {
        let mut person = Scripted::new([3000], true, false);
        assert_eq!(give_way(&mut person), Way::Free);
    }

    #[test]
    fn a_line_waits_until_the_person_in_the_app_in_front_has_been_quiet_for_a_second() {
        // Keys every 300 ms until 7.1 s: the line may go on at 8.1 s, 3.1 s after it wanted to.
        let mut person = Scripted::new((0..8).map(|key| 5000 + key * 300), true, false);
        assert_eq!(give_way(&mut person), Way::Waited(ms(3100)));
    }

    #[test]
    fn events_that_are_not_the_scripts_hold_a_line_in_an_app_that_is_not_in_front() {
        let mut person = Scripted::new([4800, 5400], false, true);
        assert_eq!(give_way(&mut person), Way::Waited(ms(1400)));
        assert_eq!(person.pauses, 2);
    }

    #[test]
    fn a_line_gives_up_when_the_person_does_not_stop() {
        let mut person = Scripted::new((0..400).map(|key| 4000 + key * 100), true, true);
        assert_eq!(give_way(&mut person), Way::Busy(PATIENCE));
        assert!(person.now >= ms(15_000));
    }

    #[test]
    fn what_the_person_did_since_the_last_line_shows_only_in_the_scripts_app() {
        let senses = Senses {
            hardware: ms(2500),
            in_front: true,
            foreign: None,
        };
        assert!(senses.used_within(ms(3000)) && !senses.used_within(QUIET));
        assert!(
            !Senses {
                in_front: false,
                ..senses
            }
            .used_within(ms(3000))
        );
        assert!(
            Senses {
                in_front: false,
                foreign: Some(ms(2000)),
                ..senses
            }
            .used_within(ms(3000))
        );
    }
}
