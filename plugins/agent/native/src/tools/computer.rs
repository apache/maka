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

use super::*;
use maka_agent_facts::language::Language;
use maka_agent_facts::tool_output::ToolContent;
use maka_code_runtime::CellOutput;
use maka_plugin_core::operation::OperationResult;
use maka_workspace_api::computer::ResultValue;

pub(super) fn title(method: &str, input: &Value) -> maka_agent_facts::display::Text {
    use maka_agent_facts::display::Text;
    if method == "reset" {
        return Text::for_locales(|locale| {
            maka_agent_facts::i18n::tool_title::reset_computer(locale).to_owned()
        });
    }
    if let Some(title) = input["title"].as_str().and_then(Text::single_line) {
        return title;
    }
    Text::for_locales(|locale| maka_agent_facts::i18n::tool_title::use_computer(locale).to_owned())
}

pub(super) async fn project(
    access: &Arc<RunAccess>,
    reply: OperationReply,
    language: Language,
) -> Result<ToolSuccess, ToolError> {
    let projected = mutation_result(reply.clone(), |_| false, language)?;
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        ..
    } = &reply.receipt
    else {
        return Ok(projected);
    };
    let result = serde_json::from_value(value.clone());
    let failed = matches!(result, Ok(ResultValue::Failed { .. }));
    let raw = ToolOutput::Operation(Box::new(reply));
    match parts(access, result, language).await {
        Ok(parts) => Ok(ToolSuccess::content(raw, parts).reporting_error(failed)),
        // A display failure cannot erase a completed native effect or its original receipt.
        Err(_) => Ok(ToolSuccess::projected(
            raw,
            maka_agent_facts::tool_output::DurableToolProjection::Failure,
        )),
    }
}
async fn parts(
    access: &Arc<RunAccess>,
    result: Result<ResultValue, serde_json::Error>,
    language: Language,
) -> Result<Vec<ToolContent>, ToolError> {
    let result = result.map_err(|_| ToolError::Failed("Computer result invalid".into()))?;
    let state_label = maka_agent_facts::i18n::driver::computer_repl_state_label(language);
    let parts = match result {
        ResultValue::Failed { message, state } => vec![ToolContent::Text(format!(
            "{message}\n{state_label}: {}",
            serde_json::to_string(&state).expect("state")
        ))],
        ResultValue::Completed { artifact, state } => {
            let bytes = access.computer_output(artifact).await?.ok_or_else(|| {
                ToolError::Failed(
                    "Computer output does not belong to the original execution".into(),
                )
            })?;
            let outputs: Vec<CellOutput> = serde_json::from_slice(&bytes)
                .map_err(|_| ToolError::Failed("Computer output invalid".into()))?;
            if outputs.iter().any(|output| {
                matches!(
                    output,
                    CellOutput::Image { .. } | CellOutput::Audio { .. } | CellOutput::Video { .. }
                )
            }) {
                return Err(ToolError::Failed(
                    "Computer output contains an unowned media reference".into(),
                ));
            }
            let mut parts: Vec<_> = outputs
                .into_iter()
                .map(|output| match output {
                    CellOutput::Text { text } => ToolContent::Text(text),
                    CellOutput::Media { content, detail } => ToolContent::Media { content, detail },
                    CellOutput::Image { .. }
                    | CellOutput::Audio { .. }
                    | CellOutput::Video { .. } => unreachable!("stored media refs rejected above"),
                })
                .collect();
            parts.push(ToolContent::Text(format!(
                "{state_label}: {}",
                serde_json::to_string(&state).expect("state")
            )));
            parts
        }
    };
    Ok(parts)
}
