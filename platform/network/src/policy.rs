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

use crate::Error;
use maka_agent_facts::configuration::policy::NetworkProxy;
use maka_agent_facts::configuration::policy::ProxyProtocol;
use reqwest::{ClientBuilder, Proxy, Url};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

mod environment;
mod system;
use environment::Environment;
use system::System;

/// Secret-bearing immutable routing snapshot. No Debug or serialization:
/// configuration/vault own persistence, not transport or conversation logs.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Policy(Option<Arc<Route>>);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Route {
    Manual(ProxyRoute),
    Environment(Environment),
    System(System),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ProxyRoute {
    url: Url,
    bypass: Vec<String>,
}

impl Policy {
    pub(crate) fn proxy_for(&self, scheme: &str, host: &str, port: u16) -> Option<Url> {
        match self.0.as_deref()? {
            Route::Manual(route) => (!bypasses(host, &route.bypass)).then(|| route.url.clone()),
            Route::Environment(route) => route.proxy_for(scheme, host).cloned(),
            Route::System(route) => route.proxy_for(scheme, host, port),
        }
    }

    /// Resolve the proxy route once for a specific URL. System proxy lookups run
    /// on Tokio's blocking pool so callers can apply deadlines or cancellation.
    pub async fn resolve_proxy(&self, url: &Url) -> Result<Option<Url>, Error> {
        let scheme = url.scheme();
        let host = url.host_str().unwrap_or_default();
        let port = url.port_or_known_default().unwrap_or_default();
        match self.0.as_deref() {
            None => Ok(None),
            Some(Route::Manual(route)) => {
                Ok((!bypasses(host, &route.bypass)).then(|| route.url.clone()))
            }
            Some(Route::Environment(route)) => Ok(route.proxy_for(scheme, host).cloned()),
            Some(Route::System(system)) => {
                let system = system.clone();
                let scheme = scheme.to_owned();
                let host = host.to_owned();
                tokio::task::spawn_blocking(move || system.proxy_for(&scheme, &host, port))
                    .await
                    .map_err(system::discovery_task_error)
            }
        }
    }

    /// Build a client pinned to a single already-resolved proxy URL without
    /// re-evaluating dynamic system/PAC rules or falling back to direct.
    pub fn client_builder_for_proxy(proxy: &Url) -> ClientBuilder {
        let pinned = proxy.clone();
        Self::default()
            .client_builder()
            .proxy(Proxy::custom(move |_| Some(pinned.clone())))
    }

    /// Check the finite header fields owned by our configured HTTP stack.
    /// This is conservative physical representation admission, without changing
    /// caller values, default precedence or proxy authentication behavior.
    pub fn check_request_headers(
        &self,
        url: &Url,
        headers: &reqwest::header::HeaderMap,
        has_body: bool,
        follows_redirects: bool,
    ) -> Result<(), Error> {
        use reqwest::header::{
            ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_LENGTH, HOST, HeaderValue,
            PROXY_AUTHORIZATION, REFERER, TRANSFER_ENCODING,
        };
        let mut fields = vec![ACCEPT, ACCEPT_ENCODING, HOST];
        if has_body {
            fields.extend([TRANSFER_ENCODING, CONTENT_LENGTH]);
        }
        if follows_redirects {
            fields.push(REFERER);
        }
        if !url.username().is_empty() || url.password().is_some() {
            fields.push(AUTHORIZATION);
        }
        if url.scheme() == "http"
            && self
                .proxy_for(
                    url.scheme(),
                    url.host_str().unwrap_or_default(),
                    url.port_or_known_default().unwrap_or_default(),
                )
                .is_some_and(|proxy| {
                    matches!(proxy.scheme(), "http" | "https")
                        && (!proxy.username().is_empty() || proxy.password().is_some())
                })
        {
            fields.push(PROXY_AUTHORIZATION);
        }
        let mut complete = headers.clone();
        for field in fields {
            if !complete.contains_key(&field) {
                complete
                    .try_insert(field, HeaderValue::from_static(""))
                    .map_err(|_| Error::InvalidHeaders)?;
            }
        }
        // Pinned HeaderMap::entry reserves before lookup, including occupied
        // entries used by reqwest defaults, decompression and HTTP/1 Host.
        complete.try_reserve(1).map_err(|_| Error::InvalidHeaders)?;
        Ok(())
    }

