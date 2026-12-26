use super::*;

#[test]
fn web_views_fail_at_once_where_the_platform_shows_none() {
    let made = |web_views: bool| {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            web_views,
            ..Default::default()
        });
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::WebView,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit();
        js_events(&mut c)
    };
    // Where web views show, nothing to report.
    assert_eq!(made(true), []);
    let events = made(false);
    let [(2, EventKind::Error, EventPayload::Map(fields))] = &events[..] else {
        panic!("expected the web view's error: {events:?}");
    };
    assert!(fields.contains(&(
        "code",
        crate::PayloadValue::Str("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM".into())
    )));
}

#[test]
fn refused_web_view_html_fails() {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Error,
                enabled: true,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let events = js_events(&mut c);
    let [(2, EventKind::Error, EventPayload::Map(fields))] = &events[..] else {
        panic!("expected the refused web view's error: {events:?}");
    };
    assert!(
        fields.iter().any(
            |(k, v)| *k == "code" && *v == crate::PayloadValue::Str("ERR_ACCESS_DENIED".into())
        )
    );
}

/// `allowOrigin` adds one origin, decided while the app runs, to the hosts
/// a web view may show, when the app declares `webview.runtimeOrigin`; set
/// in the same render as `src`, before or after it, it applies to it.
#[test]
fn web_view_allow_origin_grants_its_origin() {
    let caps = serde_json::json!({ "webview": { "hosts": ["127.0.0.1"], "runtimeOrigin": true } });
    let page = "http://192.168.1.5:9876/session-page/T/index.html";
    let src = || Prop::Native(NativeProp::Src(Some(page.into())));
    let origin = |o: &str| Prop::Native(NativeProp::AllowOrigin(Some(o.into())));
    let loaded = Some(crate::WebSource::Uri(page.into()));
    for props in [
        vec![src(), origin("http://192.168.1.5:9876")],
        vec![origin("http://192.168.1.5:9876"), src()],
    ] {
        let (c, source, kept, denied) = web_view_with_access(caps.clone(), props);
        assert_eq!(source, loaded);
        assert_eq!(
            kept.map(|o| o.to_string()).as_deref(),
            Some("http://192.168.1.5:9876")
        );
        assert!(denied.is_empty(), "{denied:?}");
        assert!(c.denied.is_empty(), "{:?}", c.denied);
    }
    // Written in its one form: the default port and the case dropped.
    let (_, _, kept, _) =
        web_view_with_access(caps.clone(), vec![origin("HTTPS://Name.Example.net:443/")]);
    assert_eq!(
        kept.map(|o| o.to_string()).as_deref(),
        Some("https://name.example.net")
    );
    // Another origin is refused once, as a host not granted is.
    for other in [
        "http://192.168.1.5:9877/x",
        "https://192.168.1.5:9876/x",
        "http://a.192.168.1.5:9876/x",
        "http://192.168.1.5:9876@evil.com/",
    ] {
        let (_, source, _, denied) = web_view_with_access(
            caps.clone(),
            vec![
                Prop::Native(NativeProp::Src(Some(other.into()))),
                origin("http://192.168.1.5:9876"),
            ],
        );
        assert_eq!(source, Some(crate::WebSource::None), "{other}");
        assert!(
            matches!(&denied[..], [m] if m.contains("the web page")),
            "{other}: {denied:?}"
        );
    }
    // A base URL at the origin is kept with its HTML.
    let (_, source, _, denied) = web_view_with_access(
        caps.clone(),
        vec![
            Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
            Prop::Native(NativeProp::BaseUrl(Some(
                "http://192.168.1.5:9876/r/".into(),
            ))),
            origin("http://192.168.1.5:9876"),
        ],
    );
    assert_eq!(
        source,
        Some(crate::WebSource::Html {
            html: "<b>hi</b>".into(),
            base_url: Some("http://192.168.1.5:9876/r/".into()),
        })
    );
    assert!(denied.is_empty(), "{denied:?}");
    // `webview.hosts` still grants on its own.
    let (_, source, _, denied) = web_view_with_access(
        caps,
        vec![Prop::Native(NativeProp::Src(Some(
            "http://127.0.0.1:6711/".into(),
        )))],
    );
    assert_eq!(
        source,
        Some(crate::WebSource::Uri("http://127.0.0.1:6711/".into()))
    );
    assert!(denied.is_empty(), "{denied:?}");
}

