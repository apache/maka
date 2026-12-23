//! NSH #6734 (point 1): a Rust component's web view serves the URL schemes
//! it registers (`WebView::url_scheme`) when the component is mounted from
//! TSX. The platforms read them when they make the web view, so they must
//! be in the first props the view gets.

use std::time::Duration;

use crossbeam_channel::Receiver;
use nsh_core::{
    MountBatch, MountItem, NativeProps, NodeId, ViewKind, element::Registry, prelude::*,
};

use crate::rust_classes::start;

/// A web view serving `app-assets:`.
#[component]
fn SchemeWeb() -> impl IntoElement {
    web_view_html("<img src=\"app-assets://app/a.png\">".to_string(), None)
        .url_scheme("app-assets", |request| request.fail())
        .w(px(300.0))
        .h(px(160.0))
}

fn registry() -> Registry {
    let mut r = Registry::ui_set("test/web");
    r.register::<SchemeWeb>();
    r
}

/// The schemes in the first props each of `n` web views got (or 10 s).
fn first_schemes(rx: &Receiver<MountBatch>, n: usize) -> Vec<Vec<String>> {
    let mut webs: Vec<NodeId> = Vec::new();
    let mut first: Vec<(NodeId, Vec<String>)> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while first.len() < n
        && let Ok(batch) = rx.recv_deadline(deadline)
    {
        for item in batch.items {
            match item {
                MountItem::Create {
                    id,
                    kind: ViewKind::WebView,
                } => webs.push(id),
                MountItem::NativeProps {
                    id,
                    props: NativeProps::WebView(web),
                } if !first.iter().any(|(f, _)| *f == id) => first.push((
                    id,
                    web.url_schemes
                        .iter()
                        .map(|s| s.scheme().to_owned())
                        .collect(),
                )),
                _ => {}
            }
        }
    }
    webs.iter()
        .map(|id| {
            first
                .iter()
                .find(|(f, _)| f == id)
                .map(|(_, s)| s.clone())
                .unwrap_or_default()
        })
        .collect()
}

/// Mounted at once, and later in an `If`: both web views are made with
/// the scheme.
#[test]
fn a_rust_web_view_mounted_from_tsx_is_made_with_its_url_schemes() {
    let app = r#"import { mount, signal, View } from "nsh";
import { SchemeWeb } from "test/web";
const later = signal(false);
setTimeout(() => later.set(true), 100);
mount(() => <View>
  <SchemeWeb />
  <If when={later()}><SchemeWeb /></If>
</View>);"#;
    let (_engine, rx) = start(app, vec![registry()]);
    assert_eq!(
        first_schemes(&rx, 2),
        [vec!["app-assets".to_owned()], vec!["app-assets".to_owned()]],
        "a web view was made without the URL schemes its component registered"
    );
}
