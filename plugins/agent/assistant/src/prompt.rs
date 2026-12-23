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

use maka_agent_facts::language::Language;

pub mod workspace;

pub fn append_instructions(
    text: &mut String,
    language: Language,
    display_name: &str,
    global_instruction: &str,
    workspace_instructions: &str,
) {
    let name: String = display_name.trim().chars().take(60).collect();
    if !name.is_empty() {
        text.push_str(maka_agent_facts::i18n::assistant::user_display_name_heading(language));
        text.push_str(&serde_json::json!({"displayName":name}).to_string());
    }
    if !global_instruction.is_empty() {
        text.push_str("\n\n<global_instruction>\n");
        text.push_str(global_instruction);
        text.push_str("\n</global_instruction>");
    }
    if !workspace_instructions.is_empty() {
        text.push_str("\n\n");
        text.push_str(workspace_instructions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_keeps_the_display_name_as_json_before_instructions() {
        let mut text = String::from("Core");
        append_instructions(&mut text, Language::EN, "  Ada \"A\"\nL.  ", "Global", "");
        let (before, global) = text.split_once("\n\n<global_instruction>\n").unwrap();
        assert!(before.starts_with("Core\n\n"));
        assert_eq!(
            before.lines().last(),
            Some(r#"{"displayName":"Ada \"A\"\nL."}"#)
        );
        assert_eq!(global, "Global\n</global_instruction>");

        let mut anonymous = String::from("Core");
        append_instructions(&mut anonymous, Language::EN, "  ", "", "Workspace");
        assert_eq!(anonymous, "Core\n\nWorkspace");
    }
}
