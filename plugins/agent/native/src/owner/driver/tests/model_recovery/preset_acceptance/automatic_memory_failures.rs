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

async fn fixture(rig: &mut Rig, provider: &Provider) -> TestResult<(Boot, String, Value)> {
    let base = rig.directory.path().to_owned();
    let boot = bootstrap_with(&base, provider.server.base_url(), |cfg| {
        cfg["tools"] = json!([{"name":"RequestMemoryExtraction","description":"Request extraction after completion",
            "target":{"kind":"export","name":"agent"},"method":"requestMemoryExtraction","input":"json","result":"json","confirmation":"preapproved"}]);
    }).await?;
    attach(rig, &boot).await?;
    let client = rig.client.as_ref().unwrap();
    let model = model_options(
        client,
        &boot.base_url,
        false,
        json!({"contextWindow":128000}),
    )
    .await?;
    let session = create(client, &base, &model, None).await?;
    let session = session["id"].as_str().unwrap().to_owned();
    master_policy(client, true).await?;
    let enabled = call(
        client,
        "agent",
        "setAutomaticMemory",
        json!({"sessionId":session,"enabled":true}),
    )
    .await?;
    assert_eq!(enabled["enabled"], true);
    Ok((boot, session, model))
}

async fn master_policy(client: &HostClient, enabled: bool) -> TestResult<()> {
    let prefs = call(client, "settings", "assistantPreferences", json!({})).await?;
    let result = call(client, "settings", "updateAssistantPreferences", json!({
        "expectedRevision":prefs["revision"],"mutation":{"kind":"memory","value":{"enabled":enabled,"agentReadEnabled":false}}
    })).await?;
    assert_eq!(result["kind"], "committed", "{result}");
    Ok(())
}

async fn mark(
    client: &HostClient,
    provider: &mut Provider,
    session: &str,
    message: &str,
) -> TestResult<()> {
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":session,"message":message}),
    )
    .await?;
    provider
        .next()
        .await?
        .1
        .send_plan(tool_response("RequestMemoryExtraction", json!({})));
    let (followup, answer) = provider.next().await?;
    assert!(
        followup["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["role"] == "tool" && row["content"].as_str() == Some("true") }),
        "{followup}"
    );
    answer.reply_text("Done.");
    tokio::time::timeout(
        Duration::from_secs(20),
        quiescent_message(client, session, &sent["messageId"]),
    )
    .await??;
    Ok(())
}

