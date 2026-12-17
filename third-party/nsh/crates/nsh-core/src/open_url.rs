//! Opening a URL outside the app (`openUrl` of `nsh/device`,
//! [`crate::element::open_url`]): a web page in the browser, a `mailto:` link in
//! the mail app, a `tel:` link in the phone app, any scheme another app
//! registered.
//!
//! The flow, every part of it in Rust: the call checks the URL
//! ([`check_url`]) and the app's `openUrl` capability; the core keeps the
//! request and hands it to the engine ([`crate::Core::take_url_opens`]),
//! which asks the embedding app first (its `HostChannel`'s URL handler: a
//! host routes links through its own router); a URL the embedding app does
//! not take goes to the platform as [`crate::Command::OpenUrl`] on the root
//! (`UIApplication.open`, `Intent.ACTION_VIEW`, `NSWorkspace`,
//! `ShellExecuteW`, `GtkUriLauncher`, GPUI's `open_url`, `window.open`),
//! which reports whether it opened as [`crate::EventKind::OpenUrl`].
//!
//! Before a link opens, the desktops show where it goes: [`hint_url`] is
//! the line `nsh-base`'s link hints show (the scheme and host never cut,
//! the host in its ASCII form; a web path or an anchor as written, escaped;
//! a file path with its percent-escapes decoded), so a link's text cannot
//! hide its destination. It lives here, `doc(hidden)`,
//! because the core already depends on the `url` crate and `nsh-base`
//! depends on the core only.

use crate::url_host::ParsedUrl;

/// Public origin for a local link preview. Never display userinfo, opaque
/// scheme data, paths, query strings or fragments.
#[doc(hidden)]
pub fn preview_origin(href: &str) -> Option<String> {
    let url = ParsedUrl::parse(href).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return None;
    }
    Some(format!(
        "{}://{}",
        url.scheme(),
        &url.as_str()[url.before_host()..url.after_port()]
    ))
}

/// The longest URL opened, in bytes (a `mailto:` link with a body fits).
pub const MAX_URL_LEN: usize = 16 * 1024;

/// Schemes never opened: they run code or reach the app's own files and
/// data rather than another app.
const REFUSED_SCHEMES: &[&str] = &[
    "javascript",
    "vbscript",
    "data",
    "blob",
    "file",
    "about",
    "asset",
];

/// Checks a URL an app asks to open: absolute (a scheme), at most
/// [`MAX_URL_LEN`] bytes, no whitespace or control characters, and of a
/// scheme that opens another app (not `javascript:`, `data:`, `blob:`,
/// `file:`, `about:` or `asset:`, and not one letter long: that is a
/// Windows path, `C:/…`, which names a file or a program to run). The error
/// says what is wrong.
pub fn check_url(url: &str) -> Result<(), String> {
    if url.len() > MAX_URL_LEN {
        return Err(format!(
            "openUrl: a URL has at most {MAX_URL_LEN} bytes (this one has {})",
            url.len()
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("openUrl: a URL has no whitespace or control characters".into());
    }
    let parsed = ParsedUrl::parse(url).map_err(|e| format!("openUrl: not a URL: {e} ({url})"))?;
    let scheme = parsed.scheme();
    // A Windows path (`C:/Windows/notepad.exe`, `d:tool.cmd`) parses as a
    // URL of scheme `c`, which a grant of every scheme takes, and Windows
    // opens what such a "URL" names as the path it is: it runs the program
    // or the script. No scheme is one letter long.
    if scheme.len() == 1 {
        return Err(format!(
            "openUrl: not a URL: `{scheme}:` begins a file's path, and files are not opened ({url})"
        ));
    }
    if REFUSED_SCHEMES.contains(&scheme) {
        return Err(format!("openUrl: `{scheme}:` URLs are not opened"));
    }
    if matches!(scheme, "http" | "https") && parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!("openUrl: a web address has a host ({url})"));
    }
    Ok(())
}

/// Why an app may not open `url`: what its `openUrl` rejects with when
/// the `openUrl` capability does not grant the URL's scheme
/// ([`JsError::access_denied`](crate::element::JsError::access_denied),
/// permission `"openUrl"`, the URL its resource).
pub fn not_granted(url: &str) -> crate::element::JsError {
    let scheme = url.split_once(':').map_or(url, |(scheme, _)| scheme);
    crate::element::JsError::access_denied(
        format!(
            "openUrl: `{scheme}:` URLs are not granted: add `\"openUrl\": true` (or `{scheme}` to `\"openUrl\": {{ \"schemes\": [...] }}`) to capabilities in nsh.json"
        ),
        "openUrl",
        url,
    )
}

