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

//! SSRF-hardened Host-side public HTTPS raster image fetcher for Stage previews.

use super::files::{FILE_STREAM_BYTES, require_user_file_client};
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::artifact::content_digest;
use maka_host_runtime::application::Context;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::error::Error as StdError;
use std::io;
use std::marker::Send;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

pub(super) const MAX_REMOTE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_IMAGE_URL_LEN: usize = 2048;
const MAX_REDIRECTS: usize = 5;
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

const HOST_DENIED_CODE: &str = "agent_remote_image_host_denied";

static PROD_REMOTE_IMAGE_CLIENT: tokio::sync::OnceCell<reqwest::Client> =
    tokio::sync::OnceCell::const_new();

struct SafePublicDnsResolver {
    policy: FetchPolicy,
}

impl Resolve for SafePublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let policy = self.policy;
        Box::pin(async move {
            let lookup =
                tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host.as_str(), 0)))
                    .await
                    .map_err(|_| {
                        Box::new(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "agent_remote_image_dns_timeout",
                        )) as Box<dyn StdError + Send + Sync>
                    })?
                    .map_err(|err| Box::new(err) as Box<dyn StdError + Send + Sync>)?;

            let resolved: Vec<SocketAddr> = lookup.collect();
            if resolved.is_empty()
                || resolved
                    .iter()
                    .any(|addr| !is_allowed_dns_ip(addr.ip(), &policy))
            {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    HOST_DENIED_CODE,
                )) as Box<dyn StdError + Send + Sync>);
            }
            let addrs: Addrs = Box::new(resolved.into_iter());
            Ok(addrs)
        })
    }
}

fn build_remote_image_client(policy: FetchPolicy) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent("Maka-Workbench")
        .dns_resolver(Arc::new(SafePublicDnsResolver { policy }))
        .build()
        .map_err(|_| "agent_remote_image_fetch_failed".into())
}

fn build_proxied_remote_image_client(
    network: &maka_network::Policy,
) -> Result<reqwest::Client, String> {
    network
        .client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent("Maka-Workbench")
        .build()
        .map_err(|_| "agent_remote_image_fetch_failed".into())
}

async fn remote_image_client(policy: FetchPolicy) -> Result<reqwest::Client, String> {
    if !policy.is_custom_test_policy() {
        let client = PROD_REMOTE_IMAGE_CLIENT
            .get_or_try_init(|| async {
                // Platform TLS certificate verification initializes synchronously; keep it off Tokio workers.
                tokio::task::spawn_blocking(move || build_remote_image_client(policy))
                    .await
                    .map_err(|_| "agent_remote_image_fetch_failed".to_owned())?
            })
            .await?;
        return Ok(client.clone());
    }
    tokio::task::spawn_blocking(move || build_remote_image_client(policy))
        .await
        .map_err(|_| "agent_remote_image_fetch_failed".to_owned())?
}

async fn proxied_remote_image_client(
    network: maka_network::Policy,
) -> Result<reqwest::Client, String> {
    // Platform TLS certificate verification initializes synchronously; keep it off Tokio workers.
    tokio::task::spawn_blocking(move || build_proxied_remote_image_client(&network))
        .await
        .map_err(|_| "agent_remote_image_fetch_failed".to_owned())?
}

fn classify_reqwest_error(err: &reqwest::Error) -> String {
    let mut source: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(current) = source {
        if current.to_string().contains(HOST_DENIED_CODE) {
            return HOST_DENIED_CODE.into();
        }
        source = current.source();
    }
    "agent_remote_image_fetch_failed".into()
}

const INTERNAL_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".internal",
    ".localdomain",
    ".home.arpa",
    ".lan",
    ".home",
    ".corp",
    ".intranet",
    ".arpa",
];

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FetchPolicy {
    #[cfg(test)]
    pub(super) allow_http_for_test: bool,
    #[cfg(test)]
    pub(super) allow_loopback_for_test: bool,
    #[cfg(test)]
    pub(super) allow_any_port_for_test: bool,
    #[cfg(test)]
    pub(super) max_bytes_for_test: Option<usize>,
}

