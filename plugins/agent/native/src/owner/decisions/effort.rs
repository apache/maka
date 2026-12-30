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

//! Pure-core JEV dynamic reasoning effort router for Maka sessions and Baka turns.
//!
//! Keeps top-level model options fixed for prompt-cache stability and chooses a
//! conservative per-turn `ThinkingLevel` target using a calibrated 3-question
//! decision ensemble (`effort_tier`, `needs_deep_reasoning`, `complexity_score`).

use super::turn_input_text;
use maka_agent_facts::{
    execution::ThinkingLevel, input::MessageInput, message::MessageOrigin,
    model::request::ProviderKind,
};
use maka_workspace_api::decisions_api::{Answer, Choice, ChoiceValue, Evaluation, Level, Question};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

/// Fail-open budget sized for local-first desktop/CLI round-trip latency while
/// preventing stalled decision providers from blocking turn admission.
pub(super) const EFFORT_DECISION_TIMEOUT: Duration = Duration::from_millis(1_500);

pub(super) const EFFORT_TIER_QUESTION: &str = "effort_tier";
pub(super) const NEEDS_DEEP_REASONING_QUESTION: &str = "needs_deep_reasoning";
pub(super) const COMPLEXITY_SCORE_QUESTION: &str = "complexity_score";

const MAX_EXCERPT_CHARS: usize = 2_400;
const EXCERPT_HEAD_CHARS: usize = 1_600;
const EXCERPT_TAIL_CHARS: usize = 800;

const LOW_CHOICE_MIN_PROB: f64 = 0.70;
const MEDIUM_CHOICE_MIN_PROB: f64 = 0.60;
const LOW_DEEP_MAX_PROB: f64 = 0.25;
const HIGH_DEEP_MIN_PROB: f64 = 0.55;
const LOW_SCORE_MAX: f64 = 0.85;
const HIGH_SCORE_MIN: f64 = 2.00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::owner) enum EffortSurface {
    Chat,
    Baka,
    BakaWake,
    Background,
}

impl EffortSurface {
    fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Baka => "baka",
            Self::BakaWake => "baka_wake",
            Self::Background => "background",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EffortTier {
    Low,
    Medium,
    High,
}

pub(super) struct EffortRoutingInput<'a> {
    pub surface: EffortSurface,
    pub protocol: &'a ProviderKind,
    pub ephemeral_effort: bool,
    pub anchor: Option<ThinkingLevel>,
    pub supported_levels: &'a [ThinkingLevel],
    pub origin: Option<&'a MessageOrigin>,
    pub message: &'a MessageInput,
}

fn origin_label(origin: Option<&MessageOrigin>) -> &'static str {
    match origin {
        None => "user",
        Some(MessageOrigin::Session { .. }) => "session",
        Some(MessageOrigin::Room { .. }) => "room",
        Some(MessageOrigin::RoomSpace { .. }) => "room_space",
        Some(MessageOrigin::WorkFactsDelta {}) => "work_facts_delta",
        Some(MessageOrigin::BakaWorker { .. }) => "baka_worker",
        Some(MessageOrigin::SessionCompletion { .. }) => "session_completion",
        Some(MessageOrigin::Automation { .. }) => "automation",
        Some(MessageOrigin::Goal { .. }) => "goal",
        Some(MessageOrigin::CrossRoot { .. }) => "cross_root",
        Some(MessageOrigin::Discovery { .. }) => "discovery",
        Some(MessageOrigin::DiscoveryReport { .. }) => "discovery_report",
    }
}

fn bounded_excerpt(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_EXCERPT_CHARS {
        return text.to_owned();
    }
    let head: String = text.chars().take(EXCERPT_HEAD_CHARS).collect();
    let tail: String = text.chars().skip(total - EXCERPT_TAIL_CHARS).collect();
    format!(
        "{head}\n…[truncated {} chars]…\n{tail}",
        total - MAX_EXCERPT_CHARS
    )
}

pub(in crate::owner) fn has_multiple_active_levels(levels: &[ThinkingLevel]) -> bool {
    let mut distinct = 0usize;
    for (idx, level) in levels.iter().enumerate() {
        if *level != ThinkingLevel::Off && !levels[..idx].contains(level) {
            distinct += 1;
            if distinct >= 2 {
                return true;
            }
        }
    }
    false
}