async fn receipt(client: &HostClient, session: &str, after: u64) -> TestResult<Value> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = call(
                client,
                "agent",
                "automaticMemory",
                json!({"sessionId":session}),
            )
            .await?;
            if let Some(row) = status["receipts"].as_array().unwrap().iter().find(|row| {
                !row["operationId"].is_null() && row["throughSequence"].as_u64().unwrap() > after
            }) {
                return Ok(row.clone());
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_edits_need_the_same_grant_at_enqueue_and_final_edit() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, session, _) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    let query = json!({"sessionId":session});
    let enqueue = |text: &str| {
        call(
            client,
            "agent",
            "send",
            json!({"sessionId":session,"message":text,"delivery":"queue"}),
        )
    };
    let update = |message: Value, text: &'static str| {
        let query = query.clone();
        async move {
            let queue = call(client, "agent", "queue", query.clone()).await?;
            let result = call(
                client,
                "agent",
                "editQueue",
                json!({
                    "sessionId":query["sessionId"],"expectedRevision":queue["revision"],
                    "edit":{"kind":"update","messageId":message,"message":text}
                }),
            )
            .await?;
            assert_eq!(result["kind"], "committed", "{result}");
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }
    };
    enqueue("Start this discussion.").await?;
    let (_, held) = provider.next().await?;
    let allowed = enqueue("First draft.").await?;
    let replaced = enqueue("Second draft.").await?;
    let authorized_text = "I prefer annotated diagrams in design reviews.";
    let replaced_text = "I prefer purple labels on meeting minutes.";
    let late_text = "I prefer green labels on action items.";
    update(allowed["messageId"].clone(), authorized_text).await?;

    let workspace = rig.directory.path().join("workspace");
    assert!(
        tokio::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&workspace)
            .status()
            .await?
            .success()
    );
    let status = call(client, "agent", "automaticMemory", query.clone()).await?;
    assert_eq!(status["enabled"], false);
    let discarded_text = "In this project I prefer orange labels on agendas.";
    update(allowed["messageId"].clone(), discarded_text).await?;
    update(replaced["messageId"].clone(), replaced_text).await?;
    let late = enqueue("Draft submitted in the other project.").await?;
    tokio::fs::rename(
        workspace.join(".git"),
        rig.directory.path().join("parked-git"),
    )
    .await?;
    let status = call(client, "agent", "automaticMemory", query.clone()).await?;
    assert_eq!(status["enabled"], true);
    update(allowed["messageId"].clone(), authorized_text).await?;
    update(late["messageId"].clone(), late_text).await?;

    held.reply_text("Ready.");
    for (text, can_mark) in [
        (authorized_text, true),
        (replaced_text, false),
        (late_text, false),
    ] {
        let (request, reply) = provider.next().await?;
        assert!(text_messages(&request).contains(text));
        assert_eq!(
            super::super::bot_tools::has_tool(&request, "RequestMemoryExtraction"),
            can_mark
        );
        reply.reply_text("Noted.");
    }
    quiescent_message(client, &session, &late["messageId"]).await?;
    mark(
        client,
        &mut provider,
        &session,
        "The design review is tomorrow.",
    )
    .await?;
    let (proposal, answer) = provider.next().await?;
    let prompt: Value = serde_json::from_str(
        proposal["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap(),
    )?;
    let sources = prompt["sources"].as_array().unwrap();
    assert!(
        sources.iter().any(|source| source == authorized_text),
        "{sources:?}"
    );
    assert!(
        !sources.iter().any(|source| source == replaced_text
            || source == late_text
            || source == discarded_text),
        "{sources:?}"
    );
    answer.reply_text(r#"{"candidates":[]}"#);
    assert_eq!(
        receipt(client, &session, 0).await?["outcome"]["kind"],
        "empty"
    );
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_identity_change_requires_a_new_automatic_memory_grant() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, session, _) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    mark(
        client,
        &mut provider,
        &session,
        "Today's review is complete.",
    )
    .await?;
    provider.next().await?.1.reply_text(r#"{"candidates":[]}"#);
    let settled = receipt(client, &session, 0).await?;
    let query = json!({"sessionId":session});
    let original = call(client, "agent", "automaticMemory", query.clone()).await?;
    assert_eq!(original["receipts"][0], settled);
    mark(
        client,
        &mut provider,
        &session,
        "I prefer annotated reviews.",
    )
    .await?;
    let (_, proposal) = provider.next().await?;
    assert!(
        tokio::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(rig.directory.path().join("workspace"))
            .status()
            .await?
            .success()
    );
    let changed = call(client, "agent", "automaticMemory", query).await?;
    assert_eq!(changed["enabled"], false, "{changed}");
    assert!(changed["receipts"].as_array().unwrap().contains(&settled));
    proposal.reply_text(r#"{"candidates":[]}"#);
    let skipped = receipt(
        client,
        &session,
        settled["throughSequence"].as_u64().unwrap(),
    )
    .await?;
    assert_eq!(skipped["outcome"]["kind"], "skipped", "{skipped}");
    assert_eq!(skipped["attempts"], 1, "{skipped}");
    let rebound = call(
        client,
        "agent",
        "setAutomaticMemory",
        json!({"sessionId":session,"enabled":true}),
    )
    .await?;
    assert_eq!(rebound["enabled"], true);
    assert!(rebound["epoch"].as_u64().unwrap() > original["epoch"].as_u64().unwrap());
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_memory_settles_an_oversized_source_once_and_continues() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, session, _) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    let oversized = "I always choose annotated designs. ".repeat(1_000);
    mark(client, &mut provider, &session, &oversized).await?;
    let failed = tokio::select! {
        result = receipt(client, &session, 0) => result?,
        _ = provider.next() => return Err("oversized automatic memory prompt reached the provider".into()),
    };
    assert_eq!(failed["outcome"]["kind"], "failed", "{failed}");
    assert_eq!(failed["attempts"], 1, "{failed}");
    assert!(
        failed["outcome"]["reason"]
            .as_str()
            .unwrap()
            .contains("automatic memory input budget exceeded"),
        "{failed}"
    );
    let through = failed["throughSequence"].as_u64().unwrap();

    mark(
        client,
        &mut provider,
        &session,
        "The building closes at six today.",
    )
    .await?;
    provider.next().await?.1.reply_text(r#"{"candidates":[]}"#);
    let next = receipt(client, &session, through).await?;
    assert_eq!(next["afterSequence"], through);
    assert_eq!(next["outcome"]["kind"], "empty", "{next}");
    assert_eq!(next["attempts"], 1, "{next}");
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_memory_splits_large_messages_into_contiguous_claims() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, session, _) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    let first = "First discussion. ".repeat(310);
    let second = "Second discussion. ".repeat(310);
    let last = "Final discussion. ".repeat(800);
    for source in [&first, &second] {
        let sent = call(
            client,
            "agent",
            "send",
            json!({"sessionId":session,"message":source}),
        )
        .await?;
        provider.next().await?.1.reply_text("Done.");
        quiescent_message(client, &session, &sent["messageId"]).await?;
    }
    mark(client, &mut provider, &session, &last).await?;
    let mut cursor = 0;
    let mut operations = Vec::new();
    for expected in [json!([second, first]), json!([last])] {
        let (request, reply) = provider.next().await?;
        let prompt: Value = serde_json::from_str(
            request["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap(),
        )?;
        assert_eq!(prompt["sources"], expected);
        reply.reply_text(r#"{"candidates":[]}"#);
        let settled = receipt(client, &session, cursor).await?;
        assert_eq!(settled["afterSequence"], cursor);
        assert_eq!(settled["attempts"], 1);
        assert_eq!(settled["outcome"]["kind"], "empty");
        operations.push(settled["operationId"].clone());
        cursor = settled["throughSequence"].as_u64().unwrap();
    }
    assert_ne!(operations[0], operations[1]);
    let status = call(
        client,
        "agent",
        "automaticMemory",
        json!({"sessionId":session}),
    )
    .await?;
    assert_eq!(status["settledThrough"], cursor);
    assert!(status["pendingThrough"].is_null(), "{status}");
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_automatic_memory_session_allows_another_to_finish() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, first, model) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    let second = create(client, rig.directory.path(), &model, None).await?;
    let second = second["id"].as_str().unwrap();
    call(
        client,
        "agent",
        "setAutomaticMemory",
        json!({"sessionId":second,"enabled":true}),
    )
    .await?;

    mark(client, &mut provider, &first, "First session preference.").await?;
    let (_, held) = provider.next().await?;
    mark(client, &mut provider, second, "Second session preference.").await?;
    let (request, reply) = provider.next().await?;
    assert!(request.to_string().contains("Second session preference."));
    reply.reply_text(r#"{"candidates":[]}"#);
    let other = receipt(client, second, 0).await?;
    assert_eq!(other["outcome"]["kind"], "empty");
    held.reply_text(r#"{"candidates":[]}"#);
    let original = receipt(client, &first, 0).await?;
    assert_eq!(original["outcome"]["kind"], "empty");
    assert_ne!(original["operationId"], other["operationId"]);
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn master_memory_regrant_does_not_authorize_an_inflight_auto_attempt() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (_, session, _) = fixture(&mut rig, &provider).await?;
    let client = rig.client.as_ref().unwrap();
    let fact = "I prefer UI designs with generous whitespace.";
    mark(client, &mut provider, &session, fact).await?;
    let (_, answer) = provider.next().await?;
    answer.stall().await;
    master_policy(client, false).await?;
    master_policy(client, true).await?;
    tokio::time::timeout(Duration::from_secs(20), answer.wait_closed()).await?;
    let skipped = tokio::select! {
        result = receipt(client, &session, 0) => result?,
        _ = provider.next() => return Err("revoked automatic memory evidence reached a second model request".into()),
    };
    assert_eq!(skipped["outcome"]["kind"], "skipped", "{skipped}");
    assert_eq!(skipped["attempts"], 1, "{skipped}");
    let page = call(
        client,
        "agent",
        "memories",
        json!({"scope":{"kind":"project","sessionId":session},"limit":10}),
    )
    .await?;
    assert_eq!(page["records"], json!([]));
    master_policy(client, false).await?;
    let disabled = "This message belongs to the disabled interval.";
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":session,"message":disabled}),
    )
    .await?;
    provider.next().await?.1.reply_text("Done.");
    quiescent_message(client, &session, &sent["messageId"]).await?;
    master_policy(client, true).await?;
    let after = "This message belongs to the renewed interval.";
    mark(client, &mut provider, &session, after).await?;
    let (request, reply) = provider.next().await?;
    let prompt: Value = serde_json::from_str(
        request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(prompt["sources"], json!([after]));
    reply.reply_text(r#"{"candidates":[]}"#);
    let renewed = receipt(
        client,
        &session,
        skipped["throughSequence"].as_u64().unwrap(),
    )
    .await?;
    assert_eq!(renewed["outcome"]["kind"], "empty");
    assert!(rig.finish().await.is_empty());
    Ok(())
}

async fn interrupt_proposal(rig: &mut Rig, provider: &mut Provider) -> TestResult<Value> {
    let (first, held) = provider.next().await?;
    held.stall().await;
    let cleanup = tokio::time::timeout(Duration::from_secs(20), rig.finish()).await?;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    tokio::time::timeout(Duration::from_secs(5), held.wait_closed()).await?;
    drop(held);

    rig.client = None;
    rig.host = None;
    rig.store = None;
    rig.captured.lock().unwrap().take();
    rig.stop_serving = CancellationToken::new();
    Ok(first)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_memory_reopens_an_interrupted_claim_with_its_original_identity() -> TestResult<()>
{
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (boot, session, _) = fixture(&mut rig, &provider).await?;
    mark(
        rig.client.as_ref().unwrap(),
        &mut provider,
        &session,
        "I prefer to review design options side by side.",
    )
    .await?;
    let first = interrupt_proposal(&mut rig, &mut provider).await?;
    attach(&mut rig, &boot).await?;
    let (resumed, reply) = provider.next().await?;
    assert_eq!(first["messages"], resumed["messages"]);
    reply.reply_text_with_usage(r#"{"candidates":[]}"#, Usage::new(35, 5));
    let client = rig.client.as_ref().unwrap();
    let completed = receipt(client, &session, 0).await?;
    assert_eq!(completed["outcome"]["kind"], "empty", "{completed}");
    assert_eq!(completed["attempts"], 2, "{completed}");
    let mut usage = super::extract_management::extraction_attempts(
        client,
        &json!(session),
        serde_json::from_value(completed["operationId"].clone())?,
    )
    .await?;
    usage.sort_unstable_by_key(|row| row["origin"]["source"]["claim_attempt"].as_u64());
    assert_eq!(usage.len(), 2, "{usage:?}");
    assert_eq!(usage[0]["origin"]["source"]["claim_attempt"], 1);
    assert_eq!(usage[1]["origin"]["source"]["claim_attempt"], 2);
    assert_eq!(usage[0]["origin"]["source"]["attempt"], 1);
    assert_eq!(usage[1]["origin"]["source"]["attempt"], 1);
    assert_ne!(usage[0]["requestId"], usage[1]["requestId"]);
    assert_eq!(usage[0]["outcome"], "aborted");
    assert_eq!(usage[1]["outcome"], "success");
    assert_eq!(usage[1]["usage"]["input_tokens"], 35);
    assert!(rig.finish().await.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_skips_the_last_interrupted_claim_after_revocation() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let (boot, session, _) = fixture(&mut rig, &provider).await?;
    mark(
        rig.client.as_ref().unwrap(),
        &mut provider,
        &session,
        "I prefer annotated diagrams.",
    )
    .await?;
    interrupt_proposal(&mut rig, &mut provider).await?;
    attach(&mut rig, &boot).await?;
    interrupt_proposal(&mut rig, &mut provider).await?;
    {
        let store = root(rig.directory.path(), false).await?;
        let settings = maka_config::ConfigurationStore::for_root(store.owned_root()?).await?;
        let mut policy = settings.runtime_policy().await?;
        policy.policy.memory.enabled = false;
        settings
            .set_memory(policy.revision, policy.policy.memory)
            .await?;
        assert!(!settings.memory_authority().await?.enabled);
        settings.close().await?;
        store.shutdown().await?;
    }
    attach(&mut rig, &boot).await?;
    let client = rig.client.as_ref().unwrap();
    let skipped = tokio::select! {
        result = receipt(client, &session, 0) => result?,
        _ = provider.next() => return Err("revoked claim issued a third provider request".into()),
    };
    assert_eq!(skipped["outcome"]["kind"], "skipped", "{skipped}");
    assert_eq!(skipped["attempts"], 2, "{skipped}");
    let usage = super::extract_management::extraction_attempts(
        client,
        &json!(session),
        serde_json::from_value(skipped["operationId"].clone())?,
    )
    .await?;
    assert_eq!(usage.len(), 2, "{usage:?}");
    assert!(
        usage.iter().all(|row| row["outcome"] == "aborted"),
        "{usage:?}"
    );
    assert!(rig.finish().await.is_empty());
    Ok(())
}