impl FetchPolicy {
    fn max_bytes(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.max_bytes_for_test {
            return limit;
        }
        MAX_REMOTE_IMAGE_BYTES
    }

    fn allows_http(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_http_for_test
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn allows_loopback(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_loopback_for_test
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn allows_any_port(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_any_port_for_test
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn is_custom_test_policy(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_http_for_test
                || self.allow_loopback_for_test
                || self.allow_any_port_for_test
                || self.max_bytes_for_test.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

pub(super) fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    if a == 0 || a == 10 || a == 127 || a >= 224 {
        return false;
    }
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    if a == 169 && b == 254 {
        return false;
    }
    if a == 172 && (16..=31).contains(&b) {
        return false;
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    if a == 192 && b == 88 && c == 99 {
        return false;
    }
    if a == 192 && b == 168 {
        return false;
    }
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    if a == 198 && b == 51 && c == 100 {
        return false;
    }
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    true
}

pub(super) fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.to_ipv4_mapped().is_some()
    {
        return false;
    }
    let seg = ip.segments();
    // Only admit globally routable unicast (2000::/3), excluding special/reserved blocks.
    if (seg[0] & 0xe000) != 0x2000 {
        return false;
    }
    // 2001::/32 (Teredo), 2001:2::/48 (benchmarking), 2001:10::/28 (ORCHID), 2001:db8::/32 (docs)
    if seg[0] == 0x2001
        && (seg[1] == 0
            || (seg[1] == 0x0002 && seg[2] == 0)
            || (seg[1] & 0xfff0) == 0x0010
            || seg[1] == 0x0db8)
    {
        return false;
    }
    // 2002::/16 (6to4 embeds arbitrary IPv4)
    if seg[0] == 0x2002 {
        return false;
    }
    true
}

pub(super) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_allowed_ip(ip: IpAddr, policy: &FetchPolicy) -> bool {
    is_public_ip(ip) || (policy.allows_loopback() && ip.is_loopback())
}

// Local TUN/Fake-IP clients (Clash, Surge, Sing-box) resolve public domains into RFC 2544
// 198.18.0.0/15; URL literals in that range remain rejected by validate_remote_image_url.
fn is_tun_fake_ipv4(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 198 && matches!(v4.octets()[1], 18 | 19))
}

fn is_allowed_dns_ip(ip: IpAddr, policy: &FetchPolicy) -> bool {
    is_allowed_ip(ip, policy) || is_tun_fake_ipv4(ip)
}

fn has_control_or_whitespace(value: &str) -> bool {
    value
        .chars()
        .any(|ch| ch <= ' ' || ('\u{7f}'..='\u{9f}').contains(&ch))
}

fn has_valid_tld(tld: &str) -> bool {
    if let Some(rest) = tld.strip_prefix("xn--") {
        rest.len() >= 2
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    } else {
        tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_lowercase())
    }
}

fn has_safe_raster_extension(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or("");
    if leaf.is_empty() || leaf.starts_with('.') {
        return false;
    }
    let Some((stem, ext)) = leaf.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp"
    )
}

pub(super) fn validate_remote_image_url(
    raw: &str,
    require_raster_ext: bool,
    policy: &FetchPolicy,
) -> Result<Url, String> {
    if raw.is_empty()
        || raw.len() > MAX_REMOTE_IMAGE_URL_LEN
        || has_control_or_whitespace(raw)
        || raw.contains('\\')
    {
        return Err("agent_remote_image_invalid_url".into());
    }
    let lower_prefix = raw.get(..8).map(str::to_ascii_lowercase);
    let is_https_prefix = lower_prefix.as_deref() == Some("https://");
    let is_http_prefix = policy.allows_http()
        && raw.get(..7).map(str::to_ascii_lowercase).as_deref() == Some("http://");
    if !is_https_prefix && !is_http_prefix {
        return Err("agent_remote_image_invalid_url".into());
    }
    let scheme_len = if is_https_prefix { 8 } else { 7 };
    let after_scheme = &raw[scheme_len..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let raw_authority = &after_scheme[..authority_end];
    if raw_authority.is_empty() || raw_authority.contains('@') {
        return Err("agent_remote_image_invalid_url".into());
    }

    let parsed = Url::parse(raw).map_err(|_| "agent_remote_image_invalid_url")?;
    let scheme_ok =
        parsed.scheme() == "https" || (policy.allows_http() && parsed.scheme() == "http");
    if !scheme_ok || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("agent_remote_image_invalid_url".into());
    }
    if !policy.allows_any_port() && parsed.port().is_some_and(|port| port != 443) {
        return Err("agent_remote_image_port_denied".into());
    }

    let raw_host = parsed.host_str().ok_or("agent_remote_image_invalid_url")?;
    if let Some(bracketed) = raw_host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        let v6 = bracketed
            .parse::<Ipv6Addr>()
            .map_err(|_| "agent_remote_image_host_denied")?;
        if !(policy.allows_loopback() && v6.is_loopback()) {
            return Err("agent_remote_image_host_denied".into());
        }
    } else if let Ok(v4) = raw_host.parse::<Ipv4Addr>() {
        if !is_allowed_ip(IpAddr::V4(v4), policy) {
            return Err("agent_remote_image_host_denied".into());
        }
    } else {
        let host = raw_host.to_ascii_lowercase();
        if host.is_empty() || host.ends_with('.') {
            return Err("agent_remote_image_host_denied".into());
        }
        if !(policy.allows_loopback() && host == "localhost") {
            if host == "localhost"
                || INTERNAL_SUFFIXES
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
            {
                return Err("agent_remote_image_host_denied".into());
            }
            let labels: Vec<&str> = host.split('.').collect();
            if labels.len() < 2
                || labels.iter().any(|label| label.is_empty())
                || !has_valid_tld(labels.last().copied().unwrap_or(""))
            {
                return Err("agent_remote_image_host_denied".into());
            }
        }
    }