/// Returns a 3-question parallel `Evaluation` when this turn is eligible for
/// cache-safe dynamic effort routing, or `None` to fail open to the model anchor.
pub(super) fn build_effort_evaluation(input: &EffortRoutingInput<'_>) -> Option<Evaluation> {
    if !input.ephemeral_effort || !maka_model::reasoning::supports_ephemeral_effort(input.protocol)
    {
        return None;
    }
    // Never override an explicit Off selection.
    if input.anchor == Some(ThinkingLevel::Off) {
        return None;
    }
    // Require at least two non-Off thinking levels to route dynamically.
    if !has_multiple_active_levels(input.supported_levels) {
        return None;
    }
    // Decision endpoints do not inspect image/audio/video/file attachments; fail open.
    if input
        .message
        .attachments
        .as_ref()
        .is_some_and(|attachments| !attachments.is_empty())
    {
        return None;
    }
    let text = turn_input_text(input.message)?;
    let has_quotes = input
        .message
        .quotes
        .as_ref()
        .is_some_and(|quotes| !quotes.is_empty());
    let state = json!({
        "surface": input.surface.as_str(),
        "origin": origin_label(input.origin),
        "hasQuotes": has_quotes,
        "message": bounded_excerpt(&text),
    });
    let questions = BTreeMap::from([
        (
            EFFORT_TIER_QUESTION.into(),
            Question::Choice {
                instructions: Value::String(
                    "Classify the reasoning depth required to handle this turn accurately and safely."
                        .into(),
                ),
                choices: vec![
                    Choice {
                        value: ChoiceValue::Text("low".into()),
                        description: Some(Value::String(
                            "Simple acknowledgement, confirmation, greeting, status relay, quick factual lookup, trivial edit, or quiet routine notification needing no deep planning."
                                .into(),
                        )),
                    },
                    Choice {
                        value: ChoiceValue::Text("medium".into()),
                        description: Some(Value::String(
                            "Standard single-goal task, routine code or document change, straightforward tool workflow, or focused summary with clear requirements."
                                .into(),
                        )),
                    },
                    Choice {
                        value: ChoiceValue::Text("high".into()),
                        description: Some(Value::String(
                            "Complex multi-step planning, root-cause debugging, architecture or algorithm design, conflicting or multi-constraint requirements, high-risk actions, or ambiguous failure recovery."
                                .into(),
                        )),
                    },
                ],
            },
        ),
        (
            NEEDS_DEEP_REASONING_QUESTION.into(),
            Question::Predicate {
                instructions: Value::String(
                    "Does this turn require deep multi-step reasoning, careful tradeoff or architecture analysis, debugging complex failures, or reconciling multiple conflicting constraints?"
                        .into(),
                ),
                criteria: Some(BTreeMap::from([
                    (
                        "true".into(),
                        Value::String(
                            "Requires careful multi-step planning, deep debugging, complex tradeoffs, or handling high ambiguity/risk."
                                .into(),
                        ),
                    ),
                    (
                        "false".into(),
                        Value::String(
                            "Can be handled cleanly with light or standard reasoning without deep deliberation."
                                .into(),
                        ),
                    ),
                ])),
            },
        ),
        (
            COMPLEXITY_SCORE_QUESTION.into(),
            Question::Score {
                instructions: Value::String(
                    "Rate the reasoning complexity of this turn from trivial to deeply complex."
                        .into(),
                ),
                levels: vec![
                    Level {
                        label: "Trivial confirmation, greeting, status check, or simple lookup"
                            .into(),
                        description: None,
                    },
                    Level {
                        label: "Routine single-step task or straightforward status update".into(),
                        description: None,
                    },
                    Level {
                        label: "Multi-step task with moderate coordination or non-trivial logic"
                            .into(),
                        description: None,
                    },
                    Level {
                        label: "Complex debugging, architecture design, multi-constraint planning, or high-risk ambiguity"
                            .into(),
                        description: None,
                    },
                ],
            },
        ),
    ]);
    Some(Evaluation {
        input: state,
        questions,
    })
}