/// Without `webview.runtimeOrigin` the prop is refused with a message and
/// the web view keeps to `webview.hosts`, its URLs refused as before; a
/// value that is not an origin is refused whatever the grant.
#[test]
fn web_view_allow_origin_needs_the_grant_and_an_origin() {
    let page = "http://192.168.1.5:9876/index.html";
    let (c, source, kept, denied) = web_view_with_access(
        serde_json::json!({ "webview": { "hosts": ["127.0.0.1"] } }),
        vec![
            Prop::Native(NativeProp::AllowOrigin(Some(
                "http://192.168.1.5:9876".into(),
            ))),
            Prop::Native(NativeProp::Src(Some(page.into()))),
        ],
    );
    assert_eq!(source, Some(crate::WebSource::None));
    assert_eq!(kept, None);
    assert!(
        matches!(&denied[..], [m] if m.contains("the web page")),
        "{denied:?}"
    );
    assert!(
        c.denied
            .iter()
            .any(|m| m.contains("add `\"runtimeOrigin\": true`")),
        "{:?}",
        c.denied
    );
    let caps = serde_json::json!({ "webview": { "hosts": ["127.0.0.1"], "runtimeOrigin": true } });
    for bad in [
        "http://h/path",
        "http://h?q",
        "http://h#f",
        "http://u@h",
        "*",
        "ftp://h",
        "http://*.h",
        "http://bücher.example",
        "h:80",
    ] {
        let (c, _, kept, _) = web_view_with_access(
            caps.clone(),
            vec![Prop::Native(NativeProp::AllowOrigin(Some(bad.into())))],
        );
        assert_eq!(kept, None, "{bad}");
        assert!(
            c.denied.iter().any(|m| m.starts_with("`allowOrigin`")),
            "{bad}: {:?}",
            c.denied
        );
    }
}

/// `load()` checks against the web view's origin of the moment: a new
/// `allowOrigin` refuses the old one from the next load.
#[test]
fn web_view_allow_origin_applies_to_loads() {
    let caps = serde_json::json!({ "webview": { "hosts": ["127.0.0.1"], "runtimeOrigin": true } });
    let (mut c, _, _, _) = web_view_with_access(
        caps,
        vec![Prop::Native(NativeProp::AllowOrigin(Some(
            "http://192.168.1.5:9876".into(),
        )))],
    );
    let load = |c: &mut Core<FakeEngine>, url: &str| {
        apply(
            c,
            vec![Op::Command {
                id: 2,
                command: Command::Load(crate::WebLoad {
                    src: url.into(),
                    headers: Vec::new(),
                }),
            }],
        );
        let batch = c.commit();
        let sent = batch.is_some_and(|b| {
            b.items.iter().any(|i| {
                matches!(i, MountItem::Command { id: 2, command: Command::Load(l) } if l.src == url)
            })
        });
        (sent, access_errors(c, 2))
    };
    assert_eq!(load(&mut c, "http://192.168.1.5:9876/a"), (true, vec![]));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::AllowOrigin(Some("http://10.0.0.2:9876".into()))),
        }],
    );
    c.commit();
    let (sent, _) = load(&mut c, "http://192.168.1.5:9876/b");
    assert!(!sent);
    assert!(
        c.denied
            .iter()
            .any(|m| m.contains("http://192.168.1.5:9876/b")),
        "{:?}",
        c.denied
    );
    assert!(load(&mut c, "http://10.0.0.2:9876/c").0);
}