    if require_raster_ext && !has_safe_raster_extension(parsed.path()) {
        return Err("agent_remote_image_unsupported_type".into());
    }

    Ok(parsed)
}

fn is_allowed_content_type(header_value: Option<&str>) -> bool {
    let Some(raw) = header_value else {
        return true;
    };
    let media_type = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        media_type.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "application/octet-stream"
            | "binary/octet-stream"
    )
}

pub(super) struct VerifiedRemoteImage {
    pub(super) bytes: Vec<u8>,
    pub(super) mime_type: String,
    pub(super) digest: String,
}

pub(super) async fn fetch_verified_remote_image(
    raw_url: &str,
    policy: FetchPolicy,
    network: &maka_network::Policy,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<VerifiedRemoteImage, String> {
    let mut current = validate_remote_image_url(raw_url, true, &policy)?;
    let max_bytes = policy.max_bytes();
    let mut direct_client: Option<reqwest::Client> = None;
    let mut proxied_client: Option<reqwest::Client> = None;

    for hop in 0..=MAX_REDIRECTS {
        if cancellation.is_cancelled() || stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }

        let client = if network.routes_via_proxy(&current) {
            if proxied_client.is_none() {
                proxied_client = Some(proxied_remote_image_client(network.clone()).await?);
            }
            proxied_client.as_ref().expect("proxied client initialized")
        } else {
            if direct_client.is_none() {
                direct_client = Some(remote_image_client(policy).await?);
            }
            direct_client.as_ref().expect("direct client initialized")
        };

        let mut response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err("agent_files_cancelled".into()),
            _ = stop.cancelled() => return Err("agent_files_cancelled".into()),
            res = client
                .get(current.clone())
                .header(reqwest::header::ACCEPT, "image/png, image/jpeg, image/gif, image/webp")
                .send() => {
                res.map_err(|err| classify_reqwest_error(&err))?
            }
        };

        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_REDIRECTS {
                return Err("agent_remote_image_too_many_redirects".into());
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("agent_remote_image_invalid_url")?;
            let next = current
                .join(location)
                .map_err(|_| "agent_remote_image_invalid_url")?;
            current = validate_remote_image_url(next.as_str(), false, &policy)?;
            continue;
        }

        if !status.is_success() {
            return Err("agent_remote_image_fetch_failed".into());
        }

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok());
        if !is_allowed_content_type(content_type) {
            return Err("agent_remote_image_unsupported_type".into());
        }

        if response
            .content_length()
            .is_some_and(|len| len > max_bytes as u64)
        {
            return Err("agent_remote_image_too_large".into());
        }

        let mut bytes = Vec::new();
        let mut sniffed = false;
        while let Some(chunk) = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err("agent_files_cancelled".into()),
            _ = stop.cancelled() => return Err("agent_files_cancelled".into()),
            next = response.chunk() => next.map_err(|_| "agent_remote_image_fetch_failed")?,
        } {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                return Err("agent_remote_image_too_large".into());
            }
            bytes
                .try_reserve(chunk.len())
                .map_err(|_| "agent_remote_image_too_large")?;
            bytes.extend_from_slice(&chunk);
            if !sniffed && bytes.len() >= 12 {
                sniffed = true;
                if !matches!(
                    maka_agent_facts::attachment::sniff_binary_mime(&bytes),
                    Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
                ) {
                    return Err("agent_remote_image_unsupported_type".into());
                }
            }
        }

        if bytes.is_empty() {
            return Err("agent_remote_image_unsupported_type".into());
        }

        let validated = tokio::task::spawn_blocking(move || {
            let mime = maka_fs_tools::image::validate(&bytes)
                .map_err(|_| "agent_remote_image_unsupported_type".to_owned())?;
            let digest = content_digest(&bytes);
            Ok::<_, String>(VerifiedRemoteImage {
                bytes,
                mime_type: mime.to_owned(),
                digest,
            })
        })
        .await
        .map_err(|_| "agent_remote_image_fetch_failed")??;

        return Ok(validated);
    }

    Err("agent_remote_image_too_many_redirects".into())
}

