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

//! Caller-owned original references. These records do not assert business journal facts.
use super::invalid;
use crate::{EventLog, StoreError, root::RootOwner};
use maka_plugin_core::{
    composition::InstanceId, deployment::DeploymentRef, operation::RecoveryRef,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

const MAX_PAGE: usize = 1024 * 1024;
const JS_SAFE: u64 = 9_007_199_254_740_991;

/// Caller-owned correlation only; no business outcome or execution authority.
/// Larger recovery data must use immutable references rather than inline JSON.
pub fn validate_recovery(value: &serde_json::Value) -> Result<usize, StoreError> {
    maka_plugin_core::json::check_delivery(value, MAX_PAGE - 2).map_err(invalid)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallerIntent {
    pub cursor: u64,
    pub caller: DeploymentRef,
    pub consumer: InstanceId,
    pub reference: RecoveryRef,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub recovery: serde_json::Value,
}
/// Peer attestation excludes caller-local recovery data. The receiving Host
/// still requires its private admission evidence; this is not a commit token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallerConfirmation {
    pub cursor: u64,
    pub caller: DeploymentRef,
    pub consumer: InstanceId,
    pub reference: RecoveryRef,
}
impl CallerIntent {
    /// Checks a bounded observation's shape, not whether a caller committed it.
    /// Deserialized observations are never `RecordedIntent` or effect authority.
    pub fn validate(&self) -> Result<(), StoreError> {
        self.confirmation().validate()?;
        validate_recovery(&self.recovery)?;
        // The complete intent must fit even as the first entry in a page's array.
        maka_plugin_core::json::encoded_size(self, MAX_PAGE - 2)
            .map_err(|error| invalid(format!("caller intent exceeds page byte limit: {error}")))?;
        Ok(())
    }
    pub fn confirmation(&self) -> CallerConfirmation {
        CallerConfirmation {
            cursor: self.cursor,
            caller: self.caller.clone(),
            consumer: self.consumer.clone(),
            reference: self.reference.clone(),
        }
    }
}
impl CallerConfirmation {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.cursor == 0 || self.cursor > JS_SAFE {
            return Err(invalid("invalid caller intent cursor"));
        }
        self.caller.validate().map_err(invalid)?;
        consumer_valid(&self.consumer)?;
        self.reference
            .validate()
            .map_err(|e| invalid(e.to_string()))?;
        Ok(())
    }
}
/// Only a confirmed caller commit constructs this token. It grants no Host authority.
/// Accepted executors retain it through real cleanup, independently of the waiter.
pub struct RecordedIntent {
    intent: CallerIntent,
    _owner: Arc<RootOwner>,
}
impl RecordedIntent {
    pub fn intent(&self) -> &CallerIntent {
        &self.intent
    }
    pub(crate) fn new(intent: CallerIntent, owner: Arc<RootOwner>) -> Self {
        Self {
            intent,
            _owner: owner,
        }
    }
}
pub(crate) fn consumer_valid(consumer: &InstanceId) -> Result<(), StoreError> {
    consumer
        .validate()
        .map_err(|error| invalid(error.to_string()))
}

fn read(
    connection: &Connection,
    domain: &str,
    deployment: Uuid,
    consumer: &InstanceId,
    operation: Uuid,
) -> Result<Option<CallerIntent>, StoreError> {
    read_inner(connection, domain, deployment, consumer, operation, true)
}

fn read_compat(
    connection: &Connection,
    domain: &str,
    deployment: Uuid,
    consumer: &InstanceId,
    operation: Uuid,
) -> Result<Option<CallerIntent>, StoreError> {
    let has_encoding: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('application_intents') WHERE name = 'reference_encoding')",
        )?
        .query_row([], |row| row.get(0))?;
    read_inner(
        connection,
        domain,
        deployment,
        consumer,
        operation,
        has_encoding,
    )
}

