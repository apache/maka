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
use hyper_util::client::proxy::matcher::Matcher;
use reqwest::Url;
use std::env::VarError;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Environment {
    http: Option<Url>,
    https: Option<Url>,
    no_proxy: String,
}

impl Environment {
    pub(super) fn capture(
        mut read: impl FnMut(&str) -> Result<String, VarError>,
    ) -> Result<Self, Error> {
        // HTTP_PROXY can be an untrusted request header in CGI. Ignore both
        // spellings there, including on Windows where names are case-insensitive.
        let cgi = !matches!(read("REQUEST_METHOD"), Err(VarError::NotPresent));
        let mut get = |upper, lower| match read(upper) {
            Ok(value) => Ok(value),
            Err(VarError::NotPresent) => match read(lower) {
                Ok(value) => Ok(value),
                Err(VarError::NotPresent) => Ok(String::new()),
                Err(_) => Err(Error::InvalidProxy),
            },
            Err(_) => Err(Error::InvalidProxy),
        };
        let all = get("ALL_PROXY", "all_proxy")?;
        let http = if cgi {
            String::new()
        } else {
            get("HTTP_PROXY", "http_proxy")?
        };
        let https = get("HTTPS_PROXY", "https_proxy")?;
        Ok(Self {
            http: parse(if http.trim().is_empty() { &all } else { &http })?,
            https: parse(if https.trim().is_empty() {
                &all
            } else {
                &https
            })?,
            no_proxy: get("NO_PROXY", "no_proxy")?,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none()
    }

    pub(super) fn proxy_for(&self, scheme: &str, host: &str) -> Option<&Url> {
        let proxy = match scheme {
            "http" => self.http.as_ref()?,
            "https" => self.https.as_ref()?,
            _ => return None,
        };
        let host = host.trim_matches(['[', ']']);
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let destination = format!("{scheme}://{host}/").parse().ok()?;
        // Reuse the transport's domain/IPv4/IPv6/CIDR NO_PROXY semantics for
        // both HTTP and CONNECT, without consulting ambient state again.
        Matcher::builder()
            .all(proxy.as_str())
            .no(self.no_proxy.as_str())
            .build()
            .intercept(&destination)
            .map(|_| proxy)
    }
}

pub(super) fn parse(raw: &str) -> Result<Option<Url>, Error> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.chars().any(char::is_control) {
        return Err(Error::InvalidProxy);
    }
    let mut url = Url::parse(&if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    })
    .map_err(|_| Error::InvalidProxy)?;
    if !matches!(
        url.scheme(),
        "http" | "https" | "socks4" | "socks5" | "socks5h"
    ) || url.host_str().is_none()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Error::InvalidProxy);
    }
    if matches!(url.scheme(), "socks4" | "socks5" | "socks5h") && url.port().is_none() {
        url.set_port(Some(1080)).map_err(|_| Error::InvalidProxy)?;
    }
    // Matcher intentionally ignores malformed input. Reject it here instead of
    // silently turning a configured proxy into a direct connection.
    if Matcher::builder()
        .all(url.as_str())
        .build()
        .intercept(&"https://validation.invalid/".parse().expect("static URI"))
        .is_none()
    {
        return Err(Error::InvalidProxy);
    }
    Ok(Some(url))
}
