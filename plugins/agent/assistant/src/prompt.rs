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

use maka_agent_facts::execution::SystemPrompt;
use maka_agent_facts::language::Language;
use maka_agent_ports::preferences::Snapshot;

pub mod workspace;

// These instructions freeze at admission; recovery uses the accepted SystemPrompt.
fn main(language: Language) -> &'static str {
    maka_agent_facts::i18n::assistant::main_prompt(language)
}

pub fn compose(snapshot: Snapshot, language: Language, global_instruction: &str) -> SystemPrompt {
    let preferences = snapshot.personalization;
    let name: String = preferences.display_name.trim().chars().take(60).collect();
    let mut text = main(language).to_owned();
    if !global_instruction.is_empty() {
        text.push_str("\n\n<global_instruction>\n");
        text.push_str(global_instruction);
        text.push_str("\n</global_instruction>");
    }
    if !name.is_empty() {
        text.push_str(maka_agent_facts::i18n::assistant::user_display_name_heading(language));
        text.push_str(&serde_json::json!({"displayName":name}).to_string());
    }
    SystemPrompt {
        text,
        policy_revision: snapshot.revision,
        sources: Vec::new(),
    }
}
