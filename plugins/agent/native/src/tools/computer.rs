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
use maka_agent_facts::tool_output::{
    DurableToolProjection, ImageOutput, OperationProjection, ProjectionPart, ToolContent,
};

pub(super) fn title() -> maka_agent_facts::display::Text {
    maka_agent_facts::display::Text::for_locales(|locale| {
        maka_agent_facts::i18n::tool_title::use_computer(locale).to_owned()
    })
}

pub(crate) fn is_call(reply: &OperationReply) -> bool {
    let reference = &reply.reference;
    reference.contract.name == "maka.workspace.Computer"
        && reference.contract.version == 1
        && reference.export == maka_workspace_api::computer::EXPORT
        && matches!(reference.method.as_str(), "desktop" | "browser")
}

fn frame(value: &Value) -> Result<Option<ImageOutput>, serde_json::Error> {
    value
        .get("frame")
        .filter(|v| !v.is_null())
        .map(|frame| serde_json::from_value(frame["image"].clone()))
        .transpose()
}

pub(super) fn project(reply: OperationReply, language: Language) -> Result<ToolSuccess, ToolError> {
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        ..
    } = &reply.receipt
    else {
        return mutation_result(reply, |_| false, language);
    };
    let failed = !value["error"].is_null();
    match frame(value) {
        Ok(None) => mutation_result(reply, |_| failed, language),
        Ok(Some(image)) => {
            let parts = vec![
                ToolContent::Text(value.to_string()),
                ToolContent::Image(image),
            ];
            Ok(
                ToolSuccess::content(ToolOutput::Operation(Box::new(reply)), parts)
                    .reporting_error(failed),
            )
        }
        Err(_) => Ok(ToolSuccess::projected(
            ToolOutput::Operation(Box::new(reply)),
            DurableToolProjection::Failure,
        )
        .reporting_error(true)),
    }
}

pub(super) fn recovered(value: &Value) -> (bool, OperationProjection) {
    let projection = match frame(value) {
        Ok(None) => OperationProjection::Result,
        Ok(Some(image)) => OperationProjection::Inline {
            projection: DurableToolProjection::Content {
                parts: vec![
                    ProjectionPart::Text {
                        text: value.to_string(),
                    },
                    ProjectionPart::Artifact { image },
                ],
            },
        },
        Err(_) => {
            return (
                true,
                OperationProjection::Inline {
                    projection: DurableToolProjection::Failure,
                },
            );
        }
    };
    (!value["error"].is_null(), projection)
}