/// Inline HTML loaded with a base URL runs at the base URL's origin
/// (WebKit, Android, Windows), so the base URL takes the grant a page there
/// would.
#[test]
fn web_view_base_urls_need_the_hosts_grant() {
    let run_with = |capabilities: serde_json::Value, props: Vec<Prop>| {
        let mut c = core();
        c.set_access(Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&capabilities).unwrap(),
            granted: None,
        }));
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Error,
                enabled: true,
            },
        ];
        ops.extend(props.into_iter().map(|prop| Op::SetProp { id: 2, prop }));
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        });
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        // The messages of the access errors reported.
        let denied: Vec<String> = js_events(&mut c)
            .into_iter()
            .filter_map(|e| match e {
                (2, EventKind::Error, EventPayload::Map(fields))
                    if fields.iter().any(|(k, v)| {
                        *k == "code" && *v == crate::PayloadValue::Str("ERR_ACCESS_DENIED".into())
                    }) =>
                {
                    fields.into_iter().find_map(|(k, v)| match (k, v) {
                        ("message", crate::PayloadValue::Str(m)) => Some(m.to_string()),
                        _ => None,
                    })
                }
                _ => None,
            })
            .collect();
        (web_source(&batch, 2), denied)
    };
    let run = |props| {
        run_with(
            serde_json::json!({ "webview": { "hosts": ["docs.example.com"] } }),
            props,
        )
    };
    let html = |base: Option<&str>| crate::WebSource::Html {
        html: "<b>hi</b>".into(),
        base_url: base.map(Into::into),
    };
    let base_refused = |denied: &[String]| matches!(denied, [m] if m.contains("the base URL"));
    for base in ["https://docs.example.com/a/", "about:blank", ""] {
        // Granted: kept.
        let (source, denied) = run(vec![
            Prop::Native(NativeProp::BaseUrl(Some(base.into()))),
            Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
        ]);
        assert_eq!(source, Some(html(Some(base))), "{base}");
        assert!(denied.is_empty(), "{base}: {denied:?}");
    }
    for base in [
        "https://bank.example/",
        "file:///etc/",
        "not a url",
        // WHATWG reads bank.example: the backslash ends the host.
        "https://bank.example\\@docs.example.com/",
    ] {
        // `html` with `baseUrl`, either order, and Rust's
        // `.html(html, Some(base))`: the page loads without the base URL.
        for props in [
            vec![
                Prop::Native(NativeProp::BaseUrl(Some(base.into()))),
                Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
            ],
            vec![
                Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
                Prop::Native(NativeProp::BaseUrl(Some(base.into()))),
            ],
            vec![Prop::Native(NativeProp::Source(html(Some(base))))],
        ] {
            let (source, denied) = run(props);
            assert_eq!(source, Some(html(None)), "{base}");
            assert!(base_refused(&denied), "{base}: {denied:?}");
        }
    }
    // A subdomain grant: WHATWG reads bank.example here too.
    let (source, denied) = run_with(
        serde_json::json!({ "webview": { "hosts": ["*.docs.example.com"] } }),
        vec![
            Prop::Native(NativeProp::BaseUrl(Some(
                "https://bank.example\\.docs.example.com/".into(),
            ))),
            Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
        ],
    );
    assert_eq!(source, Some(html(None)));
    assert!(base_refused(&denied), "{denied:?}");
    // Without web views at all, the HTML itself is refused, once.
    let (source, denied) = run_with(
        serde_json::json!({}),
        vec![
            Prop::Native(NativeProp::BaseUrl(Some("https://bank.example/".into()))),
            Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
        ],
    );
    assert!(
        !matches!(source, Some(crate::WebSource::Html { .. })),
        "{source:?}"
    );
    assert!(
        matches!(&denied[..], [m] if m.contains("web views are not granted")),
        "{denied:?}"
    );
}

