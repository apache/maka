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

use super::{Owner, execute, ui_services::UiScope};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use maka_agent_api::contract::{AttachmentImageRead, AttachmentImageSource, ToolImageRead};
use maka_agent_facts::artifact::content_digest;
use maka_app_client::Client;
use maka_plugin_core::composition::InstanceId;
use nsh_engine::Assets;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

const SCOPED_PREFIX: &str = "asset:/ui-image/";
const TOOL_PREFIX: &str = "asset:/tool-image/";
const ATTACHMENT_PREFIX: &str = "asset:/attachment-image/";
const REMOTE_PREFIX: &str = "asset:/remote-image/";
const RETRY_FRAGMENT: &str = "#retry=";

// NSH caches image load failures by (URI, reader_id) for 30s; ImageViewer appends
// #retry=<attempt> to asset:/ URIs on explicit Retry to bypass only that failed entry.
fn strip_asset_retry_fragment(uri: &str) -> &str {
    match uri.rsplit_once(RETRY_FRAGMENT) {
        Some((base, digits))
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            base
        }
        _ => uri,
    }
}

fn decode_scoped_asset(uri: &str) -> Result<Option<ScopedAsset>, String> {
    let uri = strip_asset_retry_fragment(uri);
    Ok(uri
        .strip_prefix(SCOPED_PREFIX)
        .map(|encoded| {
            serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "Invalid UI image selector")?,
            )
            .map_err(|_| "Invalid UI image selector")
        })
        .transpose()?)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScopedAsset {
    root_id: String,
    instance: InstanceId,
    definition_basis: String,
    uri: String,
}

pub(super) fn scoped_uri(
    root_id: &str,
    instance: &InstanceId,
    definition_basis: &str,
    uri: &str,
) -> Result<String, String> {
    if ![
        super::files::PREFIX,
        TOOL_PREFIX,
        ATTACHMENT_PREFIX,
        REMOTE_PREFIX,
    ]
    .iter()
    .any(|prefix| uri.starts_with(prefix))
    {
        return Ok(uri.to_owned());
    }
    let encoded = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&ScopedAsset {
            root_id: root_id.to_owned(),
            instance: instance.clone(),
            definition_basis: definition_basis.to_owned(),
            uri: uri.to_owned(),
        })
        .map_err(|error| error.to_string())?,
    );
    Ok(format!("{SCOPED_PREFIX}{encoded}"))
}

pub(super) struct HostAssets(pub(super) Arc<Owner>);

impl Assets for HostAssets {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        let icon: Option<&[u8]> = match uri {
            "asset:/maka/tray-line.svg" => Some(include_bytes!("../../app/assets/tray-line.svg")),
            "asset:/maka/tray-bold.svg" => Some(include_bytes!("../../app/assets/tray-bold.svg")),
            "asset:/maka/tray-tile.svg" => Some(include_bytes!("../../app/assets/tray-tile.svg")),
            _ => None,
        };
        if let Some(icon) = icon {
            return Ok(icon.to_vec());
        }
        if let Some(encoded) = uri.strip_prefix("asset:/plugin/") {
            return super::plugins::asset(&self.0, encoded);
        }
        if let Some(id) = uri.strip_prefix(super::uploads::STAGED_IMAGE_PREFIX) {
            let (root, id) = id.split_once('/').ok_or("Invalid staged image selector")?;
            return super::uploads::staged_image(self.0.asset_owner(root)?.as_ref(), id);
        }
        let uri = strip_asset_retry_fragment(uri);
        let scoped = decode_scoped_asset(uri)?;
        let source = AssetSource::parse(scoped.as_ref().map_or(uri, |scope| &scope.uri))?;
        let owner = match &scoped {
            Some(scoped) => self.0.asset_owner(&scoped.root_id)?,
            None => self.0.clone(),
        };
        // Image assets are read on NSH's image workers. Track the whole read
        // with the launcher's other IO.
        let captured = self.0.runtime.block_on(execute(owner.clone(), async move {
            if let Some(scoped) = scoped {
                let (source_ref, _) = owner
                    .plugins
                    .current_ui(&scoped.instance)
                    .ok_or("UI image instance is no longer active")?;
                let scope = UiScope::new(
                    owner,
                    source_ref,
                    scoped.instance,
                    scoped.definition_basis,
                    None,
                )?;
                let result = async {
                    let client = scope.services.client().await?;
                    read_asset(&client, source).await
                }
                .await;
                let closed = scope.services.close().await;
                let captured = result?;
                closed?;
                Ok(captured)
            } else {
                read_asset(owner.client(), source).await
            }
        }))?;
        match captured {
            AssetBytes::Verified(bytes) => Ok(bytes),
            AssetBytes::Unverified { bytes, digest } => {
                // Hash a large image on its reader, outside a Host IO worker.
                if content_digest(&bytes) != digest {
                    return Err("The original image digest does not match".into());
                }
                Ok(bytes)
            }
        }
    }
}

