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

//! Paced streaming reveal for [`super::TextView`]: buffers incoming Markdown,
//! advances by whole units on a single shared animation-frame loop, and styles
//! only the active trailing units until they settle back into plain text.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use nsh_core::{
    element::{Owner, Spawned, cleanup},
    prelude::*,
};

use super::document::{Block, Inline};
use crate::theme::theme;

/// Visual transition applied to newly revealed units while streaming.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum StreamEffect {
    /// Leading letters mix toward an OKLCH coral-violet-blue edge in OKLab.
    SoftEdge,
    /// Trailing letters briefly cycle through width-matched stand-in glyphs.
    Decode,
    /// Units fade smoothly in place on native text runs without reflow.
    #[default]
    BlurIn,
    /// Phrases rise into place while opacity and a gentle blur clear.
    Rise,
}

/// Granularity at which buffered text is released to the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum StreamUnit {
    /// One character (keeping combining marks with their base character).
    #[default]
    Letter,
    /// Up to the next space; CJK releases one character with closing punctuation.
    Word,
    /// Grouped up to and including the next sentence/clause punctuation.
    Phrase,
}

/// Streaming pace and transition settings for [`super::TextView`].
#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub struct StreamReveal {
    /// True while the upstream stream is still delivering chunks. When this
    /// turns false, buffered text finishes within ~0.3s and effects clear.
    #[prop(default)]
    pub active: bool,
    /// Visual effect for newly revealed units.
    #[prop(default)]
    pub effect: StreamEffect,
    /// Unit granularity released from the pacing buffer.
    #[prop(default)]
    pub unit: StreamUnit,
    /// Baseline reveal speed in characters per second (default 110).
    #[prop(default = 110.0)]
    pub speed: f32,
    /// Soft edge length in letters (default 18).
    #[prop(default = 18.0)]
    pub edge: f32,
    /// Soft edge OKLab tint strength 0..1 (default 0.0 for pure ink).
    #[prop(default = 0.0)]
    pub tint: f32,
    /// Soft edge hue sweep in degrees (default 140).
    #[prop(default = 140.0)]
    pub hue_span: f32,
    /// Decode stand-in tail length in letters (default 7).
    #[prop(default = 7.0)]
    pub tail: f32,
    /// Decode glyph flicker interval in milliseconds (default 55).
    #[prop(default = 55.0)]
    pub flicker_ms: f32,
    /// Decode stand-in opacity strength 0..1 (default 0.55).
    #[prop(default = 0.55)]
    pub strength: f32,
    /// Blur-in duration in milliseconds (default 400).
    #[prop(default = 400.0)]
    pub blur_duration_ms: f32,
    /// Rise duration in milliseconds (default 500).
    #[prop(default = 500.0)]
    pub rise_duration_ms: f32,
    /// Rise initial vertical offset in em (default 0.13, ~2px at 16px).
    #[prop(default = 0.13)]
    pub rise_em: f32,
    /// Rise initial blur radius in em (default 0.06, ~1px at 16px).
    #[prop(default = 0.06)]
    pub rise_blur_em: f32,
}

impl Default for StreamReveal {
    fn default() -> Self {
        Self {
            active: false,
            effect: StreamEffect::BlurIn,
            unit: StreamUnit::Letter,
            speed: 110.0,
            edge: 18.0,
            tint: 0.0,
            hue_span: 140.0,
            tail: 7.0,
            flicker_ms: 55.0,
            strength: 0.55,
            blur_duration_ms: 400.0,
            rise_duration_ms: 500.0,
            rise_em: 0.13,
            rise_blur_em: 0.06,
        }
    }
}

/// Shared single animation-frame clock for all active streaming TextViews.
/// Stops scheduling frames automatically once every subscriber settles.
struct StreamClock {
    next_id: u64,
    subscribers: Vec<(u64, Owner, Rc<dyn Fn(f64) -> bool>)>,
    scheduled: Option<(Owner, Spawned<()>)>,
    origin: Option<nsh_core::time::Instant>,
}

impl StreamClock {
    fn new() -> Self {
        Self {
            next_id: 1,
            subscribers: Vec::new(),
            scheduled: None,
            origin: None,
        }
    }

    fn subscribe(owner: Owner, cb: Rc<dyn Fn(f64) -> bool>) -> u64 {
        STREAM_CLOCK.with(|cell| {
            let mut clock = cell.borrow_mut();
            let id = clock.next_id;
            clock.next_id += 1;
            clock.subscribers.push((id, owner, cb));
            clock.ensure_scheduled();
            id
        })
    }

    fn unsubscribe(id: u64) {
        STREAM_CLOCK.with(|cell| {
            let mut clock = cell.borrow_mut();
            let mut removed_owner = None;
            clock.subscribers.retain(|(sid, owner, _)| {
                if *sid == id {
                    removed_owner = Some(*owner);
                    false
                } else {
                    owner.is_live()
                }
            });
            let must_reset = match &clock.scheduled {
                Some((host, _)) => {
                    clock.subscribers.is_empty() || !host.is_live() || removed_owner == Some(*host)
                }
                None => false,
            };
            if must_reset {
                // Spawned::Drop does not cancel its task; cancel explicitly before
                // handing off to a surviving subscriber Owner.
                if let Some((_, handle)) = clock.scheduled.take() {
                    handle.cancel();
                }
                if !clock.subscribers.is_empty() {
                    clock.ensure_scheduled();
                }
            }
        });
    }

    fn clear_stale_schedule(&mut self) {
        if let Some((owner, _)) = &self.scheduled {
            if !owner.is_live() {
                if let Some((_, handle)) = self.scheduled.take() {
                    handle.cancel();
                }
            }
        }
    }

