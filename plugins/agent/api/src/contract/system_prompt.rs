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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSystemPromptDelivery")]
pub enum SystemPromptDelivery {
    Native,
    ExternalForwarded,
    ExternalUnsupported,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionSystemPrompt")]
pub struct SessionSystemPrompt {
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub revision: u64,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub prompt: Option<String>,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub max_length: u64,
    pub delivery: SystemPromptDelivery,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSetSessionSystemPrompt")]
pub struct SetSessionSystemPrompt {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub prompt: Option<String>,
}