/// Applies cross-provider calibrated safety gating using raw `probabilities[choice]`
/// (never vendor-specific `confidence` formulas), `needs_deep_reasoning`, and
/// `complexity_score`. Returns `None` on missing/refused/unparseable answers (fail-open).
pub(super) fn decide_effort_tier(answers: &BTreeMap<String, Answer>) -> Option<EffortTier> {
    let tier_answer = answers.get(EFFORT_TIER_QUESTION)?;
    let raw_choice = tier_answer.choice_str()?;
    let raw_prob = tier_answer.choice_probability().filter(|p| p.is_finite())?;

    let p_deep = match answers.get(NEEDS_DEEP_REASONING_QUESTION) {
        Some(Answer::Predicate { probability }) if probability.is_finite() => *probability,
        _ => return None,
    };
    let score = match answers.get(COMPLEXITY_SCORE_QUESTION) {
        Some(Answer::Score { score, .. }) if score.is_finite() => *score,
        _ => return None,
    };

    // Hard escalation overrides any softer label when auxiliary signals indicate complexity.
    if p_deep >= HIGH_DEEP_MIN_PROB || score >= HIGH_SCORE_MIN {
        return Some(EffortTier::High);
    }

    match raw_choice {
        "low" => {
            let allow_low = raw_prob >= LOW_CHOICE_MIN_PROB
                && p_deep < LOW_DEEP_MAX_PROB
                && score < LOW_SCORE_MAX;
            Some(if allow_low {
                EffortTier::Low
            } else {
                EffortTier::Medium
            })
        }
        "medium" => {
            let allow_medium = raw_prob >= MEDIUM_CHOICE_MIN_PROB;
            Some(if allow_medium {
                EffortTier::Medium
            } else {
                EffortTier::High
            })
        }
        "high" => Some(EffortTier::High),
        _ => None,
    }
}

/// Maps a gated `EffortTier` to a concrete `ThinkingLevel`, preserving the user's
/// anchor ceiling (e.g. `Xhigh`/`Max` stay untouched on `High`) and snapping upward
/// onto `supported_levels` when the model declares a restricted set.
///
/// Retains `Some(snapped)` even when `snapped == anchor` so `driver_model` can
/// still recognize an active dynamic-effort turn for failure recovery escalation
/// (for instance, escalating a `Low`-anchored turn to `High` after a tool error);
/// `ephemeral_effort_directive` suppresses redundant wire directives when the target
/// already matches the top-level anchor.
pub(super) fn resolve_thinking_level(
    tier: EffortTier,
    anchor: Option<ThinkingLevel>,
    supported_levels: &[ThinkingLevel],
) -> Option<ThinkingLevel> {
    if anchor == Some(ThinkingLevel::Off) || !has_multiple_active_levels(supported_levels) {
        return None;
    }
    let desired = match tier {
        EffortTier::Low => {
            if anchor == Some(ThinkingLevel::Minimal) {
                return None;
            }
            ThinkingLevel::Low
        }
        EffortTier::Medium => ThinkingLevel::Medium,
        EffortTier::High => {
            if anchor.is_some_and(|a| a >= ThinkingLevel::High) {
                return None;
            }
            ThinkingLevel::High
        }
    };
    snap_upward(desired, supported_levels)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::owner) struct StepEscalationSignals {
    pub fresh_steering: bool,
    pub prior_steps: usize,
    pub has_tool_failure: bool,
    pub has_attempt_failure: bool,
}

/// Resolves the effective per-step `ThinkingLevel` target from a turn's dynamic
/// effort recommendation plus deterministic run-state recovery signals.
///
/// Returns `None` when the user explicitly selected `Off`, when the model lacks
/// multiple active thinking levels, or when escalating back to an anchor already
/// at or above `High` (preserving `Xhigh`/`Max`/`Ultra` without downgrading).
pub(in crate::owner) fn resolve_step_effort(
    requested: ThinkingLevel,
    anchor: Option<ThinkingLevel>,
    supported_levels: &[ThinkingLevel],
    signals: StepEscalationSignals,
) -> Option<ThinkingLevel> {
    if anchor == Some(ThinkingLevel::Off) || !has_multiple_active_levels(supported_levels) {
        return None;
    }
    let escalate_to_high = || {
        if requested >= ThinkingLevel::High {
            Some(requested)
        } else if anchor.is_some_and(|a| a >= ThinkingLevel::High) {
            None
        } else {
            Some(ThinkingLevel::High)
        }
    };
    let target = if signals.fresh_steering {
        Some(requested)
    } else if signals.has_tool_failure || signals.has_attempt_failure {
        escalate_to_high()
    } else if requested <= ThinkingLevel::Low {
        if signals.prior_steps >= 4 {
            escalate_to_high()
        } else if signals.prior_steps >= 2 {
            Some(ThinkingLevel::Medium)
        } else {
            Some(requested)
        }
    } else if requested == ThinkingLevel::Medium && signals.prior_steps >= 6 {
        escalate_to_high()
    } else {
        Some(requested)
    }?;
    snap_upward(target, supported_levels)
}

