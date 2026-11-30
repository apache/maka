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
async fn grounded_conversation_returns_the_committed_memory() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let mut provider = Provider::start().await?;
    let base = rig.directory.path().to_owned();
    let boot = bootstrap_with(&base, provider.server.base_url(), |cfg| {
        cfg["tools"] = json!([{"name":"RememberConversation","description":"Save a requested memory",
            "target":{"kind":"export","name":"agent"},"method":"rememberConversation","input":"json","result":"json","confirmation":"preapproved"}]);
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
    let preferences = call(client, "settings", "assistantPreferences", json!({})).await?;
    call(client,"settings","updateAssistantPreferences",json!({
        "expectedRevision":preferences["revision"],"mutation":{"kind":"memory","value":{"enabled":true,"agentReadEnabled":true}}
    })).await?;
    let fact = "I prefer drawings for design reviews";
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":fact}),
    )
    .await?;
    let (_, reply) = provider.next().await?;
    let decoy = "I assume the user wants monochrome drawings";
    reply.reply_text(decoy);
    quiescent_message(client, id, &sent["messageId"]).await?;
    let hidden = "retired-label";
    let command = format!("帮我记住刚才说的个人偏好，可以吗？ My label is {hidden}.");
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":command}),
    )
    .await?;
    let (request, reply) = provider.next().await?;
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "RememberConversation")
    );
    // Retire a cited portion of the initiating message while its first model reply
    // is in flight. The same text occurs in both the evidence and the directive.
    let owner = rig.captured.lock().unwrap().clone().unwrap();
    let history = owner.durable.session_history(owner.run_owner(), id.into());
    let current = history.latest(&history.capture().await?).await?.unwrap();
    let start = command.find(hidden).unwrap();
    let reference = call(
        client,
        "agent",
        "memorySource",
        json!({
            "sessionId":id, "sequence":current.admission_sequence, "itemIndex":0,
            "start":start, "end":start + hidden.len(), "quote":hidden
        }),
    )
    .await?;
    let personal = json!({"kind":"personal"});
    let retired = call(client, "agent", "reconcileMemories", json!({
        "scope":personal, "writes":[{"edit":{"kind":"create","body":hidden}, "evidence":reference}]
    })).await?;
    let saved = &retired["results"][0];
    assert_eq!(saved["kind"], "created", "{retired}");
    let deleted = call(client, "agent", "changeMemory", json!({
        "scope":personal, "edit":{"kind":"delete","id":saved["id"], "expectedRevision":saved["revision"]}
    })).await?;
    assert_eq!(deleted["kind"], "deleted");
    reply.send_plan(tool_response(
        "RememberConversation",
        json!({"scope":"personal"}),
    ));
    let (proposal, reply) = provider.next().await?;
    let messages = proposal["messages"].as_array().unwrap();
    let prompt: Value =
        serde_json::from_str(messages.last().unwrap()["content"].as_str().unwrap())?;
    assert!(!prompt.to_string().contains(hidden), "{prompt}");
    let sources = prompt["sources"]
        .as_array()
        .ok_or_else(|| format!("expected frozen evidence proposal: {prompt}"))?;
    assert!(!sources.iter().any(|v| v == decoy));
    let index = sources
        .iter()
        .position(|v| v == fact)
        .ok_or("previous user text missing")?;
    let candidates = json!({"candidates":[{"body":"unsupported","source":index,"quote":decoy},{"body":fact,"source":index,"quote":fact}]});
    reply.reply_text(format!("```json\n{candidates}\n```"));
    let (audit, reply) = provider.next().await?;
    assert!(text_messages(&audit).contains(fact));
    assert!(!text_messages(&audit).contains(hidden));
    reply.reply_text(r#"{"verdicts":["requested"]}"#);
    let (result, reply) = provider.next().await?;
    assert!(
        result["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool" && m["content"].to_string().contains("created")),
        "{result}"
    );
    reply.reply_text("Saved.");
    quiescent_message(client, id, &sent["messageId"]).await?;
    let scope = personal;
    let page = call(
        client,
        "agent",
        "memories",
        json!({"scope":scope,"limit":10}),
    )
    .await?;
    let records = page["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record["body"], fact);
    assert_eq!(record["mode"], "user_recall");
    let evidence = call(
        client,
        "agent",
        "memoryEvidence",
        json!({
            "scope":scope,"id":record["id"],"assertion":record["assertion"],"limit":4
        }),
    )
    .await?;
    assert_eq!(
        evidence["evidence"][0]["source"]["reference"]["quote"], fact,
        "{evidence}"
    );
    assert!(rig.finish().await.is_empty());
    Ok(())
}