/// The fewest characters of a URL's path, query and fragment a hint
/// shows, however long its host is.
const HINT_REST: usize = 12;

/// The most characters of a `user:password@` a hint shows before the
/// host: past them it is cut (its end, the `@`, kept), so a long one
/// passing for a host cannot push the real host out of sight.
const HINT_USERINFO: usize = 16;

/// How a link's hint shows where `href` goes (`nsh-base`'s `Link` and
/// `TextView` links, while the pointer rests on them), as two parts of one
/// line: the head, never cut, and the rest, whose middle may be cut.
///
/// An absolute URL shows as it is parsed, so what it hides shows: an
/// international host in its ASCII form (punycode, so a letter of another
/// script passing for a Latin one shows as what it is), the host after a
/// `user@`, percent-escapes instead of characters that turn text around.
/// Its head is the scheme, the host and the port (`https://example.com:8443`;
/// `mailto:` for a URL without a host); a `user:password@` before the host
/// keeps at most 16 characters (`HINT_USERINFO`). A scheme-relative `href`
/// (`//cdn.example.com/a`) shows the same with no scheme. Any other `href`
/// (a path of the app's, `docs/intro`, `?q=1`, an `#anchor`) shows as it is
/// written, with an empty head, but for the path of one that names a file
/// (a path of the app's, which its host resolves to a file; a Windows path,
/// `C:/docs`; or a `file:` URL): its percent-escapes are decoded before any
/// cut, so its names read and the file's name at its end stays legible
/// (`My%20Docs/%E8%8D%89%E7%A8%BF` as `My Docs/草稿`; an escape of `/`, `\`,
/// `?`, `#` or `:` kept written, a query or fragment as written). A
/// character that is a control, white space (a file path's spaces excepted),
/// or turns or hides text (bidi controls, zero-width marks) shows as its
/// percent-escapes, as do all non-ASCII characters of an `href` that looks
/// absolute but does not parse.
///
/// The rest is cut when head and rest together pass `max_chars`
/// characters: its middle goes to an ellipsis, its start and end stay, and
/// it keeps at least 12 characters (`HINT_REST`) of its own besides the
/// ellipsis. The head is never cut, so a long host makes the line longer
/// than `max_chars`: `max_chars` is a budget for the rest, not a bound on
/// the line. `None` for an empty `href`, which goes nowhere.
#[doc(hidden)]
pub fn hint_url(href: &str, max_chars: usize) -> Option<(String, String)> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let (head, rest) = hint_parts(href);
    let rest = cut_middle(&rest, max_chars.saturating_sub(head.chars().count()));
    Some((head, rest))
}

/// `href`'s head and rest, before any cut ([`hint_url`]).
fn hint_parts(href: &str) -> (String, String) {
    if href.starts_with("//") {
        // As a page of a secure site would resolve it: the same host rules
        // (punycode, ports), with no scheme of its own to show.
        const SCHEME: &str = "https:";
        if let Ok(parsed) = ParsedUrl::parse(&format!("{SCHEME}{href}"))
            && parsed.has_host()
        {
            let (mut head, rest) = parsed_parts(&parsed, SCHEME.len());
            // The parse drops `:443` as https's default, but the page may
            // resolve `href` with http: a port written stays shown.
            if parsed.port().is_none()
                && has_written_port(href)
                && let Some(port) = parsed.port_or_known_default()
            {
                head.push_str(&format!(":{port}"));
            }
            return (head, rest);
        }
        return (String::new(), escaped(href, HintText::AsciiUrl));
    }
    match ParsedUrl::parse(href) {
        // A `file:` URL or a Windows path (`C:/…`) names a file: its path
        // shows decoded ([`file_hint`]).
        Ok(parsed) if names_a_file(&parsed) => {
            let (head, rest) = parsed_parts(&parsed, 0);
            (head, file_hint(&rest))
        }
        Ok(parsed) => parsed_parts(&parsed, 0),
        Err(_) if has_scheme(href) => (String::new(), escaped(href, HintText::AsciiUrl)),
        // A path of the app's names a file too, as its host resolves it.
        Err(_) => (String::new(), file_hint(href)),
    }
}

