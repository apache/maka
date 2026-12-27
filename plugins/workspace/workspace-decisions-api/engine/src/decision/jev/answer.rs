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

use super::Answer;
use crate::decision::present;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{collections::BTreeMap, fmt};

impl<'de> Deserialize<'de> for Answer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AnswerVisitor;
        impl<'de> Visitor<'de> for AnswerVisitor {
            type Value = Answer;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a Jev answer object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                AnswerWire::deserialize(MapAccessDeserializer::new(map))?
                    .try_into()
                    .map_err(serde::de::Error::custom)
            }
        }
        deserializer.deserialize_map(AnswerVisitor)
    }
}

// Read typed numbers directly: internally tagged Serde buffering turns JSON
// arbitrary_precision decimals into private maps before f64 can decode them.
// Unknown diagnostic keys inside an answer object (such as gateway latency or
// margin metadata) are ignored while cross-variant fields remain rejected below.
#[derive(Deserialize)]
struct AnswerWire {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default, deserialize_with = "present")]
    noul: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    choice: Option<String>,
    #[serde(default, deserialize_with = "present")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    confidence: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    probabilities: Option<BTreeMap<String, f64>>,
    #[serde(default, deserialize_with = "present")]
    legend: Option<BTreeMap<String, serde_json::Value>>,
}

enum Kind {
    Noul,
    Choice,
    Score,
    Refusal,
}

impl<'de> Deserialize<'de> for Kind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let kind = String::deserialize(deserializer)?;
        match kind.as_str() {
            "noul" => Ok(Self::Noul),
            "choice" => Ok(Self::Choice),
            "score" => Ok(Self::Score),
            "refusal" => Ok(Self::Refusal),
            _ => Err(serde::de::Error::unknown_variant(
                &kind,
                &["noul", "choice", "score", "refusal"],
            )),
        }
    }
}

impl TryFrom<AnswerWire> for Answer {
    type Error = &'static str;

    fn try_from(wire: AnswerWire) -> Result<Self, Self::Error> {
        match wire {
            AnswerWire {
                kind: Kind::Noul,
                noul: Some(noul),
                choice: None,
                score: None,
                confidence: _,
                probabilities: None,
                legend: None,
            } => Ok(Self::Noul { noul }),
            AnswerWire {
                kind: Kind::Choice,
                noul: None,
                choice: Some(choice),
                score: None,
                confidence,
                probabilities: Some(probabilities),
                legend: None,
            } => {
                let confidence = match confidence {
                    Some(value) => value,
                    None => *probabilities
                        .get(&choice)
                        .ok_or("choice missing from probabilities")?,
                };
                Ok(Self::Choice {
                    choice,
                    confidence,
                    probabilities,
                })
            }
            AnswerWire {
                kind: Kind::Score,
                noul: None,
                choice: None,
                score: Some(score),
                confidence,
                probabilities: Some(probabilities),
                legend,
            } => {
                let confidence = match confidence {
                    Some(value) => value,
                    None => probabilities
                        .values()
                        .copied()
                        .filter(|value| value.is_finite())
                        .fold(f64::NEG_INFINITY, f64::max),
                };
                if !confidence.is_finite() {
                    return Err("score missing valid confidence or probabilities");
                }
                Ok(Self::Score {
                    score,
                    confidence,
                    probabilities,
                    legend,
                })
            }
            AnswerWire {
                kind: Kind::Refusal,
                noul: None,
                choice: None,
                score: None,
                confidence: None,
                probabilities: None,
                legend: None,
            } => Ok(Self::Refusal),
            _ => Err("fields do not match the Jev answer type"),
        }
    }
}
