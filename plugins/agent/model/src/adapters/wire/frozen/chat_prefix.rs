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

//! Bounded, append-only storage for already encoded text wire items (Chat, Responses, Anthropic).
use super::{
    BudgetFactory, FrozenWire, ITEM_BEGIN, ITEM_END, ItemPump, MESSAGE_BEGIN, MESSAGE_END,
    WireEncoding, WireOptions, anthropic, chat_source, error, hex_digest, initial_hash, responses,
    wire,
};
use crate::{ModelError, ModelPreparationResources};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio::sync::OwnedSemaphorePermit;
use wire::source::{MessageMetadata, MessageRecipe, MessageSource, RecipeCursor, SourceBudget};

const SLICE_BYTES: usize = 32 * 1024;

pub struct ChatWirePrefix {
    store: Arc<Store>,
    messages: usize,
    reused_messages: usize,
    items: usize,
    hash: Sha256,
}

struct Store {
    log: Mutex<Log>,
    initial_root: [u8; 32],
    codec: Arc<str>,
    anthropic: bool,
    _permit: OwnedSemaphorePermit,
}

#[derive(Default)]
struct Log {
    messages: ResidentVec<MessageEnd>,
    items: ResidentVec<Item>,
    source_ids: ResidentVec<[u8; 32]>,
}
struct MessageEnd {
    start: usize,
    root: [u8; 32],
}
struct Item {
    body: Bytes,
    message: usize,
    metadata: Option<wire::WireItemMetadata>,
    _metadata_permit: Option<OwnedSemaphorePermit>,
}

struct ItemBody {
    bytes: ResidentVec<u8>,
    _owner: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for ItemBody {
    fn as_ref(&self) -> &[u8] {
        &self.bytes.values
    }
}

struct PrefixSourceIdentities {
    values: ResidentVec<[u8; 32]>,
    _owner: OwnedSemaphorePermit,
}

impl wire::SourceIdentityLookup for PrefixSourceIdentities {
    fn contains(&self, identity: [u8; 32], _budget: Arc<dyn SourceBudget>) -> wire::HasSource<'_> {
        Box::pin(async move { Ok(self.values.values.binary_search(&identity).is_ok()) })
    }
}

struct ResidentVec<T> {
    values: Vec<T>,
    charge: Option<OwnedSemaphorePermit>,
}

impl<T> Default for ResidentVec<T> {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            charge: None,
        }
    }
}

impl<T> ResidentVec<T> {
    fn reserve(&mut self, resources: &ModelPreparationResources, additional: usize) -> bool {
        let required = self.values.len() + additional;
        let current = self.values.capacity();
        if required <= current {
            return true;
        }
        let target = required.max(current.saturating_mul(2));
        let Some(bytes) = target.checked_mul(size_of::<T>()) else {
            return false;
        };
        // The allocator can hold old and new storage during growth. Release the
        // old charge only once the allocation has changed hands.
        let Some(charge) = resources.try_retain_resident(bytes) else {
            return false;
        };
        let mut replacement = Vec::new();
        if replacement.try_reserve_exact(target).is_err() {
            return false;
        }
        let mut charge = charge;
        if replacement.capacity() > target {
            let extra = (replacement.capacity() - target) * size_of::<T>();
            let Some(extra) = resources.try_retain_resident(extra) else {
                return false;
            };
            charge.merge(extra);
        }
        replacement.append(&mut self.values);
        self.values = replacement;
        self.charge = Some(charge);
        true
    }
}

fn arc_bytes<T>() -> usize {
    size_of::<T>() + 2 * size_of::<usize>()
}

impl ChatWirePrefix {
    pub fn messages(&self) -> usize {
        self.messages
    }

    pub fn codec(&self) -> &str {
        self.store.codec.as_ref()
    }

    /// Number of already-encoded leading messages reused without reopening or
    /// re-encoding on the most recent `prepare()` call (`0` when built cold).
    pub fn reused_messages(&self) -> usize {
        self.reused_messages
    }