    /// Host routing: an enabled manual proxy wins, then proxy environment
    /// variables, then the operating system's proxy configuration. Credentials
    /// stay in this immutable, non-serializable value.
    ///
    /// Only Linux GNOME system settings can be up to one second old at capture.
    pub async fn from_host_settings(
        settings: &NetworkProxy,
        password: Option<&str>,
    ) -> Result<Self, Error> {
        if settings.enabled {
            return Self::from_settings(settings, password);
        }
        Self::from_environment_and_system().await
    }

    pub async fn from_environment_and_system() -> Result<Self, Error> {
        let environment = Environment::capture(|name| std::env::var(name))?;
        let system = if environment.is_empty() {
            System::capture().await?
        } else {
            None
        };
        Ok(Self::captured(environment, system))
    }

    fn captured(environment: Environment, system: Option<System>) -> Self {
        let route = match system {
            Some(system) => Route::System(system),
            None => Route::Environment(environment),
        };
        Self(Some(Arc::new(route)))
    }

    pub fn from_settings(settings: &NetworkProxy, password: Option<&str>) -> Result<Self, Error> {
        if !settings.enabled {
            return Ok(Self::default());
        }
        let scheme = match settings.protocol {
            ProxyProtocol::Http => "http",
            ProxyProtocol::Https => "https",
            // Both HTTP and WS let the proxy resolve the destination hostname.
            ProxyProtocol::Socks5 => "socks5h",
        };
        let mut url = parse_proxy_url(scheme, &settings.host, settings.port)?;
        if settings.auth_enabled {
            let password = password.ok_or(Error::MissingCredentials)?;
            if settings.username.is_empty() {
                return Err(Error::MissingCredentials);
            }
            url.set_username(&settings.username)
                .map_err(|_| Error::InvalidProxy)?;
            url.set_password(Some(password))
                .map_err(|_| Error::InvalidProxy)?;
        }
        Ok(Self(Some(Arc::new(Route::Manual(ProxyRoute {
            url,
            bypass: settings
                .bypass_list
                .iter()
                .chain(&settings.auto_bypass_domains)
                .cloned()
                .collect(),
        })))))
    }

    /// The same redirect authority used by the reqwest policy. Streaming
    /// transports reopen a source themselves only after this check and drain.
    pub fn follow_redirect(
        &self,
        original: &Url,
        next: &Url,
        previous_count: usize,
    ) -> Result<bool, Error> {
        redirect_allowed(original, next, previous_count)
    }

    /// Captured routing, independent of subsequent environment changes. Redirects
    /// retain authority only within the same origin and therefore the same route.
    pub fn client_builder(&self) -> ClientBuilder {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(15))
            // Keepalives run during uploads too (see ConnectionTasks::client_builder);
            // 45s/30s avoids killing congested large-body uploads via TCP HoL blocking
            // while still detecting silent half-open stalls well before 300s idle timeouts.
            .http2_keep_alive_interval(Duration::from_secs(45))
            .http2_keep_alive_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::custom(
                |attempt| match redirect_allowed(
                    attempt.previous().first().unwrap_or(attempt.url()),
                    attempt.url(),
                    attempt.previous().len(),
                ) {
                    Ok(true) => attempt.follow(),
                    Ok(false) => attempt.stop(),
                    Err(error) => attempt.error(error),
                },
            ));
        if self.0.is_some() {
            let policy = self.clone();
            builder = builder.proxy(Proxy::custom(move |url| {
                policy.proxy_for(
                    url.scheme(),
                    url.host_str().unwrap_or_default(),
                    url.port_or_known_default().unwrap_or_default(),
                )
            }));
        }
        builder
    }
}

