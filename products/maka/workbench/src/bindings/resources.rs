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

use maka_capabilities::call::{Attachments, ReadResource, ResourceEncoding};
use maka_plugin_core::contract::{ResourceType, binary_resource_type, text_resource_type};
use serde_json::{Value, json};
use std::{ops::Range, sync::Arc};

pub(super) fn settings(
    endpoint: &str,
    method: &str,
    input: &Value,
    secret: Option<String>,
) -> Result<Attachments, String> {
    let (slot, required, error) = match (endpoint, method) {
        ("web", "saveKey") => ("secret", true, "web.saveKey requires a secret"),
        ("agent", "saveGitHubToken") => ("secret", true, "agent.saveGitHubToken requires a secret"),
        ("decisions_api", "credential") => (
            "secret",
            match input.get("change").and_then(Value::as_str) {
                Some("replace") => true,
                Some("remove") => false,
                _ => return Err("decisions_api credential action is invalid".into()),
            },
            "decisions_api.credential accepts a required secret only when replacing a credential",
        ),
        ("settings", "updateNetwork") => (
            "secret",
            match input.get("credential").and_then(Value::as_str) {
                Some("replace") => true,
                Some("keep" | "delete") => false,
                _ => return Err("settings network credential action is invalid".into()),
            },
            "settings.updateNetwork accepts a required secret only when replacing its credential",
        ),
        ("settings", "channelSave") => (
            "secret",
            match input.get("credential").and_then(Value::as_str) {
                Some("replace") => true,
                Some("keep" | "delete") => false,
                _ => return Err("settings channel credential action is invalid".into()),
            },
            "settings.channelSave accepts a required secret only when replacing its credential",
        ),
        ("settings", "connectModelShare") => (
            "ticket",
            true,
            "settings.connectModelShare requires a ticket",
        ),
        _ => (
            "secret",
            endpoint == "settings" && matches!(method, "saveCredential" | "saveUsageCredential"),
            "only Settings credential or model share connect mutations accept a required resource",
        ),
    };
    match (required, secret) {
        (true, Some(secret)) => Ok(text(slot, secret)),
        (false, None) => Ok(Attachments::new()),
        _ => Err(error.into()),
    }
}

pub(super) fn text(slot: &str, value: String) -> Attachments {
    Attachments::from([(slot.into(), Arc::new(Text(value)) as Arc<dyn ReadResource>)])
}

pub(super) fn binary(slot: &str, bytes: Vec<u8>) -> Attachments {
    Attachments::from([(
        slot.into(),
        Arc::new(Binary(bytes)) as Arc<dyn ReadResource>,
    )])
}

struct Binary(Vec<u8>);
impl ReadResource for Binary {
    fn encoding(&self) -> ResourceEncoding {
        ResourceEncoding::Bytes
    }
    fn resource_type(&self) -> ResourceType {
        binary_resource_type()
    }
    fn bytes(&self) -> usize {
        self.0.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        self.0
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "binary resource range out of bounds".into())
    }
}

struct Text(String);
impl ReadResource for Text {
    fn encoding(&self) -> ResourceEncoding {
        ResourceEncoding::Utf8
    }
    fn resource_type(&self) -> ResourceType {
        text_resource_type()
    }
    fn bytes(&self) -> usize {
        self.0.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        self.0
            .get(range)
            .map(|text| text.as_bytes().to_vec())
            .ok_or_else(|| "text resource range is not on UTF-8 boundaries".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_token_requires_a_secret_only_on_save() {
        let input = json!({ "host": "github.com" });
        let secret = "test-token";
        let saved = settings("agent", "saveGitHubToken", &input, Some(secret.into())).unwrap();
        assert_eq!(saved.len(), 1);
        let resource = saved.get("secret").unwrap();
        assert_eq!(resource.resource_type(), text_resource_type());
        assert_eq!(resource.encoding(), ResourceEncoding::Utf8);
        assert_eq!(
            resource.read(0..resource.bytes()).unwrap(),
            secret.as_bytes()
        );

        assert!(settings("agent", "saveGitHubToken", &input, None).is_err());
        assert!(settings("agent", "deleteGitHubToken", &input, Some(secret.into())).is_err());
        let deleted = settings("agent", "deleteGitHubToken", &input, None).unwrap();
        assert!(deleted.is_empty());
    }

    #[test]
    fn channel_save_requires_secret_only_on_replace() {
        let replaced = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "replace" }),
            Some("channel-bot-secret".into()),
        )
        .expect("replace with secret should succeed");
        let resource = replaced.get("secret").expect("secret attachment present");
        assert_eq!(
            resource.read(0..resource.bytes()).unwrap(),
            b"channel-bot-secret"
        );

        let missing = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "replace" }),
            None,
        );
        assert!(missing.is_err());

        let kept = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "keep" }),
            None,
        )
        .expect("keep without secret should succeed");
        assert!(kept.is_empty());

        let deleted = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "delete" }),
            None,
        )
        .expect("delete without secret should succeed");
        assert!(deleted.is_empty());

        let rejected_keep = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "keep" }),
            Some("unexpected".into()),
        );
        assert!(rejected_keep.is_err());

        let rejected_delete = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "delete" }),
            Some("unexpected".into()),
        );
        assert!(rejected_delete.is_err());

        let invalid = settings(
            "settings",
            "channelSave",
            &json!({ "credential": "bogus" }),
            None,
        );
        assert!(invalid.is_err());
    }

    #[test]
    fn connect_model_share_attaches_ticket_slot() {
        let attached = settings(
            "settings",
            "connectModelShare",
            &json!({}),
            Some("maka://model/test-ticket".into()),
        )
        .expect("connectModelShare with ticket should succeed");
        assert!(attached.get("secret").is_none());
        let resource = attached.get("ticket").expect("ticket attachment present");
        assert_eq!(
            resource.read(0..resource.bytes()).unwrap(),
            b"maka://model/test-ticket"
        );

        let missing = settings("settings", "connectModelShare", &json!({}), None);
        assert!(missing.is_err());

        let rejected = settings(
            "settings",
            "createModelShareInvite",
            &json!({}),
            Some("unexpected".into()),
        );
        assert!(rejected.is_err());
    }
}
