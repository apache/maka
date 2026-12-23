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

use nsh_core::prelude::*;
use serde::Deserialize;
use std::sync::OnceLock;
use std::time::Duration;

pub const COMMUNITY_PLUGIN_TOPIC: &str = "maka-plugin";
pub const COMMUNITY_ROOM_PLUGIN_TOPIC: &str = "maka-room-plugin";

#[derive(Clone, Debug, PartialEq, Eq, JsObject)]
pub struct CommunityRoomSpace {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub default_companion_spaces: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Clone, JsObject)]
pub struct Repository {
    pub name: String,
    pub id: Option<String>,
    pub description: String,
    pub installable: bool,
    pub category: String,
    pub title: String,
    pub version: Option<String>,
    pub room_spaces: Vec<CommunityRoomSpace>,
}

#[derive(Clone, JsObject)]
pub struct Page {
    pub repositories: Vec<Repository>,
    pub more: bool,
}

#[derive(Deserialize)]
struct Response {
    items: Vec<Item>,
    total_count: usize,
}
#[derive(Deserialize)]
struct Item {
    full_name: String,
    description: Option<String>,
    topics: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ReleaseProbe {
    installable: bool,
    release_tag: Option<String>,
}

struct HttpClients {
    follow: reqwest::Client,
    no_redirect: reqwest::Client,
}

fn build_client(follow_redirects: bool) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("Maka-community-discovery");
    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    builder.build().map_err(|e| e.to_string())
}

fn shared_clients() -> Result<&'static HttpClients, String> {
    static CLIENTS: OnceLock<Result<HttpClients, String>> = OnceLock::new();
    match CLIENTS.get_or_init(|| {
        Ok(HttpClients {
            follow: build_client(true)?,
            no_redirect: build_client(false)?,
        })
    }) {
        Ok(clients) => Ok(clients),
        Err(error) => Err(error.clone()),
    }
}

fn valid_repo_slug(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    valid_part(owner) && valid_part(name)
}

async fn fetch_repository(
    client: &reqwest::Client,
    no_redirect_client: &reqwest::Client,
    full_name: String,
    fallback_description: Option<String>,
    locale: &str,
    strict_probe: bool,
) -> Result<Repository, String> {
    let bundle_url =
        format!("https://github.com/{full_name}/releases/latest/download/plugin.maka-plugin");
    let probe = match inspect_release_bundle(no_redirect_client, &bundle_url).await {
        Ok(probe) => probe,
        Err(error) if strict_probe => return Err(error),
        Err(_) => ReleaseProbe::default(),
    };
    let release_manifest = if probe.installable {
        if let Some(tag) = probe.release_tag.as_deref() {
            manifest_at(client, &full_name, tag).await
        } else {
            None
        }
    } else {
        None
    };
    let head_manifest = if release_manifest.is_none() {
        manifest_at(client, &full_name, "HEAD").await
    } else {
        None
    };
    let metadata = release_manifest
        .as_ref()
        .or(head_manifest.as_ref())
        .unwrap_or(&serde_json::Value::Null);
    let field = |key: &str| {
        metadata["localizations"][locale][key]
            .as_str()
            .or_else(|| metadata[key].as_str())
            .filter(|text| !text.trim().is_empty())
    };
    let version = resolve_remote_version(release_manifest.as_ref(), &probe);
    Ok(Repository {
        category: category(metadata).into(),
        title: field("displayName").unwrap_or_default().into(),
        installable: probe.installable,
        name: full_name,
        id: metadata["id"].as_str().map(str::to_owned),
        description: field("description")
            .map(str::to_owned)
            .or(fallback_description)
            .unwrap_or_default(),
        version,
        room_spaces: extract_room_spaces(metadata),
    })
}

fn build_topic_query(topic: &str, text: &str) -> String {
    // Keep the topic and archive filters under the application's control.
    let keywords: String = text
        .chars()
        .take(120)
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let trimmed = keywords.trim();
    if trimmed.is_empty() {
        format!("topic:{topic} archived:false fork:true")
    } else {
        format!("topic:{topic} archived:false fork:true {trimmed}")
    }
}

