//! Web APIs installed by the host: encoding, URL, headers, abort and fetch.

use nsh_core::{Op, platform::HttpCache};
use nsh_js::{
    FetchEvent, FetchOp, Host, HostOptions, HttpBody, HttpHead, HttpRequest, Limits, NetworkQueue,
};

/// The requests started in `queue`.
fn started(queue: &NetworkQueue) -> Vec<(u32, &HttpRequest)> {
    queue
        .ops
        .iter()
        .filter_map(|(id, op)| match op {
            FetchOp::Start(r) => Some((*id, r)),
            _ => None,
        })
        .collect()
}

/// Answers request `id` with `head` and `body` (in two chunks).
fn respond(host: &Host, id: u32, head: HttpHead, body: &[u8]) {
    host.fetch_event(id, FetchEvent::Head(head));
    let (a, b) = body.split_at(body.len() / 2);
    host.fetch_event(id, FetchEvent::Data(a.to_vec()));
    host.fetch_event(id, FetchEvent::Data(b.to_vec()));
    host.fetch_event(id, FetchEvent::End);
}

/// Runs `script` (which sets `globalThis.out`) and returns `out` as a string.
fn run(host: &Host, script: &str) -> String {
    host.eval_source(&format!(
        "{REPORT}{script}\n;report(typeof out === 'string' ? out : JSON.stringify(out));"
    ))
    .unwrap();
    output(host)
}

/// Defines `report(text)`: the text a test reads with [`output`].
const REPORT: &str =
    "import { text as __text } from \"nsh:rt\";\nconst report = (t) => __text(t);\n";

/// The text the last `report` call made.
fn output(host: &Host) -> String {
    let mut ops = Vec::new();
    ops.extend(host.take_ops().ops);
    ops.into_iter()
        .rev()
        .find_map(|op| match op {
            Op::CreateText { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .expect("no output")
}

#[test]
fn lazy_globals_resolve_and_can_be_replaced() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        globalThis.fetch = "mine";
        const names = ["TextEncoder", "TextDecoder", "URL", "URLSearchParams", "Event", "EventTarget",
            "AbortSignal", "AbortController", "Headers", "Request", "Response", "fetch"];
        globalThis.out = names.map((n) => typeof globalThis[n]).join(",") + " " + Object.keys(globalThis).includes("URL");
        "#,
    );
    assert_eq!(
        out,
        "function,function,function,function,function,function,function,function,function,function,function,string false"
    );
}

#[test]
fn text_encoding_round_trips() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const bytes = new TextEncoder().encode("héllo 👋");
        const sub = new Uint8Array([0, ...bytes]).subarray(1);
        globalThis.out = [bytes.length, new TextDecoder().decode(sub), new TextDecoder().decode(new Uint8Array([0xff]))];
        try { new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([0xff])); out.push("no throw"); }
        catch (e) { out.push(e instanceof TypeError); }
        "#,
    );
    assert_eq!(out, r#"[11,"héllo 👋","�",true]"#);
}

/// `encodeInto` writes within the view it is given, and nothing into an
/// empty or a detached one.
#[test]
fn encode_into_writes_only_the_view() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const encoder = new TextEncoder();
        const bytes = new Uint8Array(6).fill(9);
        const part = encoder.encodeInto("abc", bytes.subarray(2, 4));
        const empty = encoder.encodeInto("abc", bytes.subarray(6));
        const gone = new Uint8Array(4);
        gone.buffer.transfer();
        globalThis.out = [part, bytes.join(), empty, encoder.encodeInto("abc", gone)];
        "#,
    );
    assert_eq!(
        out,
        r#"[{"read":2,"written":2},"9,9,97,98,9,9",{"read":0,"written":0},{"read":0,"written":0}]"#
    );
}

#[test]
fn urls_follow_whatwg() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const u = new URL("../b?x=1&y=a+b#h", "https://user:pw@例え.jp:8443/a/c");
        u.searchParams.append("z", "c d&e");
        const p = new URLSearchParams({ q: "1 2", r: "~!" });
        globalThis.out = [u.href, u.origin, u.hostname, u.port, u.searchParams.get("y"), p.toString(), URL.canParse("nope"), String(new URL("HTTP://X.COM"))];
        u.pathname = "/new path";
        out.push(u.pathname);
        "#,
    );
    assert_eq!(
        out,
        r#"["https://user:pw@xn--r8jz45g.jp:8443/b?x=1&y=a+b&z=c+d%26e#h","https://xn--r8jz45g.jp:8443","xn--r8jz45g.jp","8443","a b","q=1+2&r=%7E%21",false,"http://x.com/","/new%20path"]"#
    );
}

#[test]
fn headers_combine_and_sort() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const h = new Headers({ "X-B": "2", Accept: "text/html" });
        h.append("x-b", " 3 ");
        h.append("Set-Cookie", "a=1");
        h.append("Set-Cookie", "b=2");
        globalThis.out = [h.get("X-b"), [...h].map(([k, v]) => k + "=" + v).join(";"), h.has("accept")];
        try { h.set("bad name", "x"); } catch (e) { out.push(e instanceof TypeError); }
        "#,
    );
    assert_eq!(
        out,
        r#"["2, 3","accept=text/html;set-cookie=a=1;set-cookie=b=2;x-b=2, 3",true,true]"#
    );
}

#[test]
fn fetch_goes_through_the_network_queue() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        fetch("https://example.com/api?q=1", {
            method: "post",
            headers: { "X-Token": "t" },
            body: JSON.stringify({ a: 1 }),
        }).then(async (r) => {
            out.push(r.status, r.ok, r.headers.get("content-type"), r.url, await r.json());
            try { await r.text(); } catch (e) { out.push("used"); }
        });
        const c = new AbortController();
        fetch("https://example.com/slow", { signal: c.signal }).catch((e) => out.push(e.name));
        c.abort();
        fetch("https://example.com/down").catch((e) => out.push(e instanceof TypeError, e.message));
        "#,
    )
    .unwrap();
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    // The aborted request never reached the network.
    let requests = started(&queue);
    assert_eq!(requests.len(), 2, "{queue:?}");
    assert_eq!(queue.ops.len(), 2, "{queue:?}");
    let (id, req) = requests[0];
    assert_eq!(req.method, "POST");
    assert_eq!(req.url, "https://example.com/api?q=1");
    assert_eq!(req.body, HttpBody::Bytes(br#"{"a":1}"#.to_vec()));
    assert!(req.headers.contains(&("x-token".into(), "t".into())));
    assert!(
        req.headers
            .contains(&("content-type".into(), "text/plain;charset=UTF-8".into()))
    );
    respond(
        &host,
        id,
        HttpHead {
            status: 201,
            status_text: "Created".into(),
            url: "https://example.com/api?q=1".into(),
            redirected: false,
            headers: vec![("Content-Type".into(), "application/json".into())],
        },
        br#"{"ok":true}"#,
    );
    host.fetch_event(requests[1].0, FetchEvent::Failed("offline".into()));
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(
        output(&host),
        r#"["AbortError",201,true,"application/json","https://example.com/api?q=1",{"ok":true},"used",true,"Network request failed: offline"]"#
    );
}

#[test]
fn relative_urls_resolve_against_the_base_url_only_where_there_is_one() {
    let script = r#"
        globalThis.out = [];
        try { out.push(new Request("/api?q=1").url); } catch (e) { out.push(e instanceof TypeError); }
        fetch("data.json").catch((e) => out.push(e.name));
        "#;
    // Native hosts: no document, so no base.
    let host = Host::new().unwrap();
    host.eval_source(script).unwrap();
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    assert!(started(&queue).is_empty(), "{queue:?}");
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(output(&host), r#"[true,"TypeError"]"#);
    // The web: the page's URL.
    let host = Host::with_options(nsh_js::HostOptions {
        base_url: Some("https://app.example.com/shop/index.html".into()),
        ..Default::default()
    })
    .unwrap();
    host.eval_source(script).unwrap();
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    let urls: Vec<_> = started(&queue).iter().map(|(_, r)| r.url.clone()).collect();
    assert_eq!(urls, ["https://app.example.com/shop/data.json"]);
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(output(&host), r#"["https://app.example.com/api?q=1"]"#);
}

#[test]
fn aborting_an_inflight_fetch_cancels_it() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.c = new AbortController();
        globalThis.out = [];
        fetch("https://example.com/", { signal: AbortSignal.any([c.signal]) }).catch((e) => out.push(e.name));
        "#,
    )
    .unwrap();
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    let id = started(&queue)[0].0;
    host.eval_source("c.abort();").unwrap();
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    assert_eq!(queue.ops, vec![(id, FetchOp::Cancel)]);
    // A late completion is ignored.
    host.fetch_event(id, FetchEvent::Failed("cancelled".into()));
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(output(&host), r#"["AbortError"]"#);
}

#[test]
#[ignore]
fn bench_host_startup() {
    let _ = Host::new().unwrap();
    let n = 50;
    let start = std::time::Instant::now();
    for _ in 0..n {
        drop(Host::new().unwrap());
    }
    eprintln!("Host::new: {:?}", start.elapsed() / n);
}

#[test]
fn events_dispatch_as_in_the_dom() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        const t = new EventTarget();
        const once = () => log.push("once");
        t.addEventListener("x", (e) => log.push(`bubble ${e.eventPhase} ${e.target === t} ${e.currentTarget === t}`));
        t.addEventListener("x", () => log.push("capture"), true);
        t.addEventListener("x", once, { once: true });
        t.addEventListener("x", once, { once: true }); // the same listener: once
        t.addEventListener("x", { handleEvent(e) { log.push(`object ${this !== t}`); } });
        const c = new AbortController();
        t.addEventListener("x", () => log.push("signal"), { signal: c.signal });
        t.addEventListener("x", () => { throw new Error("reported, not thrown"); });
        t.addEventListener("x", (e) => e.preventDefault(), { passive: true });
        const e = new Event("x", { cancelable: true });
        log.push(t.dispatchEvent(e), e.defaultPrevented, e.eventPhase, e.currentTarget);
        c.abort();
        log.push(t.dispatchEvent(new Event("x")));
        // Removal during dispatch: the removed listener is skipped.
        const u = new EventTarget();
        const second = () => log.push("removed ran");
        u.addEventListener("y", () => u.removeEventListener("y", second));
        u.addEventListener("y", second);
        u.addEventListener("y", (e) => { e.stopImmediatePropagation(); log.push("stop"); });
        u.addEventListener("y", () => log.push("after stop"));
        u.dispatchEvent(new Event("y"));
        // Subclasses and CustomEvent.
        class Channel extends EventTarget { send(v) { return this.dispatchEvent(new CustomEvent("msg", { detail: v })); } }
        const ch = new Channel();
        ch.addEventListener("msg", (e) => log.push(`detail ${e.detail} ${e instanceof CustomEvent} ${e instanceof Event}`));
        ch.send(7);
        log.push(ch instanceof Channel, ch instanceof EventTarget, typeof ch.send);
        log.push(Object.prototype.toString.call(new Event("z")), Object.prototype.toString.call(c.signal), Event.AT_TARGET);
        try { Event("x"); } catch (err) { log.push(err instanceof TypeError); }
        try { new AbortSignal(); } catch (err) { log.push(`illegal ${err instanceof TypeError}`); }
        try { EventTarget.prototype.addEventListener.call({}, "x", () => {}); } catch (err) { log.push(`brand ${err instanceof TypeError}`); }
        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"["capture","bubble 2 true true","once","object true","signal",true,false,0,null,"#,
            r#""capture","bubble 2 true true","object true",true,"stop","#,
            r#""detail 7 true true",true,true,"function","[object Event]","[object AbortSignal]",2,true,"illegal true","brand true"]"#
        )
    );
}

#[test]
fn abort_signal_does_not_remove_readded_listener() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        const t = new EventTarget();
        // Explicit removal then re-addition: aborting the old signal must not
        // remove the newly added listener.
        const c1 = new AbortController();
        const f = () => log.push("f");
        t.addEventListener("x", f, { signal: c1.signal });
        t.removeEventListener("x", f);
        t.addEventListener("x", f);
        c1.abort();
        t.dispatchEvent(new Event("x"));
        // Auto-removal via `{ once: true }` then re-addition: aborting the old
        // signal must not remove the newly added listener.
        const c2 = new AbortController();
        const g = () => log.push("g");
        t.addEventListener("y", g, { signal: c2.signal, once: true });
        t.dispatchEvent(new Event("y"));
        t.addEventListener("y", g);
        c2.abort();
        t.dispatchEvent(new Event("y"));
        // Regression guard: an active `{ signal }` listener is still removed on abort.
        const c3 = new AbortController();
        const h = () => log.push("h");
        t.addEventListener("z", h, { signal: c3.signal });
        t.dispatchEvent(new Event("z"));
        c3.abort();
        t.dispatchEvent(new Event("z"));
        // Re-adding with the same signal: the stale abort algorithm is a no-op
        // and the new registration's abort algorithm removes the active listener.
        const c4 = new AbortController();
        const k = () => log.push("k");
        t.addEventListener("w", k, { signal: c4.signal });
        t.removeEventListener("w", k);
        t.addEventListener("w", k, { signal: c4.signal });
        t.dispatchEvent(new Event("w"));
        c4.abort();
        t.dispatchEvent(new Event("w"));
        globalThis.out = log;
        "#,
    );
    assert_eq!(out, r#"["f","g","g","h","k"]"#);
}

