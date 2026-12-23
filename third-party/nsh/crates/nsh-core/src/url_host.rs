//! Internal URL parsing for `nsh-core`.
//!
//! By default every target parses with the `url` crate. With the `url-host`
//! feature (turned on by `nsh-platform-web`), parsing goes through a
//! host-supplied WHATWG parser ([`set_parser`]: the browser's `URL`) so that a
//! blank web app's main module leaves `url`, `idna` and ICU's normalization
//! tables out.

/// Parses `input` (resolved against `base` when `Some`) according to the
/// WHATWG URL standard, returning its serialized `href`, or an error message
/// when invalid.
pub type ParseUrl = fn(&str, Option<&str>) -> Result<String, String>;

#[cfg(feature = "url-host")]
crate::pooled_thread_local! {
    /// The host URL parser set by [`set_parser`].
    static PARSER: std::cell::Cell<Option<ParseUrl>> = const { std::cell::Cell::new(None) };
}

/// Sets the host URL parser used when the `url-host` feature is enabled: the
/// web runtime installs the browser's `URL` here at start.
#[cfg(feature = "url-host")]
pub fn set_parser(parse: ParseUrl) {
    PARSER.with(|slot| slot.set(Some(parse)));
}

/// No-op when `url-host` is off: the crate parses with `url::Url` directly.
#[cfg(not(feature = "url-host"))]
pub fn set_parser(_parse: ParseUrl) {}

/// Host classification for [`parse_host`].
pub(crate) enum ParsedHost {
    Domain(String),
    Ip,
}

#[cfg(not(feature = "url-host"))]
mod imp {
    use super::ParsedHost;

    pub(crate) type ParseError = url::ParseError;

    #[derive(Debug, Clone)]
    pub(crate) struct ParsedUrl(url::Url);

    impl ParsedUrl {
        pub(crate) fn parse(input: &str) -> Result<Self, ParseError> {
            url::Url::parse(input).map(Self)
        }

        pub(crate) fn join(&self, input: &str) -> Result<Self, ParseError> {
            self.0.join(input).map(Self)
        }

        pub(crate) fn as_str(&self) -> &str {
            self.0.as_str()
        }

        pub(crate) fn scheme(&self) -> &str {
            self.0.scheme()
        }

        pub(crate) fn has_host(&self) -> bool {
            self.0.has_host()
        }

        pub(crate) fn host_str(&self) -> Option<&str> {
            self.0.host_str()
        }

        pub(crate) fn username(&self) -> &str {
            self.0.username()
        }

        pub(crate) fn password(&self) -> Option<&str> {
            self.0.password()
        }

        pub(crate) fn port(&self) -> Option<u16> {
            self.0.port()
        }

        pub(crate) fn port_or_known_default(&self) -> Option<u16> {
            self.0.port_or_known_default()
        }

        pub(crate) fn path(&self) -> &str {
            self.0.path()
        }

        pub(crate) fn fragment(&self) -> Option<&str> {
            self.0.fragment()
        }

        pub(crate) fn after_scheme(&self) -> usize {
            self.0[..url::Position::AfterScheme].len()
        }

        pub(crate) fn before_username(&self) -> usize {
            self.0[..url::Position::BeforeUsername].len()
        }

        pub(crate) fn before_host(&self) -> usize {
            self.0[..url::Position::BeforeHost].len()
        }

        pub(crate) fn after_port(&self) -> usize {
            self.0[..url::Position::AfterPort].len()
        }

        pub(crate) fn same_origin(&self, other: &Self) -> bool {
            let origin = self.0.origin();
            origin.is_tuple() && origin == other.0.origin()
        }
    }

    impl std::fmt::Display for ParsedUrl {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.0.fmt(f)
        }
    }

    impl From<ParsedUrl> for String {
        fn from(url: ParsedUrl) -> Self {
            url.0.into()
        }
    }

    pub(crate) fn parse_host(name: &str) -> Result<ParsedHost, ()> {
        match url::Host::parse(name) {
            Ok(url::Host::Domain(domain)) => Ok(ParsedHost::Domain(domain)),
            Ok(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => Ok(ParsedHost::Ip),
            Err(_) => Err(()),
        }
    }
}