    fn ensure_scheduled(&mut self) {
        self.clear_stale_schedule();
        if self.scheduled.is_some() {
            return;
        }
        let Some(host_owner) = self
            .subscribers
            .iter()
            .find(|(_, o, _)| o.is_live())
            .map(|(_, o, _)| *o)
        else {
            return;
        };
        // Spawn on a component-scoped Owner rather than an ephemeral effect run Owner
        // so chunk updates do not cancel the in-flight frame callback.
        let handle = host_owner.run(|| {
            request_animation_frame(|instant| {
                let (now_ms, cbs) = STREAM_CLOCK.with(|cell| {
                    let mut clock = cell.borrow_mut();
                    clock.scheduled = None;
                    let origin = *clock.origin.get_or_insert(instant);
                    let now = instant.saturating_duration_since(origin).as_secs_f64() * 1000.0;
                    clock.subscribers.retain(|(_, owner, _)| owner.is_live());
                    let list: Vec<_> = clock
                        .subscribers
                        .iter()
                        .map(|(_, _, cb)| cb.clone())
                        .collect();
                    (now, list)
                });
                let mut any_active = false;
                for cb in cbs {
                    if cb(now_ms) {
                        any_active = true;
                    }
                }
                if any_active {
                    STREAM_CLOCK.with(|cell| {
                        let mut clock = cell.borrow_mut();
                        clock.subscribers.retain(|(_, owner, _)| owner.is_live());
                        if !clock.subscribers.is_empty() {
                            clock.ensure_scheduled();
                        }
                    });
                }
            })
        });
        self.scheduled = Some((host_owner, handle));
    }
}

thread_local! {
    static STREAM_CLOCK: RefCell<StreamClock> = RefCell::new(StreamClock::new());
}

/// Frame snapshot consumed only by active trailing blocks of a TextView.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RevealFrame {
    pub now_ms: f64,
    pub front_chars: f64,
    pub config: StreamReveal,
    pub reduced: bool,
    pub active: bool,
}

struct StreamInner {
    raw: SharedString,
    shown_bytes: usize,
    doc_visible_chars: usize,
    parse_pending: bool,
    awaiting_render_frames: u8,
    needs_initial_settle: bool,
    front_chars: f64,
    rate: f64,
    carry: f64,
    last_frame_ms: Option<f64>,
    ended_at_ms: Option<f64>,
    was_active: bool,
    initialized: bool,
    config: Option<StreamReveal>,
    births: HashMap<usize, (f64, usize)>,
    settled_before: usize,
}

impl StreamInner {
    fn new() -> Self {
        Self {
            raw: SharedString::default(),
            shown_bytes: 0,
            doc_visible_chars: 0,
            parse_pending: false,
            awaiting_render_frames: 0,
            needs_initial_settle: false,
            front_chars: 0.0,
            rate: 110.0,
            carry: 0.0,
            last_frame_ms: None,
            ended_at_ms: None,
            was_active: false,
            initialized: false,
            config: None,
            births: HashMap::new(),
            settled_before: 0,
        }
    }

    fn max_effect_duration_ms(cfg: StreamReveal, reduced: bool) -> f64 {
        if reduced {
            return 150.0;
        }
        match cfg.effect {
            StreamEffect::BlurIn => cfg.blur_duration_ms.max(1.0) as f64,
            StreamEffect::Rise => cfg.rise_duration_ms.max(1.0) as f64,
            StreamEffect::SoftEdge | StreamEffect::Decode => 0.0,
        }
    }

    fn front_clear_distance(cfg: StreamReveal, reduced: bool) -> f64 {
        if reduced {
            return 0.0;
        }
        match cfg.effect {
            StreamEffect::SoftEdge => {
                let edge = cfg.edge.max(1.0) as f64;
                if cfg.tint <= 0.001 { edge } else { 2.4 * edge }
            }
            StreamEffect::Decode => cfg.tail.max(1.0) as f64,
            StreamEffect::BlurIn | StreamEffect::Rise => 0.0,
        }
    }

    fn is_front_driven(effect: StreamEffect, reduced: bool) -> bool {
        !reduced && matches!(effect, StreamEffect::SoftEdge | StreamEffect::Decode)
    }

    fn birth_time(&mut self, key: usize, end_offset: usize, now_ms: f64) -> f64 {
        if key < self.settled_before {
            return f64::NEG_INFINITY;
        }
        self.births.entry(key).or_insert((now_ms, end_offset)).0
    }

    fn has_active_birth(&self, cfg: StreamReveal, now_ms: f64, reduced: bool) -> bool {
        let dur = Self::max_effect_duration_ms(cfg, reduced);
        self.births.values().any(|&(born, _)| now_ms - born < dur)
    }

    fn prune_settled(&mut self, cfg: StreamReveal, now_ms: f64, reduced: bool) {
        if Self::is_front_driven(cfg.effect, reduced) {
            let clear = Self::front_clear_distance(cfg, reduced);
            let cleared = (self.front_chars - clear).floor().max(0.0) as usize;
            self.settled_before = self.settled_before.max(cleared.min(self.doc_visible_chars));
            return;
        }
        let dur = Self::max_effect_duration_ms(cfg, reduced);
        let mut oldest_active = usize::MAX;
        let mut max_expired_end = 0usize;
        for (&offset, &(born, end_offset)) in &self.births {
            if now_ms - born < dur {
                if offset < oldest_active {
                    oldest_active = offset;
                }
            } else if end_offset > max_expired_end {
                max_expired_end = end_offset;
            }
        }
        if oldest_active != usize::MAX {
            self.settled_before = self.settled_before.max(oldest_active);
            let cutoff = self.settled_before;
            // Retain expired entries past oldest_active so they are not re-born as new.
            self.births.retain(|&offset, _| offset >= cutoff);
        } else {
            if max_expired_end > 0 {
                self.settled_before = self.settled_before.max(max_expired_end);
            } else if !self.parse_pending
                && self.awaiting_render_frames == 0
                && self.shown_bytes >= self.raw.len()
            {
                self.settled_before = self.settled_before.max(self.doc_visible_chars);
            }
            self.births.clear();
        }
    }
}

