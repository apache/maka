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

//! Explicit package URL installation. Method admission authorizes this download;
//! downloaded packages still pass the ordinary immutable bundle validator.
use super::*;
use maka_plugin_core::deployment::management::PackageUrlInstall;
use sha2::{Digest, Sha256};
use std::error::Error as _;
use tokio_util::sync::CancellationToken;

fn url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value).map_err(|_| "invalid package URL")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("package URL must be HTTP(S), without embedded credentials or fragment".into());
    }
    Ok(url)
}

fn download_error(context: &str, error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = format!("{context}: {error}");
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

pub async fn download_bundle(
    address: &str,
    digest: Option<&str>,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    let address = url(address)?;
    if digest.is_some_and(|value| {
        value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        return Err("bundle SHA-256 must contain 64 hexadecimal characters".into());
    }
    let client = maka_network::Policy::from_environment_and_system()
        .await
        .map_err(|error| format!("package proxy configuration failed: {error}"))?
        .client_builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt
                .previous()
                .iter()
                .any(|previous| previous == attempt.url())
                || url(attempt.url().as_str()).is_err()
                || (attempt
                    .previous()
                    .last()
                    .is_some_and(|previous| previous.scheme() == "https")
                    && attempt.url().scheme() != "https")
            {
                attempt.error("invalid or repeated package redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|error| download_error("package HTTP client unavailable", error))?;
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err("package download cancelled".into()),
        result = async {
            let mut response = client.get(address).send().await
                .map_err(|error| download_error("package download failed", error))?;
            if !response.status().is_success() { return Err(format!("package server returned HTTP {}", response.status().as_u16())); }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await
                .map_err(|error| download_error("package download interrupted", error))? {
                bytes.try_reserve(chunk.len()).map_err(|_| "package download allocation failed")?;
                bytes.extend_from_slice(&chunk);
            }
            if digest.is_some_and(|expected| !hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(expected)) {
                return Err("bundle SHA-256 mismatch".into());
            }
            Ok(bytes)
        } => result,
    }
}
impl Manager {
    pub(super) async fn install_url(&self, input: Value, context: Context) -> Result<Value> {
        let request: PackageUrlInstall =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        let bytes = match download_bundle(
            &request.url,
            request.sha256.as_deref(),
            &context.scope().cancellation,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(message) => {
                return rejected_diagnostic(ManagementRejection::DownloadFailed, message);
            }
        };
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|e| e.to_string())?;
        ticket.start();
        let package = tokio::task::spawn_blocking(move || {
            let parsed = Package::from_bundle(&bytes);
            ticket.complete(Ok(()));
            parsed
        })
        .await
        .map_err(|_| "package validation worker failed")?;
        let package = match package {
            Ok(package) => package,
            Err(error) => {
                return rejected_diagnostic(ManagementRejection::InvalidBundle, error.to_string());
            }
        };
        let _write = self.writes.lock().await;
        let metadata = self.metadata().await?;
        if request.expected_revision != metadata.source.reference.revision {
            return conflict(metadata.source.reference.revision);
        }
        if context.scope().cancellation.is_cancelled() {
            return Err("package installation cancelled".into());
        }
        self.install_package(request.expected_revision, package, metadata)
            .await
    }
}