    /// The caller proves that the new text recipes begin with the identical
    /// logical prefix. Only the suffix opens recipes or visits the wire codec.
    pub async fn prepare(
        encoding: &WireEncoding,
        recipes: Arc<dyn MessageSource>,
        resources: ModelPreparationResources,
        prior: Option<Self>,
    ) -> Result<Option<(Self, FrozenWire)>, ModelError> {
        Self::prepare_with_ephemeral_tail(encoding, recipes, resources, prior, 0).await
    }

    /// Like `prepare`, but keeps the last `ephemeral_tail_messages` in the step-local
    /// ephemeral tail so transient per-step suffix notes are sent on the wire without
    /// entering the reusable prefix cache.
    pub async fn prepare_with_ephemeral_tail(
        encoding: &WireEncoding,
        recipes: Arc<dyn MessageSource>,
        resources: ModelPreparationResources,
        prior: Option<Self>,
        ephemeral_tail_messages: usize,
    ) -> Result<Option<(Self, FrozenWire)>, ModelError> {
        let is_anthropic = matches!(encoding.options.as_ref(), WireOptions::Anthropic(_));
        let mut prefix = if let Some(prior) = prior {
            if prior.store.codec.as_ref() != encoding.codec()
                || prior.store.anthropic != is_anthropic
                || prior.messages >= recipes.len()
            {
                return Ok(None);
            }
            prior
        } else {
            let Some(permit) = resources.try_retain_resident(
                arc_bytes::<Store>() + 2 * size_of::<usize>() + encoding.codec().len(),
            ) else {
                return Ok(None);
            };
            Self {
                store: Arc::new(Store {
                    log: Mutex::new(Log::default()),
                    initial_root: initial_hash(encoding).finalize().into(),
                    codec: encoding.codec.clone(),
                    anthropic: is_anthropic,
                    _permit: permit,
                }),
                messages: 0,
                reused_messages: 0,
                items: 0,
                hash: initial_hash(encoding),
            }
        };
        let Some(work) = resources.try_acquire_work().map_err(error)? else {
            return Ok(None);
        };
        let budget = work.budget();
        let start_message = prefix.messages;
        let mut cursor = recipes.open(start_message);
        let mut chat_compiler = match encoding.options.as_ref() {
            WireOptions::Chat(options) => {
                Some(chat_source::Compiler::new(options, encoding.language))
            }
            _ => None,
        };
        let anthropic_compiler = match encoding.options.as_ref() {
            WireOptions::Anthropic(options) => {
                Some(anthropic::Compiler::new(options.clone(), encoding.language))
            }
            _ => None,
        };
        let ephemeral_start = (ephemeral_tail_messages > 0
            && ephemeral_tail_messages <= recipes.len())
        .then(|| recipes.len() - ephemeral_tail_messages);
        if ephemeral_start.is_some_and(|start| prefix.messages > start) {
            return Ok(None);
        }
        let mut tail = Log::default();
        let mut open_deferred: Option<OpenDeferred> = None;
        let mut explicit_ephemeral: Option<OpenDeferred> = None;
        let mut next_recipe = cursor.next().await.map_err(error)?;
        for message in prefix.messages..recipes.len() {
            tokio::task::coop::consume_budget().await;
            if explicit_ephemeral.is_none() && ephemeral_start == Some(message) {
                let cp = OpenDeferred {
                    hash: prefix.hash.clone(),
                    tail_messages: tail.messages.values.len(),
                    tail_items: tail.items.values.len(),
                    tail_source_ids: tail.source_ids.values.len(),
                };
                // If an earlier Tool(image) still has deferred media pending, keep that
                // earlier boundary so a flush inside the ephemeral tail cannot commit the
                // Tool message without its image.
                explicit_ephemeral = Some(match open_deferred.take() {
                    Some(earlier) if earlier.tail_messages <= cp.tail_messages => earlier,
                    _ => cp,
                });
            }
            let recipe = next_recipe
                .ok_or_else(|| ModelError::Adapter("truncated message recipe directory".into()))?;
            next_recipe = if message + 1 < recipes.len() {
                cursor.next().await.map_err(error)?
            } else {
                None
            };
            let is_last_message = message + 1 == recipes.len();
            let before_message = (open_deferred.is_none()
                && matches!(encoding.options.as_ref(), WireOptions::Chat(_))
                && matches!(recipe, MessageRecipe::Tool { .. }))
            .then(|| OpenDeferred {
                hash: prefix.hash.clone(),
                tail_messages: tail.messages.values.len(),
                tail_items: tail.items.values.len(),
                tail_source_ids: tail.source_ids.values.len(),
            });
            let start = prefix.items + tail.items.values.len();
            prefix.hash.update([MESSAGE_BEGIN]);
            match encoding.options.as_ref() {
                WireOptions::Chat(_) => {
                    // A Tool run followed by a non-Tool message flushes deferred media permanently
                    // into the committed prefix. If deferred media remains open at the final
                    // message (single or parallel Tool calls), flush it into a step-local
                    // ephemeral tail from the start of that Tool run so prior messages stay cached.
                    let last_tool = next_recipe
                        .as_ref()
                        .is_some_and(|next| !matches!(next, MessageRecipe::Tool { .. }));
                    let compiler = chat_compiler.as_mut().expect("Chat compiler");
                    let mut encoded = compiler.open(recipe, last_tool, budget.clone());
                    while let Some(item) = encoded.next().await? {
                        if !push_item(
                            &mut tail,
                            &mut prefix.hash,
                            &resources,
                            &budget,
                            message,
                            item,
                            false,
                        )
                        .await?
                        {
                            return Ok(None);
                        }
                    }
                    drop(encoded);
                    if compiler.has_deferred_media() {
                        if open_deferred.is_none() {
                            open_deferred = before_message;
                        }
                        if is_last_message {
                            for item in compiler.flush_deferred(budget.clone()).await? {
                                if !push_item(
                                    &mut tail,
                                    &mut prefix.hash,
                                    &resources,
                                    &budget,
                                    message,
                                    item,
                                    false,
                                )
                                .await?
                                {
                                    return Ok(None);
                                }
                            }
                        }
                    } else {
                        open_deferred = None;
                    }
                    if start == prefix.items + tail.items.values.len() {
                        if !tail.items.reserve(&resources, 1) {
                            return Ok(None);
                        }
                        prefix.hash.update([ITEM_BEGIN, ITEM_END]);
                        tail.items.values.push(Item {
                            body: Bytes::new(),
                            message,
                            metadata: None,
                            _metadata_permit: None,
                        });
                    }
                }
                WireOptions::Responses {
                    plaintext,
                    freeform_tools,
                    options,
                    media_transport,
                } => {
                    let mut encoded = responses::open(
                        recipe,
                        encoding.language,
                        *plaintext,
                        *freeform_tools,
                        options,
                        *media_transport,
                        budget.clone(),
                    );
                    while let Some(item) = encoded.next().await? {
                        if !push_item(
                            &mut tail,
                            &mut prefix.hash,
                            &resources,
                            &budget,
                            message,
                            item,
                            false,
                        )
                        .await?
                        {
                            return Ok(None);
                        }
                    }
                    if start == prefix.items + tail.items.values.len() {
                        if !tail.items.reserve(&resources, 1) {
                            return Ok(None);
                        }
                        prefix.hash.update([ITEM_BEGIN, ITEM_END]);
                        tail.items.values.push(Item {
                            body: Bytes::new(),
                            message,
                            metadata: None,
                            _metadata_permit: None,
                        });
                    }
                }
                WireOptions::Anthropic(_) => {
                    let mut encoded = anthropic_compiler
                        .as_ref()
                        .expect("Anthropic compiler")
                        .open(recipe, budget.clone())
                        .await?;
                    while let Some(item) = encoded.next().await? {
                        if !push_item(
                            &mut tail,
                            &mut prefix.hash,
                            &resources,
                            &budget,
                            message,
                            item,
                            true,
                        )
                        .await?
                        {
                            return Ok(None);
                        }
                    }
                }
            }
            if !tail.messages.reserve(&resources, 1) {
                return Ok(None);
            }
            prefix.hash.update([MESSAGE_END]);
            tail.messages.values.push(MessageEnd {
                start,
                root: prefix.hash.clone().finalize().into(),
            });
        }

        let cutoff = match (open_deferred, explicit_ephemeral) {
            (Some(a), Some(b)) => Some(if a.tail_messages <= b.tail_messages {
                a
            } else {
                b
            }),
            (a, b) => a.or(b),
        };
        let ephemeral = if let Some(cp) = cutoff {
            prefix.hash = cp.hash;
            let msg_count = tail.messages.values.len() - cp.tail_messages;
            let item_count = tail.items.values.len() - cp.tail_items;
            let source_id_count = tail.source_ids.values.len() - cp.tail_source_ids;
            let mut eph_messages = ResidentVec::default();
            let mut eph_items = ResidentVec::default();
            let mut eph_source_ids = ResidentVec::default();
            if !eph_messages.reserve(&resources, msg_count)
                || !eph_items.reserve(&resources, item_count)
                || !eph_source_ids.reserve(&resources, source_id_count)
            {
                return Ok(None);
            }
            eph_messages
                .values
                .extend(tail.messages.values.drain(cp.tail_messages..));
            eph_items
                .values
                .extend(tail.items.values.drain(cp.tail_items..));
            eph_source_ids
                .values
                .extend(tail.source_ids.values.drain(cp.tail_source_ids..));
            let Some(eph_owner) = resources.try_retain_resident(arc_bytes::<EphemeralTail>())
            else {
                return Ok(None);
            };
            Some(Arc::new(EphemeralTail {
                messages: eph_messages,
                items: eph_items,
                source_ids: eph_source_ids,
                _owner: eph_owner,
            }))
        } else {
            None
        };

        let Some(owner) = resources.try_retain_resident(arc_bytes::<ChatWire>()) else {
            return Ok(None);
        };
        // Existing views are bounded by their own message count. A failed tail
        // never changes the published slices.
        let source_identities: Option<Arc<dyn wire::SourceIdentityLookup>> = {
            let mut log = prefix.store.log.lock().unwrap();
            if log.messages.values.is_empty() {
                *log = tail;
            } else {
                if !log.items.reserve(&resources, tail.items.values.len())
                    || !log.messages.reserve(&resources, tail.messages.values.len())
                    || !log
                        .source_ids
                        .reserve(&resources, tail.source_ids.values.len())
                {
                    return Ok(None);
                }
                log.items.values.append(&mut tail.items.values);
                log.messages.values.append(&mut tail.messages.values);
                log.source_ids.values.append(&mut tail.source_ids.values);
            }
            prefix.items = log.items.values.len();
            prefix.messages = log.messages.values.len();
            prefix.reused_messages = start_message;
            if is_anthropic {
                let mut values = ResidentVec::default();
                let eph_source_ids = ephemeral
                    .as_ref()
                    .map(|eph| eph.source_ids.values.as_slice())
                    .unwrap_or(&[]);
                if !values.reserve(
                    &resources,
                    log.source_ids.values.len() + eph_source_ids.len(),
                ) {
                    return Ok(None);
                }
                values.values.extend_from_slice(&log.source_ids.values);
                values.values.extend_from_slice(eph_source_ids);
                values.values.sort_unstable();
                values.values.dedup();
                let Some(id_owner) =
                    resources.try_retain_resident(arc_bytes::<PrefixSourceIdentities>())
                else {
                    return Ok(None);
                };
                Some(Arc::new(PrefixSourceIdentities {
                    values,
                    _owner: id_owner,
                }))
            } else {
                None
            }
        };
        let (wire_messages, wire_items, identity) = match &ephemeral {
            Some(eph) => (
                prefix.messages + eph.messages.values.len(),
                prefix.items + eph.items.values.len(),
                hex_digest(
                    eph.messages
                        .values
                        .last()
                        .expect("non-empty ephemeral tail")
                        .root,
                ),
            ),
            None => (
                prefix.messages,
                prefix.items,
                hex_digest(prefix.hash.clone().finalize().into()),
            ),
        };
        let source = Arc::new(ChatWire {
            store: prefix.store.clone(),
            messages: wire_messages,
            committed_messages: prefix.messages,
            items: wire_items,
            committed_items: prefix.items,
            ephemeral,
            recipes,
            resources,
            source_identities,
            _owner: owner,
        });
        Ok(Some((prefix, FrozenWire { source, identity })))
    }
}

