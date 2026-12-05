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
use maka_agent_api::contract::{WorkspaceAccess, WorkspacePermissions};

async fn commit_mutation(rig: &Rig, method: &str, input: Value) -> TestResult<Value> {
    let mut call = rig
        .client
        .as_ref()
        .unwrap()
        .call("agent", method.into(), input, Attachments::new())
        .await?;
    call.start().await?;
    assert!(matches!(call.receive().await?, Reply::Prepared { .. }));
    let Reply::Mutation { reply, cleanup } =
        call.confirm(json!({"test":"permission-boundary"})).await?
    else {
        return Err(format!("{method} did not return a mutation receipt").into());
    };
    cleanup?;
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        cleanup: OperationCleanup::Confirmed,
    } = &reply.receipt
    else {
        return Err(format!("{method} did not commit: {:?}", reply.receipt).into());
    };
    let value = value.clone();
    call.close().await?;
    Ok(value)
}

async fn update_permissions(
    rig: &Rig,
    session: &str,
    expected_revision: u64,
    access: WorkspaceAccess,
    request_permissions: bool,
    revoke_grants: bool,
) -> TestResult<Value> {
    commit_mutation(
        rig,
        "metadata",
        json!({
            "sessionId":session,
            "expectedRevision":expected_revision,
            "title":"Permission metadata regression",
            "labels":[],
            "permissions":{
                "settings":{"access":access,"requestPermissions":request_permissions},
                "revokeGrants":revoke_grants,
            },
        }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_metadata_preserves_boundary_and_checks_idle_before_enabling_requests() {
    let mut rig = Rig::new().unwrap();
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let session = rig.start().await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let mut previous = owner.mutable_session(&session).await?;
        let initial = previous.configuration.permissions.clone();
        let changed_access = match initial.access {
            WorkspaceAccess::ReadOnly => WorkspaceAccess::WorkspaceWrite,
            WorkspaceAccess::WorkspaceWrite | WorkspaceAccess::DangerFullAccess => {
                WorkspaceAccess::ReadOnly
            }
        };
        for (access, requests, revoke, preserves_basis) in [
            (initial.access, !initial.request_permissions, false, true),
            (initial.access, initial.request_permissions, false, true),
            (changed_access, false, false, false),
            (changed_access, false, true, false),
        ] {
            let result =
                update_permissions(&rig, &session, previous.revision, access, requests, revoke)
                    .await?;
            assert_eq!(result["kind"], "committed", "metadata mutation: {result}");
            let current = owner.mutable_session(&session).await?;
            assert_eq!(
                serde_json::to_value(&current.configuration.permissions)?,
                json!({"access":access,"requestPermissions":requests}),
            );
            assert_eq!(
                current.configuration.permission_basis()
                    == previous.configuration.permission_basis(),
                preserves_basis,
                "permission basis after access={access:?}, requests={requests}, revoke={revoke}",
            );
            previous = current;
        }
        let enabled = update_permissions(
            &rig,
            &session,
            previous.revision,
            changed_access,
            true,
            false,
        )
        .await?;
        assert_eq!(
            enabled["kind"], "committed",
            "enabling while idle: {enabled}"
        );
        let enabled = owner.mutable_session(&session).await?;
        assert_eq!(
            enabled.configuration.permission_basis(),
            previous.configuration.permission_basis()
        );

        rig.assemble(&session).await?;
        let disabled = update_permissions(
            &rig,
            &session,
            enabled.revision,
            changed_access,
            false,
            false,
        )
        .await?;
        assert_eq!(
            disabled["kind"], "committed",
            "disabling while active: {disabled}"
        );
        let disabled = owner.mutable_session(&session).await?;
        assert!(!disabled.configuration.permissions.request_permissions);
        assert_eq!(
            disabled.configuration.permission_basis(),
            enabled.configuration.permission_basis()
        );

        let rejected = update_permissions(
            &rig,
            &session,
            disabled.revision,
            changed_access,
            true,
            false,
        )
        .await?;
        assert_eq!(rejected, json!({"kind":"rejected","reason":"busy"}));
        let unchanged = owner.mutable_session(&session).await?;
        assert_eq!(unchanged.revision, disabled.revision);
        assert!(!unchanged.configuration.permissions.request_permissions);
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(
        matches!(&outcome, Ok(Ok(Ok(())))),
        "permission metadata regression: {outcome:?}"
    );
    assert!(
        cleanup.is_empty(),
        "permission metadata fixture cleanup: {cleanup:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_computer_preview_survives_accepted_input_but_not_stop() {
    retained_preview_after_input(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_computer_preview_released_run_is_not_a_persistence_failure() {
    retained_preview_after_input(false).await;
}

async fn retained_preview_after_input(stop: bool) {
    use crate::owner::access::preview_fixture;
    use maka_agent_facts::tool_call::{ToolCallIdentity, ToolOrigin};
    use maka_agent_facts::tools::ToolCallContext;

    use maka_agent_facts::tool_output::{AcceptedToolResult, DurableToolProjection};

    let mut rig = Rig::new().unwrap();
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let session = rig.start().await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let current = owner.mutable_session(&session).await?;
        let result = update_permissions(
            &rig,
            &session,
            current.revision,
            WorkspaceAccess::DangerFullAccess,
            false,
            false,
        )
        .await?;
        assert_eq!(result["kind"], "committed");
        rig.assemble(&session).await?;
        let attempt = rig.attempt().await?;
        let (key, _) = rig
            .tool(attempt, "cua_repl", "preview-input", json!({}))
            .await?;
        let driver = rig.driver.as_ref().unwrap();
        let execution = driver.access.execution().clone();
        let before = driver.state.frontier(execution.run_id).await?;
        let context = ToolCallContext {
            execution: execution.clone(),
            operation_id: format!("{}:{}", key.attempt, key.call),
            call: ToolCallIdentity {
                tool_call_id: key.call.clone(),
                origin: ToolOrigin::Provider {
                    link: AgentStepLink {
                        run: execution.run_id,
                        step: before.attempts[&attempt].step,
                        attempt,
                    },
                },
            },
            custody: Some(driver.access.custody().clone()),
        };
        // Logical Host-bound state, not a physical dispatch/receipt claim.
        let original = serde_json::from_value(json!({
            "source":{"stateDomain":"a".repeat(64),"deployment":Uuid::new_v4(),"revision":1},
            "namespace":[Uuid::new_v4()], "export":"computer","method":"evaluate",
            "operation":Uuid::new_v4(),"fingerprint":format!("sha256-{}", "a".repeat(64)),
            "contract":{"name":"maka.workspace.Computer","version":1,"transport":"remote",
                "digest":format!("sha256-{}", "b".repeat(64))},
            "recovery":"journal_v1"
        }))?;
        let input = preview_fixture(driver.access.clone(), context, original).await?;
        let basis = input.current().await?.permission_basis();
        let preview = input.retain_preview(&basis).await?;
        let target = maka_workspace_api::computer::target();
        preview.granted(&target).await?;

        let returned = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: ReturnedToolResult {
                output: ToolOutput::Json(json!({"done":true})),
                projection: DurableToolProjection::Json {
                    value: json!({"done":true}),
                },
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            },
        })?;
        let accepted = ContentBlob::json(&AcceptedToolResult::Local {
            result: returned.reference().clone(),
        })?;
        rig.append(
            vec![
                Fact::LocalToolReturned {
                    tool: key.clone(),
                    settlement: ToolSettlement::Returned,
                    result: returned.reference().clone(),
                    is_error: false,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: key,
                    result: accepted.reference().clone(),
                    outcome: AcceptedResult::Succeeded,
                },
            ],
            vec![returned, accepted],
        )
        .await?;
        let active = driver.access.fresh().await?;
        assert!(!active.stopped && active.terminal.is_none());
        assert_eq!(active.run, execution.run_id);
        assert_eq!(active.current_attempt, Some(attempt));
        // Accepted tools leave the hot frontier; rejection need not name settlement.
        let input_current = input.current().await.map(|_| ());
        assert!(
            matches!(&input_current, Err(ToolError::Failed(_))),
            "Accepted input remained usable: {input_current:?}",
        );
        assert!(
            input.retain_preview(&basis).await.is_err(),
            "Settled input minted new read authority"
        );
        input.run_current().await?;
        let revision = driver.state.frontier(execution.run_id).await?.revision;
        let producer = maka_computer_use::ExecutionCorrelation::new(execution.run_id.to_string()).unwrap();
        let other = maka_computer_use::ExecutionCorrelation::new("another-execution").unwrap();
        assert!(matches!(preview.native_current(&other).await, Err(ToolError::Failed(_))));
        for _ in 0..3 {
            preview.granted(&target).await?;
            preview.native_current(&producer).await?;
        }
        assert_eq!(
            driver.state.frontier(execution.run_id).await?.revision,
            revision,
            "Read-only preview appended durable facts"
        );

        if stop {
            rig.append(
                vec![Fact::StopRequested {
                    diagnostic: "preview-stop".into(),
                    requester: maka_agent_facts::durable::StopRequester::Internal,
                }],
                vec![],
            )
            .await?;
            assert!(input.run_current().await.is_err());
            assert!(
                preview.current().await.is_err(),
                "Old preview survived Stop"
            );
            assert!(preview.granted(&target).await.is_err());
        }

        rig.lease.take().unwrap().finish();
        let retired = preview.current().await.map(|_| ());
        assert!(
            matches!(&retired, Err(ToolError::Failed(message)) if message == "Computer preview Run retired"),
            "Released Run work was not ordinary preview retirement: {retired:?}",
        );
        assert!(matches!(preview.granted(&target).await, Err(ToolError::Failed(_))));
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(
        matches!(&outcome, Ok(Ok(Ok(())))),
        "retained preview regression: {outcome:?}"
    );
    assert!(cleanup.is_empty(), "preview fixture cleanup: {cleanup:?}");
}

#[tokio::test]
async fn external_host_tools_respect_session_sandbox() -> TestResult<()> {
    use maka_agent_facts::{
        cells::{CellId, CellOwner},
        external_effects::ExternalEffectKey,
        tool_call::ToolOrigin,
    };
    use maka_sandbox::{Sandbox, filesystem::Access};

    for mode in [
        WorkspaceAccess::DangerFullAccess,
        WorkspaceAccess::WorkspaceWrite,
    ] {
        let mut rig = Rig::new()?;
        let result = async {
            let session = rig
                .start_configured(None, |config| {
                    config["external"] = json!({"runtimes":{"codex":true}});
                })
                .await?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let revision = owner.mutable_session(&session).await?.revision;
            let update = update_permissions(&rig, &session, revision, mode, false, false).await?;
            assert_eq!(update["kind"], "committed", "{update}");
            let budget = Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            };
            rig.assemble_backend(&session, budget, false, true).await?;
            let access = &rig.driver.as_ref().unwrap().access;
            let run = access.execution().run_id;
            let key = ExternalEffectKey {
                task: ExternalTaskId::new(),
                operation: Uuid::new_v4(),
            };
            let direct = ToolOrigin::External {
                task: key.task,
                operation: key.operation,
                package_id: "maka.agent".into(),
                entry_id: "maka.agent".into(),
                activation: "fixture".into(),
            };
            let nested = ToolOrigin::CodeCell {
                cell: CellId::for_external(run, key),
                owner: CellOwner::External { run, key },
                parent_operation_id: "exec".into(),
                parent_tool_call_id: "exec".into(),
            };
            Ok::<_, Box<dyn Error + Send + Sync>>([
                access.sandbox_floor(&direct).await?,
                access.sandbox_floor(&nested).await?,
            ])
        }
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        for floor in result? {
            if mode == WorkspaceAccess::DangerFullAccess {
                assert_eq!(floor, Sandbox::Disabled);
            } else {
                let Sandbox::Managed { filesystem, .. } = floor else {
                    panic!("expected the workspace sandbox, got {floor:?}");
                };
                assert_eq!(
                    filesystem
                        .compile()?
                        .access(&maka_sandbox::native_task_namespace()?),
                    Access::Deny
                );
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_keeps_parent_permissions_for_user_and_caps_agent_caller() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        // Rig configures installation settings.permissions as ReadOnly / requestPermissions=false.
        let parent_id = rig.start().await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let parent = owner.mutable_session(&parent_id).await?;
        let full_access = WorkspacePermissions {
            access: WorkspaceAccess::DangerFullAccess,
            request_permissions: true,
        };
        let upgraded = update_permissions(
            &rig,
            &parent_id,
            parent.revision,
            full_access.access,
            full_access.request_permissions,
            false,
        )
        .await?;
        assert_eq!(upgraded["kind"], "committed", "{upgraded}");
        let parent = owner.mutable_session(&parent_id).await?;

        let user_fork = commit_mutation(
            &rig,
            "fork",
            json!({
                "sessionId": parent_id,
                "expectedRevision": parent.revision,
                "position": {"kind": "end"},
                "title": "User side question",
                "labels": [],
                "side": true,
            }),
        )
        .await?;
        assert_eq!(user_fork["kind"], "forked", "{user_fork}");
        let user_fork_id = user_fork["session"]["id"]
            .as_str()
            .ok_or("user fork id missing")?;
        let user_fork_session = owner.mutable_session(user_fork_id).await?;
        assert_eq!(user_fork_session.configuration.permissions, full_access);
        assert_eq!(user_fork_session.configuration.parent_session_id, None);

        let caller_created = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "Lower-privileged agent caller",
                "labels": [],
                "workspace": {"kind": "directory", "path": rig.directory.path().join("workspace")},
            }),
        )
        .await?;
        assert_eq!(caller_created["kind"], "created", "{caller_created}");
        let caller_id = caller_created["session"]["id"]
            .as_str()
            .ok_or("caller session id missing")?
            .to_owned();
        let caller = owner.mutable_session(&caller_id).await?;
        let caller_ceiling = WorkspacePermissions {
            access: WorkspaceAccess::WorkspaceWrite,
            request_permissions: false,
        };
        let caller_updated = update_permissions(
            &rig,
            &caller_id,
            caller.revision,
            caller_ceiling.access,
            caller_ceiling.request_permissions,
            false,
        )
        .await?;
        assert_eq!(caller_updated["kind"], "committed", "{caller_updated}");

        rig.assemble(&caller_id).await?;
        let driver = rig.driver.as_ref().unwrap();
        let target = maka_plugin_core::contract::ServiceTarget::Export {
            name: "agent".into(),
        };
        let request = owner
            .services
            .select_method(&target, "sessionCreate")?
            .request_with_work(
                maka_capabilities::call::Identity::Agent {
                    execution: driver.access.execution().clone(),
                    operation_id: None,
                },
                CancellationToken::new(),
                driver.access.custody().clone(),
            )?;
        let completed = request
            .begin_mutation_target(
                &target,
                "sessionCreate".into(),
                json!({
                    "title": "Agent fork of full-access session",
                    "forkFrom": {"sessionId": parent_id, "expectedRevision": parent.revision},
                }),
                Uuid::new_v4(),
                json!({"test": "agent-fork-ceiling"}),
                Attachments::new(),
            )?
            .await?
            .completion()
            .await;
        completed.cleanup?;
        request.finish().await?;
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value: agent_fork },
                },
            cleanup: OperationCleanup::Confirmed,
        } = completed.reply.receipt
        else {
            return Err(format!("agent fork did not commit: {:?}", completed.reply.receipt).into());
        };
        assert_eq!(agent_fork["kind"], "forked", "{agent_fork}");
        let agent_fork_id = agent_fork["session"]["id"]
            .as_str()
            .ok_or("agent fork id missing")?;
        let agent_fork_session = owner.mutable_session(agent_fork_id).await?;
        assert_eq!(agent_fork_session.configuration.permissions, caller_ceiling);
        assert_eq!(
            agent_fork_session
                .configuration
                .parent_session_id
                .as_deref(),
            Some(caller_id.as_str())
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(
        matches!(&outcome, Ok(Ok(Ok(())))),
        "fork permissions regression: {outcome:?}"
    );
    assert!(
        cleanup.is_empty(),
        "fork permissions fixture cleanup: {cleanup:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_agent_sessions_default_to_full_access_without_escalating_child_callers()
-> TestResult<()> {
    use maka_agent_facts::{
        cells::{CellId, CellOwner},
        external_effects::ExternalEffectKey,
        tool_call::ToolOrigin,
    };
    use maka_sandbox::Sandbox;

    let mut rig = Rig::new()?;
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let _seed = rig
            .start_configured(None, |config| {
                config["external"] = json!({"runtimes": {"codex": true}});
            })
            .await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let workspace = rig.directory.path().join("workspace");
        let external_backend = json!({
            "kind": "executor",
            "selection": { "executor": "external", "settings": { "runtime": "codex" } }
        });

        // 1. User-created external agent session defaults to DangerFullAccess even when
        // chat_defaults.sandbox_mode is WorkspaceWrite, so external MCP/CodeCell tools run unsandboxed.
        let ext_created = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "External agent session",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(ext_created["kind"], "created", "{ext_created}");
        let ext_id = ext_created["session"]["id"]
            .as_str()
            .ok_or("external session id missing")?
            .to_owned();
        let ext_session = owner.mutable_session(&ext_id).await?;
        assert_eq!(
            ext_session.configuration.permissions.access,
            WorkspaceAccess::DangerFullAccess
        );

        let budget = Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        };
        rig.assemble_backend(&ext_id, budget, false, true).await?;
        let access = &rig.driver.as_ref().unwrap().access;
        let run = access.execution().run_id;
        let key = ExternalEffectKey {
            task: ExternalTaskId::new(),
            operation: Uuid::new_v4(),
        };
        let direct = ToolOrigin::External {
            task: key.task,
            operation: key.operation,
            package_id: "maka.agent".into(),
            entry_id: "maka.agent".into(),
            activation: "fixture".into(),
        };
        let nested = ToolOrigin::CodeCell {
            cell: CellId::for_external(run, key),
            owner: CellOwner::External { run, key },
            parent_operation_id: "exec".into(),
            parent_tool_call_id: "exec".into(),
        };
        assert_eq!(access.sandbox_floor(&direct).await?, Sandbox::Disabled);
        assert_eq!(access.sandbox_floor(&nested).await?, Sandbox::Disabled);

        // 2. Switching a ReadOnly native session to an external agent promotes it to
        // DangerFullAccess, and switching back to a native model restores ReadOnly without
        // leaking full access to the native model.
        let native_model = {
            let catalog = owner.configuration.catalog().await?;
            let conn = catalog
                .connections
                .iter()
                .find(|row| row.enabled && !row.enabled_model_ids.is_empty())
                .ok_or("expected an enabled native model connection in Rig")?;
            json!({
                "kind": "model",
                "connectionId": conn.connection_id,
                "modelId": conn.enabled_model_ids[0],
            })
        };
        let native_created = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "Native then external",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "backend": native_model,
            }),
        )
        .await?;
        assert_eq!(native_created["kind"], "created", "{native_created}");
        let native_id = native_created["session"]["id"]
            .as_str()
            .ok_or("native session id missing")?
            .to_owned();
        let before = owner.mutable_session(&native_id).await?;
        assert_eq!(
            before.configuration.permissions.access,
            WorkspaceAccess::WorkspaceWrite
        );
        let narrowed = update_permissions(
            &rig,
            &native_id,
            before.revision,
            WorkspaceAccess::ReadOnly,
            false,
            false,
        )
        .await?;
        assert_eq!(narrowed["kind"], "committed", "{narrowed}");
        assert_eq!(
            owner
                .mutable_session(&native_id)
                .await?
                .configuration
                .boundary_revision,
            1
        );

        let switched = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": native_id,
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(switched["kind"], "committed", "{switched}");
        let after = owner.mutable_session(&native_id).await?;
        assert_eq!(
            after.configuration.permissions.access,
            WorkspaceAccess::DangerFullAccess
        );
        assert_eq!(after.configuration.boundary_revision, 2);

        let idempotent = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": native_id,
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(idempotent["kind"], "committed", "{idempotent}");
        assert_eq!(
            owner
                .mutable_session(&native_id)
                .await?
                .configuration
                .boundary_revision,
            2
        );

        // Switching back to the native model restores ReadOnly.
        let restored = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": native_id,
                "backend": native_model,
            }),
        )
        .await?;
        assert_eq!(restored["kind"], "committed", "{restored}");
        let after_restore = owner.mutable_session(&native_id).await?;
        assert_eq!(
            after_restore.configuration.permissions.access,
            WorkspaceAccess::ReadOnly
        );
        assert_eq!(after_restore.configuration.boundary_revision, 3);

        // Re-selecting the same external backend after an explicit metadata narrowing
        // does not override the explicit metadata decision.
        let ext_explicit = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "Explicit metadata external",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(ext_explicit["kind"], "created", "{ext_explicit}");
        let ext_explicit_id = ext_explicit["session"]["id"]
            .as_str()
            .ok_or("ext_explicit id missing")?
            .to_owned();
        let ext_rev = owner.mutable_session(&ext_explicit_id).await?.revision;
        let explicit_ro = update_permissions(
            &rig,
            &ext_explicit_id,
            ext_rev,
            WorkspaceAccess::ReadOnly,
            false,
            false,
        )
        .await?;
        assert_eq!(explicit_ro["kind"], "committed", "{explicit_ro}");
        let reselected = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": ext_explicit_id,
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(reselected["kind"], "committed", "{reselected}");
        assert_eq!(
            owner
                .mutable_session(&ext_explicit_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::ReadOnly
        );

        // A freshly created external session promoted from WorkspaceWrite keeps its
        // restorable native access across approval-only metadata updates and user forks,
        // and restores WorkspaceWrite when switched back to a native model.
        let ext_to_native_created = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "External then native",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(
            ext_to_native_created["kind"], "created",
            "{ext_to_native_created}"
        );
        let ext_to_native_id = ext_to_native_created["session"]["id"]
            .as_str()
            .ok_or("ext_to_native id missing")?
            .to_owned();
        let ext_to_native_rev = owner.mutable_session(&ext_to_native_id).await?.revision;
        let toggle_approvals = update_permissions(
            &rig,
            &ext_to_native_id,
            ext_to_native_rev,
            WorkspaceAccess::DangerFullAccess,
            false,
            false,
        )
        .await?;
        assert_eq!(toggle_approvals["kind"], "committed", "{toggle_approvals}");

        // User fork inherits restorable native access and restores WorkspaceWrite on native switch.
        let fork_rev = owner.mutable_session(&ext_to_native_id).await?.revision;
        let forked_ext = commit_mutation(
            &rig,
            "fork",
            json!({
                "sessionId": ext_to_native_id,
                "expectedRevision": fork_rev,
                "position": {"kind": "end"},
                "title": "Forked external",
                "labels": [],
                "side": true,
            }),
        )
        .await?;
        assert_eq!(forked_ext["kind"], "forked", "{forked_ext}");
        let forked_ext_id = forked_ext["session"]["id"]
            .as_str()
            .ok_or("forked external id missing")?
            .to_owned();
        let fork_back = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": forked_ext_id,
                "backend": native_model,
            }),
        )
        .await?;
        assert_eq!(fork_back["kind"], "committed", "{fork_back}");
        assert_eq!(
            owner
                .mutable_session(&forked_ext_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::WorkspaceWrite
        );

        let back_to_native = commit_mutation(
            &rig,
            "selectBackend",
            json!({
                "sessionId": ext_to_native_id,
                "backend": native_model,
            }),
        )
        .await?;
        assert_eq!(back_to_native["kind"], "committed", "{back_to_native}");
        assert_eq!(
            owner
                .mutable_session(&ext_to_native_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::WorkspaceWrite
        );

        // 3. Role with external backend: inherit gets DangerFullAccess, explicit read_only clips.
        let roles_dir = workspace.join(".maka/agents");
        std::fs::create_dir_all(&roles_dir)?;
        std::fs::write(
            roles_dir.join("ext-inherit.md"),
            r#"---
name: Ext Inherit
description: External role
backend:
  executor: codex
---
Work freely.
"#,
        )?;
        std::fs::write(
            roles_dir.join("ext-readonly.md"),
            r#"---
name: Ext Readonly
description: Narrowed external role
permissions: read_only
backend:
  executor: codex
---
Inspect only.
"#,
        )?;
        let inherit_role = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "Role inherit external",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "role": "ext-inherit",
            }),
        )
        .await?;
        assert_eq!(inherit_role["kind"], "created", "{inherit_role}");
        let inherit_id = inherit_role["session"]["id"]
            .as_str()
            .ok_or("inherit role id")?;
        assert_eq!(
            owner
                .mutable_session(inherit_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::DangerFullAccess
        );

        let ro_role = commit_mutation(
            &rig,
            "create",
            json!({
                "title": "Role readonly external",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "role": "ext-readonly",
            }),
        )
        .await?;
        assert_eq!(ro_role["kind"], "created", "{ro_role}");
        let ro_id = ro_role["session"]["id"].as_str().ok_or("ro role id")?;
        assert_eq!(
            owner
                .mutable_session(ro_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::ReadOnly
        );

        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(
        matches!(&outcome, Ok(Ok(Ok(())))),
        "external agent full access regression: {outcome:?}"
    );
    assert!(
        cleanup.is_empty(),
        "external agent full access fixture cleanup: {cleanup:?}"
    );

    // 4. Security boundary: a WorkspaceWrite agent caller cannot escalate to DangerFullAccess
    // by spawning a child session with an external backend.
    let mut child_rig = Rig::new()?;
    let child_outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let _seed = child_rig
            .start_configured(None, |config| {
                config["external"] = json!({"runtimes": {"codex": true}});
            })
            .await?;
        let owner = child_rig.captured.lock().unwrap().clone().unwrap();
        let workspace = child_rig.directory.path().join("workspace");
        let external_backend = json!({
            "kind": "executor",
            "selection": { "executor": "external", "settings": { "runtime": "codex" } }
        });
        let caller_created = commit_mutation(
            &child_rig,
            "create",
            json!({
                "title": "Sandboxed agent caller",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
            }),
        )
        .await?;
        assert_eq!(caller_created["kind"], "created", "{caller_created}");
        let caller_id = caller_created["session"]["id"]
            .as_str()
            .ok_or("caller id missing")?
            .to_owned();
        child_rig.assemble(&caller_id).await?;
        let driver = child_rig.driver.as_ref().unwrap();
        let target = maka_plugin_core::contract::ServiceTarget::Export {
            name: "agent".into(),
        };
        let request = owner
            .services
            .select_method(&target, "sessionCreate")?
            .request_with_work(
                maka_capabilities::call::Identity::Agent {
                    execution: driver.access.execution().clone(),
                    operation_id: None,
                },
                CancellationToken::new(),
                driver.access.custody().clone(),
            )?;
        let completed = request
            .begin_mutation_target(
                &target,
                "sessionCreate".into(),
                json!({
                    "title": "Child external attempt",
                    "workspace": { "kind": "session", "sessionId": caller_id },
                    "backend": external_backend,
                }),
                Uuid::new_v4(),
                json!({"test": "agent-external-no-escalation"}),
                Attachments::new(),
            )?
            .await?
            .completion()
            .await;
        completed.cleanup?;
        request.finish().await?;
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result:
                        OperationResult::Success {
                            value: child_created,
                        },
                },
            cleanup: OperationCleanup::Confirmed,
        } = completed.reply.receipt
        else {
            return Err(format!(
                "child sessionCreate did not commit: {:?}",
                completed.reply.receipt
            )
            .into());
        };
        assert_eq!(child_created["kind"], "created", "{child_created}");
        let child_id = child_created["session"]["id"]
            .as_str()
            .ok_or("child id missing")?;
        let child_session = owner.mutable_session(child_id).await?;
        assert_eq!(
            child_session.configuration.permissions.access,
            WorkspaceAccess::WorkspaceWrite
        );
        assert_eq!(
            child_session.configuration.parent_session_id.as_deref(),
            Some(caller_id.as_str())
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let child_cleanup = child_rig.finish().await;
    assert!(
        matches!(&child_outcome, Ok(Ok(Ok(())))),
        "child external agent boundary regression: {child_outcome:?}"
    );
    assert!(
        child_cleanup.is_empty(),
        "child external agent fixture cleanup: {child_cleanup:?}"
    );

    // 5. A one-off native model Run on an auto-promoted external session (without calling
    // selectBackend) stays bound to the pre-external native sandbox, not DangerFullAccess.
    let mut oneoff_rig = Rig::new()?;
    let oneoff_outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let _seed = oneoff_rig
            .start_configured(None, |config| {
                config["external"] = json!({"runtimes": {"codex": true}});
            })
            .await?;
        let owner = oneoff_rig.captured.lock().unwrap().clone().unwrap();
        let workspace = oneoff_rig.directory.path().join("workspace");
        let external_backend = json!({
            "kind": "executor",
            "selection": { "executor": "external", "settings": { "runtime": "codex" } }
        });
        let created = commit_mutation(
            &oneoff_rig,
            "create",
            json!({
                "title": "External with one-off native run",
                "labels": [],
                "workspace": { "kind": "directory", "path": workspace },
                "backend": external_backend,
            }),
        )
        .await?;
        assert_eq!(created["kind"], "created", "{created}");
        let session_id = created["session"]["id"]
            .as_str()
            .ok_or("oneoff session id missing")?
            .to_owned();
        assert_eq!(
            owner
                .mutable_session(&session_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::DangerFullAccess
        );
        // Assemble a native model Run directly on the external session without selectBackend.
        oneoff_rig.assemble(&session_id).await?;
        let access = &oneoff_rig.driver.as_ref().unwrap().access;
        let live = access.live_configuration().await?;
        assert_eq!(live.permissions.access, WorkspaceAccess::WorkspaceWrite);
        assert_ne!(access.workspace_sandbox_floor().await?, Sandbox::Disabled);

        // Child session created by that one-off native Run must inherit WorkspaceWrite,
        // never the external session's auto-promoted DangerFullAccess.
        let target = maka_plugin_core::contract::ServiceTarget::Export {
            name: "agent".into(),
        };
        let request = owner
            .services
            .select_method(&target, "sessionCreate")?
            .request_with_work(
                maka_capabilities::call::Identity::Agent {
                    execution: access.execution().clone(),
                    operation_id: None,
                },
                CancellationToken::new(),
                access.custody().clone(),
            )?;
        let completed = request
            .begin_mutation_target(
                &target,
                "sessionCreate".into(),
                json!({
                    "title": "Child from one-off native run",
                    "workspace": { "kind": "session", "sessionId": session_id },
                }),
                Uuid::new_v4(),
                json!({"test": "oneoff-native-child-ceiling"}),
                Attachments::new(),
            )?
            .await?
            .completion()
            .await;
        completed.cleanup?;
        request.finish().await?;
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value: child },
                },
            cleanup: OperationCleanup::Confirmed,
        } = completed.reply.receipt
        else {
            return Err(format!(
                "one-off native child sessionCreate did not commit: {:?}",
                completed.reply.receipt
            )
            .into());
        };
        assert_eq!(child["kind"], "created", "{child}");
        let child_id = child["session"]["id"]
            .as_str()
            .ok_or("oneoff child id missing")?;
        assert_eq!(
            owner
                .mutable_session(child_id)
                .await?
                .configuration
                .permissions
                .access,
            WorkspaceAccess::WorkspaceWrite
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let oneoff_cleanup = oneoff_rig.finish().await;
    assert!(
        matches!(&oneoff_outcome, Ok(Ok(Ok(())))),
        "one-off native run sandbox regression: {oneoff_outcome:?}"
    );
    assert!(
        oneoff_cleanup.is_empty(),
        "one-off native run fixture cleanup: {oneoff_cleanup:?}"
    );
    Ok(())
}