#[test]
fn abort_signals_abort_once_and_propagate() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        const c = new AbortController();
        const s = c.signal;
        s.onabort = (e) => out.push(`onabort ${e.type} ${e.isTrusted}`);
        s.addEventListener("abort", () => out.push(`listener ${s.reason}`));
        const any = AbortSignal.any([s, new AbortController().signal]);
        any.addEventListener("abort", () => out.push(`any ${any.reason === s.reason}`));
        c.abort("why");
        c.abort("again");
        out.push(s.aborted, s.reason, any.aborted);
        try { s.throwIfAborted(); } catch (e) { out.push(`threw ${e}`); }
        const d = AbortSignal.abort();
        out.push(d.aborted, d.reason.name, d.reason instanceof DOMException);
        const pre = AbortSignal.any([d]);
        out.push(pre.aborted, pre.reason === d.reason);
        const t = AbortSignal.timeout(1);
        t.addEventListener("abort", () => { out.push(`timeout ${t.reason.name}`); });
        "#,
    )
    .unwrap();
    // Let the timer fire.
    std::thread::sleep(std::time::Duration::from_millis(5));
    host.run_timers(std::time::Instant::now());
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(
        output(&host),
        r#"["onabort abort true","listener why","any true",true,"why",true,"threw why",true,"AbortError",true,true,true,"timeout TimeoutError"]"#
    );
}

#[test]
fn event_redispatch_preserves_is_trusted() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        const ac = new AbortController();
        const other = new EventTarget();
        let saved;
        ac.signal.addEventListener("abort", (e) => {
            saved = e;
            log.push(`before:${e.isTrusted}`);
            try {
                ac.signal.dispatchEvent(e);
            } catch (err) {
                log.push(`same:${err instanceof DOMException}:${err.name}:${e.isTrusted}`);
            }
            try {
                other.dispatchEvent(e);
            } catch (err) {
                log.push(`other:${err instanceof DOMException}:${err.name}:${e.isTrusted}`);
            }
            try {
                EventTarget.prototype.dispatchEvent.call({}, e);
            } catch (err) {
                log.push(`brand-during:${err instanceof TypeError}:${e.isTrusted}`);
            }
        });
        ac.signal.addEventListener("abort", (e) => {
            log.push(`next:${e.isTrusted}`);
        });
        ac.abort();
        log.push(`after:${saved.isTrusted}`);
        // Invalid receiver after dispatch must neither clear isTrusted nor
        // leave the event stuck dispatching.
        try {
            EventTarget.prototype.dispatchEvent.call({}, saved);
        } catch (err) {
            log.push(`brand-after:${err instanceof TypeError}:${saved.isTrusted}`);
        }
        // Re-dispatching once the original dispatch completes clears isTrusted.
        other.addEventListener("abort", (e) => log.push(`redispatched:${e.isTrusted}`));
        other.dispatchEvent(saved);
        log.push(`final:${saved.isTrusted}`);
        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"["before:true","same:true:InvalidStateError:true","other:true:InvalidStateError:true","#,
            r#""brand-during:true:true","next:true","after:true","brand-after:true:true","#,
            r#""redispatched:false","final:false"]"#
        )
    );
}

#[test]
fn event_dispatch_honors_propagation_stop() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];

        // Pre-dispatch stopPropagation() skips all listeners without consuming
        // `{ once: true }` listeners, clears propagation flags during cleanup,
        // and still sets `target` and returns `!defaultPrevented`.
        {
            const t = new EventTarget();
            t.addEventListener("a", () => log.push("a:cap"), { capture: true, once: true });
            t.addEventListener("a", () => log.push("a:bub"), { once: true });
            const ev = new Event("a", { cancelable: true });
            ev.stopPropagation();
            const r1 = t.dispatchEvent(ev);
            log.push(`a1:${r1}:${ev.target === t}:${ev.currentTarget === null}:${ev.eventPhase}:${ev.cancelBubble}`);
            const r2 = t.dispatchEvent(ev);
            log.push(`a2:${r2}`);
            t.dispatchEvent(ev);
        }

        // Pre-dispatch stopImmediatePropagation() with preventDefault():
        // skips listeners without consuming `{ once: true }`, returns false,
        // clears flags so a subsequent dispatch runs normally.
        {
            const t = new EventTarget();
            t.addEventListener("b", () => log.push("b:cap"), { capture: true, once: true });
            t.addEventListener("b", () => log.push("b:bub"), { once: true });
            const ev = new Event("b", { cancelable: true });
            ev.preventDefault();
            ev.stopImmediatePropagation();
            const r1 = t.dispatchEvent(ev);
            log.push(`b1:${r1}:${ev.defaultPrevented}:${ev.cancelBubble}`);
            const r2 = t.dispatchEvent(ev);
            log.push(`b2:${r2}`);
        }

        // Pre-dispatch cancelBubble = true behaves like stopPropagation().
        {
            const t = new EventTarget();
            t.addEventListener("c", () => log.push("c:bub"), { once: true });
            const ev = new Event("c");
            ev.cancelBubble = true;
            t.dispatchEvent(ev);
            log.push(`c1:${ev.cancelBubble}`);
            t.dispatchEvent(ev);
        }

        // In-dispatch stopPropagation() inside a bubbling listener still allows
        // subsequent bubbling listeners on the same target to run.
        {
            const t = new EventTarget();
            t.addEventListener("d", (e) => {
                log.push("d:1");
                e.stopPropagation();
            });
            t.addEventListener("d", () => log.push("d:2"));
            t.dispatchEvent(new Event("d"));
        }

        // In-dispatch stopPropagation() inside a capture listener still allows
        // subsequent capture listeners on the same target, but skips the target's
        // bubbling phase without consuming `{ once: true }` bubble listeners
        // (WHATWG DOM `invoke` step 6).
        {
            const t = new EventTarget();
            let stop = true;
            t.addEventListener("e", (e) => {
                log.push("e:cap1");
                if (stop) e.stopPropagation();
            }, { capture: true });
            t.addEventListener("e", () => log.push("e:cap2"), { capture: true });
            t.addEventListener("e", () => log.push("e:bub"), { once: true });
            t.dispatchEvent(new Event("e"));
            stop = false;
            t.dispatchEvent(new Event("e"));
        }

        // In-dispatch stopImmediatePropagation() stops subsequent listeners on
        // the same target without consuming their `{ once: true }` flags.
        {
            const t = new EventTarget();
            let stop = true;
            t.addEventListener("f", (e) => {
                log.push("f:1");
                if (stop) e.stopImmediatePropagation();
            });
            t.addEventListener("f", () => log.push("f:2"), { once: true });
            t.dispatchEvent(new Event("f"));
            stop = false;
            t.dispatchEvent(new Event("f"));
            t.dispatchEvent(new Event("f"));
        }

        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"["a1:true:true:true:0:false","a:cap","a:bub","a2:true","#,
            r#""b1:false:true:false","b:cap","b:bub","b2:false","#,
            r#""c1:false","c:bub","#,
            r#""d:1","d:2","#,
            r#""e:cap1","e:cap2","e:cap1","e:cap2","e:bub","#,
            r#""f:1","f:1","f:2","f:1"]"#
        )
    );
}

#[test]
fn urls_and_their_params_stay_in_sync() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const u = new URL("../b?x=1&y=2#h", "https://user:pw@example.com:8080/a/c");
        const log = [u.href, u.origin, u.username, u.host, u.pathname, u.search, u.hash];
        u.searchParams.append("z", "a b&c");
        log.push(u.search);
        u.search = "?q=é";
        log.push(u.searchParams.get("q"), u.href);
        u.searchParams.delete("q");
        log.push(u.href, u.search);
        u.port = "443"; u.protocol = "http"; u.hostname = "example.org";
        log.push(u.href);
        try { u.href = "not a url"; } catch (e) { log.push(e instanceof TypeError); }
        const p = new URLSearchParams({ b: "2", a: "1" });
        p.append("a", "0");
        p.sort();
        log.push(p.toString(), p.size, p.getAll("a").join(), p.has("a", "1"), p.has("a", "9"));
        p.set("a", "x");
        log.push([...p].map(([k, v]) => k + v).join(), p.keys().toArray().join(), Object.prototype.toString.call(p.entries()));
        log.push(new URLSearchParams([["k", "v"]]).toString(), new URLSearchParams("?a=1+2&b=%20").get("a"), URL.canParse("x"), URL.parse("x"), URL.parse("https://e.com/") instanceof URL);
        log.push(JSON.stringify({ u: new URL("https://e.com/p") }), String(new URL("https://e.com")));
        const q = new URL("https://x/??a=1");
        log.push(q.searchParams.get("?a"));
        q.search = "??b=2";
        log.push(q.searchParams.get("?b"));
        q.href = "https://x/??c=3";
        log.push(q.searchParams.get("?c"));
        log.push(new URLSearchParams("??d=4").get("?d"));
        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r##"["https://user:pw@example.com:8080/b?x=1&y=2#h","https://example.com:8080","user","example.com:8080","/b","?x=1&y=2","#h","##,
            r##""?x=1&y=2&z=a+b%26c","é","https://user:pw@example.com:8080/b?q=%C3%A9#h","https://user:pw@example.com:8080/b#h","","##,
            r##""http://user:pw@example.org/b#h",true,"a=1&a=0&b=2",3,"1,0",true,false,"ax,b2","a,b","[object Iterator]","##,
            r#""k=v","1 2",false,null,true,"{\"u\":\"https://e.com/p\"}","https://e.com/","1","2","3","4"]"#
        )
    );
}

#[test]
fn text_encoding_follows_the_encoding_standard() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        const enc = new TextEncoder();
        log.push(enc.encoding, enc.encode().length, Array.from(enc.encode("\uD800")).join());
        const dest = new Uint8Array(5);
        const r = enc.encodeInto("a€👋", dest);
        log.push(r.read, r.written, Array.from(dest).join());
        const d = new TextDecoder();
        const bytes = enc.encode("﻿hé👋");
        let s = "";
        for (const b of bytes) s += d.decode(new Uint8Array([b]), { stream: true });
        s += d.decode();
        log.push(s, d.encoding, d.fatal, d.ignoreBOM);
        log.push(new TextDecoder("utf-16le").decode(new Uint16Array([0x68, 0x69])), new TextDecoder("latin1").encoding);
        log.push(new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x61])).length);
        try { new TextDecoder("koi8-x"); } catch (e) { log.push(e instanceof RangeError); }
        log.push(new TextDecoder().decode(new DataView(new Uint8Array([0x6f, 0x6b]).buffer)));
        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        r#"["utf-8",0,"239,191,189",2,4,"97,226,130,172,0","hé👋","utf-8",false,false,"hi","windows-1252",2,true,"ok"]"#
    );
}

/// Runs the body of an async function and returns its result as JSON
/// (`ERR …` when it throws).
fn run_async(host: &Host, body: &str) -> String {
    host.eval_source(&format!(
        "globalThis.done = (async () => {{ {body} }})().then((v) => {{ globalThis.result = JSON.stringify(v); }}, (e) => {{ globalThis.result = `ERR ${{e}} ${{e && e.stack}}`; }});"
    ))
    .unwrap();
    for _ in 0..4 {
        host.run_jobs();
    }
    host.eval_source(&(REPORT.to_owned() + "report(String(globalThis.result));"))
        .unwrap();
    output(host)
}

#[test]
fn readable_streams_pull_by_their_high_water_mark() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        let n = 0;
        const s = new ReadableStream({
            start(c) { log.push(`start ${c.desiredSize}`); },
            pull(c) { n++; log.push(`pull ${c.desiredSize}`); if (n <= 3) c.enqueue(n); else c.close(); },
            cancel(r) { log.push(`cancel ${r}`); },
        }, { highWaterMark: 2 });
        await null; await null;
        log.push(`queued`);
        const r = s.getReader();
        log.push(s.locked);
        for (;;) { const { value, done } = await r.read(); log.push(done ? "done" : value); if (done) break; }
        await r.closed;
        r.releaseLock();
        log.push(s.locked);
        // Errors reach readers and the closed promise.
        const e = new ReadableStream({ start(c) { c.enqueue("a"); c.error(new Error("boom")); } });
        const er = e.getReader();
        try { await er.read(); } catch (err) { log.push(err.message); }
        try { await er.closed; } catch (err) { log.push(`closed ${err.message}`); }
        // Cancel reaches the source.
        const c = new ReadableStream({ cancel(r) { log.push(`source cancel ${r}`); return 1; } });
        log.push(await c.cancel("why"));
        try { s.getReader(); new ReadableStream().getReader().releaseLock(); const l = new ReadableStream(); l.getReader(); l.getReader(); } catch (err) { log.push(err instanceof TypeError); }
        try { new ReadableStream({ type: "nope" }); } catch (err) { log.push(err instanceof TypeError); }
        try { new ReadableStream({}, { highWaterMark: -1 }); } catch (err) { log.push(err instanceof RangeError); }
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["start 2","pull 2","pull 1","queued",true,"pull 1",1,"pull 1",2,3,"done",false,"boom","closed boom","source cancel why",null,true,true,true]"#
    );
}

