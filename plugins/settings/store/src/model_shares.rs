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

use crate::{ConfigError, ConfigurationStore, Result, TransactionMode};
use maka_agent_facts::configuration::policy::{
    ExternalAgentShareScope, ModelShareScope, ShareScope,
};
use maka_agent_facts::configuration::validation::MAX_SAFE_INTEGER;
use maka_remote_pairing::{
    model_share::{ModelShareGrant, ModelShareScopeSummary, ScopeSelectionMode},
    parse_peer_id,
    room_invite::RoomRoutes,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelShareSourceState {
    Pending,
    Active,
    Revoked,
    Expired,
    Exhausted,
}

impl ModelShareSourceState {
    pub fn granted(
        expires_at_ms: Option<u64>,
        token_limit: Option<u64>,
        tokens_used: u64,
        now_ms: u64,
    ) -> Self {
        if expires_at_ms.is_some_and(|exp| exp <= now_ms) {
            Self::Expired
        } else if token_limit.is_some_and(|cap| tokens_used >= cap) {
            Self::Exhausted
        } else {
            Self::Active
        }
    }

    pub fn follows_provider(self) -> bool {
        matches!(self, Self::Active | Self::Exhausted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
            Self::Exhausted => "exhausted",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "pending" => Ok(Self::Pending),
            "active" => Ok(Self::Active),
            "revoked" => Ok(Self::Revoked),
            "expired" => Ok(Self::Expired),
            "exhausted" => Ok(Self::Exhausted),
            other => Err(ConfigError::Invalid(format!(
                "invalid model share source state: {other}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelShareRecord {
    pub share_id: String,
    pub scope: ShareScope,
    pub note: String,
    pub invite_expires_at_ms: u64,
    pub grant_expires_at_ms: Option<u64>,
    pub token_limit: Option<u64>,
    pub tokens_used: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub redeemed_at_ms: Option<u64>,
    pub consumer_peer_id: Option<String>,
    pub consumer_name: String,
    pub last_seen_at_ms: Option<u64>,
    pub revoked_at_ms: Option<u64>,
}

impl ModelShareRecord {
    pub fn is_revoked(&self) -> bool {
        self.revoked_at_ms.is_some()
    }

    pub fn state_at(&self, now_ms: u64) -> ModelShareSourceState {
        if self.is_revoked() {
            ModelShareSourceState::Revoked
        } else if self.redeemed_at_ms.is_none() {
            if self.invite_expires_at_ms <= now_ms
                || self.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms)
            {
                ModelShareSourceState::Expired
            } else {
                ModelShareSourceState::Pending
            }
        } else {
            ModelShareSourceState::granted(
                self.grant_expires_at_ms,
                self.token_limit,
                self.tokens_used,
                now_ms,
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelShareSourceRecord {
    pub source_id: String,
    pub provider_peer_id: String,
    pub share_id: String,
    pub provider_root_id: String,
    pub provider_name: String,
    pub note: String,
    pub key_file: String,
    pub routes: RoomRoutes,
    pub scope_summary: ModelShareScopeSummary,
    pub state: ModelShareSourceState,
    pub expires_at_ms: Option<u64>,
    pub token_limit: Option<u64>,
    pub tokens_used: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub last_connected_at_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct NewModelShare {
    pub share_id: String,
    pub secret_hash: [u8; 32],
    pub scope: ShareScope,
    pub note: String,
    pub invite_expires_at_ms: u64,
    pub grant_expires_at_ms: Option<u64>,
    pub token_limit: Option<u64>,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug)]
pub struct BeginConnectModelShareSource {
    pub provider_peer_id: String,
    pub share_id: String,
    pub provider_root_id: String,
    pub provider_name: String,
    pub note: String,
    pub routes: RoomRoutes,
    pub scope_summary: ModelShareScopeSummary,
    pub expires_at_ms: Option<u64>,
    pub token_limit: Option<u64>,
    pub tokens_used: u64,
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedeemOutcome {
    Redeemed(Box<ModelShareRecord>),
    Denied(&'static str),
}

pub fn summarize_scope(scope: &ShareScope) -> ModelShareScopeSummary {
    let (models_mode, connection_count, model_count) = match &scope.models {
        ModelShareScope::None => (ScopeSelectionMode::None, 0, 0),
        ModelShareScope::All => (ScopeSelectionMode::All, 0, 0),
        ModelShareScope::Selected {
            connection_ids,
            models,
        } => (
            ScopeSelectionMode::Selected,
            u32::try_from(connection_ids.len()).unwrap_or(u32::MAX),
            u32::try_from(models.len()).unwrap_or(u32::MAX),
        ),
    };
    let (external_mode, external_count) = match &scope.external_agents {
        ExternalAgentShareScope::None => (ScopeSelectionMode::None, 0),
        ExternalAgentShareScope::All => (ScopeSelectionMode::All, 0),
        ExternalAgentShareScope::Selected { runtimes } => (
            ScopeSelectionMode::Selected,
            u32::try_from(runtimes.len()).unwrap_or(u32::MAX),
        ),
    };
    ModelShareScopeSummary {
        models_mode,
        connection_count,
        model_count,
        external_mode,
        external_count,
    }
}

pub fn validate_key_file_name(key_file: &str) -> Result<()> {
    if key_file.is_empty()
        || key_file.contains(['/', '\\'])
        || key_file.contains("..")
        || !key_file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(ConfigError::Invalid(
            "invalid model share key file name".into(),
        ));
    }
    Ok(())
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| ConfigError::Invalid("integer overflow".into()))
}

fn opt_to_i64(value: Option<u64>) -> Result<Option<i64>> {
    value.map(to_i64).transpose()
}

fn to_u64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| ConfigError::Invalid("negative integer".into()))
}

fn opt_to_u64(value: Option<i64>) -> Result<Option<u64>> {
    value.map(to_u64).transpose()
}

fn decode_share_row(row: &Row<'_>) -> rusqlite::Result<ModelShareRecord> {
    let scope_json: String = row.get(1)?;
    let scope: ShareScope = serde_json::from_str(&scope_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let conv = |col: usize, v: i64| -> rusqlite::Result<u64> {
        u64::try_from(v).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                col,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })
    };
    let opt_conv = |col: usize, v: Option<i64>| -> rusqlite::Result<Option<u64>> {
        v.map(|x| conv(col, x)).transpose()
    };
    Ok(ModelShareRecord {
        share_id: row.get(0)?,
        scope,
        note: row.get(2)?,
        invite_expires_at_ms: conv(3, row.get(3)?)?,
        grant_expires_at_ms: opt_conv(4, row.get(4)?)?,
        created_at_ms: conv(5, row.get(5)?)?,
        updated_at_ms: conv(6, row.get(6)?)?,
        redeemed_at_ms: opt_conv(7, row.get(7)?)?,
        consumer_peer_id: row.get(8)?,
        consumer_name: row.get(9)?,
        last_seen_at_ms: opt_conv(10, row.get(10)?)?,
        revoked_at_ms: opt_conv(11, row.get(11)?)?,
        token_limit: opt_conv(12, row.get(12)?)?,
        tokens_used: conv(13, row.get(13)?)?,
    })
}

fn decode_source_row(row: &Row<'_>) -> rusqlite::Result<ModelShareSourceRecord> {
    let routes_json: String = row.get(7)?;
    let routes: RoomRoutes = serde_json::from_str(&routes_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let summary_json: String = row.get(8)?;
    let scope_summary: ModelShareScopeSummary =
        serde_json::from_str(&summary_json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let state_raw: String = row.get(9)?;
    let state = ModelShareSourceState::parse(&state_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let conv = |col: usize, v: i64| -> rusqlite::Result<u64> {
        u64::try_from(v).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                col,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })
    };
    let opt_conv = |col: usize, v: Option<i64>| -> rusqlite::Result<Option<u64>> {
        v.map(|x| conv(col, x)).transpose()
    };
    Ok(ModelShareSourceRecord {
        source_id: row.get(0)?,
        provider_peer_id: row.get(1)?,
        share_id: row.get(2)?,
        provider_root_id: row.get(3)?,
        provider_name: row.get(4)?,
        note: row.get(5)?,
        key_file: row.get(6)?,
        routes,
        scope_summary,
        state,
        expires_at_ms: opt_conv(10, row.get(10)?)?,
        created_at_ms: conv(11, row.get(11)?)?,
        updated_at_ms: conv(12, row.get(12)?)?,
        last_connected_at_ms: opt_conv(13, row.get(13)?)?,
        token_limit: opt_conv(14, row.get(14)?)?,
        tokens_used: conv(15, row.get(15)?)?,
    })
}

const SELECT_SHARE_COLS: &str = "share_id, scope_json, note, invite_expires_at_ms, grant_expires_at_ms, created_at_ms, updated_at_ms, redeemed_at_ms, consumer_peer_id, consumer_name, last_seen_at_ms, revoked_at_ms, token_limit, tokens_used";

const SELECT_SOURCE_COLS: &str = "source_id, provider_peer_id, share_id, provider_root_id, provider_name, note, key_file, routes_json, scope_summary_json, state, expires_at_ms, created_at_ms, updated_at_ms, last_connected_at_ms, token_limit, tokens_used";

fn load_share(tx: &Connection, share_id: &str) -> Result<Option<ModelShareRecord>> {
    tx.query_row(
        &format!("SELECT {SELECT_SHARE_COLS} FROM model_shares WHERE share_id = ?1"),
        params![share_id],
        decode_share_row,
    )
    .optional()
    .map_err(Into::into)
}

fn load_source(tx: &Connection, source_id: &str) -> Result<Option<ModelShareSourceRecord>> {
    tx.query_row(
        &format!("SELECT {SELECT_SOURCE_COLS} FROM model_share_sources WHERE source_id = ?1"),
        params![source_id],
        decode_source_row,
    )
    .optional()
    .map_err(Into::into)
}

impl ConfigurationStore {
    pub async fn create_model_share(&self, input: NewModelShare) -> Result<ModelShareRecord> {
        let mut scope = input.scope;
        scope.normalize();
        if scope.is_empty() {
            return Err(ConfigError::Invalid(
                "model share scope must select at least one model or external agent".into(),
            ));
        }
        let scope_json = serde_json::to_string(&scope)
            .map_err(|e| ConfigError::Invalid(format!("invalid share scope: {e}")))?;
        let share_id = input.share_id;
        let secret_hash = input.secret_hash;
        let note = input.note;
        let invite_exp = to_i64(input.invite_expires_at_ms)?;
        let grant_exp = opt_to_i64(input.grant_expires_at_ms)?;
        let token_limit = opt_to_i64(input.token_limit)?;
        let created_at = to_i64(input.created_at_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            tx.execute(
                "INSERT INTO model_shares (
                    share_id, secret_hash, scope_json, note,
                    invite_expires_at_ms, grant_expires_at_ms,
                    created_at_ms, updated_at_ms, token_limit
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
                params![
                    share_id,
                    secret_hash.as_slice(),
                    scope_json,
                    note,
                    invite_exp,
                    grant_exp,
                    created_at,
                    token_limit
                ],
            )?;
            load_share(tx, &share_id)?
                .ok_or_else(|| ConfigError::Invalid("failed to read created model share".into()))
        })
        .await
    }

    pub async fn reissue_model_share_invite(
        &self,
        share_id: String,
        new_secret_hash: [u8; 32],
        new_invite_expires_at_ms: u64,
        now_ms: u64,
    ) -> Result<Option<ModelShareRecord>> {
        let invite_exp = to_i64(new_invite_expires_at_ms)?;
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            let Some(existing) = load_share(tx, &share_id)? else {
                return Ok(None);
            };
            if existing.revoked_at_ms.is_some() {
                return Err(ConfigError::Invalid(
                    "cannot reissue invite for a revoked model share".into(),
                ));
            }
            if existing
                .grant_expires_at_ms
                .is_some_and(|exp| exp <= now_ms)
            {
                return Err(ConfigError::Invalid(
                    "cannot reissue invite for an expired model share".into(),
                ));
            }
            tx.execute(
                "UPDATE model_shares
                 SET secret_hash = ?2, invite_expires_at_ms = ?3, updated_at_ms = ?4
                 WHERE share_id = ?1 AND revoked_at_ms IS NULL",
                params![share_id, new_secret_hash.as_slice(), invite_exp, now],
            )?;
            load_share(tx, &share_id)
        })
        .await
    }

    pub async fn redeem_model_share(
        &self,
        share_id: String,
        secret_hash: [u8; 32],
        consumer_peer_id: String,
        consumer_name: String,
        now_ms: u64,
    ) -> Result<RedeemOutcome> {
        parse_peer_id(&consumer_peer_id)
            .map_err(|_| ConfigError::Invalid("invalid consumer peer ID".into()))?;
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            type ModelShareRedeemRow = (
                Vec<u8>,
                Option<i64>,
                Option<i64>,
                i64,
                Option<i64>,
                Option<String>,
            );
            let row: Option<ModelShareRedeemRow> = tx
                .query_row(
                    "SELECT secret_hash, revoked_at_ms, grant_expires_at_ms, invite_expires_at_ms, redeemed_at_ms, consumer_peer_id
                     FROM model_shares WHERE share_id = ?1",
                    params![share_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
                )
                .optional()?;
            let Some((stored_hash, revoked_at, grant_exp, invite_exp, redeemed_at, bound_peer)) = row else {
                return Ok(RedeemOutcome::Denied("share not found"));
            };
            if stored_hash.as_slice() != secret_hash.as_slice() {
                return Ok(RedeemOutcome::Denied("invalid share secret"));
            }
            if revoked_at.is_some() {
                return Ok(RedeemOutcome::Denied("share has been revoked"));
            }
            let grant_exp_u64 = opt_to_u64(grant_exp)?;
            if grant_exp_u64.is_some_and(|exp| exp <= now_ms) {
                return Ok(RedeemOutcome::Denied("share has expired"));
            }
            let invite_exp_u64 = to_u64(invite_exp)?;
            if redeemed_at.is_some() {
                if bound_peer.as_deref() != Some(consumer_peer_id.as_str()) {
                    return Ok(RedeemOutcome::Denied("share already redeemed by another peer"));
                }
                if invite_exp_u64 <= now_ms {
                    return Ok(RedeemOutcome::Denied("invite has expired"));
                }
                tx.execute(
                    "UPDATE model_shares
                     SET consumer_name = CASE WHEN ?2 <> '' THEN ?2 ELSE consumer_name END,
                         last_seen_at_ms = ?3,
                         updated_at_ms = ?3
                     WHERE share_id = ?1",
                    params![share_id, consumer_name, now],
                )?;
                let record = load_share(tx, &share_id)?
                    .ok_or_else(|| ConfigError::Invalid("missing share after retry".into()))?;
                return Ok(RedeemOutcome::Redeemed(Box::new(record)));
            }
            if invite_exp_u64 <= now_ms {
                return Ok(RedeemOutcome::Denied("invite has expired"));
            }
            let updated = tx.execute(
                "UPDATE model_shares
                 SET redeemed_at_ms = ?2,
                     consumer_peer_id = ?3,
                     consumer_name = ?4,
                     last_seen_at_ms = ?2,
                     updated_at_ms = ?2
                 WHERE share_id = ?1 AND redeemed_at_ms IS NULL AND revoked_at_ms IS NULL",
                params![share_id, now, consumer_peer_id, consumer_name],
            )?;
            if updated != 1 {
                return Ok(RedeemOutcome::Denied("share already redeemed"));
            }
            let record = load_share(tx, &share_id)?
                .ok_or_else(|| ConfigError::Invalid("missing share after redeem".into()))?;
            Ok(RedeemOutcome::Redeemed(Box::new(record)))
        })
        .await
    }

    pub async fn update_model_share(
        &self,
        share_id: String,
        scope: Option<ShareScope>,
        note: Option<String>,
        grant_expires_at_ms: Option<Option<u64>>,
        token_limit: Option<Option<u64>>,
        now_ms: u64,
    ) -> Result<Option<ModelShareRecord>> {
        let normalized_scope = if let Some(mut next_scope) = scope {
            next_scope.normalize();
            if next_scope.is_empty() {
                return Err(ConfigError::Invalid(
                    "model share scope must select at least one model or external agent".into(),
                ));
            }
            Some(
                serde_json::to_string(&next_scope)
                    .map_err(|e| ConfigError::Invalid(format!("invalid share scope: {e}")))?,
            )
        } else {
            None
        };
        let now = to_i64(now_ms)?;
        let next_exp = match grant_expires_at_ms {
            Some(inner) => Some(opt_to_i64(inner)?),
            None => None,
        };
        self.transaction(TransactionMode::Immediate, move |tx| {
            let Some(existing) = load_share(tx, &share_id)? else {
                return Ok(None);
            };
            if existing.revoked_at_ms.is_some() {
                return Err(ConfigError::Invalid(
                    "cannot update a revoked model share".into(),
                ));
            }
            let scope_json = normalized_scope
                .unwrap_or_else(|| serde_json::to_string(&existing.scope).expect("valid scope"));
            let note_val = note.unwrap_or(existing.note);
            let exp_val = match next_exp {
                Some(explicit) => explicit,
                None => opt_to_i64(existing.grant_expires_at_ms)?,
            };
            tx.execute(
                "UPDATE model_shares
                 SET scope_json = ?2, note = ?3, grant_expires_at_ms = ?4, updated_at_ms = ?5, token_limit = ?6
                 WHERE share_id = ?1 AND revoked_at_ms IS NULL",
                params![share_id, scope_json, note_val, exp_val, now, opt_to_i64(token_limit.unwrap_or(existing.token_limit))?],
            )?;
            load_share(tx, &share_id)
        })
        .await
    }

    pub async fn record_model_share_tokens(
        &self,
        share_id: String,
        delta_tokens: u64,
    ) -> Result<(u64, Option<u64>)> {
        let delta = to_i64(delta_tokens.min(MAX_SAFE_INTEGER))?;
        self.transaction(TransactionMode::ShareSnapshot, move |tx| {
            let (used, limit) = tx.query_row(
                "UPDATE model_shares SET tokens_used = MIN(tokens_used + ?1, ?3)
                 WHERE share_id = ?2 RETURNING tokens_used, token_limit",
                params![delta, share_id, to_i64(MAX_SAFE_INTEGER)?],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok((to_u64(used)?, opt_to_u64(limit)?))
        })
        .await
    }

    pub async fn revoke_model_share(&self, share_id: String, now_ms: u64) -> Result<bool> {
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            let changed = tx.execute(
                "UPDATE model_shares
                 SET revoked_at_ms = ?2, updated_at_ms = ?2
                 WHERE share_id = ?1 AND revoked_at_ms IS NULL",
                params![share_id, now],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn touch_model_share_last_seen(&self, share_id: String, now_ms: u64) -> Result<()> {
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            tx.execute(
                "UPDATE model_shares SET last_seen_at_ms = ?2 WHERE share_id = ?1",
                params![share_id, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_model_share(&self, share_id: String) -> Result<Option<ModelShareRecord>> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            load_share(tx, &share_id)
        })
        .await
    }

    pub async fn list_model_shares(&self) -> Result<Vec<ModelShareRecord>> {
        self.transaction(TransactionMode::Deferred, |tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {SELECT_SHARE_COLS} FROM model_shares ORDER BY created_at_ms DESC, share_id ASC"
            ))?;
            let rows = stmt
                .query_map([], decode_share_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    pub async fn begin_connect_model_share_source(
        &self,
        input: BeginConnectModelShareSource,
    ) -> Result<ModelShareSourceRecord> {
        parse_peer_id(&input.provider_peer_id)
            .map_err(|_| ConfigError::Invalid("invalid provider peer ID".into()))?;
        let stripped_routes = input.routes.stripped_grants();
        let routes_json = serde_json::to_string(&stripped_routes)
            .map_err(|e| ConfigError::Invalid(format!("invalid routes: {e}")))?;
        let summary_json = serde_json::to_string(&input.scope_summary)
            .map_err(|e| ConfigError::Invalid(format!("invalid scope summary: {e}")))?;
        let expires_at = opt_to_i64(input.expires_at_ms)?;
        let token_limit = opt_to_i64(input.token_limit)?;
        let tokens_used = to_i64(input.tokens_used)?;
        let now = to_i64(input.now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            let existing: Option<ModelShareSourceRecord> = tx
                .query_row(
                    &format!(
                        "SELECT {SELECT_SOURCE_COLS} FROM model_share_sources
                         WHERE provider_peer_id = ?1 AND share_id = ?2"
                    ),
                    params![input.provider_peer_id, input.share_id],
                    decode_source_row,
                )
                .optional()?;
            if let Some(record) = existing {
                if record.state == ModelShareSourceState::Revoked {
                    return Err(ConfigError::Invalid(
                        "this model share was revoked; remove it before connecting a new invite"
                            .into(),
                    ));
                }
                if record.state != ModelShareSourceState::Pending {
                    return Ok(record);
                }
                tx.execute(
                    "UPDATE model_share_sources
                     SET provider_name = ?2, note = ?3, scope_summary_json = ?4,
                         expires_at_ms = ?5, updated_at_ms = ?6, token_limit = ?7, tokens_used = ?8
                     WHERE source_id = ?1",
                    params![
                        record.source_id,
                        input.provider_name,
                        input.note,
                        summary_json,
                        expires_at,
                        now,
                        token_limit,
                        tokens_used
                    ],
                )?;
                return load_source(tx, &record.source_id)?
                    .ok_or_else(|| ConfigError::Invalid("missing source after update".into()));
            }
            let source_id = Uuid::new_v4().simple().to_string();
            let key_file = format!("model-share-{}.ed25519", Uuid::new_v4().simple());
            validate_key_file_name(&key_file)?;
            tx.execute(
                "INSERT INTO model_share_sources (
                    source_id, provider_peer_id, share_id, provider_root_id,
                    provider_name, note, key_file, routes_json, scope_summary_json,
                    state, expires_at_ms, created_at_ms, updated_at_ms, token_limit, tokens_used
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, ?11, ?11, ?12, ?13)",
                params![
                    source_id,
                    input.provider_peer_id,
                    input.share_id,
                    input.provider_root_id,
                    input.provider_name,
                    input.note,
                    key_file,
                    routes_json,
                    summary_json,
                    expires_at,
                    now,
                    token_limit,
                    tokens_used
                ],
            )?;
            load_source(tx, &source_id)?
                .ok_or_else(|| ConfigError::Invalid("missing source after insert".into()))
        })
        .await
    }

    pub async fn sync_model_share_source(
        &self,
        source_id: String,
        grant: ModelShareGrant,
        routes: Option<RoomRoutes>,
        now_ms: u64,
    ) -> Result<Option<ModelShareSourceRecord>> {
        let ModelShareGrant {
            provider_name,
            note,
            scope_summary,
            grant_expires_at_ms: expires_at_ms,
            token_limit,
            tokens_used,
        } = grant;
        let routes_json = routes
            .map(|r| serde_json::to_string(&r))
            .transpose()
            .map_err(|e| ConfigError::Invalid(format!("invalid routes: {e}")))?;
        let summary_json = serde_json::to_string(&scope_summary)
            .map_err(|e| ConfigError::Invalid(format!("invalid scope summary: {e}")))?;
        let state = ModelShareSourceState::granted(expires_at_ms, token_limit, tokens_used, now_ms);
        let expires_at_ms = opt_to_i64(expires_at_ms)?;
        let token_limit = opt_to_i64(token_limit)?;
        let tokens_used = to_i64(tokens_used)?;
        let now_ms = to_i64(now_ms)?;
        self.transaction(TransactionMode::ShareSnapshot, move |tx| {
            tx.query_row(
                &format!(
                    "UPDATE model_share_sources
                 SET provider_name = ?2, note = ?3, routes_json = COALESCE(?4, routes_json),
                     scope_summary_json = ?5, state = ?6, expires_at_ms = ?7,
                     token_limit = ?8, tokens_used = ?9,
                     updated_at_ms = ?10, last_connected_at_ms = ?10
                 WHERE source_id = ?1 AND state <> 'revoked' RETURNING {SELECT_SOURCE_COLS}"
                ),
                params![
                    source_id,
                    provider_name,
                    note,
                    routes_json,
                    summary_json,
                    state.as_str(),
                    expires_at_ms,
                    token_limit,
                    tokens_used,
                    now_ms
                ],
                decode_source_row,
            )
            .optional()
            .map_err(Into::into)
        })
        .await
    }

    pub async fn update_model_share_source_routes(
        &self,
        source_id: String,
        routes: RoomRoutes,
        now_ms: u64,
    ) -> Result<bool> {
        let routes_json = serde_json::to_string(&routes)
            .map_err(|e| ConfigError::Invalid(format!("invalid routes: {e}")))?;
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            let changed = tx.execute(
                "UPDATE model_share_sources
                 SET routes_json = ?2, updated_at_ms = ?3
                 WHERE source_id = ?1 AND state IN ('active', 'exhausted')",
                params![source_id, routes_json, now],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn mark_model_share_source_terminal(
        &self,
        source_id: String,
        state: ModelShareSourceState,
        now_ms: u64,
    ) -> Result<bool> {
        if !matches!(
            state,
            ModelShareSourceState::Revoked | ModelShareSourceState::Expired
        ) {
            return Err(ConfigError::Invalid(
                "terminal state must be revoked or expired".into(),
            ));
        }
        let now = to_i64(now_ms)?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            let changed = tx.execute(
                "UPDATE model_share_sources
                 SET state = ?2, updated_at_ms = ?3
                 WHERE source_id = ?1 AND state <> 'revoked'",
                params![source_id, state.as_str(), now],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn remove_model_share_source(&self, source_id: String) -> Result<Option<String>> {
        self.transaction(TransactionMode::Immediate, move |tx| {
            let key_file: Option<String> = tx
                .query_row(
                    "DELETE FROM model_share_sources WHERE source_id = ?1 RETURNING key_file",
                    params![source_id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(key_file)
        })
        .await
    }

    pub async fn get_model_share_source(
        &self,
        source_id: String,
    ) -> Result<Option<ModelShareSourceRecord>> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            load_source(tx, &source_id)
        })
        .await
    }

    pub async fn find_model_share_source_by_provider_share(
        &self,
        provider_peer_id: String,
        share_id: String,
    ) -> Result<Option<ModelShareSourceRecord>> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            tx.query_row(
                &format!(
                    "SELECT {SELECT_SOURCE_COLS} FROM model_share_sources
                     WHERE provider_peer_id = ?1 AND share_id = ?2"
                ),
                params![provider_peer_id, share_id],
                decode_source_row,
            )
            .optional()
            .map_err(Into::into)
        })
        .await
    }

    pub async fn list_model_share_sources(&self) -> Result<Vec<ModelShareSourceRecord>> {
        self.transaction(TransactionMode::Deferred, |tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {SELECT_SOURCE_COLS} FROM model_share_sources ORDER BY created_at_ms DESC, source_id ASC"
            ))?;
            let rows = stmt
                .query_map([], decode_source_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::policy::ScopedModelRef;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_remote_pairing::DeviceIdentity;
    use std::sync::Arc;

    async fn test_store() -> (tempfile::TempDir, ConfigurationStore) {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("state-root");
        let owner = Arc::new(
            RootOwner::create(&root_dir, &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let store = ConfigurationStore::for_root(owner).await.unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn concurrent_usage_survives_limit_edits_and_time_wins_at_expiry() {
        let (_dir, store) = test_store().await;
        let store = Arc::new(store);
        let id = "shared".to_owned();
        let pending = store
            .create_model_share(NewModelShare {
                share_id: id.clone(),
                secret_hash: [1; 32],
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: String::new(),
                invite_expires_at_ms: 100,
                grant_expires_at_ms: None,
                token_limit: None,
                created_at_ms: 1,
            })
            .await
            .unwrap();
        assert_eq!(pending.state_at(99), ModelShareSourceState::Pending);
        assert_eq!(pending.state_at(100), ModelShareSourceState::Expired);
        let shortened = store
            .update_model_share(id.clone(), None, None, Some(Some(10)), None, 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shortened.state_at(9), ModelShareSourceState::Pending);
        assert_eq!(shortened.state_at(10), ModelShareSourceState::Expired);
        let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let redeemed = store
            .redeem_model_share(id.clone(), [1; 32], peer, "Bob".into(), 2)
            .await
            .unwrap();
        assert!(matches!(redeemed, RedeemOutcome::Redeemed(_)));
        let revision = store.change_revision();
        let mut writers = tokio::task::JoinSet::new();
        for _ in 0..32 {
            let store = store.clone();
            let id = id.clone();
            writers.spawn(async move { store.record_model_share_tokens(id, 10).await.unwrap() });
        }
        let mut totals = Vec::new();
        while let Some(result) = writers.join_next().await {
            let (total, limit) = result.unwrap();
            assert_eq!(limit, None);
            totals.push(total);
        }
        assert_eq!(store.change_revision(), revision);
        totals.sort_unstable();
        assert_eq!(totals, (10..=320).step_by(10).collect::<Vec<_>>());
        let change = async |expiry, limit| {
            store
                .update_model_share(id.clone(), None, None, expiry, limit, 3)
                .await
                .unwrap()
                .unwrap()
        };
        use ModelShareSourceState::*;
        let token_only = change(Some(None), Some(Some(320))).await;
        assert_eq!(token_only.state_at(4), Exhausted);
        let both = change(Some(Some(20)), Some(Some(321))).await;
        assert_eq!(both.tokens_used, 320);
        assert_eq!(both.state_at(19), Active);
        assert_eq!(both.state_at(20), Expired);
        assert_eq!(
            store
                .record_model_share_tokens(id.clone(), 5)
                .await
                .unwrap(),
            (325, Some(321))
        );
        let over = store.get_model_share(id.clone()).await.unwrap().unwrap();
        assert_eq!(over.state_at(19), Exhausted);
        assert_eq!(over.state_at(20), Expired);
        let timed = change(None, Some(None)).await;
        assert_eq!(timed.state_at(19), Active);
        assert_eq!(timed.state_at(20), Expired);
        assert_eq!(
            store
                .record_model_share_tokens(id.clone(), u64::MAX)
                .await
                .unwrap(),
            (9_007_199_254_740_991, None)
        );
        assert_eq!(
            store
                .record_model_share_tokens(id.clone(), 1)
                .await
                .unwrap(),
            (9_007_199_254_740_991, None)
        );
        store.revoke_model_share(id.clone(), 21).await.unwrap();
        assert_eq!(
            store
                .get_model_share(id)
                .await
                .unwrap()
                .unwrap()
                .state_at(22),
            Revoked
        );
    }

    #[tokio::test]
    async fn provider_single_redeem_idempotent_retry_and_reissue() {
        let (_dir, store) = test_store().await;
        let peer_a = DeviceIdentity::generate().unwrap().public_key().to_string();
        let peer_b = DeviceIdentity::generate().unwrap().public_key().to_string();
        let secret1 = [1u8; 32];
        let scope = ShareScope {
            models: ModelShareScope::Selected {
                connection_ids: vec!["conn-1".into()],
                models: vec![ScopedModelRef {
                    connection_id: "conn-1".into(),
                    model_id: "m1".into(),
                }],
            },
            external_agents: ExternalAgentShareScope::None,
        };
        let created = store
            .create_model_share(NewModelShare {
                share_id: "00112233445566778899aabbccddeeff".into(),
                secret_hash: secret1,
                scope,
                note: "team".into(),
                invite_expires_at_ms: 2_000,
                grant_expires_at_ms: Some(10_000),
                token_limit: None,
                created_at_ms: 1_000,
            })
            .await
            .unwrap();
        assert_eq!(
            created.scope.models,
            ModelShareScope::Selected {
                connection_ids: vec!["conn-1".into()],
                models: vec![],
            }
        );

        let first = store
            .redeem_model_share(
                created.share_id.clone(),
                secret1,
                peer_a.clone(),
                "Alice".into(),
                1_500,
            )
            .await
            .unwrap();
        assert!(matches!(first, RedeemOutcome::Redeemed(_)));

        let retry = store
            .redeem_model_share(
                created.share_id.clone(),
                secret1,
                peer_a.clone(),
                "Alice".into(),
                1_600,
            )
            .await
            .unwrap();
        assert!(matches!(retry, RedeemOutcome::Redeemed(_)));

        let thief = store
            .redeem_model_share(
                created.share_id.clone(),
                secret1,
                peer_b.clone(),
                "Bob".into(),
                1_600,
            )
            .await
            .unwrap();
        assert!(matches!(thief, RedeemOutcome::Denied(_)));

        let secret2 = [2u8; 32];
        store
            .reissue_model_share_invite(created.share_id.clone(), secret2, 5_000, 3_000)
            .await
            .unwrap();
        let old_try = store
            .redeem_model_share(
                created.share_id.clone(),
                secret1,
                peer_a.clone(),
                "Alice".into(),
                3_100,
            )
            .await
            .unwrap();
        assert!(matches!(old_try, RedeemOutcome::Denied(_)));
        let recovered = store
            .redeem_model_share(
                created.share_id.clone(),
                secret2,
                peer_a.clone(),
                "Alice".into(),
                3_100,
            )
            .await
            .unwrap();
        assert!(matches!(recovered, RedeemOutcome::Redeemed(_)));
        let thief2 = store
            .redeem_model_share(
                created.share_id.clone(),
                secret2,
                peer_b,
                "Bob".into(),
                3_100,
            )
            .await
            .unwrap();
        assert!(matches!(thief2, RedeemOutcome::Denied(_)));
    }

    #[tokio::test]
    async fn consumer_pending_identity_reuse_and_no_invite_grant_persisted() {
        let (_dir, store) = test_store().await;
        let provider_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let secret = maka_remote_pairing::RelaySecret::new("relay-secret-0123456789").unwrap();
        let inv_grant = secret
            .mint_grant(maka_remote_pairing::RelayGrantScope::RoomInvite, None, 200)
            .unwrap();
        let routes = RoomRoutes {
            relays: vec![maka_remote_pairing::room_invite::RoomRelayRoute {
                endpoint: maka_remote_pairing::RelayEndpoint {
                    url: "https://relay.example.com".into(),
                    quic_port: None,
                    cert_sha256: None,
                },
                relay_grant: Some(inv_grant),
            }],
            direct_addrs: vec![],
        };
        let summary = summarize_scope(&ShareScope {
            models: ModelShareScope::All,
            external_agents: ExternalAgentShareScope::None,
        });
        let p1 = store
            .begin_connect_model_share_source(BeginConnectModelShareSource {
                provider_peer_id: provider_peer.clone(),
                share_id: "00112233445566778899aabbccddeeff".into(),
                provider_root_id: "aa".repeat(32),
                provider_name: "Prov".into(),
                note: String::new(),
                routes: routes.clone(),
                scope_summary: summary.clone(),
                expires_at_ms: None,
                token_limit: None,
                tokens_used: 0,
                now_ms: 1_000,
            })
            .await
            .unwrap();
        assert_eq!(p1.state, ModelShareSourceState::Pending);
        assert!(!p1.routes.has_grants());

        let p2 = store
            .begin_connect_model_share_source(BeginConnectModelShareSource {
                provider_peer_id: provider_peer,
                share_id: "00112233445566778899aabbccddeeff".into(),
                provider_root_id: "aa".repeat(32),
                provider_name: "Prov".into(),
                note: "updated".into(),
                routes,
                scope_summary: summary,
                expires_at_ms: None,
                token_limit: None,
                tokens_used: 0,
                now_ms: 1_100,
            })
            .await
            .unwrap();
        assert_eq!(p1.source_id, p2.source_id);
        assert_eq!(p1.key_file, p2.key_file);
    }
}
