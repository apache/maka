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
use maka_agent_facts::{
    cells::CellEvent,
    durable::*,
    external_effects::ExternalEffectEvent,
    model::prompt_source::source::{self as pull, ChargedBuffer, SourceBudget},
    read::{
        IncrementalSourceStream, PageSource, ReadError, ReadPage, ReadRequest, compact_event_digest,
    },
};
use maka_agent_state::session_history::{
    HistoryCut, HistoryItem, SessionHistory,
    tool_result_source::{LiveReadLease, ToolResultReader, ToolResultSource},
};
use std::{collections::VecDeque, io, sync::Mutex};

pub(super) struct Budget(pub(super) Arc<tokio::sync::Semaphore>);
impl SourceBudget for Budget {
    fn allocate(&self, minimum: usize) -> pull::Allocate<'_> {
        Box::pin(async move {
            let count = u32::try_from(minimum).map_err(io::Error::other)?;
            let permit = self
                .0
                .clone()
                .try_acquire_many_owned(count)
                .map_err(|_| io::Error::other("history source work budget exhausted"))?;
            Ok(ChargedBuffer::new(vec![0; minimum], permit))
        })
    }
}

#[derive(Default)]
pub struct ArchiveStreams(Mutex<VecDeque<(ArchiveStreamKey, CachedArchiveStream)>>);

#[derive(PartialEq, Eq)]
struct ArchiveStreamKey {
    session: String,
    event: FactId,
    reference: ContentRef,
    tool: String,
}

struct CachedArchiveStream {
    lease: LiveReadLease,
    stream: IncrementalSourceStream,
}

impl ArchiveStreams {
    fn take(&self, key: &ArchiveStreamKey, target: usize) -> Option<CachedArchiveStream> {
        let mut entries = self.0.lock().unwrap();
        let index = entries.iter().position(|(candidate, _)| candidate == key)?;
        let (_, entry) = entries.remove(index).unwrap();
        (entry.stream.position().utf16 <= target).then_some(entry)
    }

    fn put(&self, key: ArchiveStreamKey, entry: CachedArchiveStream) {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|(candidate, _)| candidate != &key);
        entries.push_back((key, entry));
        if entries.len() > 8 {
            entries.pop_front();
        }
    }
}

fn budget() -> Arc<dyn SourceBudget> {
    Arc::new(Budget(Arc::new(tokio::sync::Semaphore::new(
        2 * 1024 * 1024,
    ))))
}

pub(super) async fn read(
    streams: &ArchiveStreams,
    history: &SessionHistory,
    cut: &HistoryCut,
    item: &HistoryItem,
    tool_name: &str,
    request: &ReadRequest,
    stop: &CancellationToken,
) -> Result<ReadPage, ToolError> {
    let run = item.recorded.run;
    let reference = match &item.recorded.fact {
        Fact::ToolResultAccepted { result, .. } => result,
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned { output, .. },
        } => output,
        Fact::LocalToolReturned { result, .. }
        | Fact::HostToolResultRecorded { result, .. }
        | Fact::Cell {
            event:
                CellEvent::ChildResultRecorded { result, .. }
                | CellEvent::LocalChildReturned { result, .. },
        } => result,
        _ => {
            return Err(failed(
                "Archive locator does not identify an original tool result",
            ));
        }
    };
    let page = async {
        if !request.is_compact() {
            let budget = budget();
            let reader = ToolResultReader::live(history, cut, run, stop);
            return display(&reader, &item.recorded.fact, reference, tool_name, &budget)
                .await?
                .page(request, read_page_budget(), budget, stop)
                .await;
        }

        let event = item.recorded.id;
        let digest = compact_event_digest(&event.to_string());
        let (target, expected) = request
            .continuation()
            .ok_or(ReadError::InvalidContinuation)
            .map_err(io::Error::other)?;
        if digest != expected {
            return Err(io::Error::other(ReadError::ContentChanged));
        }
        let key = ArchiveStreamKey {
            session: cut.session.clone(),
            event,
            reference: reference.clone(),
            tool: tool_name.to_owned(),
        };
        let (mut lease, stream) = match streams.take(&key, target) {
            Some(entry) => (entry.lease, Some(entry.stream)),
            None => (LiveReadLease::default(), None),
        };
        let guard = lease.bind(history, cut, stop);
        let mut stream = match stream {
            Some(stream) => stream,
            None => {
                let budget = budget();
                let reader = guard.reader(run);
                display(&reader, &item.recorded.fact, reference, tool_name, &budget)
                    .await?
                    .into_stream(budget)
            }
        };
        let page = stream
            .next_page(request, &digest, read_page_budget(), stop)
            .await?;
        drop(guard);
        if page.next.is_some() && !stop.is_cancelled() {
            streams.put(key, CachedArchiveStream { lease, stream });
        }
        Ok(page)
    }
    .await;
    cancelled(stop)?;
    page.map_err(failed)
}