/// Controller owned by a single [`super::TextView`] instance.
#[derive(Clone)]
pub(super) struct StreamController {
    inner: Rc<RefCell<StreamInner>>,
    wake: Rc<dyn Fn()>,
    /// Paced Markdown slice fed to the incremental parser.
    pub markdown: Signal<Option<SharedString>>,
    /// Active animation frame snapshot; `None` when fully settled or disabled.
    pub frame: Signal<Option<RevealFrame>>,
    /// Screen-reader busy flag while streaming or draining.
    pub busy: Signal<bool>,
    /// Flips to true once when a streaming reply finishes and its final document is live.
    pub announced: Signal<bool>,
}

impl StreamController {
    pub(super) fn new(
        source: Prop<Option<SharedString>>,
        reveal: Prop<Option<StreamReveal>>,
    ) -> Self {
        let inner = Rc::new(RefCell::new(StreamInner::new()));
        let markdown = signal(source.get_untracked());
        let frame = signal(None::<RevealFrame>);
        let busy = signal(false);
        let announced = signal(false);
        let component_owner = Owner::current();
        let clock_id: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));

        let tick_inner = inner.clone();
        let tick_clock_id = clock_id.clone();
        let tick_cb: Rc<dyn Fn(f64) -> bool> = Rc::new(move |now_ms: f64| {
            let reduced = reduce_motion();
            let mut st = tick_inner.borrow_mut();
            let Some(cfg) = st.config else {
                drop(st);
                if frame.get_untracked().is_some() {
                    frame.set(None);
                }
                if busy.get_untracked() {
                    busy.set(false);
                }
                if let Some(id) = tick_clock_id.take() {
                    StreamClock::unsubscribe(id);
                }
                return false;
            };

            let dt = match st.last_frame_ms {
                Some(prev) => ((now_ms - prev) / 1000.0).clamp(0.001, 0.05),
                None => 1.0 / 60.0,
            };
            st.last_frame_ms = Some(now_ms);

            let raw_len = st.raw.len();
            let backlog_chars = if st.shown_bytes < raw_len {
                st.raw[st.shown_bytes..].chars().count() as f64
            } else {
                0.0
            };

            let speed = cfg.speed.clamp(20.0, 600.0) as f64;
            let mut advanced_markdown: Option<SharedString> = None;
            let mut blocked_on_phrase = false;

            if backlog_chars > 0.0 {
                if cfg.active {
                    let target = (0.4 * speed).max(backlog_chars / 0.4);
                    st.rate += (target - st.rate) * (dt * 5.0).min(1.0);
                } else {
                    let ended = *st.ended_at_ms.get_or_insert(now_ms);
                    let elapsed = (now_ms - ended) / 1000.0;
                    let remaining_budget = (0.3 - elapsed).max(0.02);
                    let target = st.rate.max(backlog_chars / remaining_budget);
                    st.rate += (target - st.rate) * (dt * 12.0).min(1.0);
                }

                st.carry += st.rate * dt;
                let mut released_bytes = st.shown_bytes;

                while released_bytes < raw_len {
                    let Some((unit_end, unit_chars)) =
                        next_unit_end(&st.raw, released_bytes, cfg.unit, cfg.active)
                    else {
                        blocked_on_phrase = true;
                        break;
                    };
                    if st.carry >= unit_chars as f64 || (!cfg.active && st.carry >= 1.0) {
                        st.carry = (st.carry - unit_chars as f64).max(0.0);
                        released_bytes = unit_end;
                    } else {
                        break;
                    }
                }

                if released_bytes > st.shown_bytes {
                    let owned = st.raw[..released_bytes].to_owned();
                    st.shown_bytes = released_bytes;
                    st.awaiting_render_frames = st.awaiting_render_frames.max(1);
                    advanced_markdown = Some(SharedString::from(owned));
                }
            } else {
                st.carry = 0.0;
            }

            let is_front = StreamInner::is_front_driven(cfg.effect, reduced);
            let clear_dist = StreamInner::front_clear_distance(cfg, reduced);
            let target_front = st.doc_visible_chars as f64 + clear_dist;
            let releasable_backlog = st.shown_bytes < raw_len && !blocked_on_phrase;

            if is_front
                && !releasable_backlog
                && !st.parse_pending
                && st.awaiting_render_frames == 0
                && st.front_chars < target_front
            {
                let advance = st.rate.max(speed) * dt;
                st.front_chars = (st.front_chars + advance).min(target_front);
            }

            st.prune_settled(cfg, now_ms, reduced);

            let awaiting_render = st.awaiting_render_frames > 0;
            let effects_active = releasable_backlog
                || st.parse_pending
                || awaiting_render
                || if is_front {
                    st.front_chars < target_front - 0.01
                } else {
                    st.has_active_birth(cfg, now_ms, reduced)
                };

            if advanced_markdown.is_none() && !st.parse_pending && st.awaiting_render_frames > 0 {
                st.awaiting_render_frames -= 1;
            }

            let next_frame = if effects_active {
                Some(RevealFrame {
                    now_ms,
                    front_chars: st.front_chars,
                    config: cfg,
                    reduced,
                    active: cfg.active || st.shown_bytes < raw_len,
                })
            } else {
                st.settled_before = st.settled_before.max(st.doc_visible_chars);
                st.births.clear();
                st.last_frame_ms = None;
                None
            };

            let still_busy =
                cfg.active || st.shown_bytes < raw_len || st.parse_pending || awaiting_render;
            let just_finished = !still_busy && st.was_active;
            if just_finished {
                st.was_active = false;
            }
            drop(st);

            if let Some(md) = advanced_markdown {
                markdown.set(Some(md));
            }
            frame.set(next_frame);
            if busy.get_untracked() != still_busy {
                busy.set(still_busy);
            }
            if just_finished && !announced.get_untracked() {
                announced.set(true);
            }
            if next_frame.is_none() {
                if let Some(id) = tick_clock_id.take() {
                    StreamClock::unsubscribe(id);
                }
            }
            next_frame.is_some()
        });

        let sub_clock_id = clock_id.clone();
        let sub_cb = tick_cb.clone();
        let wake: Rc<dyn Fn()> = Rc::new(move || {
            if sub_clock_id.get().is_none() && component_owner.is_live() {
                let id = StreamClock::subscribe(component_owner, sub_cb.clone());
                sub_clock_id.set(Some(id));
            }
        });

        let unsub_clock_id = clock_id.clone();
        let unsubscribe = Rc::new(move || {
            if let Some(id) = unsub_clock_id.take() {
                StreamClock::unsubscribe(id);
            }
        });

        let cleanup_unsub = unsubscribe.clone();
        cleanup(move || cleanup_unsub());

        let eff_inner = inner.clone();
        let eff_wake = wake.clone();
        let eff_unsub = unsubscribe.clone();
        effect(move || {
            let raw_opt = source.get();
            let cfg_opt = reveal.get();
            let terminal = crate::terminal::is_terminal();

            let Some(raw) = raw_opt else {
                let mut st = eff_inner.borrow_mut();
                st.raw = SharedString::default();
                st.shown_bytes = 0;
                st.doc_visible_chars = 0;
                st.parse_pending = false;
                st.awaiting_render_frames = 0;
                st.needs_initial_settle = false;
                st.front_chars = 0.0;
                st.births.clear();
                st.settled_before = 0;
                st.config = None;
                st.initialized = false;
                st.was_active = false;
                st.last_frame_ms = None;
                drop(st);
                eff_unsub();
                markdown.set(None);
                frame.set(None);
                busy.set(false);
                return;
            };

            let Some(cfg) = cfg_opt.filter(|_| !terminal) else {
                let mut st = eff_inner.borrow_mut();
                let text_changed = !st.initialized || raw != st.raw;
                st.raw = raw.clone();
                st.shown_bytes = raw.len();
                st.needs_initial_settle = text_changed;
                st.awaiting_render_frames = 0;
                st.front_chars = st.doc_visible_chars as f64;
                st.settled_before = if text_changed {
                    usize::MAX
                } else {
                    st.doc_visible_chars
                };
                st.births.clear();
                st.config = None;
                st.initialized = true;
                st.was_active = false;
                st.last_frame_ms = None;
                drop(st);
                eff_unsub();
                markdown.set(Some(raw));
                frame.set(None);
                busy.set(false);
                return;
            };

            let mut st = eff_inner.borrow_mut();
            let prev_cfg = st.config;
            st.config = Some(cfg);

            if !st.initialized {
                st.initialized = true;
                st.raw = raw.clone();
                st.rate = cfg.speed.clamp(20.0, 600.0) as f64;
                let pace_initial = cfg.active && !raw.is_empty() && raw.chars().count() <= 160;
                st.shown_bytes = if pace_initial { 0 } else { raw.len() };
                st.needs_initial_settle = !pace_initial;
                st.settled_before = if pace_initial { 0 } else { usize::MAX };
                st.front_chars = 0.0;
                st.was_active = cfg.active;
                st.ended_at_ms = None;
                let initial_md = if pace_initial {
                    SharedString::default()
                } else {
                    raw
                };
                drop(st);
                markdown.set(Some(initial_md));
                busy.set(cfg.active);
                if pace_initial {
                    eff_wake();
                } else {
                    eff_unsub();
                }
                return;
            }

            let is_append = raw.len() >= st.raw.len() && raw.starts_with(st.raw.as_str());
            if !is_append {
                st.raw = raw.clone();
                let pace_reset = cfg.active && !raw.is_empty() && raw.chars().count() <= 160;
                st.shown_bytes = if pace_reset { 0 } else { raw.len() };
                st.needs_initial_settle = !pace_reset;
                st.settled_before = if pace_reset { 0 } else { usize::MAX };
                st.front_chars = 0.0;
                st.births.clear();
                st.carry = 0.0;
                st.awaiting_render_frames = 0;
                st.ended_at_ms = None;
                st.was_active = cfg.active;
                st.last_frame_ms = None;
                let immediate = SharedString::from(st.raw[..st.shown_bytes].to_owned());
                drop(st);
                markdown.set(Some(immediate));
                busy.set(cfg.active);
                if pace_reset {
                    eff_wake();
                } else {
                    frame.set(None);
                    eff_unsub();
                }
                return;
            }

            st.raw = raw;
            if cfg.active {
                st.was_active = true;
                st.ended_at_ms = None;
                announced.set(false);
            } else if prev_cfg.is_some_and(|p| p.active) {
                st.ended_at_ms = None;
            }

            let has_backlog = st.shown_bytes < st.raw.len();
            let needs_finish_flush = !cfg.active && st.was_active;
            let needs_tick = has_backlog
                || needs_finish_flush
                || st.parse_pending
                || st.awaiting_render_frames > 0
                || !st.births.is_empty()
                || frame.get_untracked().is_some();
            drop(st);

            if cfg.active {
                busy.set(true);
            }
            if needs_tick {
                eff_wake();
            }
        });

        Self {
            inner,
            wake,
            markdown,
            frame,
            busy,
            announced,
        }
    }

    pub(super) fn sync_document(&self, total_visible_chars: usize, pending: bool) {
        let mut should_wake = false;
        {
            let mut st = self.inner.borrow_mut();
            let prev_chars = st.doc_visible_chars;
            st.doc_visible_chars = total_visible_chars;
            st.parse_pending = pending;
            if st.needs_initial_settle {
                if !pending {
                    st.needs_initial_settle = false;
                    st.settled_before = total_visible_chars;
                    st.front_chars = total_visible_chars as f64;
                }
            } else if st.config.is_some() {
                // Worker publishes parsed document before clearing pending; advance
                // front_chars immediately so front-driven effects stay visible mid-stream.
                if total_visible_chars > prev_chars {
                    if st.settled_before >= prev_chars
                        || st.front_chars < total_visible_chars as f64
                    {
                        st.front_chars = total_visible_chars as f64;
                    }
                    st.awaiting_render_frames = st.awaiting_render_frames.max(1);
                    should_wake = true;
                } else if !pending
                    && st.was_active
                    && (st.awaiting_render_frames > 0 || !st.config.is_some_and(|c| c.active))
                {
                    should_wake = true;
                }
            }
        }
        if should_wake {
            (self.wake)();
        }
    }

    pub(super) fn settled_before(&self) -> usize {
        self.inner.borrow().settled_before
    }

    pub(super) fn birth_time(&self, offset: usize, end_offset: usize, now_ms: f64) -> f64 {
        self.inner
            .borrow_mut()
            .birth_time(offset, end_offset, now_ms)
    }
}

