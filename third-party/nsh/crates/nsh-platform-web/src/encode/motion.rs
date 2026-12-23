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

use std::fmt::Write as _;

use nsh_core::{TransitionProps as P, ViewStyle};

pub(super) fn bezier(e: [f32; 4]) -> String {
    format!("cubic-bezier({},{},{},{})", e[0], e[1], e[2], e[3])
}

/// Samples of `curve` (progress at a fraction of the duration, from 0 to
/// 1) as a CSS `linear()` easing.
pub(super) fn sampled_easing(curve: impl Fn(f32) -> f32) -> String {
    const SAMPLES: usize = 48;
    let mut out = String::from("linear(0");
    for i in 1..=SAMPLES {
        let v = curve(i as f32 / SAMPLES as f32);
        let _ = write!(out, ",{}", (v * 1000.0).round() / 1000.0);
    }
    out.push(')');
    out
}

pub(super) fn transitions(style: &ViewStyle, css: &mut String) -> String {
    let mut border = String::new();
    let start = css.len();
    for track in style.transitions().filter(|t| t.properties.0 != 0) {
        let duration = track.run_ms();
        let delay = track.delay;
        let easing = match track.spring {
            Some(spring) => sampled_easing(|x| {
                if x >= 1.0 {
                    1.0
                } else {
                    spring.progress(x * duration)
                }
            }),
            None => bezier(track.easing),
        };
        let append = |out: &mut String, start: usize, properties: &[(u8, &str)]| {
            for &(group, name) in properties {
                if !track.properties.has(group) {
                    continue;
                }
                if out.len() == start {
                    out.push_str(if style.additional_transitions.is_some() {
                        "transition:"
                    } else {
                        "transition-property:"
                    });
                } else {
                    out.push(',');
                }
                out.push_str(name);
                if style.additional_transitions.is_some() {
                    let _ = write!(out, " {duration}ms {easing} {delay}ms");
                }
            }
            if out.len() != start && style.additional_transitions.is_none() {
                let _ = write!(
                    out,
                    ";transition-duration:{duration}ms;transition-delay:{delay}ms;transition-timing-function:{easing}"
                );
            }
        };
        append(
            css,
            start,
            &[
                (P::COLORS, "background-color"),
                (P::COLORS, "color"),
                (P::OPACITY, "opacity"),
                (P::TRANSFORM, "transform"),
                (P::SHADOW, "box-shadow"),
                (P::SHAPE, "border-radius"),
                (P::CLIP_PATH, "clip-path"),
                (P::FILTER, "filter"),
                (P::MASK, "mask-image"),
            ],
        );
        append(
            &mut border,
            0,
            &[
                (P::COLORS, "border-color"),
                (P::SHAPE, "border-width"),
                (P::SHAPE, "border-radius"),
            ],
        );
    }
    if css.len() != start {
        css.push(';');
    }
    if !border.is_empty() {
        border.push(';');
    }
    border
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_tracks_reach_the_view_and_border_but_never_the_outline() {
        let mut style = nsh_core::Style::default();
        style
            .set(
                "transition",
                nsh_core::StyleValue::Str(
                    "all 300ms, opacity 150ms linear, transform 250ms ease-out 20ms",
                ),
            )
            .unwrap();
        let mut css = String::new();
        let border = transitions(&style.view, &mut css);
        assert!(
            css.contains("opacity 150ms cubic-bezier(0,0,1,1) 0ms"),
            "{css}"
        );
        assert!(
            css.contains("transform 250ms cubic-bezier(0,0,0.58,1) 20ms"),
            "{css}"
        );
        assert!(!css.contains("outline"));
        assert!(
            border.contains("border-color 300ms") && border.contains("border-width 300ms"),
            "{border}"
        );
    }
}
