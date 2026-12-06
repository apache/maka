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

//! WinINet proxy-list and bypass-list semantics, shared by the per-user
//! settings and by WinHTTP's PAC/WPAD results.

use reqwest::Url;
use std::net::IpAddr;

/// `host:port` applies to every scheme; `http=a;https=b;socks=c` selects by
/// destination scheme, with `socks=` (SOCKS4 in WinINet) as the fallback. The
/// `https=` proxy is still reached over plain HTTP. A scheme with no entry
/// connects directly.
pub(super) fn select(list: &str, scheme: &str) -> Option<Url> {
    let entries: Vec<_> = list
        .split([';', ' ', '\t', '\r', '\n'])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.split_once('=') {
            Some((protocol, address)) => (Some(protocol.trim().to_ascii_lowercase()), address),
            None => (None, entry),
        })
        .collect();
    let named = |wanted: &str| {
        entries
            .iter()
            .find(|(protocol, _)| protocol.as_deref() == Some(wanted))
            .map(|(_, address)| *address)
    };
    if let Some(address) = named(scheme) {
        return super::endpoint("http", address);
    }
    if let Some((_, address)) = entries.iter().find(|(protocol, _)| protocol.is_none()) {
        return (!address.eq_ignore_ascii_case("DIRECT"))
            .then(|| super::endpoint("http", address))
            .flatten();
    }
    named("socks").and_then(|address| super::endpoint("socks4", address))
}

/// `<local>` matches names without a dot. Other entries are
/// `[scheme://]host[:port]`, where the host may use `*` wildcards and is
/// compared case-insensitively; scheme and port restrict the match.
pub(super) fn bypassed(list: &str, target: &Url) -> bool {
    let host = target
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let port = target.port_or_known_default();
    list.split([';', ' ', '\t', '\r', '\n'])
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .any(|pattern| {
            if pattern.eq_ignore_ascii_case("<local>") {
                return !host.contains(['.', ':']);
            }
            let pattern = pattern.to_ascii_lowercase();
            let (scheme, rest) = match pattern.split_once("://") {
                Some((scheme, rest)) => (Some(scheme), rest),
                None => (None, pattern.as_str()),
            };
            let (pattern_host, pattern_port) = super::split_port(rest);
            let same_host = match (pattern_host.parse::<IpAddr>(), host.parse::<IpAddr>()) {
                (Ok(pattern), Ok(host)) => pattern == host,
                _ => wildcard(pattern_host.as_bytes(), host.as_bytes()),
            };
            scheme.is_none_or(|scheme| scheme == target.scheme())
                && pattern_port
                    .is_none_or(|wanted| wanted == "*" || wanted.parse::<u16>().ok() == port)
                && same_host
        })
}

/// Linear-time `*` matching, so a hostile pattern cannot stall routing.
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut resume = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            resume = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((star, matched)) = resume {
            p = star + 1;
            t = matched + 1;
            resume = Some((star, matched + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}