/// Counts visible characters inside a block so each block has a stable offset.
pub(super) fn block_char_count(block: &Block) -> usize {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            inlines_char_count(content)
        }
        Block::Blockquote { children, .. } => children.iter().map(block_char_count).sum(),
        Block::List { items, .. } => items
            .iter()
            .flat_map(|item| item.children.iter())
            .map(block_char_count)
            .sum(),
        Block::CodeBlock(code) => code.code.chars().count(),
        Block::Table(table) => table
            .head
            .iter()
            .chain(table.rows.iter().flatten())
            .map(|cell| inlines_char_count(&cell.content))
            .sum(),
        Block::Math { tex, .. } => tex.chars().count(),
        Block::Details {
            summary, children, ..
        } => inlines_char_count(summary) + children.iter().map(block_char_count).sum::<usize>(),
        Block::Custom(node) => node.text.chars().count(),
        _ => 0,
    }
}

pub(super) fn inlines_char_count(content: &[Inline]) -> usize {
    content.iter().map(inline_char_count).sum()
}

pub(super) fn inline_char_count(inline: &Inline) -> usize {
    match inline {
        Inline::Text { text } => text.chars().count(),
        Inline::Code { code } => code.chars().count(),
        Inline::Keyboard { text } => text.chars().count(),
        Inline::Math { tex } => tex.chars().count(),
        Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::SearchMatch { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content }
        | Inline::Link { content, .. }
        | Inline::Source { content, .. }
        | Inline::Mark { content, .. } => inlines_char_count(content),
        Inline::Break { .. } => 1,
        Inline::Image(_) | Inline::FootnoteReference { .. } | Inline::Custom(_) => 1,
    }
}

