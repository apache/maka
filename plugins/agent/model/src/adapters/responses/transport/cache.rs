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

use super::super::body::RequestBody;
use super::{Result, error};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Connection metadata only: a 32-byte structural digest of the baseline request
/// properties (excluding `previous_response_id`) plus the confirmed response ID.
/// Full replay always comes from the immutable canonical prompt held by RequestBody.
pub(super) struct Baseline {
    properties_digest: [u8; 32],
    pub response_id: Option<String>,
}
pub(super) struct Prepared {
    pub full: RequestBody,
    pub delta: Option<RequestBody>,
    properties_digest: Option<[u8; 32]>,
}
impl Prepared {
    pub fn new(body: RequestBody, baseline: Option<Baseline>) -> Result<Self> {
        let previous = body
            .properties
            .get("previous_response_id")
            .filter(|id| !id.is_null());
        let (delta, digest) = if let Some(previous) = previous {
            let Some(baseline) =
                baseline.filter(|baseline| previous.as_str() == baseline.response_id.as_deref())
            else {
                return Err(error("Responses continuation has no confirmed baseline"));
            };
            let digest = properties_digest(&body.properties);
            let delta = (digest == baseline.properties_digest).then(|| body.clone());
            (delta, Some(digest))
        } else {
            (None, None)
        };
        Ok(Self {
            full: body.full(),
            delta,
            properties_digest: digest,
        })
    }
    pub fn cache(self) -> Baseline {
        Baseline {
            properties_digest: self
                .properties_digest
                .unwrap_or_else(|| properties_digest(&self.full.properties)),
            response_id: None,
        }
    }
}
impl Baseline {
    pub fn complete(mut self, response: &Value) -> Option<Self> {
        self.response_id = Some(
            response["id"]
                .as_str()
                .filter(|id| !id.is_empty())?
                .to_owned(),
        );
        Some(self)
    }
}

fn properties_digest(body: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    if let Some(object) = body.as_object() {
        let mut entries: Vec<(&str, &Value)> = object
            .iter()
            .filter(|(key, _)| key.as_str() != "previous_response_id")
            .map(|(key, value)| (key.as_str(), value))
            .collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        hasher.update((entries.len() as u64).to_le_bytes());
        for (key, value) in entries {
            hash_str(&mut hasher, key);
            hash_value(&mut hasher, value);
        }
    } else {
        hash_value(&mut hasher, body);
    }
    hasher.finalize().into()
}

fn hash_str(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

fn hash_value(hasher: &mut Sha256, value: &Value) {
    match value {
        Value::Null => hasher.update([0]),
        Value::Bool(flag) => hasher.update([1, u8::from(*flag)]),
        Value::Number(number) => {
            hasher.update([2]);
            hash_str(hasher, &number.to_string());
        }
        Value::String(text) => {
            hasher.update([3]);
            hash_str(hasher, text);
        }
        Value::Array(items) => {
            hasher.update([4]);
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                hash_value(hasher, item);
            }
        }
        Value::Object(map) => {
            hasher.update([5]);
            let mut entries: Vec<(&str, &Value)> = map
                .iter()
                .map(|(key, value)| (key.as_str(), value))
                .collect();
            entries.sort_unstable_by_key(|(key, _)| *key);
            hasher.update((entries.len() as u64).to_le_bytes());
            for (key, value) in entries {
                hash_str(hasher, key);
                hash_value(hasher, value);
            }
        }
    }
}