fn validate_attachment_source(source: &AttachmentImageSource) -> Result<(), String> {
    match source {
        AttachmentImageSource::Uploaded { id } | AttachmentImageSource::Artifact { id }
            if id.is_empty() =>
        {
            Err("Invalid uploaded image source".into())
        }
        AttachmentImageSource::Room { message_id, .. } if message_id.is_empty() => {
            Err("Invalid room attachment source".into())
        }
        AttachmentImageSource::RoomAvatar { avatar_id }
            if !maka_agent_facts::room::is_valid_room_avatar_id(avatar_id) =>
        {
            Err("Invalid room avatar source".into())
        }
        AttachmentImageSource::History {
            through, position, ..
        } => {
            position.validate().map_err(str::to_owned)?;
            if *through > 9_007_199_254_740_991
                || matches!(position, maka_agent_api::contract::HistoryRowAddress::Live { sequence, .. } if *sequence > *through)
            {
                return Err("Invalid attachment history source".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

enum AssetSource {
    File(maka_agent_api::contract::FileRead),
    RemoteImage(maka_agent_api::contract::RemoteImageRead),
    Image(ImageSource),
}

impl AssetSource {
    fn parse(uri: &str) -> Result<Self, String> {
        let uri = strip_asset_retry_fragment(uri);
        if let Some(encoded) = uri.strip_prefix(REMOTE_PREFIX) {
            let source: maka_agent_api::contract::RemoteImageRead = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "Invalid remote image selector")?,
            )
            .map_err(|_| "Invalid remote image selector")?;
            if source.session_id.is_empty() || source.url.is_empty() {
                return Err("Invalid remote image selector".into());
            }
            return Ok(Self::RemoteImage(source));
        }
        if let Some(encoded) = uri.strip_prefix(super::files::PREFIX) {
            let source: maka_agent_api::contract::FileRead = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "Invalid current file selector")?,
            )
            .map_err(|_| "Invalid current file selector")?;
            match &source.path {
                maka_agent_api::contract::FileReadTarget::Workspace(path) => {
                    path.validate().map_err(|_| "Invalid current file path")?;
                }
                maka_agent_api::contract::FileReadTarget::Attachment { attachment } => {
                    validate_attachment_source(attachment)?;
                }
                maka_agent_api::contract::FileReadTarget::External { .. } => {}
            }
            if source.session_id.is_empty() || source.expected_version.is_none() {
                return Err("Invalid current file selector".into());
            }
            return Ok(Self::File(source));
        }
        let source = if let Some(encoded) = uri.strip_prefix(TOOL_PREFIX) {
            let source: ToolImageRead = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?;
            source.position.validate().map_err(str::to_owned)?;
            if source.offset != 0
                || source.through > 9_007_199_254_740_991
                || matches!(&source.position, maka_agent_api::contract::HistoryRowAddress::Live { sequence, .. } if *sequence > source.through)
            {
                return Err("Invalid tool image source".into());
            }
            ImageSource::Tool(source)
        } else if let Some(encoded) = uri.strip_prefix(ATTACHMENT_PREFIX) {
            let source: AttachmentImageRead = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "Invalid attachment image source")?,
            )
            .map_err(|_| "Invalid attachment image source")?;
            validate_attachment_source(&source.source)?;
            if source.offset != 0 {
                return Err("Invalid attachment image offset".into());
            }
            ImageSource::Attachment(source)
        } else {
            return Err(format!("Unknown application asset: {uri}"));
        };
        if source.session().is_empty() {
            return Err("Invalid image session".into());
        }
        Ok(Self::Image(source))
    }
}

