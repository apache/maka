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

use crate::{
    archive::ToolResultAddress, attachment::ATTACHMENT_RESOURCE_PREFIX, history::HistoryRowAddress,
    interaction::entity_id,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use maka_plugin_core::shell_result::RESOURCE_REF_PREFIX;

const IMPORTED_TOOL_RESULT_PREFIX: &str = "maka://history/tool-result/";
pub const SESSION_RESOURCE_PREFIX: &str = "maka://session/";
const ROOT_RESOURCE_PREFIX: &str = "maka://root/";
const SESSION_TOOL_RESULT_SEGMENT: &str = "tool-results/";
const SESSION_IMPORTED_TOOL_RESULT_SEGMENT: &str = "imported-tool-results/";
const SESSION_ATTACHMENT_SEGMENT: &str = "attachments/";
const SESSION_THROUGH_QUERY_PREFIX: &str = "through=";
const MAX_SAFE_THROUGH: u64 = (1 << 53) - 1;
const QUALIFIED_SESSION_PATH: &str = "session/";
const UNSUPPORTED_ROOT_RESOURCE: &str =
    "Root-qualified resources must be a Session, Session tool result, or Session attachment";

fn encode_imported_address(address: &HistoryRowAddress) -> Result<String, &'static str> {
    if !matches!(address, HistoryRowAddress::Imported { .. }) {
        return Err("Tool-result history addresses must identify an imported part");
    }
    address.validate()?;
    let bytes = serde_json::to_vec(address).map_err(|_| "Invalid imported tool-result address")?;
    let encoded_len = base64::encoded_len(bytes.len(), false)
        .ok_or("Imported tool-result address length overflow")?;
    let mut out = String::with_capacity(encoded_len);
    URL_SAFE_NO_PAD.encode_string(bytes, &mut out);
    Ok(out)
}

fn decode_imported_address(encoded: &str) -> Result<HistoryRowAddress, &'static str> {
    let invalid = "Invalid imported tool-result address";
    if encoded.is_empty() {
        return Err(invalid);
    }
    let capacity = encoded
        .len()
        .checked_div(4)
        .and_then(|length| length.checked_mul(3))
        .and_then(|length| length.checked_add(3))
        .ok_or(invalid)?;
    let mut bytes = vec![0; capacity];
    let length = URL_SAFE_NO_PAD
        .decode_slice(encoded, &mut bytes)
        .map_err(|_| invalid)?;
    let address: HistoryRowAddress =
        serde_json::from_slice(&bytes[..length]).map_err(|_| invalid)?;
    if encode_imported_address(&address)? != encoded {
        return Err(invalid);
    }
    Ok(address)
}

/// Only an address within a caller's actual source tree, never read authority.
pub fn imported_tool_result_path(address: &HistoryRowAddress) -> Result<String, &'static str> {
    let encoded = encode_imported_address(address)?;
    Ok(format!("{IMPORTED_TOOL_RESULT_PREFIX}{encoded}"))
}

pub fn parse_imported_tool_result_path(
    path: &str,
) -> Result<Option<HistoryRowAddress>, &'static str> {
    let Some(encoded) = path.strip_prefix(IMPORTED_TOOL_RESULT_PREFIX) else {
        return Ok(None);
    };
    decode_imported_address(encoded).map(Some)
}

/// A Session resource locator; resolving it never grants access to its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceAddress {
    RootSession(QualifiedResourceAddress),
    Attachment(String),
    Task(String),
    ToolResult(String),
    Session {
        session_id: String,
        through: Option<u64>,
        before: Option<String>,
    },
    SessionToolResult {
        session_id: String,
        event_id: String,
    },
    SessionImportedToolResult {
        session_id: String,
        address: HistoryRowAddress,
    },
    SessionAttachment {
        session_id: String,
        attachment_id: String,
    },
}

/// A Session resource that explicitly names its owning Root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualifiedResourceAddress {
    root_id: String,
    resource: Box<ResourceAddress>,
}

impl QualifiedResourceAddress {
    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    pub fn into_parts(self) -> (String, ResourceAddress) {
        (self.root_id, *self.resource)
    }
}

