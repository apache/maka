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

use super::{
    Answer, ChoiceProbability, ChoiceValue, Error, Evaluation, EvaluationResult, Question,
    ScoreProbability, probability,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn text_value(value: &Value) -> Result<String, Error> {
    match value {
        Value::String(s) => Ok(s.clone()),
        _ => serde_json::to_string(value).map_err(|_| Error::Input),
    }
}

fn valid_question_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_option_key(key: &str) -> bool {
    let chars = key.chars().count();
    (1..=128).contains(&chars)
        && key.len() <= 512
        && !key.starts_with(' ')
        && !key.ends_with(' ')
        && !key
            .chars()
            .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
}

pub(super) fn encode(model: &str, input: &Evaluation) -> Result<Value, Error> {
    if input.questions.len() > 1000 {
        return Err(Error::Unsupported("Gemini supports at most 1000 questions"));
    }
    let evidence = text_value(&input.input)?;
    if evidence.is_empty() {
        return Err(Error::Unsupported("Gemini requires non-empty input"));
    }
    let mut questions = BTreeMap::new();
    for (id, q) in &input.questions {
        if !valid_question_id(id) {
            return Err(Error::Unsupported(
                "Gemini requires question IDs of 1 to 64 ASCII [A-Za-z0-9_-] characters",
            ));
        }
        let value = match q {
            Question::Predicate {
                instructions,
                criteria,
            } => {
                let instr = text_value(instructions)?;
                if instr.is_empty() {
                    return Err(Error::Unsupported("Gemini requires non-empty instructions"));
                }
                let mut obj = json!({"type": "noul", "instructions": instr});
                if let Some(c) = criteria {
                    let mut wire = Map::new();
                    if let Some(t) = c.get("true") {
                        wire.insert("true_description".into(), Value::String(text_value(t)?));
                    }
                    if let Some(f) = c.get("false") {
                        wire.insert("false_description".into(), Value::String(text_value(f)?));
                    }
                    if !wire.is_empty() {
                        obj["criteria"] = Value::Object(wire);
                    }
                }
                obj
            }
            Question::Choice {
                instructions,
                choices,
            } => {
                let instr = text_value(instructions)?;
                if instr.is_empty() {
                    return Err(Error::Unsupported("Gemini requires non-empty instructions"));
                }
                if !(2..=255).contains(&choices.len()) {
                    return Err(Error::Unsupported("Gemini requires 2 to 255 choices"));
                }
                let mut criteria = BTreeMap::new();
                for c in choices {
                    let ChoiceValue::Text(name) = &c.value else {
                        return Err(Error::Unsupported("Gemini requires string choice values"));
                    };
                    if !valid_option_key(name) {
                        return Err(Error::Unsupported(
                            "Gemini choice keys must be 1 to 128 characters without leading/trailing spaces or control characters",
                        ));
                    }
                    let desc = match &c.description {
                        Some(d) => text_value(d)?,
                        None => String::new(),
                    };
                    criteria.insert(name.clone(), desc);
                }
                json!({"type": "choice", "instructions": instr, "criteria": criteria})
            }
            Question::Score {
                instructions,
                levels,
            } => {
                let instr = text_value(instructions)?;
                if instr.is_empty() {
                    return Err(Error::Unsupported("Gemini requires non-empty instructions"));
                }
                if !(2..=255).contains(&levels.len()) {
                    return Err(Error::Unsupported("Gemini requires 2 to 255 score levels"));
                }
                let mut criteria = Vec::with_capacity(levels.len());
                for l in levels {
                    let text = match &l.description {
                        Some(description) => {
                            let d = text_value(description)?;
                            if l.label.trim().is_empty() {
                                d
                            } else if d.trim().is_empty() {
                                l.label.clone()
                            } else {
                                format!("{}: {d}", l.label)
                            }
                        }
                        None => l.label.clone(),
                    };
                    if text.trim().is_empty() {
                        return Err(Error::Unsupported(
                            "Gemini requires non-empty score level descriptions",
                        ));
                    }
                    criteria.push(text);
                }
                json!({"type": "score", "instructions": instr, "criteria": criteria})
            }
        };
        questions.insert(id, value);
    }
    Ok(json!({"model": model, "input": evidence, "questions": questions}))
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    model: Option<String>,
    answers: BTreeMap<String, WireAnswer>,
    usage: WireUsage,
}

#[derive(Deserialize)]
struct WireUsage {
    total_input_tokens: u64,
    #[serde(default)]
    total_output_tokens: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Noul,
    Choice,
    Score,
}

// Decode numbers directly, without internally tagged enum buffering under arbitrary_precision.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireAnswer {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default, deserialize_with = "super::present")]
    noul: Option<f64>,
    #[serde(default, deserialize_with = "super::present")]
    choice: Option<String>,
    #[serde(default, deserialize_with = "super::present")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "super::present")]
    confidence: Option<f64>,
    #[serde(default, deserialize_with = "super::present")]
    probabilities: Option<BTreeMap<String, f64>>,
    #[serde(default, deserialize_with = "super::present")]
    legend: Option<BTreeMap<String, Value>>,
}

pub(super) fn decode(
    model: &str,
    bytes: &[u8],
    input: &Evaluation,
) -> Result<EvaluationResult, Error> {
    let wire: Response = serde_json::from_slice(bytes).map_err(|_| Error::Response)?;
    let mut answers = BTreeMap::new();
    for (id, a) in wire.answers {
        let answer = match (
            a.kind,
            a.noul,
            a.choice,
            a.score,
            a.confidence,
            a.probabilities,
            a.legend,
        ) {
            (Kind::Noul, Some(noul), None, None, Some(confidence), None, None)
                if probability(confidence) =>
            {
                Answer::Predicate { probability: noul }
            }
            (
                Kind::Choice,
                None,
                Some(choice),
                None,
                Some(confidence),
                Some(probabilities),
                None,
            ) => Answer::Choice {
                choice: ChoiceValue::Text(choice),
                confidence,
                probabilities: probabilities
                    .into_iter()
                    .map(|(value, probability)| ChoiceProbability {
                        value: ChoiceValue::Text(value),
                        probability,
                    })
                    .collect(),
            },
            (
                Kind::Score,
                None,
                None,
                Some(score),
                Some(confidence),
                Some(probabilities),
                Some(legend),
            ) => {
                let Some(Question::Score { levels, .. }) = input.questions.get(&id) else {
                    return Err(Error::Response);
                };
                let mut values = Vec::with_capacity(probabilities.len());
                for (key, probability) in probabilities {
                    let value: usize = key.parse().map_err(|_| Error::Response)?;
                    let label = levels.get(value).ok_or(Error::Response)?.label.clone();
                    if key != value.to_string() {
                        return Err(Error::Response);
                    }
                    values.push(ScoreProbability {
                        value,
                        label,
                        probability,
                    });
                }
                values.sort_by_key(|p| p.value);
                Answer::Score {
                    score,
                    confidence,
                    probabilities: values,
                    legend,
                }
            }
            _ => return Err(Error::Response),
        };
        answers.insert(id, answer);
    }
    let resolved_model = wire
        .model
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| model.to_string());
    Ok(EvaluationResult {
        model: resolved_model,
        answers,
        usage: super::Usage {
            input_tokens: wire.usage.total_input_tokens,
            output_tokens: wire.usage.total_output_tokens,
        },
    })
}
