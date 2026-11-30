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

//! Request-owned replay directory and pull cursors.
use super::{
    WireEncoding, WireOptions, anthropic, chat_source, responses,
    source::{FragmentCursor, SourceItem},
};
use crate::{DirectoryLease, ModelError, ModelPreparationResources, WorkLease};
use bytes::Bytes;
use maka_agent_facts::model::prompt_source::{
    self as wire,
    source::{MessageSource, SourceBudget},
};
use sha2::{Digest, Sha256};
use std::{future::Future, pin::Pin, sync::Arc};

mod chat_prefix;
pub use chat_prefix::ChatWirePrefix;
mod summary;
pub use summary::SummaryWireBound;

pub type WireWrite<'a> = Pin<Box<dyn Future<Output = Result<(), ModelError>> + Send + 'a>>;

/// Receives provider items directly into the request-owned backing arena.
pub trait WireSink: Send {
    /// Extra progress retained by this sink while the codec continues producing.
    fn extra_work_bytes(&self) -> usize {
        0
    }

    fn chunk(&mut self, chunk: wire::WireChunk, budget: Arc<dyn SourceBudget>) -> WireWrite<'_>;
    fn message_end(
        &mut self,
        message_index: usize,
        role: wire::source::MessageRole,
        prefix: [u8; 32],
    ) -> WireWrite<'_>;
}
pub struct EncodedWire {
    pub identity: String,
    pub citations: Option<Arc<dyn wire::NativeCitationDocuments>>,
}
struct CitationDirectory {
    documents: Vec<wire::NativeCitationDocument>,
    _lease: maka_capabilities::model_preparation::DetachedDirectoryLease,
}
impl wire::NativeCitationDocuments for CitationDirectory {
    fn len(&self) -> usize {
        self.documents.len()
    }
    fn document(&self, index: usize) -> Option<wire::NativeCitationDocument> {
        self.documents.get(index).copied()
    }
}
fn citation_allocation(count: usize) -> Result<usize, ModelError> {
    if count == 0 {
        return Ok(0);
    }
    let mut bytes = array_bytes::<wire::NativeCitationDocument>(count)?;
    add(
        &mut bytes,
        arc_bytes(
            std::mem::size_of::<CitationDirectory>(),
            std::mem::align_of::<CitationDirectory>(),
        )?,
    )?;
    Ok(bytes)
}

fn finish_citations(
    documents: Vec<wire::NativeCitationDocument>,
    mut lease: DirectoryLease,
    resources: &ModelPreparationResources,
) -> Result<Option<Arc<dyn wire::NativeCitationDocuments>>, ModelError> {
    if documents.is_empty() {
        return Ok(None);
    }
    let bytes = citation_allocation(documents.capacity())?;
    if bytes > lease.capacity() {
        return Err(ModelError::Adapter(
            "citation directory exceeds its prepaid envelope".into(),
        ));
    }
    lease.shrink_to(bytes);
    Ok(Some(Arc::new(CitationDirectory {
        documents,
        _lease: lease.detach(resources).map_err(error)?,
    })))
}