/// Renders an inline text string at global character offset `base_offset`,
/// returning plain text for settled regions and styled elements only for
/// active trailing units.
pub(super) fn render_stream_text(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
    font_size: f32,
) -> AnyElement {
    let total_chars = s.chars().count();
    if total_chars == 0 {
        return text("").into_element();
    }
    let settled_before = ctrl.settled_before();
    if base_offset + total_chars <= settled_before {
        return text(s.to_owned()).into_element();
    }

    let fg = theme().foreground;

    if frame.reduced {
        return render_reduced_fade(ctrl, frame, base_offset, s, fg);
    }

    match frame.config.effect {
        StreamEffect::SoftEdge => render_soft_edge(frame, base_offset, settled_before, s, fg),
        StreamEffect::Decode => render_decode(frame, base_offset, settled_before, s, fg),
        StreamEffect::BlurIn => render_blur_in(ctrl, frame, base_offset, s, fg),
        StreamEffect::Rise => render_rise(ctrl, frame, base_offset, s, font_size, fg),
    }
}

fn render_reduced_fade(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
    fg: AdaptiveColor,
) -> AnyElement {
    let mut children: Vec<AnyElement> = Vec::new();
    let mut plain_start: Option<usize> = None;

    for (byte_start, byte_end, unit_chars, key_offset) in
        visual_units(s, base_offset, frame.config.unit)
    {
        let born = ctrl.birth_time(key_offset, key_offset + unit_chars, frame.now_ms);
        let p = ((frame.now_ms - born) / 150.0).clamp(0.0, 1.0);
        if p >= 1.0 {
            if plain_start.is_none() {
                plain_start = Some(byte_start);
            }
        } else {
            if let Some(ps) = plain_start.take() {
                children.push(text(s[ps..byte_start].to_owned()).into_element());
            }
            let alpha = ease_out(p) as f32;
            children.push(
                text(s[byte_start..byte_end].to_owned())
                    .text_color(fg.opacity(alpha))
                    .into_element(),
            );
        }
    }
    if let Some(ps) = plain_start {
        if children.is_empty() {
            return text(s.to_owned()).into_element();
        }
        children.push(text(s[ps..].to_owned()).into_element());
    }
    text("").children(children).into_element()
}

fn render_soft_edge(
    frame: RevealFrame,
    base_offset: usize,
    settled_before: usize,
    s: &str,
    fg: AdaptiveColor,
) -> AnyElement {
    let edge = frame.config.edge.max(1.0) as f64;
    let tint = frame.config.tint.clamp(0.0, 1.0) as f64;
    let clear = if tint <= 0.001 { edge } else { 2.4 * edge };
    let hue_span = frame.config.hue_span as f64;

    let mut children: Vec<AnyElement> = Vec::new();
    let mut settled_end_byte = 0usize;
    let mut in_settled = true;

    for (i, (byte_idx, ch)) in s.char_indices().enumerate() {
        let pos = base_offset + i;
        let dist = (frame.front_chars - pos as f64).max(0.0);
        if pos < settled_before || dist >= clear {
            if in_settled {
                settled_end_byte = byte_idx + ch.len_utf8();
            } else {
                children.push(text(ch.to_string()).into_element());
            }
            continue;
        }
        if in_settled && settled_end_byte > 0 {
            children.push(text(s[..settled_end_byte].to_owned()).into_element());
        }
        in_settled = false;

        if ch.is_whitespace() {
            children.push(text(ch.to_string()).into_element());
            continue;
        }

        let opacity = (dist / edge).clamp(0.0, 1.0) as f32;
        let u = (dist / clear).clamp(0.0, 1.0);
        let mix_w = (tint * (1.0 - u * u)) as f32;

        let color = if mix_w <= 0.001 {
            fg.opacity(opacity)
        } else {
            let h = 300.0 + hue_span * (0.5 - u);
            let light_accent = oklch_to_rgba(0.62, 0.21, h as f32);
            let dark_accent = oklch_to_rgba(0.80, 0.15, h as f32);
            let light_col =
                mix_oklab_rgba(Rgba::from(fg.light), light_accent, mix_w).alpha_mul(opacity);
            let dark_col =
                mix_oklab_rgba(Rgba::from(fg.dark), dark_accent, mix_w).alpha_mul(opacity);
            AdaptiveColor::new(light_col, dark_col)
        };

        children.push(text(ch.to_string()).text_color(color).into_element());
    }

    if in_settled {
        return text(s.to_owned()).into_element();
    }
    text("").children(children).into_element()
}

