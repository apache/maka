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

use super::*;
use maka_agent_facts::accounting::*;
use rusqlite::params_from_iter;

pub(super) struct Read {
    pub query: UsageQuery,
    pub group: Option<Group>,
    pub tool_scope: ToolScope,
    pub after: Option<UsageGroupCursor>,
    pub domain: String,
}
impl Query for Read {
    type Output = UsageReport;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let through = fence(db, &self.query, &self.domain)?;
        let (predicate, values) = scope(db, &self.query, &through)?;
        let settled = settled_where(&predicate);
        let models_base = format!(
            "FROM agent_usage_results r JOIN agent_usage_calls c ON c.request=r.request
             LEFT JOIN agent_usage_json_blobs q ON q.id=c.quote_id {settled} AND c.kind='model'"
        );
        let tools_base = settled_tools(&settled, self.tool_scope);
        let models = model_totals(db, &models_base, &values)?;
        let tools = tool_totals(db, &tools_base, &values)?;
        let mut summary = Summary {
            models,
            tools,
            pending: pending(db, &predicate, &values)?,
            by_provider: vec![],
            by_model: vec![],
            by_tool: vec![],
        };
        let mut next_cursor = None;
        if let Some(group) = self.group {
            let (key, columns, base) = match group {
                Group::ByProvider => ("c.provider_id", MODELS, &models_base),
                Group::ByModel => ("c.model_id", MODELS, &models_base),
                Group::ByTool => ("c.name", TOOLS, &tools_base),
            };
            let mut sql = format!("SELECT {key} AS group_key,{columns} {base}");
            let mut values = values;
            if let Some(after) = self.after {
                if let Some(key_value) = after.key {
                    values.push(Value::Text(key_value));
                    sql.push_str(&format!(" AND {key}>?{}", values.len()));
                } else {
                    sql.push_str(&format!(" AND {key} IS NOT NULL"));
                }
            }
            sql.push_str(&format!(" GROUP BY {key} ORDER BY {key} ASC LIMIT 33"));
            let mut statement = db.prepare_cached(&sql)?;
            let mut rows = statement.query(params_from_iter(&values))?;
            let mut length = 0usize;
            let mut last_key = None;
            while let Some(row) = rows.next()? {
                length += 1;
                if length > 32 {
                    next_cursor = Some(UsageGroupCursor {
                        group,
                        tool_scope: self.tool_scope,
                        key: last_key,
                    });
                    break;
                }
                match group {
                    Group::ByProvider => {
                        let provider_id: Option<String> = row.get("group_key")?;
                        last_key = provider_id.clone();
                        summary.by_provider.push(ProviderSummary {
                            provider_id,
                            totals: read_models(row)?,
                        });
                    }
                    Group::ByModel => {
                        let model_id: String = row.get("group_key")?;
                        last_key = Some(model_id.clone());
                        summary.by_model.push(ModelSummary {
                            model_id,
                            totals: read_models(row)?,
                        });
                    }
                    Group::ByTool => {
                        let name: String = row.get("group_key")?;
                        last_key = Some(name.clone());
                        summary.by_tool.push(ToolSummary {
                            name,
                            totals: read_tools(row)?,
                        });
                    }
                }
            }
        }
        Ok(UsageReport {
            through,
            summary,
            next_cursor,
        })
    }
}

