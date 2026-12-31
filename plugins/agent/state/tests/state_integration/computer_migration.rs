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

use maka_agent_facts::interaction::{ClosureReason, InteractionOutcome, InteractionRequest};
use maka_agent_state::{DriverDomain, Store};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore, content, migration,
    root::{ROOT_DATABASE, RootNamespaces, RootOwner},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn upgrade_retires_approvals_and_settles_only_unresolved_computer_calls()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let mut all: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    all.sort_by_key(|m| m.version);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let old = RootStore::open(
        owner.clone(),
        &all[..all.partition_point(|m| m.version < 91)],
    )
    .await?;
    for (id, tools) in [
        (
            "s",
            json!([
                "Read",
                "cua_repl",
                "Browser",
                "cua_reset",
                "Browser",
                "cua_repl"
            ]),
        ),
        ("reset", json!(["cua_reset"])),
        ("empty", json!([])),
        ("all", Value::Null),
    ] {
        old.create_session(
            id,
            id,
            &json!({"tools":tools,"title":"cua_repl","labels":[]}),
            1,
        )
        .await?;
    }
    old.shutdown().await?;
    drop(old);
    let c = Connection::open(&db)?;
    content::register_sql_functions(&c)?;
    c.execute(
        "INSERT INTO application_operation_contracts VALUES('digest',CAST('{}' AS BLOB),0)",
        [],
    )?;
    for id in 0..20 {
        let method = match id {
            0 => "other",
            1 => "reset",
            _ => "evaluate",
        };
        let request = json!({"contract":{"name":"maka.workspace.Computer","version":1},
            "export":"computer","method":method,"input":{"code":"never execute".repeat(50)}});
        let kind = if id == 2 { "returned" } else { "unresolved" };
        c.execute("INSERT INTO application_operations(deployment,namespace,operation,source_revision,request_json,request_encoding,outcome_json,cleanup_json,contract_digest)
            VALUES('d','[]',?,1,?,0,?,'{\"kind\":\"unconfirmed\"}','digest')",params![id,serde_json::to_vec(&request)?,json!({"kind":kind}).to_string()])?;
    }
    migration::run(&c, &all[..all.partition_point(|m| m.version < 101)])?;
    let count = |sql| c.query_row(sql, [], |row| row.get::<_, i64>(0));
    assert_eq!(
        count("SELECT count(*) FROM application_operations WHERE request_encoding=4")?,
        20
    );
    let run = Uuid::new_v4().to_string();
    let spec = content::put(
        &c,
        &maka_agent_facts::artifact::content_digest(b"{}"),
        b"{}",
    )?;
    c.execute("INSERT INTO agent_run_specs(run,schema_version,owner,session,spec_content_id) VALUES(?,1,'{}','s',?)",params![run,spec])?;
    for (revision, id, request) in [
        (
            1,
            "app",
            json!({"kind":"computer_app","toolUseId":"t","display":{"name":"Notes","appPath":"/Notes.app"},"target":{"scope":{"platform":"macos","applicationId":"test.notes"}},"nativeOperationId":"native"}),
        ),
        (
            3,
            "global",
            json!({"kind":"client_capability","toolUseId":"t","target":{"capability":"computer_use","toolName":"cua_repl"}}),
        ),
        (
            4,
            "parent",
            json!({"kind":"session_approval","toolUseId":"p","sessionId":"s","requestId":"global","answer":{"kind":"client_capability","decision":"allow"}}),
        ),
    ] {
        let record = json!({"requestId":id,"execution":{"runId":run,"turnId":"turn","sessionId":"s"},"createdAt":1,"request":request,"outcome":null});
        c.execute("INSERT INTO agent_interaction_requests(request,session,run,created_at,revision,record_json) VALUES(?,'s',?,1,?,?)",params![id,run,revision,record.to_string()])?;
    }

    c.execute_batch(r#"
        INSERT INTO agent_interaction_outcomes VALUES('app','s',2,'{"kind":"computer_app_decision","decision":"always","committedAt":4}',1);
        INSERT INTO agent_computer_grants SELECT request, '{}',session,run,'{}','native','{}','profile',0
            FROM agent_interaction_requests WHERE request='app';
        INSERT INTO agent_computer_facts(id,run,at,schema_version,fact_json)
            SELECT 'f',run,1,1,'{"kind":"app_authorized","request":"app"}'
            FROM agent_interaction_requests WHERE request='app';
        INSERT INTO agent_interaction_heads VALUES('s',4);
        INSERT INTO agent_interaction_pending VALUES('s',1,'global'),('s',1,'parent');
        INSERT INTO application_sources VALUES('d',1,'{"base":{
            "package":{"id":"maka.product.installation","revision":"sha256-1111111111111111111111111111111111111111111111111111111111111111"},
            "overrides":[
                {"path":["agent"],"configuration":{"tools":["cua_repl"]}},
                {"path":["nested","agent"],"configurationFields":[{"path":["tools"],"value":["cua_reset"]}]},
                {"path":["other"],"configuration":{"tools":["cua_repl"]}}
            ]
        },"instances":{"agent":{
            "key":"00000000-0000-0000-0000-000000000001","usePackage":"host",
            "package":{"source":"pinned","package":{"id":"maka.agent","revision":"sha256-2222222222222222222222222222222222222222222222222222222222222222"}},
            "configuration":{"values":{"tools":[
                {"name":"cua_repl","method":"evaluate","target":{"kind":"import","name":"computer"},"confirmation":"preapproved"},
                {"name":"cua_reset"}
            ]}}
        }}}', '{}');
        CREATE TEMP TRIGGER fail_settlement BEFORE UPDATE ON application_operations BEGIN SELECT RAISE(ABORT,'fixture abort'); END;
        BEGIN;
    "#)?;
    let err = migration::run(&c, &all).unwrap_err();
    assert!(err.to_string().contains("fixture abort"), "{err}");
    assert_eq!(count("SELECT count(*) FROM agent_computer_grants")?, 1);
    assert_eq!(count("SELECT count(*) FROM agent_interaction_pending")?, 2);
    c.execute_batch("DROP TRIGGER fail_settlement; COMMIT;")?;
    migration::run(&c, &all)?;
    assert_eq!(
        count(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'agent_computer_*'"
        )?,
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM agent_computer_facts WHERE id='f' AND fact_json->>'$.request'='app'"
        )?,
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM application_operations WHERE outcome_json->>'$.kind'='unknown' AND cleanup_json->>'$.kind'='confirmed'"
        )?,
        18
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM application_operations WHERE operation='2' AND outcome_json->>'$.kind'='returned'"
        )?,
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM agent_interaction_outcomes WHERE eligible=1")?,
        0
    );
    for (id, expected) in [
        ("s", json!(["Read", "Desktop", "Browser"])),
        ("reset", json!([])),
        ("empty", json!([])),
        ("all", Value::Null),
    ] {
        let raw: String = c.query_row(
            "SELECT configuration FROM session_control WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        let value: Value = serde_json::from_str(&raw)?;
        assert_eq!(value.get("tools"), Some(&expected));
        assert_eq!(value["title"], "cua_repl");
        assert!(value.get("hostCapabilities").is_none());
    }
    let raw: String = c.query_row(
        "SELECT input_json FROM application_sources WHERE deployment='d'",
        [],
        |r| r.get(0),
    )?;
    let value: Value = serde_json::from_str(&raw)?;
    let tools = &value["instances"]["agent"]["configuration"]["values"]["tools"];
    assert_eq!(tools[0]["method"], "desktop");
    assert_eq!(tools[1]["method"], "browser");
    let overrides = &value["base"]["overrides"];
    assert_eq!(
        overrides[0]["configuration"]["tools"],
        json!(["Desktop", "Browser"])
    );
    assert_eq!(overrides[1]["configurationFields"][0]["value"], json!([]));
    assert_eq!(overrides[2]["configuration"]["tools"], json!(["cua_repl"]));
    drop(c);
    let root = RootStore::open(owner, &all).await?;
    let data = root.data_writer()?;
    let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
    let interactions = store.interactions();
    assert_eq!(interactions.rebuild("s").await?, 6);
    assert!(interactions.pending("s").await?.records.is_empty());
    let app = interactions.read("s", "app").await?.unwrap();
    assert!(
        matches!(app.request,InteractionRequest::Historical{summary,..} if summary.contains("test.notes"))
    );
    assert!(
        matches!(app.outcome,Some(InteractionOutcome::HistoricalDecision{decision,committed_at:4}) if decision=="always")
    );
    for id in ["global", "parent"] {
        assert!(matches!(
            interactions.read("s", id).await?.unwrap().outcome,
            Some(InteractionOutcome::Closure {
                reason: ClosureReason::HostRestarted,
                ..
            })
        ));
    }
    root.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn upgrade_binds_and_observes_pending_cua_repl_from_original_intent()
-> Result<(), Box<dyn std::error::Error>> {
    use maka_agent_facts::{
        accounting::Outcome,
        durable::{
            Fact, ModelAttemptId, SCHEMA_VERSION, StepId, ToolDecision, ToolDisplay, ToolKey,
            UnixMillis,
        },
        input::{MessageInput, RunInput},
        model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
        tools::ToolSemantics,
    };
    use maka_agent_state::{Admission, Change, ContentBlob};
    use maka_event_log::applications::operations::OperationRequest;
    use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};

    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let mut all: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    all.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &all[..all.partition_point(|m| m.version < 101)],
    )
    .await?;
    let deployment = Uuid::new_v4();
    let consumer = json!([Uuid::new_v4()]);
    let input = json!({"code":"await computer.observe()"});
    let request: OperationRequest = serde_json::from_value(json!({
        "source":{"stateDomain":owner.root_id(),"deployment":deployment,"revision":1},
        "namespace":[Uuid::new_v4()], "consumer":consumer,
        "export":"computer","method":"evaluate","operation":Uuid::new_v4(),
        "input":input,"capture":null,"origin":null,
        "contract":{"name":"maka.workspace.Computer","version":1,"transport":"local",
            "interface":{"kind":"service","methods":{"evaluate":{
                "mode":"mutation","input":{},"output":{},"resources":{}
            }}}}
    }))?;
    let reference = request.reference()?;
    let binding = json!({"connection_id":"fixture","connection_slug":"fixture","model":"fixture"});
    let empty = ContentBlob::json(&json!({}))?;
    let blob = empty.reference();
    let message = ContentBlob::json(&RunInput::Message {
        content: MessageInput::from("Observe the desktop".to_owned()),
        request_fingerprint: None,
        source_messages: vec![],
    })?;
    let spec = serde_json::from_value(json!({
        "schemaVersion":SCHEMA_VERSION, "sessionId":"s","turnId":"turn",
        "owner":{"deployment":deployment,"namespace":consumer},"origin":{"kind":"local"},
        "trigger":{"kind":"message","message_id":"m"},"workspace":"/tmp",
        "permissionBasis":{"boundaryRevision":1,"binding":{"id":Uuid::new_v4(),"permissionEpoch":1}},
        "permissionCeiling":{"sandbox":{"kind":"disabled"},"approval":{"kind":"never"}},
        "backend":{"kind":"model","descriptor":blob,"binding":binding},
        "collaboration":"agent","language":"en","toolDiscovery":false,"allowedTools":["cua_repl"],
        "systemPrompt":blob,"toolSelection":blob,"input":message.reference(),"budget":{"retries":0}
    }))?;
    let step = StepId::new();
    let surface = ContentBlob::json(&json!({"tools":[],"sources":[]}))?;
    let prepared = ContentBlob::json(&json!({
        "schemaVersion":SCHEMA_VERSION,"step":step,"composition":{
            "surface":surface.reference(),"dynamicContext":[],"toolCatalogDigest":blob.digest
        },
        "sourceCapture":blob,"sourceDigest":blob.digest,"effectiveSourceDigest":blob.digest,
        "provenance":blob,"adjudications":[],"steering":[],"request":blob,
        "protocol":"maka.agent.native.model/v1","protocolVersion":1,
        "recoveryContract":blob,"requestContents":[blob],
        "accounting":{"binding":binding,"modelId":"fixture","purpose":"main"}
    }))?;
    let admission = Admission::new(spec, UnixMillis(1), vec![empty, message]);
    let run = admission.run();
    let attempt = ModelAttemptId::new();
    let tool = ToolKey {
        attempt,
        call: "call-cua".into(),
    };
    let arguments = ContentBlob::json(&input)?;
    let facts = [
        Fact::StepPrepared {
            step,
            request: prepared.reference().clone(),
            adjudications: vec![],
        },
        Fact::ModelAttemptPrepared { step, attempt },
        Fact::ModelAttemptAdmitted {
            attempt,
            upstream: json!({}),
        },
        Fact::ModelObserved {
            attempt,
            index: 0,
            part: ModelPart::ToolCall {
                call: ModelToolCall {
                    id: tool.call.clone(),
                    name: "cua_repl".into(),
                    input: ToolInput::from_json(input.to_string()),
                    provider_executed: false,
                    provider_options: None,
                },
            },
            continuation: None,
        },
        Fact::ModelClosed {
            attempt,
            outcome: Outcome::Success,
            diagnostic: None,
            usage: ModelUsage::default(),
            protocol: json!({}),
        },
        Fact::ToolDecided {
            tool: tool.clone(),
            decision: ToolDecision::Approved {
                input: arguments.reference().clone(),
                resources: vec![],
                approval: None,
                display: ToolDisplay::default(),
                semantics: ToolSemantics::ExclusiveStep,
            },
        },
        Fact::ToolAdmitted { tool: tool.clone() },
    ];
    let db = owner.canonical_path().join(ROOT_DATABASE);
    Connection::open(&db)?
        .execute_batch("ALTER TABLE agent_runs ADD COLUMN realtime INTEGER NOT NULL DEFAULT 0")?;
    let head = {
        let data = old.data_writer()?;
        let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
        let head = store.admit(admission).await?.head;
        let claim = store.claim(run).await?;
        store
            .append(
                &claim,
                head,
                facts
                    .into_iter()
                    .map(|fact| Change::new(fact, UnixMillis(2)))
                    .collect(),
                vec![surface, prepared, arguments],
            )
            .await?
            .head
    };
    old.shutdown().await?;
    drop(old);

    {
        let connection = Connection::open(&db)?;
        crate::restore_legacy_run_schema(&connection)?;
    }
    let operation_id = format!("{attempt}:call-cua");
    let target = json!({"kind":"import","name":"computer"});
    let recovery = json!({
        "kind":"agent_native_tool","version":1,
        "correlation":{"execution":{"sessionId":"s","turnId":"turn","runId":run},
            "operationId":operation_id,"toolUseId":maka_agent_facts::tool_call::tool_use_id(run, &operation_id)},
        "selection":{"name":"cua_repl","description":"Control computer","target":target,
            "method":"evaluate","result":"computer","confirmation":"preapproved"},
        "target":target,"method":"evaluate","input":input,"binding":"original",
        "resources":{"descriptors":[],"reacquisition":{"kind":"none"}}
    });
    let mut journal = serde_json::to_value(&request)?;
    journal["contract"] = serde_json::to_value(&reference.contract)?;
    let c = Connection::open(owner.canonical_path().join(ROOT_DATABASE))?;
    c.execute(
        "INSERT INTO application_operation_contracts VALUES(?,?,0)",
        params![
            reference.contract.digest,
            serde_json::to_vec(&request.contract)?
        ],
    )?;
    c.execute(r#"INSERT INTO application_operations(deployment,namespace,operation,source_revision,request_json,request_encoding,outcome_json,cleanup_json,contract_digest)
        VALUES(?,?,?,1,?,0,'{"kind":"unresolved"}','{"kind":"unconfirmed"}',?)"#,
        params![deployment.to_string(),journal["namespace"].to_string(),request.operation.to_string(),serde_json::to_vec(&journal)?,reference.contract.digest])?;
    c.execute("INSERT INTO application_intents(deployment,consumer,operation,source_revision,reference_json,recovery_json)
        VALUES(?,?,?,1,?,?)",params![deployment.to_string(),consumer.to_string(),request.operation.to_string(),serde_json::to_vec(&reference)?,serde_json::to_vec(&recovery)?])?;
    drop(c);

    let root = RootStore::open(owner, &all).await?;
    let data = root.data_writer()?;
    let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
    let facts = store.history(run, head.revision, 3).await?;
    assert_eq!(facts.len(), 2);
    assert_eq!(
        facts[0].fact,
        Fact::ToolOriginalBound {
            tool: tool.clone(),
            reference: reference.clone()
        }
    );
    let Fact::OperationObserved {
        tool: observed,
        reply,
    } = &facts[1].fact
    else {
        panic!("missing observation for the original computer tool");
    };
    assert_eq!(observed, &tool);
    assert_eq!(reply.reference, reference);
    let operation = root
        .operation(&reference)?
        .operation_observation()
        .await?
        .unwrap();
    let OperationOutcome::Unknown { diagnostic } = operation.outcome else {
        panic!("expected an unknown outcome for the interrupted evaluator");
    };
    assert!(diagnostic.contains("Check the current state"));
    assert_eq!(operation.cleanup, OperationCleanup::Confirmed);
    assert_eq!(
        reply.receipt,
        Receipt::Recorded {
            outcome: OperationOutcome::Unknown { diagnostic },
            cleanup: OperationCleanup::Confirmed,
        }
    );
    assert_eq!(store.rebuild(run).await?.revision, head.revision + 2);
    root.shutdown().await?;
    Ok(())
}