pub struct FrozenWire {
    pub source: Arc<dyn wire::WireSource>,
    pub identity: String,
}
struct Entry {
    message_index: usize,
    item: SourceItem,
}
struct Directory {
    entries: Vec<Entry>,
    starts: Vec<usize>,
    prefixes: Vec<[u8; 32]>,
    citations: Option<Arc<dyn wire::NativeCitationDocuments>>,
    source_identities: Arc<Identities>,
    resources: ModelPreparationResources,
    _lease: DirectoryLease,
}
fn error(error: std::io::Error) -> ModelError {
    ModelError::Adapter(error.to_string())
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Shape {
    items: usize,
    retained: usize,
    documents: usize,
    source_ids: usize,
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    items: usize,
    retained: usize,
    documents: usize,
    systems: Shape,
    system_messages: usize,
    last: Shape,
    last_role: Option<maka_agent_facts::model::prompt_source::source::MessageRole>,
    source_ids: usize,
}
fn add(total: &mut usize, bytes: usize) -> Result<(), ModelError> {
    *total = total
        .checked_add(bytes)
        .ok_or_else(|| ModelError::Adapter("wire directory allocation size overflow".into()))?;
    Ok(())
}
fn array_bytes<T>(count: usize) -> Result<usize, ModelError> {
    count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or_else(|| ModelError::Adapter("wire directory allocation size overflow".into()))
}
fn arc_bytes(size: usize, alignment: usize) -> Result<usize, ModelError> {
    let value = std::alloc::Layout::from_size_align(size, alignment)
        .map_err(|error| ModelError::Adapter(error.to_string()))?;
    let (layout, _) = std::alloc::Layout::new::<[usize; 2]>()
        .extend(value)
        .map_err(|error| ModelError::Adapter(error.to_string()))?;
    Ok(layout.pad_to_align().size())
}
impl Counts {
    fn item(&mut self, item: &SourceItem) -> Result<(), ModelError> {
        add(&mut self.items, 1)?;
        add(&mut self.retained, item.owned_bytes)?;
        add(
            &mut self.retained,
            arc_bytes(
                array_bytes::<super::source::SourceFragment>(item.fragments.len())?,
                std::mem::align_of::<super::source::SourceFragment>(),
            )?,
        )?;
        for fragment in item.fragments.iter() {
            match fragment {
                super::source::SourceFragment::OwnedLiteral { capacity, .. } => {
                    add(&mut self.retained, *capacity)?
                }
                super::source::SourceFragment::OwnedRaw { metadata_bytes, .. }
                | super::source::SourceFragment::OwnedJsonString { metadata_bytes, .. } => {
                    add(&mut self.retained, *metadata_bytes)?
                }
                _ => {}
            }
        }
        if let Some(wire::WireItemMetadata::Anthropic(metadata)) = &item.metadata {
            if metadata.document.is_some() {
                add(&mut self.documents, 1)?;
            }
            if metadata.source_id.is_some() {
                add(&mut self.source_ids, 1)?;
            }
            add(
                &mut self.retained,
                arc_bytes(
                    std::mem::size_of_val(metadata.as_ref()),
                    std::mem::align_of_val(metadata.as_ref()),
                )?,
            )?;
            add(&mut self.retained, metadata.local_allocation_bytes())?;
        }
        Ok(())
    }
    fn allocation(&self, messages: usize) -> Result<usize, ModelError> {
        let slots = messages
            .checked_add(1)
            .ok_or_else(|| ModelError::Adapter("wire message count overflow".into()))?;
        let mut bytes = self.retained;
        add(&mut bytes, array_bytes::<Entry>(self.items)?)?;
        add(&mut bytes, array_bytes::<usize>(slots)?)?;
        add(&mut bytes, array_bytes::<[u8; 32]>(slots)?)?;
        add(&mut bytes, citation_allocation(self.documents)?)?;
        add(&mut bytes, identities_allocation(self.source_ids)?)?;
        add(
            &mut bytes,
            arc_bytes(
                std::mem::size_of::<Directory>(),
                std::mem::align_of::<Directory>(),
            )?,
        )?;
        add(
            &mut bytes,
            arc_bytes(
                std::mem::size_of::<SharedDirectory>(),
                std::mem::align_of::<SharedDirectory>(),
            )?,
        )?;
        Ok(bytes)
    }
}
struct Builder {
    source_ids: Vec<[u8; 32]>,
    documents: Vec<wire::NativeCitationDocument>,
    entries: Vec<Entry>,
    starts: Vec<usize>,
    prefixes: Vec<[u8; 32]>,
    hash: Sha256,
    counts: Counts,
    expected: Counts,
}
struct BackedBuilder<'a> {
    documents: Vec<wire::NativeCitationDocument>,
    output: &'a mut dyn WireSink,
    hash: Sha256,
    counts: Counts,
    expected: Counts,
}
enum Sink<'a> {
    Count(Counts),
    Build(Builder),
    Backed(BackedBuilder<'a>),
}
impl Sink<'_> {
    fn shape(&self) -> Shape {
        let count = match self {
            Self::Count(count) => count,
            Self::Build(build) => &build.counts,
            Self::Backed(build) => &build.counts,
        };
        Shape {
            items: count.items,
            retained: count.retained,
            documents: count.documents,
            source_ids: count.source_ids,
        }
    }
    fn begin(&mut self) {
        match self {
            Self::Count(_) => {}
            Self::Build(build) => {
                build.starts.push(build.entries.len());
                build.hash.update([MESSAGE_BEGIN]);
            }
            Self::Backed(build) => build.hash.update([MESSAGE_BEGIN]),
        }
    }
    async fn item(
        &mut self,
        message_index: usize,
        item: SourceItem,
        budget: Arc<dyn SourceBudget>,
    ) -> Result<(), ModelError> {
        match self {
            Self::Count(count) => count.item(&item),
            Self::Backed(build) => {
                build.counts.item(&item)?;
                check_count(&build.counts, &build.expected)?;
                build.hash.update([ITEM_BEGIN]);
                if let Some(document) = item.citation {
                    build.documents.push(document);
                }
                let metadata = item.metadata.clone();
                let mut pump = ItemPump::new(item);
                let mut pending = pump.read(budget.clone()).await?;
                let mut first = true;
                loop {
                    let next = pump.read(budget.clone()).await?;
                    let item_end = next.is_none();
                    let bytes = pending.take().unwrap_or_default();
                    build.hash.update(&bytes);
                    build
                        .output
                        .chunk(
                            wire::WireChunk {
                                bytes,
                                item_start: first,
                                item_end,
                                message_index,
                                metadata: if first { metadata.clone() } else { None },
                            },
                            budget.clone(),
                        )
                        .await?;
                    if item_end {
                        break;
                    }
                    pending = next;
                    first = false;
                }
                build.hash.update([ITEM_END]);
                Ok(())
            }
            Self::Build(build) => {
                build.counts.item(&item)?;
                check_count(&build.counts, &build.expected)?;
                build.hash.update([ITEM_BEGIN]);
                let mut pump = ItemPump::new(item.clone());
                while let Some(bytes) = pump.read(budget.clone()).await? {
                    build.hash.update(&bytes);
                }
                build.hash.update([ITEM_END]);
                if let Some(wire::WireItemMetadata::Anthropic(metadata)) = &item.metadata
                    && let Some(source_id) = &metadata.source_id
                {
                    build.source_ids.push(source_id.identity);
                }
                if let Some(document) = item.citation {
                    build.documents.push(document);
                }
                build.entries.push(Entry {
                    message_index,
                    item,
                });
                Ok(())
            }
        }
    }
    async fn end(
        &mut self,
        message_index: usize,
        role: maka_agent_facts::model::prompt_source::source::MessageRole,
        before: Shape,
    ) -> Result<(), ModelError> {
        let after = self.shape();
        let current = Shape {
            items: after.items - before.items,
            retained: after.retained - before.retained,
            documents: after.documents - before.documents,
            source_ids: after.source_ids - before.source_ids,
        };
        let count = match self {
            Self::Count(count) => count,
            Self::Build(build) => {
                build.hash.update([MESSAGE_END]);
                build.prefixes.push(build.hash.clone().finalize().into());
                &mut build.counts
            }
            Self::Backed(build) => {
                build.hash.update([MESSAGE_END]);
                let prefix = build.hash.clone().finalize().into();
                build
                    .output
                    .message_end(message_index, role, prefix)
                    .await?;
                &mut build.counts
            }
        };
        count.last = current;
        count.last_role = Some(role);
        if role == maka_agent_facts::model::prompt_source::source::MessageRole::System {
            add(&mut count.systems.items, current.items)?;
            add(&mut count.systems.retained, current.retained)?;
            add(&mut count.systems.documents, current.documents)?;
            add(&mut count.systems.source_ids, current.source_ids)?;
            add(&mut count.system_messages, 1)?;
        }
        Ok(())
    }
}
fn emit<'a>(
    encoding: &WireEncoding,
    source: &dyn MessageSource,
    budget: Arc<dyn SourceBudget>,
    mut sink: Sink<'a>,
    projection: chat_source::Projection,
) -> impl Future<Output = Result<Sink<'a>, ModelError>> + Send {
    // Keep the codec's large async state out of enclosing request futures.
    Box::pin(async move {
        let mut recipes = source.open(0);
        let mut metadata = source.open_metadata(0);
        let anthropic_compiler = match encoding.options.as_ref() {
            WireOptions::Anthropic(options) => {
                let compiler = anthropic::Compiler::new(options.clone(), encoding.language);
                Some(if matches!(&sink, Sink::Count(_)) {
                    compiler.directory()
                } else {
                    compiler
                })
            }
            _ => None,
        };
        let mut chat_compiler = match encoding.options.as_ref() {
            WireOptions::Chat(options) => Some(match projection {
                chat_source::Projection::Generated => {
                    chat_source::Compiler::new(options, encoding.language)
                }
                chat_source::Projection::Captured => {
                    chat_source::Compiler::captured(options, encoding.language)
                }
            }),
            _ => None,
        };
        let mut next_recipe = recipes.next().await.map_err(error)?;
        for message_index in 0..source.len() {
            tokio::task::coop::consume_budget().await;
            let before = sink.shape();
            sink.begin();
            let recipe = next_recipe
                .take()
                .ok_or_else(|| ModelError::Adapter("truncated message recipe directory".into()))?;
            next_recipe = recipes.next().await.map_err(error)?;
            let last_tool = !matches!(
                &next_recipe,
                Some(maka_agent_facts::model::prompt_source::source::MessageRecipe::Tool { .. })
            );
            let message_metadata = metadata.next().await.map_err(error)?.ok_or_else(|| {
                ModelError::Adapter("truncated message metadata directory".into())
            })?;
            let role = message_metadata.role;
            match encoding.options.as_ref() {
                WireOptions::Chat(_) => {
                    let mut cursor = chat_compiler.as_mut().expect("Chat compiler").open(
                        recipe,
                        last_tool,
                        budget.clone(),
                    );
                    let mut first = true;
                    while let Some(mut item) = cursor.next().await? {
                        if first {
                            item.metadata =
                                Some(wire::WireItemMetadata::Message(message_metadata.clone()));
                            first = false;
                        }
                        sink.item(message_index, item, budget.clone()).await?;
                    }
                    if first {
                        sink.item(
                            message_index,
                            SourceItem {
                                fragments: Arc::from([]),
                                metadata: Some(wire::WireItemMetadata::Message(message_metadata)),
                                citation: None,
                                owned_bytes: 0,
                            },
                            budget.clone(),
                        )
                        .await?;
                    }
                }
                WireOptions::Responses { plaintext, options } => {
                    let mut cursor = responses::open(
                        recipe,
                        encoding.language,
                        *plaintext,
                        options,
                        budget.clone(),
                    );
                    let mut first = true;
                    while let Some(mut item) = cursor.next().await? {
                        if first {
                            item.metadata =
                                Some(wire::WireItemMetadata::Message(message_metadata.clone()));
                            first = false;
                        }
                        sink.item(message_index, item, budget.clone()).await?;
                    }
                    if first {
                        sink.item(
                            message_index,
                            SourceItem {
                                fragments: Arc::from([]),
                                metadata: Some(wire::WireItemMetadata::Message(message_metadata)),
                                citation: None,
                                owned_bytes: 0,
                            },
                            budget.clone(),
                        )
                        .await?;
                    }
                }
                WireOptions::Anthropic(_) => {
                    let mut cursor = anthropic_compiler
                        .as_ref()
                        .expect("Anthropic compiler")
                        .open(recipe, budget.clone())
                        .await?;
                    while let Some(item) = cursor.next().await? {
                        sink.item(message_index, item, budget.clone()).await?;
                    }
                }
            }
            sink.end(message_index, role, before).await?;
        }
        Ok(sink)
    })
}