fn read_inner(
    connection: &Connection,
    domain: &str,
    deployment: Uuid,
    consumer: &InstanceId,
    operation: Uuid,
    has_encoding: bool,
) -> Result<Option<CallerIntent>, StoreError> {
    let sql = if has_encoding {
        "SELECT cursor, source_revision, reference_json, reference_encoding, recovery_json, recovery_encoding FROM application_intents WHERE deployment=? AND consumer=? AND operation=?"
    } else {
        "SELECT cursor, source_revision, reference_json, 0, recovery_json, 0 FROM application_intents WHERE deployment=? AND consumer=? AND operation=?"
    };
    let row = connection
        .prepare_cached(sql)?
        .query_row(
            params![
                deployment.to_string(),
                serde_json::to_string(consumer)?,
                operation.to_string()
            ],
            |row| {
                let ref_enc: i64 = row.get(3)?;
                let rec_enc: i64 = row.get(5)?;
                let reference_json = crate::content::decode_inline_text_with_conn(
                    connection,
                    row.get_ref(2)?,
                    ref_enc,
                )
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Blob,
                        Box::new(e),
                    )
                })?;
                let recovery_json = crate::content::decode_inline_text_with_conn(
                    connection,
                    row.get_ref(4)?,
                    rec_enc,
                )
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        4,
                        rusqlite::types::Type::Blob,
                        Box::new(e),
                    )
                })?;
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    reference_json,
                    recovery_json,
                ))
            },
        )
        .optional()?;
    row.map(|(cursor, source_revision, reference_json, recovery_json)| {
        let reference: RecoveryRef = serde_json::from_str(&reference_json)?;
        let recovery = serde_json::from_str(&recovery_json)?;
        if reference.operation != operation {
            return Err(StoreError::EventConflict);
        }
        let caller = DeploymentRef {
            state_domain: domain.into(),
            deployment,
            revision: source_revision as u64,
        };
        let intent = CallerIntent {
            cursor: cursor as u64,
            caller,
            consumer: consumer.clone(),
            reference,
            recovery,
        };
        intent.validate()?;
        Ok(intent)
    })
    .transpose()
}
impl EventLog {
    /// Exact caller correlation across source revisions. This is an observation,
    /// never a dispatch token or permission to retry an absent operation.
    pub async fn application_intent(
        &self,
        deployment: Uuid,
        consumer: InstanceId,
        operation: Uuid,
    ) -> Result<Option<CallerIntent>, StoreError> {
        let domain = self.application_domain()?;
        consumer_valid(&consumer)?;
        if deployment.is_nil() || operation.is_nil() {
            return Err(invalid("invalid caller intent identity"));
        }
        self.connection
            .read(move |connection| {
                read_compat(connection, &domain, deployment, &consumer, operation)
            })
            .await
    }

    /// Commit the exact original reference before dispatch. An unknown commit gives
    /// no token and cannot authorize sending; lookup only returns observation data.
    pub async fn record_application_intent(
        &self,
        caller: DeploymentRef,
        consumer: InstanceId,
        reference: RecoveryRef,
        recovery: serde_json::Value,
    ) -> Result<RecordedIntent, StoreError> {
        consumer_valid(&consumer)?;
        reference.validate().map_err(|e| invalid(e.to_string()))?;
        let loaded = self
            .load_application_at(&caller)
            .await?
            .ok_or_else(|| invalid("original caller source missing"))?;
        self.record_application_intent_from(&loaded.snapshot(), consumer, reference, recovery)
            .await
    }

