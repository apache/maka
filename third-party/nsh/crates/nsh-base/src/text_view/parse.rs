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

//! One component-owned parser worker. Source effects replace the latest work;
//! an already-started blocking parse is allowed to finish before the next starts.
use std::{cell::Cell, time::Duration};

use nsh_core::{
    element::{Owner, Stored, stored},
    prelude::*,
    time::Instant,
};

use super::{
    Block, Document, Inline, MarkdownExtension, MarkdownOptions, MarkdownPlugins, Parser,
    markdown::{Incremental, Projection, ProjectionKind},
    view::{TextViewEvent, TextViewProps},
};

const SYNC_MARKDOWN_BYTES: usize = 8 * 1024;
const SYNC_BUDGET: Duration = Duration::from_millis(3);
const FRAME_WINDOW: Duration = Duration::from_millis(16);

nsh_core::pooled_thread_local! {
    static SYNC_WINDOW: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
}

#[derive(Clone, Debug, PartialEq)]
enum Input {
    Markdown(SharedString),
    Html(SharedString),
    Document(Document),
}
#[derive(Clone, Debug, PartialEq)]
struct Request {
    input: Input,
    source_id: Option<SharedString>,
    options: MarkdownOptions,
    extensions: Vec<MarkdownExtension>,
    plugins: MarkdownPlugins,
}
impl Request {
    fn admits(&self, parsed: &Self) -> bool {
        self.source_id == parsed.source_id
            && self.options == parsed.options
            && self.extensions == parsed.extensions
            && self.plugins == parsed.plugins
            && match (&self.input, &parsed.input) {
                (Input::Markdown(current), Input::Markdown(old)) => {
                    current.starts_with(old.as_ref())
                }
                _ => self.input == parsed.input,
            }
    }
    fn continues_source(&self, previous: &Self) -> bool {
        let same_non_streaming_options = MarkdownOptions {
            streaming: false,
            ..self.options
        } == MarkdownOptions {
            streaming: false,
            ..previous.options
        };
        let same_or_mapped_extensions =
            self.source_id.is_some() || self.extensions == previous.extensions;
        self.source_id == previous.source_id
            && same_non_streaming_options
            && same_or_mapped_extensions
            && self.plugins == previous.plugins
            && match (&self.input, &previous.input) {
                (Input::Markdown(current), Input::Markdown(old)) => {
                    current.starts_with(old.as_ref())
                }
                _ => self.input == previous.input,
            }
    }
    fn parser(&self) -> Parser {
        // Configure plugins (which may create non-Send ParseOptions callbacks)
        // entirely on the CPU worker; only owned source/configuration crosses.
        Parser::new()
            .options(self.options)
            .extensions(self.extensions.clone())
            .plugins(&self.plugins)
    }
    fn parse(&self, reader: Option<&mut Incremental>) -> Projection {
        let parser = self.parser();
        match &self.input {
            Input::Markdown(source) if self.source_id.is_some() => match reader {
                Some(reader) => reader.project(&parser, source),
                None => parser.markdown_projection(source),
            },
            Input::Markdown(source) => Projection {
                document: parser.markdown(source),
                raw_len: source.len() as u64,
                ..Projection::default()
            },
            Input::Html(source) => Projection {
                document: parser.html(source),
                ..Projection::default()
            },
            Input::Document(document) => Projection {
                document: document.clone(),
                ..Projection::default()
            },
        }
    }
    fn try_initial_markdown(&self) -> Option<Projection> {
        if !self.plugins.is_empty()
            || !matches!(&self.input, Input::Markdown(text) if text.len() <= SYNC_MARKDOWN_BYTES)
        {
            return None;
        }
        SYNC_WINDOW.with(|window| {
            let now = Instant::now();
            let (start, spent) = window
                .get()
                .filter(|(start, _)| now.saturating_duration_since(*start) < FRAME_WINDOW)
                .unwrap_or((now, Duration::ZERO));
            if spent >= SYNC_BUDGET {
                return None;
            }
            let projection = self.parse(None);
            window.set(Some((start, spent + now.elapsed())));
            Some(projection)
        })
    }
    fn literal(&self) -> Projection {
        match &self.input {
            Input::Markdown(source) | Input::Html(source) => {
                let raw_len = source.len() as u64;
                Projection {
                    document: Document::new(vec![Block::paragraph(vec![Inline::Source {
                        content: vec![Inline::text(source.to_string())],
                        segments: super::markdown::source::literal(0, source),
                    }])]),
                    kind: ProjectionKind::Unparsed,
                    raw_len,
                    rows: vec![if raw_len == 0 {
                        Vec::new()
                    } else {
                        std::iter::once(0..raw_len).collect()
                    }]
                    .into(),
                }
            }
            Input::Document(document) => Projection {
                document: document.clone(),
                ..Projection::default()
            },
        }
    }
}
#[derive(Default)]
struct Work {
    latest: Option<Request>,
    pending: bool,
    running: bool,
    reader: Incremental,
    sync_revision: u64,
}

#[derive(Clone, Copy)]
pub(super) struct DocumentState {
    pub document: Signal<Projection>,
    pub pending: Signal<bool>,
    source: Signal<Option<Request>>,
}
impl DocumentState {
    /// The native subtree's lifetime changes only for a source/configuration
    /// replacement. Appends retain controls and their owners.
    pub(super) fn track_source(&self) {
        self.source.with(|_| ());
    }
    pub(super) fn origin(&self) -> SourceOrigin {
        SourceOrigin {
            source: self.source,
            request: self.source.get_untracked(),
        }
    }
}