impl ResourceAddress {
    /// Ordinary filesystem paths have no resource address.
    pub fn parse(path: &str) -> Result<Option<Self>, &'static str> {
        if path.starts_with("archive:") || path.starts_with("maka://runtime/tool-results/") {
            return ToolResultAddress::parse(path)
                .map(|address| Some(Self::ToolResult(address.event_id().to_owned())));
        }
        if let Some(rest) = path.strip_prefix(ROOT_RESOURCE_PREFIX) {
            let (root_id, resource) = rest.split_once('/').ok_or(UNSUPPORTED_ROOT_RESOURCE)?;
            entity_id(root_id).map_err(|_| "Invalid resource Root ID")?;
            let resource = resource
                .strip_prefix(QUALIFIED_SESSION_PATH)
                .ok_or(UNSUPPORTED_ROOT_RESOURCE)?;
            return Ok(Some(Self::RootSession(QualifiedResourceAddress {
                root_id: root_id.into(),
                resource: Box::new(Self::parse_session(resource, true)?),
            })));
        }
        if let Some(rest) = path.strip_prefix(SESSION_RESOURCE_PREFIX) {
            return Self::parse_session(rest, false).map(Some);
        }
        if let Some(id) = path.strip_prefix("session:") {
            entity_id(id)?;
            return Ok(Some(Self::Session {
                session_id: id.into(),
                through: None,
                before: None,
            }));
        }
        for (short, full, attachment) in [
            ("attachment:", ATTACHMENT_RESOURCE_PREFIX, true),
            ("task:", RESOURCE_REF_PREFIX, false),
        ] {
            if let Some(id) = path.strip_prefix(short).or_else(|| path.strip_prefix(full)) {
                entity_id(id)?;
                return Ok(Some(if attachment {
                    Self::Attachment(id.into())
                } else {
                    Self::Task(id.into())
                }));
            }
        }
        if path.starts_with("http://") || path.starts_with("https://") {
            return Err("HTTP(S) URLs cannot be read with Read; use WebFetch instead");
        }
        if path.contains("://") {
            return Err(
                "Unsupported URI in Read; supported Maka resources are maka://session/<id> (or session:<id>), maka://root/<root_id>/session/<id>, attachment:<id>, archive:<id>, and maka://read/... continuations",
            );
        }
        Ok(None)
    }

    fn parse_session(rest: &str, qualified: bool) -> Result<Self, &'static str> {
        let (path, query) = match rest.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (rest, None),
        };
        let path = path.strip_suffix('/').unwrap_or(path);
        if let Some((session_id, resource)) = path.split_once('/') {
            if query.is_some() {
                return Err("Only Session transcripts accept a through watermark");
            }
            entity_id(session_id)?;
            if let Some(event_id) = resource.strip_prefix(SESSION_TOOL_RESULT_SEGMENT) {
                entity_id(event_id)?;
                return Ok(Self::SessionToolResult {
                    session_id: session_id.into(),
                    event_id: event_id.into(),
                });
            }
            if let Some(attachment_id) = resource.strip_prefix(SESSION_ATTACHMENT_SEGMENT) {
                entity_id(attachment_id)?;
                return Ok(Self::SessionAttachment {
                    session_id: session_id.into(),
                    attachment_id: attachment_id.into(),
                });
            }
            if !qualified
                && let Some(encoded) = resource.strip_prefix(SESSION_IMPORTED_TOOL_RESULT_SEGMENT)
            {
                return Ok(Self::SessionImportedToolResult {
                    session_id: session_id.into(),
                    address: decode_imported_address(encoded)?,
                });
            }
            return Err(if qualified {
                UNSUPPORTED_ROOT_RESOURCE
            } else {
                "Unsupported Session resource"
            });
        }

        entity_id(path)?;
        let mut through = None;
        let mut before = None;
        if let Some(query) = query {
            if query.is_empty() {
                return Err(
                    "Invalid Session resource query; supported parameters are through=<u64> and before=<message_id>",
                );
            }
            for pair in query.split('&') {
                if let Some(raw) = pair.strip_prefix(SESSION_THROUGH_QUERY_PREFIX) {
                    if through.is_some() {
                        return Err("Duplicate Session resource through watermark");
                    }
                    let invalid = "Invalid Session resource through watermark";
                    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(invalid);
                    }
                    let parsed = raw.parse().map_err(|_| invalid)?;
                    if !qualified && parsed > MAX_SAFE_THROUGH {
                        return Err(invalid);
                    }
                    through = Some(parsed);
                } else if let Some(raw) = pair.strip_prefix("before=") {
                    if before.is_some() {
                        return Err("Duplicate Session resource before cursor");
                    }
                    entity_id(raw).map_err(|_| "Invalid Session resource before cursor")?;
                    before = Some(raw.to_owned());
                } else {
                    return Err(
                        "Invalid Session resource query; supported parameters are through=<u64> and before=<message_id>",
                    );
                }
            }
        }
        Ok(Self::Session {
            session_id: path.into(),
            through,
            before,
        })
    }

    pub fn root_id(&self) -> Option<&str> {
        match self {
            Self::RootSession(address) => Some(address.root_id()),
            _ => None,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::RootSession(address) => address.resource.id(),
            Self::Attachment(id) | Self::Task(id) | Self::ToolResult(id) => id,
            Self::Session { session_id, .. }
            | Self::SessionImportedToolResult { session_id, .. } => session_id,
            Self::SessionToolResult { event_id, .. } => event_id,
            Self::SessionAttachment { attachment_id, .. } => attachment_id,
        }
    }

    pub fn with_id(mut self, resolved: String) -> Self {
        *self.id_mut() = resolved;
        self
    }

    fn id_mut(&mut self) -> &mut String {
        match self {
            Self::RootSession(address) => address.resource.id_mut(),
            Self::Attachment(id) | Self::Task(id) | Self::ToolResult(id) => id,
            Self::Session { session_id, .. }
            | Self::SessionImportedToolResult { session_id, .. } => session_id,
            Self::SessionToolResult { event_id, .. } => event_id,
            Self::SessionAttachment { attachment_id, .. } => attachment_id,
        }
    }

    pub fn canonical_path(&self) -> Result<String, &'static str> {
        match self {
            Self::Attachment(id) => {
                entity_id(id)?;
                Ok(format!("{ATTACHMENT_RESOURCE_PREFIX}{id}"))
            }
            Self::Task(id) => {
                entity_id(id)?;
                Ok(format!("{RESOURCE_REF_PREFIX}{id}"))
            }
            Self::ToolResult(id) => ToolResultAddress::event_path(id),
            Self::RootSession(address) => address.resource.format_session(
                &format!(
                    "{ROOT_RESOURCE_PREFIX}{}/{QUALIFIED_SESSION_PATH}",
                    address.root_id()
                ),
                u64::MAX,
            ),
            session => session.format_session(SESSION_RESOURCE_PREFIX, MAX_SAFE_THROUGH),
        }
    }

    /// Format an unqualified Session resource with an explicit owning Root.
    pub fn format_qualified(&self, root_id: &str) -> Result<String, &'static str> {
        entity_id(root_id).map_err(|_| "Invalid resource Root ID")?;
        match self {
            Self::Session { .. }
            | Self::SessionToolResult { .. }
            | Self::SessionAttachment { .. } => self.format_session(
                &format!("{ROOT_RESOURCE_PREFIX}{root_id}/{QUALIFIED_SESSION_PATH}"),
                u64::MAX,
            ),
            Self::RootSession(_) => Err("Session resource already has a Root"),
            _ => Err(UNSUPPORTED_ROOT_RESOURCE),
        }
    }

    fn format_session(&self, prefix: &str, max_through: u64) -> Result<String, &'static str> {
        match self {
            Self::Session {
                session_id,
                through,
                before,
            } => {
                entity_id(session_id)?;
                if let Some(b) = before {
                    entity_id(b).map_err(|_| "Invalid Session resource before cursor")?;
                }
                let mut uri = format!("{prefix}{session_id}");
                let mut sep = '?';
                if let Some(t) = through {
                    if *t > max_through {
                        return Err("Invalid Session resource through watermark");
                    }
                    uri.push_str(&format!("{sep}through={t}"));
                    sep = '&';
                }
                if let Some(b) = before {
                    uri.push_str(&format!("{sep}before={b}"));
                }
                Ok(uri)
            }
            Self::SessionToolResult {
                session_id,
                event_id,
            } => {
                entity_id(session_id)?;
                entity_id(event_id)?;
                Ok(format!(
                    "{prefix}{session_id}/{SESSION_TOOL_RESULT_SEGMENT}{event_id}"
                ))
            }
            Self::SessionImportedToolResult {
                session_id,
                address,
            } => {
                entity_id(session_id)?;
                let encoded = encode_imported_address(address)?;
                Ok(format!(
                    "{prefix}{session_id}/{SESSION_IMPORTED_TOOL_RESULT_SEGMENT}{encoded}"
                ))
            }
            Self::SessionAttachment {
                session_id,
                attachment_id,
            } => {
                entity_id(session_id)?;
                entity_id(attachment_id)?;
                Ok(format!(
                    "{prefix}{session_id}/{SESSION_ATTACHMENT_SEGMENT}{attachment_id}"
                ))
            }
            _ => Err("Root qualification requires an unqualified Session resource"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_qualified_addresses_roundtrip_without_inferring_legacy_ownership() {
        for (suffix, id) in [
            ("ma_123", "ma_123"),
            ("ma_123?through=10", "ma_123"),
            ("ma_123/tool-results/evt_456", "evt_456"),
            ("ma_123/attachments/att_789", "att_789"),
        ] {
            let qualified = format!("maka://root/lab_01-a/session/{suffix}");
            let unqualified = format!("maka://session/{suffix}");
            let local = ResourceAddress::parse(&unqualified).unwrap().unwrap();
            let address = ResourceAddress::parse(&qualified).unwrap().unwrap();
            assert_eq!(local.root_id(), None);
            assert_eq!(address.root_id(), Some("lab_01-a"));
            assert_eq!(address.id(), id);
            assert_eq!(local.canonical_path().unwrap(), unqualified);
            assert_eq!(local.format_qualified("lab_01-a").unwrap(), qualified);
            assert_eq!(address.canonical_path().unwrap(), qualified);
            let ResourceAddress::RootSession(address) = address else {
                panic!("expected a Root-qualified Session resource");
            };
            assert_eq!(address.into_parts(), ("lab_01-a".into(), local));
        }
        let path = "maka://root/lab/session/ma_123?through=18446744073709551615";
        assert_eq!(
            ResourceAddress::parse(path)
                .unwrap()
                .unwrap()
                .canonical_path()
                .unwrap(),
            path,
        );
        assert!(ResourceAddress::parse("maka://session/ma_123?through=9007199254740992").is_err());
    }

    #[test]
    fn rejects_malformed_root_paths() {
        for root in [
            "", ".", "..", "../lab", "a/b", "a\\b", "%2e%2e", "%6cab", "a%2Fb", "a b", "a\n",
            "a\0", "é",
        ] {
            assert!(
                ResourceAddress::parse(&format!("maka://root/{root}/session/ma_123")).is_err(),
                "{root:?}"
            );
            let address = ResourceAddress::parse("maka://session/ma_123")
                .unwrap()
                .unwrap();
            assert_eq!(
                address.format_qualified(root),
                Err("Invalid resource Root ID"),
                "{root:?}"
            );
        }
        for path in [
            "maka://root/lab",
            "maka://root/lab/session/",
            "maka://root/lab/session/../ma_123",
            "maka://root/lab/session/ma_123?through=18446744073709551616",
            "maka://root/lab/session/ma_123/attachments/att_789?through=42",
        ] {
            assert!(ResourceAddress::parse(path).is_err(), "{path}");
        }
    }

    #[test]
    fn root_qualification_rejects_unsupported_resources() {
        for path in [
            "maka://root/lab/attachments/att",
            "maka://root/lab/session/ma_123/imported-tool-results/event",
        ] {
            assert_eq!(ResourceAddress::parse(path), Err(UNSUPPORTED_ROOT_RESOURCE));
        }
        for address in [
            ResourceAddress::Attachment("att".into()),
            ResourceAddress::Task("task".into()),
            ResourceAddress::ToolResult("evt".into()),
        ] {
            assert_eq!(
                address.format_qualified("lab"),
                Err(UNSUPPORTED_ROOT_RESOURCE)
            );
        }
        let qualified = ResourceAddress::parse("maka://root/lab/session/ma_123")
            .unwrap()
            .unwrap();
        assert_eq!(
            qualified.format_qualified("other"),
            Err("Session resource already has a Root")
        );
    }

    #[test]
    fn parses_session_and_actionable_uri_diagnostics() {
        assert_eq!(
            ResourceAddress::parse("maka://session/ma_123").unwrap(),
            Some(ResourceAddress::Session {
                session_id: "ma_123".into(),
                through: None,
                before: None,
            })
        );
        assert_eq!(
            ResourceAddress::parse("maka://session/ma_123?through=42").unwrap(),
            Some(ResourceAddress::Session {
                session_id: "ma_123".into(),
                through: Some(42),
                before: None,
            })
        );
        assert_eq!(
            ResourceAddress::parse("maka://root/r1/session/ma_123?through=42&before=msg_9")
                .unwrap(),
            Some(ResourceAddress::RootSession(QualifiedResourceAddress {
                root_id: "r1".into(),
                resource: Box::new(ResourceAddress::Session {
                    session_id: "ma_123".into(),
                    through: Some(42),
                    before: Some("msg_9".into()),
                }),
            }))
        );
        assert_eq!(
            ResourceAddress::Session {
                session_id: "ma_123".into(),
                through: Some(42),
                before: Some("msg_9".into()),
            }
            .format_qualified("r1")
            .unwrap(),
            "maka://root/r1/session/ma_123?through=42&before=msg_9"
        );
        assert_eq!(
            ResourceAddress::Session {
                session_id: "ma_123".into(),
                through: Some(42),
                before: None,
            }
            .canonical_path()
            .unwrap(),
            "maka://session/ma_123?through=42"
        );
        assert_eq!(
            ResourceAddress::parse("session:ma_123").unwrap(),
            Some(ResourceAddress::Session {
                session_id: "ma_123".into(),
                through: None,
                before: None,
            })
        );
        assert_eq!(
            ResourceAddress::parse("maka://session/ma_123/tool-results/evt_456").unwrap(),
            Some(ResourceAddress::SessionToolResult {
                session_id: "ma_123".into(),
                event_id: "evt_456".into(),
            })
        );
        let imported: HistoryRowAddress = serde_json::from_value(serde_json::json!({
            "kind": "imported",
            "path": [],
            "snapshot": "00000000-0000-0000-0000-000000000001",
            "messageOrdinal": 3,
            "partOrdinal": 0
        }))
        .unwrap();
        let imported_uri = ResourceAddress::SessionImportedToolResult {
            session_id: "ma_123".into(),
            address: imported.clone(),
        }
        .canonical_path()
        .unwrap();
        assert_eq!(
            ResourceAddress::parse(&imported_uri).unwrap(),
            Some(ResourceAddress::SessionImportedToolResult {
                session_id: "ma_123".into(),
                address: imported,
            })
        );
        assert_eq!(
            ResourceAddress::parse("maka://session/ma_123/attachments/att_789").unwrap(),
            Some(ResourceAddress::SessionAttachment {
                session_id: "ma_123".into(),
                attachment_id: "att_789".into(),
            })
        );
        assert_eq!(
            ResourceAddress::SessionAttachment {
                session_id: "ma_123".into(),
                attachment_id: "att_789".into(),
            }
            .canonical_path()
            .unwrap(),
            "maka://session/ma_123/attachments/att_789"
        );
        let http_err = ResourceAddress::parse("https://github.com/apache/maka").unwrap_err();
        assert!(http_err.contains("WebFetch"), "{http_err}");
        let uri_err = ResourceAddress::parse("maka://unknown/thing").unwrap_err();
        assert!(uri_err.contains("maka://session/<id>"), "{uri_err}");
    }
}
