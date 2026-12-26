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

/// Visual transition applied to newly revealed streamed text units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum StreamEffect {
    /// Leading letters fade smoothly in pure ink across the active edge.
    SoftEdge,
    /// Units fade smoothly in place on native text runs without reflow.
    #[default]
    BlurIn,
}

/// Granularity at which buffered streamed text is released onto the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum StreamUnit {
    /// Reveal one grapheme-safe character at a time.
    #[default]
    Letter,
    /// Reveal one space-delimited word (or single CJK character with closing punctuation).
    Word,
}

/// Configuration for paced streaming text reveal in [`super::TextView`].
#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub struct StreamReveal {
    /// Whether new chunks are still arriving; when false, buffered text drains within ~0.3s.
    #[prop(default)]
    pub active: bool,
    /// Visual reveal transition for active trailing units.
    #[prop(default)]
    pub effect: StreamEffect,
    /// Unit granularity released per animation step.
    #[prop(default)]
    pub unit: StreamUnit,
    /// Baseline pacing speed in characters per second.
    #[prop(default = 110.0)]
    pub speed: f32,
    /// Soft-edge trailing fade width in characters.
    #[prop(default = 18.0)]
    pub edge: f32,
    /// Fade-in duration in milliseconds for `StreamEffect::BlurIn`.
    #[prop(default = 400.0)]
    pub blur_duration_ms: f32,
}

impl Default for StreamReveal {
    fn default() -> Self {
        Self {
            active: false,
            effect: StreamEffect::BlurIn,
            unit: StreamUnit::Letter,
            speed: 110.0,
            edge: 18.0,
            blur_duration_ms: 400.0,
        }
    }
}

type StreamSubscriber = (u64, Owner, Rc<dyn Fn(f64) -> bool>);

struct StreamClock {
    next_id: u64,
    subscribers: Vec<StreamSubscriber>,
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
        if let Some((owner, _)) = &self.scheduled
            && !owner.is_live()
            && let Some((_, handle)) = self.scheduled.take()
        {
            handle.cancel();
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

nsh_core::pooled_thread_local! {
    static STREAM_CLOCK: RefCell<StreamClock> = RefCell::new(StreamClock::new());
}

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
            150.0
        } else {
            match cfg.effect {
                StreamEffect::BlurIn => cfg.blur_duration_ms.max(1.0) as f64,
                StreamEffect::SoftEdge => 0.0,
            }
        }
    }

    fn front_clear_distance(cfg: StreamReveal, reduced: bool) -> f64 {
        if reduced {
            0.0
        } else {
            match cfg.effect {
                StreamEffect::SoftEdge => cfg.edge.max(1.0) as f64,
                StreamEffect::BlurIn => 0.0,
            }
        }
    }

    fn is_front_driven(effect: StreamEffect, reduced: bool) -> bool {
        !reduced && matches!(effect, StreamEffect::SoftEdge)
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

#[derive(Clone)]
pub(super) struct StreamController {
    inner: Rc<RefCell<StreamInner>>,
    wake: Rc<dyn Fn()>,
    pub markdown: Signal<Option<SharedString>>,
    pub has_backlog: Signal<bool>,
    pub frame: Signal<Option<RevealFrame>>,
    pub busy: Signal<bool>,
    pub announced: Signal<bool>,
}

impl StreamController {
    pub(super) fn new(
        source: Prop<Option<SharedString>>,
        reveal: Prop<Option<StreamReveal>>,
    ) -> Self {
        let inner = Rc::new(RefCell::new(StreamInner::new()));
        let markdown = signal(source.get_untracked());
        let has_backlog = signal(false);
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
                if has_backlog.get_untracked() {
                    has_backlog.set(false);
                }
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
                        next_unit_end(&st.raw, released_bytes, cfg.unit)
                    else {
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
            let backlog_now = st.shown_bytes < raw_len;

            if is_front
                && !backlog_now
                && !st.parse_pending
                && st.awaiting_render_frames == 0
                && st.front_chars < target_front
            {
                let advance = st.rate.max(speed) * dt;
                st.front_chars = (st.front_chars + advance).min(target_front);
            }

            st.prune_settled(cfg, now_ms, reduced);

            let awaiting_render = st.awaiting_render_frames > 0;
            let effects_active = backlog_now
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
                    active: cfg.active || backlog_now,
                })
            } else {
                st.settled_before = st.settled_before.max(st.doc_visible_chars);
                st.births.clear();
                st.last_frame_ms = None;
                None
            };

            let still_busy = cfg.active || backlog_now || st.parse_pending || awaiting_render;
            let just_finished = !still_busy && st.was_active;
            if just_finished {
                st.was_active = false;
            }
            drop(st);

            batch(|| {
                if has_backlog.get_untracked() != backlog_now {
                    has_backlog.set(backlog_now);
                }
                if let Some(md) = advanced_markdown {
                    markdown.set(Some(md));
                }
            });
            frame.set(next_frame);
            if busy.get_untracked() != still_busy {
                busy.set(still_busy);
            }
            if just_finished && !announced.get_untracked() {
                announced.set(true);
            }
            if next_frame.is_none()
                && let Some(id) = tick_clock_id.take()
            {
                StreamClock::unsubscribe(id);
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
                batch(|| {
                    has_backlog.set(false);
                    markdown.set(None);
                    frame.set(None);
                    busy.set(false);
                });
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
                batch(|| {
                    has_backlog.set(false);
                    markdown.set(Some(raw));
                    frame.set(None);
                    busy.set(false);
                });
                return;
            };

            let mut st = eff_inner.borrow_mut();
            let prev_cfg = st.config;
            st.config = Some(cfg);

            if !st.initialized {
                st.initialized = true;
                st.raw = raw.clone();
                st.rate = cfg.speed.clamp(20.0, 600.0) as f64;
                st.shown_bytes = raw.len();
                st.needs_initial_settle = !raw.is_empty();
                st.settled_before = if raw.is_empty() { 0 } else { usize::MAX };
                st.front_chars = 0.0;
                st.was_active = cfg.active;
                st.ended_at_ms = None;
                drop(st);
                batch(|| {
                    has_backlog.set(false);
                    markdown.set(Some(raw));
                    busy.set(cfg.active);
                });
                eff_unsub();
                return;
            }

            let is_append = raw.len() >= st.raw.len() && raw.starts_with(st.raw.as_str());
            if !is_append {
                st.raw = raw.clone();
                st.shown_bytes = raw.len();
                st.needs_initial_settle = !raw.is_empty();
                st.settled_before = if raw.is_empty() { 0 } else { usize::MAX };
                st.front_chars = 0.0;
                st.births.clear();
                st.carry = 0.0;
                st.awaiting_render_frames = 0;
                st.ended_at_ms = None;
                st.was_active = cfg.active;
                st.last_frame_ms = None;
                drop(st);
                batch(|| {
                    has_backlog.set(false);
                    markdown.set(Some(raw));
                    busy.set(cfg.active);
                    frame.set(None);
                });
                eff_unsub();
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

            let backlog_now = st.shown_bytes < st.raw.len();
            let needs_finish_flush = !cfg.active && st.was_active;
            let needs_tick = backlog_now
                || needs_finish_flush
                || st.parse_pending
                || st.awaiting_render_frames > 0
                || !st.births.is_empty()
                || frame.get_untracked().is_some();
            drop(st);

            if has_backlog.get_untracked() != backlog_now {
                has_backlog.set(backlog_now);
            }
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
            has_backlog,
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
                // front_chars immediately so SoftEdge stays visible mid-stream.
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
        | Inline::CodeMarked { content }
        | Inline::SearchMatch { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content }
        | Inline::Link { content, .. }
        | Inline::Source { content, .. }
        | Inline::Mark { content, .. } => inlines_char_count(content),
        Inline::Break | Inline::Image(_) | Inline::FootnoteReference { .. } | Inline::Custom(_) => {
            1
        }
    }
}