fn render_decode(
    frame: RevealFrame,
    base_offset: usize,
    settled_before: usize,
    s: &str,
    fg: AdaptiveColor,
) -> AnyElement {
    let tail = frame.config.tail.max(1.0) as f64;
    let flicker_ms = frame.config.flicker_ms.max(16.0) as f64;
    let strength = frame.config.strength.clamp(0.0, 1.0) as f64;
    let tick = (frame.now_ms / flicker_ms).floor() as u64;

    let mut children: Vec<AnyElement> = Vec::new();
    let mut settled_end_byte = 0usize;
    let mut in_settled = true;

    for (i, (byte_idx, ch)) in s.char_indices().enumerate() {
        let pos = base_offset + i;
        let dist = (frame.front_chars - pos as f64).max(0.0);
        if pos < settled_before || dist >= tail || ch.is_whitespace() {
            if in_settled {
                settled_end_byte = byte_idx + ch.len_utf8();
            } else {
                children.push(text(ch.to_string()).into_element());
            }
            continue;
        }
        if in_settled && settled_end_byte > 0 {
            children.push(text(s[..settled_end_byte].to_owned()).into_element());
        }
        in_settled = false;

        let t = (dist / tail).clamp(0.0, 1.0);
        let alpha = (strength * (0.45 + 0.55 * t)) as f32;
        let glyph = pick_decode_standin(ch, pos as u64, tick);

        let cell = view()
            .relative()
            .items_center()
            .justify_center()
            .copy_text(ch.to_string())
            .child(text(ch.to_string()).text_color(AdaptiveColor::TRANSPARENT))
            .child(
                text(glyph.to_string())
                    .absolute()
                    .text_color(fg.opacity(alpha))
                    .accessibility_elements_hidden(true),
            );
        children.push(cell.into_element());
    }

    if in_settled {
        return text(s.to_owned()).into_element();
    }
    text("").children(children).into_element()
}

// Inline <View> attachments with CoreImage blur break CoreText CJK punctuation
// kerning and subpixel font smoothing on macOS, causing visible jumps when the
// attachment unmounts; draw via native text_color runs so layout stays fixed.
fn render_blur_in(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
    fg: AdaptiveColor,
) -> AnyElement {
    let dur = frame.config.blur_duration_ms.max(1.0) as f64;
    let mut children: Vec<AnyElement> = Vec::new();
    let mut plain_start: Option<usize> = None;

    for (byte_start, byte_end, unit_chars, key_offset) in
        visual_units(s, base_offset, frame.config.unit)
    {
        let piece = &s[byte_start..byte_end];
        if piece.chars().all(char::is_whitespace) {
            if plain_start.is_none() {
                plain_start = Some(byte_start);
            }
            continue;
        }
        let born = ctrl.birth_time(key_offset, key_offset + unit_chars, frame.now_ms);
        let p = ((frame.now_ms - born) / dur).clamp(0.0, 1.0);
        if p >= 1.0 {
            if plain_start.is_none() {
                plain_start = Some(byte_start);
            }
            continue;
        }
        if let Some(ps) = plain_start.take() {
            children.push(text(s[ps..byte_start].to_owned()).into_element());
        }
        let opacity = ease_out(p) as f32;
        children.push(
            text(piece.to_owned())
                .text_color(fg.opacity(opacity))
                .into_element(),
        );
    }

    if let Some(ps) = plain_start {
        if children.is_empty() {
            return text(s.to_owned()).into_element();
        }
        children.push(text(s[ps..].to_owned()).into_element());
    }
    text("").children(children).into_element()
}

fn render_rise(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
    font_size: f32,
    fg: AdaptiveColor,
) -> AnyElement {
    let dur = frame.config.rise_duration_ms.max(1.0) as f64;
    let max_dy = font_size * frame.config.rise_em.max(0.0);
    let max_blur = font_size * frame.config.rise_blur_em.max(0.0);

    let mut children: Vec<AnyElement> = Vec::new();
    let mut plain_start: Option<usize> = None;

    for (byte_start, byte_end, unit_chars, key_offset) in
        visual_units(s, base_offset, frame.config.unit)
    {
        let piece = &s[byte_start..byte_end];
        if piece.chars().all(char::is_whitespace) {
            if plain_start.is_none() {
                plain_start = Some(byte_start);
            }
            continue;
        }
        let born = ctrl.birth_time(key_offset, key_offset + unit_chars, frame.now_ms);
        let p = ((frame.now_ms - born) / dur).clamp(0.0, 1.0);
        if p >= 1.0 {
            if plain_start.is_none() {
                plain_start = Some(byte_start);
            }
            continue;
        }
        if let Some(ps) = plain_start.take() {
            children.push(text(s[ps..byte_start].to_owned()).into_element());
        }

        let e = ease_out(p) as f32;
        let dy = max_dy * (1.0 - e);
        let blur_px = max_blur * (1.0 - e);

        if dy > 0.05 || blur_px > 0.05 {
            push_word_attachments(&mut children, piece, |word| {
                let mut v = view()
                    .opacity(e)
                    .translate_y(px(dy))
                    .copy_text(word.to_owned());
                if blur_px > 0.05 {
                    v = v.blur(px(blur_px));
                }
                v.child(text(word.to_owned())).into_element()
            });
        } else {
            children.push(
                text(piece.to_owned())
                    .text_color(fg.opacity(e))
                    .into_element(),
            );
        }
    }

    if let Some(ps) = plain_start {
        if children.is_empty() {
            return text(s.to_owned()).into_element();
        }
        children.push(text(s[ps..].to_owned()).into_element());
    }
    text("").children(children).into_element()
}

