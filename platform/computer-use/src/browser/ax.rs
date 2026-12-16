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

use super::{DomElement, failed};
use maka_agent_facts::tools::ToolError;
use std::collections::HashMap;
// Indices identify nodes, not their current row positions. Removed indices
// cannot acquire a new meaning, including after navigation or reconnection.
#[derive(Default)]
pub(super) struct Projection {
    document: String,
    indices: HashMap<String, u64>,
    next: u64,
}

impl Projection {
    pub(super) fn begin_dom(&mut self, document: &str) {
        if self.document != document {
            self.document = document.into();
            self.indices.clear();
        }
        if self
            .indices
            .keys()
            .filter(|key| key.starts_with("dom-cua:"))
            .count()
            > 5_000
        {
            self.indices.retain(|key, _| !key.starts_with("dom-cua:"));
        }
    }
    pub(super) fn dom_reference(
        &mut self,
        document: &str,
        element: &DomElement,
    ) -> Result<u64, ToolError> {
        if self.document != document {
            self.document = document.into();
            self.indices.clear();
        }
        let frame = element
            .frame
            .as_ref()
            .ok_or_else(|| failed("DOM node lacks its frame identity"))?;
        let key = format!("dom-cua:{}:{}:{}", frame.id, frame.loader, element.backend);
        if let Some(index) = self.indices.get(&key) {
            return Ok(*index);
        }
        // DOM CUA exposes nonempty decimal strings; retain the one existing
        // monotonic allocator so a retired AX/DOM reference cannot alias.
        self.next = self.next.max(1);
        let index = self.next;
        self.next = index
            .checked_add(1)
            .filter(|next| *next <= 9_007_199_254_740_991)
            .ok_or_else(|| failed("browser reference index limit reached"))?;
        self.indices.insert(key, index);
        Ok(index)
    }
}