#[test]
fn readable_streams_iterate_tee_and_come_from_iterables() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const s = ReadableStream.from([1, Promise.resolve(2), 3]);
        for await (const v of s) log.push(v);
        async function* gen() { try { yield "a"; yield "b"; yield "c"; } finally { log.push("gen done"); } }
        for await (const v of ReadableStream.from(gen())) { log.push(v); if (v === "b") break; }
        const [a, b] = new ReadableStream({ start(c) { c.enqueue("x"); c.enqueue("y"); c.close(); } }).tee();
        const all = async (st) => { const out = []; for await (const v of st) out.push(v); return out.join(""); };
        log.push(await all(a), await all(b));
        let reason;
        const [c1, c2] = new ReadableStream({ cancel(r) { reason = r; } }).tee();
        await Promise.all([c1.cancel("one"), c2.cancel("two")]);
        log.push(JSON.stringify(reason));
        const it = new ReadableStream({ start(c) { c.enqueue(1); }, cancel() { log.push("canceled"); } }).values({ preventCancel: false });
        log.push((await it.next()).value, JSON.stringify(await it.return("r")), JSON.stringify(await it.next()));
        log.push(typeof ReadableStream.prototype[Symbol.asyncIterator]);
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"[1,2,3,"a","b","gen done","xy","xy","[\"one\",\"two\"]","canceled",1,"{\"value\":\"r\",\"done\":true}","{\"done\":true}","function"]"#
    );
}

#[test]
fn readable_stream_async_iterator_preserves_concurrent_next_order() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        // Synchronous enqueue during pending next() must not clobber a newer ongoing promise.
        let ctrl;
        const s = new ReadableStream({ start(c) { ctrl = c; } });
        const it = s.values();
        const settled = [];
        const p1 = it.next().then((r) => { settled.push(r.value); return r; });
        const p2 = it.next().then((r) => { settled.push(r.value); return r; });
        ctrl.enqueue("first");
        const p3 = it.next().then((r) => { settled.push(r.value); return r; });
        ctrl.enqueue("second");
        ctrl.enqueue("third");
        ctrl.close();
        const p4 = it.next();
        const [r1, r2, r3, r4] = await Promise.all([p1, p2, p3, p4]);

        // Re-entrant next() called synchronously inside pull() must also stay ordered.
        let rit;
        let rp2;
        let n = 0;
        const rs = new ReadableStream({
            pull(c) {
                n++;
                if (n === 1) rp2 = rit.next();
                if (n <= 3) c.enqueue(`p${n}`);
                else c.close();
            },
        }, { highWaterMark: 0 });
        await Promise.resolve();
        rit = rs.values();
        const rp1 = rit.next();
        const rp3 = rit.next();
        const [rr1, rr2, rr3] = await Promise.all([rp1, rp2, rp3]);

        return {
            values: [r1.value, r2.value, r3.value],
            settled,
            r4: [r4.value === undefined, r4.done],
            locked: s.locked,
            reentrant: [rr1.value, rr2.value, rr3.value],
        };
        "#,
    );
    assert_eq!(
        out,
        r#"{"values":["first","second","third"],"settled":["first","second","third"],"r4":[true,true],"locked":false,"reentrant":["p1","p2","p3"]}"#
    );
}

#[test]
fn readable_stream_async_iterator_orders_return_and_following_next() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        // next() -> return() -> next() with synchronous enqueue resolving the first read.
        let ctrl;
        let canceledWith = null;
        const s = new ReadableStream({
            start(c) { ctrl = c; },
            cancel(reason) { canceledWith = reason; },
        });
        const it = s.values();
        const p1 = it.next();
        const p2 = it.return("stop");
        ctrl.enqueue("first");
        const p3 = it.next();
        ctrl.enqueue("second");
        const [r1, r2, r3] = await Promise.all([p1, p2, p3]);

        // next() queued behind an async cancel() in return() must wait for return() to settle.
        let resolveCancel;
        const order = [];
        const s2 = new ReadableStream({
            start(c) { c.enqueue("a"); },
            cancel() { return new Promise((r) => { resolveCancel = r; }); },
        });
        const it2 = s2.values();
        const q1 = it2.return("bye").then((r) => { order.push(`return:${r.value}`); return r; });
        const q2 = it2.next().then((r) => { order.push(`next:${r.done}`); return r; });
        await Promise.resolve();
        order.push("before-resolve");
        resolveCancel();
        await Promise.all([q1, q2]);

        return {
            r1: [r1.value, r1.done],
            r2: [r2.value, r2.done],
            r3: [r3.value === undefined, r3.done],
            canceledWith,
            locked: s.locked,
            order,
        };
        "#,
    );
    assert_eq!(
        out,
        r#"{"r1":["first",false],"r2":["stop",true],"r3":[true,true],"canceledWith":"stop","locked":false,"order":["before-resolve","return:bye","next:true"]}"#
    );
}

#[test]
fn readable_stream_async_iterator_clears_ongoing_on_rejection() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];

        // Single pending next() rejected by controller.error(), followed by next() and return().
        let c1;
        const s1 = new ReadableStream({ start(c) { c1 = c; } });
        const it1 = s1.values();
        const e1 = it1.next();
        c1.error(new Error("boom1"));
        try { await e1; log.push("no-reject"); } catch (e) { log.push(e.message); }
        const after1 = await it1.next();
        const ret1 = await it1.return("done1");
        log.push([after1.value === undefined, after1.done, ret1.value, ret1.done, s1.locked]);

        // Concurrent next() calls when controller.error() fires synchronously:
        // p2 must settle before p3, and subsequent calls after settlement must not stall.
        let c2;
        const s2 = new ReadableStream({ start(c) { c2 = c; } });
        const it2 = s2.values();
        const errOrder = [];
        const p1 = it2.next().catch((e) => { errOrder.push(`p1:${e.message}`); return e.message; });
        const p2 = it2.next().then((r) => { errOrder.push(`p2:${r.done}`); return r; });
        c2.error(new Error("boom2"));
        const p3 = it2.next().then((r) => { errOrder.push(`p3:${r.done}`); return r; });
        const [e2, r2, r3] = await Promise.all([p1, p2, p3]);
        const r4 = await it2.next();
        log.push(e2, errOrder, [r2.value === undefined, r2.done, r3.value === undefined, r3.done, r4.done, s2.locked]);

        // Rejection from cancel() inside return() still clears ongoing for subsequent calls.
        const s3 = new ReadableStream({
            cancel() { return Promise.reject(new Error("cancel-fail")); },
        });
        const it3 = s3.values();
        try { await it3.return("x"); log.push("no-reject"); } catch (e) { log.push(e.message); }
        const after3 = await it3.next();
        log.push([after3.value === undefined, after3.done, s3.locked]);

        // Pre-errored stream rejects first next() synchronously and settles subsequent calls cleanly.
        const s4 = new ReadableStream({ start(c) { c.error(new Error("pre-err")); } });
        const it4 = s4.values();
        try { await it4.next(); log.push("no-reject"); } catch (e) { log.push(e.message); }
        const after4 = await it4.next();
        log.push([after4.value === undefined, after4.done, s4.locked]);

        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["boom1",[true,true,"done1",true,false],"boom2",["p1:boom2","p2:true","p3:true"],[true,true,true,true,true,false],"cancel-fail",[true,true,false],"pre-err",[true,true,false]]"#
    );
}

#[test]
fn readable_stream_async_iterator_ongoing_does_not_leak() {
    let host = Host::new().unwrap();
    let workload = r#"(() => {
        // Settled chain (concurrent next + return).
        let ctrl;
        const s1 = new ReadableStream({ start(c) { ctrl = c; } });
        const it1 = s1.values();
        const p1 = it1.next();
        const p2 = it1.next();
        ctrl.enqueue("a");
        const p3 = it1.return("end");
        ctrl.enqueue("b");
        void Promise.all([p1, p2, p3]);

        // Unsettled cycle: iterator -> ongoing -> promise -> clear closure -> iterator.
        const s2 = new ReadableStream({});
        const it2 = s2.values();
        void it2.next();
        void it2.next();

        // Rejected chain.
        let c3;
        const s3 = new ReadableStream({ start(c) { c3 = c; } });
        const it3 = s3.values();
        it3.next().catch(() => {});
        it3.next().catch(() => {});
        c3.error(new Error("e"));
    })();"#;
    host.eval_source(workload).unwrap();
    host.run_jobs();
    host.collect_garbage();
    let before = host.object_count();
    for _ in 0..20 {
        host.eval_source(workload).unwrap();
        host.run_jobs();
    }
    host.collect_garbage();
    let after = host.object_count();
    assert!(after - before <= 4 * 20 + 4, "{before} -> {after} objects");
}

#[test]
fn byte_streams_fill_byob_reads() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        // A source answering BYOB requests.
        let i = 0;
        const s = new ReadableStream({
            type: "bytes",
            autoAllocateChunkSize: 4,
            pull(c) {
                const req = c.byobRequest;
                if (i >= 3) { c.close(); if (req) req.respond(0); return; }
                const v = req.view;
                v[0] = 10 + i; v[1] = 20 + i;
                req.respond(2);
                i++;
            },
        });
        const r = s.getReader({ mode: "byob" });
        let res = await r.read(new Uint8Array(8));
        log.push(Array.from(res.value).join(), res.value.buffer.byteLength, res.done);
        res = await r.read(new Uint16Array(2), { min: 1 });
        log.push(res.value.constructor.name, res.value.length);
        r.releaseLock();
        // The auto-allocated buffer for a default reader.
        const d = s.getReader();
        res = await d.read();
        log.push(Array.from(res.value).join());
        res = await d.read();
        log.push(res.done);
        // Enqueued chunks: transferred, and readable with either reader.
        const chunk = new Uint8Array([1, 2, 3, 4, 5]);
        const q = new ReadableStream({ type: "bytes", start(c) { c.enqueue(chunk); c.close(); } });
        log.push(chunk.byteLength);
        const br = q.getReader({ mode: "byob" });
        res = await br.read(new Uint8Array(3));
        log.push(Array.from(res.value).join());
        res = await br.read(new Uint8Array(3));
        log.push(Array.from(res.value).join());
        res = await br.read(new Uint8Array(3));
        log.push(res.done, res.value.byteLength);
        // A byte tee: both branches, and BYOB on a branch.
        const [t1, t2] = new ReadableStream({ type: "bytes", start(c) { c.enqueue(new Uint8Array([7, 8])); c.close(); } }).tee();
        const tr = t1.getReader({ mode: "byob" });
        res = await tr.read(new Uint8Array(4));
        log.push(Array.from(res.value).join());
        res = await t2.getReader().read();
        log.push(Array.from(res.value).join());
        try { new ReadableStream().getReader({ mode: "byob" }); } catch (e) { log.push(e instanceof TypeError); }
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["10,20",8,false,"Uint16Array",1,"12,22",true,0,"1,2,3","4,5",true,0,"7,8","7,8",true]"#
    );
}

/// The sizes a byte stream takes are `[EnforceRange]`: one out of range is a
/// `TypeError`, and a buffer that cannot be allocated rejects the read.
#[test]
fn byte_streams_refuse_sizes_out_of_range() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        for (const autoAllocateChunkSize of [1e20, Infinity, NaN, -1, 0, 2 ** 40]) {
            try {
                await new ReadableStream({ type: "bytes", autoAllocateChunkSize }).getReader().read();
                log.push("read");
            } catch (e) { log.push(e.name); }
        }
        // `respond` with a byte already written: the sum must not wrap.
        let pulls = 0;
        const s = new ReadableStream({
            type: "bytes",
            pull(c) {
                if (++pulls === 2) {
                    for (const n of [2 ** 64, 2 ** 53 - 1, 4]) {
                        try { c.byobRequest.respond(n); log.push("responded"); } catch (e) { log.push(e.name); }
                    }
                }
                c.byobRequest.view[0] = pulls;
                c.byobRequest.respond(1);
            },
        });
        const res = await s.getReader({ mode: "byob" }).read(new Uint8Array(4), { min: 2 });
        log.push(res.value.join());
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["TypeError","TypeError","TypeError","TypeError","TypeError","RangeError","TypeError","RangeError","RangeError","1,2"]"#
    );
}

/// A DataView's buffer, offset and length are the engine's, whatever
/// properties of those names the app defines.
#[test]
fn byte_streams_read_views_as_the_engine_has_them() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const far = { get: () => 2 ** 60, configurable: true };
        const real = new DataView(new Uint8Array([9, 1, 2, 9]).buffer, 1, 2);
        Object.defineProperty(real, "byteLength", far);
        Object.defineProperty(real.buffer, "detached", { value: true });
        Object.defineProperty(DataView.prototype, "byteOffset", far);
        const fake = Object.create(DataView.prototype, {
            buffer: { value: new ArrayBuffer(8) }, byteLength: { value: 2 ** 60 },
        });
        const s = new ReadableStream({
            type: "bytes",
            start(c) {
                try { c.enqueue(fake); log.push("enqueued"); } catch (e) { log.push(e.name); }
                c.enqueue(real);
                c.close();
            },
        });
        const res = await s.getReader().read();
        log.push(res.value.join());
        return log;
        "#,
    );
    assert_eq!(out, r#"["TypeError","1,2"]"#);
}

