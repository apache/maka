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

mod declarations;
mod session;
pub use session::{
    CellAdmission, CellChange, CellContent, CellFuture, CellObservation, CellPersistence,
    ChildToolOutput, CodeCells, ObservedCell,
};
pub(super) fn declarations<'a>(
    definitions: impl IntoIterator<Item = &'a ToolDefinition>,
    language: CodeLanguage,
) -> String {
    match language {
        CodeLanguage::JavaScript => declarations::render(definitions),
        CodeLanguage::Python => declarations::python(definitions),
    }
}

pub(super) fn declaration_entry(definition: &ToolDefinition, language: CodeLanguage) -> String {
    match language {
        CodeLanguage::JavaScript => declarations::render_entry(definition),
        CodeLanguage::Python => declarations::python_entry(definition, true),
    }
}

use maka_agent_facts::execution::CodeLanguage;
use maka_agent_facts::tool_call::ToolRejection;
use serde::Deserialize;
use serde_json::Value;

use crate::{CodeExecutor, ToolCatalog, ToolDefinition};
use maka_code_runtime::{CellDiagnosticKind, CellResult};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const EXEC_GRAMMAR: &str = r#"start: pragma_source | plain_source
pragma_source: PRAGMA_LINE NEWLINE SOURCE
plain_source: SOURCE
PRAGMA_LINE: /[ \t]*\/\/ @exec:[^\r\n]*/
NEWLINE: /\r?\n/
SOURCE: /[\s\S]+/
"#;

/// The request's direct tools by the `tools` member a cell would call them
/// through. `tools` holds only the nested catalog, so such a call fails as a
/// missing member; the settled failure then names the calling mode.
struct DirectAliases {
    language: CodeLanguage,
    names: BTreeMap<String, String>,
}

impl DirectAliases {
    fn new(cells: &CodeExecutor, catalog: &ToolCatalog, direct: &[String]) -> Self {
        let callable: HashSet<_> = catalog
            .names()
            .iter()
            .map(|name| cells.tool_identifier(name))
            .collect();
        let direct: BTreeSet<_> = direct
            .iter()
            .map(String::as_str)
            .chain(["exec", "wait"])
            .collect();
        let mut names = BTreeMap::new();
        for name in direct {
            let alias = cells.tool_identifier(name);
            if !callable.contains(&alias) {
                // Two direct tools behind one member cannot say which was meant.
                names
                    .entry(alias)
                    .and_modify(|name| *name = None)
                    .or_insert(Some(name));
            }
        }
        Self {
            language: cells.language(),
            names: names
                .into_iter()
                .filter_map(|(alias, name)| Some((alias, name?.to_owned())))
                .collect(),
        }
    }

    fn explain(&self, result: &mut CellResult) {
        let CellResult::Failure { error, .. } = result else {
            return;
        };
        if error.kind != CellDiagnosticKind::ExecutionError {
            return;
        }
        // V8 reports the member alone; Monty ends its traceback with it.
        let member = match self.language {
            CodeLanguage::JavaScript => error
                .message
                .strip_prefix("TypeError: tools.")
                .and_then(|rest| rest.strip_suffix(" is not a function")),
            CodeLanguage::Python => error
                .message
                .lines()
                .last()
                .and_then(|line| {
                    line.strip_prefix("AttributeError: module 'tools' has no attribute '")
                })
                .and_then(|rest| rest.strip_suffix('\'')),
        };
        if let Some(name) = member.and_then(|member| self.names.get(member)) {
            error.message = format!(
                "{}\n{name} is a direct tool: call it outside exec, not through tools",
                error.message
            );
        }
    }
}

fn default_wait_yield() -> u64 {
    30_000
}