/// Whether `parsed` is a `file:` URL or a Windows path (`C:/…`, a scheme
/// one letter long, as [`check_url`] refuses it).
fn names_a_file(parsed: &ParsedUrl) -> bool {
    parsed.scheme() == "file" || parsed.scheme().len() == 1
}

/// A file path's hint: its percent-escapes decoded ([`decoded_path`]), what
/// that reveals of hidden characters escaped again ([`escaped`]); a
/// `?query` or `#fragment` after the path as written.
fn file_hint(path_and_more: &str) -> String {
    let end = path_and_more
        .find(['?', '#'])
        .unwrap_or(path_and_more.len());
    let (path, more) = path_and_more.split_at(end);
    let mut shown = escaped(
        decoded_path(path).as_deref().unwrap_or(path),
        HintText::FilePath,
    );
    shown.push_str(&escaped(more, HintText::Url));
    shown
}

/// `path` with its percent-escapes decoded, but for those of `/`, `\`, `?`,
/// `#` and `:`, which stay written so the path keeps the parts it has.
/// `None` when a `%` does not begin two hexadecimal digits or the decoded
/// bytes are not UTF-8: the path then shows as written.
fn decoded_path(path: &str) -> Option<String> {
    use percent_encoding::percent_decode_str;

    if !path.contains('%') {
        return None;
    }
    let mut shown = String::with_capacity(path.len());
    let mut start = 0;
    for (at, _) in path.match_indices('%') {
        let hex = path.get(at + 1..at + 3)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        if b":/\\?#".contains(&u8::from_str_radix(hex, 16).ok()?) {
            shown.push_str(&percent_decode_str(&path[start..at]).decode_utf8().ok()?);
            shown.push_str(&path[at..at + 3]);
            start = at + 3;
        }
    }
    shown.push_str(&percent_decode_str(&path[start..]).decode_utf8().ok()?);
    Some(shown)
}

/// Whether the authority of the scheme-relative `href` writes a port
/// (`//host:443/`), read as a special URL is parsed: tabs and newlines
/// ignored, any `/` or `\` before the authority skipped, the authority
/// ending at `/`, `\`, `?` or `#`, the host after its last `@`, an IPv6
/// host in brackets.
fn has_written_port(href: &str) -> bool {
    let href: String = href
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let after = href.trim_start_matches(['/', '\\']);
    let authority = after.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let port = if host_port.starts_with('[') {
        host_port.split_once(']').map_or("", |(_, port)| port)
    } else {
        host_port
    };
    port.split_once(':')
        .is_some_and(|(_, port)| port.bytes().any(|b| b.is_ascii_digit()))
}

/// A parsed URL's head and rest, its first `skip` bytes left out (a
/// scheme added to parse a scheme-relative URL).
fn parsed_parts(parsed: &ParsedUrl, skip: usize) -> (String, String) {
    let shown = parsed.as_str();
    if !parsed.has_host() {
        // The scheme and its colon (`mailto:`).
        let end = (parsed.after_scheme() + 1).min(shown.len());
        return (shown[skip.min(end)..end].into(), shown[end..].into());
    }
    let user = parsed.before_username();
    let host = parsed.before_host();
    let end = parsed.after_port();
    let mut head = String::with_capacity(end - skip.min(user));
    head.push_str(&shown[skip.min(user)..user]);
    // `user:password@`, the `@` always kept before the host.
    let userinfo = &shown[user..host];
    match userinfo.strip_suffix('@') {
        Some(info) if info.chars().count() > HINT_USERINFO => {
            head.extend(info.chars().take(HINT_USERINFO - 1));
            head.push_str("…@");
        }
        _ => head.push_str(userinfo),
    }
    head.push_str(&shown[host..end]);
    (head, shown[end..].into())
}

/// `rest` in at most `room` characters (at least [`HINT_REST`]): its
/// middle cut to an ellipsis, its start and end kept.
fn cut_middle(rest: &str, room: usize) -> String {
    let chars = rest.chars().count();
    if chars <= room {
        return rest.to_owned();
    }
    // The ellipsis takes one character.
    let keep = room.saturating_sub(1).max(HINT_REST);
    if keep >= chars {
        return rest.to_owned();
    }
    let back = keep / 2;
    let front = keep - back;
    let mut out = String::with_capacity(keep + 3);
    out.extend(rest.chars().take(front));
    out.push('…');
    out.extend(rest.chars().skip(chars - back));
    out
}

