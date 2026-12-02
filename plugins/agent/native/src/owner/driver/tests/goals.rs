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

use super::*;
use crate::owner::{GoalControl, notifications::BackgroundApproval, scheduler::BackgroundGrant};
use maka_agent_api::contract::{GoalDetail, GoalView, ScheduledTarget};
use maka_agent_ports::execution::Submit;
use maka_event_log::{
    StoreError,
    writeback::{Notification, Prepared, Statement},
};
use maka_goal::goal::{Arm, Meter, Pending, ScheduleIndex, Scheduled, Status, record_key};
use maka_plugin_core::storage::{Data, Mutation, Store as _};
use std::sync::atomic::AtomicUsize;

struct Sql(&'static str);
impl Statement for Sql {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
        c.execute_batch(self.0)?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

struct Rows(&'static str);
impl Statement for Rows {
    type Value = usize;
    type Output = usize;
    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<usize>, StoreError> {
        let changed = c.execute(self.0, [])?;
        Ok(Prepared {
            value: changed,
            changed: changed > 0,
            notification: Notification::NONE,
        })
    }
    fn committed(changed: usize) -> usize {
        changed
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

async fn stop(rig: &Rig, session: &str, run: RunId) -> TestResult<Value> {
    let mut call = rig
        .client
        .as_ref()
        .unwrap()
        .call(
            "agent",
            "stop".into(),
            json!({"sessionId":session,"runId":run}),
            Attachments::new(),
        )
        .await?;
    call.start().await?;
    assert!(matches!(call.receive().await?, Reply::Prepared { .. }));
    let reply = call.confirm(json!({"test":"stop-goal"})).await?;
    let Reply::Mutation { reply, cleanup } = reply else {
        return Err("stop did not return a mutation".into());
    };
    cleanup?;
    let outcome = match reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Ok(value),
        receipt => Err(format!("stop receipt: {receipt:?}").into()),
    };
    call.close().await?;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_pauses_goal_even_when_it_observes_another_run() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
    let posts = Arc::new(AtomicUsize::new(0));
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
    let serving = model_recovery::serve(listener, posts.clone(), Some(requests)).await?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(30),
        exercise(&mut rig, &posts, &mut received),
    ))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    serving.shutdown().await;
    assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

async fn current(rig: &Rig, session: &str) -> TestResult<GoalDetail> {
    let value = model_recovery::call(
        rig.client.as_ref().unwrap(),
        "agent",
        "goal",
        json!({"sessionId":session}),
    )
    .await?;
    let view: GoalView = serde_json::from_value(value)?;
    assert!(view.enabled);
    view.current.ok_or_else(|| "goal missing".into())
}

async fn model_grant(
    owner: &Owner,
    driver: &NativeDriver,
    session: &str,
) -> TestResult<BackgroundApproval> {
    let NativeBackend::Model { model, .. } = &driver.backend else {
        unreachable!()
    };
    let config = owner.mutable_session(session).await?.configuration;
    Ok(BackgroundApproval {
        target: ScheduledTarget {
            session_id: session.into(),
            workspace: config.workspace,
            permissions: config.permissions,
            boundary_revision: config.boundary_revision,
            binding: config.binding,
        },
        model: ModelSelection {
            service_tier: None,
            connection_id: model.source.accepted.binding.connection_id.clone(),
            model_id: model.source.accepted.binding.model.clone(),
        },
        accepted_model: model.source.accepted.clone(),
        thinking_level: None,
        language: Language::EN,
        sandbox_ceiling: None,
    })
}

async fn background_grant(
    owner: &Arc<Owner>,
    driver: &NativeDriver,
    session: &str,
) -> TestResult<BackgroundGrant> {
    Ok(BackgroundGrant::Model(
        model_grant(owner, driver, session).await?,
    ))
}

/// Arm a Goal with the given pending iteration.
async fn arm(
    owner: &Arc<Owner>,
    driver: &NativeDriver,
    session: &str,
    pending: Pending,
) -> TestResult<()> {
    let grant = background_grant(owner, driver, session).await?;
    let _gate = owner.goals.gate.lock().await;
    owner
        .goals
        .repository
        .arm_with(
            session,
            Arm {
                operation_id: Uuid::new_v4(),
                objective: "keep working".into(),
                grant,
                token_budget: None,
                start: true,
                language: Language::EN,
            },
            Meter::default(),
            Some(pending),
            vec![],
        )
        .await?;
    owner.goals.written();
    Ok(())
}

/// Narrow the Session's tool allowlist without going through Goal creation.
async fn restrict_tools(owner: &Arc<Owner>, session: &str, tools: &[&str]) -> TestResult<()> {
    use maka_agent_api::session::StoredSessionConfiguration;
    use maka_event_log::sessions::SessionMutation;
    let tools: Vec<String> = tools.iter().map(|tool| (*tool).to_owned()).collect();
    let revision = owner.mutable_session(session).await?.revision;
    let change = owner
        .store
        .update_session_metadata(
            session,
            revision,
            |config: &mut StoredSessionConfiguration| {
                config.tools = Some(tools);
                Ok(())
            },
        )
        .await?;
    assert!(matches!(change, SessionMutation::Committed(_)));
    Ok(())
}

async fn exercise(
    rig: &mut Rig,
    posts: &AtomicUsize,
    received: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
) -> TestResult<()> {
    let session = rig
        .start_configured(None, |config| config["goals"] = json!(true))
        .await?;
    rig.assemble(&session).await?;
    let owner = rig
        .captured
        .lock()
        .unwrap()
        .clone()
        .ok_or("owner missing")?;
    let driver = rig.driver.as_ref().unwrap();
    let observed = driver.access.execution().run_id;
    let view = driver.state.frontier(observed).await?;
    arm(
        &owner,
        driver,
        &session,
        Pending::Existing {
            run: observed,
            managed: false,
        },
    )
    .await?;
    let mut spec = view.spec.clone();
    spec.turn_id = Uuid::new_v4().to_string();
    spec.trigger = Trigger::Message {
        message_id: Uuid::new_v4().to_string(),
    };
    let older = Admission::new(spec.clone(), at(), vec![]);
    let older_run = older.run();
    let runs = owner.runs.state().await;
    driver.state.admit(older).await?;
    let older_claim = driver.state.claim(older_run).await?;
    drop(runs);
    spec.turn_id = Uuid::new_v4().to_string();
    spec.trigger = Trigger::Message {
        message_id: Uuid::new_v4().to_string(),
    };
    let later = Admission::new(spec, at(), vec![]);
    let run = later.run();
    let runs = owner.runs.state().await;
    driver.state.admit(later).await?;
    let claim = driver.state.claim(run).await?;
    drop(runs);
    // A worker notice queued before the user's Stop waits for the next Run.
    let source = driver.access.execution().clone();
    let route = owner.return_route(&source).await?;
    let notice = owner
        .prepare_notification(
            &source,
            &route,
            "held-worker-notice",
            |_| "WORKER_NOTICE_WHILE_STOPPED".into(),
            maka_agent_facts::message::MessageOrigin::BotWorker {
                session_id: "worker".into(),
            },
        )
        .await?
        .ok_or("worker notice was not queued")?;
    assert_eq!(
        stop(rig, &session, older_run).await?,
        json!({"requested":true})
    );
    assert_eq!(current(rig, &session).await?.status, Status::Active);

    let writer = rig.store.as_ref().unwrap().data_writer()?;
    writer.write(Sql("CREATE TRIGGER reject_goal_pause BEFORE UPDATE ON plugin_data
            WHEN NEW.package_id = 'maka.agent.goal' AND json_extract(NEW.value_json, '$.status') = 'paused'
            BEGIN SELECT RAISE(ABORT, 'goal_pause_rejected'); END;")).await?;
    let error = stop(rig, &session, run).await.unwrap_err();
    assert!(error.to_string().contains("goal_pause_rejected"), "{error}");
    assert!(!driver.state.frontier(run).await?.stopped);
    assert_eq!(current(rig, &session).await?.status, Status::Active);
    writer.write(Sql("DROP TRIGGER reject_goal_pause")).await?;
    assert_eq!(stop(rig, &session, run).await?, json!({"requested":true}));
    assert!(driver.state.frontier(run).await?.stopped);
    assert!(!driver.state.frontier(observed).await?.stopped);
    assert_eq!(current(rig, &session).await?.status, Status::Paused);

    let mut changes = owner.goal_changes();
    for (ended, ended_claim) in [(older_run, &older_claim), (run, &claim)] {
        let view = driver.state.frontier(ended).await?;
        driver
            .state
            .append(
                ended_claim,
                (&view).into(),
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Cancelled,
                        diagnostic: None,
                    },
                    at(),
                )],
                vec![],
            )
            .await?;
    }
    drop(older_claim);
    drop(claim);
    rig.append(
        vec![Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        }],
        vec![],
    )
    .await?;
    loop {
        changes.borrow_and_update();
        let goal = current(rig, &session).await?;
        assert_eq!(goal.status, Status::Paused);
        assert_eq!(goal.iterations, 1);
        if !goal.pending {
            break;
        }
        changes.changed().await?;
    }
    assert_eq!(driver.state.latest_run(session.clone()).await?, Some(run));
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    let queue = owner.durable.queue();
    assert_eq!(
        queue.read(session.clone()).await?.entries,
        [maka_agent_state::queue::QueueEntry {
            request: notice,
            placement: maka_agent_state::queue::Placement::Held,
        }]
    );

    let goal = current(rig, &session).await?;
    let resumed = model_recovery::call(
            rig.client.as_ref().unwrap(), "agent", "changeGoal",
            json!({"kind":"control","sessionId":session,"goalId":goal.id,"revision":goal.revision,"action":"resume"}),
        ).await?;
    assert_eq!(resumed["kind"], "committed");
    let request = tokio::time::timeout(Duration::from_secs(5), received.recv())
        .await?
        .ok_or("model request channel closed")?;
    assert!(
        request["messages"]
            .as_array()
            .ok_or("missing model messages")?
            .iter()
            .any(|message| message["role"] == "user"
                && message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("keep working"))),
        "resumed request lacks the Goal objective: {request:#}"
    );
    // Resuming the Goal is not blocked by the held notice; its Run reads it.
    assert!(
        request.to_string().contains("WORKER_NOTICE_WHILE_STOPPED"),
        "resumed request lacks the held notice: {request:#}"
    );
    assert!(queue.read(session.clone()).await?.entries.is_empty());
    let continued = driver
        .state
        .latest_run(session.clone())
        .await?
        .ok_or("resumed run missing")?;
    assert_ne!(continued, run);
    assert!(
        matches!(driver.state.frontier(continued).await?.spec.trigger, Trigger::Goal { goal_id } if goal_id == goal.id)
    );

    // A new stop command for the stopped Run cannot undo the explicit resume.
    assert_eq!(stop(rig, &session, run).await?, json!({"requested":true}));
    assert_eq!(current(rig, &session).await?.status, Status::Active);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_tells_the_next_iteration_why_one_failed_and_pauses_after_two() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let serving = MockAiBuilder::new()
        .handler_fn(move |req, _| {
            let _ = requests.send(req.raw_body.clone());
            TurnPlan::http_error(HttpErrorSpec::new(
                400,
                "invalid_request_error",
                "fixture rejected the goal",
            ))
        })
        .start_with_listener(listener)
        .await?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig
            .start_configured(None, |config| config["goals"] = json!(true))
            .await?;
        rig.assemble(&session).await?;
        let owner = rig
            .captured
            .lock()
            .unwrap()
            .clone()
            .ok_or("owner missing")?;
        let driver = rig.driver.as_ref().unwrap();
        arm(
            &owner,
            driver,
            &session,
            Pending::Existing {
                run: driver.access.execution().run_id,
                managed: false,
            },
        )
        .await?;
        let mut changes = owner.goal_changes();
        rig.append(
            vec![Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("fixture failure one".into()),
            }],
            vec![],
        )
        .await?;
        let request = received
            .recv()
            .await
            .ok_or("Goal iteration request missing")?;
        let messages = request["messages"]
            .as_array()
            .ok_or("Goal request messages missing")?;
        let failure_mentions = messages
            .iter()
            .filter(|message| message["content"].to_string().contains("fixture failure one"))
            .count();
        assert_eq!(
            failure_mentions, 1,
            "previous iteration failure must appear once via turn replay without Goal prompt duplication: {request:#}"
        );
        let goal = loop {
            changes.borrow_and_update();
            let goal = current(&rig, &session).await?;
            if goal.status != Status::Active && !goal.pending {
                break goal;
            }
            changes.changed().await?;
        };
        assert_eq!(goal.status, Status::Paused);
        // The observed Run is the first iteration; one dispatched iteration followed.
        assert_eq!(goal.iterations, 2);
        assert!(
            goal.note.contains("fixture rejected the goal"),
            "{}",
            goal.note
        );
        assert!(
            received.try_recv().is_err(),
            "a paused Goal sent another request"
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    serving.shutdown().await;
    match outcome {
        Ok(result) => result??,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_wakeups_and_continuation_preserve_inherited_skill_catalog() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let serving = MockAiBuilder::new()
        .handler_fn(move |req, ctx| {
            let _ = requests.send(req.raw_body.clone());
            let tool = |id, name, args| {
                TurnPlan::new()
                    .push_tool_call(id, name, args)
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::ToolCalls)
            };
            let text = |s| {
                TurnPlan::new()
                    .push_text(s)
                    .with_usage(Usage::new(100, 5))
                    .finish(FinishReason::Stop)
            };
            match ctx.global_turn {
                1 => tool("call-compact", "CompactContext", json!({})),
                2 => text("Compacted checkpoint summary."),
                3 => tool(
                    "call-post-compact",
                    "exec",
                    json!({"code":r#"text("post-compact")"#}),
                ),
                _ => text("Continued after compaction"),
            }
        })
        .start_with_listener(listener)
        .await?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig
            .start_configured(None, |config| config["todo"] = json!(true))
            .await?;
        rig.assemble(&session).await?;
        let driver = rig.driver.as_ref().unwrap();
        let seed = driver.access.execution().run_id;
        let base_spec = driver.state.frontier(seed).await?.spec;
        rig.append(
            vec![Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            }],
            vec![],
        )
        .await?;

        let skill_receipt = |prompt: &str, rev: &str| maka_agent_facts::input::InputReceipt {
            source: maka_agent_facts::composition::SourceRevision {
                kind: maka_agent_facts::composition::SourceKind::Input,
                name: "maka.agent.skills".into(),
                package_id: "maka.skills".into(),
                entry_id: "skills".into(),
                activation: "act".into(),
                revision: rev.into(),
            },
            receipt: serde_json::to_value(maka_skills_api::contract::PreparationRecord {
                revision: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                    .into(),
                metadata_prompt: prompt.into(),
                invocation: Default::default(),
            })
            .unwrap(),
        };
        let message_input = |text: &str, preparation| maka_agent_facts::input::RunInput::Message {
            content: maka_agent_facts::input::MessageInput {
                text: text.into(),
                display_text: None,
                inline_references: None,
                directory_references: None,
                quotes: None,
                attachments: None,
                preparation,
            },
            request_fingerprint: None,
            source_messages: Vec::new(),
        };
        let admit_sealed = |driver: &NativeDriver,
                            base: &maka_agent_facts::durable::RunSpec,
                            trigger: Trigger,
                            input: maka_agent_facts::input::RunInput,
                            terminal: Terminal| {
            let state = driver.state.clone();
            let mut spec = base.clone();
            async move {
                let blob = ContentBlob::json(&input)?;
                spec.turn_id = Uuid::new_v4().to_string();
                spec.trigger = trigger;
                spec.input = blob.reference().clone();
                let admission = Admission::new(spec, at(), vec![blob]);
                let run = admission.run();
                state.admit(admission).await?;
                let claim = state.claim(run).await?;
                let view = state.frontier(run).await?;
                let diagnostic =
                    (terminal == Terminal::Failed).then(|| "scheduled run failed".into());
                state
                    .append(
                        &claim,
                        (&view).into(),
                        vec![Change::new(
                            Fact::RunTerminated {
                                terminal,
                                diagnostic,
                            },
                            at(),
                        )],
                        vec![],
                    )
                    .await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(run)
            }
        };

        // 1. User message with a prepared non-empty skills catalog.
        admit_sealed(
            driver,
            &base_spec,
            Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            },
            message_input("start", vec![skill_receipt("SKILL_CATALOG_ALPHA", "rev-1")]),
            Terminal::Completed,
        )
        .await?;

        // 2. 18 consecutive background wakeups (> old 16-run cap) without skill receipts;
        // the 18th fails and is continued via continueRun.
        let mut last_bg = seed;
        for i in 0..18 {
            let terminal = if i == 17 {
                Terminal::Failed
            } else {
                Terminal::Completed
            };
            last_bg = admit_sealed(
                driver,
                &base_spec,
                Trigger::Schedule {
                    schedule_id: format!("sched-{i}"),
                },
                message_input(&format!("tick {i}"), vec![]),
                terminal,
            )
            .await?;
        }
        let failed_view = driver.state.frontier(last_bg).await?;
        let NativeBackend::Model { model, .. } = &driver.backend else {
            unreachable!()
        };
        let connection_id = &model.source.accepted.binding.connection_id;
        let model_id = &model.source.accepted.binding.model;
        let continued = model_recovery::call(
            rig.client.as_ref().unwrap(),
            "agent",
            "continueRun",
            json!({
                "sessionId": session,
                "sourceRunId": last_bg,
                "sourceHighWater": failed_view.revision,
                "model": {"connectionId": connection_id, "modelId": model_id}
            }),
        )
        .await?;
        assert_eq!(continued["kind"], "started", "{continued}");

        // Continuation must pass replay-signature verification, compact in-run,
        // execute a post-compaction tool call (entering view.baseline.is_some()),
        // and deliver the inherited skills catalog exactly once on every Main step.
        let mut captured: Vec<Value> = Vec::new();
        for i in 0..4 {
            let req = match tokio::time::timeout(Duration::from_secs(5), received.recv()).await {
                Ok(Some(req)) => req,
                other => {
                    let work = model_recovery::call(
                        rig.client.as_ref().unwrap(),
                        "agent",
                        "work",
                        json!({"sessionId":session,"target":{"kind":"run","runId":continued["execution"]["runId"]}}),
                    ).await?;
                    return Err(format!("step {i} stopped ({other:?}); received={} work={work}", captured.len()).into());
                }
            };
            captured.push(req);
        }
        for step in [0_usize, 2, 3] {
            let system = captured[step]["messages"]
                .as_array()
                .and_then(|m| m.iter().find(|msg| msg["role"] == "system"))
                .and_then(|msg| msg["content"].as_str())
                .ok_or("system message missing")?;
            assert_eq!(
                system.matches("SKILL_CATALOG_ALPHA").count(),
                1,
                "step {step} system prompt should inherit SKILL_CATALOG_ALPHA once: {system}"
            );
        }

        let continued_target = json!({"kind":"run","runId":continued["execution"]["runId"]});
        loop {
            let work = model_recovery::call(
                rig.client.as_ref().unwrap(),
                "agent",
                "work",
                json!({"sessionId":session,"target":continued_target}),
            )
            .await?;
            match work["execution"]["state"]["kind"].as_str() {
                Some("completed") => break,
                Some("failed" | "cancelled") => {
                    return Err(format!("continuation failed: {work}").into());
                }
                _ => tokio::task::yield_now().await,
            }
        }

        // 3. An interactive user turn without any skill receipt (e.g. unconfigured
        // skill library) does not inherit prior skills and terminates inheritance
        // for subsequent background wakeups.
        let bare_user = admit_sealed(
            driver,
            &base_spec,
            Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            },
            message_input("bare user turn", vec![]),
            Terminal::Completed,
        )
        .await?;
        let bare_view = driver.state.frontier(bare_user).await?;
        let bare_input = message_input("bare user turn", vec![]);
        let mut system = None;
        super::super::super::driver_model::resolve_input_skills(
            &driver.state,
            &bare_view,
            &bare_input,
            &mut system,
        )
        .await?;
        assert!(
            system.is_none(),
            "interactive user turn without receipt must not inherit prior skills: {system:?}"
        );

        let after_bare = admit_sealed(
            driver,
            &base_spec,
            Trigger::Schedule {
                schedule_id: "sched-after-bare".into(),
            },
            message_input("tick after bare user", vec![]),
            Terminal::Completed,
        )
        .await?;
        let after_bare_view = driver.state.frontier(after_bare).await?;
        let after_bare_input = message_input("tick after bare user", vec![]);
        let mut system = None;
        super::super::super::driver_model::resolve_input_skills(
            &driver.state,
            &after_bare_view,
            &after_bare_input,
            &mut system,
        )
        .await?;
        assert!(
            system.is_none(),
            "background wakeup after interactive user turn without skills must not resurrect old skills: {system:?}"
        );

        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    serving.shutdown().await;
    match outcome {
        Ok(result) => result??,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

async fn wait_until(deadline: Duration, condition: impl Fn() -> bool) -> TestResult<()> {
    let start = tokio::time::Instant::now();
    while !condition() {
        if start.elapsed() >= deadline {
            return Err("condition was not met before the deadline".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

/// A corrupt derived schedule record makes `tick_goals` fail. Repairing it with raw
/// SQL emits no notification, so only the producer's own retry timer can observe the
/// recovery and release the retirement hint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_goal_schedule_read_failure_retries_until_the_store_recovers() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(30),
        goal_retry_recovery(&mut rig),
    ))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

async fn goal_retry_recovery(rig: &mut Rig) -> TestResult<()> {
    let session = rig
        .start_configured(None, |config| config["goals"] = json!(true))
        .await?;
    rig.assemble(&session).await?;
    let owner = rig
        .captured
        .lock()
        .unwrap()
        .clone()
        .ok_or("owner missing")?;
    // The producer's first successful tick materializes the derived schedule record
    // and clears the retirement hint.
    wait_until(Duration::from_secs(5), || !owner.goals.keeps_host_awake()).await?;

    let writer = rig.store.as_ref().unwrap().data_writer()?;
    let corrupted = writer
        .write(Rows(
            "UPDATE plugin_data SET value_json='{}' \
             WHERE package_id='maka.agent.goal' AND scope_id='profile' AND key LIKE '%schedule'",
        ))
        .await?;
    assert_eq!(corrupted, 1, "expected exactly one Goal schedule record");
    // Wake the producer without touching the retirement hint itself.
    rig.store
        .as_ref()
        .unwrap()
        .owned_root()?
        .control_source_changed();
    wait_until(Duration::from_secs(5), || owner.goals.keeps_host_awake()).await?;

    let repaired = writer
        .write(Rows(
            "UPDATE plugin_data SET value_json='{\"sessions\":{}}' \
             WHERE package_id='maka.agent.goal' AND scope_id='profile' AND key LIKE '%schedule'",
        ))
        .await?;
    assert_eq!(repaired, 1, "expected exactly one Goal schedule record");
    wait_until(Duration::from_secs(10), || !owner.goals.keeps_host_awake()).await?;
    Ok(())
}

/// Rebuilding the derived index must key an undecodable Goal record by its
/// persisted `sessionId`, never by the storage hash in the record key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_schedule_rebuild_keys_undecodable_records_by_session_id() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(30),
        goal_schedule_rebuild(&mut rig),
    ))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

async fn goal_schedule_rebuild(rig: &mut Rig) -> TestResult<()> {
    let _session = rig.start().await?;
    let owner = rig
        .captured
        .lock()
        .unwrap()
        .clone()
        .ok_or("owner missing")?;
    // The pump takes this gate before rebuilding; hold it so the fixture owns
    // the schedule record for the whole test.
    let _gate = owner.goals.gate.lock().await;

    let session = "synthetic-index-key";
    let key = record_key(session);
    let hash = key.strip_prefix("session/").ok_or("record key prefix")?;
    write_goal_record(&owner, key.clone(), json!({"sessionId": session})).await?;
    clear_schedule(&owner).await?;

    let index = owner.goals.repository.schedule().await?;
    assert!(
        matches!(index.sessions.get(session), Some(Scheduled::Ready)),
        "index must be keyed by the Goal session id"
    );
    assert!(
        !index.sessions.contains_key(hash),
        "index must not use the storage hash"
    );
    let persisted = persisted_schedule(&owner).await?;
    assert!(matches!(
        persisted.sessions.get(session),
        Some(Scheduled::Ready)
    ));
    assert!(!persisted.sessions.contains_key(hash));

    // A record that cannot name its session is skipped instead of poisoning the index.
    let unnamed = "synthetic-unnamed";
    let unnamed_key = record_key(unnamed);
    let unnamed_hash = unnamed_key
        .strip_prefix("session/")
        .ok_or("record key prefix")?;
    write_goal_record(&owner, unnamed_key.clone(), json!({"unrelated": true})).await?;
    assert!(
        clear_schedule(&owner).await?,
        "schedule was not persisted after the first rebuild"
    );
    let index = owner.goals.repository.schedule().await?;
    assert!(matches!(
        index.sessions.get(session),
        Some(Scheduled::Ready)
    ));
    assert!(!index.sessions.contains_key(unnamed));
    assert!(!index.sessions.contains_key(unnamed_hash));

    // A sessionId that contradicts the record key is not trusted.
    let record_owner = "synthetic-record-owner";
    let index_owner = "synthetic-index-owner";
    write_goal_record(
        &owner,
        record_key(record_owner),
        json!({"sessionId": index_owner}),
    )
    .await?;
    assert!(
        clear_schedule(&owner).await?,
        "schedule was not persisted after the second rebuild"
    );
    let index = owner.goals.repository.schedule().await?;
    assert!(!index.sessions.contains_key(index_owner));
    assert!(!index.sessions.contains_key(record_owner));

    // Leave the store clean for the pump's next rebuild.
    delete_goal_record(&owner, key).await?;
    delete_goal_record(&owner, unnamed_key).await?;
    delete_goal_record(&owner, record_key(record_owner)).await?;
    clear_schedule(&owner).await?;
    Ok(())
}

async fn write_goal_record(owner: &Arc<Owner>, key: String, value: Value) -> TestResult<()> {
    owner
        .goals
        .storage
        .batch(vec![Mutation {
            key,
            expected_revision: None,
            data: Data::Present(value),
        }])
        .await?;
    Ok(())
}

async fn delete_goal_record(owner: &Arc<Owner>, key: String) -> TestResult<bool> {
    let Some(record) = owner.goals.storage.read(key.clone()).await? else {
        return Ok(false);
    };
    owner
        .goals
        .storage
        .batch(vec![Mutation {
            key,
            expected_revision: Some(record.revision),
            data: Data::Deleted,
        }])
        .await?;
    Ok(true)
}

async fn clear_schedule(owner: &Arc<Owner>) -> TestResult<bool> {
    delete_goal_record(owner, "schedule".into()).await
}

async fn persisted_schedule(owner: &Arc<Owner>) -> TestResult<ScheduleIndex> {
    let record = owner
        .goals
        .storage
        .read("schedule".into())
        .await?
        .ok_or("schedule record missing")?;
    let value = record.data.value().ok_or("schedule record deleted")?;
    Ok(serde_json::from_value(value.clone())?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_pauses_when_its_continuation_lacks_the_status_tool() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig
            .start_configured(None, |config| config["goals"] = json!(true))
            .await?;
        rig.assemble(&session).await?;
        let owner = rig
            .captured
            .lock()
            .unwrap()
            .clone()
            .ok_or("owner missing")?;
        let driver = rig.driver.as_ref().unwrap();
        // A Goal can outlive the settings that admitted its first iteration. Narrow
        // the Session's tools so continuation capture succeeds without GoalStatus.
        restrict_tools(&owner, &session, &["Read"]).await?;

        // 1) After the observed iteration completes, pausing must happen before
        // reserve() so iterations is not bumped to 2 for a run that never starts.
        arm(
            &owner,
            driver,
            &session,
            Pending::Existing {
                run: driver.access.execution().run_id,
                managed: false,
            },
        )
        .await?;
        let mut changes = owner.goal_changes();
        rig.append(
            vec![Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            }],
            vec![],
        )
        .await?;
        let before_reserve = loop {
            changes.borrow_and_update();
            let goal = current(&rig, &session).await?;
            if goal.status != Status::Active && !goal.pending {
                break goal;
            }
            changes.changed().await?;
        };
        assert_eq!(before_reserve.status, Status::Paused);
        assert!(!before_reserve.pending);
        assert_eq!(before_reserve.iterations, 1);
        assert_eq!(
            before_reserve.note,
            maka_agent_facts::i18n::goal::pause_for_settings(Language::EN)
        );
        wait_until(Duration::from_secs(5), || !owner.goals.keeps_host_awake()).await?;

        // Cancel so we can also exercise an already-reserved Pending::Dispatch.
        let mut saved = owner
            .goals
            .repository
            .read(&session)
            .await?
            .ok_or("goal missing")?;
        saved.goal.control(GoalControl::Cancel)?;
        owner.goals.save(saved).await?;

        // 2) Already reserved Pending::Dispatch: pausing clears pending and drops from schedule.
        arm(
            &owner,
            driver,
            &session,
            Pending::Dispatch {
                request: Submit {
                    operation_id: format!("goal-dispatch-{}", Uuid::new_v4()),
                    session_id: session.clone(),
                    orchestration_mode: None,
                    content: "stay on the objective".into(),
                },
            },
        )
        .await?;
        let after_reserve = loop {
            changes.borrow_and_update();
            let goal = current(&rig, &session).await?;
            if goal.id != before_reserve.id && goal.status != Status::Active && !goal.pending {
                break goal;
            }
            changes.changed().await?;
        };
        assert_eq!(after_reserve.status, Status::Paused);
        assert!(!after_reserve.pending);
        assert_eq!(after_reserve.iterations, 1);
        assert_eq!(
            after_reserve.note,
            maka_agent_facts::i18n::goal::pause_for_settings(Language::EN)
        );
        assert!(
            owner
                .durable
                .queue()
                .read(session.clone())
                .await?
                .entries
                .is_empty(),
            "a paused Goal enqueued a continuation"
        );
        wait_until(Duration::from_secs(5), || !owner.goals.keeps_host_awake()).await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    match outcome {
        Ok(result) => result??,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_goal_reconciles_usage_before_admission() -> TestResult<()> {
    use UsageTiming::*;
    for (timing, cap, revised_cap, usage, remaining) in [
        (AfterEnqueue, None, None, None, Some(None)),
        (AfterEnqueue, Some(100), None, Some(30), Some(Some(70))),
        (AfterEnqueue, Some(100), Some(90), Some(30), Some(Some(60))),
        (AfterEnqueue, Some(100), None, Some(100), None),
        (AfterEnqueue, Some(100), None, None, None),
        (BeforeGoal, Some(100), None, None, Some(Some(100))),
        (BeforeEnqueue, Some(100), None, Some(100), None),
    ] {
        let mut rig = Rig::new()?;
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let server = MockAiBuilder::new()
            .handler_fn(|_, _| TurnPlan::new().push(TurnEvent::Stall))
            .start_with_listener(listener)
            .await?;
        let outcome = AssertUnwindSafe(tokio::time::timeout(
            Duration::from_secs(15),
            queued_goal_case(&mut rig, timing, cap, revised_cap, usage, remaining),
        ))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        server.shutdown().await;
        assert!(
            matches!(&outcome, Ok(Ok(Ok(())))),
            "{timing:?}: cap={cap:?}, revised_cap={revised_cap:?}, usage={usage:?}: {outcome:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageTiming {
    BeforeGoal,
    BeforeEnqueue,
    AfterEnqueue,
}

async fn queued_goal_case(
    rig: &mut Rig,
    timing: UsageTiming,
    cap: Option<u64>,
    revised_cap: Option<u64>,
    usage: Option<u64>,
    remaining: Option<Option<u64>>,
) -> TestResult<()> {
    use maka_agent_facts::{
        accounting::{AuxiliarySource, ModelEvidence, Outcome},
        context::ModelPurpose,
        model::ModelUsage,
    };
    use maka_agent_state::{queue::MessageResolution, usage::AuxiliarySpec};

    let session = rig
        .start_configured(None, |config| config["goals"] = json!(true))
        .await?;
    rig.assemble(&session).await?;
    let owner = rig
        .captured
        .lock()
        .unwrap()
        .clone()
        .ok_or("owner missing")?;
    let driver = rig.driver.as_ref().ok_or("driver missing")?;
    let execution = driver.access.execution().clone();
    let prior_run = execution.run_id;
    let approval = model_grant(&owner, driver, &session).await?;
    let binding = approval.accepted_model.binding.clone();
    let account = async {
        let (journal, started) = owner.durable.usage().auxiliary(
            AuxiliarySpec {
                schema_version: 1,
                owner: owner.run_owner(),
                session: session.clone(),
                source: AuxiliarySource::Agent {
                    execution,
                    operation_id: "late-auxiliary".into(),
                },
                accounting: ModelEvidence {
                    model_id: binding.model.clone(),
                    binding,
                    purpose: ModelPurpose::Main,
                    quote: None,
                },
                language: Language::EN,
            },
            at(),
        )?;
        journal.append(started).await?;
        if let Some(tokens) = usage {
            journal
                .append(journal.usage(
                    ModelUsage {
                        input_tokens: Some(tokens),
                        output_tokens: Some(0),
                        ..Default::default()
                    },
                    at(),
                ))
                .await?;
        }
        journal
            .append(journal.settlement(Outcome::Aborted, at()))
            .await?;
        assert_eq!(
            owner.goal_meter(&session).await?,
            Meter {
                known: usage.unwrap_or(0),
                missing: if usage.is_some() { 0 } else { 2 },
            }
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    };
    tokio::pin!(account);
    if timing == UsageTiming::BeforeGoal {
        account.as_mut().await?;
    }
    let baseline = owner.goal_meter(&session).await?;

    // Reserve the outbox while the prior Run is still active. The real Goal
    // producer can enqueue it, but the Session cannot admit it yet.
    let gate = owner.goals.gate.lock().await;
    owner
        .goals
        .repository
        .arm(
            &session,
            Arm {
                operation_id: Uuid::new_v4(),
                objective: "keep working".into(),
                grant: BackgroundGrant::Model(approval),
                token_budget: cap,
                start: true,
                language: Language::EN,
            },
            baseline,
        )
        .await?;
    let mut saved = owner
        .goals
        .repository
        .read(&session)
        .await?
        .ok_or("Goal missing")?;
    assert!(saved.goal.reserve()?);
    let Some(Pending::Dispatch { request }) = &saved.goal.pending else {
        return Err("Goal did not reserve its dispatch".into());
    };
    let message = format!("m_{}", request.operation_id);
    owner.goals.save(saved).await?;
    if timing == UsageTiming::BeforeEnqueue {
        account.as_mut().await?;
    }
    let queue = owner.durable.queue();
    let mut changes = owner.durable.subscribe()?;
    drop(gate);

    let frozen = if timing == UsageTiming::BeforeEnqueue {
        None
    } else {
        let frozen = loop {
            changes.borrow_and_update();
            if let Some(entry) = queue
                .read(session.clone())
                .await?
                .entries
                .into_iter()
                .find(|entry| entry.request.message_id == message)
            {
                break entry.request;
            }
            changes.changed().await?;
        };
        assert!(frozen.spec.budget.tokens.is_none());
        if revised_cap.is_some() {
            let _gate = owner.goals.gate.lock().await;
            let mut saved = owner
                .goals
                .repository
                .read(&session)
                .await?
                .ok_or("Goal missing")?;
            saved.goal.arm.token_budget = revised_cap;
            owner.goals.save(saved).await?;
        }
        if timing == UsageTiming::AfterEnqueue {
            account.as_mut().await?;
        }
        Some(frozen)
    };
    rig.append(
        vec![Fact::RunTerminated {
            terminal: Terminal::Cancelled,
            diagnostic: None,
        }],
        vec![],
    )
    .await?;

    loop {
        changes.borrow_and_update();
        match (
            remaining,
            queue
                .resolve_message(session.clone(), message.clone())
                .await?,
        ) {
            (Some(tokens), MessageResolution::Delivered { run, shared: false }) => {
                let spec = owner.durable.frontier(run).await?.spec;
                let frozen = frozen.as_ref().ok_or("Goal enqueued past its limit")?;
                assert_eq!(spec.budget.tokens, tokens);
                assert_eq!(spec.budget_basis, frozen.spec.budget_basis);
                let history = owner
                    .durable
                    .session_history(owner.run_owner(), session.clone());
                let cut = history.capture().await?;
                let admitted = owner.durable.history(run, 0, 1).await?.remove(0);
                let sequence = history
                    .fact_sequence(&cut, run, admitted.id)
                    .await?
                    .ok_or("admission missing from session history")?;
                let sources = history.sources(&cut, sequence, None, 1).await?;
                assert_eq!(
                    sources
                        .sources
                        .first()
                        .ok_or("queue source missing")?
                        .request,
                    *frozen
                );
                return Ok(());
            }
            (None, MessageResolution::Cancelled) if timing != UsageTiming::BeforeEnqueue => {
                let saved = owner
                    .goals
                    .repository
                    .read(&session)
                    .await?
                    .ok_or("Goal missing")?;
                assert_eq!(saved.goal.status, Status::BudgetLimited);
                if saved.goal.pending.is_none() {
                    assert_eq!(
                        owner.durable.latest_run(session.clone()).await?,
                        Some(prior_run)
                    );
                    return Ok(());
                }
            }
            (None, MessageResolution::Missing) if timing == UsageTiming::BeforeEnqueue => {
                let saved = owner
                    .goals
                    .repository
                    .read(&session)
                    .await?
                    .ok_or("Goal missing")?;
                if saved.goal.pending.is_none() {
                    assert_eq!(saved.goal.status, Status::BudgetLimited);
                    assert_eq!(
                        owner.durable.latest_run(session.clone()).await?,
                        Some(prior_run)
                    );
                    return Ok(());
                }
            }
            (_, MessageResolution::Pending) => {}
            (None, MessageResolution::Delivered { .. }) => {
                return Err("ineligible Goal admitted".into());
            }
            (_, state) => {
                return Err(format!("unexpected original message resolution: {state:?}").into());
            }
        }
        changes.changed().await?;
    }
}
