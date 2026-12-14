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

//! Protected Layer-1 schedule monotonicity & DST invariants for `maka-scheduler`.

use jiff::tz::TimeZone;
use maka_scheduler::schedule::{IntervalCadence, Recurrence, Schedule};
use proptest::prelude::*;

fn zone_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("UTC"),
        Just("America/New_York"),
        Just("Europe/Berlin"),
        Just("Asia/Shanghai"),
        Just("Pacific/Auckland"),
    ]
}

fn schedule_strategy() -> impl Strategy<Value = Schedule> {
    let base_ts = 1_700_000_000_000i64..1_850_000_000_000i64;
    prop_oneof![
        (1u32..86_400, base_ts.clone()).prop_map(|(every_seconds, start_at)| Schedule::Interval {
            every_seconds,
            start_at,
            cadence: IntervalCadence::Fixed,
        }),
        base_ts.clone().prop_map(|run_at| Schedule::Once { run_at }),
        (
            prop_oneof![
                Just(Recurrence::Daily),
                Just(Recurrence::Weekly),
                Just(Recurrence::Monthly),
            ],
            base_ts.clone(),
        )
            .prop_map(|(recurrence, anchor_at)| Schedule::Calendar {
                recurrence,
                anchor_at,
            }),
        (
            prop_oneof![
                Just("*/15 * * * *".to_string()),
                Just("30 2 * * *".to_string()),
                Just("0 9 * * 1-5".to_string()),
                Just("0 0 1 * *".to_string()),
            ],
            base_ts,
        )
            .prop_map(|(expression, start_at)| Schedule::Cron {
                expression,
                start_at,
            }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn schedule_preview_is_strictly_increasing_and_matches_iterated_next_after(
        schedule in schedule_strategy(),
        after in 1_700_000_000_000i64..1_850_000_000_000i64,
        zone_name in zone_strategy(),
        count in 1usize..8,
    ) {
        let zone = TimeZone::get(zone_name).expect("valid IANA timezone");
        schedule.validate().expect("generated schedule must validate");

        let preview = schedule
            .preview_next(after, zone_name, count)
            .expect("preview_next");
        prop_assert!(preview.len() <= count);

        let mut cursor = after;
        for &ts in &preview {
            prop_assert!(ts > cursor, "timestamp {ts} was not strictly after {cursor}");
            let step = schedule
                .next_after(cursor, &zone)
                .expect("next_after")
                .expect("expected next occurrence matching preview");
            prop_assert_eq!(step, ts);
            cursor = ts;
        }
    }

    #[test]
    fn dst_transitions_preserve_strict_monotonicity_and_preview_equivalence(
        // Anchor directly around real 2026 US/EU spring-forward & fall-back DST windows.
        (zone_name, anchor_ms) in prop_oneof![
            Just(("America/New_York", 1_772_946_000_000i64)), // 2026-03-08 ~05:00Z (spring forward)
            Just(("America/New_York", 1_793_509_200_000i64)), // 2026-11-01 ~05:00Z (fall back)
            Just(("Europe/Berlin", 1_774_742_400_000i64)),    // 2026-03-29 ~00:00Z (spring forward)
            Just(("Europe/Berlin", 1_792_886_400_000i64)),    // 2026-10-25 ~00:00Z (fall back)
        ],
        offset_mins in -360i64..360i64,
        hour in prop_oneof![Just(1u8), Just(2u8), Just(3u8)],
        minute in prop_oneof![Just(0u8), Just(15u8), Just(30u8), Just(45u8)],
        use_cron in any::<bool>(),
    ) {
        let zone = TimeZone::get(zone_name).expect("valid IANA timezone");
        let after = anchor_ms + offset_mins * 60_000;
        let start_at = anchor_ms - 86_400_000 * 3;
        let schedule = if use_cron {
            Schedule::Cron {
                expression: format!("{minute} {hour} * * *"),
                start_at,
            }
        } else {
            Schedule::Calendar {
                recurrence: Recurrence::Daily,
                anchor_at: start_at + i64::from(hour) * 3_600_000 + i64::from(minute) * 60_000,
            }
        };
        schedule.validate().expect("DST schedule validates");

        let preview = schedule
            .preview_next(after, zone_name, 5)
            .expect("preview_next across DST");
        prop_assert_eq!(preview.len(), 5, "daily/cron schedule across DST must yield 5 runs");

        let mut cursor = after;
        for &ts in &preview {
            prop_assert!(ts > cursor, "DST timestamp {ts} was not strictly after {cursor}");
            let step = schedule
                .next_after(cursor, &zone)
                .expect("next_after across DST")
                .expect("expected next occurrence across DST");
            prop_assert_eq!(step, ts);
            cursor = ts;
        }
    }

    #[test]
    fn arbitrary_cron_strings_never_panic_validation(expr in r"[0-9*,/\- A-Za-z]{0,32}") {
        let sched = Schedule::Cron {
            expression: expr,
            start_at: 1_750_000_000_000,
        };
        let _ = sched.validate();
    }
}
