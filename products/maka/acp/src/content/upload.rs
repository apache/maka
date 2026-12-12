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

use super::{Client, Prepared, active, artifact};
use maka_agent_api::contract::AttachmentUploadResult;
use maka_capabilities::call::Attachments;
use maka_capabilities::call::ReadResource;
use maka_plugin_core::contract::{ResourceType, binary_resource_type};
use serde_json::{Value, json};
use std::{ops::Range, sync::Arc};
use tokio_util::sync::CancellationToken;
enum Payload {
    Bytes(Vec<u8>),
    File(super::io::ValidatedFile),
}
impl ReadResource for Payload {
    fn resource_type(&self) -> ResourceType {
        binary_resource_type()
    }
    fn bytes(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::File(file) => file.bytes,
        }
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        match self {
            Self::Bytes(bytes) => bytes
                .get(range)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "Attachment read exceeds immutable payload".into()),
            Self::File(file) => file.read_range(range),
        }
    }
}
pub(super) async fn publish(
    client: &Client,
    session: &str,
    item: Prepared,
    cancel: &CancellationToken,
) -> Result<String, crate::Error> {
    active(cancel)?;
    let (bytes, digest, payload) = match item.data {
        super::PreparedData::Bytes(bytes) => {
            let len = bytes.len();
            let digest = artifact::content_digest(&bytes);
            (len, digest, Payload::Bytes(bytes))
        }
        super::PreparedData::File(file) => {
            let len = file.bytes;
            let digest = file.digest.clone();
            (len, digest, Payload::File(file))
        }
    };
    let input = json!({"sessionId":session,"name":item.name,"bytes":bytes,"digest":digest});
    let resources: Attachments =
        [("file".into(), Arc::new(payload) as Arc<dyn ReadResource>)].into();
    // Await the original confirmation even if ACP cancellation arrives during upload.
    match client
        .mutate("agent", "uploadAttachment", input, resources)
        .await?
    {
        AttachmentUploadResult::Uploaded { attachment } if attachment.session_id == session => {
            Ok(attachment.id)
        }
        _ => Err("Host rejected the attachment upload".into()),
    }
}
