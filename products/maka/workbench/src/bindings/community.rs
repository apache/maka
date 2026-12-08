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
use std::time::Duration;

#[derive(Clone, JsObject)]
pub struct Repository {
    pub name: String,
    pub id: Option<String>,
    pub description: String,
    pub installable: bool,
    pub category: String,
    pub title: String,
    pub version: Option<String>,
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

fn build_client(follow_redirects: bool) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("Maka-community-discovery");
    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    builder.build().map_err(|e| e.to_string())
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
) -> Repository {
    let bundle_url =
        format!("https://github.com/{full_name}/releases/latest/download/plugin.maka-plugin");
    let (manifest, probe) = tokio::join!(
        manifest(client, &full_name),
        inspect_release_bundle(no_redirect_client, &bundle_url),
    );
    let field = |key: &str| {
        manifest["localizations"][locale][key]
            .as_str()
            .or_else(|| manifest[key].as_str())
            .filter(|text| !text.trim().is_empty())
    };
    let version = resolve_remote_version(&manifest, &probe);
    Repository {
        category: category(&manifest).into(),
        title: field("displayName").unwrap_or_default().into(),
        installable: probe.installable,
        name: full_name,
        id: manifest["id"].as_str().map(str::to_owned),
        description: field("description")
            .map(str::to_owned)
            .or(fallback_description)
            .unwrap_or_default(),
        version,
    }
}

pub async fn search(text: String, page: u32, locale: String) -> Result<Page, String> {
    const SIZE: u32 = 25;
    if !(1..=1000 / SIZE).contains(&page) {
        return Err("Invalid GitHub search page".into());
    }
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
    let query = format!("topic:maka-plugin archived:false fork:true {keywords}");
    let client = build_client(true)?;
    let no_redirect_client = build_client(false)?;
    let mut url =
        url::Url::parse("https://api.github.com/search/repositories").expect("GitHub API URL");
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("page", &page.to_string())
        .append_pair("per_page", &SIZE.to_string())
        .append_pair("sort", "stars")
        .append_pair("order", "desc");
    let response = client.get(url).send().await.map_err(|e| e.to_string())?;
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
        if !item.topics.iter().any(|t| t == "maka-plugin") {
            continue;
        }
        let client = client.clone();
        let no_redirect_client = no_redirect_client.clone();
        let locale = locale.clone();
        tasks.spawn(async move {
            let repo = fetch_repository(
                &client,
                &no_redirect_client,
                item.full_name,
                item.description,
                &locale,
            )
            .await;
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

/// Inspect a single GitHub plugin repository without consuming GitHub API quota.
pub async fn inspect(repo: String, locale: String) -> Result<Repository, String> {
    if !valid_repo_slug(&repo) {
        return Err("Invalid GitHub repository name".into());
    }
    let client = build_client(true)?;
    let no_redirect_client = build_client(false)?;
    Ok(fetch_repository(&client, &no_redirect_client, repo, None, &locale).await)
}

// Follow GitHub's latest-release and asset redirects without downloading the package,
// capturing the resolved release tag from /releases/download/<tag>/... along the way.
async fn inspect_release_bundle(client: &reqwest::Client, url: &str) -> ReleaseProbe {
    const MAX_REDIRECTS: usize = 10;
    let Ok(mut current) = url::Url::parse(url) else {
        return ReleaseProbe::default();
    };
    let mut release_tag = None;
    for _ in 0..=MAX_REDIRECTS {
        let Ok(response) = client.head(current.clone()).send().await else {
            return ReleaseProbe::default();
        };
        let status = response.status();
        if status.is_success() {
            return ReleaseProbe {
                installable: true,
                release_tag,
            };
        }
        if !status.is_redirection() {
            return ReleaseProbe::default();
        }
        let Some(location) = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
        else {
            return ReleaseProbe::default();
        };
        let Ok(next) = current.join(location) else {
            return ReleaseProbe::default();
        };
        if next.scheme() != "https" {
            return ReleaseProbe::default();
        }
        if release_tag.is_none() {
            release_tag = extract_release_tag(&next);
        }
        current = next;
    }
    ReleaseProbe::default()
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
    if segments.len() >= 6 && segments[2] == "releases" && segments[3] == "download" {
        let tag = percent_decode(segments[4]);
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

fn resolve_remote_version(manifest: &serde_json::Value, probe: &ReleaseProbe) -> Option<String> {
    // Never advertise an update version when the latest release asset is unavailable.
    if !probe.installable {
        return None;
    }
    if let Some(tag) = probe
        .release_tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && looks_like_version(tag))
    {
        return Some(tag.to_owned());
    }
    manifest["version"]
        .as_str()
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_owned)
}

fn category(manifest: &serde_json::Value) -> &'static str {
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

async fn manifest(client: &reqwest::Client, repo: &str) -> serde_json::Value {
    let url = format!("https://raw.githubusercontent.com/{repo}/HEAD/maka.extension.json");
    let Ok(mut response) = client.get(url).send().await else {
        return serde_json::Value::Null;
    };
    let mut bytes = Vec::new();
    if response.status().is_success() {
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= 1024 * 1024 => {
                    bytes.extend_from_slice(&chunk)
                }
                Ok(None) => break,
                _ => return serde_json::Value::Null,
            }
        }
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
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
    fn resolves_remote_version_only_for_installable_releases() {
        let head_manifest = json!({ "version": "0.4.0" });

        // Unreleased bump on HEAD must never report an update if release asset is missing.
        assert_eq!(
            resolve_remote_version(
                &head_manifest,
                &ReleaseProbe {
                    installable: false,
                    release_tag: Some("v0.3.0".into()),
                }
            ),
            None
        );

        // Published versioned release tag takes precedence over unreleased HEAD manifest bump.
        assert_eq!(
            resolve_remote_version(
                &head_manifest,
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("v0.3.0".into()),
                }
            )
            .as_deref(),
            Some("v0.3.0")
        );

        // Non-version rolling release tags fall back to manifest version.
        assert_eq!(
            resolve_remote_version(
                &head_manifest,
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("latest".into()),
                }
            )
            .as_deref(),
            Some("0.4.0")
        );

        // Missing manifest version still surfaces versioned release tag.
        assert_eq!(
            resolve_remote_version(
                &json!({}),
                &ReleaseProbe {
                    installable: true,
                    release_tag: Some("v0.2.1".into()),
                }
            )
            .as_deref(),
            Some("v0.2.1")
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
}