fn redirect_allowed(original: &Url, next: &Url, previous_count: usize) -> Result<bool, Error> {
    if previous_count >= 20 {
        Err(Error::RedirectLimit)
    } else {
        Ok(original.origin() == next.origin())
    }
}

pub fn is_bare_host(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    let ip = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    if ip.parse::<IpAddr>().is_ok() {
        return true;
    }
    if value.len() > 253 {
        return false;
    }
    let trimmed = value.trim_end_matches('.');
    !trimmed.is_empty()
        && trimmed.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn parse_proxy_url(scheme: &str, raw_host: &str, port: u16) -> Result<Url, Error> {
    if port == 0 {
        return Err(Error::InvalidProxy);
    }
    let host = raw_host.trim();
    let host = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let url = Url::parse(&format!("{scheme}://{host}:{port}/")).map_err(|_| Error::InvalidProxy)?;
    if url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::InvalidProxy);
    }
    Ok(url)
}

pub fn validated_proxy_host(raw: &str) -> Option<&str> {
    let host = raw.trim();
    (is_bare_host(host) && parse_proxy_url("http", host, 80).is_ok()).then_some(host)
}

fn parse_ipv4_cidr(pattern: &str) -> Option<(Ipv4Addr, u32)> {
    let (base, prefix) = pattern.split_once('/')?;
    if prefix.is_empty() || !prefix.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let base = base.parse::<Ipv4Addr>().ok()?;
    let prefix = prefix.parse::<u32>().ok()?;
    (prefix <= 32).then_some((base, prefix))
}

pub fn is_valid_bypass_pattern(raw: &str) -> bool {
    let s = raw.trim();
    s == "*"
        || is_bare_host(s)
        || s.strip_prefix("*.").is_some_and(is_bare_host)
        || s.strip_suffix(".*").is_some_and(is_bare_host)
        || parse_ipv4_cidr(s).is_some()
}