enum AssetBytes {
    Verified(Vec<u8>),
    Unverified { bytes: Vec<u8>, digest: String },
}

async fn read_asset(client: &Client, source: AssetSource) -> Result<AssetBytes, String> {
    match source {
        AssetSource::File(source) => match super::files::read(client, &source).await? {
            super::files::Outcome::Ready(capture)
                if matches!(
                    capture.content,
                    maka_agent_api::contract::FileContent::Image { .. }
                ) =>
            {
                Ok(AssetBytes::Verified(capture.bytes))
            }
            _ => {
                Err("The current image changed or is unavailable; refresh the file preview".into())
            }
        },
        AssetSource::RemoteImage(source) => {
            match super::files::read_remote_image(client, &source).await? {
                super::files::Outcome::Ready(capture)
                    if matches!(
                        capture.content,
                        maka_agent_api::contract::FileContent::Image { .. }
                    ) =>
                {
                    Ok(AssetBytes::Verified(capture.bytes))
                }
                _ => Err("Remote image preview could not be loaded".into()),
            }
        }
        AssetSource::Image(source) => {
            let (bytes, digest) = read_image(client, source).await?;
            Ok(AssetBytes::Unverified { bytes, digest })
        }
    }
}

async fn read_image(client: &Client, source: ImageSource) -> Result<(Vec<u8>, String), String> {
    // Image bytes remain on the original native reader, outside the JS heap.
    let (method, mut input, expected) = source.request();
    let mut bytes = Vec::new();
    let mut metadata: Option<(u64, String, String)> = None;
    loop {
        let offset = bytes.len() as u64;
        input["offset"] = offset.into();
        let page = client.query("agent", method, input.clone()).await?;
        let total = page["totalBytes"]
            .as_u64()
            .filter(|total| *total > 0)
            .ok_or("Invalid original image length")?;
        let mime = page["mimeType"].as_str().ok_or("Missing image MIME type")?;
        let digest = page["digest"].as_str().ok_or("Missing image digest")?;
        let data = page["data"].as_str().ok_or("Missing image bytes")?;
        if page["kind"] != "ready"
            || expected
                .as_object()
                .unwrap()
                .iter()
                .any(|(key, value)| page.get(key) != Some(value))
            || page["offset"].as_u64() != Some(offset)
            || offset >= total
            || data.len() > 43692
            || !matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
            )
            || !digest.strip_prefix("sha256:").is_some_and(|hash| {
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            || metadata.as_ref().is_some_and(|(length, kind, hash)| {
                *length != total || kind != mime || hash != digest
            })
        {
            return Err("The original image could not be verified".into());
        }
        if mime == "image/avif" {
            return Err("AVIF previews are not supported by this terminal renderer".into());
        }
        if metadata.is_none() {
            bytes
                .try_reserve_exact(
                    usize::try_from(total)
                        .map_err(|_| "Tool image length cannot be represented")?,
                )
                .map_err(|error| error.to_string())?;
            metadata = Some((total, mime.to_owned(), digest.to_owned()));
        }
        // Each page has its own padding: concatenating Base64 would corrupt
        // every image that crosses the Host's 32 KiB page boundary.
        let chunk = STANDARD.decode(data).map_err(|error| error.to_string())?;
        if chunk.len() as u64 != (total - offset).min(32 * 1024) {
            return Err("The original image page has an invalid length".into());
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 == total {
            return Ok((bytes, digest.to_owned()));
        }
    }
}

// Both selectors remain authorized by the same original Host; only their
// canonical page identity differs. Encoded bytes never enter the JS heap.
enum ImageSource {
    Tool(ToolImageRead),
    Attachment(AttachmentImageRead),
}
impl ImageSource {
    fn session(&self) -> &str {
        match self {
            Self::Tool(source) => &source.session_id,
            Self::Attachment(source) => &source.session_id,
        }
    }
    fn request(self) -> (&'static str, serde_json::Value, serde_json::Value) {
        match self {
            Self::Tool(source) => (
                "toolImage",
                json!({"sessionId":source.session_id,"through":source.through,"position":source.position,"image":source.image,"offset":0}),
                json!({"through":source.through,"position":source.position}),
            ),
            Self::Attachment(source) => (
                "attachmentImage",
                json!({"sessionId":source.session_id,"source":source.source,"offset":0}),
                json!({"source":source.source}),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_fragment_strips_only_valid_digits_and_resolves_identical_selectors() {
        let remote_payload = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&maka_agent_api::contract::RemoteImageRead {
                session_id: "sess-1".into(),
                url: "https://cdn.example.com/chart.png".into(),
            })
            .unwrap(),
        );
        let remote_base = format!("{REMOTE_PREFIX}{remote_payload}");
        let remote_retry = format!("{remote_base}#retry=1");

        match AssetSource::parse(&remote_base).expect("base remote uri should parse") {
            AssetSource::RemoteImage(base) => {
                match AssetSource::parse(&remote_retry).expect("retry remote uri should parse") {
                    AssetSource::RemoteImage(retry) => {
                        assert_eq!(retry.session_id, base.session_id);
                        assert_eq!(retry.url, base.url);
                    }
                    _ => panic!("expected RemoteImage"),
                }
            }
            _ => panic!("expected RemoteImage"),
        }

        let attachment_payload = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "sessionId": "sess-1",
                "offset": 0,
                "source": { "kind": "artifact", "id": "art-1" },
            }))
            .unwrap(),
        );
        let attachment_base = format!("{ATTACHMENT_PREFIX}{attachment_payload}");
        let attachment_retry = format!("{attachment_base}#retry=2");
        assert!(matches!(
            AssetSource::parse(&attachment_retry).expect("retry attachment uri should parse"),
            AssetSource::Image(ImageSource::Attachment(att)) if att.session_id == "sess-1"
        ));

        let scoped_uri_val = scoped_uri(
            "root-1",
            &serde_json::from_value::<InstanceId>(json!(["00000000-0000-0000-0000-000000000001"]))
                .unwrap(),
            "basis-1",
            &remote_base,
        )
        .unwrap();
        let scoped_retry = format!("{scoped_uri_val}#retry=3");
        let decoded = decode_scoped_asset(&scoped_retry)
            .expect("retry scoped uri should decode")
            .expect("expected scoped asset");
        assert_eq!(decoded.root_id, "root-1");
        assert_eq!(decoded.uri, remote_base);
        assert!(matches!(
            AssetSource::parse(&decoded.uri).expect("inner remote uri should parse"),
            AssetSource::RemoteImage(inner) if inner.url == "https://cdn.example.com/chart.png"
        ));

        // Malformed fragments must not be stripped.
        for bad in [
            format!("{remote_base}#retry="),
            format!("{remote_base}#retry=abc"),
            format!("{remote_base}#other=1"),
            format!("{scoped_uri_val}#retry=nope"),
        ] {
            assert!(
                AssetSource::parse(&bad).is_err()
                    && decode_scoped_asset(&bad).map_or(true, |v| v.is_none()),
                "malformed retry fragment must be rejected: {bad}"
            );
        }
    }
}
