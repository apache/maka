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

use std::{collections::BTreeMap, fs::File, io::BufReader, path::Path};

use maka_agent_facts::pricing::Pricing;
use maka_agent_facts::{
    accounting::{ModelTotals, ToolSummary, ToolTotals},
    model::ModelUsage,
};
use maka_config::pricing::builtin_pricing;
use serde::Deserialize;
use serde_json::Value;

#[derive(Default, Deserialize)]
struct Trajectory {
    #[serde(default)]
    agent: Value,
    steps: Vec<Step>,
    #[serde(default)]
    final_metrics: Value,
    #[serde(default)]
    subagent_trajectories: Vec<Trajectory>,
}

impl Trajectory {
    fn nodes<'a>(&'a self, nodes: &mut Vec<&'a Self>) {
        nodes.push(self);
        for child in &self.subagent_trajectories {
            child.nodes(nodes);
        }
    }

    fn steps(&self) -> impl Iterator<Item = &Step> + Clone {
        self.steps
            .iter()
            .filter(|s| s.is_copied_context != Some(true))
    }
}

#[derive(Deserialize)]
struct Step {
    source: String,
    model_name: Option<String>,
    llm_call_count: Option<u64>,
    is_copied_context: Option<bool>,
    #[serde(default)]
    extra: Value,
    #[serde(default)]
    metrics: Value,
    tool_calls: Option<Vec<ToolCall>>,
    observation: Option<Observation>,
}

#[derive(Deserialize)]
struct ToolCall {
    tool_call_id: String,
    function_name: String,
}

#[derive(Deserialize)]
struct Observation {
    results: Vec<ToolResult>,
}

#[derive(Deserialize)]
struct ToolResult {
    source_call_id: Option<String>,
    #[serde(default)]
    extra: Value,
}

const STEP: [&str; 3] = ["prompt_tokens", "completion_tokens", "cached_tokens"];
const TOTAL: [&str; 3] = [
    "total_prompt_tokens",
    "total_completion_tokens",
    "total_cached_tokens",
];
const RESULT: [&str; 3] = ["n_input_tokens", "n_output_tokens", "n_cache_tokens"];

fn tokens(metrics: &Value, [input, output, cache]: [&str; 3]) -> ModelUsage {
    let extra = |keys: &[&str]| keys.iter().find_map(|key| metrics["extra"][*key].as_u64());
    ModelUsage {
        input_tokens: metrics[input].as_u64(),
        output_tokens: metrics[output].as_u64(),
        cache_read_tokens: metrics[cache].as_u64(),
        cache_write_tokens: extra(&[
            "cache_write_tokens",
            "cache_write_input_tokens",
            "cache_creation_input_tokens",
            "total_cache_creation_input_tokens",
            "total_cache_write_input_tokens",
        ]),
        reasoning_tokens: extra(&[
            "reasoning_tokens",
            "reasoning_output_tokens",
            "total_reasoning_tokens",
            "thoughts_tokens",
        ]),
    }
}

#[cfg_attr(test, derive(Default))]
pub(crate) struct ParsedAtif {
    pub steps_observed: u32,
    pub has_execution_evidence: bool,
    pub has_tool_evidence: bool,
    pub models: ModelTotals,
    pub tools: ToolTotals,
    pub by_tool: Vec<ToolSummary>,
    pub reported_cost_usd: Option<f64>,
}