impl Owner {
    pub async fn read_remote_image(
        self: &Arc<Self>,
        input: RemoteImageRead,
        context: Context,
    ) -> Result<Value, String> {
        let scope = context.scope().clone();
        require_user_file_client(&scope.identity)?;
        self.resource_work(&scope, move |owner, scope| {
            Box::pin(async move {
                owner.scoped_session(&scope, &input.session_id).await?;
                let network = match owner.configuration.network_configuration().await {
                    Ok(cfg) => match maka_network::Policy::from_host_settings(
                        &cfg.proxy,
                        cfg.password.as_deref(),
                    )
                    .await
                    {
                        Ok(policy) => policy,
                        Err(_) if cfg.proxy.enabled => {
                            return Err("agent_remote_image_fetch_failed".into());
                        }
                        Err(_) => maka_network::Policy::default(),
                    },
                    Err(_) => maka_network::Policy::default(),
                };
                let image = fetch_verified_remote_image(
                    &input.url,
                    FetchPolicy::default(),
                    &network,
                    &scope.cancellation,
                    &owner.stop,
                )
                .await?;
                owner.scoped_session(&scope, &input.session_id).await?;

                let total = image.bytes.len() as u64;
                owner
                    .emit_file_part(
                        FileReadPart::Begin {
                            version: image.digest.clone(),
                            digest: image.digest.clone(),
                            bytes: total,
                            content: FileContent::Image {
                                mime_type: image.mime_type,
                            },
                        },
                        &context,
                    )
                    .await?;
                let mut offset = 0;
                while offset < image.bytes.len() {
                    let end = (offset + FILE_STREAM_BYTES).min(image.bytes.len());
                    owner
                        .emit_file_part(
                            FileReadPart::Chunk {
                                offset: offset as u64,
                                data: STANDARD.encode(&image.bytes[offset..end]),
                            },
                            &context,
                        )
                        .await?;
                    offset = end;
                }
                owner.scoped_session(&scope, &input.session_id).await?;
                owner
                    .emit_file_part(
                        FileReadPart::End {
                            version: image.digest.clone(),
                            digest: image.digest,
                            bytes: total,
                        },
                        &context,
                    )
                    .await?;
                Ok(Value::Null)
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::{HeaderMap, HeaderValue, StatusCode},
        routing::get,
    };

    // Valid minimal 1x1 RGBA PNG.
    const VALID_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60,
        0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x46, 0xF5, 0x7E, 0x19, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    async fn spawn_server(router: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (addr, handle)
    }

    #[test]
    fn url_and_ip_validation_enforces_strict_ssrf_port_and_raster_boundaries() {
        let prod = FetchPolicy::default();

        for valid in [
            "https://cdn.example.com/chart.png",
            "https://cdn.example.com:443/chart.JPG?v=2",
            "https://93.184.216.34/pic.webp",
            "https://images.example.org/anim.gif",
        ] {
            assert!(
                validate_remote_image_url(valid, true, &prod).is_ok(),
                "expected valid: {valid}"
            );
        }

        for rejected in [
            "",
            "http://cdn.example.com/a.png",
            "https://cdn.example.com:8443/a.png",
            "https://cdn.example.com:22/a.png",
            "https://user:pass@cdn.example.com/a.png",
            "https://cdn.example.com\\a.png",
            "https://cdn.example.com/a.svg",
            "https://cdn.example.com/notapng",
            "https://cdn.example.com/evil_png",
            "https://cdn.example.com/file_jpg",
            "https://cdn.example.com/.png",
            "https://localhost/a.png",
            "https://printer.local/a.png",
            "https://metadata.google.internal/a.png",
            "https://intranet/a.png",
            "https://127.0.0.1/a.png",
            "https://10.0.0.1/a.png",
            "https://100.64.0.1/a.png",
            "https://169.254.169.254/latest/a.png",
            "https://172.16.0.1/a.png",
            "https://192.168.1.1/a.png",
            "https://198.18.0.1/a.png",
            "https://198.19.255.254/a.png",
            "https://[::1]/a.png",
            "https://[::ffff:127.0.0.1]/a.png",
            "https://[fe80::1]/a.png",
            "https://[fc00::1]/a.png",
        ] {
            assert!(
                validate_remote_image_url(rejected, true, &prod).is_err(),
                "expected reject: {rejected}"
            );
        }

        // Direct DNS IP validation covers both IPv4 and IPv6 special/reserved ranges.
        assert!(is_public_ip("93.184.216.34".parse().unwrap()));
        assert!(is_public_ip(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        ));
        for private_ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.5",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.0.1",
            "224.0.0.1",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:93.184.216.34",
            "64:ff9b::1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "2002::1",
        ] {
            assert!(
                !is_public_ip(private_ip.parse().unwrap()),
                "expected non-public IP: {private_ip}"
            );
        }
    }

    #[tokio::test]
    async fn fetcher_blocks_disguised_svg_redirects_to_private_ips_loops_and_oversize() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let router = Router::new()
                .route(
                    "/ok.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert("content-type", HeaderValue::from_static("image/png"));
                        (StatusCode::OK, headers, VALID_PNG)
                    }),
                )
                .route(
                    "/svg-header.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert("content-type", HeaderValue::from_static("image/svg+xml"));
                        (
                        StatusCode::OK,
                        headers,
                        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>"
                            .as_slice(),
                    )
                    }),
                )
                .route(
                    "/svg-disguised.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert("content-type", HeaderValue::from_static("image/png"));
                        (
                        StatusCode::OK,
                        headers,
                        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>"
                            .as_slice(),
                    )
                    }),
                )
                .route(
                    "/html-disguised.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert(
                            "content-type",
                            HeaderValue::from_static("application/octet-stream"),
                        );
                        (
                            StatusCode::OK,
                            headers,
                            b"<!doctype html><html><body>hi</body></html>".as_slice(),
                        )
                    }),
                )
                .route(
                    "/redirect-metadata.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert(
                            "location",
                            HeaderValue::from_static("https://169.254.169.254/latest/meta-data"),
                        );
                        (StatusCode::FOUND, headers, "")
                    }),
                )
                .route(
                    "/redirect-cdn.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers
                            .insert("location", HeaderValue::from_static("/signed-blob?sig=abc"));
                        (StatusCode::FOUND, headers, "")
                    }),
                )
                .route(
                    "/signed-blob",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert("content-type", HeaderValue::from_static("image/png"));
                        (StatusCode::OK, headers, VALID_PNG)
                    }),
                )
                .route(
                    "/loop.png",
                    get(|| async {
                        let mut headers = HeaderMap::new();
                        headers.insert("location", HeaderValue::from_static("/loop.png"));
                        (StatusCode::FOUND, headers, "")
                    }),
                )
                .route(
                    "/oversize.png",
                    get(|| async {
                        let mut body = VALID_PNG.to_vec();
                        body.resize(4096, 0);
                        let mut headers = HeaderMap::new();
                        headers.insert("content-type", HeaderValue::from_static("image/png"));
                        (StatusCode::OK, headers, body)
                    }),
                );

            let (addr, server) = spawn_server(router).await;
            let cancel = CancellationToken::new();
            let stop = CancellationToken::new();
            let policy = FetchPolicy {
                allow_http_for_test: true,
                allow_loopback_for_test: true,
                allow_any_port_for_test: true,
                max_bytes_for_test: Some(1024),
            };
            let direct = maka_network::Policy::default();

            // 1. Valid PNG succeeds.
            let ok = fetch_verified_remote_image(
                &format!("http://{addr}/ok.png"),
                policy,
                &direct,
                &cancel,
                &stop,
            )
            .await
            .expect("valid png");
            assert_eq!(ok.mime_type, "image/png");
            assert_eq!(ok.bytes, VALID_PNG);
            assert_eq!(ok.digest, content_digest(VALID_PNG));

            // 2. Valid 1-hop redirect to extensionless signed CDN blob returning PNG succeeds.
            let redirected = fetch_verified_remote_image(
                &format!("http://{addr}/redirect-cdn.png"),
                policy,
                &direct,
                &cancel,
                &stop,
            )
            .await
            .expect("valid cdn redirect");
            assert_eq!(redirected.mime_type, "image/png");
            assert_eq!(redirected.bytes, VALID_PNG);

            // 3. Disguised SVG (both image/svg+xml header AND lying image/png header) rejected.
            for path in [
                "/svg-header.png",
                "/svg-disguised.png",
                "/html-disguised.png",
            ] {
                let err = fetch_verified_remote_image(
                    &format!("http://{addr}{path}"),
                    policy,
                    &direct,
                    &cancel,
                    &stop,
                )
                .await
                .err()
                .expect("disguised non-raster must fail");
                assert_eq!(err, "agent_remote_image_unsupported_type", "{path}");
            }

            // 4. Redirect to link-local metadata IP is rejected on the redirect hop.
            let ssrf = fetch_verified_remote_image(
                &format!("http://{addr}/redirect-metadata.png"),
                policy,
                &direct,
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("metadata redirect must fail");
            assert_eq!(ssrf, "agent_remote_image_host_denied");

            // 5. Redirect loop stops at MAX_REDIRECTS.
            let looped = fetch_verified_remote_image(
                &format!("http://{addr}/loop.png"),
                policy,
                &direct,
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("redirect loop must fail");
            assert_eq!(looped, "agent_remote_image_too_many_redirects");

            // 6. Oversized image exceeds max_bytes limit and is aborted.
            let oversize = fetch_verified_remote_image(
                &format!("http://{addr}/oversize.png"),
                policy,
                &direct,
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("oversize must fail");
            assert_eq!(oversize, "agent_remote_image_too_large");

            server.abort();
        })
        .await
        .expect("offline local remote_image test timed out");
    }

    #[test]
    fn dns_policy_allows_tun_fake_ip_for_public_domains_while_blocking_private_and_literals() {
        let prod = FetchPolicy::default();
        assert!(!is_public_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_public_ipv4(Ipv4Addr::new(198, 19, 255, 254)));
        assert!(is_allowed_dns_ip(
            IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
            &prod
        ));
        assert!(is_allowed_dns_ip(
            IpAddr::V4(Ipv4Addr::new(198, 19, 10, 2)),
            &prod
        ));
        for denied in [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            assert!(
                !is_allowed_dns_ip(denied, &prod),
                "expected denied: {denied}"
            );
        }
        assert_eq!(
            validate_remote_image_url("https://198.18.0.1/a.png", true, &prod),
            Err("agent_remote_image_host_denied".into())
        );
    }

    #[tokio::test]
    async fn fetch_routes_through_configured_proxy_and_still_blocks_ssrf_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        tokio::time::timeout(Duration::from_secs(10), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind proxy listener");
            let proxy_addr = listener.local_addr().expect("proxy addr");
            let proxy_task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = stream.read(&mut buf).await else {
                            return;
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        if first_line.contains("/proxied.png") {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                VALID_PNG.len()
                            );
                            let _ = stream.write_all(head.as_bytes()).await;
                            let _ = stream.write_all(VALID_PNG).await;
                        } else if first_line.contains("/redirect-ssrf.png") {
                            let resp = "HTTP/1.1 302 Found\r\nLocation: https://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else {
                            let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes()).await;
                        }
                        let _ = stream.shutdown().await;
                    });
                }
            });

            let proxy_settings = maka_agent_facts::configuration::policy::NetworkProxy {
                enabled: true,
                protocol: maka_agent_facts::configuration::policy::ProxyProtocol::Http,
                host: "127.0.0.1".into(),
                port: proxy_addr.port(),
                auth_enabled: false,
                username: String::new(),
                bypass_list: Vec::new(),
                auto_bypass_domains: Vec::new(),
            };
            let network = maka_network::Policy::from_settings(&proxy_settings, None)
                .expect("build manual proxy policy");
            let policy = FetchPolicy {
                allow_http_for_test: true,
                allow_loopback_for_test: false,
                allow_any_port_for_test: true,
                max_bytes_for_test: Some(1024),
            };
            let cancel = CancellationToken::new();
            let stop = CancellationToken::new();

            let ok = fetch_verified_remote_image(
                "http://images.example.test/proxied.png",
                policy,
                &network,
                &cancel,
                &stop,
            )
            .await
            .expect("proxied png should succeed");
            assert_eq!(ok.mime_type, "image/png");
            assert_eq!(ok.bytes, VALID_PNG);

            let ssrf_redirect = fetch_verified_remote_image(
                "http://images.example.test/redirect-ssrf.png",
                policy,
                &network,
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("ssrf redirect via proxy must still be rejected");
            assert_eq!(ssrf_redirect, "agent_remote_image_host_denied");

            let literal_fake_ip = fetch_verified_remote_image(
                "http://198.18.0.1/proxied.png",
                policy,
                &network,
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("literal 198.18.0.1 must be rejected even with proxy");
            assert_eq!(literal_fake_ip, "agent_remote_image_host_denied");

            proxy_task.abort();
        })
        .await
        .expect("proxy remote_image test timed out");
    }
}