/// Whether `href` starts with a scheme (`name:` before any `/`, `?` or
/// `#`), as an absolute URL does.
fn has_scheme(href: &str) -> bool {
    let Some((scheme, _)) = href.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// How [`escaped`] shows a `href`'s characters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HintText {
    /// The path of a file, decoded: an ordinary space is shown as one.
    FilePath,
    /// As written, its hidden characters escaped.
    Url,
    /// As [`HintText::Url`], every non-ASCII character escaped too.
    AsciiUrl,
}

/// `href` with the characters a hint must not show as they are (controls,
/// white space but for a file path's spaces, bidi controls and invisible
/// marks; all non-ASCII ones for [`HintText::AsciiUrl`]) as percent-escapes
/// of their UTF-8 bytes.
fn escaped(href: &str, text: HintText) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(href.len());
    for c in href.chars() {
        let hidden = c.is_control()
            || (c.is_whitespace() && !(text == HintText::FilePath && c == ' '))
            || matches!(
                c,
                '\u{061C}'
                    | '\u{115F}'
                    | '\u{1160}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{3164}'
                    | '\u{FE00}'..='\u{FE0F}'
                    | '\u{FEFF}'
                    | '\u{FFA0}'
            )
            || (text == HintText::AsciiUrl && !c.is_ascii());
        if hidden {
            let mut bytes = [0; 4];
            for b in c.encode_utf8(&mut bytes).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_shows_only_the_web_origin() {
        assert_eq!(
            preview_origin("https://alice:secret@example.org:8443/token?q=secret#secret")
                .as_deref(),
            Some("https://example.org:8443")
        );
        for url in [
            "maka://pair/secret",
            "file:///private/path",
            "notes/secret.md",
            "data:text/plain,secret",
            "https://",
        ] {
            assert_eq!(preview_origin(url), None);
        }
    }

    /// The longest line the tests show.
    const SHOWN: usize = 48;

    /// `href`'s hint as its head and rest.
    fn parts(href: &str) -> (String, String) {
        hint_url(href, SHOWN).unwrap_or_else(|| panic!("a hint for {href:?}"))
    }

    /// `href`'s hint as one line.
    fn line(href: &str) -> String {
        let (head, rest) = parts(href);
        head + &rest
    }

    #[test]
    fn a_short_url_is_shown_whole() {
        for (url, head, rest) in [
            ("https://example.com/docs", "https://example.com", "/docs"),
            ("https://example.com", "https://example.com", "/"),
            ("mailto:ada@example.com", "mailto:", "ada@example.com"),
            ("lb://router/stock/700.HK", "lb://router", "/stock/700.HK"),
        ] {
            assert_eq!(parts(url), (head.into(), rest.into()), "{url}");
        }
    }

    #[test]
    fn a_long_url_loses_the_middle_of_its_path_never_its_host() {
        let url = format!(
            "https://docs.example.com/{}/guide?utm_source=newsletter&page=2",
            "section/".repeat(12)
        );
        let (head, rest) = parts(&url);
        assert_eq!(head, "https://docs.example.com");
        assert!(rest.starts_with('/') && rest.contains('…'), "{rest}");
        assert!(rest.ends_with("page=2"), "the end stays: {rest}");
        assert_eq!(line(&url).chars().count(), SHOWN);
    }

    #[test]
    fn a_host_longer_than_the_line_is_still_shown_whole() {
        let host = format!("{0}.{0}.{0}.example.com", "login-secure-account-update");
        let url = format!("https://{host}:8443/a/very/long/path/to/somewhere/else");
        let (head, rest) = parts(&url);
        assert_eq!(head, format!("https://{host}:8443"));
        assert!(head.chars().count() > SHOWN, "longer than the line");
        // The rest keeps its least (and the ellipsis), its middle cut.
        assert_eq!(rest.chars().count(), HINT_REST + 1, "{rest}");
        assert!(rest.starts_with("/a/") && rest.contains('…'), "{rest}");
    }

    #[test]
    fn an_ipv6_host_and_its_port_are_the_head() {
        let (head, rest) = parts("http://[2001:db8::1]:8080/status?verbose=1");
        assert_eq!(head, "http://[2001:db8::1]:8080");
        assert_eq!(rest, "/status?verbose=1");
        let (head, _) = parts("https://[::FFFF:192.168.0.1]/");
        assert_eq!(head, "https://[::ffff:c0a8:1]", "as it is parsed");
    }

    #[test]
    fn an_international_host_is_shown_as_its_ascii_form() {
        assert_eq!(
            parts("https://münchen.de/karte"),
            ("https://xn--mnchen-3ya.de".into(), "/karte".into())
        );
        // A Cyrillic "а" passing for a Latin one shows as what it is.
        let (head, rest) = parts("https://\u{430}pple.com/login");
        assert!(
            head.starts_with("https://xn--") && head.ends_with(".com"),
            "{head}"
        );
        assert_eq!(rest, "/login");
        // Punycode written as such stays as it is.
        assert_eq!(
            parts("https://xn--mnchen-3ya.de/"),
            ("https://xn--mnchen-3ya.de".into(), "/".into())
        );
    }

    #[test]
    fn what_a_url_hides_is_shown() {
        // The host is after the `@`, and shown so.
        let (head, _) = parts("https://bank.example@evil.example/login");
        assert_eq!(head, "https://bank.example@evil.example");
        // A right-to-left override cannot turn the text around.
        assert!(line("https://example.com/\u{202E}gpj.exe").is_ascii());
    }

    #[test]
    fn a_long_user_before_the_host_cannot_push_the_host_away() {
        let user = "www.bank.example.com.secure-login.account-verify";
        let (head, rest) = parts(&format!("https://{user}:pw@evil.example:444/login"));
        assert!(head.starts_with("https://www.bank.exam"), "{head}");
        assert!(
            head.ends_with("…@evil.example:444"),
            "the host whole: {head}"
        );
        assert_eq!(
            head.chars().count(),
            "https://".len() + HINT_USERINFO + "@evil.example:444".len()
        );
        assert_eq!(rest, "/login");
    }

    #[test]
    fn a_scheme_relative_url_shows_its_host_without_a_scheme() {
        assert_eq!(
            parts("//cdn.example.com:8443/lib.js"),
            ("//cdn.example.com:8443".into(), "/lib.js".into())
        );
        assert_eq!(
            parts("//münchen.de/karte"),
            ("//xn--mnchen-3ya.de".into(), "/karte".into())
        );
        let host = format!("{0}.{0}.example.org", "a-very-long-label-of-a-host");
        let (head, rest) = parts(&format!("//{host}/{}", "x/".repeat(40)));
        assert_eq!(head, format!("//{host}"));
        assert!(rest.contains('…'), "{rest}");
    }

    #[test]
    fn a_scheme_relative_url_keeps_a_default_port_it_writes() {
        for (href, head, rest) in [
            ("//example.com:443/path", "//example.com:443", "/path"),
            ("//example.com:80/path", "//example.com:80", "/path"),
            (
                "//user@example.com:443/path",
                "//user@example.com:443",
                "/path",
            ),
            ("//[::1]:443/path", "//[::1]:443", "/path"),
            ("//example.com/path", "//example.com", "/path"),
            (
                "//münchen.de:443/karte",
                "//xn--mnchen-3ya.de:443",
                "/karte",
            ),
            // A `:443` after the authority is no port.
            ("//example.com\\a:443", "//example.com", "/a:443"),
            ("//example.com?q=:443", "//example.com", "/?q=:443"),
            ("//example.com#:443", "//example.com", "/#:443"),
            ("//u:443@example.com/path", "//u:443@example.com", "/path"),
        ] {
            assert_eq!(parts(href), (head.into(), rest.into()), "{href}");
        }
        // With its scheme known, the default port is dropped as parsed.
        assert_eq!(
            parts("https://example.com:443/path"),
            ("https://example.com".into(), "/path".into())
        );
    }

    #[test]
    fn a_path_or_anchor_of_the_app_shows_as_written() {
        for href in ["/settings", "#top", "docs/intro", "?tab=2", "../up"] {
            assert_eq!(parts(href), (String::new(), href.into()), "{href}");
        }
        // Its own script stays; nothing hides or turns around.
        assert_eq!(parts("/文档/简介").1, "/文档/简介");
        assert_eq!(
            parts("#a\u{202E}b\u{200B}c d").1,
            "#a%E2%80%AEb%E2%80%8Bc%20d"
        );
        // A long one keeps its start and end.
        let long = format!("/archive/{}end", "x".repeat(80));
        let (head, rest) = parts(&long);
        assert!(head.is_empty());
        assert!(
            rest.starts_with("/archive/") && rest.ends_with("end"),
            "{rest}"
        );
        assert_eq!(rest.chars().count(), SHOWN);
    }

    #[test]
    fn a_file_path_shows_its_names_decoded_before_it_is_cut() {
        let name = "%E7%BC%96%E8%BE%91%E8%8D%89%E7%A8%BF.md";
        for (href, head) in [
            (format!("/Users/me/My%20Games/{name}"), ""),
            (format!("../My%20Games/{name}"), ""),
            (format!("C:/Users/me/My%20Games/{name}"), "c:"),
            (format!("file:///tmp/My%20Games/{name}"), "file:"),
        ] {
            let (shown_head, rest) = parts(&href);
            assert_eq!(shown_head, head, "{href}");
            let path = &href[head.len()..];
            assert_eq!(
                rest,
                path.replace("%20", " ").replace(name, "编辑草稿.md"),
                "{href}"
            );
        }
        // A long one is cut as read, so its end, the file's name, stays whole.
        let href = format!("C:/Users/me/{}/My%20Games/{name}", "folder/".repeat(10));
        let shown = line(&href);
        assert_eq!(shown.chars().count(), SHOWN, "{shown}");
        assert!(
            shown.starts_with("c:/Users/me/") && shown.contains('…'),
            "{shown}"
        );
        assert!(shown.ends_with("My Games/编辑草稿.md"), "{shown}");
    }

    #[test]
    fn a_file_path_decodes_only_its_path_and_keeps_hidden_text_escaped() {
        // A query and a fragment stay as written; one escape decodes once.
        assert_eq!(line("a+b%2520.md?x=%20#%20"), "a+b%20.md?x=%20#%20");
        // An escaped delimiter stays written: the path keeps its parts.
        assert_eq!(line("a%2Fb%20c%23d%3Ae.md#L7"), "a%2Fb c%23d%3Ae.md#L7");
        // What decoding reveals, that hides or turns text, is escaped again.
        assert_eq!(line("a%20b%0A%E2%80%AE.md"), "a b%0A%E2%80%AE.md");
        // A path whose escapes do not decode shows as written.
        assert_eq!(line("bad%FF%20name"), "bad%FF%20name");
        assert_eq!(line("bad%2G%20name"), "bad%2G%20name");
        assert_eq!(line("bad%"), "bad%");
        // Web addresses and anchors show as written.
        for href in [
            "https://example.com/a%20b",
            "//cdn.example.com/a%20b",
            "#a%20b",
            "?q=a%20b",
        ] {
            assert_eq!(line(href), href, "{href}");
        }
    }

    #[test]
    fn an_absolute_looking_href_that_does_not_parse_shows_in_ascii() {
        let (head, rest) = parts("https://\u{430}pple.com:99999/");
        assert!(head.is_empty());
        assert!(
            rest.is_ascii() && rest.starts_with("https://%D0%B0pple.com"),
            "{rest}"
        );
    }

    #[test]
    fn an_empty_href_has_no_hint() {
        for href in ["", "  "] {
            assert_eq!(hint_url(href, SHOWN), None, "{href:?}");
        }
    }

    #[test]
    fn a_long_url_without_a_host_keeps_its_scheme() {
        let url = format!("mailto:{}@example.com?subject=Hello", "a".repeat(80));
        let (head, rest) = parts(&url);
        assert_eq!(head, "mailto:");
        assert!(rest.starts_with("aaa"), "{rest}");
        assert!(rest.ends_with("subject=Hello"), "{rest}");
        assert_eq!(line(&url).chars().count(), SHOWN);
    }

    #[test]
    fn urls_of_other_apps_are_opened() {
        for url in [
            "https://example.com/a?b=c#d",
            "http://localhost:8080",
            "mailto:ada@example.com?subject=Hi%20there",
            "tel:+1-555-0100",
            "sms:+15550100",
            "maps://?q=Paris",
            "lb://router/stock/700.HK",
        ] {
            assert_eq!(check_url(url), Ok(()), "{url}");
        }
    }

    #[test]
    fn other_urls_are_refused() {
        for url in [
            "",
            "example.com",
            "/relative/path",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,<b>x</b>",
            "file:///etc/passwd",
            "blob:https://example.com/1",
            "about:blank",
            "asset:/logo.png",
            "https://exa mple.com",
            "https://example.com/\n",
            // Windows paths: a drive's letter reads as a scheme.
            "c:/windows/system32/cmd.exe",
            r"C:\Users\ada\Downloads\setup.exe",
            "d:tool.cmd",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        assert!(check_url(&long).is_err());
    }
}
