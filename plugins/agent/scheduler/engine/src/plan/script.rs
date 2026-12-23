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

use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

const MAX_STATE_BYTES: usize = 65_536;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptPayload {
    #[serde(
        default,
        deserialize_with = "stored_summary",
        skip_serializing_if = "Option::is_none"
    )]
    pub summary: Option<String>,
    #[serde(
        default,
        deserialize_with = "stored_data",
        skip_serializing_if = "Option::is_none"
    )]
    pub data: Option<Value>,
    #[serde(
        default,
        deserialize_with = "stored_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub dedupe_key: Option<String>,
}

fn checked_summary<E: de::Error>(text: String) -> Result<Option<String>, E> {
    let text = text.trim();
    if text.len() > 4096 {
        return Err(de::Error::custom("summary exceeds 4096 UTF-8 bytes"));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

fn stored_summary<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let text =
        String::deserialize(d).map_err(|e| de::Error::custom(format!("invalid summary ({e})")))?;
    checked_summary(text)
}

fn output_summary<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let Some(text) = Option::<String>::deserialize(d)
        .map_err(|e| de::Error::custom(format!("invalid summary ({e})")))?
    else {
        return Ok(None);
    };
    checked_summary(text)
}

fn checked_data<E: de::Error>(mut value: Value) -> Result<Value, E> {
    if value.to_string().len() > 16_384 {
        return Err(de::Error::custom("data exceeds 16384 JSON bytes"));
    }
    value.sort_all_objects();
    Ok(value)
}

fn stored_data<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    let value = Value::deserialize(d)?;
    checked_data(value).map(Some)
}

fn output_data<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(d)? else {
        return Ok(None);
    };
    checked_data(value).map(Some)
}

fn checked_key<E: de::Error>(key: String) -> Result<Option<String>, E> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    if key.len() > MAX_STATE_BYTES {
        return Err(de::Error::custom("dedupeKey exceeds 65536 UTF-8 bytes"));
    }
    Ok(Some(key.to_owned()))
}

fn output_dedupe_key<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let Some(key) = Option::<String>::deserialize(d)
        .map_err(|e| de::Error::custom(format!("invalid dedupeKey ({e})")))?
    else {
        return Ok(None);
    };
    checked_key(key)
}

pub(super) fn stored_key<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let Some(key) = Option::<String>::deserialize(d)? else {
        return Ok(None);
    };
    checked_key(key)?
        .ok_or_else(|| de::Error::custom("stored dedupeKey must not be empty"))
        .map(Some)
}

pub fn compact_script_state(value: &Value) -> Result<String, &'static str> {
    let json = value.to_string();
    if json.len() > MAX_STATE_BYTES {
        return Err("state exceeds 65536 JSON bytes");
    }
    Ok(json)
}

pub(super) fn stored_state<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let Some(state) = Option::<String>::deserialize(d)? else {
        return Ok(None);
    };
    if state.len() > MAX_STATE_BYTES {
        return Err(de::Error::custom("state exceeds 65536 JSON bytes"));
    }
    serde_json::from_str::<&serde_json::value::RawValue>(&state).map_err(de::Error::custom)?;
    Ok(Some(state))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StateUpdate {
    #[default]
    Unchanged,
    Set(String),
    Clear,
}

impl<'de> Deserialize<'de> for StateUpdate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Option::<Value>::deserialize(d)? {
            None => Ok(Self::Clear),
            Some(value) => compact_script_state(&value)
                .map(Self::Set)
                .map_err(de::Error::custom),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptOutcome {
    pub triggered: bool,
    pub payload: Option<ScriptPayload>,
    pub state_update: StateUpdate,
}

impl From<bool> for ScriptOutcome {
    fn from(triggered: bool) -> Self {
        Self {
            triggered,
            ..Self::default()
        }
    }
}

impl<'de> Deserialize<'de> for ScriptOutcome {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Output {
            trigger: bool,
            #[serde(default, deserialize_with = "output_dedupe_key")]
            dedupe_key: Option<String>,
            #[serde(default, deserialize_with = "output_summary")]
            summary: Option<String>,
            #[serde(default, deserialize_with = "output_data")]
            data: Option<Value>,
            #[serde(default)]
            state: StateUpdate,
        }