#[test]
fn web_view_incognito_is_read_when_it_is_made() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::Incognito(true)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let web = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::WebView(p),
            } => Some(p.incognito),
            _ => None,
        })
    };
    // The platform makes the web view with its first props.
    assert_eq!(web(&c.commit().unwrap()), Some(true));
    // Made: a change is ignored, and nothing is sent for it.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Incognito(false)),
        }],
    );
    assert_eq!(c.commit().as_ref().and_then(web), None);
    // Other props still reach it, with the store it was made with.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::UserAgent(Some("agent".into()))),
        }],
    );
    assert_eq!(web(&c.commit().unwrap()), Some(true));
}

#[test]
fn web_view_zoomable_is_read_when_it_is_made() {
    let mut c = core();
    let web = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::WebView(p),
            } => Some(p.zoomable),
            _ => None,
        })
    };
    // Off unless asked.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(web(&c.commit().unwrap()), Some(false));
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::Zoomable(true)),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    // The platform makes the web view with its first props.
    assert_eq!(web(&c.commit().unwrap()), Some(true));
    // Made: a change is ignored, and nothing is sent for it.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Zoomable(false)),
        }],
    );
    assert_eq!(c.commit().as_ref().and_then(web), None);
    // Other props still reach it, as it was made.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::UserAgent(Some("agent".into()))),
        }],
    );
    assert_eq!(web(&c.commit().unwrap()), Some(true));
}

#[test]
fn web_view_url_schemes_are_read_when_it_is_made() {
    use crate::web_resource::WebUrlScheme;
    let scheme = WebUrlScheme::new("app-image", |request| request.fail()).unwrap();
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::UrlSchemes(vec![scheme.clone()])),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let schemes = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::WebView(p),
            } => Some(p.url_schemes.clone()),
            _ => None,
        })
    };
    // The platform makes the web view with its first props.
    assert_eq!(schemes(&c.commit().unwrap()), Some(vec![scheme.clone()]));
    // Made: another handler is ignored, and nothing is sent for it.
    let other = WebUrlScheme::new("app-image", |request| request.fail()).unwrap();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::UrlSchemes(vec![other])),
        }],
    );
    assert_eq!(c.commit().as_ref().and_then(schemes), None);
}

/// A page of a scheme the web view serves (`url_scheme`) shows without a
/// `webview.hosts` entry, whichever of the two is set first; a scheme it
/// does not serve is refused, once, as before.
#[test]
fn web_view_shows_pages_of_the_schemes_it_serves() {
    let scheme = crate::web_resource::WebUrlScheme::new("app-assets", |r| r.fail()).unwrap();
    let schemes = || Prop::Native(NativeProp::UrlSchemes(vec![scheme.clone()]));
    let page = "app-assets://app/index.html";
    let src = |url: &str| Prop::Native(NativeProp::Src(Some(url.into())));
    let html = |base: Option<&str>| crate::WebSource::Html {
        html: "<b>hi</b>".into(),
        base_url: base.map(Into::into),
    };
    let with_base = |url: &str| Prop::Native(NativeProp::Source(html(Some(url))));
    let caps = || serde_json::json!({ "webview": { "hosts": ["example.com"] } });
    for (props, shown) in [
        (
            vec![src(page), schemes()],
            crate::WebSource::Uri(page.into()),
        ),
        (
            vec![schemes(), src(page)],
            crate::WebSource::Uri(page.into()),
        ),
        (vec![with_base(page), schemes()], html(Some(page))),
    ] {
        let (c, source, _, denied) = web_view_with_access(caps(), props);
        assert_eq!(source, Some(shown));
        assert!(denied.is_empty(), "{denied:?}");
        assert!(c.denied.is_empty(), "{:?}", c.denied);
    }
    for (caps, props, shown) in [
        (caps(), vec![src(page)], crate::WebSource::None),
        (caps(), vec![with_base(page)], html(None)),
        (
            caps(),
            vec![schemes(), src("app-other://app/")],
            crate::WebSource::None,
        ),
        // Serving a scheme does not grant web views, nor their HTML.
        (
            serde_json::json!({}),
            vec![schemes(), src(page)],
            crate::WebSource::None,
        ),
        (
            serde_json::json!({}),
            vec![schemes(), with_base(page)],
            crate::WebSource::None,
        ),
        (
            serde_json::json!({}),
            vec![
                schemes(),
                Prop::Native(NativeProp::BaseUrl(Some(page.into()))),
                Prop::Native(NativeProp::Html(Some("<b>hi</b>".into()))),
            ],
            crate::WebSource::None,
        ),
    ] {
        let (_, source, _, denied) = web_view_with_access(caps, props);
        assert_eq!(source, Some(shown));
        assert_eq!(denied.len(), 1, "{denied:?}");
    }
    // `load()` takes the same grant, where web views serve schemes at all.
    let (mut c, ..) = web_view_with_access(caps(), vec![schemes()]);
    let mut loads = |os: crate::platform::Os, url: &str| {
        c.set_environment(crate::element::Environment {
            os,
            ..Default::default()
        });
        c.commit();
        apply(
            &mut c,
            vec![Op::Command {
                id: 2,
                command: Command::Load(crate::WebLoad {
                    src: url.into(),
                    headers: Vec::new(),
                }),
            }],
        );
        c.commit().is_some_and(|b| {
            b.items.iter().any(|i| {
                matches!(
                    i,
                    MountItem::Command {
                        id: 2,
                        command: Command::Load(_)
                    }
                )
            })
        })
    };
    assert!(loads(crate::platform::Os::MacOs, page));
    assert!(!loads(crate::platform::Os::MacOs, "app-other://app/"));
    assert!(!loads(crate::platform::Os::Android, page));
}

