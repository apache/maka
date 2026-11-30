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

const FACT: &str = "I prefer diagrams in design reviews.";

async fn set_memory(client: &HostClient, enabled: bool) -> TestResult<()> {
    let prefs = call(client, "settings", "assistantPreferences", json!({})).await?;
    let result = call(
        client,
        "settings",
        "updateAssistantPreferences",
        json!({
            "expectedRevision":prefs["revision"], "mutation":{"kind":"memory",
            "value":{"enabled":enabled, "agentReadEnabled":enabled}}
        }),
    )
    .await?;
    assert_eq!(result["kind"], "committed", "{result}");
    Ok(())
}

async fn extraction_fixture(
    rig: &mut Rig,
    provider: &mut Provider,
    observation: Option<crate::model::Observation>,
) -> TestResult<Value> {
    let base = rig.directory.path().to_owned();
    let boot = bootstrap_with(&base, provider.server.base_url(), |_| {}).await?;
    if let Some(observe) = observation {
        rig.attach_host(
            root(&base, false).await?,
            boot.deployment,
            boot.gateway,
            true,
            Some(observe),
        )
        .await?;
    } else {
        attach(rig, &boot).await?;
    }
    let client = rig.client.as_ref().unwrap();
    let model = model(client, &boot.base_url, false).await?;
    let session = create(client, &base, &model, None).await?;
    let session = session["id"].as_str().unwrap();
    set_memory(client, true).await?;
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":session,"message":FACT}),
    )
    .await?;
    provider.next().await?.1.reply_text("Noted.");
    quiescent_message(client, session, &sent["messageId"]).await?;
    let owner = rig.captured.lock().unwrap().clone().unwrap();
    let cut = owner
        .durable
        .session_history(owner.run_owner(), session.into())
        .capture()
        .await?;
    Ok(
        json!({"sessionId":session, "scope":{"kind":"personal"}, "model":model,
        "range":{"afterSequence":0,"throughSequence":cut.through_sequence},
        "intent":{"kind":"organize"}}),
    )
}

fn proposal(quote: &str) -> String {
    json!({"candidates":[{"body":FACT,"quote":quote,"source":0}]}).to_string()
}