fn bypasses(host: &str, patterns: &[String]) -> bool {
    let host = host.trim_matches(['[', ']']).to_lowercase();
    patterns.iter().any(|raw| {
        let pattern = raw.trim().to_lowercase();
        if pattern.is_empty() {
            return false;
        }
        if pattern == "*" || pattern.trim_matches(['[', ']']) == host {
            return true;
        }
        if let Some(suffix) = pattern.strip_prefix("*.") {
            return host.ends_with(&format!(".{suffix}"));
        }
        if let Some(prefix) = pattern.strip_suffix(".*") {
            return host.starts_with(&format!("{prefix}."));
        }
        let Some((base, prefix)) = parse_ipv4_cidr(&pattern) else {
            return false;
        };
        let Ok(host) = host.parse::<Ipv4Addr>() else {
            return false;
        };
        let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
        u32::from(host) & mask == u32::from(base) & mask
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_request_fields_are_checked_without_changing_header_precedence() {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let policy = Policy::default();
        let url = Url::parse("https://example.com/").unwrap();
        let headers = HeaderMap::from_iter([(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/custom"),
        )]);
        let original = headers.clone();
        policy
            .check_request_headers(&url, &headers, true, true)
            .unwrap();
        assert_eq!(headers, original);
        assert_eq!(headers[reqwest::header::ACCEPT], "application/custom");
        let mut full = HeaderMap::new();
        for field in [
            "accept",
            "accept-encoding",
            "host",
            "transfer-encoding",
            "content-length",
            "referer",
            "authorization",
        ] {
            full.try_insert(field, HeaderValue::from_static("kept"))
                .unwrap();
        }
        for index in 0..32_768 {
            if full
                .try_insert(
                    HeaderName::from_bytes(format!("x-field-{index}").as_bytes()).unwrap(),
                    HeaderValue::from_static("kept"),
                )
                .is_err()
            {
                break;
            }
        }
        assert!(matches!(
            policy.check_request_headers(&url, &full, true, true),
            Err(Error::InvalidHeaders)
        ));
    }

    #[test]
    fn bypass_patterns_do_not_expand_destination_authority() {
        let cases = [
            ("a.example.com", "*.example.com", true),
            ("example.com", "*.example.com", false),
            ("a.example.com", "example.com", false),
            ("example.com.evil", "*.example.com", false),
            ("10.2.3.4", "10.*", true),
            ("100.2.3.4", "10.*", false),
            ("192.168.1.42", "192.168.1.0/24", true),
            ("192.168.2.42", "192.168.1.0/24", false),
            ("192.168.2.42", "192.168.1.0/33", false),
            ("127.0.0.1", "0.0.0.0/0", true),
            ("[::1]", "::1", true),
            ("EXAMPLE.com", " example.COM ", true),
        ];
        for (host, pattern, expected) in cases {
            assert_eq!(
                bypasses(host, &[pattern.into()]),
                expected,
                "{host} {pattern}"
            );
        }
    }

    #[test]
    fn host_and_bypass_validators_match_runtime_policy() {
        for valid in ["proxy.local", "localhost", "192.168.1.9", "::1", "[::1]"] {
            assert!(is_bare_host(valid), "{valid}");
            assert_eq!(validated_proxy_host(&format!(" {valid} ")), Some(valid));
        }
        for invalid in [
            "",
            ".",
            "..",
            "-bad",
            "bad-",
            "api_key_secret",
            "proxy.local:8080",
            "user:pw@proxy.local",
            "http://alice:superpass@proxy.local:8080",
            "socks5://alice:p%40ss@[::1]:1080",
            "999.999.999.999",
        ] {
            assert_eq!(validated_proxy_host(invalid), None, "{invalid}");
        }
        assert!(!is_bare_host("api_key_secret"));

        for valid in [
            "*",
            "localhost",
            "*.example.org",
            "10.*",
            "10.0.0.0/8",
            "0.0.0.0/0",
            "::1",
        ] {
            assert!(is_valid_bypass_pattern(valid), "{valid}");
        }
        for invalid in [
            "",
            "api_key_secret",
            "fe80::/10",
            "::1/128",
            "192.168.1.0/33",
            "192.168.1.0/+24",
            "proxy-user:password@private",
            "https://bad/?access_token=leaky",
        ] {
            assert!(!is_valid_bypass_pattern(invalid), "{invalid}");
        }
    }

    #[tokio::test]
    async fn resolve_proxy_returns_single_decision_for_manual_bypass_and_direct() {
        let direct = Policy::default();
        let target = Url::parse("https://images.example.com/a.png").unwrap();
        assert_eq!(direct.resolve_proxy(&target).await.unwrap(), None);

        let settings = NetworkProxy {
            enabled: true,
            protocol: ProxyProtocol::Http,
            host: "127.0.0.1".into(),
            port: 7890,
            auth_enabled: false,
            username: String::new(),
            bypass_list: vec!["*.internal.example".into()],
            auto_bypass_domains: Vec::new(),
        };
        let manual = Policy::from_settings(&settings, None).unwrap();
        assert_eq!(
            manual
                .resolve_proxy(&target)
                .await
                .unwrap()
                .map(|url| url.to_string()),
            Some("http://127.0.0.1:7890/".into())
        );
        let bypassed = Url::parse("https://cdn.internal.example/a.png").unwrap();
        assert_eq!(manual.resolve_proxy(&bypassed).await.unwrap(), None);

        let pinned = Url::parse("http://127.0.0.1:7890/").unwrap();
        let _client = Policy::client_builder_for_proxy(&pinned)
            .build()
            .expect("pinned proxy client should build");
    }
}