pub struct WirePlan {
    pub(super) encoding: WireEncoding,
    source: Arc<dyn MessageSource>,
    counts: Counts,
    allocation: usize,
    projection: chat_source::Projection,
}
impl WirePlan {
    pub fn message_count(&self) -> usize {
        self.source.len()
    }
    pub fn item_count(&self) -> usize {
        self.counts.items
    }
    pub fn document_count(&self) -> usize {
        self.counts.documents
    }
    /// Independent response-time citation directory allocation.
    pub fn citation_allocation(&self) -> Result<usize, ModelError> {
        citation_allocation(self.counts.documents)
    }
    pub fn source_identity_count(&self) -> usize {
        self.counts.source_ids
    }
    pub fn initial_prefix(&self) -> [u8; 32] {
        initial_hash(&self.encoding).finalize().into()
    }
    pub async fn encode_to(
        &self,
        output: &mut dyn WireSink,
        resources: ModelPreparationResources,
        citation_lease: DirectoryLease,
    ) -> Result<EncodedWire, ModelError> {
        let work = resources
            .acquire_work_with_extra(output.extra_work_bytes())
            .await
            .map_err(error)?;
        if citation_lease.capacity() < self.citation_allocation()? {
            return Err(ModelError::Adapter(
                "citation directory exceeds its prepaid envelope".into(),
            ));
        }
        let sink = Sink::Backed(BackedBuilder {
            documents: Vec::with_capacity(self.counts.documents),
            output,
            hash: initial_hash(&self.encoding),
            counts: Counts::default(),
            expected: self.counts,
        });
        let Sink::Backed(build) = emit(
            &self.encoding,
            self.source.as_ref(),
            work.budget(),
            sink,
            self.projection,
        )
        .await?
        else {
            unreachable!("backed encoding pass")
        };
        if build.counts != self.counts || build.documents.len() != self.counts.documents {
            return Err(changed_plan());
        }
        Ok(EncodedWire {
            identity: hex_digest(build.hash.finalize().into()),
            citations: finish_citations(build.documents, citation_lease, &resources)?,
        })
    }
    pub fn allocation(&self) -> usize {
        self.allocation
    }
    pub fn codec(&self) -> &str {
        self.encoding.codec()
    }
    pub fn format(&self) -> wire::WireFormat {
        self.encoding.format()
    }
    pub async fn summary_fit_bound(
        &self,
        original_messages: usize,
        resources: ModelPreparationResources,
    ) -> Result<SummaryWireBound, ModelError> {
        summary::count(self, original_messages, resources).await
    }
}
pub(super) async fn count(
    encoding: WireEncoding,
    source: Arc<dyn MessageSource>,
    projection: chat_source::Projection,
    resources: ModelPreparationResources,
) -> Result<WirePlan, ModelError> {
    let work = resources.acquire_work().await.map_err(error)?;
    let budget = work.budget();
    let Sink::Count(counts) = emit(
        &encoding,
        source.as_ref(),
        budget,
        Sink::Count(Counts::default()),
        projection,
    )
    .await?
    else {
        unreachable!("count pass")
    };
    drop(work);
    let allocation = counts.allocation(source.len())?;
    Ok(WirePlan {
        encoding,
        source,
        counts,
        allocation,
        projection,
    })
}
pub(super) async fn build(
    plan: WirePlan,
    mut lease: DirectoryLease,
    resources: ModelPreparationResources,
) -> Result<FrozenWire, ModelError> {
    if lease.capacity() < plan.allocation {
        return Err(ModelError::Adapter(
            "prepaid wire directory lease is smaller than its counted envelope".into(),
        ));
    }
    let WirePlan {
        encoding,
        source,
        counts: count,
        projection,
        ..
    } = plan;
    let work = resources.acquire_work().await.map_err(error)?;
    let budget = work.budget();
    let hash = initial_hash(&encoding);
    let mut prefixes = Vec::with_capacity(source.len() + 1);
    prefixes.push(hash.clone().finalize().into());
    let citation_lease = lease
        .split(citation_allocation(count.documents)?)
        .map_err(error)?;
    let identity_lease = lease
        .split(identities_allocation(count.source_ids)?)
        .map_err(error)?;
    let build = Builder {
        source_ids: Vec::with_capacity(count.source_ids),
        documents: Vec::with_capacity(count.documents),
        entries: Vec::with_capacity(count.items),
        starts: Vec::with_capacity(source.len() + 1),
        prefixes,
        hash,
        counts: Counts::default(),
        expected: count,
    };
    let Sink::Build(mut build) = emit(
        &encoding,
        source.as_ref(),
        budget,
        Sink::Build(build),
        projection,
    )
    .await?
    else {
        unreachable!("build pass")
    };
    if build.counts != count || build.documents.len() != count.documents {
        return Err(ModelError::Adapter(
            "frozen wire plan changed between admission passes".into(),
        ));
    }
    anthropic::sort_source_identities(&mut build.source_ids).await;
    drop(work);
    let source_identities = Arc::new(Identities {
        values: build.source_ids,
        _lease: identity_lease,
    });
    build.starts.push(build.entries.len());
    let identity = hex_digest(*build.prefixes.last().expect("empty prefix exists"));
    Ok(FrozenWire {
        source: Arc::new(SharedDirectory(Arc::new(Directory {
            entries: build.entries,
            starts: build.starts,
            prefixes: build.prefixes,
            citations: finish_citations(build.documents, citation_lease, &resources)?,
            source_identities,
            resources,
            _lease: lease,
        }))),
        identity,
    })
}
const MESSAGE_BEGIN: u8 = 0;
const ITEM_BEGIN: u8 = 1;
const ITEM_END: u8 = 2;
const MESSAGE_END: u8 = 3;