async fn extraction_attempts(
    client: &HostClient,
    session: &Value,
    operation: Uuid,
) -> TestResult<Vec<Value>> {
    let usage = call(
        client,
        "settings",
        "usage",
        json!({
            "range":{"from":0,"to":9_007_199_254_740_991_u64,"sessionId":session,"through":null},
            "selection":{"kind":"model","status":null,"search":""},"cursor":null
        }),
    )
    .await?;
    let operation = json!(operation);
    Ok(usage["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["attempt"])
        .filter(|attempt| attempt["origin"]["source"]["operation"] == operation)
        .cloned()
        .collect())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_management_recovers_receipt_and_accounts_for_each_schema_attempt()
-> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let input = extraction_fixture(&mut rig, &mut provider, None).await?;
    let client = rig.client.as_ref().unwrap();
    let mutation = async {
        let mut pending = client
            .call(
                "agent",
                "extractMemories".into(),
                input.clone(),
                Attachments::new(),
            )
            .await?;
        pending.start().await?;
        assert!(matches!(pending.receive().await?, Reply::Prepared { .. }));
        let _ = pending
            .confirm(json!({"test":"lost-extraction-reply"}))
            .await?;
        let reference = pending.reference().unwrap().clone();
        pending.close().await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(reference)
    };
    let models = async {
        let (first, answer) = provider.next().await?;
        assert_eq!(first["stream_options"]["include_usage"], true, "{first}");
        answer.send_plan(TurnPlan::http_error(HttpErrorSpec::plain(
            400,
            "unsupported stream_options",
        )));
        let (request, answer) = provider.next().await?;
        assert!(request.get("stream_options").is_none(), "{request}");
        assert!(text_messages(&request).contains(FACT));
        let prefs = call(client, "settings", "assistantPreferences", json!({})).await?;
        let changed = call(client, "settings", "updateAssistantPreferences", json!({
            "expectedRevision":prefs["revision"], "mutation":{"kind":"workspace_instructions","enabled":false}
        })).await?;
        assert_eq!(changed["kind"], "committed");
        answer.reply_text_with_usage("malformed proposal", Usage::new(21, 2));
        let (retry, answer) = provider.next().await?;
        assert_eq!(request["messages"][1], retry["messages"][1]);
        assert!(text_messages(&retry).contains("previous reply"));
        answer.reply_text_with_usage(proposal(FACT), Usage::new(22, 3));
        let (_, answer) = provider.next().await?;
        answer.reply_text_with_usage(r#"{"verdicts":[]}"#, Usage::new(23, 2));
        let (retry, answer) = provider.next().await?;
        assert!(text_messages(&retry).contains("wrong number"));
        // Organization cannot turn a review verdict into explicit user authority.
        answer.reply_text_with_usage(r#"{"verdicts":["requested"]}"#, Usage::new(23, 4));
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    };
    let (reference, ()) = tokio::try_join!(mutation, models)?;
    let recovered = call(
        client,
        "receipts",
        "read",
        serde_json::to_value(&reference)?,
    )
    .await?;
    let result = &recovered["receipt"]["outcome"]["result"]["value"];
    assert_eq!(result["results"][0]["kind"], "created", "{recovered}");
    let id = &result["results"][0]["id"];
    let scope = &input["scope"];
    let read = json!({"scope":scope,"id":id});
    let record = call(client, "agent", "memory", read.clone()).await?;
    assert_eq!(record["mode"], "auto_recall");
    let evidence = call(
        client,
        "agent",
        "memoryEvidence",
        json!({"scope":scope,"id":id,"assertion":record["assertion"],"limit":4}),
    )
    .await?;
    assert_eq!(
        evidence["evidence"][0]["source"]["operationId"],
        json!(reference.operation)
    );
    let deleted = call(client,"agent","changeMemory",json!({"scope":scope,"edit":{"kind":"delete","id":id,"expectedRevision":record["revision"]}})).await?;
    assert_eq!(deleted["kind"], "deleted");
    let again = call(
        client,
        "receipts",
        "read",
        serde_json::to_value(&reference)?,
    )
    .await?;
    assert_eq!(again, recovered);
    assert_eq!(call(client, "agent", "memory", read).await?, Value::Null);

    let rows = extraction_attempts(client, &input["sessionId"], reference.operation).await?;
    assert_eq!(rows.len(), 4, "{rows:?}");
    let mut counts = Vec::new();
    let mut request_ids = std::collections::BTreeSet::new();
    for row in &rows {
        assert_eq!(row["outcome"], "success", "{row}");
        assert!(request_ids.insert(row["requestId"].as_str().unwrap()));
        counts.push((
            row["usage"]["input_tokens"].as_u64().unwrap(),
            row["usage"]["output_tokens"].as_u64().unwrap(),
        ));
    }
    counts.sort_unstable();
    assert_eq!(counts, [(21, 2), (22, 3), (23, 2), (23, 4)]);
    assert!(provider.requests.try_recv().is_err());
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_management_accounts_for_a_withheld_proposal_without_saving_it() -> TestResult<()>
{
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let input = extraction_fixture(&mut rig, &mut provider, None).await?;
    let client = rig.client.as_ref().unwrap();
    let mut pending = prepared(client, "extractMemories", input.clone()).await?;
    let extra_request = async {
        let (_, answer) = provider.next().await?;
        answer.send_plan(
            TurnPlan::new()
                .push_text(proposal(FACT))
                .with_usage(Usage::new(80, 34).with_cache_read(11).with_reasoning(7))
                .finish(FinishReason::ContentFilter),
        );
        provider.next().await
    };
    let response = tokio::select! {
        response = pending.confirm(json!({"test":"withheld-proposal"})) => response?,
        extra = extra_request => return Err(format!("unexpected model request: {}", extra?.0).into()),
    };
    let Reply::Mutation { reply, cleanup } = response else {
        return Err("missing extraction receipt".into());
    };
    cleanup?;
    pending.close().await?;
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Failure { diagnostic },
            },
        cleanup: OperationCleanup::Confirmed,
    } = reply.receipt
    else {
        return Err(format!("unexpected extraction receipt: {:?}", reply.receipt).into());
    };
    assert!(diagnostic.contains("Withheld"), "{diagnostic}");
    let page = call(
        client,
        "agent",
        "memories",
        json!({"scope":input["scope"],"limit":4}),
    )
    .await?;
    assert_eq!(page["records"], json!([]));
    let attempts =
        extraction_attempts(client, &input["sessionId"], reply.reference.operation).await?;
    let [attempt] = attempts.as_slice() else {
        panic!("expected one provider attempt: {attempts:?}");
    };
    assert_eq!(attempt["outcome"], "error", "{attempt}");
    assert_eq!(
        attempt["usage"],
        json!({
            "input_tokens":80, "output_tokens":34, "cache_read_tokens":11,
            "cache_write_tokens":null, "reasoning_tokens":7
        })
    );
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_management_reads_unphased_and_final_text_without_responses_commentary()
-> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let input = extraction_fixture(&mut rig, &mut provider, Some(replay_observation)).await?;
    let client = rig.client.as_ref().unwrap();
    let model = async {
        let (_, answer) = provider.next().await?;
        let message = |id: &str, text: &str| {
            json!({"id":id,"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":text,"annotations":[]}]})
        };
        let mut announced = message("early", "");
        announced["phase"] = json!("commentary");
        let mut progress = message("late", "Finishing the review.");
        progress["phase"] = json!("commentary");
        let mut final_text = message("closing", "[]}");
        final_text["phase"] = json!("final_answer");
        answer.send_plan(TurnPlan::new()
            .push(TurnEvent::RawJson { value: json!({
                "type":"response.output_item.added","item":announced
            }) })
            .push(TurnEvent::RawJson { value: json!({
                "type":"response.completed","response":{"id":"phases","status":"completed","output":[
                    message("early", "Checking the evidence."), message("opening", r#"{"candidates":"#),
                    progress, final_text
                ]}
            }) })
            .push(TurnEvent::TruncateEof));
        provider.next().await
    };
    let result = tokio::select! {
        result = call(client, "agent", "extractMemories", input) => result?,
        extra = model => return Err(format!("unexpected extra model request: {}", extra?.0).into()),
    };
    assert_eq!(result, json!({"kind":"committed","results":[]}));
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_management_rechecks_authorization_and_rejects_forged_evidence() -> TestResult<()>
{
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let input = extraction_fixture(&mut rig, &mut provider, None).await?;
    let client = rig.client.as_ref().unwrap();
    let mut empty = input.clone();
    empty["range"]["throughSequence"] = json!(0);
    assert_eq!(
        call(client, "agent", "extractMemories", empty.clone()).await?,
        json!({"kind":"committed","results":[]})
    );
    for (field, value) in [("incognito", json!(true)), ("kind", json!("room"))] {
        let mut create = json!({"title":"Excluded","labels":[],
            "workspace":{"kind":"session","sessionId":input["sessionId"]}});
        create[field] = value;
        let excluded = call(client, "agent", "create", create).await?;
        assert_eq!(excluded["kind"], "created", "{excluded}");
        empty["sessionId"] = excluded["session"]["id"].clone();
        let error = call(client, "agent", "extractMemories", empty.clone())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("agent_memory_ordinary_session_required"),
            "{error}"
        );
    }
    assert!(provider.requests.try_recv().is_err());

    let (forged, model) = tokio::join!(
        call(client, "agent", "extractMemories", input.clone()),
        async {
            provider
                .next()
                .await?
                .1
                .reply_text(proposal("assistant-only decoy"));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }
    );
    model?;
    assert_eq!(forged?, json!({"kind":"committed","results":[]}));

    let (revoked, models) = tokio::join!(
        call(client, "agent", "extractMemories", input.clone()),
        async {
            provider.next().await?.1.reply_text(proposal(FACT));
            let (_, answer) = provider.next().await?;
            set_memory(client, false).await?;
            answer.reply_text(r#"{"verdicts":["incidental"]}"#);
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }
    );
    models?;
    assert!(revoked.is_err() || revoked?["kind"] == "retryable");
    let page = call(
        client,
        "agent",
        "memories",
        json!({"scope":input["scope"],"limit":4}),
    )
    .await?;
    assert_eq!(page["records"], json!([]));
    assert!(provider.requests.try_recv().is_err());
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_withholds_the_audit_after_its_proposal_source_is_hidden() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let input = extraction_fixture(&mut rig, &mut provider, None).await?;
    let client = rig.client.as_ref().unwrap();
    let session = input["sessionId"].as_str().unwrap();
    let owner = rig.captured.lock().unwrap().clone().unwrap();
    let history = owner
        .durable
        .session_history(owner.run_owner(), session.into());
    let original = history.latest(&history.capture().await?).await?.unwrap();
    let reference = call(
        client,
        "agent",
        "memorySource",
        json!({
            "sessionId":session, "sequence":original.admission_sequence, "itemIndex":0,
            "start":0, "end":FACT.len(), "quote":FACT
        }),
    )
    .await?;
    let saved = call(client, "agent", "reconcileMemories", json!({
        "scope":input["scope"], "writes":[{"edit":{"kind":"create","body":FACT},"evidence":reference}]
    })).await?;
    let record = &saved["results"][0];
    assert_eq!(record["kind"], "created");
    {
        let response = call(client, "agent", "extractMemories", input.clone());
        tokio::pin!(response);
        let (request, answer) = tokio::select! {
            result = &mut response => return Err(format!("missing proposal: {result:?}").into()),
            request = provider.next() => request?,
        };
        assert!(text_messages(&request).contains(FACT));
        let deleted = call(client, "agent", "changeMemory", json!({
            "scope":input["scope"], "edit":{"kind":"delete","id":record["id"],"expectedRevision":record["revision"]}
        })).await?;
        assert_eq!(deleted["kind"], "deleted");
        answer.reply_text(proposal(FACT));
        tokio::select! {
            result = &mut response => assert!(result.is_err(), "{result:?}"),
            request = provider.next() => return Err(format!("revoked source reached the auditor: {}", request?.0).into()),
        }
    }
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extraction_management_checks_the_prepared_request_window() -> TestResult<()> {
    fn observed(
        binding: &maka_agent_facts::execution::ModelBinding,
        model: &mut maka_agent_ports::provider::Model,
    ) -> maka_agent_facts::context::ModelRequestContext {
        use maka_agent_facts::context::{ModelOperation, ModelRequestContext};
        ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "ollama".into(),
            codex: None,
            model_context_window: model.info.context_window,
            context_window: if binding.connection_slug == "narrow" && binding.model == "llama3.2" {
                Some(128)
            } else {
                model.info.input_limit
            },
            declared_window: None,
        }
    }
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let mut input = extraction_fixture(&mut rig, &mut provider, Some(observed)).await?;
    let client = rig.client.as_ref().unwrap();
    let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
    let saved = call(client, "settings", "create", json!({
        "expectedCatalogRevision":catalog["revision"],
        "connection":{"slug":"narrow","name":"Prepared window fixture",
        "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
        "configuration":{"baseUrl":provider.server.base_url()},"enabled":true,"enabledModelIds":["llama3.2","small-window"],
        "modelOverrides":{"llama3.2":{"contextWindow":16384,"codeMode":false,"apiProtocol":"openai-chat-completions"},
            "small-window":{"contextWindow":4096,"inputLimit":1024,"maxOutputTokens":4096,"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
    })).await?;
    assert_eq!(saved["kind"], "committed");
    input["model"]["connectionId"] = saved["connection"]["connectionId"].clone();
    {
        let response = call(client, "agent", "extractMemories", input.clone());
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => assert!(result.unwrap_err().to_string().contains("input window")),
            _ = provider.next() => panic!("over-budget extraction reached the provider"),
        }
    }
    input["model"]["modelId"] = json!("small-window");
    let (result, observed) = tokio::join!(call(client, "agent", "extractMemories", input), async {
        let (request, answer) = provider.next().await?;
        answer.reply_text(r#"{"candidates":[]}"#);
        Ok::<_, Box<dyn Error + Send + Sync>>(request)
    });
    let request = observed?;
    let output = request["max_tokens"]
        .as_u64()
        .or_else(|| request["max_completion_tokens"].as_u64())
        .unwrap();
    assert!((1024..4096).contains(&output), "{request}");
    assert_eq!(result?, json!({"kind":"committed","results":[]}));
    assert!(rig.finish().await.is_empty());
    Ok(())
}