/// `web={{ element }}` reaches the platform in the view's props (the web
/// draws the view as that HTML element), and clearing it sends the props
/// again.
#[test]
fn web_element_is_a_view_prop() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::WebElement(Some(crate::WebElement::Nav)),
            },
            Op::Insert {
                parent: crate::ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ViewProps { id: 2, props } if props.web_element == Some(crate::WebElement::Nav)
    )));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::WebElement(None),
        }],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ViewProps { id: 2, props } if props.web_element.is_none()
    )));
}

#[test]
fn web_evaluation_correlates_replies_and_ignores_late_or_foreign_replies() {
    use crate::element::Answer;
    let mut c = evaluation_core();
    let (one, a) = Answer::new();
    let (two, b) = Answer::new();
    c.start_web_evaluation(2, "1".into(), T, a.clone());
    c.start_web_evaluation(2, "2".into(), T, b.clone());
    let batch = c.commit().unwrap();
    let ids: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                command: Command::Evaluate { request, .. },
                ..
            } => Some(*request),
            _ => None,
        })
        .collect();
    let reply = |id, value| {
        EventPayload::Map(vec![
            ("id", PayloadValue::Number(id as f64)),
            (
                "data",
                PayloadValue::Str(format!(r#"{{"status":"ok","value":{value}}}"#)),
            ),
        ])
    };
    c.answer_web_evaluation(99, &reply(ids[0], 100));
    assert!(a.borrow().value.is_none());
    c.answer_web_evaluation(2, &reply(ids[1], 2));
    c.answer_web_evaluation(2, &reply(ids[0], 1));
    c.answer_web_evaluation(2, &reply(ids[0], 999));
    assert_eq!(a.borrow_mut().value.take().unwrap().unwrap().value, 1);
    assert_eq!(b.borrow_mut().value.take().unwrap().unwrap().value, 2);
    drop((one, two));
}

#[test]
fn web_evaluation_disposal_and_timeout_release_requests() {
    use crate::element::Answer;
    let mut c = evaluation_core();
    let (future, slot) = Answer::new();
    c.start_web_evaluation(2, "new Promise(()=>{})".into(), T, slot.clone());
    c.commit();
    c.timeout_web_evaluation(1);
    assert_eq!(
        slot.borrow_mut().value.take().unwrap().unwrap_err().code(),
        Some("ETIMEDOUT")
    );
    assert!(c.commit().unwrap().items.iter().any(|i| matches!(
        i,
        MountItem::Command {
            command: Command::CancelEvaluate { request: 1 },
            ..
        }
    )));
    drop(future);
    let (future, slot) = Answer::new();
    c.start_web_evaluation(2, "1".into(), T, slot.clone());
    c.apply(Op::Release { id: 2 }).unwrap();
    assert_eq!(
        slot.borrow_mut().value.take().unwrap().unwrap_err().code(),
        Some("ERR_NSH_WEBVIEW_ABORTED")
    );
    drop(future);
}

#[test]
fn web_evaluation_preserves_order_with_injection_and_navigation_commands() {
    let mut c = evaluation_core();
    apply(
        &mut c,
        vec![
            Op::Evaluate {
                id: 2,
                call: 1,
                script: "globalThis.x = 1; 1".into(),
                timeout: T,
            },
            Op::Command {
                id: 2,
                command: Command::InjectJavaScript("globalThis.x = 2".into()),
            },
            Op::Evaluate {
                id: 2,
                call: 2,
                script: "globalThis.x".into(),
                timeout: T,
            },
            Op::Command {
                id: 2,
                command: Command::Reload,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let commands: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command { id: 2, command } => Some(command),
            _ => None,
        })
        .collect();
    assert!(matches!(commands.as_slice(), [
        Command::Evaluate { script: first, .. },
        Command::InjectJavaScript(injected),
        Command::Evaluate { script: second, .. },
        Command::Reload,
    ] if first == "globalThis.x = 1; 1" && injected == "globalThis.x = 2" && second == "globalThis.x"));
}

#[test]
fn web_evaluation_requires_a_capable_host_even_with_a_mobile_environment() {
    use crate::element::Answer;
    let mut c = evaluation_core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Ios,
        ..Default::default()
    });
    let (future, slot) = Answer::new();
    c.start_web_evaluation(2, "1".into(), T, slot.clone());
    assert_eq!(
        slot.borrow_mut().value.take().unwrap().unwrap_err().code(),
        Some("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM")
    );
    assert!(
        !c.commit()
            .is_some_and(|batch| batch.items.iter().any(|item| matches!(
                item,
                MountItem::Command {
                    command: Command::Evaluate { .. },
                    ..
                }
            )))
    );
    drop(future);
}