fn initial_hash(encoding: &WireEncoding) -> Sha256 {
    let mut hash = Sha256::new();
    hash.update(b"maka-frozen-wire\0");
    hash.update(encoding.codec().as_bytes());
    hash
}
fn changed_plan() -> ModelError {
    ModelError::Adapter("frozen wire plan changed between admission passes".into())
}
fn check_count(actual: &Counts, expected: &Counts) -> Result<(), ModelError> {
    if actual.items > expected.items
        || actual.retained > expected.retained
        || actual.documents > expected.documents
        || actual.source_ids > expected.source_ids
    {
        return Err(changed_plan());
    }
    Ok(())
}
fn hex_digest(bytes: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(64);
    for byte in bytes {
        value.push(char::from(HEX[usize::from(byte >> 4)]));
        value.push(char::from(HEX[usize::from(byte & 15)]));
    }
    value
}

struct ItemPump {
    item: SourceItem,
    index: usize,
    current: Option<FragmentCursor>,
}
impl ItemPump {
    fn new(item: SourceItem) -> Self {
        Self {
            item,
            index: 0,
            current: None,
        }
    }
    async fn read(&mut self, budget: Arc<dyn SourceBudget>) -> Result<Option<Bytes>, ModelError> {
        loop {
            if let Some(current) = &mut self.current {
                if let Some(bytes) = current.next(budget.clone()).await.map_err(error)? {
                    if !bytes.is_empty() {
                        return Ok(Some(bytes));
                    }
                    continue;
                }
                self.current = None;
            }
            let Some(fragment) = self.item.fragments.get(self.index) else {
                return Ok(None);
            };
            self.index += 1;
            self.current = Some(FragmentCursor::new(fragment.clone()));
        }
    }
}
struct Identities {
    values: Vec<[u8; 32]>,
    _lease: DirectoryLease,
}
fn identities_allocation(count: usize) -> Result<usize, ModelError> {
    arc_bytes(
        std::mem::size_of::<Identities>(),
        std::mem::align_of::<Identities>(),
    )?
    .checked_add(array_bytes::<[u8; 32]>(count)?)
    .ok_or_else(|| ModelError::Adapter("source identity index size overflow".into()))
}
impl wire::SourceIdentityLookup for Identities {
    fn contains(&self, identity: [u8; 32], _budget: Arc<dyn SourceBudget>) -> wire::HasSource<'_> {
        Box::pin(async move { Ok(self.values.binary_search(&identity).is_ok()) })
    }
}
struct OutputBytes {
    bytes: Bytes,
    _directory: Arc<Directory>,
}
impl AsRef<[u8]> for OutputBytes {
    fn as_ref(&self) -> &[u8] {
        self.bytes.as_ref()
    }
}
struct Cursor {
    directory: Arc<Directory>,
    index: usize,
    pump: Option<ItemPump>,
    pending: Option<Bytes>,
    first: bool,
    work: Option<WorkLease>,
    budget: Option<Arc<dyn SourceBudget>>,
}
impl Cursor {
    fn new(directory: Arc<Directory>, index: usize) -> Self {
        Self {
            directory,
            index,
            pump: None,
            pending: None,
            first: true,
            work: None,
            budget: None,
        }
    }
}
impl wire::WireCursor for Cursor {
    fn budget(&self) -> Option<Arc<dyn SourceBudget>> {
        self.budget.clone()
    }
    fn next(&mut self) -> wire::NextWire<'_> {
        Box::pin(async move {
            if self.index >= self.directory.entries.len() {
                self.budget = None;
                self.work = None;
                return Ok(None);
            }
            if self.work.is_none() {
                let work = self
                    .directory
                    .resources
                    .acquire_work()
                    .await
                    .map_err(error)?;
                self.budget = Some(work.budget());
                self.work = Some(work);
            }
            let entry = &self.directory.entries[self.index];
            let budget = self.budget.as_ref().expect("active work budget");
            if self.pump.is_none() {
                self.pump = Some(ItemPump::new(entry.item.clone()));
                self.first = true;
            }
            let pump = self.pump.as_mut().expect("active item");
            let bytes = match self.pending.take() {
                Some(bytes) => Some(bytes),
                None => pump.read(budget.clone()).await?,
            };
            let next = pump.read(budget.clone()).await?;
            let item_end = next.is_none();
            self.pending = next;
            let item_start = std::mem::take(&mut self.first);
            let chunk = wire::WireChunk {
                bytes: bytes
                    .map(|bytes| {
                        Bytes::from_owner(OutputBytes {
                            bytes,
                            _directory: self.directory.clone(),
                        })
                    })
                    .unwrap_or_default(),
                item_start,
                item_end,
                message_index: entry.message_index,
                metadata: if item_start {
                    entry.item.metadata.clone()
                } else {
                    None
                },
            };
            if item_end {
                self.index += 1;
                self.pump = None;
            }
            Ok(Some(chunk))
        })
    }
}
#[derive(Clone)]
struct SharedDirectory(Arc<Directory>);
struct BudgetFactory(ModelPreparationResources);
impl maka_agent_facts::model::prompt_source::source::SourceBudgetFactory for BudgetFactory {
    fn acquire(&self) -> maka_agent_facts::model::prompt_source::source::AcquireBudget<'_> {
        Box::pin(async move { Ok(self.0.acquire_work().await?.budget()) })
    }
}
impl wire::WireSource for SharedDirectory {
    fn source_identities(&self) -> Option<Arc<dyn wire::SourceIdentityLookup>> {
        Some(self.0.source_identities.clone())
    }