/// A body read whole is held to the VM's heap limit while it gathers in
/// Rust memory: a stream may give the same small chunk without end.
#[test]
fn reading_a_whole_body_stops_at_the_heap_limit() {
    let host = Host::with_options(HostOptions {
        limits: Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        },
        ..HostOptions::default()
    })
    .unwrap();
    let out = run_async(
        &host,
        r#"
        const chunk = new Uint8Array(1 << 20);
        let pulled = 0, cancelled = null;
        const body = new ReadableStream({
            pull(c) { if (++pulled > 40) c.close(); else c.enqueue(chunk); },
            cancel(e) { cancelled = e.name; },
        });
        const log = [];
        try { await new Response(body).arrayBuffer(); log.push("read"); } catch (e) { log.push(e.name); }
        log.push(pulled < 40, cancelled);
        const small = new ReadableStream({ start(c) { c.enqueue(new Uint8Array(3)); c.close(); } });
        log.push((await new Response(small).bytes()).length);
        return log;
        "#,
    );
    assert_eq!(out, r#"["RangeError",true,"RangeError",3]"#);
}

#[test]
fn writable_streams_queue_writes_with_backpressure() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        let release;
        const s = new WritableStream({
            start(c) { log.push("start"); },
            write(chunk, c) { log.push(`write ${chunk}`); return chunk === 1 ? new Promise((r) => { release = r; }) : undefined; },
            close() { log.push("close"); },
            abort(r) { log.push(`abort ${r}`); },
        }, { highWaterMark: 1 });
        const w = s.getWriter();
        log.push(w.desiredSize);
        const p1 = w.write(1);
        const p2 = w.write(2);
        log.push(w.desiredSize);
        await null; await null;
        release();
        await Promise.all([p1, p2]);
        await w.ready;
        log.push(w.desiredSize);
        await w.close();
        try { await w.write(3); } catch (e) { log.push(e instanceof TypeError); }
        // Abort: the sink's abort, the signal, and rejected writes.
        let signal;
        const a = new WritableStream({ start(c) { signal = c.signal; }, write() { return new Promise(() => {}); }, abort(r) { log.push(`sink abort ${r}`); } });
        const aw = a.getWriter();
        await aw.abort("stop");
        log.push(signal.aborted, signal.reason);
        // A sink error.
        const bad = new WritableStream({ write() { throw new Error("sink"); } });
        const bw = bad.getWriter();
        try { await bw.write(1); } catch (e) { log.push(e.message); }
        try { await bw.closed; } catch (e) { log.push(`closed ${e.message}`); }
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["start",1,-1,"write 1","write 2",1,"close",true,"sink abort stop",true,"stop","sink","closed sink"]"#
    );
}

#[test]
fn pipes_and_transforms_carry_chunks_and_errors() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const chunks = [];
        const src = () => new ReadableStream({ start(c) { ["a", "b", "c"].forEach((x) => c.enqueue(x)); c.close(); } });
        const sink = () => new WritableStream({ write(c) { chunks.push(c); }, close() { chunks.push("|"); } });
        await src().pipeTo(sink());
        await src().pipeTo(sink(), { preventClose: true });
        log.push(chunks.join(""));
        const upper = new TransformStream({ transform(c, ctl) { ctl.enqueue(c.toUpperCase()); }, flush(ctl) { ctl.enqueue("!"); } });
        const out = [];
        for await (const v of src().pipeThrough(upper)) out.push(v);
        log.push(out.join(""));
        const id = [];
        for await (const v of src().pipeThrough(new TransformStream())) id.push(v);
        log.push(id.join(""));
        // An error in the source aborts the destination.
        const failing = new ReadableStream({ pull(c) { c.error(new Error("src")); } });
        let aborted;
        try { await failing.pipeTo(new WritableStream({ abort(r) { aborted = r.message; } })); } catch (e) { log.push(`pipe ${e.message} ${aborted}`); }
        // A signal stops the pipe and cancels the source.
        const ac = new AbortController();
        let canceled;
        const endless = new ReadableStream({ pull(c) { c.enqueue(1); }, cancel(r) { canceled = r.name; } }, { highWaterMark: 0 });
        const p = endless.pipeTo(new WritableStream({ write() { return new Promise((r) => setTimeout(r, 0)); } }), { signal: ac.signal });
        ac.abort();
        try { await p; } catch (e) { log.push(`${e.name} ${canceled}`); }
        // Terminate closes the readable side.
        const t = new TransformStream({ start(ctl) { ctl.enqueue(1); ctl.terminate(); } });
        const r = t.readable.getReader();
        log.push((await r.read()).value, (await r.read()).done);
        // Text streams across chunk boundaries.
        const bytes = new TextEncoder().encode("héllo 👋");
        const parts = new ReadableStream({ start(c) { for (const b of bytes) c.enqueue(new Uint8Array([b])); c.close(); } });
        let text = "";
        for await (const s of parts.pipeThrough(new TextDecoderStream())) text += s;
        log.push(text);
        const enc = new TextEncoderStream();
        const ew = enc.writable.getWriter();
        ew.write("\uD83D"); ew.write("\uDC4B!"); ew.close();
        const er = enc.readable.getReader();
        const got = [];
        for (;;) { const { value, done } = await er.read(); if (done) break; got.push(...value); }
        log.push(new TextDecoder().decode(new Uint8Array(got)), enc.encoding);
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["abc|abc","ABC!","abc","pipe src src","AbortError AbortError",1,true,"héllo 👋","👋!","utf-8"]"#
    );
}

#[test]
fn text_encoder_stream_preserves_surrogate_across_empty_chunks() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const encode = async (chunks) => {
            const enc = new TextEncoderStream();
            const w = enc.writable.getWriter();
            for (const c of chunks) w.write(c);
            w.close();
            const r = enc.readable.getReader();
            const got = [];
            for (;;) {
                const { value, done } = await r.read();
                if (done) break;
                got.push(...value);
            }
            return got;
        };
        return [
            await encode(["\uD83D", "", "", "\uDE00"]),
            await encode(["\uD83D", ""]),
            await encode(["\uD83D", "", "a"]),
            await encode(["\uD83D", "", "\uD83D", "\uDE00"]),
        ];
        "#,
    );
    assert_eq!(
        out,
        "[[240,159,152,128],[239,191,189],[239,191,189,97],[239,191,189,240,159,152,128]]"
    );
}

#[test]
fn blobs_files_and_form_data() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const b = new Blob(["héllo", new Uint8Array([33]), new Blob([" x"])], { type: "Text/Plain" });
        log.push(b.size, b.type, await b.text(), await b.slice(-2).text(), b.slice(1, 3, "a/b").type);
        log.push(Array.from(await b.slice(0, 2).bytes()).join(), (await b.arrayBuffer()).byteLength);
        let streamed = "";
        for await (const c of b.stream().pipeThrough(new TextDecoderStream())) streamed += c;
        log.push(streamed);
        const f = new File(["data"], "a.txt", { type: "text/plain", lastModified: 42 });
        log.push(f.name, f.lastModified, f.size, f instanceof Blob, Object.prototype.toString.call(f));
        const fd = new FormData();
        fd.append("k", "v1");
        fd.append("k", "v2");
        fd.append("file", new Blob(["z"]), "z.bin");
        fd.set("s", 1);
        log.push(fd.getAll("k").join(), fd.get("file").name, fd.get("file") instanceof File, fd.get("s"), fd.has("x"));
        fd.delete("k");
        log.push([...fd.keys()].join(), [...fd].length);
        const url = URL.createObjectURL(b);
        log.push(url.startsWith("blob:"));
        URL.revokeObjectURL(url);
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"[9,"text/plain","héllo! x"," x","a/b","104,195",9,"héllo! x","a.txt",42,4,true,"[object File]","v1,v2","z.bin",true,"1",false,"file,s",2,true]"#
    );
}

#[test]
fn blob_text_strips_leading_utf8_bom() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const bom = new Blob([new Uint8Array([0xEF, 0xBB, 0xBF, 0x68, 0x69])]);
        const doubleBom = await new Blob(["\uFEFF\uFEFFhi"]).text();
        const file = new File([new Uint8Array([0xEF, 0xBB, 0xBF, 0x68, 0x69])], "bom.txt");
        const sliced = new Blob(["xx\uFEFFhi"]).slice(2);
        return [
            await bom.text(),
            doubleBom === "\uFEFFhi",
            Array.from(doubleBom, (c) => c.codePointAt(0)),
            await new Blob([new Uint8Array([0xEF, 0xBB, 0xBF])]).text(),
            await new Blob(["a\uFEFFb"]).text() === "a\uFEFFb",
            JSON.parse(await new Blob(['\uFEFF{"a":1}']).text()).a,
            await file.text(),
            await sliced.text(),
            bom.size,
            Array.from(await bom.bytes()),
            (await bom.arrayBuffer()).byteLength,
        ];
        "#,
    );
    assert_eq!(
        out,
        r#"["hi",true,[65279,104,105],"",true,1,"hi","hi",5,[239,187,191,104,105],5]"#
    );
}

#[test]
fn file_last_modified_converts_as_long_long() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];

        // Blob must not read options.lastModified (neither trigger getter nor throw).
        let blobTouched = false;
        const blobOrder = [];
        const b = new Blob(["ok"], {
            get endings() { blobOrder.push("endings"); return "transparent"; },
            get lastModified() { blobTouched = true; throw new Error("Blob must ignore lastModified"); },
            get type() { blobOrder.push("type"); return "Text/Plain"; },
        });
        log.push(blobTouched, b.type, blobOrder);

        // File reads BlobPropertyBag members then FilePropertyBag.lastModified.
        const fileOrder = [];
        const ordered = new File([], "o.txt", {
            get endings() { fileOrder.push("endings"); return "transparent"; },
            get lastModified() { fileOrder.push("lastModified"); return 7; },
            get type() { fileOrder.push("type"); return "text/plain"; },
        });
        log.push(ordered.lastModified, fileOrder);

        // Omitted or undefined lastModified defaults to current timestamp.
        const now = Date.now();
        for (const opts of [undefined, null, {}, { lastModified: undefined }]) {
            const lm = new File([], "a", opts).lastModified;
            log.push(Number.isInteger(lm) && Math.abs(lm - now) < 60_000);
        }

        // Non-finite, zero, -0, null, and fractional values that truncate to 0 become +0.
        const isPosZero = (v) => Object.is(new File([], "a", { lastModified: v }).lastModified, 0);
        for (const v of [NaN, Infinity, -Infinity, -0, 0, null, false, "", "abc", 0.9, -0.9]) {
            log.push(isPosZero(v));
        }

        // Truncation toward zero and ToNumber conversions.
        const lmOf = (v) => new File([], "a", { lastModified: v }).lastModified;
        log.push(
            lmOf(1234.9),
            lmOf(-1234.9),
            lmOf(true),
            lmOf(" -42.9 "),
            lmOf({ valueOf() { return 567.8; } }),
            lmOf(new Date(1700000000123)),
        );

        // Non-convertible values still throw TypeError via ToNumber.
        const throwsTypeError = (v) => {
            try {
                new File([], "a", { lastModified: v });
                return false;
            } catch (e) {
                return e instanceof TypeError;
            }
        };
        log.push(throwsTypeError(Symbol("x")), throwsTypeError(1n));

        // Large finite values wrap modulo 2^64 into signed 64-bit range.
        const wrapCases = [
            [2 ** 63 - 1024, 2 ** 63 - 1024],
            [2 ** 63, -(2 ** 63)],
            [-(2 ** 63), -(2 ** 63)],
            [2 ** 63 + 2048, -(2 ** 63 - 2048)],
            [-(2 ** 63 + 2048), 2 ** 63 - 2048],
            [2 ** 64 - 2048, -2048],
            [-(2 ** 64 - 2048), 2048],
            [2 ** 64, 0],
            [-(2 ** 64), 0],
            [2 ** 64 + 4096, 4096],
            [-(2 ** 64 + 4096), -4096],
            [1e20, Number(BigInt.asIntN(64, BigInt(1e20)))],
            [-1e20, Number(BigInt.asIntN(64, BigInt(-1e20)))],
            [1e300, 0],
        ];
        log.push(wrapCases.every(([input, expected]) => Object.is(lmOf(input), expected)));

        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"[false,"text/plain",["endings","type"],"#,
            r#"7,["endings","type","lastModified"],"#,
            r#"true,true,true,true,"#,
            r#"true,true,true,true,true,true,true,true,true,true,true,"#,
            r#"1234,-1234,1,-42,567,1700000000123,"#,
            r#"true,true,"#,
            r#"true]"#,
        )
    );
}

#[test]
fn revoke_object_url_strips_fragment() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const status = async (url) => {
            try {
                return `ok:${await (await fetch(url)).text()}`;
            } catch (e) {
                return `err:${e instanceof TypeError}`;
            }
        };

        const log = [];
        const u1 = URL.createObjectURL(new Blob(["frag"], { type: "text/plain" }));
        const u2 = URL.createObjectURL(new Blob(["empty-frag"], { type: "text/plain" }));
        const keep = URL.createObjectURL(new Blob(["keep"], { type: "text/plain" }));

        // Before revoke: fragment lookups match the blob, query lookups do not.
        log.push(await status(`${u1}#frag`), await status(`${u1}#`), await status(`${u1}?other`));

        // Query strings are not fragments and must not revoke the base blob URL.
        URL.revokeObjectURL(`${u1}?other`);
        URL.revokeObjectURL(`${u1}?other#frag`);
        log.push(await status(u1));

        // Revoking with a `#fragment` revokes the underlying blob URL.
        URL.revokeObjectURL(`${u1}#frag`);
        log.push(await status(u1), await status(`${u1}#frag`), await status(`${u1}#`));

        // Revoking with an empty `#` fragment also revokes the underlying blob URL.
        log.push(await status(`${u2}#`));
        URL.revokeObjectURL(`${u2}#`);
        log.push(await status(u2), await status(`${u2}#`), await status(`${u2}#other`));

        // Re-revoking and revoking unknown/non-blob URLs are safe no-ops; unrelated blobs stay live.
        URL.revokeObjectURL(`${u1}#frag`);
        URL.revokeObjectURL(u1);
        URL.revokeObjectURL("blob:nsh://app/unknown#frag");
        URL.revokeObjectURL("not-a-url#frag");
        log.push(await status(keep));
        URL.revokeObjectURL(keep);
        log.push(await status(keep));

        return log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"["ok:frag","ok:frag","err:true","#,
            r#""ok:frag","#,
            r#""err:true","err:true","err:true","#,
            r#""ok:empty-frag","#,
            r#""err:true","err:true","err:true","#,
            r#""ok:keep","err:true"]"#
        )
    );
}

