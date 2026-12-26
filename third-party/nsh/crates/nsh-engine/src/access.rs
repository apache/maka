//! `fetch` within the app's capabilities: requests the app may not make
//! fail without reaching the network, and redirects are followed by the
//! engine (not by the platform's stack) so that every hop is checked again
//! and follows the same rules on every platform.
//! Hops are issued on the engine thread, like the first request.

use nsh_core::{
    access::Access,
    platform::{HttpBody, HttpHead, HttpRequest},
};

/// Redirects followed at most (as browsers).
const MAX_REDIRECTS: usize = 20;

/// A request (or a redirect's hop) the app's capabilities do not grant:
/// JS's `fetch` rejects with a `TypeError` whose `code` is
/// `ERR_ACCESS_DENIED`, `permission` `"network"` and `resource` the URL
/// (`nsh_js::Host::fetch_refused`); a Rust task's fails with the message,
/// and a module function's call rejects with the same fields
/// (`Core::fetch_refused`: `registerFont`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    /// Why, for people.
    pub(crate) message: String,
    /// The URL refused.
    pub(crate) url: String,
}

/// The refusal of `method` `url`.
pub(crate) fn refused(method: &str, url: &str) -> Refused {
    // No host to grant: naming the whole URL would mislead. Worded as
    // `nsh_core::access`'s advice for the core's refusals.
    let advice = nsh_core::access::parse_url(url).map_or_else(
        || "it names no host a grant could add: write it as an http(s) URL with a host, a backslash as `%5C` and no control characters".to_owned(),
        |u| match u.scheme.as_str() {
            "http" | "https" | "ws" | "wss" => {
                format!("add `{}` to capabilities.network in nsh.json", u.host)
            }
            // No host grant covers it.
            scheme => format!(
                "capabilities.network grants http(s) and ws(s) URLs only, not `{scheme}:` ones"
            ),
        },
    );
    Refused {
        message: format!("fetch {method} {url} is not granted: {advice}"),
        url: url.to_owned(),
    }
}

/// A request the engine follows through its redirects.
#[derive(Debug)]
pub(crate) struct Followed {
    /// The request as JS made it (the URL of the current hop).
    pub(crate) request: HttpRequest,
    /// Redirects followed so far.
    pub(crate) hops: usize,
}

/// What to do with a hop's response.
#[derive(Debug)]
pub(crate) enum Next {
    /// The response is the answer.
    Done(HttpHead),
    /// The request fails.
    Fail(String),
    /// The redirect leads where the app may not go.
    Refused(Refused),
    /// Send this request next (checked against the capabilities).
    Hop(HttpRequest),
}

/// After a hop of `followed` answered with `response`'s head: the final
/// response, or the next hop.
pub(crate) fn next(access: &Access, followed: &mut Followed, mut response: HttpHead) -> Next {
    if !is_redirect(response.status) {
        response.redirected |= followed.hops > 0;
        return Next::Done(response);
    }
    let Some(location) = header(&response.headers, "location") else {
        return Next::Done(response);
    };
    if followed.hops >= MAX_REDIRECTS {
        return Next::Fail("too many redirects".to_owned());
    }
    let request = &mut followed.request;
    let base = if response.url.is_empty() {
        request.url.clone()
    } else {
        response.url.clone()
    };
    let url = nsh_core::access::resolve_reference(&base, location);
    // Fetch: 303 (except after GET or HEAD) and 301 / 302 after a POST become
    // GET without a body.
    if (response.status == 303 && !matches!(request.method.as_str(), "GET" | "HEAD"))
        || (matches!(response.status, 301 | 302) && request.method == "POST")
    {
        request.method = "GET".to_owned();
        request.body = HttpBody::Empty;
        request.headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length")
        });
    } else if request.body == HttpBody::Stream {
        // Fetch: a streamed body cannot be sent again.
        return Next::Fail("cannot follow a redirect with a streamed request body".to_owned());
    }
    // Fetch: credentials meant for one origin do not travel to another, and
    // stay removed for the hops after it.
    if !nsh_core::access::is_same_origin(&request.url, &url) {
        request.headers.retain(|(k, _)| !is_credential(k));
    }
    if !access.allows_http(&request.method, &url) {
        if access.is_unrestricted() {
            // No grant is missing: `fetch` cannot follow the URL.
            return Next::Fail(format!("cannot follow a redirect to {url}"));
        }
        return Next::Refused(refused(&request.method, &url));
    }
    request.url = url;
    followed.hops += 1;
    Next::Hop(hop(request))
}