#[cfg(feature = "url-host")]
mod imp {
    use super::{PARSER, ParsedHost};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct ParseError(String);

    impl std::fmt::Display for ParseError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    fn parse_raw(input: &str, base: Option<&str>) -> Result<String, ParseError> {
        if let Some(parse) = PARSER.with(std::cell::Cell::get) {
            return parse(input, base).map_err(ParseError);
        }
        // Host unit tests built with `--features url-host` have no browser:
        // fall back to `url::Url` for serialization so every existing test
        // exercises `ParsedUrl::from_href`.
        #[cfg(test)]
        {
            let parsed = match base {
                Some(base) => url::Url::parse(base)
                    .map_err(|e| ParseError(e.to_string()))?
                    .join(input)
                    .map_err(|e| ParseError(e.to_string()))?,
                None => url::Url::parse(input).map_err(|e| ParseError(e.to_string()))?,
            };
            Ok(parsed.into())
        }
        #[cfg(not(test))]
        {
            crate::pooled_thread_local! {
                static WARNED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            }
            if !WARNED.with(|w| w.replace(true)) {
                log::error!("url_host: host URL parser was not installed before URL parsing");
            }
            debug_assert!(
                false,
                "url_host: host URL parser was not installed before URL parsing"
            );
            Err(ParseError("invalid URL".into()))
        }
    }

    /// A canonical WHATWG-serialized URL with precomputed byte offsets for its
    /// components.
    #[derive(Debug, Clone)]
    pub(crate) struct ParsedUrl {
        href: String,
        scheme_end: usize,
        has_host: bool,
        before_username: usize,
        before_host: usize,
        host_end: usize,
        after_port: usize,
        path_end: usize,
        port: Option<u16>,
    }

    impl ParsedUrl {
        pub(crate) fn parse(input: &str) -> Result<Self, ParseError> {
            let href = parse_raw(input, None)?;
            Self::from_href(href).ok_or_else(|| ParseError("invalid URL".into()))
        }

        pub(crate) fn join(&self, input: &str) -> Result<Self, ParseError> {
            let href = parse_raw(input, Some(&self.href))?;
            Self::from_href(href).ok_or_else(|| ParseError("invalid URL".into()))
        }

        /// Slices a canonical WHATWG URL string (`new URL(...).href`) into its
        /// components.
        fn from_href(href: String) -> Option<Self> {
            let scheme_end = href.find(':')?;
            if scheme_end == 0 {
                return None;
            }
            let after_colon = scheme_end + 1;
            let (has_host, before_username, before_host, host_end, after_port, port) =
                if href[after_colon..].starts_with("//") {
                    let before_username = after_colon + 2;
                    let after_port = href[before_username..]
                        .find(['/', '?', '#'])
                        .map_or(href.len(), |i| before_username + i);
                    let authority = &href[before_username..after_port];
                    let before_host = authority
                        .rfind('@')
                        .map_or(before_username, |at| before_username + at + 1);
                    let host_port = &href[before_host..after_port];
                    let (host_end, port) = if host_port.starts_with('[') {
                        let close = host_port.find(']')?;
                        let host_end = before_host + close + 1;
                        let port = host_port
                            .get(close + 1..)
                            .and_then(|s| s.strip_prefix(':'))
                            .and_then(|p| p.parse::<u16>().ok());
                        (host_end, port)
                    } else if let Some(colon) = host_port.rfind(':') {
                        let host_end = before_host + colon;
                        let port = host_port[colon + 1..].parse::<u16>().ok();
                        (host_end, port)
                    } else {
                        (after_port, None)
                    };
                    // Any empty host (`file:///path`, `foo:///path`, `foo://`)
                    // maps to `HostInternal::None` in `url::Url` and reports
                    // `has_host() == false` and `host_str() == None`.
                    let has_host = host_end > before_host;
                    (
                        has_host,
                        before_username,
                        before_host,
                        host_end,
                        after_port,
                        port,
                    )
                } else {
                    (
                        false,
                        after_colon,
                        after_colon,
                        after_colon,
                        after_colon,
                        None,
                    )
                };
            let path_end = href[after_port..]
                .find(['?', '#'])
                .map_or(href.len(), |i| after_port + i);
            Some(Self {
                href,
                scheme_end,
                has_host,
                before_username,
                before_host,
                host_end,
                after_port,
                path_end,
                port,
            })
        }