async fn push_item(
    tail: &mut Log,
    hash: &mut Sha256,
    resources: &ModelPreparationResources,
    budget: &Arc<dyn SourceBudget>,
    message: usize,
    item: super::super::source::SourceItem,
    retain_item_metadata: bool,
) -> Result<bool, ModelError> {
    if item.citation.is_some() {
        return Ok(false);
    }
    let (metadata, metadata_permit) = if retain_item_metadata {
        match item.metadata.clone() {
            Some(wire::WireItemMetadata::Anthropic(meta)) => {
                if meta.document.is_some()
                    || meta.caller.as_ref().is_some_and(|caller| {
                        !matches!(
                            caller.caller,
                            maka_provider_protocol::anthropic::prompt::Caller::Direct
                        )
                    })
                {
                    return Ok(false);
                }
                if let Some(source_id) = &meta.source_id {
                    if !tail.source_ids.reserve(resources, 1) {
                        return Ok(false);
                    }
                    tail.source_ids.values.push(source_id.identity);
                }
                // Detach any TextSource handles so cached wire metadata never
                // retains references into a closed turn's capture arena.
                let meta =
                    if meta.source_id.is_some() || meta.mcp_id.is_some() || meta.caller.is_some() {
                        Arc::new(meta.map_text(|text| {
                            maka_agent_facts::model::prompt_source::source::IdentifiedText {
                            text: maka_agent_facts::model::prompt_source::source::TextSource::new(
                                maka_agent_facts::model::prompt_source::source::SourceBytes::Inline(
                                    Bytes::new(),
                                ),
                                maka_agent_facts::model::prompt_source::source::TextEncoding::Utf8,
                            ),
                            identity: text.identity,
                        }
                        }))
                    } else {
                        meta
                    };
                let Some(meta_bytes) = size_of_val(meta.as_ref())
                    .checked_add(2 * size_of::<usize>())
                    .and_then(|bytes| bytes.checked_add(meta.local_allocation_bytes()))
                else {
                    return Ok(false);
                };
                let Some(permit) = resources.try_retain_resident(meta_bytes) else {
                    return Ok(false);
                };
                (Some(wire::WireItemMetadata::Anthropic(meta)), Some(permit))
            }
            Some(_) => return Ok(false),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    if !tail.items.reserve(resources, 1) {
        return Ok(false);
    }
    let mut pump = ItemPump::new(item);
    let mut bytes = ResidentVec::default();
    hash.update([ITEM_BEGIN]);
    while let Some(part) = pump.read(budget.clone()).await? {
        if !bytes.reserve(resources, part.len()) {
            return Ok(false);
        }
        hash.update(&part);
        bytes.values.extend_from_slice(&part);
    }
    hash.update([ITEM_END]);
    let body = if bytes.values.is_empty() {
        Bytes::new()
    } else {
        let Some(owner) = resources.try_retain_resident(size_of::<ItemBody>() + size_of::<usize>())
        else {
            return Ok(false);
        };
        Bytes::from_owner(ItemBody {
            bytes,
            _owner: owner,
        })
    };
    tail.items.values.push(Item {
        body,
        message,
        metadata,
        _metadata_permit: metadata_permit,
    });
    Ok(true)
}

struct OpenDeferred {
    hash: Sha256,
    tail_messages: usize,
    tail_items: usize,
    tail_source_ids: usize,
}

struct EphemeralTail {
    messages: ResidentVec<MessageEnd>,
    items: ResidentVec<Item>,
    source_ids: ResidentVec<[u8; 32]>,
    _owner: OwnedSemaphorePermit,
}

struct ChatWire {
    store: Arc<Store>,
    messages: usize,
    committed_messages: usize,
    items: usize,
    committed_items: usize,
    ephemeral: Option<Arc<EphemeralTail>>,
    recipes: Arc<dyn MessageSource>,
    resources: ModelPreparationResources,
    source_identities: Option<Arc<dyn wire::SourceIdentityLookup>>,
    _owner: OwnedSemaphorePermit,
}

impl ChatWire {
    fn start(&self, message: usize) -> usize {
        if message >= self.messages {
            return self.items;
        }
        if message >= self.committed_messages {
            return self
                .ephemeral
                .as_ref()
                .expect("ephemeral tail present beyond committed messages")
                .messages
                .values[message - self.committed_messages]
                .start;
        }
        self.store.log.lock().unwrap().messages.values[message].start
    }

    fn cursor(&self, item: usize, metadata_start: usize) -> Box<dyn wire::WireCursor> {
        Box::new(Cursor {
            store: self.store.clone(),
            committed_messages: self.committed_messages,
            committed_items: self.committed_items,
            ephemeral: self.ephemeral.clone(),
            resources: self.resources.clone(),
            work: None,
            budget: None,
            end: self.items,
            item,
            offset: 0,
            metadata: (!self.store.anthropic).then(|| self.recipes.open_metadata(metadata_start)),
        })
    }
}

impl wire::WireSource for ChatWire {
    fn source_identities(&self) -> Option<Arc<dyn wire::SourceIdentityLookup>> {
        self.source_identities.clone()
    }

    fn budget_factory(&self) -> Option<Arc<dyn wire::source::SourceBudgetFactory>> {
        Some(Arc::new(BudgetFactory(self.resources.clone())))
    }

    fn open(&self, start: usize) -> Box<dyn wire::WireCursor> {
        self.cursor(self.start(start), start)
    }

    fn open_at(&self, position: wire::WirePosition) -> Option<Box<dyn wire::WireCursor>> {
        let start = self.start(position.message_index);
        let item = start.checked_add(position.piece_index)?;
        (item < self.start(position.message_index.checked_add(1)?))
            .then(|| self.cursor(item, position.message_index + usize::from(item != start)))
    }

    fn open_metadata(&self, start: usize) -> Option<Box<dyn wire::WireMetadataCursor>> {
        if self.store.anthropic {
            Some(Box::new(AnthropicMetadata {
                store: self.store.clone(),
                committed_messages: self.committed_messages,
                committed_items: self.committed_items,
                ephemeral: self.ephemeral.clone(),
                item: self.start(start),
                end: self.items,
            }))
        } else {
            Some(Box::new(Metadata {
                metadata: self.recipes.open_metadata(start),
            }))
        }
    }

    fn prefix_identity(&self, messages: usize) -> wire::PrefixIdentity<'_> {
        Box::pin(async move {
            Ok(if messages == 0 {
                Some(hex_digest(self.store.initial_root))
            } else if messages > self.messages {
                None
            } else if messages > self.committed_messages {
                Some(hex_digest(
                    self.ephemeral
                        .as_ref()
                        .expect("ephemeral tail present beyond committed messages")
                        .messages
                        .values[messages - self.committed_messages - 1]
                        .root,
                ))
            } else {
                Some(hex_digest(
                    self.store.log.lock().unwrap().messages.values[messages - 1].root,
                ))
            })
        })
    }
}

struct Metadata {
    metadata: Box<dyn RecipeCursor<MessageMetadata>>,
}

impl wire::WireMetadataCursor for Metadata {
    fn next(&mut self) -> wire::NextWireMetadata<'_> {
        Box::pin(async move {
            Ok(self.metadata.next().await.map_err(error)?.map(|metadata| {
                let index = metadata.message_index;
                wire::WireMetadata {
                    position: wire::WirePosition {
                        message_index: index,
                        piece_index: 0,
                    },
                    message_index: index,
                    metadata: wire::WireItemMetadata::Message(metadata),
                }
            }))
        })
    }
}