/// The request actually sent for a hop: the platform must not follow
/// redirects itself.
pub(crate) fn hop(request: &HttpRequest) -> HttpRequest {
    let mut hop = request.clone();
    hop.follow_redirects = false;
    hop
}

/// Whether `status` is a redirect a client follows to its `Location`.
pub(crate) fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// The first value of header `name` (ASCII case-insensitive).
pub(crate) fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Whether header `name` carries credentials: `Authorization`, which Fetch
/// removes on a redirect to another origin, and `Cookie` and
/// `Proxy-Authorization`, which browsers never let pages set.
fn is_credential(name: &str) -> bool {
    ["authorization", "cookie", "proxy-authorization"]
        .iter()
        .any(|credential| name.eq_ignore_ascii_case(credential))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_advises_a_host_only_where_a_grant_would_help() {
        let refusal = |url| refused("GET", url).message;
        assert!(refusal("https://a.example/x").contains("add `a.example` to capabilities.network"));
        let message = refusal("ftp://a.example/x");
        assert!(!message.contains("add `"), "{message}");
        assert!(message.contains("not `ftp:` ones"), "{message}");
    }

    #[test]
    fn resolves_redirect_locations() {
        assert_eq!(
            nsh_core::access::resolve_reference("https://a.com/x/y?q", "https://b.com/"),
            "https://b.com/"
        );
        assert_eq!(
            nsh_core::access::resolve_reference("https://a.com/x/y", "//c.com/z"),
            "https://c.com/z"
        );
        assert_eq!(
            nsh_core::access::resolve_reference("https://a.com:8443/x/y", "/z"),
            "https://a.com:8443/z"
        );
        assert_eq!(
            nsh_core::access::resolve_reference("https://a.com/x/y?q", "z"),
            "https://a.com/x/z"
        );
    }

    #[test]
    fn a_303_keeps_get_and_head() {
        let (access, mut followed) = credentialed("https://a.com/x");
        for method in ["HEAD", "GET"] {
            followed.request.method = method.into();
            followed.request.body = HttpBody::Empty;
            hop_headers(&access, &mut followed, 303, "/y");
            assert_eq!(followed.request.method, method);
        }
        // Any other method becomes a GET without a body.
        followed.request.method = "PUT".into();
        followed.request.body = HttpBody::Bytes(b"x".to_vec());
        hop_headers(&access, &mut followed, 303, "/z");
        assert_eq!(followed.request.method, "GET");
        assert!(followed.request.body.is_empty());
    }

    #[test]
    fn every_hop_is_checked() {
        let access = Access {
            declared: nsh_core::access::Capabilities::from_json(
                &serde_json::json!({ "network": { "hosts": ["a.com"] } }),
            )
            .unwrap(),
            granted: None,
        };
        let request = HttpRequest {
            method: "POST".into(),
            url: "https://a.com/start".into(),
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: HttpBody::Bytes(b"x".to_vec()),
            follow_redirects: true,
            cache: crate::HttpCache::Default,
        };
        let mut followed = Followed { request, hops: 0 };
        let redirect = |status, location: &str| HttpHead {
            status,
            url: String::new(),
            headers: vec![("Location".into(), location.into())],
            ..HttpHead::default()
        };
        // Within the grant: the next hop, as a GET after a 302 POST.
        let Next::Hop(hop) = next(&access, &mut followed, redirect(302, "/next")) else {
            panic!("expected a hop")
        };
        assert_eq!(
            (hop.method.as_str(), hop.url.as_str()),
            ("GET", "https://a.com/next")
        );
        assert!(!hop.follow_redirects && hop.body.is_empty() && hop.headers.is_empty());
        // Out of it: refused.
        let Next::Refused(refused) =
            next(&access, &mut followed, redirect(307, "https://evil.io/"))
        else {
            panic!("expected a refusal")
        };
        assert!(refused.message.contains("`evil.io`"));
        assert_eq!(refused.url, "https://evil.io/");
        // A streamed body is not sent again.
        followed.request.body = HttpBody::Stream;
        followed.request.method = "PUT".into();
        let r = next(&access, &mut followed, redirect(307, "/again"));
        assert!(
            matches!(&r, Next::Fail(e) if e.contains("streamed")),
            "{r:?}"
        );
    }

    #[test]
    fn an_unrestricted_app_is_not_told_to_add_a_grant() {
        let (_, mut followed) = credentialed("https://a.com/x");
        let head = HttpHead {
            status: 302,
            headers: vec![("Location".into(), "myapp://callback".into())],
            ..HttpHead::default()
        };
        let r = next(&Access::all(), &mut followed, head);
        assert!(
            matches!(&r, Next::Fail(e) if e.contains("myapp://callback")),
            "{r:?}"
        );
    }

    /// `followed` with the credential headers (in mixed case) and others,
    /// granted `a.com` and `b.com`.
    fn credentialed(url: &str) -> (Access, Followed) {
        let access = Access {
            declared: nsh_core::access::Capabilities::from_json(
                &serde_json::json!({ "network": { "hosts": ["a.com", "b.com"] } }),
            )
            .unwrap(),
            granted: None,
        };
        let request = HttpRequest {
            method: "PUT".into(),
            url: url.into(),
            headers: vec![
                ("Authorization".into(), "Bearer T".into()),
                ("cookie".into(), "id=1".into()),
                ("PROXY-AUTHORIZATION".into(), "Basic P".into()),
                ("X-Trace".into(), "7".into()),
                ("Content-Type".into(), "text/plain".into()),
            ],
            body: HttpBody::Bytes(b"x".to_vec()),
            follow_redirects: true,
            cache: crate::HttpCache::Default,
        };
        (access, Followed { request, hops: 0 })
    }

    /// The names of the next hop's headers after a `status` to `location`.
    fn hop_headers(
        access: &Access,
        followed: &mut Followed,
        status: u16,
        location: &str,
    ) -> Vec<String> {
        let head = HttpHead {
            status,
            headers: vec![("Location".into(), location.into())],
            ..HttpHead::default()
        };
        let Next::Hop(hop) = next(access, followed, head) else {
            panic!("expected a hop to {location}")
        };
        hop.headers.into_iter().map(|(k, _)| k).collect()
    }

    #[test]
    fn cross_origin_redirects_drop_credentials() {
        let (access, mut followed) = credentialed("https://a.com/x");
        let names = hop_headers(&access, &mut followed, 307, "https://b.com/y");
        assert_eq!(names, ["X-Trace", "Content-Type"]);
        // A 307 keeps the method and body.
        assert_eq!(followed.request.method, "PUT");
        assert!(!followed.request.body.is_empty());
        // Back on the first origin, they stay removed.
        let names = hop_headers(&access, &mut followed, 308, "https://a.com/z");
        assert_eq!(names, ["X-Trace", "Content-Type"]);
    }

    #[test]
    fn same_origin_redirects_keep_credentials() {
        let (access, mut followed) = credentialed("https://a.com/x");
        let all = [
            "Authorization",
            "cookie",
            "PROXY-AUTHORIZATION",
            "X-Trace",
            "Content-Type",
        ];
        assert_eq!(hop_headers(&access, &mut followed, 307, "/y"), all);
        // The scheme's default port written out is the same origin.
        assert_eq!(
            hop_headers(&access, &mut followed, 308, "https://A.com:443/z"),
            all
        );
    }

    #[test]
    fn port_and_scheme_changes_are_other_origins() {
        for location in ["https://a.com:8443/y", "http://a.com/y"] {
            let (access, mut followed) = credentialed("https://a.com/x");
            let names = hop_headers(&access, &mut followed, 307, location);
            assert_eq!(names, ["X-Trace", "Content-Type"], "{location}");
        }
    }
}
