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

pub struct Targets {
    pub scope: Scope,
    pub id: MemoryId,
}

impl Query for Targets {
    type Output = PendingMemoryTargets;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.scope.validate(c)?;
        targets(c, &self.scope, &self.id)
    }
}

fn targets(
    c: &Connection,
    scope: &Scope,
    id: &MemoryId,
) -> Result<PendingMemoryTargets, StoreError> {
    let mut statement = c.prepare_cached(
        "WITH links AS (
             SELECT r.target,r.target_assertion
             FROM agent_memories p CROSS JOIN agent_memory_relations r
               ON (r.namespace,r.scope,r.id,r.assertion)=(p.namespace,p.scope,p.id,p.assertion)
             WHERE p.namespace=?1 AND p.scope=?2 AND p.id=?3 AND p.state='unresolved'
               AND r.target<>r.id
             LIMIT 100
         )
         SELECT m.id,m.revision,m.mode,v.body,m.created_at,m.modified_at,v.metadata,m.assertion,
                min(links.target_assertion)=m.assertion AND max(links.target_assertion)=m.assertion
         FROM links
         LEFT JOIN agent_memories m
           ON (m.namespace,m.scope,m.id)=(?1,?2,links.target) AND m.state='active'
         LEFT JOIN agent_memory_versions v
           ON (v.namespace,v.scope,v.id,v.revision)=(m.namespace,m.scope,m.id,m.assertion)
         GROUP BY links.target ORDER BY links.target",
    )?;
    let mut rows = statement.query(params![scope.namespace, scope.location, id.0.to_string()])?;
    let mut targets = Vec::new();
    let mut can_accept = true;
    while let Some(row) = rows.next()? {
        let Some(current) = row.get::<_, Option<bool>>(8)? else {
            can_accept = false;
            continue;
        };
        can_accept &= current;
        targets.push(page_record(row, MemoryState::Active)?);
    }
    Ok(PendingMemoryTargets {
        can_accept: can_accept && targets.len() == 1,
        targets,
    })
}

pub struct Resolve {
    pub scope: Scope,
    pub id: MemoryId,
    pub expected_revision: MemoryRevision,
    pub decision: PendingMemoryDecision,
    pub operation: uuid::Uuid,
    pub at: i64,
}

impl Statement for Resolve {
    type Value = MemoryResult;
    type Output = MemoryResult;

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let value = self.apply(c)?;
        Ok(Prepared {
            changed: matches!(
                value,
                MemoryResult::Saved { .. } | MemoryResult::Deleted { .. }
            ),
            value,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

impl Resolve {
    fn apply(&self, c: &Connection) -> Result<MemoryResult, StoreError> {
        self.scope.validate(c)?;
        let id = self.id.0.to_string();
        let pending = c
            .query_row(
                "SELECT p.revision,p.assertion,v.body,v.metadata
             FROM agent_memories p JOIN agent_memory_versions v
               ON (v.namespace,v.scope,v.id,v.revision)=(p.namespace,p.scope,p.id,p.assertion)
             WHERE p.namespace=? AND p.scope=? AND p.id=?
               AND p.state='unresolved' AND v.disposition='current'",
                params![self.scope.namespace, self.scope.location, id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((revision, assertion, body, metadata)) = pending else {
            return Ok(MemoryResult::NotFound);
        };
        let actual = revision_value(revision)?;
        if actual != self.expected_revision {
            return Ok(MemoryResult::Conflict { actual });
        }
        let mut accepted = None;
        if let PendingMemoryDecision::Accept {
            target_id,
            expected_target_revision,
        } = &self.decision
        {
            let review = targets(c, &self.scope, &self.id)?;
            let [target] = review.targets.as_slice() else {
                return Ok(MemoryResult::InvalidState);
            };
            if target.id != *target_id {
                return Ok(MemoryResult::InvalidState);
            }
            if target.revision != *expected_target_revision {
                return Ok(MemoryResult::Conflict {
                    actual: target.revision,
                });
            }
            if !review.can_accept {
                return Ok(MemoryResult::InvalidState);
            }
            let metadata: MemoryMetadata = serde_json::from_str(&metadata)?;
            if matching::restricted(c, &self.scope, &body, &metadata)?.is_some() {
                return Ok(MemoryResult::Suppressed);
            }
            let existing: Option<String> = c
                .query_row(
                    matching::CURRENT_SQL,
                    params![
                        self.scope.namespace,
                        self.scope.location,
                        matching::digest(&body),
                        serde_json::to_string(&metadata)?
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if existing.is_some_and(|other| other != target_id.0.to_string()) {
                return Ok(MemoryResult::InvalidState);
            }
            let result = self.change(
                c,
                MemoryEdit::Correct {
                    id: target_id.clone(),
                    expected_revision: *expected_target_revision,
                    body,
                    metadata,
                },
            )?;
            let MemoryResult::Saved { revision, .. } = &result else {
                return Ok(result);
            };
            let key = target_id.0.to_string();
            let params = params![
                self.scope.namespace,
                self.scope.location,
                id,
                assertion,
                key,
                revision.0
            ];
            c.execute(
                "UPDATE agent_memory_evidence SET id=?5,assertion=?6
                 WHERE namespace=?1 AND scope=?2 AND id=?3 AND assertion=?4",
                params,
            )?;
            c.execute(
                "INSERT OR IGNORE INTO agent_memory_matches(namespace,scope,id,assertion,body,digest)
                 SELECT namespace,scope,?5,?6,body,digest FROM agent_memory_matches
                 WHERE namespace=?1 AND scope=?2 AND id=?3 AND assertion=?4",
                params,
            )?;
            accepted = Some(result);
        }
        let dismissed = self.change(
            c,
            MemoryEdit::Delete {
                id: self.id.clone(),
                expected_revision: self.expected_revision,
            },
        )?;
        if !matches!(dismissed, MemoryResult::Deleted { .. }) {
            return Err(invalid("pending memory changed during resolution"));
        }
        c.execute(
            "DELETE FROM agent_memory_matches WHERE namespace=? AND scope=? AND id=? AND assertion=?",
            params![self.scope.namespace,self.scope.location,id,assertion],
        )?;
        Ok(accepted.unwrap_or(dismissed))
    }

    fn change(&self, c: &Connection, edit: MemoryEdit) -> Result<MemoryResult, StoreError> {
        UserChange {
            source_scope: None,
            scope: self.scope.clone(),
            edit,
            operation: self.operation,
            at: self.at,
        }
        .apply(c)
    }
}
