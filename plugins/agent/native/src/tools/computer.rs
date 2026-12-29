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

fn summarize_target(method: &str, input: &Value) -> Option<String> {
    if method == "browser" {
        return input["target"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    match &input["target"] {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Object(map) => {
            if let Some(app) = map
                .get("app")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(app.to_owned())
            } else {
                map.get("windowId")
                    .and_then(Value::as_u64)
                    .map(|id| format!("w{id}"))
            }
        }
        _ => None,
    }
}

fn summarize_url(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = without_scheme.split('/').next().unwrap_or(without_scheme);
    if !host.is_empty() && host.len() <= 48 {
        host.to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn format_step_target(target: &Value) -> Option<String> {
    match target {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Array(pts) if pts.len() == 2 => Some(format!(
            "[{}, {}]",
            pts[0].as_f64().map(|n| n.round() as i64).unwrap_or(0),
            pts[1].as_f64().map(|n| n.round() as i64).unwrap_or(0)
        )),
        _ => None,
    }
}

pub(super) fn title(method: &str, input: &Value) -> maka_agent_facts::display::Text {
    use maka_agent_facts::i18n::tool_title as t;
    let is_browser = method == "browser";
    if method == "bakadive"
        && let Some(goal) = input["goal"]
            .as_str()
            .and_then(maka_agent_facts::display::Text::single_line)
    {
        return maka_agent_facts::display::Text::for_locales(|locale| {
            t::with_target(locale, "bakadive", &goal.fallback)
        });
    }
    let steps = input["steps"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let target = summarize_target(method, input);

    type VerbFn = fn(maka_agent_facts::language::BuiltinLocale) -> &'static str;
    let classify_step = |step: &Value, fallback_target: Option<&str>| -> (VerbFn, Option<String>) {
        let op = step["op"].as_str().unwrap_or("");
        let fallback = || fallback_target.map(str::to_owned);
        match (is_browser, op) {
            (false, "windows") => (t::list_windows, None),
            (false, "apps") => (t::list_apps, None),
            (false, "open") => (
                t::open_app,
                step["app"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            ),
            (false, "observe") => (t::observe_desktop, fallback()),
            (true, "observe") => (t::observe_page, fallback()),
            (_, "inspect") => (t::inspect_region, fallback()),
            (_, "move") => (
                t::move_pointer,
                format_step_target(&step["target"]).or_else(fallback),
            ),
            (_, "click") => (
                t::click,
                format_step_target(&step["target"]).or_else(fallback),
            ),
            (_, "type") => (
                t::type_text,
                format_step_target(&step["target"]).or_else(fallback),
            ),
            (_, "press") => (
                t::press_key,
                format_step_target(&step["keys"]).or_else(fallback),
            ),
            (_, "hold") => (
                t::hold,
                format_step_target(&step["target"]).or_else(fallback),
            ),
            (_, "release") => (
                t::release,
                format_step_target(&step["target"]).or_else(fallback),
            ),
            (_, "scroll") => (t::scroll, fallback()),
            (_, "drag") => (t::drag, fallback()),
            (true, "tabs") => match step["action"].as_str() {
                Some("attach") => (
                    t::attach_tab,
                    step["tab"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                ),
                Some("release") => (
                    t::release_tab,
                    step["tab"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(fallback),
                ),
                _ => (t::list_tabs, None),
            },
            (true, "open") => (
                t::open_page,
                step["url"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(summarize_url),
            ),
            (true, "navigate") => (
                t::navigate_page,
                step["url"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(summarize_url),
            ),
            (true, "eval_js") => (t::run_page_script, fallback()),
            (true, "upload") => (t::upload_file, fallback()),
            (true, "download") => (t::download_file, fallback()),
            (true, _) => (t::browser, fallback()),
            (false, _) => (t::desktop, fallback()),
        }
    };

    if steps.is_empty() {
        return maka_agent_facts::display::Text::for_locales(|locale| {
            let action = if is_browser {
                t::observe_page(locale)
            } else {
                t::observe_desktop(locale)
            };
            match &target {
                Some(d) => t::with_target(locale, action, d),
                None => action.to_owned(),
            }
        });
    }

    // Drop trailing observe/wait noise when summarizing action batches so cards
    // show the actual intent (e.g., "Click @12 → Type → Press Return · w70").
    let meaningful: Vec<&Value> = steps
        .iter()
        .filter(|s| !matches!(s["op"].as_str(), Some("observe" | "wait")))
        .collect();
    let display_steps: Vec<&Value> = if meaningful.is_empty() {
        vec![&steps[0]]
    } else {
        meaningful
    };

    if display_steps.len() == 1 {
        let (verb, detail) = classify_step(display_steps[0], target.as_deref());
        return maka_agent_facts::display::Text::for_locales(|locale| {
            let action = verb(locale);
            match &detail {
                Some(d) => t::with_target(locale, action, d),
                None => action.to_owned(),
            }
        });
    }

    const MAX_SHOWN: usize = 3;
    let shown: Vec<(VerbFn, Option<String>)> = display_steps
        .iter()
        .take(MAX_SHOWN)
        .map(|step| classify_step(step, None))
        .collect();
    let extra = display_steps.len().saturating_sub(MAX_SHOWN);
    maka_agent_facts::display::Text::for_locales(|locale| {
        let mut parts: Vec<String> = shown
            .iter()
            .map(|(verb, detail)| {
                let action = verb(locale);
                match detail {
                    Some(d) => format!("{action} {d}"),
                    None => action.to_owned(),
                }
            })
            .collect();
        if extra > 0 {
            parts.push(format!("+{extra}"));
        }
        let chain = parts.join(" → ");
        match &target {
            Some(d) => t::with_target(locale, &chain, d),
            None => chain,
        }
    })
}

pub(crate) fn is_call(reply: &OperationReply) -> bool {
    let reference = &reply.reference;
    reference.contract.name == "maka.workspace.Computer"
        && reference.contract.version == 1
        && reference.export == maka_workspace_api::computer::EXPORT
        && matches!(
            reference.method.as_str(),
            "desktop" | "bakadive" | "browser"
        )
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