#[test]
fn queuing_strategies_size_chunks() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const b = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
        const c = new CountQueuingStrategy({ highWaterMark: 2 });
        globalThis.out = [b.highWaterMark, b.size(new Uint8Array(5)), c.size("x"), b.size === new ByteLengthQueuingStrategy({ highWaterMark: 1 }).size];
        "#,
    );
    assert_eq!(out, "[16,5,1,true]");
}

/// The web objects of a workload are all collected: values held natively
/// are marked for the cycle collector and freed with their owners.
#[test]
fn web_objects_do_not_leak() {
    let host = Host::new().unwrap();
    // In a function: the module each evaluation keeps would hold
    // top-level bindings.
    let workload = r#"(() => {
        const c = new AbortController();
        const t = new EventTarget();
        t.addEventListener("x", () => {}, { signal: AbortSignal.any([c.signal]) });
        t.dispatchEvent(new CustomEvent("x", { detail: {} }));
        const u = new URL("https://e.com/?a=1"); u.searchParams.append("b", "2");
        new TextDecoder().decode(new TextEncoder().encode("x"));
        const fd = new FormData(); fd.append("f", new Blob(["x"]), "f");
        const [a, b] = new ReadableStream({ start(k) { k.enqueue("v"); k.close(); } }).tee();
        const bytes = new ReadableStream({ type: "bytes", start(k) { k.enqueue(new Uint8Array([1])); k.close(); } });
        void new Response(new ReadableStream()).text();
        (async () => {
            for await (const _ of a) {}
            await b.pipeThrough(new TransformStream()).pipeTo(new WritableStream());
            const r = bytes.getReader({ mode: "byob" });
            await r.read(new Uint8Array(4));
            await new Blob(["y"]).stream().pipeThrough(new TextDecoderStream()).getReader().read();
            await new Response(new Blob(["z"]).stream()).bytes();
            c.abort();
        })();
    })();"#;
    // Warm up (classes, prototypes and caches are made once).
    host.eval_source(workload).unwrap();
    host.run_jobs();
    host.collect_garbage();
    let before = host.object_count();
    for _ in 0..20 {
        host.eval_source(workload).unwrap();
        host.run_jobs();
    }
    host.collect_garbage();
    let after = host.object_count();
    // The modules themselves: 4 objects each.
    assert!(after - before <= 4 * 20 + 4, "{before} -> {after} objects");
}

fn take(host: &Host) -> Vec<(u32, FetchOp)> {
    let mut queue = NetworkQueue::default();
    host.take_network(&mut queue);
    queue.ops
}

fn head(status: u16, headers: &[(&str, &str)]) -> HttpHead {
    HttpHead {
        status,
        status_text: String::new(),
        url: "https://example.com/".into(),
        redirected: false,
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
    }
}

fn read_out(host: &Host) -> String {
    host.run_jobs();
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    output(host)
}

#[test]
fn response_bodies_stream_with_back_pressure() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        fetch("https://example.com/stream").then(async (r) => {
            out.push(r.status, r.headers.get("x-a"), r.bodyUsed);
            try { r.headers.set("x", "y"); } catch (e) { out.push("immutable"); }
            const reader = r.body.getReader();
            for (;;) {
                const { value, done } = await reader.read();
                if (done) break;
                out.push(value.length);
            }
            out.push(r.bodyUsed);
        });
        "#,
    )
    .unwrap();
    let ops = take(&host);
    let FetchOp::Start(req) = &ops[0].1 else {
        panic!("{ops:?}")
    };
    assert!(req.headers.contains(&("accept".into(), "*/*".into())));
    let id = ops[0].0;
    host.fetch_event(id, FetchEvent::Head(head(200, &[("X-A", "1")])));
    host.run_jobs();
    // Chunks reach the reader as they arrive, before the end.
    host.fetch_event(id, FetchEvent::Data(vec![1; 10]));
    host.run_jobs();
    host.fetch_event(id, FetchEvent::Data(vec![2; 20]));
    host.run_jobs();
    host.eval_source(&(REPORT.to_owned() + "report(JSON.stringify(out));"))
        .unwrap();
    assert_eq!(output(&host), r#"[200,"1",false,"immutable",10,20]"#);
    host.fetch_event(id, FetchEvent::End);
    assert_eq!(read_out(&host), r#"[200,"1",false,"immutable",10,20,true]"#);

    // Unread: paused past the limit, resumed by a read.
    host.eval_source(r#"fetch("https://example.com/big").then((r) => { globalThis.big = r; });"#)
        .unwrap();
    let id = take(&host)[0].0;
    host.fetch_event(id, FetchEvent::Head(head(200, &[])));
    host.run_jobs();
    for _ in 0..20 {
        host.fetch_event(id, FetchEvent::Data(vec![0; 64 << 10]));
    }
    let ops = take(&host);
    assert_eq!(ops, vec![(id, FetchOp::Pause(true))]);
    host.eval_source(
        r#"(async () => { const r = big.body.getReader(); let n = 0; for (let i = 0; i < 20; i++) n += (await r.read()).value.length; globalThis.out = [n]; r.read(); })();"#,
    )
    .unwrap();
    host.run_jobs();
    assert_eq!(take(&host), vec![(id, FetchOp::Pause(false))]);
    assert_eq!(read_out(&host), "[1310720]");
}

#[test]
fn response_bodies_drain_thousands_of_queued_chunks() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        function start(c) {
            for (let i = 0; i < 5000; i++) c.enqueue(Uint8Array.of(65 + i % 2));
            c.close();
        }
        const text = await new Response(new ReadableStream({ start })).text();
        const bytes = await new Response(new ReadableStream({ type: "bytes", start })).bytes();
        return [text === "AB".repeat(2500), bytes.length, bytes.every((b, i) => b === 65 + i % 2)];
        "#,
    );
    assert_eq!(out, "[true,5000,true]");
}

#[test]
fn response_bodies_resume_after_queued_chunks_and_propagate_errors() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        let canceled;
        function read(finish) {
            return new Response(new ReadableStream({
                async start(c) {
                    c.enqueue(Uint8Array.of(0xe2));
                    await null;
                    c.enqueue(Uint8Array.of(0x82, 0xac));
                    finish(c);
                },
                cancel(reason) { canceled = reason; },
            })).text();
        }
        const log = [await read(c => c.close())];
        try { await read(c => c.enqueue(new Uint16Array([1]))); }
        catch (e) { log.push(e instanceof TypeError, e.message, e === canceled); }
        const reason = new Error("connection lost");
        try { await read(c => c.error(reason)); }
        catch (e) { log.push(e === reason); }
        return log;
        "#,
    );
    assert_eq!(
        out,
        r#"["€",true,"the body stream gave a chunk that is not a Uint8Array",true,true]"#
    );
}

#[test]
fn request_bodies_stream_chunk_by_chunk() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        try { new Request("https://e.com/", { method: "POST", body: new ReadableStream() }); } catch (e) { out.push(e instanceof TypeError); }
        let n = 0;
        const body = new ReadableStream({
            pull(c) { n++; if (n <= 2) c.enqueue(new TextEncoder().encode(`part${n}`)); else c.close(); },
        }, { highWaterMark: 0 });
        fetch("https://example.com/up", { method: "POST", body, duplex: "half" }).then((r) => out.push(r.status));
        "#,
    )
    .unwrap();
    let ops = take(&host);
    let (id, FetchOp::Start(req)) = &ops[0] else {
        panic!("{ops:?}")
    };
    assert_eq!(req.body, HttpBody::Stream);
    let id = *id;
    let mut sent = Vec::new();
    loop {
        host.fetch_event(id, FetchEvent::BodyWanted);
        host.run_jobs();
        match take(&host).pop() {
            Some((_, FetchOp::Send(b))) => sent.push(String::from_utf8(b).unwrap()),
            Some((_, FetchOp::Finish)) => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(sent, ["part1", "part2"]);
    host.fetch_event(id, FetchEvent::Head(head(201, &[])));
    host.fetch_event(id, FetchEvent::End);
    assert_eq!(read_out(&host), "[true,201]");
}

#[test]
fn invalid_upload_chunk_errors_the_response_and_cancels_the_upload() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        let canceled;
        const body = new ReadableStream({
            start(c) { c.enqueue(new Uint16Array([1])); },
            cancel(reason) { canceled = reason; },
        });
        fetch("https://example.com/up", { method: "POST", body, duplex: "half" })
            .then(r => r.text().catch(e => out.push(e instanceof TypeError, e === canceled)));
        "#,
    )
    .unwrap();
    let id = take(&host)[0].0;
    host.fetch_event(id, FetchEvent::Head(head(200, &[])));
    host.fetch_event(id, FetchEvent::BodyWanted);
    assert_eq!(take(&host), vec![(id, FetchOp::Cancel)]);
    assert_eq!(read_out(&host), "[true,true]");
}

#[test]
fn fetch_answers_locally_aborts_and_redirects() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        globalThis.out = [];
        (async () => {
            const d = await fetch("data:text/plain;base64,aGk=");
            out.push(await d.text(), d.headers.get("content-type"));
            const url = URL.createObjectURL(new Blob(["blob!"], { type: "text/x" }));
            const b = await fetch(url);
            out.push(await b.text(), b.headers.get("content-length"));
            try { await fetch("ftp://x/"); } catch (e) { out.push(e instanceof TypeError); }
        })();
        const early = new AbortController();
        fetch("https://example.com/early", { signal: early.signal }).catch((e) => out.push(`early ${e.name}`));
        early.abort();
        globalThis.late = new AbortController();
        fetch("https://example.com/late", { signal: late.signal }).then(async (r) => {
            try { await r.text(); } catch (e) { out.push(`late ${e.name}`); }
        });
        fetch("https://example.com/r", { redirect: "error" }).catch((e) => out.push(`redirect ${e instanceof TypeError}`));
        fetch("https://example.com/h", { method: "HEAD" }).then((r) => out.push(`head ${r.body}`));
        "#,
    )
    .unwrap();
    host.run_jobs();
    let ops = take(&host);
    // The early abort never reached the network.
    let starts: Vec<(u32, String, bool)> = ops
        .iter()
        .filter_map(|(id, op)| match op {
            FetchOp::Start(r) => Some((*id, r.url.clone(), r.follow_redirects)),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 3, "{ops:?}");
    let (late, redirect, head_id) = (starts[0].0, starts[1].0, starts[2].0);
    assert!(!starts[1].2, "redirect: error is not followed by the stack");
    host.fetch_event(late, FetchEvent::Head(head(200, &[])));
    host.run_jobs();
    host.eval_source("late.abort();").unwrap();
    host.fetch_event(redirect, FetchEvent::Head(head(302, &[("location", "/x")])));
    host.fetch_event(head_id, FetchEvent::Head(head(200, &[])));
    host.fetch_event(head_id, FetchEvent::End);
    let ops = take(&host);
    assert!(ops.contains(&(late, FetchOp::Cancel)), "{ops:?}");
    assert!(ops.contains(&(redirect, FetchOp::Cancel)), "{ops:?}");
    assert_eq!(
        read_out(&host),
        r#"["early AbortError","hi","text/plain","blob!","5",true,"late AbortError","redirect true","head null"]"#
    );
}

#[test]
fn fetch_hands_the_cache_mode_to_the_network() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        fetch("https://example.com/a");
        fetch("https://example.com/b", { cache: "no-store" });
        fetch(new Request("https://example.com/c", { cache: "reload" }));
        "#,
    )
    .unwrap();
    host.run_jobs();
    let caches: Vec<_> = take(&host)
        .into_iter()
        .filter_map(|(_, op)| match op {
            FetchOp::Start(r) => Some(r.cache),
            _ => None,
        })
        .collect();
    assert_eq!(
        caches,
        [HttpCache::Default, HttpCache::NoStore, HttpCache::Reload]
    );
}

