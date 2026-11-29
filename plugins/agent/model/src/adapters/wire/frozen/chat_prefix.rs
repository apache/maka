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

//! Bounded, append-only storage for already encoded text Chat items.
use super::{
    BudgetFactory, FrozenWire, ITEM_BEGIN, ITEM_END, ItemPump, MESSAGE_BEGIN, MESSAGE_END,
    WireEncoding, WireOptions, chat_source, error, hex_digest, initial_hash, wire,
};
use crate::{ModelError, ModelPreparationResources};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio::sync::OwnedSemaphorePermit;
use wire::source::{MessageMetadata, MessageSource, RecipeCursor};

const SLICE_BYTES: usize = 32 * 1024;

pub struct ChatWirePrefix {
    store: Arc<Store>,
    messages: usize,
    items: usize,
    hash: Sha256,
}

struct Store {
    log: Mutex<Log>,
    initial_root: [u8; 32],
    codec: Arc<str>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Default)]
struct Log {
    messages: ResidentVec<MessageEnd>,
    items: ResidentVec<Item>,
}
struct MessageEnd {
    start: usize,
    root: [u8; 32],
}
struct Item {
    body: Bytes,
    message: usize,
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

    /// The caller proves that the new text recipes begin with the identical
    /// logical prefix. Only the suffix opens recipes or visits the Chat codec.
    pub async fn prepare(
        encoding: &WireEncoding,
        recipes: Arc<dyn MessageSource>,
        resources: ModelPreparationResources,
        prior: Option<Self>,
    ) -> Result<Option<(Self, FrozenWire)>, ModelError> {
        let WireOptions::Chat(options) = encoding.options.as_ref() else {
            return Ok(None);
        };
        let mut prefix = if let Some(prior) = prior {
            if prior.store.codec.as_ref() != encoding.codec() || prior.messages >= recipes.len() {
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
                    _permit: permit,
                }),
                messages: 0,
                items: 0,
                hash: initial_hash(encoding),
            }
        };
        let Some(work) = resources.try_acquire_work().map_err(error)? else {
            return Ok(None);
        };
        let budget = work.budget();
        let mut cursor = recipes.open(prefix.messages);
        let mut compiler = chat_source::Compiler::new(options, encoding.language);
        let mut tail = Log::default();
        for message in prefix.messages..recipes.len() {
            tokio::task::coop::consume_budget().await;
            let recipe =
                cursor.next().await.map_err(error)?.ok_or_else(|| {
                    ModelError::Adapter("truncated message recipe directory".into())
                })?;
            if !tail.messages.reserve(&resources, 1) {
                return Ok(None);
            }
            let start = prefix.items + tail.items.values.len();
            prefix.hash.update([MESSAGE_BEGIN]);
            // With no media there is nothing deferred to the following role.
            let mut encoded = compiler.open(recipe, true, budget.clone());
            while let Some(item) = encoded.next().await? {
                if !tail.items.reserve(&resources, 1) {
                    return Ok(None);
                }
                let mut pump = ItemPump::new(item);
                let mut bytes = ResidentVec::default();
                prefix.hash.update([ITEM_BEGIN]);
                while let Some(part) = pump.read(budget.clone()).await? {
                    if !bytes.reserve(&resources, part.len()) {
                        return Ok(None);
                    }
                    prefix.hash.update(&part);
                    bytes.values.extend_from_slice(&part);
                }
                prefix.hash.update([ITEM_END]);
                let body = if bytes.values.is_empty() {
                    Bytes::new()
                } else {
                    let Some(owner) =
                        resources.try_retain_resident(size_of::<ItemBody>() + size_of::<usize>())
                    else {
                        return Ok(None);
                    };
                    Bytes::from_owner(ItemBody {
                        bytes,
                        _owner: owner,
                    })
                };
                tail.items.values.push(Item { body, message });
            }
            if start == prefix.items + tail.items.values.len() {
                if !tail.items.reserve(&resources, 1) {
                    return Ok(None);
                }
                prefix.hash.update([ITEM_BEGIN, ITEM_END]);
                tail.items.values.push(Item {
                    body: Bytes::new(),
                    message,
                });
            }
            prefix.hash.update([MESSAGE_END]);
            tail.messages.values.push(MessageEnd {
                start,
                root: prefix.hash.clone().finalize().into(),
            });
        }

        let Some(owner) = resources.try_retain_resident(arc_bytes::<ChatWire>()) else {
            return Ok(None);
        };
        // Existing views are bounded by their own message count. A failed tail
        // never changes the published slices.
        {
            let mut log = prefix.store.log.lock().unwrap();
            if log.messages.values.is_empty() {
                *log = tail;
            } else {
                if !log.items.reserve(&resources, tail.items.values.len())
                    || !log.messages.reserve(&resources, tail.messages.values.len())
                {
                    return Ok(None);
                }
                log.items.values.append(&mut tail.items.values);
                log.messages.values.append(&mut tail.messages.values);
            }
            prefix.items = log.items.values.len();
            prefix.messages = log.messages.values.len();
        }
        let identity = hex_digest(prefix.hash.clone().finalize().into());
        let source = Arc::new(ChatWire {
            store: prefix.store.clone(),
            messages: prefix.messages,
            items: prefix.items,
            recipes,
            resources,
            _owner: owner,
        });
        Ok(Some((prefix, FrozenWire { source, identity })))
    }
}

struct ChatWire {
    store: Arc<Store>,
    messages: usize,
    items: usize,
    recipes: Arc<dyn MessageSource>,
    resources: ModelPreparationResources,
    _owner: OwnedSemaphorePermit,
}

impl ChatWire {
    fn start(&self, message: usize) -> usize {
        if message >= self.messages {
            return self.items;
        }
        self.store.log.lock().unwrap().messages.values[message].start
    }

    fn cursor(&self, item: usize, metadata_start: usize) -> Box<dyn wire::WireCursor> {
        Box::new(Cursor {
            store: self.store.clone(),
            end: self.items,
            item,
            offset: 0,
            metadata: self.recipes.open_metadata(metadata_start),
        })
    }
}

impl wire::WireSource for ChatWire {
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
        Some(Box::new(Metadata {
            metadata: self.recipes.open_metadata(start),
        }))
    }

    fn prefix_identity(&self, messages: usize) -> wire::PrefixIdentity<'_> {
        Box::pin(async move {
            Ok(if messages == 0 {
                Some(hex_digest(self.store.initial_root))
            } else if messages <= self.messages {
                Some(hex_digest(
                    self.store.log.lock().unwrap().messages.values[messages - 1].root,
                ))
            } else {
                None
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

struct Cursor {
    store: Arc<Store>,
    end: usize,
    item: usize,
    offset: usize,
    metadata: Box<dyn RecipeCursor<MessageMetadata>>,
}

impl wire::WireCursor for Cursor {
    fn next(&mut self) -> wire::NextWire<'_> {
        Box::pin(async move {
            if self.item == self.end {
                return Ok(None);
            }
            let (bytes, end, item_end, message_index, first) = {
                let log = self.store.log.lock().unwrap();
                let entry = &log.items.values[self.item];
                let end = (self.offset + SLICE_BYTES).min(entry.body.len());
                (
                    entry.body.slice(self.offset..end),
                    end,
                    end == entry.body.len(),
                    entry.message,
                    log.messages.values[entry.message].start == self.item,
                )
            };
            let item_start = self.offset == 0;
            let metadata = if item_start && first {
                self.metadata
                    .next()
                    .await
                    .map_err(error)?
                    .map(wire::WireItemMetadata::Message)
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