struct AnthropicMetadata {
    store: Arc<Store>,
    committed_messages: usize,
    committed_items: usize,
    ephemeral: Option<Arc<EphemeralTail>>,
    item: usize,
    end: usize,
}

impl wire::WireMetadataCursor for AnthropicMetadata {
    fn next(&mut self) -> wire::NextWireMetadata<'_> {
        Box::pin(async move {
            loop {
                if self.item >= self.end {
                    return Ok(None);
                }
                let index = self.item;
                self.item += 1;
                let next = if index >= self.committed_items {
                    let eph = self
                        .ephemeral
                        .as_ref()
                        .expect("ephemeral tail present beyond committed items");
                    let entry = &eph.items.values[index - self.committed_items];
                    entry.metadata.clone().map(|metadata| {
                        let start =
                            eph.messages.values[entry.message - self.committed_messages].start;
                        wire::WireMetadata {
                            position: wire::WirePosition {
                                message_index: entry.message,
                                piece_index: index - start,
                            },
                            message_index: entry.message,
                            metadata,
                        }
                    })
                } else {
                    let log = self.store.log.lock().unwrap();
                    let entry = &log.items.values[index];
                    entry.metadata.clone().map(|metadata| {
                        let start = log.messages.values[entry.message].start;
                        wire::WireMetadata {
                            position: wire::WirePosition {
                                message_index: entry.message,
                                piece_index: index - start,
                            },
                            message_index: entry.message,
                            metadata,
                        }
                    })
                };
                if let Some(record) = next {
                    return Ok(Some(record));
                }
            }
        })
    }
}