/// `allowNavigation` reaches the web view's backend as host patterns, and
/// a list with a pattern that does not read is refused with a message and
/// leaves the web view not narrowed.
#[test]
fn allow_navigation_reaches_the_web_view() {
    let narrowed = |hosts: &[&str]| {
        let mut c = core();
        c.set_access(Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(
                &serde_json::json!({ "webview": { "hosts": ["*"] } }),
            )
            .unwrap(),
            granted: None,
        }));
        let prop = Prop::Native(NativeProp::AllowNavigation(Some(
            hosts.iter().map(|h| Arc::<str>::from(*h)).collect(),
        )));
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::WebView,
                },
                Op::SetProp { id: 2, prop },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        let hosts = batch.items.iter().rev().find_map(|i| match i {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::WebView(p),
            } => Some(p.allow_navigation.clone()),
            _ => None,
        });
        (hosts.flatten(), c.denied.clone())
    };
    let (hosts, denied) = narrowed(&["127.0.0.1", "*.localhost"]);
    let hosts = hosts.expect("narrowed");
    assert!(hosts.allows("http://127.0.0.1:8001/"));
    assert!(!hosts.allows("http://127.0.0.1:8002.evil.test/"));
    assert!(denied.is_empty(), "{denied:?}");
    let (hosts, denied) = narrowed(&["http://127.0.0.1:*"]);
    assert!(hosts.is_none());
    assert!(
        denied.iter().any(|m| m.starts_with("`allowNavigation`")),
        "{denied:?}"
    );
}
