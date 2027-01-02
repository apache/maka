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

use super::super::{Api, ApiResult, Error, bearer};
use crate::maka_server::directory::{self, TokenHash};
use axum::{
    Json, Router,
    extract::{RawQuery, State},
    http::HeaderMap,
    routing::get,
};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Semaphore, watch};
use url::Url;

pub(super) const PATH: &str = "/api/v1/web/community-release";

const RELEASE_TIMEOUT: Duration = Duration::from_secs(15);
const RELEASE_HOP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 10;
const PLUGIN_ASSET: &str = "plugin.maka-plugin";
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const CACHE_MAX_ENTRIES: usize = 512;
const MAX_CONCURRENT_PROBES: usize = 8;
const MAX_IN_FLIGHT_PROBES: usize = 64;

#[derive(Clone, serde::Serialize)]
struct CommunityReleaseReply {
    installable: bool,
    tag: Option<String>,
}

type ProbeResult = Result<CommunityReleaseReply, String>;

struct CachedProbe {
    reply: CommunityReleaseReply,
    expires: Instant,
}

struct ProbeState {
    cache: Mutex<HashMap<String, CachedProbe>>,
    flights: Mutex<HashMap<String, watch::Sender<Option<ProbeResult>>>>,
    permits: Semaphore,
}

impl ProbeState {
    fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
            flights: Mutex::new(HashMap::new()),
            permits: Semaphore::new(MAX_CONCURRENT_PROBES),
        }
    }
}

fn probe_state() -> &'static ProbeState {
    static STATE: OnceLock<ProbeState> = OnceLock::new();
    STATE.get_or_init(ProbeState::new)
}

pub(super) fn router() -> Router<Api> {
    Router::new().route(PATH, get(community_release))
}

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(RELEASE_HOP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Maka-community-discovery")
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(client) => Ok(client),
        Err(error) => Err(error.clone()),
    }
}

fn cached_probe(state: &ProbeState, repo: &str) -> Option<CommunityReleaseReply> {
    let now = Instant::now();
    let mut cache = state.cache.lock().expect("community release cache");
    match cache.get(repo) {
        Some(entry) if entry.expires > now => Some(entry.reply.clone()),
        Some(_) => {
            cache.remove(repo);
            None
        }
        None => None,
    }
}

fn cache_probe(state: &ProbeState, repo: &str, reply: CommunityReleaseReply) {
    let now = Instant::now();
    let mut cache = state.cache.lock().expect("community release cache");
    cache.retain(|_, entry| entry.expires > now);
    if cache.len() >= CACHE_MAX_ENTRIES && !cache.contains_key(repo) {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.expires)
            .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(
        repo.to_owned(),
        CachedProbe {
            reply,
            expires: now + CACHE_TTL,
        },
    );
}

struct ProbeFlight {
    state: &'static ProbeState,
    repo: String,
    sender: watch::Sender<Option<ProbeResult>>,
    finished: bool,
}

impl ProbeFlight {
    fn finish(&mut self, result: ProbeResult) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.sender.send_replace(Some(result));
        self.state
            .flights
            .lock()
            .expect("community release flights")
            .remove(&self.repo);
    }
}

impl Drop for ProbeFlight {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Err("Community release check was interrupted.".into()));
        }
    }
}

enum ProbeClaim {
    Ready(ProbeResult),
    Follow(watch::Receiver<Option<ProbeResult>>),
    Lead(ProbeFlight),
}

fn claim_probe(state: &'static ProbeState, repo: &str) -> ProbeClaim {
    let mut flights = state.flights.lock().expect("community release flights");
    if let Some(sender) = flights.get(repo) {
        return ProbeClaim::Follow(sender.subscribe());
    }
    if flights.len() >= MAX_IN_FLIGHT_PROBES {
        return ProbeClaim::Ready(Err("Too many concurrent community release checks.".into()));
    }
    let (sender, _) = watch::channel::<Option<ProbeResult>>(None);
    flights.insert(repo.to_owned(), sender.clone());
    ProbeClaim::Lead(ProbeFlight {
        state,
        repo: repo.to_owned(),
        sender,
        finished: false,
    })
}

async fn follow_probe(mut receiver: watch::Receiver<Option<ProbeResult>>) -> ProbeResult {
    loop {
        if let Some(result) = receiver.borrow_and_update().clone() {
            return result;
        }
        if receiver.changed().await.is_err() {
            return Err("Community release check was interrupted.".into());
        }
    }
}