    /// Reuse the immutable original caller evidence retained by an executor.
    /// Actual service admission and confirmed SQL persistence are still required.
    pub async fn record_application_intent_from(
        &self,
        source: &super::SourceSnapshot,
        consumer: InstanceId,
        reference: RecoveryRef,
        recovery: serde_json::Value,
    ) -> Result<RecordedIntent, StoreError> {
        consumer_valid(&consumer)?;
        source.check(self, &consumer)?;
        let caller = source.reference().clone();
        reference.validate().map_err(|e| invalid(e.to_string()))?;
        validate_recovery(&recovery)?;
        let encoded = serde_json::to_string(&reference)?;
        let encoded_recovery = serde_json::to_string(&recovery)?;
        let domain = self.application_domain()?;
        let owner = self.root_owner.as_ref().expect("owned caller Root").clone();
        let commits = self.commits.notice();
        self.connection
            .write(
                WriteIntent {
                    domain,
                    caller,
                    consumer,
                    reference,
                    recovery,
                    encoded,
                    encoded_recovery,
                    preencoded: None,
                    owner,
                },
                commits,
            )
            .await
    }
    /// Read original caller history across source revisions. The count limit is
    /// an upper bound; the complete JSON array also fits 1 MiB. Continue after
    /// the last returned cursor. Never returns an execution token.
    pub async fn application_intents(
        &self,
        deployment: Uuid,
        consumer: InstanceId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<CallerIntent>, StoreError> {
        consumer_valid(&consumer)?;
        self.application_intent_page(deployment, Some(consumer), after, limit)
            .await
    }

    /// Trusted caller-deployment observation. The native capability adapter
    /// separately grants this scope; returned references never authorize effects.
    pub async fn application_deployment_intents(
        &self,
        deployment: Uuid,
        after: u64,
        limit: usize,
    ) -> Result<Vec<CallerIntent>, StoreError> {
        self.application_intent_page(deployment, None, after, limit)
            .await
    }

    async fn application_intent_page(
        &self,
        deployment: Uuid,
        consumer: Option<InstanceId>,
        after: u64,
        limit: usize,
    ) -> Result<Vec<CallerIntent>, StoreError> {
        let domain = self.application_domain()?;
        if deployment.is_nil() || after > JS_SAFE || !(1..=128).contains(&limit) {
            return Err(invalid("invalid caller intent page"));
        }
        self.connection.read(move |connection| {
            let tx = Transaction::new_unchecked(connection, TransactionBehavior::Deferred)?;
            let consumer = consumer.as_ref().map(serde_json::to_string).transpose()?;
            let sql = if consumer.is_some() {
                "SELECT CASE WHEN length(CAST(operation AS BLOB)) = 36 THEN operation END AS operation, consumer FROM application_intents WHERE deployment=?1 AND cursor>?2 AND consumer=?4 ORDER BY cursor LIMIT ?3"
            } else {
                "SELECT CASE WHEN length(CAST(operation AS BLOB)) = 36 THEN operation END AS operation, consumer FROM application_intents WHERE deployment=?1 AND cursor>?2 ORDER BY cursor LIMIT ?3"
            };
            let operations = {
                let mut statement = tx.prepare_cached(sql)?;
                let decode = |row: &rusqlite::Row<'_>| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?));
                let rows = if let Some(consumer) = consumer {
                    statement.query_map(params![deployment.to_string(), after as i64, limit as i64, consumer], decode)?
                } else {
                    statement.query_map(params![deployment.to_string(), after as i64, limit as i64], decode)?
                };
                rows.collect::<Result<Vec<_>, _>>()?
            };
            let mut intents = Vec::with_capacity(operations.len());
            let mut bytes = 2; // The complete array, including brackets and commas.
            for (operation, consumer) in operations {
                let operation = operation.ok_or_else(|| invalid("invalid caller operation"))?;
                let consumer: InstanceId = serde_json::from_str(&consumer.ok_or_else(|| invalid("invalid caller consumer"))?)?;
                consumer_valid(&consumer)?;
                let intent = read_compat(&tx,&domain,deployment,&consumer,Uuid::parse_str(&operation).map_err(|_| invalid("invalid caller operation"))?)?.ok_or_else(|| invalid("caller intent disappeared"))?;
                let encoded = serde_json::to_string(&intent)?;
                let size = encoded.len() + usize::from(!intents.is_empty());
                if size > MAX_PAGE.saturating_sub(bytes) { break; }
                bytes += size;
                intents.push(intent);
            }
            tx.commit()?;
            Ok(intents)
        }).await
    }
}

pub(crate) struct PreencodedIntent {
    pub(crate) reference: (Vec<u8>, i64),
    pub(crate) recovery: (Vec<u8>, i64),
}

pub(crate) fn encode_intent_fields(
    encoded_reference: &str,
    encoded_recovery: &str,
) -> Result<PreencodedIntent, StoreError> {
    let enc_ref = crate::content::encode(encoded_reference.as_bytes())?;
    let enc_rec = crate::content::encode(encoded_recovery.as_bytes())?;
    Ok(PreencodedIntent {
        reference: (enc_ref.payload.into_owned(), enc_ref.encoding),
        recovery: (enc_rec.payload.into_owned(), enc_rec.encoding),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_intent(
    connection: &Connection,
    domain: &str,
    caller: DeploymentRef,
    consumer: InstanceId,
    reference: RecoveryRef,
    recovery: serde_json::Value,
    encoded: &str,
    encoded_recovery: &str,
    preencoded: Option<&PreencodedIntent>,
) -> Result<(CallerIntent, bool), StoreError> {
    let old = read(
        connection,
        domain,
        caller.deployment,
        &consumer,
        reference.operation,
    )?;
    let changed = old.is_none();
    let intent = if let Some(old) = old {
        if old.reference != reference || old.recovery != recovery {
            return Err(StoreError::EventConflict);
        }
        // The first source and original reference survive later caller updates.
        old
    } else {
        super::operations::require_source(connection, &caller)?;
        let (ref_bytes, ref_enc, rec_bytes, rec_enc) = match preencoded {
            Some(pre) => (
                std::borrow::Cow::Borrowed(pre.reference.0.as_slice()),
                pre.reference.1,
                std::borrow::Cow::Borrowed(pre.recovery.0.as_slice()),
                pre.recovery.1,
            ),
            None => {
                let enc_ref = crate::content::encode(encoded.as_bytes())?;
                let enc_rec = crate::content::encode(encoded_recovery.as_bytes())?;
                (
                    enc_ref.payload,
                    enc_ref.encoding,
                    enc_rec.payload,
                    enc_rec.encoding,
                )
            }
        };
        connection
            .prepare_cached("INSERT INTO application_intents (deployment,consumer,operation,source_revision,reference_json,reference_encoding,recovery_json,recovery_encoding) VALUES (?,?,?,?,?,?,?,?)")?
            .execute(params![
                caller.deployment.to_string(),
                serde_json::to_string(&consumer)?,
                reference.operation.to_string(),
                caller.revision as i64,
                ref_bytes.as_ref(),
                ref_enc,
                rec_bytes.as_ref(),
                rec_enc,
            ])?;
        let intent = CallerIntent {
            cursor: connection.last_insert_rowid() as u64,
            caller,
            consumer,
            reference,
            recovery,
        };
        intent.validate()?;
        intent
    };
    Ok((intent, changed))
}

pub(crate) struct WriteIntent {
    domain: String,
    caller: DeploymentRef,
    consumer: InstanceId,
    reference: RecoveryRef,
    recovery: serde_json::Value,
    encoded: String,
    encoded_recovery: String,
    preencoded: Option<PreencodedIntent>,
    owner: Arc<RootOwner>,
}
pub(crate) struct IntentValue {
    intent: CallerIntent,
    owner: Arc<RootOwner>,
}
impl crate::writeback::Statement for WriteIntent {
    type Value = IntentValue;
    type Output = RecordedIntent;
    const PREPARE_OFF_THREAD: bool = true;
    fn prepare(mut self) -> Result<Self, StoreError> {
        self.preencoded = Some(encode_intent_fields(&self.encoded, &self.encoded_recovery)?);
        Ok(self)
    }
    fn execute(
        &self,
        connection: &Connection,
    ) -> Result<crate::writeback::Prepared<Self::Value>, StoreError> {
        let (intent, changed) = execute_intent(
            connection,
            &self.domain,
            self.caller.clone(),
            self.consumer.clone(),
            self.reference.clone(),
            self.recovery.clone(),
            &self.encoded,
            &self.encoded_recovery,
            self.preencoded.as_ref(),
        )?;
        Ok(crate::writeback::Prepared {
            value: IntentValue {
                intent,
                owner: self.owner.clone(),
            },
            changed,
            notification: crate::writeback::Notification::METADATA,
        })
    }
    fn committed(IntentValue { intent, owner }: Self::Value) -> Self::Output {
        RecordedIntent::new(intent, owner)
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::EventConflict | StoreError::InvalidTransition(_)
        )
    }
}