fn topic_matches(topics: &[String], required: &str) -> bool {
    topics.iter().any(|t| t == required)
}

pub async fn search(text: String, page: u32, locale: String) -> Result<Page, String> {
    search_topic(text, page, locale, COMMUNITY_PLUGIN_TOPIC).await
}

pub async fn search_room(text: String, page: u32, locale: String) -> Result<Page, String> {
    search_topic(text, page, locale, COMMUNITY_ROOM_PLUGIN_TOPIC).await
}

async fn search_topic(
    text: String,
    page: u32,
    locale: String,
    required_topic: &'static str,
) -> Result<Page, String> {
    const SIZE: u32 = 25;
    if !(1..=1000 / SIZE).contains(&page) {
        return Err("Invalid GitHub search page".into());
    }
    let query = build_topic_query(required_topic, &text);
    let clients = shared_clients()?;
    let mut url =
        url::Url::parse("https://api.github.com/search/repositories").expect("GitHub API URL");
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("page", &page.to_string())
        .append_pair("per_page", &SIZE.to_string())
        .append_pair("sort", "stars")
        .append_pair("order", "desc");
    let response = clients
        .follow
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if matches!(response.status().as_u16(), 403 | 429) {
        return Err("GitHub rate limit reached. Try again later.".into());
    }
    let body = response
        .error_for_status()
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let result: Response = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let more =
        result.items.len() == SIZE as usize && (page * SIZE) < result.total_count.min(1000) as u32;
    let mut tasks = tokio::task::JoinSet::new();
    for (index, item) in result.items.into_iter().enumerate() {
        if !topic_matches(&item.topics, required_topic) {
            continue;
        }
        let locale = locale.clone();
        tasks.spawn(async move {
            let repo = fetch_repository(
                &clients.follow,
                &clients.no_redirect,
                item.full_name,
                item.description,
                &locale,
                false,
            )
            .await
            .expect("non-strict search probe never fails");
            (index, repo)
        });
    }
    let mut rows = Vec::new();
    while let Some(row) = tasks.join_next().await {
        rows.push(row.map_err(|e| e.to_string())?);
    }
    rows.sort_by_key(|(index, _)| *index);
    Ok(Page {
        more,
        repositories: rows.into_iter().map(|(_, repo)| repo).collect(),
    })
}

pub async fn inspect(repo: String, locale: String) -> Result<Repository, String> {
    if !valid_repo_slug(&repo) {
        return Err("Invalid GitHub repository name".into());
    }
    let clients = shared_clients()?;
    fetch_repository(
        &clients.follow,
        &clients.no_redirect,
        repo,
        None,
        &locale,
        true,
    )
    .await
}

#[derive(Debug, PartialEq, Eq)]
enum ProbeStatus {
    Available,
    Redirect,
    Unavailable,
}

fn classify_probe_status(status: reqwest::StatusCode) -> Result<ProbeStatus, String> {
    if status.is_success() {
        return Ok(ProbeStatus::Available);
    }
    if status.is_redirection() {
        return Ok(ProbeStatus::Redirect);
    }
    if matches!(
        status,
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    ) {
        return Ok(ProbeStatus::Unavailable);
    }
    Err(format!(
        "Could not check plugin release (HTTP {}).",
        status.as_u16()
    ))
}

