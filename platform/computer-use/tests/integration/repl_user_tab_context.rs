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

use maka_agent_facts::tools::{ToolError, ToolExecutor, ToolFuture};
use maka_code_runtime::{CellContext, CellLimits, CellResult, CellStore};
use maka_computer_use::facade;
use maka_js_runtime::repl::Repl;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct ReplFixture(Arc<Mutex<Vec<Value>>>);
impl ToolExecutor for ReplFixture {
    fn names(&self) -> Vec<String> {
        vec!["cua".into()]
    }
    fn invoke(&self, _: String, input: Value, _: CancellationToken) -> ToolFuture {
        let calls = self.0.clone();
        Box::pin(async move {
            serde_json::from_value::<maka_computer_use::protocol::Command>(input.clone())
                .map_err(|error| ToolError::Failed(error.to_string()))?;
            calls
                .lock()
                .expect("fixture calls mutex poisoned")
                .push(input.clone());
            Ok(match input["method"].as_str() {
                Some("readDocumentation") => {
                    let name = input["name"].as_str().unwrap_or_default();
                    json!(format!("doc:{name}"))
                }
                Some("getBrowser") => json!({"id":"fixture","apiProfile":{"user":true}}),
                Some("getApp") => json!({
                    "kind":"app",
                    "handle":{"kind":"app","id":"bound-window"},
                    "state":"Owned window",
                }),
                Some("action") if input["action"]["kind"] == "bringToFront" => {
                    assert_eq!(input["handle"], json!({"kind":"app","id":"bound-window"}));
                    json!({"windowId":17})
                }
                Some("action") if input["action"]["kind"] == "click" => {
                    assert_eq!(input["handle"], json!({"kind":"app","id":"bound-window"}));
                    json!(null)
                }

                Some("browserUserGetTabContext") => {
                    assert_eq!(input["browserId"], "fixture");
                    assert_eq!(input["tabId"], "17");
                    json!({"kind":"document","title":"T","url":"https://example.test/",
                        "fileName":"T.pdf","mimeType":"application/pdf","dataBase64":"JVBERi0x",
                        "path":"/host/session/T.pdf"})
                }
                other => panic!("unexpected context fixture command {other:?}"),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_tab_context_keeps_document_bytes_and_never_binds_the_user_tab() {
    let repl = Repl::new(facade(), CellLimits::default()).expect("create context REPL");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let cell = CellContext::new(CellStore::temporary().expect("create cell store"), vec![])
        .expect("create cell context");
    let result = repl.evaluate(r#"
        const browser=await cua.getBrowser({id:'fixture'});
        for (const [input,expected] of [
          ['', 'browser.user.getTabContext received an empty tab id'],
          [17, 'browser.user.getTabContext expects a tab returned by browser.user.openTabs() or a tab id']
        ]) {
          let error;
          try { await browser.user.getTabContext(input); } catch (caught) { error=caught; }
          if (!error || error.message!==expected) throw Error('wrong invalid tab reference failure');
        }
        const context=await browser.user.getTabContext({id:'17'});
        if (!(context.data instanceof Uint8Array) || JSON.stringify([...context.data])!=='[37,80,68,70,45,49]') throw Error('wrong actual document bytes');
        if (context.path!=='/host/session/T.pdf' || 'dataBase64' in context) throw Error('wrong public document shape');
        if (context.title!=='T' || context.url!=='https://example.test/') throw Error('document identity changed');
    "#.into(),Arc::new(ReplFixture(calls.clone())),CancellationToken::new(),cell,Duration::from_secs(5))
        .await.expect("evaluate context fixture");
    assert!(
        matches!(result, CellResult::Success { .. }),
        "context fixture failed: {result:?}"
    );
    let actual: Vec<_> = calls
        .lock()
        .expect("fixture calls mutex poisoned")
        .iter()
        .map(|value| value["method"].as_str().expect("fixture method").to_owned())
        .collect();
    assert_eq!(
        actual,
        [
            "getBrowser",
            "readDocumentation",
            "readDocumentation",
            "readDocumentation",
            "browserUserGetTabContext",
        ],
        "context must not claim, focus, bind or observe a user tab"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_bring_to_front_uses_only_the_bound_window() {
    let repl = Repl::new(facade(), CellLimits::default()).expect("create foreground REPL");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let cell = CellContext::new(CellStore::temporary().expect("create cell store"), vec![])
        .expect("create cell context");
    let result = repl
        .evaluate(
            r#"
            const app = await cua.getApp({windowId:17});
            await app.bringToFront();
            "#
            .into(),
            Arc::new(ReplFixture(calls.clone())),
            CancellationToken::new(),
            cell.clone(),
            Duration::from_secs(5),
        )
        .await
        .expect("evaluate foreground fixture");
    assert!(matches!(result, CellResult::Success { .. }), "{result:?}");
    let calls = calls.lock().expect("fixture calls mutex poisoned");
    assert_eq!(
        calls.as_slice(),
        [
            json!({"method":"getApp","target":{"windowId":17}}),
            json!({"method":"readDocumentation","name":"core"}),
            json!({"method":"readDocumentation","name":"actions"}),
            json!({"method":"action","handle":{"kind":"app","id":"bound-window"},"action":{"kind":"bringToFront"}}),
        ]
    );
    let emitted: Vec<String> = cell
        .take_output()
        .into_iter()
        .filter_map(|item| match item {
            maka_code_runtime::CellOutput::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        emitted,
        ["Owned window", "doc:core", "doc:actions"],
        "observation state must be emitted before progressive documentation topics"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_click_forwards_foreground_delivery_mode_and_validates_arguments() {
    for platform in ["mac", "windows"] {
        let repl = Repl::new(
            maka_computer_use::facade_for(platform, false),
            CellLimits::default(),
        )
        .expect("create click REPL");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let cell = CellContext::new(CellStore::temporary().expect("create cell store"), vec![])
            .expect("create cell context");
        let result = repl
            .evaluate(
                r#"
                let app = await cua.getApp({ windowId: 17, title: "Main", isOnScreen: true });
                await app.click([436.5, 441.0], { deliveryMode: "foreground" });
                "#
                .into(),
                Arc::new(ReplFixture(calls.clone())),
                CancellationToken::new(),
                cell.clone(),
                Duration::from_secs(5),
            )
            .await
            .expect("evaluate foreground click");
        assert!(
            matches!(result, CellResult::Success { .. }),
            "{platform}: {result:?}"
        );

        let calls_snapshot = calls.lock().expect("fixture calls mutex poisoned").clone();
        assert_eq!(
            calls_snapshot[0],
            json!({"method": "getApp", "target": {"windowId": 17}}),
            "{platform}: extra display fields on windowId object must project to {{windowId}}"
        );
        let click_call = calls_snapshot
            .iter()
            .find(|c| c["method"] == "action")
            .expect("recorded click action");
        assert_eq!(
            click_call["action"],
            json!({
                "kind": "click",
                "target": [436.5, 441],
                "options": { "deliveryMode": "foreground" }
            }),
            "{platform}"
        );
        let parsed: maka_computer_use::protocol::Command =
            serde_json::from_value(click_call.clone())
                .expect("deserialize ClickOptions with deliveryMode");
        assert!(matches!(
            parsed,
            maka_computer_use::protocol::Command::Action {
                action: maka_computer_use::protocol::Action::Click {
                    options: maka_computer_use::protocol::ClickOptions {
                        delivery_mode: maka_computer_use::protocol::DeliveryMode::Foreground,
                        ..
                    },
                    ..
                },
                ..
            }
        ));

        for (snippet, expected) in [
            (
                r#"await cua.getApp({ bundleId: "org.example.App" });"#,
                "{ windowId: number }",
            ),
            (r#"await cua.getApp(60059);"#, "{ windowId: number }"),
            (
                r#"await app.click({ id: 9 });"#,
                "element index (number) or [x, y]",
            ),
            (
                r#"await app.scroll([100, 200], 0, -600);"#,
                "'up', 'down', 'left', or 'right'",
            ),
        ] {
            let err_cell = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
            let outcome = repl
                .evaluate(
                    snippet.into(),
                    Arc::new(ReplFixture(calls.clone())),
                    CancellationToken::new(),
                    err_cell,
                    Duration::from_secs(5),
                )
                .await
                .expect("evaluate invalid arg");
            let CellResult::Failure { error, .. } = outcome else {
                panic!("{platform}: expected failure for {snippet}, got {outcome:?}");
            };
            assert!(
                error.message.contains(expected),
                "{platform}: snippet {snippet} produced unexpected error: {}",
                error.message
            );
        }
    }

    // Linux click must explicitly reject foreground deliveryMode rather than silently dropping it.
    let linux_repl = Repl::new(
        maka_computer_use::facade_for("linux", false),
        CellLimits::default(),
    )
    .expect("create linux click REPL");
    let linux_calls = Arc::new(Mutex::new(Vec::new()));
    let linux_cell = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
    let outcome = linux_repl
        .evaluate(
            r#"
            let app = await cua.getApp({ windowId: 17 });
            await app.click([436.5, 441.0], { deliveryMode: "foreground" });
            "#
            .into(),
            Arc::new(ReplFixture(linux_calls)),
            CancellationToken::new(),
            linux_cell,
            Duration::from_secs(5),
        )
        .await
        .expect("evaluate linux foreground click refusal");
    let CellResult::Failure { error, .. } = outcome else {
        panic!("expected linux foreground click refusal, got {outcome:?}");
    };
    assert!(
        error.message.contains("unsupported: Linux click"),
        "unexpected linux error: {}",
        error.message
    );
}

#[tokio::test]
async fn get_app_supports_emit_false_and_validates_options() {
    let repl = Repl::new(
        maka_computer_use::facade_for("macos", false),
        CellLimits::default(),
    )
    .expect("create macOS REPL");
    let calls = Arc::new(Mutex::new(Vec::new()));

    // Default getApp emits the initial AX state text.
    let default_cell = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
    let default_out = repl
        .evaluate(
            r#"let app = await cua.getApp({ windowId: 17 });"#.into(),
            Arc::new(ReplFixture(calls.clone())),
            CancellationToken::new(),
            default_cell.clone(),
            Duration::from_secs(5),
        )
        .await
        .expect("evaluate default getApp");
    assert!(
        matches!(default_out, CellResult::Success { .. }),
        "expected default getApp success, got {default_out:?}"
    );
    let default_text: String = default_cell
        .take_output()
        .into_iter()
        .filter_map(|o| match o {
            maka_code_runtime::CellOutput::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        default_text.contains("Owned window"),
        "default getApp should emit AX state, got: {default_text:?}"
    );

    // getApp(target, { emit: false }) binds the app without emitting AX state text.
    let quiet_cell = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
    let quiet_out = repl
        .evaluate(
            r#"
            let quiet = await cua.getApp({ windowId: 17 }, { emit: false });
            nodeRepl.write("BOUND:" + typeof quiet.click);
            "#
            .into(),
            Arc::new(ReplFixture(calls.clone())),
            CancellationToken::new(),
            quiet_cell.clone(),
            Duration::from_secs(5),
        )
        .await
        .expect("evaluate quiet getApp");
    assert!(
        matches!(quiet_out, CellResult::Success { .. }),
        "expected quiet getApp success, got {quiet_out:?}"
    );
    let quiet_text: String = quiet_cell
        .take_output()
        .into_iter()
        .filter_map(|o| match o {
            maka_code_runtime::CellOutput::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        quiet_text.contains("BOUND:function") && !quiet_text.contains("Owned window"),
        "emit: false should suppress AX tree emission while returning bound app, got: {quiet_text:?}"
    );

    // Invalid options must fail clearly.
    for (snippet, expected) in [
        (
            r#"await cua.getApp({ windowId: 17 }, "bad")"#,
            "options must be an object",
        ),
        (
            r#"await cua.getApp({ windowId: 17 }, { emit: "no" })"#,
            "options.emit must be a boolean",
        ),
    ] {
        let err_cell = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
        let outcome = repl
            .evaluate(
                snippet.into(),
                Arc::new(ReplFixture(calls.clone())),
                CancellationToken::new(),
                err_cell,
                Duration::from_secs(5),
            )
            .await
            .expect("evaluate invalid getApp options");
        let CellResult::Failure { error, .. } = outcome else {
            panic!("expected failure for {snippet}, got {outcome:?}");
        };
        assert!(
            error.message.contains(expected),
            "unexpected error for {snippet}: {}",
            error.message
        );
    }
}
