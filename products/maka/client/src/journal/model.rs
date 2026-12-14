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

use super::{Journal, error, write};
use crate::Result;
use maka_agent_facts::executor::BackendPreference;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecentModel {
    pub backend: BackendPreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn valid_selector(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

impl RecentModel {
    pub fn validate(&self) -> Result<()> {
        match &self.backend {
            BackendPreference::Model {
                connection_id,
                model_id,
                service_tier,
                ..
            } => {
                if !valid_selector(connection_id)
                    || !valid_selector(model_id)
                    || service_tier
                        .as_deref()
                        .is_some_and(|tier| !valid_selector(tier))
                {
                    return Err("Invalid recent model".into());
                }
            }
            BackendPreference::Executor { selection } => {
                if maka_agent_facts::executor::ExecutorId::try_from(selection.executor.clone())
                    .is_err()
                    || selection.settings.validate().is_err()
                    || (selection.executor == "external" && selection.settings.runtime.is_none())
                {
                    return Err("Invalid recent model".into());
                }
            }
        }
        Ok(())
    }

    fn normalized(mut self) -> Result<Self> {
        self.validate()?;
        self.label = self.label.and_then(|label| {
            let trimmed = label.trim();
            valid_selector(trimmed).then(|| trimmed.to_owned())
        });
        Ok(self)
    }
}

impl Journal {
    pub(crate) async fn recent_model(&self, owner: &str) -> Result<Option<RecentModel>> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM recent_model WHERE owner=?")
                .bind(owner)
                .fetch_optional(&self.pool)
                .await
                .map_err(error)?;
        // Ignore a corrupt, schema-drifted, or structurally invalid row so startup stays safe.
        Ok(value.and_then(|value| {
            serde_json::from_str::<RecentModel>(&value)
                .ok()
                .and_then(|model| model.normalized().ok())
        }))
    }

    pub(crate) async fn set_recent_model(
        &self,
        owner: String,
        model: RecentModel,
    ) -> Result<RecentModel> {
        let model = model.normalized()?;
        let write::Output::RecentModel(saved) = self
            .write(write::Command::SetRecentModel { owner, model })
            .await?
        else {
            unreachable!("recent model write returned a different result")
        };
        Ok(saved)
    }
}

pub(super) async fn set(
    connection: &mut SqliteConnection,
    owner: String,
    model: RecentModel,
) -> Result<RecentModel> {
    let model = model.normalized()?;
    sqlx::query(
        "INSERT INTO recent_model(owner,value) VALUES (?,?) ON CONFLICT(owner) DO UPDATE SET value=excluded.value",
    )
    .bind(owner)
    .bind(serde_json::to_string(&model).map_err(error)?)
    .execute(connection)
    .await
    .map_err(error)?;
    Ok(model)
}