struct Cursor {
    store: Arc<Store>,
    committed_messages: usize,
    committed_items: usize,
    ephemeral: Option<Arc<EphemeralTail>>,
    resources: ModelPreparationResources,
    work: Option<maka_capabilities::model_preparation::WorkLease>,
    budget: Option<Arc<dyn SourceBudget>>,
    end: usize,
    item: usize,
    offset: usize,
    metadata: Option<Box<dyn RecipeCursor<MessageMetadata>>>,
}

impl wire::WireCursor for Cursor {
    fn budget(&self) -> Option<Arc<dyn SourceBudget>> {
        self.budget.clone()
    }

    fn next(&mut self) -> wire::NextWire<'_> {
        Box::pin(async move {
            if self.item >= self.end {
                self.budget = None;
                self.work = None;
                return Ok(None);
            }
            if self.store.anthropic && self.work.is_none() {
                let work = self.resources.acquire_work().await.map_err(error)?;
                self.budget = Some(work.budget());
                self.work = Some(work);
            }
            let (bytes, end, item_end, message_index, first, item_metadata) = if self.item
                >= self.committed_items
            {
                let eph = self
                    .ephemeral
                    .as_ref()
                    .expect("ephemeral tail present beyond committed items");
                let entry = &eph.items.values[self.item - self.committed_items];
                let end = (self.offset + SLICE_BYTES).min(entry.body.len());
                (
                    entry.body.slice(self.offset..end),
                    end,
                    end == entry.body.len(),
                    entry.message,
                    eph.messages.values[entry.message - self.committed_messages].start == self.item,
                    if self.store.anthropic && self.offset == 0 {
                        entry.metadata.clone()
                    } else {
                        None
                    },
                )
            } else {
                let log = self.store.log.lock().unwrap();
                let entry = &log.items.values[self.item];
                let end = (self.offset + SLICE_BYTES).min(entry.body.len());
                (
                    entry.body.slice(self.offset..end),
                    end,
                    end == entry.body.len(),
                    entry.message,
                    log.messages.values[entry.message].start == self.item,
                    if self.store.anthropic && self.offset == 0 {
                        entry.metadata.clone()
                    } else {
                        None
                    },
                )
            };
            let item_start = self.offset == 0;
            let metadata = if self.store.anthropic {
                item_metadata
            } else if item_start && first {
                match self.metadata.as_mut() {
                    Some(cursor) => cursor
                        .next()
                        .await
                        .map_err(error)?
                        .map(wire::WireItemMetadata::Message),
                    None => None,
                }
            } else {
                None
            };
            if item_end {
                self.item += 1;
                self.offset = 0;
            } else {
                self.offset = end;
            }
            Ok(Some(wire::WireChunk {
                bytes,
                item_start,
                item_end,
                message_index,
                metadata,
            }))
        })
    }
}