pub(crate) fn parse_artifacts(
    path: Option<&Path>,
    result: Option<&Value>,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<ParsedAtif, String> {
    let trajectory = if let Some(path) = path {
        let file =
            File::open(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        serde_json::from_reader(BufReader::new(file))
            .map_err(|e| format!("invalid ATIF trajectory {}: {e}", path.display()))?
    } else {
        Trajectory::default()
    };
    extract(&trajectory, result.unwrap_or(&Value::Null), provider, model)
}

fn extract(
    trajectory: &Trajectory,
    result: &Value,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<ParsedAtif, String> {
    let totals = &trajectory.final_metrics;
    let root_model = trajectory.agent["model_name"].as_str().or(model);
    let mut nodes = Vec::new();
    trajectory.nodes(&mut nodes);
    let agents = nodes.iter().flat_map(|node| {
        let model = node.agent["model_name"].as_str().or(root_model);
        node.steps()
            .filter(|step| step.source == "agent")
            .map(move |step| (step, model))
    });
    let inferences = agents
        .clone()
        .filter(|(step, _)| step.llm_call_count != Some(0));
    let observed_cache: u128 = inferences
        .clone()
        .filter_map(|(s, _)| s.metrics[STEP[2]].as_u64())
        .map(u128::from)
        .sum();
    let total_cache = totals[TOTAL[2]].as_u64().or(result[RESULT[2]].as_u64());
    let zero_cache = total_cache.map(u128::from) == Some(observed_cache);
    let step_tokens = inferences.clone().any(|(s, _)| {
        STEP[..2]
            .iter()
            .any(|k| s.metrics[*k].as_u64().unwrap_or(0) != 0)
    });
    let mut models = ModelTotals::default();
    let mut aggregate = false;
    if !step_tokens {
        for (name, value) in result["model_usage"].as_object().into_iter().flatten() {
            let usage = tokens(value, RESULT);
            if nonzero(&usage) {
                record(&mut models, 1, price(provider, Some(name)), &usage)?;
                aggregate = true;
            }
        }
        if !aggregate {
            let mut usage = tokens(totals, TOTAL);
            usage.input_tokens = usage.input_tokens.or(result[RESULT[0]].as_u64());
            usage.output_tokens = usage.output_tokens.or(result[RESULT[1]].as_u64());
            usage.cache_read_tokens = usage.cache_read_tokens.or(result[RESULT[2]].as_u64());
            aggregate = nonzero(&usage);
            if aggregate {
                let weight = inferences
                    .clone()
                    .map(|(s, _)| s.llm_call_count.unwrap_or(1))
                    .sum::<u64>()
                    .max(1);
                record(&mut models, weight, price(provider, root_model), &usage)?;
            }
        }
    }
    let mut evidence = aggregate;
    for (step, node_model) in inferences {
        let calls = step.llm_call_count.unwrap_or(1);
        models.calls += calls;
        models.error += calls * u64::from(step.extra["stop_reason"] == "error");
        if !aggregate {
            let mut usage = tokens(&step.metrics, STEP);
            if zero_cache {
                usage.cache_read_tokens.get_or_insert(0);
            }
            evidence |= nonzero(&usage);
            let model = step.model_name.as_deref().or(node_model);
            record(&mut models, calls, price(provider, model), &usage)?;
        }
    }
    models.success = models.calls - models.error;
    let (tools, by_tool) = summarize_tools(&nodes);
    Ok(ParsedAtif {
        steps_observed: agents.count() as u32,
        has_tool_evidence: nodes.iter().any(|node| node.steps().next().is_some()),
        has_execution_evidence: models.success > 0 || evidence || tools.calls > 0,
        models,
        tools,
        by_tool,
        reported_cost_usd: result["cost_usd"]
            .as_f64()
            .or(totals["total_cost_usd"].as_f64())
            .filter(|cost| *cost >= 0.0),
    })
}

fn tool_failed(extra: &Value) -> bool {
    extra["is_error"] == true
        || extra["tool_result_is_error"] == true
        || matches!(extra["status"].as_str(), Some("error" | "failed"))
        || [&extra["exit_code"], &extra["metadata"]["exit_code"]]
            .iter()
            .any(|code| code.as_i64().is_some_and(|code| code != 0))
}

fn summarize_tools(nodes: &[&Trajectory]) -> (ToolTotals, Vec<ToolSummary>) {
    let mut totals = ToolTotals::default();
    let mut by_tool = BTreeMap::<_, ToolTotals>::new();
    for node in nodes {
        let mut outcomes = BTreeMap::new();
        for result in node
            .steps()
            .flat_map(|s| s.observation.iter().flat_map(|o| &o.results))
        {
            if let Some(id) = &result.source_call_id {
                *outcomes.entry(id.as_str()).or_insert(false) |= tool_failed(&result.extra);
            }
        }
        for step in node.steps() {
            for call in step.tool_calls.iter().flatten() {
                let named = by_tool.entry(call.function_name.as_str()).or_default();
                let id = call.tool_call_id.as_str();
                let failed = tool_failed(&step.extra["tool_call_details"][id]);
                for tool in [&mut totals, named] {
                    tool.calls += 1;
                    match (failed, outcomes.get(id)) {
                        (true, _) | (_, Some(true)) => tool.error += 1,
                        (false, Some(false)) => tool.success += 1,
                        (false, None) => tool.unknown += 1,
                    }
                }
            }
        }
    }
    (
        totals,
        by_tool
            .into_iter()
            .map(|(name, totals)| ToolSummary {
                name: name.into(),
                totals,
            })
            .collect(),
    )
}

fn nonzero(usage: &ModelUsage) -> bool {
    usage.input_tokens.unwrap_or(0) > 0
        || usage.output_tokens.unwrap_or(0) > 0
        || usage.cache_read_tokens.unwrap_or(0) > 0
        || usage.cache_write_tokens.unwrap_or(0) > 0
        || usage.reasoning_tokens.unwrap_or(0) > 0
}

fn price(provider: Option<&str>, model: Option<&str>) -> Option<&'static Pricing> {
    let model = model?;
    let (provider, model) = match model.split_once(['/', ':']) {
        Some(("harbor-endpoint", bare)) => (provider?, bare),
        Some(qualified) => qualified,
        None => (provider?, model),
    };
    builtin_pricing(&format!("{provider}:{model}"))
}

fn record(
    models: &mut ModelTotals,
    weight: u64,
    price: Option<&Pricing>,
    usage: &ModelUsage,
) -> Result<(), String> {
    for (total, tokens) in [
        (&mut models.input, usage.input_tokens),
        (&mut models.output, usage.output_tokens),
        (&mut models.cache_read, usage.cache_read_tokens),
        (&mut models.cache_write, usage.cache_write_tokens),
        (&mut models.reasoning, usage.reasoning_tokens),
    ] {
        total.known += tokens.unwrap_or(0);
        total.missing += if tokens.is_none() { weight } else { 0 };
    }
    let cost = price
        .map(|price| price.estimate(usage))
        .transpose()
        .map_err(|e| e.to_string())?
        .flatten();
    models.cost.known_usd += cost.unwrap_or_default();
    models.cost.unvalued += weight * u64::from(cost.is_none());
    models.cost.unpriced += weight * u64::from(price.is_none());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::accounting::Tokens;
    use serde_json::json;

    fn parse(trajectory: Value, result: &Value) -> ParsedAtif {
        let trajectory = Trajectory::deserialize(trajectory).unwrap();
        extract(&trajectory, result, None, None).unwrap()
    }

    fn counts(tokens: Tokens) -> (u64, u64) {
        (tokens.known, tokens.missing)
    }

    #[test]
    fn atif_pricing_normalizes_third_party_rates_and_tracks_tools_and_reasoning() {
        let trajectory = json!({
            "agent": {"model_name": "deepseek/deepseek-flash"},
            "steps": [{"source": "user"}, {
                "source": "agent",
                "metrics": {"prompt_tokens": 300, "completion_tokens": 50, "cached_tokens": 40,
                            "extra": {"reasoning_tokens": 16}},
                "tool_calls": [{"tool_call_id": "run", "function_name": "bash"},
                               {"tool_call_id": "save", "function_name": "write"}],
                "observation": {"results": [{"source_call_id": "run", "extra": {"is_error": true}},
                                            {"source_call_id": "save"}]}
            }],
            "final_metrics": {"total_cost_usd": 0.25}
        });
        let parsed = parse(trajectory, &Value::Null);
        let models = parsed.models;
        assert_eq!((parsed.steps_observed, models.calls), (1, 1));
        assert_eq!(models.input.known, 300);
        assert_eq!(models.output.known, 50);
        assert_eq!(models.cache_read.known, 40);
        assert_eq!(models.reasoning.known, 16);
        assert_eq!((models.cost.unpriced, models.cost.unvalued), (0, 0));
        assert!((models.cost.known_usd - 0.000_069_12).abs() < 1e-12);
        assert_eq!(parsed.reported_cost_usd, Some(0.25));
        assert_eq!(
            (parsed.tools.calls, parsed.tools.success, parsed.tools.error),
            (2, 1, 1)
        );
        let [bash, write] = &parsed.by_tool[..] else {
            panic!("expected bash and write");
        };
        assert_eq!((bash.name.as_str(), bash.totals.error), ("bash", 1));
        assert_eq!((write.name.as_str(), write.totals.success), ("write", 1));
    }

    #[test]
    fn copied_context_does_not_contribute_to_usage_or_tools() {
        let step = |tool, copied| {
            json!({
                "source": "agent", "model_name": "deepseek/deepseek-flash", "is_copied_context": copied,
                "metrics": {"prompt_tokens": 100, "completion_tokens": 50, "cached_tokens": 0},
                "tool_calls": [{"tool_call_id": "shared", "function_name": tool}],
                "observation": {"results": [{"source_call_id": "shared", "extra": {"is_error": copied}}]}
            })
        };
        let live = step("read", false);
        let copied = step("write", true);
        let extract = |steps| {
            let parsed = parse(json!({"steps": steps}), &Value::Null);
            (
                parsed.steps_observed,
                parsed.has_execution_evidence,
                parsed.has_tool_evidence,
                parsed.models,
                parsed.tools,
                parsed.by_tool,
                parsed.reported_cost_usd,
            )
        };
        assert_eq!(extract(vec![live.clone()]), extract(vec![copied, live]));
    }

    #[test]
    fn aggregate_usage_ignores_empty_models_and_preserves_inference_count() {
        let unused = json!({"n_input_tokens": 0, "n_output_tokens": 0, "n_cache_tokens": 0});
        let agent_result = json!({"model_usage": {
            "deepseek:deepseek-flash": {"n_input_tokens": 90, "n_output_tokens": 10, "n_cache_tokens": 0},
            "empty:model": unused,
            "unlisted:model": {"n_input_tokens": 70, "n_output_tokens": 20, "n_cache_tokens": 2}
        }});
        let trajectory = json!({"steps": [{"source": "agent", "llm_call_count": 5}],
            "final_metrics": {"extra": {"reasoning_tokens": 8, "cache_write_tokens": 3}}
        });
        let aggregate_only = parse_artifacts(None, Some(&agent_result), None, None).unwrap();
        for (parsed, calls) in [(aggregate_only, 0), (parse(trajectory, &agent_result), 5)] {
            let models = parsed.models;
            assert_eq!((models.calls, models.success), (calls, calls));
            assert_eq!((models.cost.unpriced, models.cost.unvalued), (1, 1));
            assert!((models.cost.known_usd - 0.000_019_5).abs() < 1e-12);
            let known = [models.input, models.output, models.cache_read].map(|tokens| tokens.known);
            assert_eq!(known, [160, 30, 2]);
            assert_eq!(counts(models.cache_write), (0, 2));
            assert_eq!(counts(models.reasoning), (0, 2));
            assert!(parsed.has_execution_evidence);
            assert_eq!(parsed.has_tool_evidence, calls != 0);
        }

        let empty = json!({"model_usage": {"empty:model": unused}, "n_input_tokens": 0, "n_output_tokens": 0});
        for output in [0, 70] {
            let trajectory = json!({"steps": [], "final_metrics": {
                "total_prompt_tokens": 0, "total_completion_tokens": output
            }});
            let parsed = parse(trajectory, &empty);
            assert_eq!((parsed.steps_observed, parsed.models.calls), (0, 0));
            assert_eq!(parsed.models.output.known, output);
            assert_eq!(parsed.has_execution_evidence, output != 0);
            assert!(!parsed.has_tool_evidence);
        }
    }

    #[test]
    fn token_fallback_ignores_cost_only_metrics_and_keeps_observed_zero() {
        let mut trajectory = json!({
            "steps": [{"source": "agent", "metrics": {"cost_usd": 0.001}}],
            "final_metrics": {
                "total_prompt_tokens": 200, "total_completion_tokens": 40, "total_cached_tokens": 0,
                "extra": {"reasoning_tokens": 9, "cache_write_tokens": 4}
            }
        });
        let models = parse(trajectory.clone(), &Value::Null).models;
        assert_eq!(models.calls, 1);
        assert_eq!(counts(models.input), (200, 0));
        assert_eq!(counts(models.reasoning), (9, 0));
        assert_eq!(counts(models.cache_write), (4, 0));

        trajectory["steps"] = json!([
            {"source": "agent", "metrics": {"prompt_tokens": 100, "completion_tokens": 20,
                                            "extra": {"reasoning_tokens": 0}}},
            {"source": "agent"}
        ]);
        let models = parse(trajectory, &Value::Null).models;
        assert_eq!(counts(models.input), (100, 1));
        assert_eq!(counts(models.output), (20, 1));
        assert_eq!(counts(models.reasoning), (0, 1));
        assert_eq!(counts(models.cache_write), (0, 2));
    }

    #[test]
    fn reasoning_aliases_preserve_output_tokens() {
        for key in [
            "reasoning_tokens",
            "reasoning_output_tokens",
            "total_reasoning_tokens",
            "thoughts_tokens",
        ] {
            let trajectory = json!({"steps": [{"source": "agent", "metrics": {
                "prompt_tokens": 100, "completion_tokens": 28, "extra": {key: 7, "tool_tokens": 1}
            }}]});
            let models = parse(trajectory, &Value::Null).models;
            assert_eq!(models.output.known, 28, "{key}");
            assert_eq!(counts(models.reasoning), (7, 0), "{key}");
        }
    }

    #[test]
    fn codex_cache_totals_prove_zero_reads_before_valuation() {
        for (total, missing) in [(40, 0), (41, 1)] {
            let trajectory = json!({
                "agent": {"model_name": "openai/gpt-5.3-codex"},
                "steps": [
                    {"source": "agent", "metrics": {"prompt_tokens": 100, "completion_tokens": 20}},
                    {"source": "agent", "metrics": {"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": 40}}
                ],
                "final_metrics": {"total_cached_tokens": total}
            });
            let models = parse(trajectory, &Value::Null).models;
            assert_eq!(counts(models.cache_read), (40, missing));
            assert_eq!(models.cost.unvalued, missing);
        }
    }

    #[test]
    fn codex_subagents_meter_recursively_and_keep_tool_ids_local() {
        let step = |tool, cached: Option<u64>, result: Option<Value>| {
            json!({
                "source": "agent",
                "metrics": {"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": cached},
                "tool_calls": [{"tool_call_id": "call_1", "function_name": tool}],
                "observation": result.map(|extra| json!({"results": [{"source_call_id": "call_1", "extra": extra}]}))
            })
        };
        let trajectory = json!({
            "agent": {"model_name": "openai/gpt-5.3-codex"},
            "steps": [step("parent", None, Some(json!({})))],
            "final_metrics": {"total_cached_tokens": 40, "total_cost_usd": 0.25},
            "subagent_trajectories": [{
                "steps": [step("child", Some(40), Some(json!({"metadata": {"exit_code": 7}})))],
                "subagent_trajectories": [{"steps": [step("grandchild", None, None)]}]
            }]
        });
        let parsed = parse(trajectory, &Value::Null);
        let models = parsed.models;
        assert_eq!((parsed.steps_observed, models.calls), (3, 3));
        assert_eq!(counts(models.input), (300, 0));
        assert_eq!(counts(models.output), (60, 0));
        assert_eq!(counts(models.cache_read), (40, 0));
        assert_eq!((models.cost.unpriced, models.cost.unvalued), (0, 0));
        assert!((models.cost.known_usd - 0.001_302).abs() < 1e-12);
        assert_eq!(parsed.reported_cost_usd, Some(0.25));
        let tools = parsed.tools;
        assert_eq!(
            (tools.calls, tools.success, tools.error, tools.unknown),
            (3, 1, 1, 1)
        );
        assert_eq!(parsed.by_tool.len(), 3);
        for (name, expected) in [
            ("parent", (1, 0, 0)),
            ("child", (0, 1, 0)),
            ("grandchild", (0, 0, 1)),
        ] {
            let tool = parsed
                .by_tool
                .iter()
                .find(|tool| tool.name == name)
                .unwrap();
            let totals = &tool.totals;
            assert_eq!(
                (totals.success, totals.error, totals.unknown),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn tools_require_declared_call_ids_and_errors_are_sticky() {
        let trajectory = json!({"steps": [
            {
                "source": "agent",
                "tool_calls": [
                    {"tool_call_id": "status", "function_name": "run"},
                    {"tool_call_id": "exit", "function_name": "run"},
                    {"tool_call_id": "pending", "function_name": "run"},
                    {"tool_call_id": "dispatch", "function_name": "run"}
                ],
                "extra": {"tool_call_details": {"dispatch": {"status": "failed"}}},
                "observation": {"results": [
                    {},
                    {"source_call_id": "orphan"},
                    {"source_call_id": "status", "extra": {"status": "failed"}},
                    {"source_call_id": "exit", "extra": {"exit_code": 7}}
                ]}
            },
            {"source": "user", "observation": {"results": [{"source_call_id": "status"}]}}
        ]});
        let tools = parse(trajectory, &Value::Null).tools;
        assert_eq!(
            (tools.calls, tools.error, tools.unknown, tools.success),
            (4, 3, 1, 0)
        );
    }
}
