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

use crate::{Error, cron::Cron, invalid};
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Recurrence {
    Daily,
    Weekly,
    Monthly,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IntervalCadence {
    #[default]
    Fixed,
    AfterCompletion,
}
impl IntervalCadence {
    fn is_fixed(&self) -> bool {
        *self == Self::Fixed
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Schedule {
    Script {
        source: String,
        #[serde(default = "script_interval")]
        every_seconds: u32,
        start_at: i64,
    },
    Once {
        run_at: i64,
    },
    Interval {
        every_seconds: u32,
        start_at: i64,
        #[serde(default, skip_serializing_if = "IntervalCadence::is_fixed")]
        cadence: IntervalCadence,
    },
    Calendar {
        recurrence: Recurrence,
        anchor_at: i64,
    },
    Cron {
        expression: String,
        start_at: i64,
    },
}
fn script_interval() -> u32 {
    60
}

impl Schedule {
    pub fn validate(&self) -> Result<(), Error> {
        if let Self::Script { source, .. } = self {
            crate::task::text(source)?;
        }
        let anchor = match self {
            Self::Once { run_at } => *run_at,
            Self::Script {
                every_seconds,
                start_at,
                ..
            }
            | Self::Interval {
                every_seconds,
                start_at,
                ..
            } => {
                if *every_seconds == 0 {
                    return Err(invalid("interval must be positive"));
                }
                *start_at
            }
            Self::Calendar { anchor_at, .. } => *anchor_at,
            Self::Cron {
                expression,
                start_at,
            } => {
                Cron::parse(expression)?;
                *start_at
            }
        };
        timestamp(anchor)?;
        Ok(())
    }

    /// Strictly after the supplied instant within the representable calendar.
    /// The plan's owner supplies its persisted timezone, never a mutable ambient
    /// timezone on each tick. Missed-fire policy is separate from this calculation.
    pub fn next_after(&self, after: i64, zone: &TimeZone) -> Result<Option<i64>, Error> {
        self.next_due(after, zone, None)
    }

    /// Compute up to `count` upcoming fire timestamps strictly after `after`
    /// using the named IANA timezone, validating both schedule and timezone.
    pub fn preview_next(
        &self,
        after: i64,
        timezone: &str,
        count: usize,
    ) -> Result<Vec<i64>, Error> {
        self.validate()?;
        let zone = TimeZone::get(timezone)?;
        let mut out = Vec::with_capacity(count);
        let mut cursor = after;
        for _ in 0..count {
            let Some(next) = self.next_after(cursor, &zone)? else {
                break;
            };
            out.push(next);
            cursor = next;
            if matches!(self, Self::Once { .. }) {
                break;
            }
        }
        Ok(out)
    }

    pub(crate) fn next_due(
        &self,
        after: i64,
        zone: &TimeZone,
        settled_at: Option<i64>,
    ) -> Result<Option<i64>, Error> {
        self.validate()?;
        timestamp(after)?;
        if let Self::Interval {
            every_seconds,
            start_at,
            cadence: IntervalCadence::AfterCompletion,
        } = self
        {
            let delay = i64::from(*every_seconds) * 1_000;
            let next = match settled_at {
                Some(at) => at.checked_add(delay).map(|at| at.max(after).max(*start_at)),
                None if *start_at > after => Some(*start_at),
                None => after.checked_add(delay),
            };
            return Ok(next.filter(|next| timestamp(*next).is_ok()));
        }

        let next = match self {
            Self::Once { run_at } => Some(*run_at),
            Self::Script {
                every_seconds,
                start_at,
                ..
            }
            | Self::Interval {
                every_seconds,
                start_at,
                ..
            } => {
                let step = i64::from(*every_seconds) * 1000;
                if *start_at > after {
                    Some(*start_at)
                } else {
                    ((after - start_at) / step + 1)
                        .checked_mul(step)
                        .and_then(|elapsed| start_at.checked_add(elapsed))
                }
            }
            Self::Calendar {
                recurrence,
                anchor_at,
            } => {
                if *anchor_at > after {
                    Some(*anchor_at)
                } else {
                    calendar(*recurrence, *anchor_at, after, zone, false)?
                }
            }
            Self::Cron {
                expression,
                start_at,
            } => Cron::parse(expression)?.next(after, *start_at, zone)?,
        };
        Ok(next.filter(|next| *next > after && timestamp(*next).is_ok()))
    }

    /// The latest occurrence at or before the supplied instant.
    pub(crate) fn latest_at(&self, at: i64, zone: &TimeZone) -> Result<Option<i64>, Error> {
        self.validate()?;
        timestamp(at)?;
        let latest = match self {
            Self::Once { run_at } => Some(*run_at),
            // Completion-based intervals have just the deadline stored by the plan.
            Self::Interval {
                cadence: IntervalCadence::AfterCompletion,
                ..
            } => None,
            Self::Script {
                every_seconds,
                start_at,
                ..
            }
            | Self::Interval {
                every_seconds,
                start_at,
                ..
            } if *start_at <= at => {
                let step = i64::from(*every_seconds) * 1000;
                Some(at - (at - start_at) % step)
            }
            Self::Script { .. } | Self::Interval { .. } => None,
            Self::Calendar {
                recurrence,
                anchor_at,
            } if *anchor_at <= at => {
                calendar(*recurrence, *anchor_at, at, zone, true)?.filter(|at| *at >= *anchor_at)
            }
            Self::Calendar { .. } => None,
            Self::Cron {
                expression,
                start_at,
            } => Cron::parse(expression)?.latest(at, *start_at, zone)?,
        };
        Ok(latest.filter(|latest| *latest <= at && timestamp(*latest).is_ok()))
    }
}
pub(crate) fn timestamp(milliseconds: i64) -> Result<Timestamp, Error> {
    if milliseconds < 0 {
        return Err(invalid("timestamp must not be negative"));
    }
    Ok(Timestamp::from_millisecond(milliseconds)?)
}
fn calendar(
    recurrence: Recurrence,
    anchor: i64,
    after: i64,
    zone: &TimeZone,
    backward: bool,
) -> Result<Option<i64>, Error> {
    let anchor = timestamp(anchor)?.to_zoned_datetime(zone.clone());
    let current = timestamp(after)?.to_zoned_datetime(zone.clone());
    let date = current.date();
    let direction = if backward { -1 } else { 1 };
    let mut offset = 0;
    loop {
        let candidate = match recurrence {
            Recurrence::Daily => match date.checked_add(offset.days()) {
                Ok(date) => date,
                Err(_) => return Ok(None),
            },
            Recurrence::Weekly => {
                let difference = anchor.weekday().to_monday_zero_offset()
                    - date.weekday().to_monday_zero_offset();
                let days = (difference * direction).rem_euclid(7) * direction;
                match date.checked_add((i64::from(days) + offset * 7).days()) {
                    Ok(date) => date,
                    Err(_) => return Ok(None),
                }
            }
            Recurrence::Monthly => {
                let month =
                    match Date::new(date.year(), date.month(), 1)?.checked_add(offset.months()) {
                        Ok(month) => month,
                        Err(_) => return Ok(None),
                    };
                Date::new(
                    month.year(),
                    month.month(),
                    anchor.day().min(month.days_in_month()),
                )?
            }
        };
        // Calendar recurrence fires once per local date. Compatible selects the
        // earlier fold and moves a nonexistent clock time forward across a gap.
        let at = zone
            .to_ambiguous_zoned_datetime(candidate.to_datetime(anchor.time()))
            .compatible()?
            .timestamp()
            .as_millisecond();
        if if backward { at <= after } else { at > after } {
            return Ok(Some(at));
        }
        offset += i64::from(direction);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_completion_respects_both_start_and_previous_completion_delay() {
        let due = |start_at| {
            Schedule::Interval {
                every_seconds: 60,
                start_at,
                cadence: IntervalCadence::AfterCompletion,
            }
            .next_due(2_000, &TimeZone::UTC, Some(1_000))
            .unwrap()
        };
        assert_eq!(due(3_601_000), Some(3_601_000));
        assert_eq!(due(30_000), Some(61_000));
        assert_eq!(due(0), Some(61_000));
    }
}