pub(super) struct SessionTotals {
    pub query: UsageQuery,
    pub domain: String,
}
impl Query for SessionTotals {
    type Output = SessionUsageTotals;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let through = fence(db, &self.query, &self.domain)?;
        let (predicate, values) = scope(db, &self.query, &through)?;
        let mut statement = db.prepare_cached(&format!(
            "SELECT COALESCE(SUM(r.input),0) AS input,COUNT(*)-COUNT(r.input) AS input_missing,
            COALESCE(SUM(r.output),0) AS output,COUNT(*)-COUNT(r.output) AS output_missing,
            COALESCE(SUM(r.cache_read),0) AS cache_read,COUNT(*)-COUNT(r.cache_read) AS cache_read_missing,
            COALESCE(SUM(r.cache_write),0) AS cache_write,COUNT(*)-COUNT(r.cache_write) AS cache_write_missing,
            COALESCE(SUM(r.reasoning),0) AS reasoning,COUNT(*)-COUNT(r.reasoning) AS reasoning_missing
            FROM agent_usage_calls c LEFT JOIN agent_usage_results r ON r.request=c.request
              AND r.sequence=(SELECT v.sequence FROM agent_usage_results v WHERE v.request=c.request
                AND v.sequence<={CUT} ORDER BY v.sequence DESC LIMIT 1)
            WHERE c.admission_sequence<={CUT} AND c.started_at>=?1 AND c.started_at<=?2
              {predicate} AND c.kind='model'"
        ))?;
        let mut rows = statement.query(params_from_iter(&values))?;
        let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        Ok(SessionUsageTotals {
            input: tokens(row, "input")?,
            output: tokens(row, "output")?,
            cache_read: tokens(row, "cache_read")?,
            cache_write: tokens(row, "cache_write")?,
            reasoning: tokens(row, "reasoning")?,
        })
    }
}