    fn citation_documents(&self) -> Option<Arc<dyn wire::NativeCitationDocuments>> {
        self.0.citations.clone()
    }
    fn budget_factory(
        &self,
    ) -> Option<Arc<dyn maka_agent_facts::model::prompt_source::source::SourceBudgetFactory>> {
        Some(Arc::new(BudgetFactory(self.0.resources.clone())))
    }
    fn acquire_budget(&self) -> wire::AcquireWireBudget<'_> {
        Box::pin(async move { Ok(self.0.resources.acquire_work().await?.budget()) })
    }
    fn open(&self, start: usize) -> Box<dyn wire::WireCursor> {
        Box::new(Cursor::new(
            self.0.clone(),
            self.0
                .starts
                .get(start)
                .copied()
                .unwrap_or(self.0.entries.len()),
        ))
    }
    fn open_at(&self, position: wire::WirePosition) -> Option<Box<dyn wire::WireCursor>> {
        let start = *self.0.starts.get(position.message_index)?;
        let end = *self.0.starts.get(position.message_index + 1)?;
        let index = start.checked_add(position.piece_index)?;
        (index < end)
            .then(|| Box::new(Cursor::new(self.0.clone(), index)) as Box<dyn wire::WireCursor>)
    }
    fn open_metadata(&self, start: usize) -> Option<Box<dyn wire::WireMetadataCursor>> {
        Some(Box::new(MetadataCursor {
            directory: self.0.clone(),
            index: self
                .0
                .starts
                .get(start)
                .copied()
                .unwrap_or(self.0.entries.len()),
        }))
    }
    fn prefix_identity(&self, messages: usize) -> wire::PrefixIdentity<'_> {
        Box::pin(async move { Ok(self.0.prefixes.get(messages).copied().map(hex_digest)) })
    }
}
struct MetadataCursor {
    directory: Arc<Directory>,
    index: usize,
}
impl wire::WireMetadataCursor for MetadataCursor {
    fn next(&mut self) -> wire::NextWireMetadata<'_> {
        Box::pin(async move {
            while let Some(entry) = self.directory.entries.get(self.index) {
                let index = self.index;
                self.index += 1;
                if let Some(metadata) = entry.item.metadata.clone() {
                    return Ok(Some(wire::WireMetadata {
                        position: wire::WirePosition {
                            message_index: entry.message_index,
                            piece_index: index - self.directory.starts[entry.message_index],
                        },
                        message_index: entry.message_index,
                        metadata,
                    }));
                }
            }
            Ok(None)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::model::{
        prompt::Message,
        prompt_source::source::{
            self, ByteCursor, ByteSource, ChargedBuffer, MessageMetadata, MessageRecipe,
            ReadSource, RecipeCursor, RecipeSource,
            generated::{GeneratedMessages, GeneratedRecipes},
        },
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counted {
        bytes: Bytes,
        reads: Arc<AtomicUsize>,
    }
    struct Read {
        bytes: Bytes,
        offset: usize,
        reads: Arc<AtomicUsize>,
    }
    impl ByteSource for Counted {
        fn len(&self) -> Option<u64> {
            Some(self.bytes.len() as u64)
        }
        fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
            Box::new(Read {
                bytes: self.bytes.clone(),
                offset: 0,
                reads: self.reads.clone(),
            })
        }
        fn slice(&self, range: std::ops::Range<u64>) -> std::io::Result<Arc<dyn ByteSource>> {
            Ok(Arc::new(Self {
                bytes: self.bytes.slice(range.start as usize..range.end as usize),
                reads: self.reads.clone(),
            }))
        }
    }
    impl ByteCursor for Read {
        fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
            Box::pin(async move {
                self.reads.fetch_add(1, Ordering::SeqCst);
                let length = buffer.as_mut().len().min(self.bytes.len() - self.offset);
                buffer.as_mut()[..length]
                    .copy_from_slice(&self.bytes[self.offset..self.offset + length]);
                self.offset += length;
                Ok(source::SourceRead {
                    buffer,
                    bytes_read: length,
                    eof: self.offset == self.bytes.len(),
                })
            })
        }
    }
    struct Messages {
        recipes: GeneratedRecipes<MessageRecipe>,
        metadata: GeneratedMessages,
    }
    impl RecipeSource<MessageRecipe> for Messages {
        fn len(&self) -> usize {
            self.recipes.len()
        }
        fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
            self.recipes.open(start)
        }
    }
    impl MessageSource for Messages {
        fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
            self.metadata.open_metadata(start)
        }
    }
    #[tokio::test]
    async fn short_chat_runs_share_the_resident_pool_and_yield_it_to_dispatch() {
        let resources = ModelPreparationResources::new(crate::PreparationPolicy {
            resident_bytes: 64 * 1024,
            ..Default::default()
        })
        .unwrap();
        let provider = crate::ProviderConfig {
            adapter: None,
            capabilities: Default::default(),
            image_input: None,
            network: Default::default(),
            kind: crate::ProviderKind::OpenaiChatCompletions,
            model: "fixture".into(),
            base_url: "https://example.invalid".into(),
            auth: crate::ProviderAuth::ApiKey("fixture".into()),
            headers: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
        };
        let encoding = WireEncoding::new(
            maka_agent_facts::language::Language::EN,
            &provider,
            &serde_json::Value::Null,
            &[],
        )
        .unwrap();
        let mut slots = Vec::new();
        for run in 0..8 {
            let recipes = Arc::new(GeneratedMessages::new(&[Message::user(format!(
                "run {run}"
            ))]));
            let (prefix, wire) =
                ChatWirePrefix::prepare(&encoding, recipes, resources.clone(), None)
                    .await
                    .unwrap()
                    .expect("the tiny retained wire fits");
            drop(wire);
            slots.push(resources.retain_idle(prefix, 0).unwrap());
        }
        assert!(slots.iter().all(|slot| slot.is_retained()));

        let recipes = Arc::new(GeneratedMessages::new(&[Message::user("in flight")]));
        let (prefix, wire) =
            ChatWirePrefix::prepare(&encoding, recipes.clone(), resources.clone(), None)
                .await
                .unwrap()
                .unwrap();
        let slice = wire.source.open(0).next().await.unwrap().unwrap().bytes;
        drop((wire, prefix));
        let staged = resources.reserve_staging(0).await.unwrap();
        let admission = staged.promote(resources.policy().resident_bytes);
        tokio::pin!(admission);
        assert!(futures_util::poll!(&mut admission).is_pending());
        assert!(slots.into_iter().all(|slot| slot.take().is_none()));
        assert!(
            ChatWirePrefix::prepare(&encoding, recipes.clone(), resources.clone(), None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(std::str::from_utf8(&slice).unwrap().contains("in flight"));
        drop(slice);
        let active = admission.await.unwrap();
        assert!(
            ChatWirePrefix::prepare(&encoding, recipes, resources, None)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(active.capacity(), 64 * 1024);
    }

    #[tokio::test]
    async fn chat_wire_prefix_opens_only_new_recipes_and_matches_full_wire() {
        use crate::prompt::{AssistantPart, ToolOutput};
        async fn items(mut cursor: Box<dyn wire::WireCursor>) -> Vec<(usize, Vec<u8>)> {
            let mut items = Vec::<(usize, Vec<u8>)>::new();
            while let Some(chunk) = cursor.next().await.unwrap() {
                if chunk.item_start {
                    items.push((chunk.message_index, Vec::new()));
                }
                items.last_mut().unwrap().1.extend_from_slice(&chunk.bytes);
            }
            items
        }
        async fn metadata_positions(source: &dyn wire::WireSource) -> Vec<(usize, usize, usize)> {
            let mut cursor = source.open_metadata(0).expect("metadata cursor");
            let mut out = Vec::new();
            while let Some(row) = cursor.next().await.unwrap() {
                out.push((
                    row.message_index,
                    row.position.message_index,
                    row.position.piece_index,
                ));
            }
            out
        }
        struct SuffixOnly(GeneratedMessages);
        impl RecipeSource<MessageRecipe> for SuffixOnly {
            fn len(&self) -> usize {
                self.0.len()
            }
            fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
                assert_eq!(start, 2, "opening the old recipes defeats wire reuse");
                self.0.open(start)
            }
        }
        impl MessageSource for SuffixOnly {
            fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
                self.0.open_metadata(start)
            }
        }
        for kind in [
            crate::ProviderKind::OpenaiChatCompletions,
            crate::ProviderKind::OpenaiResponses,
            crate::ProviderKind::Anthropic,
        ] {
            let provider = crate::ProviderConfig {
                adapter: None,
                capabilities: Default::default(),
                image_input: None,
                network: Default::default(),
                kind: kind.clone(),
                model: "fixture".into(),
                base_url: "https://example.invalid".into(),
                auth: crate::ProviderAuth::ApiKey("fixture".into()),
                headers: Default::default(),
                body_overlay: None,
                request_compression: Default::default(),
            };
            let encoding = WireEncoding::new(
                maka_agent_facts::language::Language::EN,
                &provider,
                &serde_json::Value::Null,
                &[],
            )
            .unwrap();
            let resources = ModelPreparationResources::new(Default::default()).unwrap();
            let original = vec![
                Message::System {
                    content: "Use tools only when needed.".into(),
                    provider_options: None,
                },
                Message::user("snow 雪"),
            ];
            let (prefix, first) = ChatWirePrefix::prepare(
                &encoding,
                Arc::new(GeneratedMessages::new(&original)),
                resources.clone(),
                None,
            )
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("wire prefix must succeed for {kind:?}"));
            let mut messages = original;
            messages.extend([
                Message::Assistant {
                    content: vec![AssistantPart::ToolCall {
                        tool_call_id: "call-1".into(),
                        tool_name: "lookup".into(),
                        input: serde_json::json!({"key":"\"雪\""}).into(),
                        provider_executed: None,
                        provider_options: None,
                    }],
                    provider_options: None,
                },
                Message::tool("call-1", "lookup", ToolOutput::Text("line\n".repeat(85000))),
                Message::notification("call-1", "ready"),
            ]);
            let (extended, appended) = ChatWirePrefix::prepare(
                &encoding,
                Arc::new(SuffixOnly(GeneratedMessages::new(&messages))),
                resources.clone(),
                Some(prefix),
            )
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("incremental wire prefix must succeed for {kind:?}"));
            let full = encoding
                .prepare_source(
                    Arc::new(GeneratedMessages::new(&messages)),
                    resources.clone(),
                )
                .await
                .unwrap();
            assert_eq!(
                appended.identity, full.identity,
                "identity mismatch for {kind:?}"
            );
            for i in 0..=messages.len() {
                assert_eq!(
                    appended.source.prefix_identity(i).await.unwrap(),
                    full.source.prefix_identity(i).await.unwrap(),
                    "prefix_identity({i}) mismatch for {kind:?}"
                );
            }
            let baseline = items(full.source.open(0)).await;
            let first_items = items(first.source.open(0)).await;
            assert_eq!(items(appended.source.open(0)).await, baseline);
            assert_eq!(first_items, baseline[..first_items.len()]);
            assert_eq!(
                metadata_positions(appended.source.as_ref()).await,
                metadata_positions(full.source.as_ref()).await,
                "metadata positions mismatch for {kind:?}"
            );
            if matches!(kind, crate::ProviderKind::Anthropic) {
                assert!(appended.source.source_identities().is_some());
            }
            assert_eq!(
                items(
                    appended
                        .source
                        .open_at(wire::WirePosition {
                            message_index: 3,
                            piece_index: 0
                        })
                        .unwrap()
                )
                .await,
                items(full.source.open(3)).await,
            );

            messages.push(Message::user("x".repeat(2 * 1024 * 1024)));
            let (_, longer) = ChatWirePrefix::prepare(
                &encoding,
                Arc::new(GeneratedMessages::new(&messages)),
                resources.clone(),
                Some(extended),
            )
            .await
            .unwrap()
            .unwrap();
            let full = encoding
                .prepare_source(Arc::new(GeneratedMessages::new(&messages)), resources)
                .await
                .unwrap();
            assert_eq!(longer.identity, full.identity);
            assert_eq!(
                items(longer.source.open(0)).await,
                items(full.source.open(0)).await
            );
            assert_eq!(items(appended.source.open(0)).await, baseline);
        }
    }

    #[tokio::test]
    async fn image_directory_count_defers_payload_reads_until_admitted_wire_build() {
        for kind in [
            crate::ProviderKind::OpenaiChatCompletions,
            crate::ProviderKind::OpenaiResponses,
            crate::ProviderKind::Anthropic,
        ] {
            let resources = ModelPreparationResources::new(Default::default()).unwrap();
            let provider = crate::ProviderConfig {
                adapter: None,
                capabilities: Default::default(),
                image_input: None,
                network: Default::default(),
                kind,
                model: "fixture".into(),
                base_url: "https://example.invalid".into(),
                auth: crate::ProviderAuth::ApiKey("fixture".into()),
                headers: Default::default(),
                body_overlay: None,
                request_compression: Default::default(),
            };
            let encoding = WireEncoding::new(
                maka_agent_facts::language::Language::EN,
                &provider,
                &serde_json::Value::Null,
                &[],
            )
            .unwrap();
            let reads = Arc::new(AtomicUsize::new(0));
            let input = Arc::new(Messages {
                recipes: GeneratedRecipes::new(vec![MessageRecipe::User {
                    is_pinned_memory: false,
                    content: Arc::new(GeneratedRecipes::new(vec![source::ContentRecipe::Media {
                        media: source::MediaSource {
                            bytes: source::SourceBytes::Source(Arc::new(Counted {
                                bytes: Bytes::from_static(b"payload"),
                                reads: reads.clone(),
                            })),
                            media_type: source::generated::text("image/png"),
                            detail: None,
                        },
                        provider_options: None,
                    }])),
                    provider_options: None,
                }]),
                metadata: GeneratedMessages::new(&[Message::user("metadata")]),
            });
            let plan = encoding
                .count_source(input, resources.clone())
                .await
                .unwrap();
            assert_eq!(
                reads.load(Ordering::SeqCst),
                0,
                "directory planning must not open image bytes before admission: {:?}",
                provider.kind
            );
            let allocation = plan.allocation();
            let active = resources
                .reserve_staging(0)
                .await
                .unwrap()
                .promote(allocation)
                .await
                .unwrap();
            let frozen = encoding
                .prepare_source_with_plan(plan, active.directory(allocation).unwrap(), resources)
                .await
                .unwrap();
            assert!(
                reads.load(Ordering::SeqCst) > 0,
                "actual wire build must consume the original image bytes"
            );
            let mut bytes = Vec::new();
            let mut cursor = frozen.source.open(0);
            while let Some(chunk) = cursor.next().await.unwrap() {
                bytes.extend_from_slice(&chunk.bytes);
            }
            assert!(
                String::from_utf8(bytes).unwrap().contains("cGF5bG9hZA=="),
                "frozen wire and replay must contain the complete actual image payload"
            );
        }
    }

    #[tokio::test]
    async fn anthropic_wire_prefix_rejects_programmatic_caller_and_survives_closed_source() {
        use crate::prompt::{AssistantPart, Message, ToolOutput};
        use futures_util::StreamExt;
        use maka_agent_facts::model::prompt_source::source::{
            self, MessageMetadata, MessageRecipe, MessageSource, RecipeCursor, RecipeSource,
            SourceBytes, SourceRead,
            generated::{GeneratedMessages, GeneratedRecipes},
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        struct ClosableBytes {
            bytes: Bytes,
            closed: Arc<AtomicBool>,
        }
        impl source::ByteSource for ClosableBytes {
            fn len(&self) -> Option<u64> {
                Some(self.bytes.len() as u64)
            }
            fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
                struct Cursor {
                    bytes: Bytes,
                    offset: usize,
                    closed: Arc<AtomicBool>,
                }
                impl ByteCursor for Cursor {
                    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
                        Box::pin(async move {
                            if self.closed.load(Ordering::SeqCst) {
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::BrokenPipe,
                                    "capture arena closed",
                                ));
                            }
                            let remaining = &self.bytes[self.offset..];
                            let n = remaining.len().min(buffer.capacity());
                            buffer.as_mut()[..n].copy_from_slice(&remaining[..n]);
                            self.offset += n;
                            Ok(SourceRead {
                                buffer,
                                bytes_read: n,
                                eof: self.offset == self.bytes.len(),
                            })
                        })
                    }
                }
                Box::new(Cursor {
                    bytes: self.bytes.clone(),
                    offset: 0,
                    closed: self.closed.clone(),
                })
            }
            fn slice(&self, range: std::ops::Range<u64>) -> std::io::Result<Arc<dyn ByteSource>> {
                Ok(Arc::new(Self {
                    bytes: self.bytes.slice(range.start as usize..range.end as usize),
                    closed: self.closed.clone(),
                }))
            }
        }

        let provider = crate::ProviderConfig {
            adapter: None,
            capabilities: Default::default(),
            image_input: None,
            network: Default::default(),
            kind: crate::ProviderKind::Anthropic,
            model: "claude-sonnet-4-6".into(),
            base_url: "https://example.invalid".into(),
            auth: crate::ProviderAuth::ApiKey("fixture".into()),
            headers: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
        };
        let encoding = WireEncoding::new(
            maka_agent_facts::language::Language::EN,
            &provider,
            &serde_json::Value::Null,
            &[],
        )
        .unwrap();
        let resources = ModelPreparationResources::new(Default::default()).unwrap();

        // 1. Programmatic caller (Code20250825) needs tool_id.text at replay time,
        // so cross-turn ChatWirePrefix must refuse to retain it.
        let programmatic = vec![
            Message::user("run code"),
            Message::Assistant {
                content: vec![
                    AssistantPart::ToolCall {
                        tool_call_id: "srvtoolu_1".into(),
                        tool_name: "code_execution".into(),
                        input: serde_json::json!({"code": "print(1)"}).into(),
                        provider_executed: Some(true),
                        provider_options: Some(serde_json::json!({
                            "anthropic": { "type": "code_execution_20250825" }
                        })),
                    },
                    AssistantPart::ToolCall {
                        tool_call_id: "toolu_local_1".into(),
                        tool_name: "lookup".into(),
                        input: serde_json::json!({"q": "x"}).into(),
                        provider_executed: None,
                        provider_options: Some(serde_json::json!({
                            "anthropic": {
                                "caller": {
                                    "type": "code_execution_20250825",
                                    "toolId": "srvtoolu_1"
                                }
                            }
                        })),
                    },
                ],
                provider_options: None,
            },
            Message::tool("toolu_local_1", "lookup", ToolOutput::Text("ok".into())),
        ];
        assert!(
            ChatWirePrefix::prepare(
                &encoding,
                Arc::new(GeneratedMessages::new(&programmatic)),
                resources.clone(),
                None,
            )
            .await
            .unwrap()
            .is_none(),
            "Anthropic programmatic caller metadata must opt out of cross-turn wire prefix"
        );

        // 2. Non-programmatic Anthropic tool call with closable TextSource (simulating
        // CaptureArena::close() between turns) must still stream cleanly after the
        // original turn's source is closed.
        let closed = Arc::new(AtomicBool::new(false));
        let closable_text = |value: &'static str| {
            source::TextSource::new(
                SourceBytes::Source(Arc::new(ClosableBytes {
                    bytes: Bytes::from_static(value.as_bytes()),
                    closed: closed.clone(),
                })),
                source::TextEncoding::Utf8,
            )
        };
        let closable_json = |value: &'static [u8]| {
            source::JsonSource::new(SourceBytes::Source(Arc::new(ClosableBytes {
                bytes: Bytes::from_static(value),
                closed: closed.clone(),
            })))
        };
        struct ClosableTurn1 {
            recipes: GeneratedRecipes<MessageRecipe>,
            metadata: GeneratedMessages,
        }
        impl RecipeSource<MessageRecipe> for ClosableTurn1 {
            fn len(&self) -> usize {
                self.recipes.len()
            }
            fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
                self.recipes.open(start)
            }
        }
        impl MessageSource for ClosableTurn1 {
            fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
                self.metadata.open_metadata(start)
            }
        }
        let turn1_recipes = vec![
            MessageRecipe::User {
                is_pinned_memory: false,
                content: Arc::new(GeneratedRecipes::new(vec![source::ContentRecipe::Text {
                    text: closable_text("hello"),
                    provider_options: None,
                }])),
                provider_options: None,
            },
            MessageRecipe::Assistant {
                content: Arc::new(GeneratedRecipes::new(vec![
                    source::AssistantRecipe::ToolCall {
                        tool_call_id: closable_text("call-1"),
                        tool_name: closable_text("lookup"),
                        input: source::ToolInputRecipe::Json(closable_json(br#"{"k":"v"}"#)),
                        kind: source::ToolCallKind::Function,
                        provider_executed: None,
                        provider_options: Some(closable_json(
                            br#"{"anthropic":{"caller":{"type":"direct"}}}"#,
                        )),
                    },
                ])),
                provider_options: None,
            },
        ];
        let turn1_meta = GeneratedMessages::new(&[
            Message::user("hello"),
            Message::Assistant {
                content: vec![AssistantPart::ToolCall {
                    tool_call_id: "call-1".into(),
                    tool_name: "lookup".into(),
                    input: serde_json::json!({"k": "v"}).into(),
                    provider_executed: None,
                    provider_options: Some(serde_json::json!({
                        "anthropic": { "caller": { "type": "direct" } }
                    })),
                }],
                provider_options: None,
            },
        ]);
        let (prefix, _) = ChatWirePrefix::prepare(
            &encoding,
            Arc::new(ClosableTurn1 {
                recipes: GeneratedRecipes::new(turn1_recipes),
                metadata: turn1_meta,
            }),
            resources.clone(),
            None,
        )
        .await
        .unwrap()
        .expect("direct Anthropic turn should cache in ChatWirePrefix");

        // Simulate DriverModel closing turn 1's CaptureArena before turn 2 runs.
        closed.store(true, Ordering::SeqCst);

        let turn2_messages = vec![
            Message::user("hello"),
            Message::Assistant {
                content: vec![AssistantPart::ToolCall {
                    tool_call_id: "call-1".into(),
                    tool_name: "lookup".into(),
                    input: serde_json::json!({"k": "v"}).into(),
                    provider_executed: None,
                    provider_options: Some(serde_json::json!({
                        "anthropic": { "caller": { "type": "direct" } }
                    })),
                }],
                provider_options: None,
            },
            Message::tool("call-1", "lookup", ToolOutput::Text("result".into())),
        ];
        let (_, extended) = ChatWirePrefix::prepare(
            &encoding,
            Arc::new(GeneratedMessages::new(&turn2_messages)),
            resources.clone(),
            Some(prefix),
        )
        .await
        .unwrap()
        .expect("extending cached Anthropic prefix after closing turn 1 must succeed");

        let prepared_wire = crate::prompt::PreparedWire {
            format: crate::prompt::WireFormat::Anthropic,
            codec: Arc::from(encoding.codec()),
            source: extended.source,
            identity: extended.identity.into(),
        };
        let metadata = crate::adapters::anthropic::metadata(&prepared_wire)
            .await
            .expect("Anthropic metadata scan must not read closed turn 1 source");
        let header = crate::adapters::http_header::Header::freeze(serde_json::json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": true
        }))
        .await;
        let body = crate::adapters::anthropic::body(header, prepared_wire, metadata.context)
            .expect("Anthropic body assembly must succeed after turn 1 source closes");
        let mut stream = body.into_stream();
        let mut uploaded = Vec::new();
        while let Some(chunk) = stream.next().await {
            uploaded.extend_from_slice(&chunk.expect("streaming cached prefix must not fail"));
        }
        let parsed: serde_json::Value = serde_json::from_slice(&uploaded)
            .expect("uploaded Anthropic request must be valid JSON");
        assert_eq!(parsed["messages"].as_array().unwrap().len(), 3);
    }
}