async fn probe_release(repo: &str) -> ProbeResult {
    let state = probe_state();
    if let Some(reply) = cached_probe(state, repo) {
        return Ok(reply);
    }
    match claim_probe(state, repo) {
        ProbeClaim::Ready(result) => result,
        ProbeClaim::Follow(receiver) => follow_probe(receiver).await,
        ProbeClaim::Lead(mut flight) => {
            if let Some(reply) = cached_probe(state, repo) {
                flight.finish(Ok(reply.clone()));
                return Ok(reply);
            }
            let result = match tokio::time::timeout(RELEASE_TIMEOUT, async {
                let _permit = state
                    .permits
                    .acquire()
                    .await
                    .map_err(|_| "Community release probe limit closed.".to_owned())?;
                inspect_release_bundle(repo).await
            })
            .await
            {
                Ok(result) => result,
                Err(_) => Err("Timed out checking community plugin release.".to_owned()),
            };
            if let Ok(reply) = &result {
                cache_probe(state, repo, reply.clone());
            }
            flight.finish(result.clone());
            result
        }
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
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    valid_part(owner) && valid_part(name)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_nibble(bytes[index + 1]), hex_nibble(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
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

fn extract_release_tag(url: &Url) -> Option<String> {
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

async fn inspect_release_bundle(repo: &str) -> Result<CommunityReleaseReply, String> {
    let client = client()?;
    let mut current = Url::parse(&format!(
        "https://github.com/{repo}/releases/latest/download/{PLUGIN_ASSET}"
    ))
    .map_err(|error| error.to_string())?;
    let mut tag = None;
    for _ in 0..=MAX_REDIRECTS {
        let response = client
            .head(current.clone())
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        let status = response.status();
        if status.is_success() {
            return Ok(CommunityReleaseReply {
                installable: true,
                tag,
            });
        }
        if matches!(
            status,
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
        ) {
            return Ok(CommunityReleaseReply {
                installable: false,
                tag: None,
            });
        }
        if !status.is_redirection() {
            return Err(format!(
                "Could not check plugin release (HTTP {}).",
                status.as_u16()
            ));
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| "Unexpected redirect while checking plugin release.".to_owned())?;
        let next = current.join(location).map_err(|error| error.to_string())?;
        if next.scheme() != "https" {
            return Err("Unexpected non-HTTPS redirect while checking plugin release.".into());
        }
        if tag.is_none() {
            tag = extract_release_tag(&next);
        }
        current = next;
    }
    Err("Too many redirects while checking plugin release.".into())
}

async fn community_release(
    State(api): State<Api>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CommunityReleaseReply>> {
    let token = TokenHash::new(bearer(&headers)?);
    api.store
        .transaction(move |db, _| directory::web::whoami(db, token))
        .await?;
    let repo = query
        .as_deref()
        .and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "repo")
                .map(|(_, value)| value.into_owned())
        })
        .ok_or(Error::Invalid("missing GitHub repository name"))?;
    if !valid_repo_slug(&repo) {
        return Err(Error::Invalid("invalid GitHub repository name"));
    }
    probe_release(&repo).await.map(Json).map_err(|reason| {
        tracing::warn!(%repo, %reason, "Could not check community plugin release");
        Error::Unavailable("could not check community plugin release")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_release_probes_until_expiry() {
        let state = ProbeState::new();
        let reply = CommunityReleaseReply {
            installable: true,
            tag: Some("v1.2.3".into()),
        };
        assert!(cached_probe(&state, "acme/timer").is_none());
        cache_probe(&state, "acme/timer", reply.clone());
        assert_eq!(
            cached_probe(&state, "acme/timer").unwrap().tag.as_deref(),
            Some("v1.2.3")
        );
        state.cache.lock().unwrap().insert(
            "acme/expired".into(),
            CachedProbe {
                reply,
                expires: Instant::now() - Duration::from_secs(1),
            },
        );
        assert!(cached_probe(&state, "acme/expired").is_none());
        assert!(!state.cache.lock().unwrap().contains_key("acme/expired"));
    }

    #[tokio::test]
    async fn coalesces_probes_for_the_same_repo() {
        let state: &'static ProbeState = Box::leak(Box::new(ProbeState::new()));
        let ProbeClaim::Lead(mut flight) = claim_probe(state, "acme/timer") else {
            panic!("expected the first probe to lead");
        };
        let ProbeClaim::Follow(receiver) = claim_probe(state, "acme/timer") else {
            panic!("expected the second probe to follow");
        };
        flight.finish(Ok(CommunityReleaseReply {
            installable: true,
            tag: Some("v1.2.3".into()),
        }));
        let followed = follow_probe(receiver).await.unwrap();
        assert_eq!(followed.tag.as_deref(), Some("v1.2.3"));
        let next = claim_probe(state, "acme/timer");
        assert!(matches!(next, ProbeClaim::Lead(_)));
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
    fn extracts_release_tags_from_github_download_redirects() {
        let url = Url::parse(
            "https://github.com/acme/timer/releases/download/v1.2.3%2B4/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(extract_release_tag(&url).as_deref(), Some("v1.2.3+4"));
        let nested = Url::parse(
            "https://github.com/acme/timer/releases/download/release%2Fv2/plugin.maka-plugin",
        )
        .unwrap();
        assert_eq!(extract_release_tag(&nested).as_deref(), Some("release/v2"));
        assert_eq!(
            extract_release_tag(
                &Url::parse("https://objects.githubusercontent.com/releases/download/v1/file")
                    .unwrap()
            ),
            None
        );
    }
}