        let output = Output::deserialize(d)?;
        let payload = ScriptPayload {
            summary: output.summary,
            data: output.data,
            dedupe_key: output.dedupe_key,
        };
        Ok(Self {
            triggered: output.trigger,
            payload: (payload != ScriptPayload::default()).then_some(payload),
            state_update: output.state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        command::Update,
        plan::TaskPlan,
        schedule::Schedule,
        task::{Create, Creator, Outcome, Run, TaskEffect},
    };
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct DummyEffect;

    impl TaskEffect for DummyEffect {
        fn validate(&self) -> Result<(), crate::Error> {
            Ok(())
        }
    }

    #[test]
    fn dedupe_key_accepts_snapshots_up_to_state_limit_and_normalizes_empty_optional_fields() {
        let long_key = "k".repeat(512);
        let outcome: ScriptOutcome = serde_json::from_value(json!({
            "trigger": true,
            "dedupeKey": long_key,
            "summary": null,
            "data": null,
        }))
        .expect("512-byte dedupeKey and null optional fields must deserialize");
        let payload = outcome.payload.as_ref().expect("payload");
        assert_eq!(payload.dedupe_key.as_deref(), Some(long_key.as_str()));
        assert_eq!(payload.summary, None);
        assert_eq!(payload.data, None);

        let cleared: ScriptOutcome = serde_json::from_value(json!({
            "trigger": false,
            "dedupeKey": "   ",
            "summary": "",
            "data": null,
            "state": { "ok": true }
        }))
        .expect("blank dedupeKey and null fields must normalize to None");
        assert_eq!(cleared.payload, None);
        assert!(matches!(cleared.state_update, StateUpdate::Set(_)));

        let oversized = "k".repeat(MAX_STATE_BYTES + 1);
        let err = serde_json::from_value::<ScriptOutcome>(json!({
            "trigger": true,
            "dedupeKey": oversized,
        }))
        .expect_err("dedupeKey beyond 64 KiB must fail");
        assert!(err.to_string().contains("65536"), "{err}");

        // Persisted ScriptPayload preserves historical explicit `"data": null` payloads verbatim.
        let persisted_null_data: ScriptPayload =
            serde_json::from_value(json!({ "data": null })).expect("persisted null data");
        assert_eq!(persisted_null_data.data, Some(Value::Null));
        assert_eq!(
            serde_json::to_value(&persisted_null_data).unwrap(),
            json!({ "data": null })
        );

        let mut plan = script_plan();
        plan.record_condition(1_000, Ok(outcome), |_| None)
            .expect("fire once");
        assert!(plan.pending.is_some());
        let roundtrip: TaskPlan<DummyEffect, ()> =
            serde_json::from_value(serde_json::to_value(&plan).unwrap())
                .expect("persisted long last_dedupe_key must deserialize");
        assert_eq!(roundtrip, plan);
    }

    fn script_plan() -> TaskPlan<DummyEffect, ()> {
        TaskPlan::create(
            "t1".into(),
            Create {
                title: "watch".into(),
                intent_body: "notify".into(),
                schedule: Schedule::Script {
                    source: "return false;".into(),
                    every_seconds: 60,
                    start_at: 1_000,
                },
                effect: DummyEffect,
                max_fires: None,
                expires_at: None,
            },
            Creator::User,
            "UTC".into(),
            0,
        )
        .expect("create plan")
    }

    #[test]
    fn script_notice_retries_before_admission_but_not_after_delivery_or_cancellation() {
        let check = |plan: &mut TaskPlan<DummyEffect, ()>, at| {
            plan.record_condition(at, Err("offline".into()), |_| {
                Some((DummyEffect, "check failed".into()))
            })
            .unwrap();
        };
        let mut plan = script_plan();
        check(&mut plan, 1_000);
        let first = plan.pending.as_ref().unwrap().id.clone();
        plan.settle(Run {
            id: first.clone(),
            at: 1_000,
            outcome: Outcome::Blocked,
            message: "agent_executor_unavailable".into(),
            session_id: None,
            run_id: None,
        })
        .unwrap();
        let cleared = plan.clear_history(2_000);
        let mut cleared: TaskPlan<DummyEffect, ()> =
            serde_json::from_value(serde_json::to_value(cleared).unwrap()).unwrap();
        check(&mut cleared, 61_000);
        assert!(cleared.pending.is_some());
        let mut restored: TaskPlan<DummyEffect, ()> =
            serde_json::from_value(serde_json::to_value(plan).unwrap()).unwrap();
        check(&mut restored, 60_999);
        assert!(restored.pending.is_none());
        check(&mut restored, 61_000);
        let retry = &restored
            .pending
            .as_ref()
            .expect("retry undelivered notice")
            .id;
        assert_ne!(retry, &first);
        for (outcome, message) in [
            (Outcome::Ok, "Message admitted"),
            (Outcome::Blocked, "Message cancelled"),
        ] {
            let mut plan = restored.clone();
            plan.settle(Run {
                id: retry.clone(),
                at: 61_000,
                outcome,
                message: message.into(),
                session_id: Some("owner".into()),
                run_id: None,
            })
            .unwrap();
            assert_eq!(plan.task.next_fire_at, Some(181_000));
            let legacy = serde_json::to_value(&plan).unwrap();
            assert!(legacy.get("clearedScriptNotice").is_none());
            let legacy: TaskPlan<DummyEffect, ()> = serde_json::from_value(legacy).unwrap();
            let cleared = legacy.clear_history(62_000).clear_history(63_000);
            let mut cleared: TaskPlan<DummyEffect, ()> =
                serde_json::from_value(serde_json::to_value(cleared).unwrap()).unwrap();
            assert!(cleared.task.runs.is_empty());
            assert_eq!(cleared.task.last_error, None);
            assert_eq!(cleared.task.next_fire_at, Some(181_000));
            check(&mut cleared, 181_000);
            assert!(cleared.pending.is_none());
            assert_eq!(cleared.consecutive_errors(), 3);
            assert_eq!(cleared.task.fire_count, 0);
            cleared
                .record_condition(421_000, Ok(false.into()), |_| None)
                .unwrap();
            assert_eq!(cleared.consecutive_errors(), 0);
            check(&mut cleared, 481_000);
            assert!(cleared.pending.is_some());
            check(&mut plan, 181_000);
            assert!(plan.pending.is_none());
            assert_eq!(plan.task.fire_count, 0);
            assert_eq!(plan.task.last_fire_at, None);
            assert_eq!(plan.task.last_error.as_deref(), Some("offline"));
        }
    }

    #[test]
    fn resume_and_reschedule_rearm_script_notices_but_renaming_does_not() {
        let check = |plan: &mut TaskPlan<DummyEffect, ()>, at| {
            plan.record_condition(at, Err("offline".into()), |_| {
                Some((DummyEffect, "check failed".into()))
            })
            .unwrap();
            if let Some(fire) = &plan.pending {
                plan.settle(Run {
                    id: fire.id.clone(),
                    at,
                    outcome: Outcome::Ok,
                    message: "admitted".into(),
                    session_id: Some("owner".into()),
                    run_id: None,
                })
                .unwrap();
            }
        };
        let mut plan = script_plan();
        check(&mut plan, 1_000);
        check(&mut plan, 61_000);
        assert_eq!(plan.task.runs.len(), 1);
        assert_eq!(plan.task.next_fire_at, Some(181_000));

        let mut resumed = plan
            .clear_history(62_000)
            .pause(63_000)
            .resume(64_000)
            .unwrap();
        check(&mut resumed, 121_000);
        assert_eq!(resumed.task.runs.len(), 1);

        let paused = plan.pause(62_000);
        assert_eq!(paused.task.last_error.as_deref(), Some("offline"));
        assert_eq!(paused.consecutive_errors(), 2);
        let mut plan = paused.resume(63_000).unwrap();
        assert_eq!(plan.task.last_error, None);
        assert_eq!(plan.consecutive_errors(), 0);
        assert_eq!(plan.task.next_fire_at, Some(121_000));
        check(&mut plan, 121_000);
        assert_eq!(plan.task.runs.len(), 2);

        let mut plan = plan
            .update(
                Update {
                    title: Some("renamed".into()),
                    ..Update::default()
                },
                122_000,
            )
            .unwrap();
        assert_eq!(plan.task.last_error.as_deref(), Some("offline"));
        assert_eq!(plan.consecutive_errors(), 1);
        check(&mut plan, 181_000);
        assert_eq!(plan.consecutive_errors(), 2);
        assert_eq!(plan.task.runs.len(), 2);

        let mut plan = plan
            .update(
                Update {
                    schedule: Some(Schedule::Script {
                        source: "throw Error('offline');".into(),
                        every_seconds: 60,
                        start_at: 183_000,
                    }),
                    ..Update::default()
                },
                182_000,
            )
            .unwrap();
        assert_eq!(plan.task.last_error, None);
        assert_eq!(plan.consecutive_errors(), 0);
        check(&mut plan, 183_000);
        assert_eq!(plan.task.runs.len(), 3);
    }
}
