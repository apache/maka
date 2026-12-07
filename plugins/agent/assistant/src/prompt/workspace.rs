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

use crate::instructions::WorkspaceInstruction;
use maka_agent_facts::language::Language;

fn intro(language: Language) -> &'static str {
    maka_agent_facts::i18n::assistant::workspace_instructions_intro(language)
}
const END: &str = "\n</workspace-instructions>";

pub fn render(
    global: Vec<WorkspaceInstruction>,
    project: Vec<WorkspaceInstruction>,
    language: Language,
) -> String {
    let mut output = String::new();
    for (scope, instructions) in [("global", global), ("project", project)] {
        for instruction in instructions {
            if output.is_empty() {
                output.push_str(intro(language));
            }
            let header = format!(
                "\n\n<workspace-instructions file=\"{}\" scope=\"{scope}\">\n",
                instruction.file.name()
            );
            output.push_str(&header);
            output.push_str(&instruction.text);
            output.push_str(END);
        }
    }
    output
}
