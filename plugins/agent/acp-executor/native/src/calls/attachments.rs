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

use maka_agent_api::executor::AttachmentMetadata;
use maka_capabilities::call::{ReadResource, ResourceEncoding};
use maka_external_agent::ports::PromptAttachment;
use std::{ops::Range, sync::Arc};

pub(super) fn read(
    resource: Option<Arc<dyn ReadResource>>,
) -> Result<Vec<PromptAttachment>, String> {
    let Some(resource) = resource else {
        return Ok(Vec::new());
    };
    if resource.resource_type() != maka_plugin_core::contract::binary_resource_type()
        || resource.encoding() != ResourceEncoding::Bytes
    {
        return Err("ACP attachment descriptor is invalid".into());
    }
    let manifest: Vec<AttachmentMetadata> = serde_json::from_value(resource.metadata())
        .map_err(|_| "ACP attachment metadata is invalid")?;
    let mut end = 0usize;
    let mut attachments = Vec::with_capacity(manifest.len());
    for metadata in manifest {
        let start = end;
        let length =
            usize::try_from(metadata.bytes).map_err(|_| "ACP attachment length is invalid")?;
        end = end
            .checked_add(length)
            .filter(|end| *end <= resource.bytes())
            .ok_or("ACP attachment descriptor is invalid")?;
        attachments.push(PromptAttachment {
            name: metadata.name.clone(),
            mime_type: metadata.mime_type.clone(),
            resource: Arc::new(Attachment {
                parent: resource.clone(),
                start,
                length,
                metadata,
            }),
        });
    }
    if end != resource.bytes() {
        return Err("ACP attachment descriptor is invalid".into());
    }
    Ok(attachments)
}

// The immutable bytes stay shared. Permits remain under the original request
// Context/Scope custody, which the ACP driver retains through cleanup.
struct Attachment {
    parent: Arc<dyn ReadResource>,
    start: usize,
    length: usize,
    metadata: AttachmentMetadata,
}
impl ReadResource for Attachment {
    fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
        self.parent.resource_type()
    }
    fn bytes(&self) -> usize {
        self.length
    }
    fn metadata(&self) -> serde_json::Value {
        serde_json::json!(self.metadata)
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        if range.start > range.end || range.end > self.length {
            return Err("ACP attachment range is invalid".into());
        }
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let start = self
            .start
            .checked_add(range.start)
            .ok_or("ACP attachment range is invalid")?;
        let end = self
            .start
            .checked_add(range.end)
            .ok_or("ACP attachment range is invalid")?;
        self.parent.read(start..end)
    }
}