pub(super) fn render_stream_text(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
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
        return render_timed_fade(ctrl, frame, base_offset, s, 150.0, fg);
    }
    match frame.config.effect {
        StreamEffect::SoftEdge => render_soft_edge(frame, base_offset, settled_before, s, fg),
        StreamEffect::BlurIn => render_timed_fade(
            ctrl,
            frame,
            base_offset,
            s,
            frame.config.blur_duration_ms.max(1.0) as f64,
            fg,
        ),
    }
}

// Inline <View> attachments with CoreImage blur break CoreText CJK punctuation
// kerning and subpixel font smoothing on macOS, causing visible jumps when the
// attachment unmounts; draw via native text_color runs so layout stays fixed.
fn render_timed_fade(
    ctrl: &StreamController,
    frame: RevealFrame,
    base_offset: usize,
    s: &str,
    dur: f64,
    fg: AdaptiveColor,
) -> AnyElement {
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
        children.push(
            text(piece.to_owned())
                .text_color(fg.opacity(ease_out(p) as f32))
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

fn render_soft_edge(
    frame: RevealFrame,
    base_offset: usize,
    settled_before: usize,
    s: &str,
    fg: AdaptiveColor,
) -> AnyElement {
    let edge = frame.config.edge.max(1.0) as f64;
    let mut children: Vec<AnyElement> = Vec::new();
    let mut settled_end_byte = 0usize;
    let mut in_settled = true;

    for (i, (byte_idx, ch)) in s.char_indices().enumerate() {
        let pos = base_offset + i;
        let dist = (frame.front_chars - pos as f64).max(0.0);
        if pos < settled_before || dist >= edge {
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
        } else {
            let opacity = (dist / edge).clamp(0.0, 1.0) as f32;
            children.push(
                text(ch.to_string())
                    .text_color(fg.opacity(opacity))
                    .into_element(),
            );
        }
    }

    if in_settled {
        return text(s.to_owned()).into_element();
    }
    text("").children(children).into_element()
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
        let Some((end, count)) = next_unit_end(s, idx, unit) else {
            break;
        };
        out.push((idx, end, count, char_pos));
        idx = end;
        char_pos += count;
    }
    out
}

pub(crate) fn next_unit_end(s: &str, start: usize, unit: StreamUnit) -> Option<(usize, usize)> {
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

fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_units_treat_cjk_as_single_char_with_closing_punctuation() {
        let s = "你好，世界！hello world";
        let mut idx = 0;
        let mut pieces = Vec::new();
        while idx < s.len() {
            let (end, _) = next_unit_end(s, idx, StreamUnit::Word).unwrap();
            pieces.push(&s[idx..end]);
            idx = end;
        }
        assert_eq!(pieces, vec!["你", "好，", "世", "界！", "hello ", "world"]);
    }

    #[test]
    fn ease_out_endpoints_and_monotonic() {
        assert!((ease_out(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out(0.5) > 0.7);
        assert!(ease_out(0.25) < ease_out(0.75));
    }
}
