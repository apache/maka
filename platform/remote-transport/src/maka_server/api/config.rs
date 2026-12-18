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

use super::{Api, ApiResult, Error, TimedJson, bearer};
use crate::maka_server::{
    directory::{TokenHash, config},
    wire::*,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, RawQuery, State},
    http::{HeaderMap, StatusCode, header::CACHE_CONTROL},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::collections::BTreeSet;
use url::Url;

pub(super) fn router() -> Router<Api> {
    Router::new()
        .route("/api/v1/config/publish", post(publish))
        .route("/api/v1/config/latest", get(latest))
        .layer(DefaultBodyLimit::max(SHARED_CONFIG_BYTES))
}

async fn publish(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<PublishConfig>,
) -> ApiResult<Json<ConfigRevision>> {
    let token = TokenHash::new(bearer(&headers)?);
    validate(&request.config)?;
    Ok(Json(
        api.store
            .transaction(move |db, _| config::publish(db, token, request))
            .await?,
    ))
}

async fn latest(
    State(api): State<Api>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let token = TokenHash::new(bearer(&headers)?);
    let since = query
        .map(|query| {
            query
                .strip_prefix("sinceRevision=")
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or(Error::Invalid("invalid sinceRevision"))
        })
        .transpose()?;
    let snapshot = api
        .store
        .transaction(move |db, _| config::latest(db, token, since))
        .await?;
    let cache = [(CACHE_CONTROL, "no-store")];
    Ok(match snapshot {
        Some(snapshot) => (cache, Json(snapshot)).into_response(),
        None => (StatusCode::NO_CONTENT, cache).into_response(),
    })
}

fn unique<'a>(values: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    values.into_iter().all(|name| {
        !name.is_empty()
            && name.trim() == name
            && !name.chars().any(char::is_control)
            && seen.insert(name)
    })
}

fn validate(config: &SharedConfig) -> ApiResult<()> {
    if !unique(config.presets.iter().map(|preset| preset.name.as_str()))
        || !unique(config.skills.iter().map(|skill| skill.name.as_str()))
        || !unique(
            config
                .connection_templates
                .iter()
                .map(|template| template.slug.as_str()),
        )
        || !unique(config.model_aliases.keys().map(String::as_str))
    {
        return Err(Error::Invalid(
            "configuration names must be nonempty and unique",
        ));
    }
    for preset in &config.presets {
        if preset.description.trim().is_empty()
            || !config.model_aliases.contains_key(&preset.model_alias)
        {
            return Err(Error::Invalid(
                "preset requires a description and a declared model alias",
            ));
        }
    }
    for target in config.model_aliases.values() {
        if target.connection_slug.is_empty() || target.model_id.is_empty() {
            return Err(Error::Invalid(
                "model alias requires a connection slug and model ID",
            ));
        }
    }
    for skill in &config.skills {
        use sha2::{Digest, Sha256};
        if skill.name.contains(['/', '\\'])
            || skill.sha256.len() != 64
            || !skill
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::Invalid(
                "skill requires a name and a lowercase SHA-256 digest",
            ));
        }
        if skill.sha256 != hex::encode(Sha256::digest(skill.markdown.as_bytes())) {
            return Err(Error::Invalid(
                "shared skill content does not match its digest",
            ));
        }
    }
    for template in &config.connection_templates {
        if let Some(url) = &template.base_url {
            let url =
                Url::parse(url).map_err(|_| Error::Invalid("invalid connection template URL"))?;
            if url.scheme() != "https"
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || matches!(url.host(), Some(url::Host::Domain("localhost")))
                || matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
            {
                return Err(Error::Invalid(
                    "connection template requires a portable HTTPS URL without credentials",
                ));
            }
        }
    }
    if let Some(envelope) = &config.encrypted_credentials
        && (envelope.format.trim().is_empty() || envelope.ciphertext.trim().is_empty())
    {
        return Err(Error::Invalid(
            "encrypted credentials require format and ciphertext",
        ));
    }
    Ok(())
}
