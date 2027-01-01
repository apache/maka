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

fn intro(language: Language, layered: bool) -> &'static str {
    use maka_agent_facts::i18n::assistant;
    if layered {
        assistant::layered_workspace_instructions_intro(language)
    } else {
        assistant::workspace_instructions_intro(language)
    }
}
const END: &str = "\n</workspace-instructions>";

pub fn render(
    global: Vec<WorkspaceInstruction>,
    parents: Vec<Vec<WorkspaceInstruction>>,
    project: Vec<WorkspaceInstruction>,
    language: Language,
) -> String {
    let mut output = String::new();
    let layered = parents.iter().any(|files| !files.is_empty());
    let depth = parents.len();
    let layers = std::iter::once(("global", 0, global))
        .chain(
            parents
                .into_iter()
                .enumerate()
                .map(|(i, files)| ("project", depth - i, files)),
        )
        .chain(std::iter::once(("project", 0, project)));
    for (scope, distance, instructions) in layers {
        let prefix = "../".repeat(distance);
        for instruction in instructions {
            if output.is_empty() {
                output.push_str(intro(language, layered));
            }
            let header = format!(
                "\n\n<workspace-instructions file=\"{prefix}{}\" scope=\"{scope}\">\n",
                instruction.file.name()
            );
            output.push_str(&header);
            output.push_str(&instruction.text);
            output.push_str(END);
        }
    }
    output
}