async fn inspect_release_bundle(
    client: &reqwest::Client,
    url: &str,
) -> Result<ReleaseProbe, String> {
    const MAX_REDIRECTS: usize = 10;
    let mut current = url::Url::parse(url).map_err(|e| e.to_string())?;
    let mut release_tag = None;
    for _ in 0..=MAX_REDIRECTS {
        let response = client
            .head(current.clone())
            .send()
            .await
            .map_err(|e| e.to_string())?;
        match classify_probe_status(response.status())? {
            ProbeStatus::Available => {
                return Ok(ReleaseProbe {
                    installable: true,
                    release_tag,
                });
            }
            ProbeStatus::Unavailable => {
                return Ok(ReleaseProbe::default());
            }
            ProbeStatus::Redirect => {}
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| "Unexpected redirect while checking plugin release.".to_owned())?;
        let next = current.join(location).map_err(|e| e.to_string())?;
        if next.scheme() != "https" {
            return Err("Unexpected non-HTTPS redirect while checking plugin release.".into());
        }
        if release_tag.is_none() {
            release_tag = extract_release_tag(&next);
        }
        current = next;
    }
    Err("Too many redirects while checking plugin release.".into())
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn extract_release_tag(url: &url::Url) -> Option<String> {
    if url.host_str() != Some("github.com") {
        return None;
    }
    let segments: Vec<_> = url.path_segments()?.collect();
    if segments.len() >= 6
        && segments[2] == "releases"
        && segments[3] == "download"
        && !segments[segments.len() - 1].is_empty()
    {
        let raw_tag = segments[4..segments.len() - 1].join("/");
        let tag = percent_decode(&raw_tag);
        let trimmed = tag.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn looks_like_version(raw: &str) -> bool {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut chars = body.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    let core = body.split(['-', '+']).next().unwrap_or_default();
    !core.is_empty()
        && core
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn resolve_remote_version(
    release_manifest: Option<&serde_json::Value>,
    probe: &ReleaseProbe,
) -> Option<String> {
    if !probe.installable {
        return None;
    }
    // Read version from the published release tag only; HEAD may be bumped ahead of the release asset.
    if let Some(version) = release_manifest
        .and_then(|manifest| manifest["version"].as_str())
        .map(str::trim)
        .filter(|version| !version.is_empty())
    {
        return Some(version.to_owned());
    }
    probe
        .release_tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && looks_like_version(tag))
        .map(str::to_owned)
}

fn extract_room_spaces(manifest: &serde_json::Value) -> Vec<CommunityRoomSpace> {
    let Some(items) = manifest["roomSpaces"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let display_name = item["displayName"]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or(id);
            let description = item["description"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default();
            let default_companion_spaces = item["defaultCompanionSpaces"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let capabilities = item["capabilities"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            Some(CommunityRoomSpace {
                id: id.to_owned(),
                display_name: display_name.to_owned(),
                description: description.to_owned(),
                default_companion_spaces,
                capabilities,
            })
        })
        .collect()
}

fn category(manifest: &serde_json::Value) -> &'static str {
    if !extract_room_spaces(manifest).is_empty() {
        return "room";
    }
    let Some(app) = manifest["application"].as_object() else {
        return "unknown";
    };
    if app
        .get("ui")
        .and_then(|ui| ui.pointer("/contributions"))
        .and_then(|value| value.as_object())
        .is_some_and(|items| {
            items.values().any(|item| {
                item["kind"] == "view" && item["contract"] == "maka.quick-launcher.tool"
            })
        })
    {
        return "quick";
    }
    if ["ui", "host", "composition"]
        .iter()
        .any(|key| app.contains_key(*key))
        || app
            .get("hosts")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|entries| !entries.is_empty())
    {
        return "other";
    }
    "unknown"
}

fn raw_manifest_url(repo: &str, git_ref: &str) -> Option<url::Url> {
    if !valid_repo_slug(repo) {
        return None;
    }
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let mut url = url::Url::parse("https://raw.githubusercontent.com").ok()?;
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.push(owner);
        segments.push(name);
        let mut pushed_ref = false;
        for part in git_ref.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return None;
            }
            segments.push(part);
            pushed_ref = true;
        }
        if !pushed_ref {
            return None;
        }
        segments.push("maka.extension.json");
    }
    Some(url)
}