/// The same source boundary that owns the native subtree and gates parser
/// results. A link only retains this capability; it owns no parallel state.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SourceOrigin {
    source: Signal<Option<Request>>,
    request: Option<Request>,
}
impl SourceOrigin {
    pub(super) fn is_current(&self) -> bool {
        self.source.get_untracked() == self.request
    }
}

pub(super) fn document(
    props: TextViewProps,
    markdown_source: Signal<Option<SharedString>>,
    stream_backlog: Signal<bool>,
    plugins: MarkdownPlugins,
    scope: Scope<TextViewEvent>,
) -> DocumentState {
    let owner = Owner::current();
    let document = signal(Projection::default());
    let pending = signal(false);
    let source = signal(None::<Request>);
    let failure = signal(None::<SharedString>);
    effect(move || scope.emit(TextViewEvent::ParseError(failure.get())));
    let shown = stored(None::<Request>);
    let work = stored(Work::default());
    let incremental = stored(super::markdown::Incremental::default());
    effect(move || {
        let mut options = props.options.get();
        if stream_backlog.get() {
            options.streaming = true;
        }
        let request = Request {
            input: if let Some(source) = markdown_source.get() {
                Input::Markdown(source)
            } else if let Some(source) = props.html.get() {
                Input::Html(source)
            } else {
                Input::Document(props.document.get().unwrap_or_default())
            },
            source_id: props.source_id.get(),
            options,
            extensions: props.extensions.get(),
            plugins: plugins.clone(),
        };
        let unmapped = request.source_id.is_none() && request.plugins.is_empty();
        let Some(replacement) = work.with(|work| {
            if work.latest.as_ref() == Some(&request) {
                return None;
            }
            let replacement = work.latest.as_ref().is_none_or(|old| {
                !(request.continues_source(old)
                    || (unmapped
                        && old.source_id.is_none()
                        && request.options == old.options
                        && request.extensions == old.extensions
                        && matches!(
                            (&request.input, &old.input),
                            (Input::Markdown(_), Input::Markdown(_))
                        )))
            });
            work.latest = Some(request.clone());
            Some(replacement)
        }) else {
            return;
        };
        let projection = incremental.with(|reader| match &request.input {
            Input::Markdown(text) if unmapped => Some(Projection {
                document: reader.parse(&request.parser(), text).document(),
                raw_len: text.len() as u64,
                ..Projection::default()
            }),
            input => {
                reader.clear();
                if unmapped || matches!(input, Input::Document(_)) {
                    Some(request.parse(None))
                } else if replacement {
                    request.try_initial_markdown()
                } else {
                    None
                }
            }
        });
        if let Some(projection) = projection {
            work.with(|work| {
                work.pending = false;
                if replacement {
                    work.sync_revision += 1;
                    work.reader.clear();
                }
            });
            document.set(projection);
            pending.set(false);
            shown.replace(Some(request.clone()));
            if replacement {
                source.set(Some(request));
            }
            failure.set(None);
            return;
        }
        let start = work.with(|work| {
            work.pending = true;
            !std::mem::replace(&mut work.running, true)
        });
        if replacement
            && shown.with(|old| {
                old.as_ref()
                    .is_none_or(|old| !request.continues_source(old))
            })
        {
            document.set(Projection {
                kind: ProjectionKind::Unparsed,
                ..Projection::default()
            });
            shown.replace(None);
        }
        pending.set(true);
        if replacement {
            source.set(Some(request.clone()));
        }
        failure.set(None);
        if start {
            owner.run(move || {
                spawn(worker(owner, work, shown, document, pending, failure));
            });
        }
    });
    DocumentState {
        document,
        pending,
        source,
    }
}
async fn worker(
    owner: Owner,
    work: Stored<Work>,
    shown: Stored<Option<Request>>,
    document: Signal<Projection>,
    pending: Signal<bool>,
    failure: Signal<Option<SharedString>>,
) {
    let mut reader = work.with(|work| std::mem::take(&mut work.reader));
    loop {
        let request = work.with(|work| {
            if !work.pending {
                None
            } else {
                work.pending = false;
                work.latest
                    .clone()
                    .map(|request| (request, work.sync_revision))
            }
        });
        let Some((request, sync_revision)) = request else {
            work.with(|work| {
                work.running = false;
                work.reader = reader;
            });
            pending.set(false);
            return;
        };
        let append = shown.with(|old| old.as_ref().is_some_and(|old| request.admits(old)));
        if !append {
            reader.clear();
        }
        let captured = request.clone();
        let parse = move || {
            let parsed = captured.parse(append.then_some(&mut reader));
            (parsed, reader)
        };
        #[cfg(not(target_arch = "wasm32"))]
        let result = blocking(parse).await;
        #[cfg(target_arch = "wasm32")]
        let result = {
            next_frame().await;
            Ok::<_, String>(parse())
        };
        let parsed = match result {
            Ok((parsed, next)) => {
                reader = next;
                Ok(parsed)
            }
            Err(error) => {
                reader = Incremental::default();
                Err(error)
            }
        };
        if !owner.is_live() {
            return;
        }
        if work.with(|work| work.sync_revision != sync_revision) {
            reader.clear();
            continue;
        }
        match parsed {
            Ok(parsed)
                if work.with(|work| {
                    work.latest
                        .as_ref()
                        .is_some_and(|current| current.admits(&request))
                }) =>
            {
                document.set(parsed);
                shown.replace(Some(request));
                failure.set(None);
            }
            Err(reason) => {
                log::error!("TextView parser worker: {reason}");
                if work.with(|work| work.latest.as_ref() == Some(&request)) {
                    document.set(request.literal());
                    shown.replace(None);
                    failure.set(Some(reason.to_string().into()));
                }
            }
            _ => {}
        }
    }
}
