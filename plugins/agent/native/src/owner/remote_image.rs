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

static PROD_STRICT_REMOTE_IMAGE_CLIENT: tokio::sync::OnceCell<reqwest::Client> =
    tokio::sync::OnceCell::const_new();
static PROD_NATIVE_TUN_REMOTE_IMAGE_CLIENT: tokio::sync::OnceCell<reqwest::Client> =
    tokio::sync::OnceCell::const_new();

struct SafePublicDnsResolver {
    policy: FetchPolicy,
}

fn validate_resolved_addrs(addrs: &[SocketAddr], policy: &FetchPolicy) -> bool {
    !addrs.is_empty()
        && addrs
            .iter()
            .all(|addr| is_allowed_dns_ip(addr.ip(), policy))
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
            if !validate_resolved_addrs(&resolved, &policy) {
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

// reqwest resolves socks4:// and socks5:// target hostnames via tokio::net::lookup_host,
// bypassing SafePublicDnsResolver. Only remote-DNS proxies (http/https/socks5h) are admitted.
fn validate_remote_image_proxy(proxy: &Url) -> Result<(), String> {
    match proxy.scheme() {
        "http" | "https" | "socks5h" => Ok(()),
        "socks4" | "socks5" => Err(HOST_DENIED_CODE.into()),
        _ => Err("agent_remote_image_fetch_failed".into()),
    }
}

fn build_proxied_remote_image_client(proxy: &Url) -> Result<reqwest::Client, String> {
    maka_network::Policy::client_builder_for_proxy(proxy)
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
        let cell = if policy.allow_tun_fake_ip {
            &PROD_NATIVE_TUN_REMOTE_IMAGE_CLIENT
        } else {
            &PROD_STRICT_REMOTE_IMAGE_CLIENT
        };
        let client = cell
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

async fn proxied_remote_image_client(proxy: Url) -> Result<reqwest::Client, String> {
    // Platform TLS certificate verification initializes synchronously; keep it off Tokio workers.
    tokio::task::spawn_blocking(move || build_proxied_remote_image_client(&proxy))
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
    pub(super) allow_tun_fake_ip: bool,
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
    pub(super) fn for_identity(identity: &maka_capabilities::call::Identity) -> Self {
        Self {
            allow_tun_fake_ip: matches!(identity, maka_capabilities::call::Identity::Native),
            ..Self::default()
        }
    }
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

// Local native desktop TUN/Fake-IP clients resolve public domains into RFC 2544 198.18.0.0/15;
// URL literals and remote-host callers stay strictly on public IPs.
fn is_tun_fake_ipv4(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 198 && matches!(v4.octets()[1], 18 | 19))
}

fn is_allowed_dns_ip(ip: IpAddr, policy: &FetchPolicy) -> bool {
    is_allowed_ip(ip, policy) || (policy.allow_tun_fake_ip && is_tun_fake_ipv4(ip))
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

async fn resolve_hop_proxy(
    network: &maka_network::Policy,
    url: Url,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<Option<Url>, String> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err("agent_files_cancelled".into()),
        _ = stop.cancelled() => Err("agent_files_cancelled".into()),
        res = tokio::time::timeout(CONNECT_TIMEOUT, network.resolve_proxy(&url)) => {
            match res {
                Ok(Ok(proxy)) => Ok(proxy),
                Ok(Err(_)) | Err(_) => Err("agent_remote_image_fetch_failed".into()),
            }
        }
    }
}

pub(super) async fn fetch_verified_remote_image(
    raw_url: &str,
    policy: FetchPolicy,
    network: &maka_network::Policy,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<VerifiedRemoteImage, String> {
    fetch_verified_remote_image_with_route_resolver(
        raw_url,
        policy,
        |url| resolve_hop_proxy(network, url, cancellation, stop),
        cancellation,
        stop,
    )
    .await
}

async fn fetch_verified_remote_image_with_route_resolver<F, Fut>(
    raw_url: &str,
    policy: FetchPolicy,
    mut resolve_route: F,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<VerifiedRemoteImage, String>
where
    F: FnMut(Url) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Url>, String>>,
{
    let mut current = validate_remote_image_url(raw_url, true, &policy)?;
    let max_bytes = policy.max_bytes();
    let mut direct_client: Option<reqwest::Client> = None;
    let mut proxied_client: Option<(Url, reqwest::Client)> = None;

    for hop in 0..=MAX_REDIRECTS {
        if cancellation.is_cancelled() || stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }

        let client = match resolve_route(current.clone()).await? {
            Some(proxy) => {
                validate_remote_image_proxy(&proxy)?;
                let reuse = proxied_client
                    .as_ref()
                    .is_some_and(|(cached_url, _)| cached_url == &proxy);
                if !reuse {
                    let built = proxied_remote_image_client(proxy.clone()).await?;
                    proxied_client = Some((proxy, built));
                }
                &proxied_client
                    .as_ref()
                    .expect("proxied client initialized")
                    .1
            }
            None => {
                if direct_client.is_none() {
                    direct_client = Some(remote_image_client(policy).await?);
                }
                direct_client.as_ref().expect("direct client initialized")
            }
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

async fn resolve_remote_image_network_policy<CFut, CErr, PFut>(
    load_config: impl FnOnce() -> CFut,
    build_policy: impl FnOnce(
        maka_agent_facts::configuration::policy::NetworkProxy,
        Option<String>,
    ) -> PFut,
) -> Result<maka_network::Policy, String>
where
    CFut: std::future::Future<
            Output = Result<
                (
                    maka_agent_facts::configuration::policy::NetworkProxy,
                    Option<String>,
                ),
                CErr,
            >,
        >,
    PFut: std::future::Future<Output = Result<maka_network::Policy, maka_network::Error>>,
{
    let (proxy, password) = load_config()
        .await
        .map_err(|_| "agent_remote_image_fetch_failed".to_owned())?;
    build_policy(proxy, password)
        .await
        .map_err(|_| "agent_remote_image_fetch_failed".to_owned())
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
                let network = resolve_remote_image_network_policy(
                    || async {
                        owner
                            .configuration
                            .network_configuration()
                            .await
                            .map(|cfg| (cfg.proxy, cfg.password))
                    },
                    |proxy, password| async move {
                        maka_network::Policy::from_host_settings(&proxy, password.as_deref()).await
                    },
                )
                .await?;
                let image = fetch_verified_remote_image(
                    &input.url,
                    FetchPolicy::for_identity(&scope.identity),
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
                allow_tun_fake_ip: false,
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
    fn dns_policy_gates_tun_fake_ip_to_native_identity_only_and_rejects_literals_and_mixed_sets() {
        let strict = FetchPolicy::default();
        let remote = FetchPolicy::for_identity(&maka_capabilities::call::Identity::Remote {
            request_id: uuid::Uuid::nil(),
        });
        let native = FetchPolicy::for_identity(&maka_capabilities::call::Identity::Native);

        assert!(!strict.allow_tun_fake_ip);
        assert!(!remote.allow_tun_fake_ip);
        assert!(native.allow_tun_fake_ip);

        let fake_v4_a = IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1));
        let fake_v4_b = IpAddr::V4(Ipv4Addr::new(198, 19, 255, 254));
        let mapped_fake_v6 = IpAddr::V6(Ipv4Addr::new(198, 18, 0, 1).to_ipv6_mapped());
        let public_v4 = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));

        assert!(!is_public_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_public_ipv4(Ipv4Addr::new(198, 19, 255, 254)));

        // Strict default and remote identities must reject RFC 2544 Fake-IP.
        for policy in [strict, remote] {
            assert!(!is_allowed_dns_ip(fake_v4_a, &policy));
            assert!(!is_allowed_dns_ip(fake_v4_b, &policy));
            assert!(!is_allowed_dns_ip(mapped_fake_v6, &policy));
            assert!(is_allowed_dns_ip(public_v4, &policy));
        }

        // Native local desktop identity admits RFC 2544 IPv4 DNS answers, but never IPv4-mapped IPv6,
        // private IPs, URL literals, or mixed private+fake DNS sets.
        assert!(is_allowed_dns_ip(fake_v4_a, &native));
        assert!(is_allowed_dns_ip(fake_v4_b, &native));
        assert!(!is_allowed_dns_ip(mapped_fake_v6, &native));
        assert!(validate_resolved_addrs(
            &[SocketAddr::new(fake_v4_a, 443)],
            &native
        ));
        assert!(!validate_resolved_addrs(
            &[
                SocketAddr::new(fake_v4_a, 443),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 443),
            ],
            &native
        ));
        assert!(!validate_resolved_addrs(
            &[
                SocketAddr::new(fake_v4_a, 443),
                SocketAddr::new(mapped_fake_v6, 443),
            ],
            &native
        ));

        for denied in [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            mapped_fake_v6,
        ] {
            assert!(
                !is_allowed_dns_ip(denied, &native),
                "expected denied for native: {denied}"
            );
            assert!(
                !is_allowed_dns_ip(denied, &remote),
                "expected denied for remote: {denied}"
            );
        }

        for literal in [
            "https://198.18.0.1/a.png",
            "https://[::ffff:198.18.0.1]/a.png",
        ] {
            assert_eq!(
                validate_remote_image_url(literal, true, &native),
                Err("agent_remote_image_host_denied".into()),
                "literal must be denied even for native: {literal}"
            );
            assert_eq!(
                validate_remote_image_url(literal, true, &remote),
                Err("agent_remote_image_host_denied".into()),
                "literal must be denied for remote: {literal}"
            );
        }
    }

    #[tokio::test]
    async fn network_policy_resolution_fails_closed_without_direct_fallback() {
        let disabled_proxy = maka_agent_facts::configuration::policy::NetworkProxy {
            enabled: false,
            protocol: maka_agent_facts::configuration::policy::ProxyProtocol::Http,
            host: String::new(),
            port: 0,
            auth_enabled: false,
            username: String::new(),
            bypass_list: Vec::new(),
            auto_bypass_domains: Vec::new(),
        };

        // 1. Normal no-proxy configuration succeeds and routes direct.
        let direct = resolve_remote_image_network_policy(
            || async { Ok::<_, String>((disabled_proxy.clone(), None)) },
            |_, _| async { Ok(maka_network::Policy::default()) },
        )
        .await
        .expect("normal no-proxy must succeed");
        let target = Url::parse("https://images.example.com/a.png").unwrap();
        assert_eq!(direct.resolve_proxy(&target).await.unwrap(), None);

        // 2. Configuration read failure aborts instead of falling back to direct.
        let cfg_err = resolve_remote_image_network_policy(
            || async {
                Err::<
                    (
                        maka_agent_facts::configuration::policy::NetworkProxy,
                        Option<String>,
                    ),
                    _,
                >("store read failed")
            },
            |_, _| async { Ok(maka_network::Policy::default()) },
        )
        .await
        .err()
        .expect("config read failure must abort");
        assert_eq!(cfg_err, "agent_remote_image_fetch_failed");

        // 3. Invalid environment proxy fails closed even when manual proxy is disabled.
        let env_err = resolve_remote_image_network_policy(
            || async { Ok::<_, String>((disabled_proxy.clone(), None)) },
            |_, _| async { Err(maka_network::Error::InvalidProxy) },
        )
        .await
        .err()
        .expect("invalid env proxy must abort");
        assert_eq!(env_err, "agent_remote_image_fetch_failed");

        // 4. System proxy discovery failure fails closed instead of falling back to direct.
        let sys_err = resolve_remote_image_network_policy(
            || async { Ok::<_, String>((disabled_proxy, None)) },
            |_, _| async {
                Err(maka_network::Error::ProxyDiscovery(
                    io::Error::other("pac broken").into(),
                ))
            },
        )
        .await
        .err()
        .expect("system discovery failure must abort");
        assert_eq!(sys_err, "agent_remote_image_fetch_failed");
    }

    #[test]
    fn remote_image_proxy_validation_rejects_local_dns_socks_and_allows_remote_dns_proxies() {
        for allowed in [
            "http://127.0.0.1:7890/",
            "https://127.0.0.1:7890/",
            "socks5h://127.0.0.1:7890/",
            "socks5h://[::1]:1080/",
        ] {
            let url = Url::parse(allowed).unwrap();
            assert!(
                validate_remote_image_proxy(&url).is_ok(),
                "expected allowed proxy: {allowed}"
            );
        }
        for rejected in ["socks4://127.0.0.1:1080/", "socks5://127.0.0.1:1080/"] {
            let url = Url::parse(rejected).unwrap();
            assert_eq!(
                validate_remote_image_proxy(&url),
                Err(HOST_DENIED_CODE.into()),
                "expected rejected local-DNS proxy: {rejected}"
            );
        }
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
                allow_tun_fake_ip: false,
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

    #[tokio::test]
    async fn fetch_resolves_route_once_per_hop_handles_cross_proxy_and_direct_redirects_and_rejects_local_dns_socks()
     {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        tokio::time::timeout(Duration::from_secs(10), async {
            // Proxy A redirects to Proxy B, and also redirects to a direct loopback server.
            let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind proxy B");
            let addr_b = listener_b.local_addr().unwrap();
            let hits_b = Arc::new(AtomicUsize::new(0));
            let hits_b_task = hits_b.clone();
            let task_b = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener_b.accept().await else {
                        break;
                    };
                    let hits_b_task = hits_b_task.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = stream.read(&mut buf).await else {
                            return;
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        if first_line.contains("/from-b.png") {
                            hits_b_task.fetch_add(1, Ordering::SeqCst);
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                VALID_PNG.len()
                            );
                            let _ = stream.write_all(head.as_bytes()).await;
                            let _ = stream.write_all(VALID_PNG).await;
                        } else {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                        let _ = stream.shutdown().await;
                    });
                }
            });

            let direct_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind direct listener");
            let direct_addr = direct_listener.local_addr().unwrap();
            let direct_task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = direct_listener.accept().await else {
                        break;
                    };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(_) = stream.read(&mut buf).await else {
                            return;
                        };
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            VALID_PNG.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(VALID_PNG).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });

            let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind proxy A");
            let addr_a = listener_a.local_addr().unwrap();
            let task_a = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener_a.accept().await else {
                        break;
                    };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = stream.read(&mut buf).await else {
                            return;
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        if first_line.contains("/hop-to-b.png") {
                            let resp = "HTTP/1.1 302 Found\r\nLocation: http://cdn-b.example.test/from-b.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else if first_line.contains("/hop-to-direct.png") {
                            let resp = format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://{direct_addr}/direct.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else if first_line.contains("/single-eval.png") {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                VALID_PNG.len()
                            );
                            let _ = stream.write_all(head.as_bytes()).await;
                            let _ = stream.write_all(VALID_PNG).await;
                        }
                        let _ = stream.shutdown().await;
                    });
                }
            });

            let proxy_a = Url::parse(&format!("http://{addr_a}/")).unwrap();
            let proxy_b = Url::parse(&format!("http://{addr_b}/")).unwrap();
            let cancel = CancellationToken::new();
            let stop = CancellationToken::new();

            // 1. Dynamic resolver flips to None on a second call, proving the hop resolves ONCE
            //    and pins proxy A without re-evaluating into an unguarded direct connection.
            let eval_count = Arc::new(AtomicUsize::new(0));
            let eval_count_ref = eval_count.clone();
            let policy_no_loopback = FetchPolicy {
                allow_tun_fake_ip: false,
                allow_http_for_test: true,
                allow_loopback_for_test: false,
                allow_any_port_for_test: true,
                max_bytes_for_test: Some(1024),
            };
            let single = fetch_verified_remote_image_with_route_resolver(
                "http://cdn-a.example.test/single-eval.png",
                policy_no_loopback,
                |_| {
                    let count = eval_count_ref.fetch_add(1, Ordering::SeqCst);
                    let decision = if count == 0 { Some(proxy_a.clone()) } else { None };
                    async move { Ok(decision) }
                },
                &cancel,
                &stop,
            )
            .await
            .expect("single-evaluation pinned proxy must succeed");
            assert_eq!(eval_count.load(Ordering::SeqCst), 1);
            assert_eq!(single.bytes, VALID_PNG);

            // 2. Cross-proxy redirect: hop 0 uses proxy A, hop 1 switches to proxy B.
            let cross = fetch_verified_remote_image_with_route_resolver(
                "http://cdn-a.example.test/hop-to-b.png",
                policy_no_loopback,
                |url| {
                    let host = url.host_str().unwrap_or_default().to_owned();
                    let decision = if host == "cdn-b.example.test" {
                        Some(proxy_b.clone())
                    } else {
                        Some(proxy_a.clone())
                    };
                    async move { Ok(decision) }
                },
                &cancel,
                &stop,
            )
            .await
            .expect("cross-proxy redirect must switch to proxy B");
            assert_eq!(hits_b.load(Ordering::SeqCst), 1);
            assert_eq!(cross.bytes, VALID_PNG);

            // 3. Proxy-to-direct redirect: hop 0 uses proxy A, hop 1 resolves to direct client.
            let policy_with_loopback = FetchPolicy {
                allow_loopback_for_test: true,
                ..policy_no_loopback
            };
            let proxy_to_direct = fetch_verified_remote_image_with_route_resolver(
                "http://cdn-a.example.test/hop-to-direct.png",
                policy_with_loopback,
                |url| {
                    let host = url.host_str().unwrap_or_default().to_owned();
                    let decision = if host == "cdn-a.example.test" {
                        Some(proxy_a.clone())
                    } else {
                        None
                    };
                    async move { Ok(decision) }
                },
                &cancel,
                &stop,
            )
            .await
            .expect("proxy-to-direct redirect must switch to direct client");
            assert_eq!(proxy_to_direct.bytes, VALID_PNG);

            // 4. Local-DNS socks5:// proxy is rejected before connecting.
            let socks5_local = Url::parse("socks5://127.0.0.1:1080/").unwrap();
            let rejected = fetch_verified_remote_image_with_route_resolver(
                "http://cdn-a.example.test/single-eval.png",
                policy_no_loopback,
                |_| {
                    let proxy = socks5_local.clone();
                    async move { Ok(Some(proxy)) }
                },
                &cancel,
                &stop,
            )
            .await
            .err()
            .expect("local-DNS socks5 must be rejected");
            assert_eq!(rejected, HOST_DENIED_CODE);

            task_a.abort();
            task_b.abort();
            direct_task.abort();
        })
        .await
        .expect("dynamic route remote_image test timed out");
    }
}