        pub(crate) fn as_str(&self) -> &str {
            &self.href
        }

        pub(crate) fn scheme(&self) -> &str {
            &self.href[..self.scheme_end]
        }

        pub(crate) fn has_host(&self) -> bool {
            self.has_host
        }

        pub(crate) fn host_str(&self) -> Option<&str> {
            self.has_host
                .then(|| &self.href[self.before_host..self.host_end])
        }

        pub(crate) fn username(&self) -> &str {
            if self.before_host <= self.before_username {
                return "";
            }
            let userinfo = &self.href[self.before_username..self.before_host - 1];
            userinfo.split_once(':').map_or(userinfo, |(u, _)| u)
        }

        pub(crate) fn password(&self) -> Option<&str> {
            if self.before_host <= self.before_username {
                return None;
            }
            let userinfo = &self.href[self.before_username..self.before_host - 1];
            userinfo.split_once(':').map(|(_, p)| p)
        }

        pub(crate) fn port(&self) -> Option<u16> {
            self.port
        }

        pub(crate) fn port_or_known_default(&self) -> Option<u16> {
            self.port.or_else(|| match self.scheme() {
                "http" | "ws" => Some(80),
                "https" | "wss" => Some(443),
                "ftp" => Some(21),
                _ => None,
            })
        }

        pub(crate) fn path(&self) -> &str {
            &self.href[self.after_port..self.path_end]
        }

        pub(crate) fn fragment(&self) -> Option<&str> {
            self.href.split_once('#').map(|(_, f)| f)
        }

        pub(crate) fn after_scheme(&self) -> usize {
            self.scheme_end
        }

        pub(crate) fn before_username(&self) -> usize {
            self.before_username
        }

        pub(crate) fn before_host(&self) -> usize {
            self.before_host
        }

        pub(crate) fn after_port(&self) -> usize {
            self.after_port
        }

        fn tuple_origin(&self) -> Option<(String, String, u16)> {
            match self.scheme() {
                "http" | "https" | "ws" | "wss" | "ftp" => Some((
                    self.scheme().to_owned(),
                    self.host_str()?.to_owned(),
                    self.port_or_known_default()?,
                )),
                "blob" => {
                    let inner = Self::parse(self.path()).ok()?;
                    if !matches!(inner.scheme(), "http" | "https") {
                        return None;
                    }
                    Some((
                        inner.scheme().to_owned(),
                        inner.host_str()?.to_owned(),
                        inner.port_or_known_default()?,
                    ))
                }
                _ => None,
            }
        }

        pub(crate) fn same_origin(&self, other: &Self) -> bool {
            let Some(origin) = self.tuple_origin() else {
                return false;
            };
            other.tuple_origin().as_ref() == Some(&origin)
        }
    }