async fn manifest_at(
    client: &reqwest::Client,
    repo: &str,
    git_ref: &str,
) -> Option<serde_json::Value> {
    let url = raw_manifest_url(repo, git_ref)?;
    let Ok(mut response) = client.get(url).send().await else {
        return None;
    };
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= 1024 * 1024 => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return None,
        }
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .filter(serde_json::Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_release_tag_from_github_download_redirect() {
        let tagged = url::Url::parse(
            "https://github.com/acme/maka-plugin-demo/releases/download/v0.3.0/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(extract_release_tag(&tagged).as_deref(), Some("v0.3.0"));

        let prerelease = url::Url::parse(
            "https://github.com/acme/maka-plugin-demo/releases/download/1.2.0-beta.1%2Bbuild.4/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(
            extract_release_tag(&prerelease).as_deref(),
            Some("1.2.0-beta.1+build.4")
        );

        let encoded_nested = url::Url::parse(
            "https://github.com/acme/maka-plugin-demo/releases/download/releases%2Fv0.3.0/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(
            extract_release_tag(&encoded_nested).as_deref(),
            Some("releases/v0.3.0")
        );

        let unencoded_nested = url::Url::parse(
            "https://github.com/acme/maka-plugin-demo/releases/download/releases/v0.3.0/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(
            extract_release_tag(&unencoded_nested).as_deref(),
            Some("releases/v0.3.0")
        );

        let trailing_slash =
            url::Url::parse("https://github.com/acme/maka-plugin-demo/releases/download/v0.3.0/")
                .unwrap();
        assert_eq!(extract_release_tag(&trailing_slash), None);

        let latest = url::Url::parse(
            "https://github.com/acme/maka-plugin-demo/releases/latest/download/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(extract_release_tag(&latest), None);

        let cdn = url::Url::parse(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(extract_release_tag(&cdn), None);
    }

    #[test]
    fn resolves_remote_version_from_release_tag_manifest_without_head_fallback() {
        let tag_manifest = json!({ "version": "0.2.0" });

        // Never report an update version when the release asset is unavailable.
        assert_eq!(
            resolve_remote_version(
                Some(&tag_manifest),
                &ReleaseProbe {
                    installable: false,
                    release_tag: Some("v0.3.0".into()),
                }
            ),
            None
        );

        // Tag manifest version takes precedence over the git tag label so a tag whose
        // packaged maka.extension.json stayed at 0.2.0 never triggers an infinite update loop.
        assert_eq!(
            resolve_remote_version(
                Some(&tag_manifest),
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("v0.3.0".into()),
                }
            )
            .as_deref(),
            Some("0.2.0")
        );

        // Non-SemVer rolling tags use the manifest at that release tag (not HEAD).
        assert_eq!(
            resolve_remote_version(
                Some(&tag_manifest),
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("latest".into()),
                }
            )
            .as_deref(),
            Some("0.2.0")
        );

        // When the release tag manifest is missing or lacks version, SemVer tags still work.
        assert_eq!(
            resolve_remote_version(
                Some(&json!({})),
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("v0.2.1".into()),
                }
            )
            .as_deref(),
            Some("v0.2.1")
        );

        // Non-SemVer tag without a tag manifest version returns None rather than falling back to HEAD.
        assert_eq!(
            resolve_remote_version(
                None,
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("latest".into()),
                }
            ),
            None
        );
    }

    #[test]
    fn builds_raw_manifest_urls_safely_for_release_tags() {
        assert_eq!(
            raw_manifest_url("acme/demo", "v0.3.0").map(|u| u.to_string()),
            Some("https://raw.githubusercontent.com/acme/demo/v0.3.0/maka.extension.json".into())
        );
        assert_eq!(
            raw_manifest_url("acme/demo", "releases/v0.3.0").map(|u| u.to_string()),
            Some(
                "https://raw.githubusercontent.com/acme/demo/releases/v0.3.0/maka.extension.json"
                    .into()
            )
        );
        assert_eq!(raw_manifest_url("acme/demo", "../main"), None);
        assert_eq!(raw_manifest_url("acme/demo", ""), None);
    }

    #[test]
    fn classifies_probe_http_status_between_missing_release_and_errors() {
        assert_eq!(
            classify_probe_status(reqwest::StatusCode::OK),
            Ok(ProbeStatus::Available)
        );
        assert_eq!(
            classify_probe_status(reqwest::StatusCode::FOUND),
            Ok(ProbeStatus::Redirect)
        );
        assert_eq!(
            classify_probe_status(reqwest::StatusCode::NOT_FOUND),
            Ok(ProbeStatus::Unavailable)
        );
        assert_eq!(
            classify_probe_status(reqwest::StatusCode::GONE),
            Ok(ProbeStatus::Unavailable)
        );
        assert!(classify_probe_status(reqwest::StatusCode::TOO_MANY_REQUESTS).is_err());
        assert!(classify_probe_status(reqwest::StatusCode::SERVICE_UNAVAILABLE).is_err());
        assert!(classify_probe_status(reqwest::StatusCode::INTERNAL_SERVER_ERROR).is_err());
    }

    #[tokio::test]
    async fn inspect_release_bundle_surfaces_transport_errors_instead_of_unavailable() {
        // Bind and immediately close a local port so HEAD fails deterministically with connection refused.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let client = build_client(false).unwrap();
        let url = format!("http://{addr}/releases/latest/download/plugin.maka-plugin");
        let result = inspect_release_bundle(&client, &url).await;
        assert!(
            result.is_err(),
            "transport failure must return Err instead of Ok(installable: false): {result:?}"
        );
    }

    #[test]
    fn validates_github_repo_slugs() {
        assert!(valid_repo_slug("acme/maka-plugin-demo"));
        assert!(valid_repo_slug("a.b_c/d-e.f"));
        assert!(!valid_repo_slug("acme"));
        assert!(!valid_repo_slug("acme/repo/extra"));
        assert!(!valid_repo_slug("../evil"));
        assert!(!valid_repo_slug("acme/repo?foo=bar"));
    }

    #[test]
    fn room_topic_query_and_filter_enforce_maka_room_plugin_topic() {
        assert_eq!(
            build_topic_query(COMMUNITY_ROOM_PLUGIN_TOPIC, ""),
            "topic:maka-room-plugin archived:false fork:true"
        );
        assert_eq!(
            build_topic_query(COMMUNITY_ROOM_PLUGIN_TOPIC, "poker; drop"),
            "topic:maka-room-plugin archived:false fork:true poker  drop"
        );
        assert!(topic_matches(
            &["maka-plugin".into(), "maka-room-plugin".into()],
            COMMUNITY_ROOM_PLUGIN_TOPIC
        ));
        assert!(!topic_matches(
            &["maka-plugin".into(), "poker".into()],
            COMMUNITY_ROOM_PLUGIN_TOPIC
        ));
    }

    #[test]
    fn category_and_metadata_recognize_room_spaces_manifest() {
        let poker = json!({
            "id": "m4n5ter.room-poker",
            "displayName": "Texas Hold'em Poker",
            "version": "0.1.0",
            "roomSpaces": [
                {
                    "id": "poker",
                    "displayName": "Texas Hold'em",
                    "description": "No-limit Texas Hold'em table",
                    "hostEntry": "dist/room.host.js",
                    "uiEntry": "dist/room.ui.js",
                    "defaultCompanionSpaces": ["maka.room.chat"],
                    "capabilities": ["reliable", "datagram"]
                }
            ]
        });
        assert_eq!(category(&poker), "room");
        assert_eq!(
            extract_room_spaces(&poker),
            vec![CommunityRoomSpace {
                id: "poker".into(),
                display_name: "Texas Hold'em".into(),
                description: "No-limit Texas Hold'em table".into(),
                default_companion_spaces: vec!["maka.room.chat".into()],
                capabilities: vec!["reliable".into(), "datagram".into()],
            }]
        );
    }
}
