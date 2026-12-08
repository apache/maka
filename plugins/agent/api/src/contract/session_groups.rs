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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionGroup")]
pub struct SessionGroup {
    #[schemars(length(min = 1))]
    pub id: String,
    #[schemars(length(min = 1))]
    pub name: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentSessionGroupsRead")]
pub struct SessionGroupsRead {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionGroupsView")]
pub struct SessionGroupsView {
    #[schemars(length(min = 1))]
    pub revision: String,
    pub groups: Vec<SessionGroup>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentSessionGroupChange")]
pub enum SessionGroupChange {
    Create {
        #[schemars(length(min = 1))]
        name: String,
    },
    Rename {
        #[schemars(length(min = 1))]
        group_id: String,
        #[schemars(length(min = 1))]
        name: String,
    },
    Delete {
        #[schemars(length(min = 1))]
        group_id: String,
    },
    AssignSession {
        #[schemars(length(min = 1))]
        session_id: String,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
        group_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentSessionGroupResult")]
pub enum SessionGroupResult {
    Group {
        group: SessionGroup,
    },
    Deleted {
        group_id: String,
    },
    SessionUpdated {
        session_id: String,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
        group_id: Option<String>,
    },
    NotFound,
    Invalid,
}
