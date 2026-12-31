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

use super::prompt_tests::{open_baka_on, send_baka};
use crate::owner::{
    realtime::driver,
    settings_test_support::{Boundary, ExtraService, Script, mock_ai, tool_call},
};
use maka_agent_api::contract::WorkspaceAccess;
use maka_agent_authority::computer::{ComputerAccess, NativeCallContext};
use maka_agent_facts::interaction::{
    Decision, InteractionOutcome, InteractionRecord, InteractionRequest,
};
use maka_agent_facts::{
    durable::{Fact, UnixMillis},
    tool_call::ToolSettlement,
};
use maka_host_runtime::application::{Context, Handler, HandlerResult, HandlerValue};
use maka_model::duplex::{
    self, Event, Input, RealtimeModelAdapter, gemini_live::GeminiLive,
    minicpm_omni_fc::MiniCpmOmniFc,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

type Invocation = (Value, CancellationToken, Arc<dyn ComputerAccess>);

struct Computer(mpsc::UnboundedSender<Invocation>);

impl Handler for Computer {
    fn call(
        &self,
        method: String,
        input: Value,
        ctx: Context,
    ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
        let calls = self.0.clone();
        Box::pin(async move {
            assert_eq!(method, "desktop");
            let access = ctx
                .native_context::<NativeCallContext>()
                .unwrap()
                .computer()
                .unwrap();
            assert_eq!(ctx.scope().identity.agent(), Some(&access.call().execution));
            let original = access
                .bind_original(&ctx)
                .await
                .map_err(|e| e.to_string())?;
            assert_eq!(ctx.operation(), Some(&original));
            let current = access.current().await.unwrap();
            assert!(current.allows_tool("Desktop"));
            if current.permissions.access == WorkspaceAccess::ReadOnly {
                return Err("Explore mode does not allow Computer Use".into());
            }
            let stop = &ctx.scope().cancellation;
            calls
                .send((input.clone(), stop.clone(), access.clone()))
                .unwrap();
            if input["steps"][0]["op"] == "click" {
                let record = InteractionRecord {
                    execution: access.call().execution.clone(),
                    request_id: "computer_click".into(),
                    created_at: maka_agent_authority::now(),
                    request: InteractionRequest::ServiceApproval {
                        tool_use_id: access.call().tool_use_id(),
                        tool_name: "Desktop".into(),
                        service: "Editor".into(),
                        method: "Click".into(),
                        binding: access.call().operation_id.clone(),
                        through: 1,
                    },
                    outcome: None,
                };
                access.establish(&record).await.unwrap();
                let decision =
                    maka_agent_authority::interaction_wait::wait(access.as_ref(), &record, stop)
                        .await
                        .unwrap();
                if matches!(
                    decision,
                    InteractionOutcome::ServiceApprovalDecision {
                        decision: Decision::Deny,
                        ..
                    }
                ) {
                    return Ok(HandlerValue::Json(
                        json!({"executed":0,"stop":{"reason":"denied","nextStep":0},"elements":[],"results":[]}),
                    ));
                }
                panic!("unexpected decision: {decision:?}");
            }
            if input["steps"][0]["op"] == "press" {
                stop.cancelled().await;
                return Err("input interrupted".into());
            }
            Ok(HandlerValue::Json(
                json!({"executed":1,"elements":[],"results":["Editor"],"observation":"obs-1"}),
            ))
        })
    }
}

fn computer_service() -> (ExtraService, mpsc::UnboundedReceiver<Invocation>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let service = ExtraService {
        import_name: "computer".into(),
        contract: maka_workspace_api::computer::contract(),
        handler: Arc::new(Computer(tx)),
        tools: vec![json!({
            "name":"Desktop","description":"Operate a window",
            "target":{"kind":"import","name":"computer"},"method":"desktop",
            "result":"computer","confirmation":"preapproved","nestable":true
        })],
    };
    (service, rx)
}

pub(in crate::owner) async fn fixture() -> (Boundary, String, mpsc::UnboundedReceiver<Invocation>) {
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |script, req, n| async move {
        *script.outputs.lock().await = req.tools.into_iter().map(|tool| tool.name).collect();
        tool_call(format!("sleep-{n}"), "sleep", json!({}))
    })
    .await;
    let mut fx = Boundary::open(mock, true).await;
    let (service, rx) = computer_service();
    fx.reactivate_with_extra_service(service).await;
    let session = open_baka_on(&fx).await;
    let request = fx.request();
    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::Minicpm,
        "live".into(),
        true,
        false,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!setup.tools.iter().any(|tool| tool.name == "Desktop"));
    assert!(setup.system.contains("Screen sharing is on."));
    assert!(!setup.system.contains("Use Desktop only"));
    call.close().await.unwrap();
    request.finish().await.unwrap();
    let revision = fx.owner.session(&session).await.unwrap().revision;
    let updated = fx
        .mutate(
            "metadata",
            json!({
                "sessionId":session, "expectedRevision":revision, "title":"Baka", "labels":[],
                "hostCapabilities":{"desktop":true,"browser":false}
            }),
        )
        .await;
    assert_eq!(updated["kind"], "committed", "{updated}");
    let sent = send_baka(&fx, &session, "hello").await;
    fx.wait_done(&session, &sent).await;
    let ordinary = script.all().await;
    assert!(ordinary.iter().any(|name| name == "sleep"), "{ordinary:?}");
    assert!(!ordinary.iter().any(|name| name == "Desktop"));
    (fx, session, rx)
}