fn model_totals(db: &Connection, base: &str, values: &[Value]) -> Result<ModelTotals, StoreError> {
    let mut statement = db.prepare_cached(&format!("SELECT {MODELS} {base}"))?;
    let mut rows = statement.query(params_from_iter(values))?;
    read_models(rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)
}
fn tool_totals(db: &Connection, base: &str, values: &[Value]) -> Result<ToolTotals, StoreError> {
    let mut statement = db.prepare_cached(&format!("SELECT {TOOLS} {base}"))?;
    let mut rows = statement.query(params_from_iter(values))?;
    read_tools(rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)
}
fn pending(db: &Connection, scope: &str, values: &[Value]) -> Result<Pending, StoreError> {
    let (models, tools): (i64,i64) = db.query_row(&format!(
        "SELECT COALESCE(SUM(c.kind='model'),0),COALESCE(SUM(c.kind='tool'),0)
        FROM agent_usage_calls c WHERE c.started_at>=?1 AND c.started_at<=?2
        AND c.admission_sequence<={CUT} {scope}
        AND (SELECT r.completed_at FROM agent_usage_results r
            WHERE r.request=c.request AND r.sequence<={CUT} ORDER BY r.sequence DESC LIMIT 1) IS NULL"
    ), params_from_iter(values), |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(Pending {
        models: count(models)?,
        tools: count(tools)?,
    })
}

const MODELS: &str = "COUNT(*) AS calls,
    COALESCE(SUM(r.outcome='success'),0) AS success,
    COALESCE(SUM(r.outcome='error'),0) AS error,
    COALESCE(SUM(r.outcome='aborted'),0) AS aborted,
    COALESCE(SUM(r.outcome='unknown'),0) AS unknown,
    TOTAL(CASE WHEN r.outcome!='unknown' THEN MAX(r.completed_at-c.started_at,0) END) AS duration,
    COALESCE(SUM(r.input),0) AS input,COUNT(*)-COUNT(r.input) AS input_missing,
    COALESCE(SUM(r.output),0) AS output,COUNT(*)-COUNT(r.output) AS output_missing,
    COALESCE(SUM(r.cache_read),0) AS cache_read,COUNT(*)-COUNT(r.cache_read) AS cache_read_missing,
    COALESCE(SUM(r.cache_write),0) AS cache_write,COUNT(*)-COUNT(r.cache_write) AS cache_write_missing,
    COALESCE(SUM(r.reasoning),0) AS reasoning,COUNT(*)-COUNT(r.reasoning) AS reasoning_missing,
    TOTAL(r.cost_usd) AS usd,COUNT(*)-COUNT(r.cost_usd) AS unvalued,
    COUNT(*)-COUNT(json_extract(q.body,'$.pricing')) AS unpriced";
const TOOLS: &str = "COUNT(*) AS calls,
    COALESCE(SUM(r.outcome='success'),0) AS success,
    COALESCE(SUM(r.outcome='error'),0) AS error,
    COALESCE(SUM(r.outcome='unknown'),0) AS unknown,
    COALESCE(SUM(r.outcome='rejected'),0) AS rejected,
    TOTAL(CASE WHEN r.outcome IN ('success','error') THEN MAX(r.completed_at-c.started_at,0) END) AS duration,
    AVG(CASE WHEN r.outcome IN ('success','error') THEN MAX(r.completed_at-c.started_at,0) END) AS latency";

fn read_models(row: &rusqlite::Row<'_>) -> Result<ModelTotals, StoreError> {
    Ok(ModelTotals {
        calls: count(row.get("calls")?)?,
        success: count(row.get("success")?)?,
        error: count(row.get("error")?)?,
        aborted: count(row.get("aborted")?)?,
        unknown: count(row.get("unknown")?)?,
        duration_ms: finite(row.get("duration")?)?,
        input: tokens(row, "input")?,
        output: tokens(row, "output")?,
        cache_read: tokens(row, "cache_read")?,
        cache_write: tokens(row, "cache_write")?,
        reasoning: tokens(row, "reasoning")?,
        cost: Cost {
            known_usd: finite(row.get("usd")?)?,
            unvalued: count(row.get("unvalued")?)?,
            unpriced: count(row.get("unpriced")?)?,
        },
    })
}
fn settled_tools(settled: &str, scope: ToolScope) -> String {
    let filter = tool_scope_filter(scope);
    format!(
        "FROM agent_usage_results r JOIN agent_usage_calls c ON c.request=r.request
         {settled} AND c.kind='tool'{filter}"
    )
}

fn tool_scope_filter(scope: ToolScope) -> String {
    let prefix = match scope {
        ToolScope::All => return String::new(),
        ToolScope::Provider => PROVIDER_TOOL_PREFIX,
        ToolScope::Cell => CELL_TOOL_PREFIX,
        ToolScope::External => EXTERNAL_TOOL_PREFIX,
    };
    // SQLite can use a request index range scan on either join input with explicit ASCII [':', ';') bounds on both.
    format!(
        " AND r.request>='{prefix}:' AND r.request<'{prefix};' AND c.request>='{prefix}:' AND c.request<'{prefix};'"
    )
}
fn read_tools(row: &rusqlite::Row<'_>) -> Result<ToolTotals, StoreError> {
    Ok(ToolTotals {
        calls: count(row.get("calls")?)?,
        success: count(row.get("success")?)?,
        error: count(row.get("error")?)?,
        unknown: count(row.get("unknown")?)?,
        rejected: count(row.get("rejected")?)?,
        duration_ms: finite(row.get("duration")?)?,
        mean_latency_ms: row
            .get::<_, Option<f64>>("latency")?
            .map(finite)
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{UsagePosition, index_cell, index_fact};
    use maka_agent_facts::{
        cells::{CellEvent, CellId, CellOwner},
        external_effects::{ExternalEffectEvent, ExternalEffectKey, StoredExternalReturn},
        tool_call::{ToolRejection, ToolSettlement},
    };
    use maka_event_log::{
        RootStore, content,
        root::{RootNamespaces, RootOwner},
        writeback::{Prepared, Statement},
    };
    use rusqlite::params;
    use serde_json::json;
    use std::{collections::BTreeSet, sync::Arc};
    use uuid::Uuid;

    struct ToolFacts;

    impl Statement for ToolFacts {
        type Value = ();
        type Output = ();

        fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
            let save = |value: serde_json::Value| -> Result<(i64, ContentRef), StoreError> {
                let blob = crate::ContentBlob::json(&value)?;
                let reference = blob.reference().clone();
                let id = content::put(db, &reference.digest, blob.memory_bytes().unwrap())?;
                Ok((id, reference))
            };
            let (_, empty) = save(json!({}))?;
            let (run, step, attempt) = (RunId::new(), StepId::new(), ModelAttemptId::new());
            let binding = json!({"connection_id": "fixture", "connection_slug": "fixture", "model": "fixture"});
            let spec: RunSpec = serde_json::from_value(json!({
                "schemaVersion": maka_agent_facts::durable::SCHEMA_VERSION,
                "sessionId": "agent", "turnId": "turn",
                "owner": {"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]},
                "origin": {"kind": "local"}, "trigger": {"kind": "message", "message_id": "message"},
                "workspace": "/tmp",
                "permissionBasis": {"boundaryRevision": 1, "binding": {"id": Uuid::new_v4(), "permissionEpoch": 1}},
                "permissionCeiling": {"sandbox": {"kind": "disabled"}, "approval": {"kind": "never"}},
                "backend": {"kind": "model", "binding": binding, "descriptor": empty},
                "collaboration": "agent", "language": "en", "toolDiscovery": false,
                "systemPrompt": empty, "toolSelection": empty, "input": empty, "budget": {"retries": 0},
            }))?;
            let (spec_id, _) = save(serde_json::to_value(&spec)?)?;
            db.execute("INSERT INTO agent_run_specs(run,schema_version,owner,session,spec_content_id) VALUES(?1,?2,?3,?4,?5)",
                params![run.to_string(), spec.schema_version, serde_json::to_string(&spec.owner)?, spec.session_id, spec_id])?;
            let (request, _) = save(json!({"accounting": {
                "binding": binding, "modelId": "fixture", "purpose": "main",
                "quote": {"providerId": "fixture-provider", "revision": 1},
            }}))?;
            db.execute(
                "INSERT INTO agent_request_specs(step,run,content_id) VALUES(?1,?2,?3)",
                params![step.to_string(), run.to_string(), request],
            )?;
            db.execute(
                "INSERT INTO agent_attempt_ids(attempt,run,step) VALUES(?1,?2,?3)",
                params![attempt.to_string(), run.to_string(), step.to_string()],
            )?;

            let mut revision = 0;
            let mut record = |at, fact| -> Result<u64, StoreError> {
                revision += 1;
                let record = RecordedFact {
                    schema_version: spec.schema_version,
                    id: FactId::new(),
                    run,
                    revision,
                    at: UnixMillis(at),
                    fact,
                };
                let (body, _) = save(serde_json::to_value(&record)?)?;
                let sequence: i64 = db.query_row(
                    "INSERT INTO agent_facts(id,run,revision,schema_version,at,body_content_id) VALUES(?1,?2,?3,?4,?5,?6) RETURNING sequence",
                    params![record.id.to_string(), run.to_string(), revision, spec.schema_version, at, body], |row| row.get(0))?;
                index_fact(db, &spec, &record, unsigned(sequence)?)?;
                Ok(revision)
            };
            record(90, Fact::ModelAttemptPrepared { attempt, step })?;
            record(
                100,
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: Default::default(),
                    protocol: json!({}),
                },
            )?;
            for i in 0..34 {
                let name = format!("provider-{i:02}\n");
                let tool = ToolKey {
                    attempt,
                    call: format!("{i:02}\t"),
                };
                let key = crate::fold::tool_key(&tool);
                let body = serde_json::to_vec(&json!({"call": {"name": name}}))?;
                db.execute(
                    "INSERT INTO agent_tools(run,key,pending,body) VALUES(?1,?2,1,?3)",
                    params![run.to_string(), key, body],
                )?;
                let result = if i == 33 {
                    Fact::ToolPreventedBeforeHostAdmission {
                        tool,
                        rejection: ToolRejection::Unavailable,
                    }
                } else {
                    record(90, Fact::ToolAdmitted { tool: tool.clone() })?;
                    Fact::LocalToolReturned {
                        tool,
                        settlement: ToolSettlement::Returned,
                        result: empty.clone(),
                        is_error: false,
                        cell_observation: None,
                    }
                };
                record(100, result)?;
            }

            let link = AgentStepLink { run, step, attempt };
            for (name, in_run) in [("nested", true), ("standalone", false), ("pending", true)] {
                let call = if name == "nested" { "0" } else { "1" }.into();
                let owner = if in_run {
                    CellOwner::Agent { link, call }
                } else {
                    CellOwner::Standalone {
                        session: name.into(),
                    }
                };
                let session = if in_run { &spec.session_id } else { name };
                let cell = owner.cell_id().unwrap_or_else(CellId::new);
                let operation = Uuid::new_v4();
                let body =
                    json!({"owner": owner, "children": {operation.to_string(): {"name": name}}});
                let parent = owner.run().map(|run| run.to_string());
                db.execute(
                    "INSERT INTO agent_cells(cell,session,run,pending,body) VALUES(?1,?2,?3,1,?4)",
                    params![
                        cell.to_string(),
                        session,
                        parent,
                        serde_json::to_vec(&body)?
                    ],
                )?;

                let mut publish = |at, event| {
                    if in_run {
                        record(at, Fact::Cell { event })?;
                    } else {
                        let (body, _) = save(serde_json::to_value(&event)?)?;
                        let sequence: i64 = db.query_row(
                            "INSERT INTO agent_standalone_cell_events(id,cell,session,at,agent_cursor,body_content_id) VALUES(?1,?2,?3,?4,0,?5) RETURNING sequence",
                            params![FactId::new().to_string(),cell.to_string(),session,at,body], |row| row.get(0))?;
                        let sequence = unsigned(sequence)?;
                        let at = UnixMillis(at);
                        let position = UsagePosition {
                            source: "cell",
                            session,
                            run: None,
                            sequence,
                            at,
                        };
                        index_cell(db, None, position, &event)?;
                    }
                    Ok::<_, StoreError>(())
                };
                publish(110, CellEvent::ChildAdmitted { cell, operation })?;
                if name != "pending" {
                    let result = empty.clone();
                    let (settlement, is_error) = (ToolSettlement::Returned, in_run);
                    let returned = CellEvent::LocalChildReturned {
                        cell,
                        operation,
                        result,
                        settlement,
                        is_error,
                    };
                    publish(120, returned)?;
                }
            }

            let task = ExternalTaskId::new();
            let (_, descriptor) = save(json!({"name": "external"}))?;
            let (_, output) = save(serde_json::to_value(StoredExternalReturn::Failure {
                settlement: ToolSettlement::Unknown,
                diagnostic: "disconnected".into(),
            })?)?;
            let key = ExternalEffectKey {
                task,
                operation: Uuid::new_v4(),
            };
            let mut publish = |at, event| record(at, Fact::ExternalEffect { event });
            let prepared = ExternalEffectEvent::Prepared {
                key,
                descriptor: descriptor.clone(),
            };
            let revision = publish(110, prepared)?;
            db.execute("INSERT INTO agent_external_effects(run,operation,task,revision,pending,body) VALUES(?1,?2,?3,?4,1,?5)",
                params![run.to_string(),key.operation.to_string(),task.to_string(),revision,json!({"descriptor": descriptor}).to_string()])?;
            let (approval, finish_turn) = (None, false);
            publish(110, ExternalEffectEvent::Admitted { key, approval })?;
            let returned = ExternalEffectEvent::Returned {
                key,
                output,
                finish_turn,
            };
            publish(120, returned)?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Default::default(),
            })
        }

        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    #[derive(Default, Debug, PartialEq)]
    struct Sums([u64; 5], f64);

    impl From<&ToolTotals> for Sums {
        fn from(t: &ToolTotals) -> Self {
            Self(
                [t.calls, t.success, t.error, t.unknown, t.rejected],
                t.duration_ms,
            )
        }
    }

    impl Sums {
        fn add(&mut self, t: &ToolTotals) {
            let Self(counts, duration) = Self::from(t);
            for (sum, value) in self.0.iter_mut().zip(counts) {
                *sum += value;
            }
            self.1 += duration;
        }
    }

    #[tokio::test]
    async fn usage_tool_scopes_partition_the_same_settled_cut() {
        let dir = tempfile::tempdir().unwrap();
        let owner = RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        let root = RootStore::open(Arc::new(owner), &migrations).await.unwrap();
        let data = root.data_writer().unwrap();
        data.write(ToolFacts).await.unwrap();
        let store = UsageStore::new(data);
        let mut query = UsageQuery {
            from: 100.0,
            to: 120.0,
            owner: None,
            session_id: None,
            through: None,
        };
        let totals = store.totals(query.clone()).await.unwrap();
        query.through = Some(totals.through.clone());
        // Both cursors must round-trip the exact text already stored in the usage index.
        let selection = Selection {
            search: "provider-".into(),
            ..Selection::default()
        };
        let first = store
            .activity(query.clone(), selection.clone(), None)
            .await
            .unwrap();
        let cursor = first.next_cursor.unwrap();
        assert!(cursor.request_id.ends_with('\t'));
        let last = store
            .activity(query.clone(), selection, Some(cursor))
            .await
            .unwrap();
        assert_eq!(last.attempts.len(), 2);
        assert!(last.next_cursor.is_none());

        let summary = |scope, cursor| store.summary(query.clone(), Group::ByTool, scope, cursor);
        let mut partition = Sums::default();

        for (scope, expected) in [
            (ToolScope::All, Sums([37, 34, 1, 1, 1], 350.0)),
            (ToolScope::Provider, Sums([34, 33, 0, 0, 1], 330.0)),
            (ToolScope::Cell, Sums([2, 1, 1, 0, 0], 20.0)),
            (ToolScope::External, Sums([1, 0, 0, 1, 0], 0.0)),
        ] {
            let mut page = summary(scope, None).await.unwrap();
            let tools = page.summary.tools.clone();
            assert_eq!(Sums::from(&tools), expected);
            assert_eq!(page.summary.pending.tools, 1);
            if scope == ToolScope::Provider {
                let grouped = |group| store.summary(query.clone(), group, scope, None);
                let by_model = grouped(Group::ByModel).await.unwrap().summary;
                let by_provider = grouped(Group::ByProvider).await.unwrap().summary;
                assert_eq!(by_model.by_model.len(), 1);
                assert_eq!(by_model.by_model[0].model_id, "fixture");
                assert_eq!(by_provider.by_provider.len(), 1);
                assert_eq!(
                    by_provider.by_provider[0].provider_id.as_deref(),
                    Some("fixture-provider")
                );
                for summary in [by_model, by_provider] {
                    assert_eq!(summary.tools, tools);
                    assert!(summary.by_tool.is_empty());
                }
            }
            if scope == ToolScope::All {
                assert_eq!(tools, totals.summary.tools);
                let cursor = page.next_cursor.as_ref().unwrap();
                assert!(cursor.key.as_deref().unwrap().ends_with('\n'));
                let legacy = json!({"group": "byTool", "key": cursor.key});
                let legacy: UsageGroupCursor = serde_json::from_value(legacy).unwrap();
                assert_eq!(&legacy, cursor);
                let wrong_scope = summary(ToolScope::Provider, Some(legacy)).await;
                assert!(matches!(wrong_scope, Err(Error::Invalid(_))));
            } else {
                partition.add(&tools);
            }
            let mut names = BTreeSet::new();
            let mut grouped = Sums::default();
            loop {
                assert_eq!(page.through, totals.through);
                assert_eq!(page.summary.tools, tools);
                for tool in page.summary.by_tool {
                    assert!(names.insert(tool.name));
                    grouped.add(&tool.totals);
                }
                let Some(cursor) = page.next_cursor else {
                    break;
                };
                page = summary(scope, Some(cursor)).await.unwrap();
            }
            assert_eq!(grouped, expected);
            let known_names =
                |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
            match scope {
                ToolScope::Cell => assert_eq!(names, known_names(&["nested", "standalone"])),
                ToolScope::External => assert_eq!(names, known_names(&["external"])),
                _ => assert_eq!(names.len() as u64, tools.calls),
            }
        }
        assert_eq!(partition, Sums::from(&totals.summary.tools));
        root.close().await.unwrap();
    }
}