#[test]
fn bodies_extract_and_consume_as_in_fetch() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const fd = new FormData();
        fd.append("a", "1\n2");
        fd.append("f", new Blob(["x"], { type: "text/plain" }), "f.txt");
        const req = new Request("https://e.com/", { method: "POST", body: fd });
        const ct = req.headers.get("content-type");
        log.push(ct.startsWith("multipart/form-data; boundary="));
        // A FormData body keeps its multipart type over a given one.
        const typed = new Request("https://e.com/", { method: "POST", body: fd, headers: { "content-type": "application/x-www-form-urlencoded" } });
        log.push(typed.headers.get("content-type").startsWith("multipart/form-data; boundary="));
        const back = await req.formData();
        log.push(back.get("a"), back.get("f").name, await back.get("f").text(), req.bodyUsed);
        try { await req.text(); } catch (e) { log.push(e instanceof TypeError); }
        const p = new Request("https://e.com/", { method: "POST", body: new URLSearchParams({ q: "a b" }) });
        log.push(p.headers.get("content-type"), await p.text());
        log.push(new Request("https://e.com/", { method: "post", body: "s" }).method);
        try { new Request("https://e.com/", { body: "x" }); } catch (e) { log.push(e instanceof TypeError); }
        const r = new Response(JSON.stringify({ k: [1] }), { status: 201, headers: { "X-Y": "z" } });
        const c = r.clone();
        log.push((await r.json()).k[0], await c.text(), r.ok, r.status, r.headers.get("x-y"), r.type);
        const j = Response.json({ a: 1 }, { status: 202 });
        log.push(j.headers.get("content-type"), j.status, await j.text());
        const rd = Response.redirect("https://e.com/next", 307);
        log.push(rd.status, rd.headers.get("location"));
        const e = Response.error();
        log.push(e.type, e.status);
        try { new Response("x", { status: 204 }); } catch (err) { log.push(err instanceof TypeError); }
        try { new Response(null, { status: 99 }); } catch (err) { log.push(err instanceof RangeError); }
        const bl = await new Response(new Uint8Array([104, 105]), { headers: { "content-type": "Text/Plain" } }).blob();
        log.push(bl.type, await bl.text());
        const form = await new Response("x=1&y=%202", { headers: { "content-type": "application/x-www-form-urlencoded" } }).formData();
        log.push(form.get("y"));
        const qform = await new Response("?e=5", { headers: { "content-type": "application/x-www-form-urlencoded" } }).formData();
        log.push(qform.get("?e"));
        const h = new Headers([["Set-Cookie", "a=1"], ["set-cookie", "b=2"], ["B", "2"], ["a", " 1 "]]);
        h.append("b", "3");
        log.push([...h].map(([k, v]) => `${k}=${v}`).join("|"), h.getSetCookie().join(","));
        try { h.append("bad name", "x"); } catch (err) { log.push(err instanceof TypeError); }
        const streamed = new Response(new ReadableStream({ start(k) { k.enqueue(new Uint8Array([1, 2])); k.close(); } }));
        log.push((await streamed.arrayBuffer()).byteLength);
        return log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"[true,true,"1\r\n2","f.txt","x",true,true,"application/x-www-form-urlencoded;charset=UTF-8","q=a+b","POST",true,"#,
            r#"1,"{\"k\":[1]}",true,201,"z","default","application/json",202,"{\"a\":1}",307,"https://e.com/next","error",0,true,true,"#,
            r#""text/plain","hi"," 2","5","a=1|b=2, 3|set-cookie=a=1|set-cookie=b=2","a=1,b=2",true,2]"#
        )
    );
}

#[test]
fn response_json_reads_init_headers_once() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        // Single-pass iterators must not be exhausted by a second probe.
        const fromMap = Response.json(
            { ok: 1 },
            { headers: new Map([["content-type", "application/problem+json"]]).entries() },
        );
        log.push(fromMap.headers.get("content-type"));

        const fromHeadersIter = Response.json(
            { ok: 1 },
            { headers: new Headers({ "Content-Type": "application/vnd.api+json" }).entries() },
        );
        log.push(fromHeadersIter.headers.get("content-type"));

        let genCalls = 0;
        function* headerGen() {
            genCalls++;
            yield ["CONTENT-TYPE", "application/ld+json"];
            yield ["X-Gen", "yes"];
        }
        const fromGen = Response.json({ ok: 1 }, { headers: headerGen() });
        log.push(genCalls, fromGen.headers.get("content-type"), fromGen.headers.get("x-gen"));

        // An init.headers getter must be invoked exactly once.
        let reads = 0;
        const fromGetter = Response.json({ ok: 1 }, {
            get headers() {
                reads++;
                return { "x-a": "1" };
            },
        });
        log.push(reads, fromGetter.headers.get("content-type"), fromGetter.headers.get("x-a"));

        // Regression guards: omitted/undefined/null init, explicit plain object, and non-object init.
        log.push(Response.json({ ok: 1 }).headers.get("content-type"));
        log.push(Response.json({ ok: 1 }, undefined).headers.get("content-type"));
        log.push(Response.json({ ok: 1 }, null).headers.get("content-type"));
        log.push(
            Response.json({ ok: 1 }, { headers: { "Content-Type": "application/problem+json" } })
                .headers.get("content-type"),
        );
        try {
            Response.json({ ok: 1 }, 42);
            log.push("no throw");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        globalThis.out = log;
        "#,
    );
    assert_eq!(
        out,
        concat!(
            r#"["application/problem+json","application/vnd.api+json","#,
            r#"1,"application/ld+json","yes","#,
            r#"1,"application/json","1","#,
            r#""application/json","application/json","application/json","application/problem+json",true]"#,
        )
    );
}

#[test]
fn request_and_fetch_reject_locked_inherited_body() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const dec = new TextDecoder();
        const readAll = async (reader) => {
            let text = "";
            for (;;) {
                const { value, done } = await reader.read();
                if (done) break;
                text += dec.decode(value, { stream: true });
            }
            return text + dec.decode();
        };

        // 1. Bytes-backed Request locked by a reader (unread).
        const req = new Request("https://example.com/locked", { method: "POST", body: "hello" });
        const origStream = req.body;
        const reader = origStream.getReader();
        log.push(req.bodyUsed, origStream.locked);

        // Inheriting a locked body must throw/reject TypeError without disturbing or stealing it.
        for (const call of [
            () => new Request(req),
            () => new Request(req, {}),
            () => new Request(req, { body: undefined }),
            () => new Request(req, { body: null }),
        ]) {
            try {
                call();
                log.push("no throw");
            } catch (e) {
                log.push(e instanceof TypeError);
            }
        }
        for (const p of [fetch(req), fetch(req, { body: null })]) {
            try {
                await p;
                log.push("no reject");
            } catch (e) {
                log.push(e instanceof TypeError);
            }
        }
        log.push(req.bodyUsed, req.body === origStream, req.body.locked);

        // Replacing the body in init must still succeed and leave the locked input untouched.
        const replacedWithMethod = new Request(req, { method: "POST", body: "new" });
        const replacedKeepMethod = new Request(req, { body: "replaced" });
        const replacedEmpty = new Request(req, { body: "" });
        log.push(
            await replacedWithMethod.text(),
            replacedKeepMethod.method,
            await replacedKeepMethod.text(),
            await replacedEmpty.text(),
            req.bodyUsed,
            req.body === origStream,
        );

        // The existing reader still reads the original body intact.
        log.push(await readAll(reader), req.bodyUsed);

        // 2. Local data: Request with a locked body must also reject in fetch(),
        //    while replacing init.body still succeeds without touching the locked body.
        const dataReq = new Request("data:text/plain,ok", { method: "POST", body: "secret" });
        const dataReader = dataReq.body.getReader();
        try {
            await fetch(dataReq);
            log.push("no reject");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        const dataReplaced = await fetch(dataReq, { body: "override" });
        log.push(await dataReplaced.text(), dataReq.bodyUsed, await readAll(dataReader), dataReq.bodyUsed);

        // 3. Stream-backed Request with a locked body.
        const stream = new ReadableStream({
            start(c) {
                c.enqueue(new TextEncoder().encode("streamed"));
                c.close();
            },
        });
        const streamReq = new Request("https://example.com/stream", {
            method: "POST",
            body: stream,
            duplex: "half",
        });
        const streamReader = streamReq.body.getReader();
        log.push(streamReq.bodyUsed);
        try {
            new Request(streamReq);
            log.push("no throw");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        try {
            await fetch(streamReq);
            log.push("no reject");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        log.push(streamReq.bodyUsed, streamReq.body === stream, await readAll(streamReader), streamReq.bodyUsed);

        // 4. BYOB reader lock on a byte-stream Request body also blocks inheritance.
        const byobReq = new Request("https://example.com/byob", { method: "POST", body: "byob" });
        const byobReader = byobReq.body.getReader({ mode: "byob" });
        try {
            new Request(byobReq);
            log.push("no throw");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        log.push(byobReq.bodyUsed, dec.decode((await byobReader.read(new Uint8Array(8))).value), byobReq.bodyUsed);

        // 5. Releasing a lock without reading leaves the body usable again.
        const unlockedReq = new Request("https://example.com/released", { method: "POST", body: "released" });
        unlockedReq.body.getReader().releaseLock();
        log.push(unlockedReq.bodyUsed, unlockedReq.body.locked);
        const fromUnlocked = new Request(unlockedReq);
        log.push(unlockedReq.bodyUsed, await fromUnlocked.text());

        // 6. init.body: null does not clear inputBody (Fetch Standard §5.4).
        const keepReq = new Request("https://example.com/keep", { method: "POST", body: "keep" });
        try {
            new Request(keepReq, { method: "GET", body: null });
            log.push("no throw");
        } catch (e) {
            log.push(e instanceof TypeError);
        }
        log.push(keepReq.bodyUsed);
        const fromNullInit = new Request(keepReq, { body: null });
        log.push(keepReq.bodyUsed, await fromNullInit.text());

        return log;
        "#,
    );
    assert!(
        take(&host).is_empty(),
        "rejected fetches must not reach the network"
    );
    assert_eq!(
        out,
        concat!(
            r#"[false,true,"#,
            r#"true,true,true,true,"#,
            r#"true,true,"#,
            r#"false,true,true,"#,
            r#""new","POST","replaced","",false,true,"#,
            r#""hello",true,"#,
            r#"true,"ok",false,"secret",true,"#,
            r#"false,true,true,false,true,"streamed",true,"#,
            r#"true,false,"byob",true,"#,
            r#"false,false,true,"released","#,
            r#"true,false,true,"keep"]"#,
        )
    );
}

#[test]
fn abandoned_responses_cancel_their_requests() {
    let host = Host::new().unwrap();
    host.eval_source(r#"fetch("https://example.com/ignored").then((r) => r.status);"#)
        .unwrap();
    let id = take(&host)[0].0;
    host.fetch_event(id, FetchEvent::Head(head(200, &[])));
    host.fetch_event(id, FetchEvent::Data(vec![0; 10]));
    host.run_jobs();
    host.collect_garbage();
    assert_eq!(take(&host), vec![(id, FetchOp::Cancel)]);
}

#[test]
fn date_time_format_offset_time_zones_handle_unicode_minus() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const fmt = new Intl.DateTimeFormat("en", { timeZone: "\u221205:00" });
        const clock = (timeZone) => new Intl.DateTimeFormat("en", {
            timeZone,
            hour: "2-digit",
            minute: "2-digit",
            hourCycle: "h23",
        }).format(Date.UTC(2026, 0, 15, 17, 0));
        const err = (timeZone) => {
            try {
                new Intl.DateTimeFormat("en", { timeZone });
                return "ok";
            } catch (e) {
                return e.name;
            }
        };
        globalThis.out = [
            fmt.format(Date.UTC(2026, 0, 15, 2, 0)),
            fmt.resolvedOptions().timeZone,
            clock("\u221205:00"),
            clock("\u22120530"),
            clock("\u221205"),
            err("€05:00"),
            err("—05:00"),
            err("+0:800"),
            err("+08::00"),
        ];
        "#,
    );
    assert_eq!(
        out,
        r#"["1/14/2026","-05:00","12:00","11:30","12:00","RangeError","RangeError","RangeError","RangeError"]"#
    );
}

#[test]
fn date_time_format_truncates_a_fractional_time_value() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const fmt = new Intl.DateTimeFormat("en", {
            timeZone: "UTC",
            dateStyle: "short",
            timeStyle: "medium",
        });
        globalThis.out = [
            fmt.format(-0.5),
            fmt.format(-1.5),
            fmt.format(1.9),
            fmt.formatToParts(-0.5).map((p) => p.value).join(""),
        ];
        "#,
    );
    // TimeClip truncates toward zero: -0.5 is the epoch, -1.5 is -1 ms.
    assert_eq!(
        out,
        r#"["1/1/70, 12:00:00 AM","12/31/69, 11:59:59 PM","1/1/70, 12:00:00 AM","1/1/70, 12:00:00 AM"]"#
    );
}

#[test]
#[ignore]
fn bench_first_web_global() {
    let n = 50;
    let mut total = std::time::Duration::ZERO;
    for _ in 0..n {
        let host = Host::new().unwrap();
        host.eval_source("globalThis.x = 1;").unwrap();
        let start = std::time::Instant::now();
        host.eval_source("void fetch;").unwrap();
        total += start.elapsed();
    }
    println!("first web global: {:?}", total / n);
}

#[path = "standard/mod.rs"]
mod standard;

#[test]
fn url_search_params_pairs_must_be_objects() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];
        for (const init of [["ab"], [1], [["a", "b"], "cd"], [["a", "b", "c"]]]) {
            try { new URLSearchParams(init); log.push("no throw"); } catch (e) { log.push(e instanceof TypeError); }
        }
        log.push(new URLSearchParams([["a", "b"], new Set(["c", "d"])]).toString());
        globalThis.out = log;
        "#,
    );
    assert_eq!(out, r#"[true,true,true,true,"a=b&c=d"]"#);
}