#[tokio::test]
async fn realtime_desktop_follows_baka_access_when_switching_to_an_external_cli() {
    let mock = mock_ai(Arc::default(), |_, _, _| async {
        panic!("unexpected inference")
    })
    .await;
    let (service, mut calls) = computer_service();
    let fx = Boundary::open_full_with_options(
        mock,
        true,
        "read_only",
        Some(maka_agent_facts::execution::SandboxMode::ReadOnly),
        Some(json!({"runtimes":{"codex":true}})),
        false,
        false,
        None,
        None,
        None,
        Some(service),
    )
    .await;
    let session = open_baka_on(&fx).await;
    let observe = || fx.query("observe", json!({"sessionId":session}));
    assert_eq!(
        observe().await["session"]["permissions"]["access"],
        "read_only"
    );
    let cli = json!({
        "kind": "executor",
        "selection": {"executor": "external", "settings": {"runtime": "codex"}}
    });
    let select_cli = || {
        fx.mutate(
            "selectBackend",
            json!({"sessionId": session, "backend": cli}),
        )
    };
    let selected = select_cli().await;
    assert_eq!(selected["kind"], "committed", "{selected}");
    let view = observe().await;
    let ui = &view["session"];
    assert_eq!(ui["permissions"]["access"], "danger_full_access");
    assert_ne!(ui["hostCapabilityCeiling"]["desktop"], false);
    assert_eq!(ui["hostCapabilities"]["desktop"], false);
    let enabled = fx
        .mutate(
            "metadata",
            json!({
                "sessionId": session, "expectedRevision": ui["revision"],
                "title": ui["title"], "labels": ui["labels"],
                "hostCapabilities": {"desktop": true, "browser": ui["hostCapabilities"]["browser"]}
            }),
        )
        .await;
    assert_eq!(enabled["kind"], "committed", "{enabled}");
    assert_eq!(
        observe().await["session"]["hostCapabilities"]["desktop"],
        true
    );

    let request = fx.request();
    let open = || {
        driver::open(
            &fx.owner,
            &request,
            duplex::RealtimeProtocol::Minicpm,
            "live".into(),
            true,
            false,
            None,
            Default::default(),
        )
    };
    let (mut call, setup) = open().await.unwrap();
    assert!(setup.tools.iter().any(|tool| tool.name == "Desktop"));
    let (status, result) = call
        .tool(
            "look",
            "Desktop".into(),
            json!({"steps":[{"op":"windows"}],"observe":"none"}),
        )
        .await
        .unwrap();
    assert_eq!(status, ToolSettlement::Returned, "{result}");
    assert_eq!(result["executed"], 1, "{result}");
    let (args, _, _) = calls.try_recv().unwrap();
    assert_eq!(args["steps"][0]["op"], "windows");
    call.close().await.unwrap();

    let restored = fx
        .mutate(
            "selectBackend",
            json!({"sessionId":session, "backend":fx.backend()}),
        )
        .await;
    assert_eq!(
        restored["session"]["permissions"]["access"], "read_only",
        "{restored}"
    );
    // The UI gets effective capabilities. Read-only masks the stored Desktop grant.
    assert_eq!(restored["session"]["hostCapabilities"]["desktop"], false);
    let (call, setup) = open().await.unwrap();
    assert!(!setup.tools.iter().any(|tool| tool.name == "Desktop"));
    assert!(setup.system.contains("Screen sharing is on."));
    assert!(!setup.system.contains("Use Desktop only"));
    call.close().await.unwrap();
    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::GeminiLive,
        "live".into(),
        true,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!setup.tools.iter().any(|tool| tool.name == "Desktop"));
    assert!(setup.system.contains("Screen sharing is on."));
    assert!(!setup.system.contains("Use Desktop only"));
    call.close().await.unwrap();
    request.finish().await.unwrap();
    let reselected = select_cli().await;
    assert_eq!(
        reselected["session"]["hostCapabilities"]["desktop"], true,
        "{reselected}"
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn realtime_desktop_requires_screen_and_settles_one_host_call_per_provider_id() {
    let (fx, _, mut calls) = fixture().await;
    let request = fx.request();
    for (backend, screen) in [
        (duplex::RealtimeProtocol::Minicpm, false),
        (duplex::RealtimeProtocol::GeminiLive, false),
        (duplex::RealtimeProtocol::OpenaiLive, true),
        (duplex::RealtimeProtocol::OpenaiRealtime, true),
    ] {
        let (mut call, setup) = driver::open(
            &fx.owner,
            &request,
            backend,
            "live".into(),
            screen,
            false,
            None,
            Default::default(),
        )
        .await
        .unwrap();
        assert!(!setup.tools.iter().any(|t| t.name == "Desktop"));
        assert!(!setup.system.contains("Screen sharing is on."));
        assert!(!setup.system.contains("Use Desktop only"));
        assert!(setup.tools.iter().any(|t| t.name == super::MOVE_ON_DESKTOP));
        let (status, result) = call
            .tool(
                "come-here",
                super::MOVE_ON_DESKTOP.into(),
                json!({"position":"cursor"}),
            )
            .await
            .unwrap();
        assert_eq!(status, ToolSettlement::Returned, "{result}");
        assert_eq!(result, json!({"updated":true}));
        let (status, _) = call.tool("off", "Desktop".into(), json!({})).await.unwrap();
        assert_eq!(status, ToolSettlement::Rejected);
        call.close().await.unwrap();
    }
    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::Minicpm,
        "live".into(),
        true,
        false,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(setup.system.contains("Screen sharing is on."));
    assert!(setup.system.contains("Use Desktop only"));
    let run = call.execution().run_id;
    let mut mini = MiniCpmOmniFc::default();
    let init = mini.open(setup).unwrap();
    assert!(
        init["payload"]["system"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "Desktop"
                && t["function"]["parameters"]["properties"]["steps"]["type"] == "array")
    );
    mini.receive(json!({"type":"session.created"})).unwrap();
    let args = json!({"steps":[{"op":"windows"}],"observe":"none"});
    mini.receive(json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"window-list","call":{"name":"Desktop","arguments":args}})).unwrap();
    let batch = mini
        .receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    let (tx, events) = mpsc::channel(2);
    let [event] = batch.events.try_into().ok().unwrap();
    tx.send(event).await.unwrap();
    tx.send(Event::Action(duplex::ActionRequest::ToolCall {
        interrupt: 0,
        id: "window-list".into(),
        name: "Desktop".into(),
        arguments: args.clone(),
    }))
    .await
    .unwrap();
    drop(tx);
    let (input, mut output) = mpsc::channel(4);
    let (_continuity_tx, continuity_rx) = mpsc::channel(1);
    driver::drive(
        call,
        &request,
        events,
        continuity_rx,
        None,
        input,
        watch::channel(0).1,
        UnixMillis(0),
        mini.capabilities().context,
        None,
    )
    .await
    .unwrap();
    let Some(Input::Context(result)) = output.recv().await else {
        panic!()
    };
    let frame = mini.append_context(result).unwrap().send.remove(0);
    assert_eq!(frame["type"], "input.tool_result");
    assert_eq!(frame["tool_call_id"], "window-list");
    let text = frame["content"].as_str().unwrap();
    let value: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"));
    assert_eq!(value["results"], json!(["Editor"]));
    assert!(
        matches!(output.recv().await,Some(Input::Context(duplex::Context::ToolResult{text: replay,is_error:false,..})) if replay==text)
    );
    assert_eq!(calls.try_recv().unwrap().0, args);
    assert!(calls.try_recv().is_err());
    let history = fx.owner.durable.history(run, 0, 10).await.unwrap();
    let admission = history
        .iter()
        .find(|row| matches!(&row.fact, Fact::CallToolAdmitted{name,..} if name=="Desktop"))
        .unwrap();
    assert!(history.iter().any(|row|matches!(&row.fact,Fact::CallToolSettled{operation,settlement:ToolSettlement::Returned,output} if *operation==admission.id && *output==value)));
    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn realtime_desktop_interrupt_reaches_running_host_and_gemini() {
    let (fx, _, mut calls) = fixture().await;
    let request = fx.request();
    let (esc, interrupt) = watch::channel(0);
    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::GeminiLive,
        "live".into(),
        true,
        true,
        None,
        esc.clone(),
    )
    .await
    .unwrap();
    let mut gemini = GeminiLive::default();
    let init = gemini.open(setup).unwrap();
    assert!(
        init["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "Desktop")
    );
    gemini
        .receive(json!({"event_type":"interaction.connected"}))
        .unwrap();
    let args = json!({"steps":[{"op":"press","keys":"a"}],"observe":"none"});
    let batch = gemini
        .receive(
            json!({"event_type":"function_call","call_id":"key","name":"Desktop","arguments":args}),
        )
        .unwrap();
    let (tx, events) = mpsc::channel(1);
    tx.send(batch.events.into_iter().next().unwrap())
        .await
        .unwrap();
    drop(tx);
    let (input, mut output) = mpsc::channel(1);
    let (_continuity_tx, continuity_rx) = mpsc::channel(1);
    let drive = driver::drive(
        call,
        &request,
        events,
        continuity_rx,
        None,
        input,
        interrupt,
        UnixMillis(0),
        duplex::ContextSupport::ToolResultOnly,
        None,
    );
    let interrupt = async {
        let (received, stop, _) = calls.recv().await.unwrap();
        assert_eq!(received, args);
        assert!(!stop.is_cancelled());
        esc.send(1).unwrap();
        tokio::time::timeout(Duration::from_secs(1), stop.cancelled())
            .await
            .unwrap();
    };
    let (done, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(drive, interrupt)
    })
    .await
    .unwrap();
    done.unwrap();
    let Some(Input::Context(result)) = output.recv().await else {
        panic!()
    };
    let frame = gemini.append_context(result).unwrap().send.remove(0);
    assert_eq!(frame["event_type"], "function_result");
    assert_eq!(frame["call_id"], "key");
    assert_eq!(frame["is_error"], true, "{frame}");
    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn realtime_desktop_retains_target_between_batches_and_honors_host_denial() {
    let (fx, session, mut calls) = fixture().await;
    let request = fx.request();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::GeminiLive,
        "live".into(),
        true,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let (status, observed) = call
        .tool(
            "look",
            "Desktop".into(),
            json!({"target":"Editor","observe":"ax"}),
        )
        .await
        .unwrap();
    assert_eq!(status, ToolSettlement::Returned, "{observed}");
    let (_, _, access) = calls.try_recv().unwrap();
    access.run_current().await.unwrap();
    let click = call.tool(
        "act",
        "Desktop".into(),
        json!({
            "observation":observed["observation"],"steps":[{"op":"click","target":[42,12]}]
        }),
    );
    let (result, method) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(click, fx.decide(&session, "deny"))
    })
    .await
    .unwrap();
    assert_eq!(method, "Click");
    let (status, result) = result.unwrap();
    assert_eq!(status, ToolSettlement::Returned, "{result}");
    assert_eq!(result["executed"], 0);
    assert_eq!(result["stop"]["reason"], "denied");
    call.close().await.unwrap();
    assert!(access.run_current().await.is_err());
    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn realtime_escape_cancels_the_whole_queued_unit_but_not_new_desktop_calls() {
    let (fx, _, mut calls) = fixture().await;
    let request = fx.request();
    let (esc, interrupt) = watch::channel(0);
    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        duplex::RealtimeProtocol::Minicpm,
        "live".into(),
        true,
        false,
        None,
        esc.clone(),
    )
    .await
    .unwrap();
    let mut mini = MiniCpmOmniFc::default();
    mini.open(setup).unwrap();
    mini.receive(json!({"type":"session.created"})).unwrap();
    let (tx, events) = mpsc::channel(3);
    let (input, mut output) = mpsc::channel(8);
    let mut enqueue = |tx: &mpsc::Sender<Event>, unit: u64, steps: &[(&str, Value)]| {
        for (id, step) in steps {
            mini.receive(json!({
                "type":"response.tool_call.done", "unit_index":unit, "tool_call_id":id,
                "call":{"name":"Desktop","arguments":{"steps":[step],"observe":"none"}}
            }))
            .unwrap();
        }
        let batch = mini
            .receive(json!({"type":"response.unit.committed","unit_index":unit}))
            .unwrap();
        for event in batch.events {
            tx.try_send(event).unwrap();
        }
    };
    enqueue(
        &tx,
        0,
        &[
            ("first", json!({"op":"press","keys":"a"})),
            ("queued", json!({"op":"windows"})),
        ],
    );
    let (_continuity_tx, continuity_rx) = mpsc::channel(1);
    let drive = driver::drive(
        call,
        &request,
        events,
        continuity_rx,
        None,
        input,
        interrupt,
        UnixMillis(0),
        duplex::ContextSupport::StandaloneEvent,
        None,
    );
    let user = async {
        let (args, stopped, _) = calls.recv().await.unwrap();
        assert_eq!(args["steps"][0]["op"], "press");
        esc.send(1).unwrap();
        stopped.cancelled().await;
        enqueue(&tx, 1, &[("fresh", json!({"op":"apps"}))]);
        drop(tx);
        let (next, _, _) = calls.recv().await.unwrap();
        assert_eq!(next["steps"][0]["op"], "apps");
    };
    let (done, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(drive, user) })
            .await
            .unwrap();
    done.unwrap();
    let mut replies = vec![];
    while let Some(item) = output.recv().await {
        if let Input::Context(duplex::Context::ToolResult { id, is_error, .. }) = item {
            replies.push((id, is_error));
        }
    }
    assert_eq!(
        replies,
        [
            ("first".into(), true),
            ("queued".into(), true),
            ("fresh".into(), false)
        ]
    );
    assert!(calls.try_recv().is_err());
    request.finish().await.unwrap();
    fx.shutdown().await;
}