fn push_word_attachments(
    out: &mut Vec<AnyElement>,
    piece: &str,
    mut wrap: impl FnMut(&str) -> AnyElement,
) {
    let mut idx = 0;
    let bytes = piece.as_bytes();
    while idx < bytes.len() {
        let rest = &piece[idx..];
        let Some(first) = rest.chars().next() else {
            break;
        };
        if first.is_whitespace() {
            let ws_len: usize = rest
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(char::len_utf8)
                .sum();
            out.push(text(piece[idx..idx + ws_len].to_owned()).into_element());
            idx += ws_len;
        } else if is_cjk(first) {
            let mut end = idx + first.len_utf8();
            while let Some(next) = piece[end..].chars().next() {
                if is_closing_punct(next) {
                    end += next.len_utf8();
                } else {
                    break;
                }
            }
            out.push(wrap(&piece[idx..end]));
            idx = end;
        } else {
            let mut end = idx;
            for ch in rest.chars() {
                if ch.is_whitespace() || is_cjk(ch) {
                    break;
                }
                end += ch.len_utf8();
            }
            out.push(wrap(&piece[idx..end]));
            idx = end;
        }
    }
}

fn visual_units(
    s: &str,
    base_offset: usize,
    unit: StreamUnit,
) -> Vec<(usize, usize, usize, usize)> {
    let mut out = Vec::new();
    let mut idx = 0;
    let mut char_pos = base_offset;
    while idx < s.len() {
        let Some((end, count)) = next_unit_end(s, idx, unit, false) else {
            break;
        };
        out.push((idx, end, count, char_pos));
        idx = end;
        char_pos += count;
    }
    out
}

pub(crate) fn next_unit_end(
    s: &str,
    start: usize,
    unit: StreamUnit,
    active: bool,
) -> Option<(usize, usize)> {
    let rest = &s[start..];
    let first = rest.chars().next()?;
    match unit {
        StreamUnit::Letter => {
            let mut end = start + first.len_utf8();
            let mut chars = 1;
            while let Some(next) = s[end..].chars().next() {
                if is_combining_mark(next) {
                    end += next.len_utf8();
                    chars += 1;
                } else {
                    break;
                }
            }
            Some((end, chars))
        }
        StreamUnit::Word => {
            if first.is_whitespace() {
                let mut end = start;
                let mut chars = 0;
                for ch in rest.chars() {
                    if !ch.is_whitespace() {
                        break;
                    }
                    end += ch.len_utf8();
                    chars += 1;
                }
                return Some((end, chars));
            }
            if is_cjk(first) {
                let mut end = start + first.len_utf8();
                let mut chars = 1;
                while let Some(next) = s[end..].chars().next() {
                    if is_closing_punct(next) {
                        end += next.len_utf8();
                        chars += 1;
                    } else {
                        break;
                    }
                }
                return Some((end, chars));
            }
            let mut end = start;
            let mut chars = 0;
            for ch in rest.chars() {
                if ch.is_whitespace() || is_cjk(ch) {
                    break;
                }
                end += ch.len_utf8();
                chars += 1;
            }
            while let Some(next) = s[end..].chars().next() {
                if next == ' ' || next == '\t' {
                    end += next.len_utf8();
                    chars += 1;
                } else {
                    break;
                }
            }
            Some((end, chars))
        }
        StreamUnit::Phrase => {
            let mut end = start;
            let mut chars = 0;
            let mut found_boundary = false;
            let mut iter = rest.char_indices().peekable();
            while let Some((rel_idx, ch)) = iter.next() {
                end += ch.len_utf8();
                chars += 1;
                if is_phrase_terminator_at(s, start + rel_idx, ch) || ch == '\n' {
                    while let Some(&(_, next)) = iter.peek() {
                        if is_closing_punct(next) || next == ' ' || next == '\t' {
                            iter.next();
                            end += next.len_utf8();
                            chars += 1;
                        } else {
                            break;
                        }
                    }
                    found_boundary = true;
                    break;
                }
            }
            if found_boundary || !active {
                Some((end, chars))
            } else {
                None
            }
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x2FFF
            | 0x3040..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
    )
}

fn is_closing_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
            | '\''
            | '"'
            | '’'
            | '”'
            | '、'
            | '。'
            | '，'
            | '；'
            | '：'
            | '！'
            | '？'
            | '》'
            | '）'
            | '】'
            | '」'
            | '』'
            | '…'
    )
}

fn is_phrase_terminator(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | ';' | ':' | '!' | '?' | '，' | '。' | '；' | '：' | '！' | '？'
    )
}

fn is_phrase_terminator_at(s: &str, byte_idx: usize, ch: char) -> bool {
    if !is_phrase_terminator(ch) {
        return false;
    }
    if ch == '.' || ch == ',' {
        let prev_digit = s[..byte_idx]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit());
        let next_digit = s[byte_idx + ch.len_utf8()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit());
        if prev_digit && next_digit {
            return false;
        }
    }
    true
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