async fn display(
    reader: &ToolResultReader,
    fact: &Fact,
    reference: &ContentRef,
    tool_name: &str,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<PageSource> {
    let selected = reader.result(fact, reference, budget.clone()).await?;
    match selected {
        ToolResultSource::Returned(_) | ToolResultSource::External { .. } => {
            let projection = selected
                .fields(budget.clone())
                .await?
                .expect("returned result")
                .projection(budget.clone())
                .await?
                .ok_or_else(|| io::Error::other("Original archived tool projection is missing"))?
                .into_json(budget.clone())
                .await?;
            PageSource::projection(projection, tool_name, budget).await
        }
        ToolResultSource::OperationReply { reply: source, .. }
        | ToolResultSource::Direct(source)
        | ToolResultSource::Provider(source) => PageSource::json(source, tool_name, budget).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        archive::{encode_projection, projection_source},
        model::prompt_source::source::generated,
        tool_output::DurableToolProjection,
    };
    use serde_json::{Value, json};

    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[derive(Default)]
    struct ReadCounts {
        bytes: AtomicUsize,
        chunks: AtomicUsize,
    }

    struct CountedSource(pull::SourceBytes, Arc<ReadCounts>);

    impl pull::ByteSource for CountedSource {
        fn len(&self) -> Option<u64> {
            self.0.len()
        }

        fn slice(&self, range: std::ops::Range<u64>) -> io::Result<Arc<dyn pull::ByteSource>> {
            Ok(Arc::new(Self(self.0.slice(range)?, self.1.clone())))
        }

        fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn pull::ByteCursor> {
            Box::new(CountedCursor(self.0.open(budget), self.1.clone()))
        }
    }

    struct CountedCursor(Box<dyn pull::ByteCursor>, Arc<ReadCounts>);

    impl pull::ByteCursor for CountedCursor {
        fn read_chunk(&mut self, buffer: ChargedBuffer) -> pull::ReadSource<'_> {
            Box::pin(async move {
                let read = self.0.read_chunk(buffer).await?;
                self.1.bytes.fetch_add(read.bytes_read, Relaxed);
                self.1.chunks.fetch_add(1, Relaxed);
                Ok(read)
            })
        }
    }

    #[tokio::test]
    async fn compact_archive_stream_reads_each_byte_once_and_cold_seek_stops_at_page() {
        use maka_agent_facts::{
            archive::{CompactArchiveBody, prepare_compact_archive},
            read::{DEFAULT_COMPACT_BODY_BYTES, compact_wire_byte_cost},
        };

        let line = format!("{}🦀{}\"\0\n", "a".repeat(861), "b".repeat(5513));
        assert_eq!(
            line.bytes().map(compact_wire_byte_cost).sum::<usize>(),
            DEFAULT_COMPACT_BODY_BYTES
        );
        let payload = line.repeat(170);
        assert!(payload.len() >= 1024 * 1024);
        assert!(!payload.is_char_boundary(32 * 1024));
        let event = FactId::new();
        let render = prepare_compact_archive(
            &event.to_string(),
            "probe",
            CompactArchiveBody::Text(&payload),
            read_page_budget(),
            false,
            None,
        )
        .unwrap();
        let mut value: Value =
            serde_json::from_str(&render(DEFAULT_COMPACT_BODY_BYTES).unwrap()).unwrap();
        let first: ReadPage = serde_json::from_value(value["page"].take()).unwrap();
        assert_eq!(first.content, line);
        assert!(!first.partial_line);

        let counter = Arc::new(ReadCounts::default());
        let source = CountedSource(
            generated::text(payload.clone()).into_bytes(),
            counter.clone(),
        );
        let mut stream = IncrementalSourceStream::new(
            vec![pull::SourceBytes::Source(Arc::new(source))],
            None,
            budget(),
        );
        let digest = compact_event_digest(&event.to_string());
        let stop = CancellationToken::new();
        let mut next = first.next;
        let mut reconstructed = first.content;
        let mut cold_bytes = 0;
        for index in 1..170 {
            let request = next.unwrap().resolve().unwrap();
            let page = stream
                .next_page(&request, &digest, read_page_budget(), &stop)
                .await
                .unwrap();
            assert_eq!(page.offset, index);
            assert!(!page.partial_line);
            reconstructed.push_str(&page.content);
            next = page.next;
            assert_eq!(page.total_lines, (index == 169).then_some(171));
            match index {
                1 => {
                    cold_bytes = counter.bytes.load(Relaxed);
                    assert!(cold_bytes <= 96 * 1024);
                }
                2 | 3 => assert_eq!(counter.bytes.load(Relaxed), cold_bytes),
                _ => {}
            }
        }
        assert!(next.is_none());
        assert_eq!(reconstructed, payload);
        assert!(counter.bytes.load(Relaxed) <= payload.len() * 12 / 10);
    }

    #[tokio::test]
    async fn ordered_numeric_archive_stays_within_files_budget() {
        let projection = DurableToolProjection::Json {
            value: Value::Object(
                (0..105_000)
                    .map(|key| (key.to_string(), json!(0)))
                    .collect(),
            ),
        };
        let expected = encode_projection(&projection).unwrap();
        let members = (0..105_000)
            .map(|key| format!(r#""{key}":0"#))
            .collect::<Vec<_>>()
            .join(",");
        let counter = Arc::new(ReadCounts::default());
        let input = generated::text(format!(r#"{{"kind":"json","value":{{{members}}}}}"#));
        let counted = CountedSource(input.into_bytes(), counter.clone());
        let source = projection_source(pull::JsonSource::new(pull::SourceBytes::Source(Arc::new(
            counted,
        ))));
        let capacity = 2 * 1024 * 1024;
        let permits = Arc::new(tokio::sync::Semaphore::new(capacity));
        let budget = Arc::new(Budget(permits.clone()));
        let mut cursor = source.open(budget.clone());
        let mut buffer = budget.allocate(32 * 1024).await.unwrap();
        let mut position = 0;
        loop {
            let chunk = cursor.read_chunk(buffer).await.unwrap();
            let end = position + chunk.bytes_read;
            assert_eq!(
                &chunk.buffer.as_ref()[..chunk.bytes_read],
                &expected[position..end]
            );
            assert!(capacity - permits.available_permits() <= 128 * 1024);
            position = end;
            buffer = chunk.buffer;
            if chunk.eof {
                break;
            }
        }
        assert_eq!(position, expected.len());
        assert!(counter.chunks.load(Relaxed) < 512);
    }
}