#[test]
fn headers_pairs_must_be_objects() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const log = [];
        const throwsTypeError = (f) => {
            try {
                f();
                return "no throw";
            } catch (e) {
                return e instanceof TypeError;
            }
        };

        // Non-object header pairs and invalid pair lengths.
        for (const init of [
            ["ab"],
            [1],
            [null],
            [undefined],
            [["a", "1"], "cd"],
            [["a", "1", "extra"]],
        ]) {
            log.push(throwsTypeError(() => new Headers(init)));
        }

        // Non-object top-level HeadersInit.
        for (const init of ["ab", 123, null]) {
            log.push(throwsTypeError(() => new Headers(init)));
        }

        // Request, Response, Response.json, and fetch share HeadersInit parsing.
        log.push(throwsTypeError(() => new Request("https://a.test", { headers: ["ab"] })));
        log.push(throwsTypeError(() => new Response(null, { headers: ["ab"] })));
        log.push(throwsTypeError(() => Response.json({}, { headers: ["ab"] })));
        try {
            await fetch("data:,ok", { headers: ["ab"] });
            log.push("no reject");
        } catch (e) {
            log.push(e instanceof TypeError);
        }

        // Valid HeadersInit forms still work.
        const fromIter = new Headers([["a", "1"], new Set(["b", "2"])]);
        log.push([...fromIter]);

        const custom = {
            [Symbol.iterator]: function* () {
                yield {
                    [Symbol.iterator]: function* () {
                        yield "X-Custom";
                        yield "ok";
                    },
                };
            },
        };
        log.push([...new Headers(custom)]);

        log.push([...new Headers(fromIter)]);
        log.push([...new Headers({ a: "1" })]);

        return log;
        "#,
    );
    assert!(
        take(&host).is_empty(),
        "rejected fetch must not reach the network"
    );
    assert_eq!(
        out,
        concat!(
            r#"[true,true,true,true,true,true,"#,
            r#"true,true,true,"#,
            r#"true,true,true,true,"#,
            r#"[["a","1"],["b","2"]],"#,
            r#"[["x-custom","ok"]],"#,
            r#"[["a","1"],["b","2"]],"#,
            r#"[["a","1"]]]"#,
        )
    );
}

#[test]
fn multipart_form_data_validates_rfc_2046_delimiter_boundaries() {
    let host = Host::new().unwrap();
    let out = run_async(
        &host,
        r#"
        const ct = { "content-type": "multipart/form-data; boundary=abc" };

        // (a) Field values containing --{boundary}-extra and --{boundary}--extra lines.
        const bodyWithFakeDelims = [
            "--abc",
            'Content-Disposition: form-data; name="msg"',
            "",
            "a",
            "--abc-extra",
            "--abc--extra",
            "b",
            "--abc--",
            "",
        ].join("\r\n");
        const respForm = await new Response(bodyWithFakeDelims, { headers: ct }).formData();
        const reqForm = await new Request("https://e.com/", {
            method: "POST",
            headers: ct,
            body: bodyWithFakeDelims,
        }).formData();

        // (b) Preamble with --{boundary}-extra + (c) trailing SP/HTAB transport padding.
        const bodyWithPreambleAndOws = [
            "--abc-extra",
            "note--abc",
            "--abc \t",
            'Content-Disposition: form-data; name="k"',
            "",
            "ok",
            "--abc-- \t",
        ].join("\r\n");
        const paddedForm = await new Response(bodyWithPreambleAndOws, { headers: ct }).formData();

        // (d) Malformed / missing closing delimiters reject with TypeError.
        const fails = async (body) => {
            try {
                await new Response(body, { headers: ct }).formData();
                return false;
            } catch (e) {
                return e instanceof TypeError;
            }
        };

        return [
            respForm.get("msg"),
            reqForm.get("msg"),
            paddedForm.get("k"),
            await fails('--abc\r\nContent-Disposition: form-data; name="k"\r\n\r\nv'),
            await fails('--abc\r\nContent-Disposition: form-data; name="k"\r\n\r\nv\r\n--abc--extra\r\n'),
        ];
        "#,
    );
    assert_eq!(
        out,
        r#"["a\r\n--abc-extra\r\n--abc--extra\r\nb","a\r\n--abc-extra\r\n--abc--extra\r\nb","ok",true,true]"#
    );
}

#[test]
fn date_to_locale_methods_follow_ecma402_required_defaults_and_styles() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const d = new Date(Date.UTC(2026, 0, 15, 17, 5, 9));
        const fmt = (options) =>
            new Intl.DateTimeFormat("en-US", { timeZone: "UTC", ...options }).format(d);
        const err = (f) => {
            try {
                f();
                return "ok";
            } catch (e) {
                return e.name;
            }
        };

        globalThis.out = [
            // toLocaleDateString requires date fields: time-only options get default date fields.
            d.toLocaleDateString("en-US", { timeZone: "UTC", hour: "2-digit", hour12: false }),
            d.toLocaleDateString("en-US", { timeZone: "UTC", hour: "2-digit", hour12: false })
                === fmt({ year: "numeric", month: "numeric", day: "numeric", hour: "2-digit", hour12: false }),
            // Explicit date field satisfies required="date" without adding defaults.
            d.toLocaleDateString("en-US", { timeZone: "UTC", year: "numeric" }),

            // toLocaleTimeString requires time fields: date-only options get default time fields.
            d.toLocaleTimeString("en-US", { timeZone: "UTC", year: "numeric", hour12: false }),
            d.toLocaleTimeString("en-US", { timeZone: "UTC", year: "numeric", hour12: false })
                === fmt({ year: "numeric", hour: "numeric", minute: "numeric", second: "numeric", hour12: false }),
            d.toLocaleTimeString("en-US", { timeZone: "UTC", weekday: "short", hour12: false })
                === fmt({ weekday: "short", hour: "numeric", minute: "numeric", second: "numeric", hour12: false }),
            // Explicit time field satisfies required="time" without adding defaults.
            d.toLocaleTimeString("en-US", { timeZone: "UTC", hour: "2-digit", hour12: false }),

            // toLocaleString uses required="any", defaults="all": one side alone does not add the other.
            d.toLocaleString("en-US", { timeZone: "UTC", year: "numeric" }),
            d.toLocaleString("en-US", { timeZone: "UTC", hour: "2-digit", hour12: false }),
            d.toLocaleString("en-US", { timeZone: "UTC", hour12: false })
                === fmt({ year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric", second: "numeric", hour12: false }),

            // Disallowed style combinations throw TypeError per ECMA-402.
            err(() => d.toLocaleDateString("en-US", { timeZone: "UTC", timeStyle: "short" })),
            err(() => d.toLocaleDateString("en-US", { timeZone: "UTC", timeStyle: "bogus" })),
            err(() => d.toLocaleDateString("en-US", { timeZone: "UTC", dateStyle: "short", timeStyle: "short" })),
            err(() => d.toLocaleTimeString("en-US", { timeZone: "UTC", dateStyle: "short" })),
            err(() => d.toLocaleTimeString("en-US", { timeZone: "UTC", dateStyle: "bogus" })),
            err(() => d.toLocaleTimeString("en-US", { timeZone: "UTC", dateStyle: "short", timeStyle: "short" })),
            err(() => new Intl.DateTimeFormat("en-US", { dateStyle: "short", era: "short" })),
            err(() => new Intl.DateTimeFormat("en-US", { timeStyle: "short", dayPeriod: "short" })),

            // Allowed style usages keep working.
            d.toLocaleDateString("en-US", { timeZone: "UTC", dateStyle: "short" }),
            d.toLocaleTimeString("en-US", { timeZone: "UTC", timeStyle: "short" }),
            d.toLocaleString("en-US", { timeZone: "UTC", dateStyle: "short" }),
            d.toLocaleString("en-US", { timeZone: "UTC", timeStyle: "short" }),

            // Invalid Date returns "Invalid Date" before option validation.
            new Date(NaN).toLocaleDateString("en-US", { timeStyle: "short" }),
            new Date(NaN).toLocaleTimeString("en-US", { dateStyle: "short" }),
        ];
        "#,
    );
    assert_eq!(
        out,
        r#"["1/15/2026, 17",true,"2026","2026, 17:05:09",true,true,"17","2026","17",true,"TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","1/15/26","5:05 PM","1/15/26","5:05 PM","Invalid Date","Invalid Date"]"#
    );
}

#[test]
fn remove_event_listener_ignores_nullish_protects_handlers_and_rejects_primitives() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const log = [];

        // 1. removeEventListener with undefined must not remove `onabort`.
        const ac1 = new AbortController();
        ac1.signal.onabort = () => log.push("onabort-1");
        ac1.signal.removeEventListener("abort", undefined);
        ac1.abort();

        // 2. Omitting callback must not permanently break reassigned `onabort`.
        const ac2 = new AbortController();
        ac2.signal.onabort = () => log.push("stale");
        ac2.signal.removeEventListener("abort");
        ac2.signal.onabort = () => log.push("onabort-2");
        ac2.abort();

        // 3. Passing null is also a no-op and preserves `onabort`.
        const ac3 = new AbortController();
        ac3.signal.onabort = () => log.push("onabort-3");
        ac3.signal.removeEventListener("abort", null);
        ac3.abort();

        // 4. Setting `onabort = null` still removes the handler attribute.
        const ac4 = new AbortController();
        ac4.signal.onabort = () => log.push("removed");
        ac4.signal.onabort = null;
        ac4.abort();

        // 5. Non-nullish primitive callbacks and non-EventTarget receivers throw TypeError.
        const err = (f) => {
            try {
                f();
                return "ok";
            } catch (e) {
                return e.name;
            }
        };
        const t = new EventTarget();
        const errors = [
            err(() => t.removeEventListener("x", 123)),
            err(() => t.removeEventListener("x", "fn")),
            err(() => t.removeEventListener("x", true)),
            err(() => t.removeEventListener("x", Symbol("s"))),
            err(() => EventTarget.prototype.removeEventListener.call({}, "x", null)),
        ];

        // 6. Normal function and EventListenerObject removal keeps working.
        const fn = () => log.push("fn");
        const obj = { handleEvent() { log.push("obj"); } };
        t.addEventListener("ping", fn);
        t.addEventListener("ping", obj, { capture: true });
        t.removeEventListener("ping", fn);
        t.removeEventListener("ping", obj, false);
        t.dispatchEvent(new Event("ping"));
        t.removeEventListener("ping", obj, true);
        t.dispatchEvent(new Event("ping"));

        globalThis.out = { log, errors };
        "#,
    );
    assert_eq!(
        out,
        r#"{"log":["onabort-1","onabort-2","onabort-3","obj"],"errors":["TypeError","TypeError","TypeError","TypeError","TypeError"]}"#
    );
}

#[test]
fn number_format_use_grouping_follows_ecma402_coercion() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const resolved = (opts) => new Intl.NumberFormat("en-US", opts).resolvedOptions().useGrouping;
        const err = (opts) => {
            try {
                new Intl.NumberFormat("en-US", opts);
                return "ok";
            } catch (e) {
                return e.name;
            }
        };

        globalThis.out = {
            // Falsy values disable grouping (ECMA-402 GetBooleanOrStringNumberFormatOption step 4).
            falsy: [false, null, 0, -0, NaN, 0n, ""].map((useGrouping) => {
                const nf = new Intl.NumberFormat("en-US", { useGrouping });
                return [nf.resolvedOptions().useGrouping, nf.format(10000)];
            }),
            // `true` selects "always"; `undefined` selects the notation fallback.
            special: [
                resolved({ useGrouping: true }),
                resolved({ useGrouping: undefined }),
                resolved({ notation: "compact", useGrouping: undefined }),
            ],
            // String "true"/"false" and boxed Boolean resolve to the notation fallback.
            fallback: [
                resolved({ useGrouping: "true" }),
                resolved({ useGrouping: "false" }),
                resolved({ notation: "compact", useGrouping: "true" }),
                resolved({ notation: "compact", useGrouping: "false" }),
                resolved({ notation: "compact", useGrouping: new Boolean(false) }),
            ],
            // Truthy objects stringify via ToString; explicit strings keep their mode.
            strings: [
                resolved({ useGrouping: "always" }),
                resolved({ useGrouping: "auto" }),
                resolved({ useGrouping: "min2" }),
                resolved({ useGrouping: { toString() { return "always"; } } }),
            ],
            // Invalid truthy values (including an object whose toString() is "") throw RangeError;
            // Symbols throw TypeError during ToString.
            errors: [
                err({ useGrouping: 1 }),
                err({ useGrouping: "bogus" }),
                err({ useGrouping: { toString() { return ""; } } }),
                err({ useGrouping: Symbol("g") }),
            ],
        };
        "#,
    );
    assert_eq!(
        out,
        r#"{"falsy":[[false,"10000"],[false,"10000"],[false,"10000"],[false,"10000"],[false,"10000"],[false,"10000"],[false,"10000"]],"special":["always","auto","min2"],"fallback":["auto","auto","min2","min2","min2"],"strings":["always","auto","min2","always"],"errors":["RangeError","RangeError","RangeError","TypeError"]}"#
    );
}

