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

//! Immutable logical directory. Entries contain sources, never history bodies.

use maka_agent_facts::{
    context::PreparedContextBreakdown,
    model::prompt_source::source::{
        IdentifiedText, MessageMetadata, MessageRecipe, MessageRole, MessageSource, NextRecipe,
        RecipeCursor, RecipeSource,
    },
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// A message's decisions and content commitment are fixed before publication.
#[derive(Clone)]
pub(crate) struct MessageDescriptor {
    pub recipe: MessageRecipe,
    pub role: MessageRole,
    pub last_is_tool_result: bool,
    pub is_native_checkpoint: bool,
    pub local_tool_names: Arc<dyn RecipeSource<IdentifiedText>>,
    pub settled_tool_call_ids: Arc<dyn RecipeSource<IdentifiedText>>,
    pub breakdown: PreparedContextBreakdown,
    pub commitment: [u8; 32],
    pub logical_identity: Arc<str>,
}

/// One flat directory owns its allocation charge and original source custody.
/// It never points at a prior directory or retains an idle cache entry.
#[derive(Clone)]
pub(crate) struct FrozenDirectory(Arc<Directory>);
struct Directory {
    messages: Box<[MessageDescriptor]>,
    identity: [u8; 32],
    totals: PreparedContextBreakdown,
    _owner: Box<dyn Send + Sync>,
}

impl FrozenDirectory {
    pub fn fixed_metadata_bytes() -> usize {
        2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<Directory>()
            + std::mem::size_of::<Arc<dyn Send + Sync>>()
    }

    pub fn new(messages: Vec<MessageDescriptor>, owner: impl Send + Sync + 'static) -> Self {
        let mut totals = PreparedContextBreakdown::default();
        let mut hash = Sha256::new();
        hash.update(b"maka.logical-prefix\0");
        for message in &messages {
            totals.accumulate(&message.breakdown);
            hash.update(message.commitment);
        }
        Self(Arc::new(Directory {
            messages: messages.into_boxed_slice(),
            identity: hash.finalize().into(),
            totals,
            _owner: Box::new(owner),
        }))
    }

    pub fn breakdown(&self) -> &PreparedContextBreakdown {
        &self.0.totals
    }
    pub fn identity(&self) -> String {
        hex::encode(self.0.identity)
    }
}
impl RecipeSource<MessageRecipe> for FrozenDirectory {
    fn len(&self) -> usize {
        self.0.messages.len()
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<MessageRecipe>> {
        Box::new(Cursor {
            directory: self.clone(),
            position: start,
        })
    }
}
impl MessageSource for FrozenDirectory {
    fn open_metadata(&self, start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
        Box::new(MetadataCursor {
            directory: self.clone(),
            position: start,
        })
    }
}
struct MetadataCursor {
    directory: FrozenDirectory,
    position: usize,
}
impl RecipeCursor<MessageMetadata> for MetadataCursor {
    fn next(&mut self) -> NextRecipe<'_, MessageMetadata> {
        Box::pin(async move {
            let Some(message) = self.directory.0.messages.get(self.position) else {
                return Ok(None);
            };
            let result = MessageMetadata {
                is_pinned_memory: message.recipe.is_pinned_memory(),
                message_index: self.position,
                logical_identity: message.logical_identity.clone(),
                role: message.role,
                settled_tool_call_ids: message.settled_tool_call_ids.clone(),
                local_tool_names: message.local_tool_names.clone(),
                last_is_tool_result: message.last_is_tool_result,
                is_native_checkpoint: message.is_native_checkpoint,
            };
            self.position += 1;
            Ok(Some(result))
        })
    }
}

/// Indexed part directory sharing the request's allocation owner.
#[derive(Clone)]
pub(crate) struct Items<T> {
    entries: Arc<[T]>,
    _owner: Arc<dyn Send + Sync>,
}
impl<T> Items<T> {
    pub fn new(entries: Vec<T>, owner: Arc<dyn Send + Sync>) -> Self {
        Self {
            entries: entries.into(),
            _owner: owner,
        }
    }
}
impl<T: Clone + Send + Sync + 'static> RecipeSource<T> for Items<T> {
    fn len(&self) -> usize {
        self.entries.len()
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<T>> {
        Box::new(ItemsCursor {
            items: self.clone(),
            position: start,
        })
    }
}
struct ItemsCursor<T> {
    items: Items<T>,
    position: usize,
}
impl<T: Clone + Send + Sync + 'static> RecipeCursor<T> for ItemsCursor<T> {
    fn next(&mut self) -> NextRecipe<'_, T> {
        Box::pin(async move {
            let result = self.items.entries.get(self.position).cloned();
            self.position += usize::from(result.is_some());
            Ok(result)
        })
    }
}

struct Cursor {
    directory: FrozenDirectory,
    position: usize,
}
impl RecipeCursor<MessageRecipe> for Cursor {
    fn next(&mut self) -> NextRecipe<'_, MessageRecipe> {
        Box::pin(async move {
            let message = self.directory.0.messages.get(self.position);
            self.position += usize::from(message.is_some());
            Ok(message.map(|message| message.recipe.clone()))
        })
    }
}