fn snap_upward(
    desired: ThinkingLevel,
    supported_levels: &[ThinkingLevel],
) -> Option<ThinkingLevel> {
    supported_levels
        .iter()
        .copied()
        .filter(|level| *level != ThinkingLevel::Off && *level >= desired)
        .min()
        .or_else(|| {
            supported_levels
                .iter()
                .copied()
                .filter(|level| *level != ThinkingLevel::Off)
                .max()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::attachment::{AttachmentKind, AttachmentRef, StorageRef};
    use maka_workspace_api::decisions_api::{ChoiceProbability, ScoreProbability};

    fn choice_answer(choice: &str, p_choice: f64, confidence: f64) -> Answer {
        let rest = (1.0 - p_choice).max(0.0) / 2.0;
        let probs = ["low", "medium", "high"]
            .into_iter()
            .map(|label| ChoiceProbability {
                value: ChoiceValue::Text(label.into()),
                probability: if label == choice { p_choice } else { rest },
            })
            .collect();
        Answer::Choice {
            choice: ChoiceValue::Text(choice.into()),
            confidence,
            probabilities: probs,
        }
    }

    fn score_answer(score: f64) -> Answer {
        Answer::Score {
            score,
            confidence: 0.8,
            probabilities: vec![ScoreProbability {
                value: 0,
                label: "l0".into(),
                probability: 1.0,
            }],
            legend: BTreeMap::new(),
        }
    }

    #[test]
    fn eligibility_guards_respect_protocol_capability_off_anchor_attachments_and_level_counts() {
        let msg: MessageInput = "check status".to_owned().into();
        let eval = build_effort_evaluation(&EffortRoutingInput {
            surface: EffortSurface::Chat,
            protocol: &ProviderKind::OpenaiResponses {
                freeform_tools: true,
            },
            ephemeral_effort: true,
            anchor: Some(ThinkingLevel::High),
            supported_levels: &[
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
            ],
            origin: None,
            message: &msg,
        })
        .expect("responses high-anchor text message is eligible");
        eval.validate()
            .expect("effort evaluation passes schema validation");
        assert_eq!(eval.questions.len(), 3);

        // Non-canonical / third-party endpoints without explicit ephemeral_effort support are skipped.
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::Chat,
                protocol: &ProviderKind::OpenaiResponses {
                    freeform_tools: true
                },
                ephemeral_effort: false,
                anchor: Some(ThinkingLevel::High),
                supported_levels: &[ThinkingLevel::Low, ThinkingLevel::High],
                origin: None,
                message: &msg,
            })
            .is_none()
        );

        // Chat Completions lacks mid-conversation effort directives.
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::Chat,
                protocol: &ProviderKind::OpenaiChatCompletions,
                ephemeral_effort: true,
                anchor: Some(ThinkingLevel::High),
                supported_levels: &[ThinkingLevel::Low, ThinkingLevel::High],
                origin: None,
                message: &msg,
            })
            .is_none()
        );

        // Explicit Off is never overridden.
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::Baka,
                protocol: &ProviderKind::OpenaiResponses {
                    freeform_tools: true
                },
                ephemeral_effort: true,
                anchor: Some(ThinkingLevel::Off),
                supported_levels: &[ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High],
                origin: None,
                message: &msg,
            })
            .is_none()
        );

        // Zero-level / non-reasoning models must skip dynamic effort instead of fabricating levels.
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::Chat,
                protocol: &ProviderKind::OpenaiResponses {
                    freeform_tools: true
                },
                ephemeral_effort: true,
                anchor: None,
                supported_levels: &[],
                origin: None,
                message: &msg,
            })
            .is_none()
        );
        assert_eq!(resolve_thinking_level(EffortTier::Low, None, &[]), None);
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                None,
                &[],
                StepEscalationSignals::default(),
            ),
            None
        );

        // Single non-Off level cannot vary dynamically.
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::BakaWake,
                protocol: &ProviderKind::Anthropic,
                ephemeral_effort: true,
                anchor: Some(ThinkingLevel::High),
                supported_levels: &[ThinkingLevel::Off, ThinkingLevel::High],
                origin: None,
                message: &msg,
            })
            .is_none()
        );

        // Messages with attachments fail open because JEV does not inspect media.
        let mut with_image = msg.clone();
        with_image.attachments = Some(vec![AttachmentRef {
            kind: AttachmentKind::Image,
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            bytes: 128,
            storage_ref: StorageRef::SessionFile {
                session_id: "sess-1".into(),
                relative_path: "shot.png".into(),
            },
        }]);
        assert!(
            build_effort_evaluation(&EffortRoutingInput {
                surface: EffortSurface::Chat,
                protocol: &ProviderKind::OpenaiResponses {
                    freeform_tools: true
                },
                ephemeral_effort: true,
                anchor: Some(ThinkingLevel::High),
                supported_levels: &[ThinkingLevel::Low, ThinkingLevel::High],
                origin: None,
                message: &with_image,
            })
            .is_none()
        );
    }

    #[test]
    fn calibrated_gate_reads_raw_choice_probability_and_prevents_under_routing() {
        // Normalized-margin confidence (0.60) when raw p_max is 0.74:
        // gating must read raw probabilities[choice] = 0.74 and allow Low.
        let margin_confidence_low = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("low", 0.74, 0.60),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.02 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(0.42)),
        ]);
        assert_eq!(
            decide_effort_tier(&margin_confidence_low),
            Some(EffortTier::Low)
        );

        // Low choice with uncertain raw probability bumps Low -> Medium.
        let uncertain_low = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("low", 0.62, 0.99),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.05 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(0.60)),
        ]);
        assert_eq!(decide_effort_tier(&uncertain_low), Some(EffortTier::Medium));

        // Confident Low choice with elevated complexity score (>= 0.85) bumps Low -> Medium.
        let borderline_score_low = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("low", 0.82, 0.73),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.01 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(0.93)),
        ]);
        assert_eq!(
            decide_effort_tier(&borderline_score_low),
            Some(EffortTier::Medium)
        );

        // Low choice contradicted by high complexity score escalates straight to High.
        let high_score = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("low", 0.95, 0.95),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.10 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(2.05)),
        ]);
        assert_eq!(decide_effort_tier(&high_score), Some(EffortTier::High));

        // Medium choice contradicted by deep-reasoning predicate escalates to High.
        let deep_override = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("medium", 0.91, 0.91),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.61 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(1.40)),
        ]);
        assert_eq!(decide_effort_tier(&deep_override), Some(EffortTier::High));

        // Low-confidence medium with valid auxiliary answers escalates to High.
        let uncertain_medium = BTreeMap::from([
            (
                EFFORT_TIER_QUESTION.into(),
                choice_answer("medium", 0.52, 0.52),
            ),
            (
                NEEDS_DEEP_REASONING_QUESTION.into(),
                Answer::Predicate { probability: 0.20 },
            ),
            (COMPLEXITY_SCORE_QUESTION.into(), score_answer(1.00)),
        ]);
        assert_eq!(
            decide_effort_tier(&uncertain_medium),
            Some(EffortTier::High)
        );

        // Refusal or missing choice fails open to None.
        let refused = BTreeMap::from([(EFFORT_TIER_QUESTION.into(), Answer::Refusal)]);
        assert_eq!(decide_effort_tier(&refused), None);

        // Any auxiliary Refusal must strictly fail open to None across Low, Medium, High, and
        // otherwise escalating answers so the user anchor is never altered on partial refusal.
        for answers in [
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("low", 0.96, 0.96),
                ),
                (NEEDS_DEEP_REASONING_QUESTION.into(), Answer::Refusal),
                (COMPLEXITY_SCORE_QUESTION.into(), Answer::Refusal),
            ]),
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("low", 0.95, 0.95),
                ),
                (
                    NEEDS_DEEP_REASONING_QUESTION.into(),
                    Answer::Predicate { probability: 0.02 },
                ),
                (COMPLEXITY_SCORE_QUESTION.into(), Answer::Refusal),
            ]),
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("medium", 0.92, 0.92),
                ),
                (NEEDS_DEEP_REASONING_QUESTION.into(), Answer::Refusal),
                (COMPLEXITY_SCORE_QUESTION.into(), score_answer(0.90)),
            ]),
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("medium", 0.50, 0.50),
                ),
                (NEEDS_DEEP_REASONING_QUESTION.into(), Answer::Refusal),
                (COMPLEXITY_SCORE_QUESTION.into(), Answer::Refusal),
            ]),
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("high", 0.95, 0.95),
                ),
                (NEEDS_DEEP_REASONING_QUESTION.into(), Answer::Refusal),
                (COMPLEXITY_SCORE_QUESTION.into(), Answer::Refusal),
            ]),
            BTreeMap::from([
                (
                    EFFORT_TIER_QUESTION.into(),
                    choice_answer("low", 0.95, 0.95),
                ),
                (NEEDS_DEEP_REASONING_QUESTION.into(), Answer::Refusal),
                (COMPLEXITY_SCORE_QUESTION.into(), score_answer(2.20)),
            ]),
        ] {
            assert_eq!(decide_effort_tier(&answers), None);
        }
    }

    #[test]
    fn resolve_thinking_level_respects_anchor_ceiling_and_snaps_upward_on_restricted_models() {
        let full = [
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ];
        assert_eq!(
            resolve_thinking_level(EffortTier::Low, Some(ThinkingLevel::High), &full),
            Some(ThinkingLevel::Low)
        );
        // Xhigh anchor stays untouched when JEV selects High (no downgrade to High).
        assert_eq!(
            resolve_thinking_level(EffortTier::High, Some(ThinkingLevel::Xhigh), &full),
            None
        );
        // Low anchor can escalate upward to Medium or High.
        assert_eq!(
            resolve_thinking_level(EffortTier::High, Some(ThinkingLevel::Low), &full),
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            resolve_thinking_level(EffortTier::Low, Some(ThinkingLevel::Low), &full),
            Some(ThinkingLevel::Low)
        );
        // Model supporting only [Low, High] snaps Medium upward to High.
        let two_tier = [ThinkingLevel::Low, ThinkingLevel::High];
        assert_eq!(
            resolve_thinking_level(EffortTier::Medium, Some(ThinkingLevel::High), &two_tier),
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            resolve_thinking_level(EffortTier::Medium, Some(ThinkingLevel::Low), &two_tier),
            Some(ThinkingLevel::High)
        );
    }

    #[test]
    fn step_escalation_recovers_on_tool_failures_and_deep_loops_without_downgrading_xhigh() {
        let full = [
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Xhigh,
        ];
        // Explicit Off anchor is never overridden.
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::High,
                Some(ThinkingLevel::Off),
                &full,
                StepEscalationSignals::default(),
            ),
            None
        );
        // Clean Low turn stays Low on steps 0..1, bumps to Medium on steps 2..3, High on step 4+.
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::High),
                &full,
                StepEscalationSignals {
                    prior_steps: 1,
                    ..Default::default()
                },
            ),
            Some(ThinkingLevel::Low)
        );
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::High),
                &full,
                StepEscalationSignals {
                    prior_steps: 2,
                    ..Default::default()
                },
            ),
            Some(ThinkingLevel::Medium)
        );
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::Xhigh),
                &full,
                StepEscalationSignals {
                    prior_steps: 4,
                    ..Default::default()
                },
            ),
            None
        );
        // Tool failure on a Low-anchored turn escalates upward to High.
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::Low),
                &full,
                StepEscalationSignals {
                    prior_steps: 1,
                    has_tool_failure: true,
                    ..Default::default()
                },
            ),
            Some(ThinkingLevel::High)
        );
        // Tool failure on an Xhigh-anchored turn restores Xhigh (returns None).
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::Xhigh),
                &full,
                StepEscalationSignals {
                    prior_steps: 1,
                    has_tool_failure: true,
                    ..Default::default()
                },
            ),
            None
        );
        // Fresh steering starts cleanly at its own requested effort.
        assert_eq!(
            resolve_step_effort(
                ThinkingLevel::Low,
                Some(ThinkingLevel::High),
                &full,
                StepEscalationSignals {
                    fresh_steering: true,
                    prior_steps: 5,
                    has_tool_failure: true,
                    ..Default::default()
                },
            ),
            Some(ThinkingLevel::Low)
        );
    }

    #[test]
    fn excerpt_bounds_long_unicode_messages_without_splitting_scalars() {
        let long = "汉".repeat(3_000);
        let excerpt = bounded_excerpt(&long);
        assert!(excerpt.contains("[truncated 600 chars]"));
        assert!(excerpt.chars().count() < 2_450);
    }
}
