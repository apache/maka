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

// Allows the full 200-round history while bounding both payload and index
// allocations. Reserve headroom for Vec growth and simultaneous tail assembly.
const MAX_BYTES: u32 = 2 * 1024 * 1024;
const MESSAGE_BYTES: usize = 6 * size_of::<MessageEnd>();
const ITEM_BYTES: usize = 6 * size_of::<Item>() + 64;
const SLICE_BYTES: usize = 32 * 1024;

pub struct ChatWirePrefix {
    store: Arc<Store>,
    codec: Arc<str>,
    messages: usize,
    items: usize,
    used: usize,
    hash: Sha256,
}

struct Store {
    log: Mutex<Log>,
    initial_root: [u8; 32],
    _permit: OwnedSemaphorePermit,
}

#[derive(Default)]
struct Log {
    messages: Vec<MessageEnd>,
    items: Vec<Item>,
}
struct MessageEnd {
    start: usize,
    root: [u8; 32],
}
struct Item {
    bytes: Bytes,
    message: usize,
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
            if prior.codec.as_ref() != encoding.codec() || prior.messages >= recipes.len() {
                return Ok(None);
            }
            prior
        } else {
            let Some(permit) = resources.try_reserve_wire_prefix(MAX_BYTES) else {
                return Ok(None);
            };
            Self {
                store: Arc::new(Store {
                    log: Mutex::new(Log::default()),
                    initial_root: initial_hash(encoding).finalize().into(),
                    _permit: permit,
                }),
                codec: encoding.codec.clone(),
                messages: 0,
                items: 0,
                used: 4096,
                hash: initial_hash(encoding),
            }
        };
        let work = resources.acquire_work().await.map_err(error)?;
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
            if !charge(&mut prefix.used, MESSAGE_BYTES) {
                return Ok(None);
            }
            let start = prefix.items + tail.items.len();
            prefix.hash.update([MESSAGE_BEGIN]);
            // With no media there is nothing deferred to the following role.
            let mut encoded = compiler.open(recipe, true, budget.clone());
            while let Some(item) = encoded.next().await? {
                if !charge(&mut prefix.used, ITEM_BYTES) {
                    return Ok(None);
                }
                let mut pump = ItemPump::new(item);
                let mut bytes = Vec::new();
                prefix.hash.update([ITEM_BEGIN]);
                while let Some(part) = pump.read(budget.clone()).await? {
                    if !charge(&mut prefix.used, 3 * part.len()) {
                        return Ok(None);
                    }
                    prefix.hash.update(&part);
                    bytes.extend_from_slice(&part);
                }
                prefix.hash.update([ITEM_END]);
                tail.items.push(Item {
                    bytes: bytes.into(),
                    message,
                });
            }
            if start == prefix.items + tail.items.len() {
                if !charge(&mut prefix.used, ITEM_BYTES) {
                    return Ok(None);
                }
                prefix.hash.update([ITEM_BEGIN, ITEM_END]);
                tail.items.push(Item {
                    bytes: Bytes::new(),
                    message,
                });
            }
            prefix.hash.update([MESSAGE_END]);
            tail.messages.push(MessageEnd {
                start,
                root: prefix.hash.clone().finalize().into(),
            });
        }

        // Cancellation or a codec error before this point leaves the published
        // slices intact. Existing views are bounded by their own message count.
        {
            let mut log = prefix.store.log.lock().unwrap();
            log.items.append(&mut tail.items);
            log.messages.append(&mut tail.messages);
            prefix.items = log.items.len();
            prefix.messages = log.messages.len();
        }
        let identity = hex_digest(prefix.hash.clone().finalize().into());
        let source = Arc::new(ChatWire {
            store: prefix.store.clone(),
            messages: prefix.messages,
            items: prefix.items,
            recipes,
            resources,
        });
        Ok(Some((prefix, FrozenWire { source, identity })))
    }
}

fn charge(used: &mut usize, bytes: usize) -> bool {
    *used += bytes;
    *used <= MAX_BYTES as usize
}

struct ChatWire {
    store: Arc<Store>,
    messages: usize,
    items: usize,
    recipes: Arc<dyn MessageSource>,
    resources: ModelPreparationResources,
}

impl ChatWire {
    fn start(&self, message: usize) -> usize {
        if message >= self.messages {
            return self.items;
        }
        self.store.log.lock().unwrap().messages[message].start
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
                    self.store.log.lock().unwrap().messages[messages - 1].root,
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

struct Payload {
    _store: Arc<Store>,
    bytes: Bytes,
}

impl AsRef<[u8]> for Payload {
    fn as_ref(&self) -> &[u8] {
        self.bytes.as_ref()
    }
}

impl wire::WireCursor for Cursor {
    fn next(&mut self) -> wire::NextWire<'_> {
        Box::pin(async move {
            if self.item == self.end {
                return Ok(None);
            }
            let (bytes, message_index, first) = {
                let log = self.store.log.lock().unwrap();
                let entry = &log.items[self.item];
                (
                    entry.bytes.clone(),
                    entry.message,
                    log.messages[entry.message].start == self.item,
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
            let end = (self.offset + SLICE_BYTES).min(bytes.len());
            let item_end = end == bytes.len();
            let bytes = Bytes::from_owner(Payload {
                _store: self.store.clone(),
                bytes: bytes.slice(self.offset..end),
            });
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