fn pick_decode_standin(real: char, pos: u64, tick: u64) -> char {
    const WIDE: &[char] = &[
        'a', 'c', 'e', 'n', 'o', 'r', 's', 'u', 'v', 'x', 'z', '0', '2', '3', '5', '6', '8', '9',
        '=', '+', '*',
    ];
    const NARROW: &[char] = &['i', 'l', '1', '!', ':', ';', '|', '.'];
    const CJK: &[char] = &[
        '的', '一', '是', '在', '不', '了', '有', '和', '人', '这', '中', '大', '为', '上', '个',
        '国', '我', '以', '要', '他', '时', '来', '用', '们', '生', '到', '作', '地', '于', '出',
        '就', '分', '对', '成', '会', '可', '主', '发', '年', '动', '同', '工', '也', '能', '下',
        '过', '子', '说', '产', '种', '面', '而', '方', '后', '多', '定', '行', '学', '法', '所',
    ];
    let h = mix_hash(pos, tick) as usize;
    if is_cjk(real) {
        CJK[h % CJK.len()]
    } else if matches!(
        real,
        'i' | 'j'
            | 'l'
            | 'f'
            | 't'
            | 'r'
            | 'I'
            | '1'
            | '!'
            | '.'
            | ','
            | ';'
            | ':'
            | '\''
            | '"'
            | '|'
            | '('
            | ')'
            | '['
            | ']'
            | '-'
    ) {
        NARROW[h % NARROW.len()]
    } else {
        WIDE[h % WIDE.len()]
    }
}

fn mix_hash(pos: u64, tick: u64) -> u64 {
    let mut x = pos.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ tick.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

pub(crate) fn ease_out(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let mut t = x;
    for _ in 0..6 {
        let bx = 0.6 * t * t + 0.4 * t * t * t;
        let dx = 1.2 * t + 1.2 * t * t;
        if dx.abs() < 1e-6 {
            break;
        }
        t = (t - (bx - x) / dx).clamp(0.0, 1.0);
    }
    (3.0 * t * t - 2.0 * t * t * t).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct Oklab {
    l: f32,
    a: f32,
    b: f32,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgba_to_oklab(c: Rgba) -> Oklab {
    let r = srgb_to_linear(c.r);
    let g = srgb_to_linear(c.g);
    let b = srgb_to_linear(c.b);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    Oklab {
        l: 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        a: 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        b: 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    }
}

fn oklab_to_rgba(lab: Oklab, alpha: f32) -> Rgba {
    let l = (lab.l + 0.3963377774 * lab.a + 0.2158037573 * lab.b).powi(3);
    let m = (lab.l - 0.1055613458 * lab.a - 0.0638541728 * lab.b).powi(3);
    let s = (lab.l - 0.0894841775 * lab.a - 1.2914855480 * lab.b).powi(3);
    let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    Rgba {
        r: linear_to_srgb(r),
        g: linear_to_srgb(g),
        b: linear_to_srgb(b),
        a: alpha.clamp(0.0, 1.0),
    }
}

fn oklch_to_rgba(l: f32, c: f32, h_deg: f32) -> Rgba {
    let rad = h_deg.to_radians();
    oklab_to_rgba(
        Oklab {
            l,
            a: c * rad.cos(),
            b: c * rad.sin(),
        },
        1.0,
    )
}

fn mix_oklab_rgba(base: Rgba, accent: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let a = rgba_to_oklab(base);
    let b = rgba_to_oklab(accent);
    oklab_to_rgba(
        Oklab {
            l: a.l + (b.l - a.l) * t,
            a: a.a + (b.a - a.a) * t,
            b: a.b + (b.b - a.b) * t,
        },
        base.a + (accent.a - base.a) * t,
    )
}

trait AlphaMul {
    fn alpha_mul(self, factor: f32) -> Self;
}

impl AlphaMul for Rgba {
    fn alpha_mul(mut self, factor: f32) -> Self {
        self.a = (self.a * factor).clamp(0.0, 1.0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_units_keep_decimals_and_thousands_intact() {
        let s = "Value is 3.14 and 1,000 today. Next.";
        let (end, _) = next_unit_end(s, 0, StreamUnit::Phrase, true).unwrap();
        assert_eq!(&s[..end], "Value is 3.14 and 1,000 today. ");
    }

    #[test]
    fn word_units_treat_cjk_as_single_char_with_closing_punctuation() {
        let s = "你好，世界！hello world";
        let (e1, _) = next_unit_end(s, 0, StreamUnit::Word, true).unwrap();
        assert_eq!(&s[0..e1], "你");
        let (e2, _) = next_unit_end(s, e1, StreamUnit::Word, true).unwrap();
        assert_eq!(&s[e1..e2], "好，");
        let (e3, _) = next_unit_end(s, e2, StreamUnit::Word, true).unwrap();
        assert_eq!(&s[e2..e3], "世");
        let (e4, _) = next_unit_end(s, e3, StreamUnit::Word, true).unwrap();
        assert_eq!(&s[e3..e4], "界！");
        let (e5, _) = next_unit_end(s, e4, StreamUnit::Word, true).unwrap();
        assert_eq!(&s[e4..e5], "hello ");
    }

    #[test]
    fn phrase_units_hold_until_terminator_while_active() {
        let s = "Hello world";
        assert_eq!(next_unit_end(s, 0, StreamUnit::Phrase, true), None);
        assert_eq!(
            next_unit_end(s, 0, StreamUnit::Phrase, false),
            Some((s.len(), s.chars().count()))
        );
        let full = "Hello, world! 你好，世界。";
        let (e1, _) = next_unit_end(full, 0, StreamUnit::Phrase, true).unwrap();
        assert_eq!(&full[0..e1], "Hello, ");
        let (e2, _) = next_unit_end(full, e1, StreamUnit::Phrase, true).unwrap();
        assert_eq!(&full[e1..e2], "world! ");
        let (e3, _) = next_unit_end(full, e2, StreamUnit::Phrase, true).unwrap();
        assert_eq!(&full[e2..e3], "你好，");
        let (e4, _) = next_unit_end(full, e3, StreamUnit::Phrase, true).unwrap();
        assert_eq!(&full[e3..e4], "世界。");
    }

    #[test]
    fn ease_out_endpoints_and_monotonic() {
        assert!((ease_out(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out(0.5) > 0.7);
        assert!(ease_out(0.6) > ease_out(0.3));
    }

    #[test]
    fn decode_standin_matches_width_class() {
        assert!("il1!:;|.".contains(pick_decode_standin('i', 3, 1)));
        assert!("acenorsuvxz0235689=+*".contains(pick_decode_standin('a', 3, 1)));
        assert!(is_cjk(pick_decode_standin('中', 3, 1)));
    }
}