#[test]
fn number_format_parses_empty_and_whitespace_strings_as_zero() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const plain = new Intl.NumberFormat("en-US");
        const usd = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });
        globalThis.out = {
            zeros: ["", "   ", "\t\n\r", "\u00a0", "\ufeff"].map((s) => plain.format(s)),
            currency: ["", "  "].map((s) => usd.format(s)),
            parts: plain.formatToParts(""),
            bomNumber: plain.format("\ufeff 42.5 "),
            nans: ["+", "-", " - ", ".", "+.", "-.", "abc"].map((s) => plain.format(s)),
        };
        "#,
    );
    assert_eq!(
        out,
        r#"{"zeros":["0","0","0","0","0"],"currency":["$0.00","$0.00"],"parts":[{"type":"integer","value":"0"}],"bomNumber":"42.5","nans":["NaN","NaN","NaN","NaN","NaN","NaN","NaN"]}"#
    );
}

/// A long string put together with `+` or a template (a rope to the engine)
/// is read digit by digit, as any other decimal string.
#[test]
fn number_format_reads_a_long_string_put_together() {
    let host = Host::new().unwrap();
    let out = run(
        &host,
        r#"
        const plain = new Intl.NumberFormat("en-US", { useGrouping: false });
        const zeros = "0".repeat(600);
        const flat = ["1", zeros].join("");
        globalThis.out = [`1${zeros}`, "1" + zeros, flat].map((s) => plain.format(s) === flat);
        "#,
    );
    assert_eq!(out, "[true,true,true]");
}

/// An argument's getter runs JS while an operation is recorded: it may set
/// the property being recorded, whose old value the recording still uses,
/// and record operations of its own, which come before the one it is for.
#[test]
fn canvas_arguments_may_draw_on_their_context() {
    use nsh_core::canvas::{CanvasOp, Num};

    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        import { OffscreenCanvas } from "nsh";
        const offsets = new OffscreenCanvas(10, 10).getContext("2d");
        let armed = false;
        let offset = {
            get __av() {
                if (!armed) return undefined;
                offsets.shadowOffsetX = 0;
                return 42;
            },
        };
        const kept = new WeakRef(offset);
        offsets.shadowOffsetX = offset;
        offset = null;
        armed = true;
        offsets.shadowOffsetY = 1;
        if (!kept.deref()) throw new Error("the recording uses a freed value");

        let dash;
        const lines = new OffscreenCanvas(9, 9).getContext("2d");
        const found = { configurable: true, get() { dash = this; } };
        Object.defineProperty(Array.prototype, "__av", found);
        lines.setLineDash([1, 2, 3]);
        delete Array.prototype.__av;
        const read = { get() { dash = null; lines.setLineDash([]); return 1; } };
        Object.defineProperty(dash, 0, read);
        const pattern = String(lines.getLineDash());
        if (pattern !== "1,2,3,1,2,3") throw new Error(pattern);

        const canvas = new OffscreenCanvas(10, 10);
        const cx = canvas.getContext("2d");
        cx.fillRect({ get __av() { cx.strokeRect(5, 6, 7, 8); return 42; } }, 2, 3, 4);
        canvas.convertToBlob();
        "#,
    )
    .unwrap();
    let mut ops = Vec::new();
    ops.extend(host.take_ops().ops);
    let drawing = ops
        .into_iter()
        .find_map(|op| match op {
            Op::RenderCanvas { request, .. } => Some(request.drawing),
            _ => None,
        })
        .expect("a drawing");
    let [CanvasOp::StrokeRect(stroke), CanvasOp::FillRect(fill)] = &drawing.ops[..] else {
        panic!("{:?}", drawing.ops);
    };
    assert_eq!(*stroke, [5.0, 6.0, 7.0, 8.0].map(Num::Const));
    assert_eq!(fill[0], Num::Slot(0));
    assert_eq!(fill[1..], [2.0, 3.0, 4.0].map(Num::Const));
}

#[test]
fn fetch_ignores_overridden_weakref_and_prototype_deref() {
    for harden in [false, true] {
        let host = Host::with_options(nsh_js::HostOptions {
            harden,
            ..Default::default()
        })
        .unwrap();
        host.eval_source(
            r#"
            globalThis.out = [];
            let spoofCtorCalls = 0;
            let spoofDerefCalls = 0;
            let protoDerefCalls = 0;
            let victimChunks = 0;
            let victimController;
            const victim = new ReadableStream({
                type: "bytes",
                start(c) { victimController = c; },
            });
            const victimReader = victim.getReader();
            victimReader.read().then((r) => {
                if (!r.done) victimChunks++;
            });

            const ac = new AbortController();
            const RealWeakRef = globalThis.WeakRef;
            RealWeakRef.prototype.deref = function () {
                protoDerefCalls++;
                ac.abort();
                for (let i = 0; i < 64; i++) fetch("http://example.invalid/");
                return victimController;
            };
            globalThis.WeakRef = class {
                constructor(target) {
                    spoofCtorCalls++;
                    this.target = target;
                }
                deref() {
                    spoofDerefCalls++;
                    ac.abort();
                    for (let i = 0; i < 64; i++) fetch("http://example.invalid/");
                    return victimController;
                }
            };

            globalThis.resp = fetch("https://example.com/stream", { signal: ac.signal });
            globalThis.finish = async () => {
                const r = await globalThis.resp;
                const text = await r.text();
                victimController.close();
                await Promise.resolve();
                globalThis.out = {
                    text,
                    spoofCtorCalls,
                    spoofDerefCalls,
                    protoDerefCalls,
                    victimChunks,
                };
            };
            "#,
        )
        .unwrap();
        let ops = take(&host);
        let id = started(&NetworkQueue { ops })[0].0;
        // Deliver Head, Data, and End before app code reads `response.body`,
        // exercising both weak_controller creation and weak_deref resolution.
        host.fetch_event(id, FetchEvent::Head(head(200, &[])));
        host.fetch_event(id, FetchEvent::Data(b"hello ".to_vec()));
        host.fetch_event(id, FetchEvent::Data(b"world".to_vec()));
        host.fetch_event(id, FetchEvent::End);
        // No extra fetches should have been spawned by a re-entrant deref().
        assert!(take(&host).is_empty());
        host.eval_source("finish();").unwrap();
        host.run_jobs();
        assert_eq!(
            read_out(&host),
            r#"{"text":"hello world","spoofCtorCalls":0,"spoofDerefCalls":0,"protoDerefCalls":0,"victimChunks":0}"#
        );
    }
}

#[test]
fn fetch_still_cancels_collected_unread_response_when_weakref_is_deleted() {
    let host = Host::new().unwrap();
    host.eval_source(
        r#"
        WeakRef.prototype.deref = () => ({});
        delete globalThis.WeakRef;
        fetch("https://example.com/abandoned");
        "#,
    )
    .unwrap();
    let ops = take(&host);
    let id = started(&NetworkQueue { ops })[0].0;
    host.fetch_event(id, FetchEvent::Head(head(200, &[])));
    host.run_jobs();
    // Collect the unreferenced Response and its ReadableStream.
    host.collect_garbage();
    host.fetch_event(id, FetchEvent::Data(b"chunk".to_vec()));
    assert_eq!(take(&host), vec![(id, FetchOp::Cancel)]);
}

#[test]
fn writable_stream_and_abort_signal_any_cannot_forge_abort_via_globals() {
    for harden in [false, true] {
        let host = Host::with_options(nsh_js::HostOptions {
            harden,
            ..Default::default()
        })
        .unwrap();
        let out = run(
            &host,
            r#"
            // Vector 1: overriding globalThis.AbortController / AbortController.prototype.signal
            const v1 = AbortSignal.timeout(60000);
            let acCtorCalls = 0;
            let acProtoSignalCalls = 0;
            const OrigAC = globalThis.AbortController;
            const origSignalDesc = Object.getOwnPropertyDescriptor(OrigAC.prototype, "signal");
            Object.defineProperty(OrigAC.prototype, "signal", {
                configurable: true,
                get() {
                    acProtoSignalCalls++;
                    return v1;
                },
            });
            globalThis.AbortController = class {
                constructor() { acCtorCalls++; }
                get signal() { return v1; }
            };
            let wsCtrl;
            const ws = new WritableStream({ start(c) { wsCtrl = c; } });
            const wsSignal = wsCtrl.signal;
            const wsSignalStable = wsCtrl.signal === wsSignal;
            const wsSignalIsAbortSignal = wsSignal instanceof AbortSignal;
            ws.abort("forged-ac");

            // Deleting globalThis.AbortController also must not break WritableStream.
            delete globalThis.AbortController;
            let ws2Ctrl;
            const ws2 = new WritableStream({ start(c) { ws2Ctrl = c; } });
            ws2.abort("ws2-abort");
            Object.defineProperty(OrigAC.prototype, "signal", origSignalDesc);

            // Vector 2: overriding globalThis.WeakRef and WeakRef.prototype.deref
            const v2 = AbortSignal.timeout(60000);
            const own = new OrigAC();
            let wrCtorCalls = 0;
            let wrDerefCalls = 0;
            let wrProtoDerefCalls = 0;
            const OrigWR = globalThis.WeakRef;
            OrigWR.prototype.deref = function () {
                wrProtoDerefCalls++;
                return v2;
            };
            globalThis.WeakRef = class {
                constructor() { wrCtorCalls++; }
                deref() {
                    wrDerefCalls++;
                    return v2;
                }
            };
            const dep = AbortSignal.any([own.signal]);
            own.abort("forged-wr");

            // Exercise prune() (> 32 dependents) with WeakRef deleted and prototype poisoned.
            delete globalThis.WeakRef;
            const own2 = new OrigAC();
            let lastDep;
            for (let i = 0; i < 40; i++) {
                lastDep = AbortSignal.any([own2.signal]);
            }
            own2.abort("pruned-ok");

            globalThis.out = {
                v1Aborted: v1.aborted,
                wsAborted: wsSignal.aborted,
                wsReason: wsSignal.reason,
                wsSignalStable,
                wsSignalIsAbortSignal,
                ws2Aborted: ws2Ctrl.signal.aborted,
                ws2Reason: ws2Ctrl.signal.reason,
                acCtorCalls,
                acProtoSignalCalls,
                v2Aborted: v2.aborted,
                depAborted: dep.aborted,
                depReason: dep.reason,
                wrCtorCalls,
                wrDerefCalls,
                wrProtoDerefCalls,
                lastDepAborted: lastDep.aborted,
                lastDepReason: lastDep.reason,
            };
            "#,
        );
        assert_eq!(
            out,
            r#"{"v1Aborted":false,"wsAborted":true,"wsReason":"forged-ac","wsSignalStable":true,"wsSignalIsAbortSignal":true,"ws2Aborted":true,"ws2Reason":"ws2-abort","acCtorCalls":0,"acProtoSignalCalls":0,"v2Aborted":false,"depAborted":true,"depReason":"forged-wr","wrCtorCalls":0,"wrDerefCalls":0,"wrProtoDerefCalls":0,"lastDepAborted":true,"lastDepReason":"pruned-ok"}"#
        );
    }
}

#[test]
fn lazy_web_globals_survive_overridden_promise_and_array_values() {
    for harden in [false, true] {
        // Repro 1: `globalThis.Promise = null` before first lazy global access.
        let host = Host::with_options(nsh_js::HostOptions {
            harden,
            ..Default::default()
        })
        .unwrap();
        let out = run(
            &host,
            r#"
            const iterProto = Object.getPrototypeOf(Object.getPrototypeOf([].values()));
            globalThis.Promise = null;
            try { void Event; } catch {}
            void Event;
            const e = new Event("ok");
            const h = new Headers([["a", "1"]]);
            const entries = h.entries();
            const rs = new ReadableStream({ start(c) { c.enqueue("chunk"); c.close(); } });
            let chunk = null;
            rs.getReader().read().then((r) => { chunk = r.value; });
            globalThis.out = {
                eventType: e.type,
                headerPair: [...entries],
                inheritsIteratorProto: Object.getPrototypeOf(Object.getPrototypeOf(h.entries())) === iterProto,
                streamRead: typeof rs.getReader,
            };
            "#,
        );
        assert_eq!(
            out,
            r#"{"eventType":"ok","headerPair":[["a","1"]],"inheritsIteratorProto":true,"streamRead":"function"}"#
        );

        // Repro 2: throwing getter on `globalThis.Promise` and (when unhardened)
        // throwing `Array.prototype.values` before first lazy global access.
        let host = Host::with_options(nsh_js::HostOptions {
            harden,
            ..Default::default()
        })
        .unwrap();
        let out = run(
            &host,
            &format!(
                r#"
                const iterProto = Object.getPrototypeOf(Object.getPrototypeOf([].values()));
                Object.defineProperty(globalThis, "Promise", {{
                    configurable: true,
                    get() {{ throw new Error("boom"); }},
                }});
                if (!{harden}) {{
                    Array.prototype.values = () => {{ throw new Error("bad values"); }};
                }}
                void Event;
                const e = new Event("still-ok");
                const h = new Headers([["k", "v"]]);
                const it = h.entries();
                const first = it.next().value;
                globalThis.out = {{
                    eventType: e.type,
                    first,
                    inheritsIteratorProto: Object.getPrototypeOf(Object.getPrototypeOf(it)) === iterProto,
                }};
                "#
            ),
        );
        assert_eq!(
            out,
            r#"{"eventType":"still-ok","first":["k","v"],"inheritsIteratorProto":true}"#
        );
    }
}