    impl std::fmt::Display for ParsedUrl {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.href)
        }
    }

    impl From<ParsedUrl> for String {
        fn from(url: ParsedUrl) -> Self {
            url.href
        }
    }

    pub(crate) fn parse_host(name: &str) -> Result<ParsedHost, ()> {
        if name.is_empty()
            || name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "/\\?#@".contains(c))
        {
            return Err(());
        }
        if name.starts_with('[') {
            if !name.ends_with(']') {
                return Err(());
            }
            let parsed = ParsedUrl::parse(&format!("http://{name}")).map_err(|_| ())?;
            return match parsed.host_str() {
                Some(h) if h.starts_with('[') && parsed.port().is_none() => Ok(ParsedHost::Ip),
                _ => Err(()),
            };
        }
        if name.contains(':') || name.contains('[') || name.contains(']') {
            return Err(());
        }
        let parsed = ParsedUrl::parse(&format!("http://{name}")).map_err(|_| ())?;
        if parsed.port().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(());
        }
        let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or(())?;
        if host.parse::<std::net::Ipv4Addr>().is_ok() {
            Ok(ParsedHost::Ip)
        } else {
            Ok(ParsedHost::Domain(host.to_owned()))
        }
    }
}

pub(crate) use imp::{ParsedUrl, parse_host};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsed_url_extracts_all_components_consistently() {
        let u = ParsedUrl::parse("https://user:pw@example.com:8443/a/b?q=1#frag").unwrap();
        assert_eq!(u.scheme(), "https");
        assert!(u.has_host());
        assert_eq!(u.host_str(), Some("example.com"));
        assert_eq!(u.username(), "user");
        assert_eq!(u.password(), Some("pw"));
        assert_eq!(u.port(), Some(8443));
        assert_eq!(u.port_or_known_default(), Some(8443));
        assert_eq!(u.path(), "/a/b");
        assert_eq!(u.fragment(), Some("frag"));
        assert_eq!(&u.as_str()[..u.after_scheme()], "https");
        assert_eq!(&u.as_str()[..u.before_username()], "https://");
        assert_eq!(&u.as_str()[..u.before_host()], "https://user:pw@");
        assert_eq!(
            &u.as_str()[..u.after_port()],
            "https://user:pw@example.com:8443"
        );

        let default_port = ParsedUrl::parse("https://example.com:443/").unwrap();
        assert_eq!(default_port.port(), None);
        assert_eq!(default_port.port_or_known_default(), Some(443));

        let ipv6 = ParsedUrl::parse("http://[2001:db8::1]:8080/status").unwrap();
        assert_eq!(ipv6.host_str(), Some("[2001:db8::1]"));
        assert_eq!(ipv6.port(), Some(8080));
        assert_eq!(
            &ipv6.as_str()[..ipv6.after_port()],
            "http://[2001:db8::1]:8080"
        );

        let empty_frag = ParsedUrl::parse("ws://example.com/#").unwrap();
        assert_eq!(empty_frag.fragment(), Some(""));
        assert_eq!(empty_frag.port_or_known_default(), Some(80));

        let pass_only = ParsedUrl::parse("https://:secret@example.com/").unwrap();
        assert_eq!(pass_only.username(), "");
        assert_eq!(pass_only.password(), Some("secret"));

        let file = ParsedUrl::parse("file:///tmp/notes.txt").unwrap();
        assert!(!file.has_host());
        assert_eq!(file.host_str(), None);
        assert_eq!(file.path(), "/tmp/notes.txt");

        let file_host = ParsedUrl::parse("file://server/share/notes.txt").unwrap();
        assert!(file_host.has_host());
        assert_eq!(file_host.host_str(), Some("server"));

        let file_localhost = ParsedUrl::parse("file://localhost/notes.txt").unwrap();
        assert!(!file_localhost.has_host());
        assert_eq!(file_localhost.host_str(), None);
        assert_eq!(file_localhost.path(), "/notes.txt");

        let empty_host_non_special = ParsedUrl::parse("foo:///path").unwrap();
        assert!(!empty_host_non_special.has_host());
        assert_eq!(empty_host_non_special.host_str(), None);
        assert_eq!(empty_host_non_special.path(), "/path");

        let empty_authority = ParsedUrl::parse("foo://").unwrap();
        assert!(!empty_authority.has_host());
        assert_eq!(empty_authority.host_str(), None);
        assert_eq!(empty_authority.path(), "");

        let user_empty_pass = ParsedUrl::parse("http://user:@example.com/").unwrap();
        assert_eq!(user_empty_pass.username(), "user");
        assert_eq!(user_empty_pass.password(), None);

        let empty_userinfo = ParsedUrl::parse("http://:@example.com/").unwrap();
        assert_eq!(empty_userinfo.username(), "");
        assert_eq!(empty_userinfo.password(), None);

        let empty_port = ParsedUrl::parse("http://example.com:/").unwrap();
        assert_eq!(empty_port.host_str(), Some("example.com"));
        assert_eq!(empty_port.port(), None);

        let joined_empty = u.join("").unwrap();
        assert_eq!(
            joined_empty.as_str(),
            "https://user:pw@example.com:8443/a/b?q=1"
        );

        let mailto = ParsedUrl::parse("mailto:ada@example.com?subject=Hi").unwrap();
        assert!(!mailto.has_host());
        assert_eq!(mailto.host_str(), None);
        assert_eq!(mailto.path(), "ada@example.com");

        assert_eq!(
            crate::open_url::hint_url("myapp:///path", 64),
            Some(("myapp:".into(), "///path".into()))
        );
    }

    #[test]
    fn parsed_url_same_origin_matches_whatwg_rules() {
        let a = ParsedUrl::parse("https://example.com/one").unwrap();
        let b = ParsedUrl::parse("https://example.com:443/two").unwrap();
        let c = ParsedUrl::parse("http://example.com/one").unwrap();
        let blob = ParsedUrl::parse("blob:https://example.com/1234").unwrap();
        let opaque_file = ParsedUrl::parse("file:///a").unwrap();
        let opaque_data = ParsedUrl::parse("data:text/plain,hi").unwrap();
        assert!(a.same_origin(&b));
        assert!(a.same_origin(&blob));
        assert!(!a.same_origin(&c));
        assert!(!opaque_file.same_origin(&opaque_file));
        assert!(!opaque_data.same_origin(&opaque_data));
    }

    #[test]
    fn parse_host_distinguishes_domains_and_ips() {
        assert!(matches!(
            parse_host("bücher.example"),
            Ok(ParsedHost::Domain(d)) if d == "xn--bcher-kva.example"
        ));
        assert!(matches!(parse_host("192.0.2.1"), Ok(ParsedHost::Ip)));
        assert!(matches!(parse_host("0x7f.1"), Ok(ParsedHost::Ip)));
        assert!(matches!(parse_host("[::1]"), Ok(ParsedHost::Ip)));
        assert!(parse_host("").is_err());
        assert!(parse_host("example.com:80").is_err());
        assert!(parse_host("[::1]:80").is_err());
        assert!(parse_host("user@example.com").is_err());
        assert!(parse_host("example.com/path").is_err());
    }

    #[cfg(feature = "url-host")]
    #[test]
    fn custom_host_parser_slot_is_called() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                PARSER.with(|slot| slot.set(None));
            }
        }
        fn fake(input: &str, base: Option<&str>) -> Result<String, String> {
            match (input, base) {
                ("https://host.test/a", None) => Ok("https://host.test/a".into()),
                ("b", Some("https://host.test/a")) => Ok("https://host.test/b".into()),
                ("ws://[::1", None) => Err("invalid IPv6 address".into()),
                _ => Err("Invalid URL".into()),
            }
        }
        let _reset = Reset;
        set_parser(fake);
        let base = ParsedUrl::parse("https://host.test/a").unwrap();
        assert_eq!(base.host_str(), Some("host.test"));
        assert_eq!(base.join("b").unwrap().as_str(), "https://host.test/b");
        assert_eq!(
            ParsedUrl::parse("ws://[::1").unwrap_err().to_string(),
            "invalid IPv6 address"
        );
        assert_eq!(
            ParsedUrl::parse("https://other.test/")
                .unwrap_err()
                .to_string(),
            "Invalid URL"
        );
    }
}