pub(super) fn definition(language: CodeLanguage) -> ToolDefinition {
    if language == CodeLanguage::Python {
        return ToolDefinition {
            freeform: Some(maka_agent_facts::tools::FreeformGrammar::Lark {
                definition: EXEC_GRAMMAR.replace(r"\/\/", "#"),
            }),
            output_schema: None,
            provider: None,
            name: "exec".into(),
            description: include_str!("cell/python.md").into(),
            input_schema: schemars::schema_for!(CodeInput).into(),
        };
    }
    ToolDefinition {
        freeform: Some(maka_agent_facts::tools::FreeformGrammar::Lark { definition: EXEC_GRAMMAR.into() }), output_schema: None, provider: None,
        name: "exec".into(),
        description: r#"Run JavaScript in a fresh V8 async ES module with top-level await. No top-level return, Node, filesystem, network, imports or console.
Use raw source on freeform transports or the code field on JSON transports. Optional first line:
// @exec: {"yield_time_ms": 30000, "max_output_tokens": 10000}
yield_time_ms can be up to 600000.
Call tools.<name>(input) using normalized JS names. Await every operation (including Promise.all/Promise.allSettled). Unawaited work is cancelled at module end; admitted Host effects still settle.
- ALL_TOOLS: frozen {name, description} records with rendered parameter types for authorized nested tools, including deferred ones.
- text(value) emits text or JSON.
- image(value, detail?) accepts Host refs, MCP blocks, image_url objects or data URLs. Explicit detail (auto/low/high/original) overrides embedded detail.
- audio(value) and video(value) accept Host refs, MCP blocks, audio_url/video_url objects or data URLs. Supported models get native input; others get a notice.
- generatedImage(value) accepts a Host image ref or {image_url, output_hint?}.
- store(key, value) and load(key) share JSON across cells, turns, compaction and Host restart. Writes publish only on successful canonical Cell final-result acceptance.
- notify(value) sends output into history while running, on the next step if a model request is in flight.
- await yield_control() returns output while the cell continues. exit() ends it successfully.
- setTimeout(callback, delayMs=0) and clearTimeout(id) manage timers, which alone cannot keep a finished cell alive.
Call wait on a running cell_id; terminate: true cancels the cell and pending calls. ProcessStop only stops background Shell refs. Permissions and schemas are frozen for the cell. Call other advertised tools directly. Do not run exec alongside other model tools.
Limits: 64 MiB V8 heap and 30s cumulative synchronous execution, excluding async waits. Work stays owned through cleanup."#.into(),
        input_schema: schemars::schema_for!(CodeInput).into(),
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CodeInput {
    /// Source in the selected Code Mode language. Emit content using helpers.
    code: String,
    /// Observation wait in ms (default 30000; pass 120000-300000 for builds/tests within client deadlines); steering yields earlier.
    #[serde(default = "default_yield")]
    yield_time_ms: u64,
    /// Approximate text-output budget in tokens. Full output is retained as evidence.
    #[serde(default = "default_tokens")]
    max_output_tokens: usize,
}

fn default_yield() -> u64 {
    30_000
}
fn default_tokens() -> usize {
    maka_agent_facts::archive::DEFAULT_CELL_OUTPUT_TOKENS
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WaitInput {
    /// Identifier returned by a running exec cell.
    cell_id: String,
    /// Observation wait in ms (default 30000; extend for long commands within client deadlines); steering yields earlier.
    #[serde(default = "default_wait_yield")]
    yield_time_ms: u64,
    /// Approximate text-output budget in tokens.
    #[serde(default = "default_tokens")]
    max_tokens: usize,
    /// Request cancellation. Running means accepted effects are still being settled.
    #[serde(default)]
    terminate: bool,
}

pub(super) fn wait_definition() -> ToolDefinition {
    ToolDefinition {
        freeform: None, output_schema: None, provider: None, name: "wait".into(),
        description: "Get new output and state (running/completed/interrupted) for a cell_id from exec/wait. Use terminate: true to cancel the cell and pending calls; running continues through cleanup. Final results survive Host restart. Interpreter heaps and handles are never restored.".into(),
        input_schema: schemars::schema_for!(WaitInput).into(),
    }
}

fn invalid(message: impl Into<String>) -> ToolRejection {
    ToolRejection::InvalidInput {
        message: message.into(),
    }
}

pub(super) fn source(input: &Value, language: CodeLanguage) -> Result<CodeInput, ToolRejection> {
    let prefix = match language {
        CodeLanguage::JavaScript => "// @exec:",
        CodeLanguage::Python => "# @exec:",
    };
    let mut value = if let Some(code) = input.as_str() {
        serde_json::json!({"code":code})
    } else {
        input.clone()
    };
    if let Some(code) = value.get("code").and_then(Value::as_str)
        && let Some(pragma) = code
            .lines()
            .next()
            .and_then(|line| line.trim_start().strip_prefix(prefix))
    {
        let options: serde_json::Map<String, Value> = serde_json::from_str(pragma)
            .map_err(|error| invalid(format!("invalid exec pragma: {error}")))?;
        for (key, option) in options {
            if !matches!(key.as_str(), "yield_time_ms" | "max_output_tokens") {
                return Err(invalid(format!("unknown exec pragma option: {key}")));
            }
            if value.get(&key).is_some() {
                return Err(invalid(format!("exec option specified twice: {key}")));
            }
            value[&key] = option;
        }
    }
    serde_json::from_value::<CodeInput>(value).map_err(|error| invalid(error.to_string()))
}

pub(super) fn wait_input(input: &Value) -> Result<WaitInput, ToolRejection> {
    serde_json::from_value(input.clone()).map_err(|error| invalid(error.to_string()))
}

#[cfg(test)]
#[test]
fn advertised_exec_pragma_parses() {
    let language = CodeLanguage::JavaScript;
    let desc = definition(language).description;
    let pragma = desc.lines().find(|line| line.starts_with("// @exec:"));
    let code = format!("{}\ntext('ok');", pragma.unwrap());
    let input = source(&Value::String(code), language).unwrap();
    assert_eq!(input.yield_time_ms, 30_000);
    assert_eq!(input.max_output_tokens, 10_000);
}
