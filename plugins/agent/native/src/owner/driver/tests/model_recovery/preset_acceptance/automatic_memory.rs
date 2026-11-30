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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requested_memory_runs_after_completion_with_only_enabled_user_evidence() -> TestResult<()>
{
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let base = rig.directory.path().to_owned();
    let boot = bootstrap_with(&base, provider.server.base_url(), |cfg| {
        cfg["tools"] = json!([{"name":"RequestMemoryExtraction","description":"Request extraction after completion",
            "target":{"kind":"export","name":"agent"},"method":"requestMemoryExtraction","input":"json","result":"json","confirmation":"preapproved"}]);
    }).await?;
    attach(&mut rig, &boot).await?;
    let client = rig.client.as_ref().unwrap();
    let model = model_options(
        client,
        &boot.base_url,
        false,
        json!({"contextWindow":128000}),
    )
    .await?;
    let session = create(client, &base, &model, None).await?;
    let id = session["id"].as_str().unwrap();
    let prefs = call(client, "settings", "assistantPreferences", json!({})).await?;
    let changed = call(client, "settings", "updateAssistantPreferences", json!({
        "expectedRevision":prefs["revision"],"mutation":{"kind":"memory","value":{"enabled":true,"agentReadEnabled":false}}
    })).await?;
    assert_eq!(changed["kind"], "committed");
    let query = json!({"sessionId":id});
    let status = call(client, "agent", "automaticMemory", query.clone()).await?;
    assert_eq!(status["enabled"], false);
    let old = "My old project used a private orchid label.";
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":old}),
    )
    .await?;
    let (request, answer) = provider.next().await?;
    assert!(!super::super::bot_tools::has_tool(
        &request,
        "RequestMemoryExtraction"
    ));
    let queued_text = "The old project also used a private fern label.";
    let queued = call(
        client,
        "agent",
        "send",
        json!({
            "sessionId":id,"message":queued_text,"delivery":"queue"
        }),
    )
    .await?;
    let enabled = call(
        client,
        "agent",
        "setAutomaticMemory",
        json!({"sessionId":id,"enabled":true}),
    )
    .await?;
    assert_eq!(enabled["enabled"], true);
    let steered_fact = "I prefer design reviews to start with the accessibility criteria.";
    let steering = call(
        client,
        "agent",
        "send",
        json!({
            "sessionId":id,"message":steered_fact,"delivery":"steer"
        }),
    )
    .await?;
    assert_eq!(steering["kind"], "queued", "{steering}");
    answer.reply_text("OK");
    let (steered_request, reply) = provider.next().await?;
    assert!(text_messages(&steered_request).contains(steered_fact));
    assert!(!super::super::bot_tools::has_tool(
        &steered_request,
        "RequestMemoryExtraction"
    ));
    reply.reply_text("Noted.");
    let (queued_request, reply) = provider.next().await?;
    assert!(text_messages(&queued_request).contains(queued_text));
    reply.reply_text("Understood.");
    quiescent_message(client, id, &sent["messageId"]).await?;
    quiescent_message(client, id, &queued["messageId"]).await?;
    let fact = "For this project, I prefer annotated sketches in design reviews.";
    let decoy = "My guess is the sketches should be purple.";
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":fact}),
    )
    .await?;
    provider.next().await?.1.reply_text(decoy);
    quiescent_message(client, id, &sent["messageId"]).await?;
    let unmarked = call(client, "agent", "automaticMemory", query.clone()).await?;
    assert_eq!(unmarked["settledThrough"], enabled["settledThrough"]);
    assert!(unmarked["pendingThrough"].is_null(), "{unmarked}");

    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":"The design review is tomorrow."}),
    )
    .await?;
    let (request, answer) = provider.next().await?;
    let tool = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "RequestMemoryExtraction")
        .ok_or("missing completion tool")?;
    assert!(
        tool["function"]["parameters"]["properties"]
            .as_object()
            .is_none_or(|properties| properties.is_empty())
    );
    answer.send_plan(tool_response("RequestMemoryExtraction", json!({})));
    let (followup, answer) = provider.next().await?;
    assert!(
        followup["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool" && m["content"].as_str() == Some("true")),
        "{followup}"
    );
    answer.reply_text("The review is on the calendar.");

    let (proposal, answer) = provider.next().await?;
    // Hold the auxiliary provider response open until the user Run is durably complete.
    tokio::time::timeout(
        Duration::from_secs(20),
        quiescent_message(client, id, &sent["messageId"]),
    )
    .await??;
    let prompt: Value = serde_json::from_str(
        proposal["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap(),
    )?;
    let sources = prompt["sources"]
        .as_array()
        .ok_or("missing proposal sources")?;
    assert!(
        sources.iter().any(|text| text == steered_fact),
        "{sources:?}"
    );
    assert!(
        !sources
            .iter()
            .any(|text| text == old || text == queued_text || text == decoy),
        "{sources:?}"
    );
    let index = sources
        .iter()
        .position(|text| text == fact)
        .ok_or("unmarked in-range evidence missing")?;
    answer.reply_text_with_usage(
        json!({"candidates":[{"body":fact,"source":index,"quote":fact}]}).to_string(),
        Usage::new(38, 7),
    );
    provider
        .next()
        .await?
        .1
        .reply_text_with_usage(r#"{"verdicts":["requested"]}"#, Usage::new(31, 3));
    let receipt = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = call(client, "agent", "automaticMemory", query.clone()).await?;
            let receipts = status["receipts"]
                .as_array()
                .ok_or("missing automatic memory receipts")?;
            if let Some(saved) = receipts
                .iter()
                .find(|row| row["outcome"]["kind"] == "saved")
            {
                return Ok::<_, Box<dyn Error + Send + Sync>>(saved.clone());
            }
            if status["pendingThrough"].is_null() {
                return Err(format!(
                    "automatic extraction settled without saving the fact: {status}"
                )
                .into());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    let scope = json!({"kind":"project","sessionId":id});
    let page = call(
        client,
        "agent",
        "memories",
        json!({"scope":scope,"limit":10}),
    )
    .await?;
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    assert_eq!(
        receipt["result"]["results"][0]["id"], rows[0]["id"],
        "{receipt}"
    );
    assert_eq!(rows[0]["mode"], "auto_recall");
    assert_eq!(rows[0]["body"], fact);
    let evidence = call(
        client,
        "agent",
        "memoryEvidence",
        json!({
            "scope":scope,"id":rows[0]["id"],"assertion":rows[0]["assertion"],"limit":4
        }),
    )
    .await?;
    assert_eq!(
        evidence["evidence"][0]["source"]["reference"]["quote"],
        fact
    );
    assert_eq!(
        evidence["evidence"][0]["source"]["operationId"],
        receipt["operationId"]
    );
    let attempts = super::extract_management::extraction_attempts(
        client,
        &session["id"],
        serde_json::from_value(receipt["operationId"].clone())?,
    )
    .await?;
    let mut tokens = attempts
        .iter()
        .map(|row| {
            (
                row["usage"]["input_tokens"].as_u64(),
                row["usage"]["output_tokens"].as_u64(),
            )
        })
        .collect::<Vec<_>>();
    tokens.sort_unstable();
    assert_eq!(tokens, [(Some(31), Some(3)), (Some(38), Some(7))]);
    assert!(rig.finish().await.is_empty());
    Ok(())
}
