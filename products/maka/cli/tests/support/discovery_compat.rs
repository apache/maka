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

//! Seal a real legacy report after Bot admission but before scheduler settlement.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Delivering {
    task: String,
    fire: String,
    bot: String,
    worker: String,
    active_key: String,
}

fn database(root: &Path) -> Connection {
    let db = Connection::open(root.join(maka_event_log::root::ROOT_DATABASE)).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db
}
fn active(db: &Connection) -> Option<(String, Value)> {
    let row: Option<(String, String)> = db.query_row(
        "SELECT key, value_json FROM plugin_data
         WHERE package_id='maka.agent.scheduler' AND key LIKE '%discovery/active' AND value_json IS NOT NULL",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().unwrap();
    row.map(|(key, value)| (key, serde_json::from_str(&value).unwrap()))
}
impl Delivering {
    fn completed_key(&self) -> String {
        format!(
            "{}discovery/completed/{}",
            self.active_key.strip_suffix("discovery/active").unwrap(),
            hex::encode(Sha256::digest(self.fire.as_bytes()))
        )
    }
    fn report_request(&self) -> String {
        hex::encode(Sha256::digest(
            format!("discovery-report/{}", self.fire).as_bytes(),
        ))
    }
    fn from_job(active_key: String, job: &Value) -> Self {
        Self {
            task: job["task_id"].as_str().unwrap().into(),
            fire: job["fire_id"].as_str().unwrap().into(),
            bot: job["bot"].as_str().unwrap().into(),
            worker: job["worker"].as_str().unwrap().into(),
            active_key,
        }
    }
    pub(super) fn seal(&self, root: &Path) {
        let db = database(root);
        let (_, job) = active(&db).unwrap();
        assert_eq!(job["phase"]["kind"], "delivering");
        assert_eq!(job["fire_id"], self.fire);
        // Older Jobs have neither dossier field. The original model, target,
        // memory record, pending parent fire and queue receipt are preserved.
        db.execute(
            "UPDATE plugin_data SET value_json=json_remove(value_json,'$.upserted_dossiers','$.interrupts')
             WHERE key=? AND package_id='maka.agent.scheduler'",
            [&self.active_key],
        ).unwrap();
        let released = db.execute(
            "DELETE FROM plugin_data WHERE package_id='maka.agent.scheduler' AND key=? AND value_json IS NULL",
            [self.completed_key()],
        ).unwrap();
        assert_eq!(released, 1);
        assert_eq!(self.enqueue_count(&db), 1);
    }
    fn enqueue_count(&self, db: &Connection) -> i64 {
        maka_event_log::content::register_sql_functions(db).unwrap();
        db.query_row(
            "SELECT count(*) FROM agent_queue_events e JOIN contents b ON b.id=e.body_content_id
             WHERE e.session=? AND json_extract(maka_content_text(b.payload,b.encoding),'$.edit.kind')='enqueue'
               AND json_extract(maka_content_text(b.payload,b.encoding),'$.edit.request.id')=?",
            params![self.bot, self.report_request()],
            |row| row.get(0),
        ).unwrap()
    }
    pub(super) async fn verify(&self, client: &Client, root: &Path) {
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let detail = call(
                    client,
                    "agent",
                    "schedules",
                    json!({"kind":"get","taskId":self.task}),
                    Attachments::new(),
                )
                .await;
                let runs = detail["detail"]["task"]["runs"].as_array().unwrap();
                if !runs.is_empty() {
                    assert_eq!(runs.len(), 1);
                    assert_eq!(runs[0]["id"], self.fire);
                    assert_eq!(runs[0]["outcome"], "ok", "{runs:?}");
                    assert_eq!(runs[0]["sessionId"], self.worker);
                    let db = database(root);
                    assert!(active(&db).is_none());
                    assert_eq!(self.enqueue_count(&db), 1);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("unsettled legacy report did not recover");
    }
}

pub(super) fn reply(body: &Value, root: &Path, nonce: &str) -> Option<TurnPlan> {
    let messages = body["messages"].to_string();
    let report = format!("compat-legacy-finding-{nonce}");
    if messages.contains(&report) {
        return Some(
            TurnPlan::new()
                .push_text("Report received.")
                .with_usage(Usage::new(32, 4))
                .finish(FinishReason::Stop),
        );
    }
    if !messages.contains(&format!("compat-legacy-investigation-{nonce}")) {
        return None;
    }
    let complete = body["tools"]
        .as_array()?
        .iter()
        .find(|tool| tool["function"]["name"] == "DiscoveryComplete")?;
    let finding = json!({"kind":"report","text":report});
    // The producer can be an older binary with an unwrapped tool schema.
    let input = if complete["function"]["parameters"]["properties"]
        .get("request")
        .is_some()
    {
        json!({"request":finding})
    } else {
        finding
    };
    let db = database(root);
    let (key, job) = active(&db).expect("worker has a durable investigation");
    let cut = Delivering::from_job(key, &job);
    // Reserve only this fire's completion CAS. All queue and memory writes still
    // use the real Host. Removing the tombstone after shutdown releases the cut.
    db.execute(
        "INSERT OR IGNORE INTO plugin_data(package_id,scope_id,key,revision,value_json)
         SELECT package_id,scope_id,?1,1,NULL FROM plugin_data
         WHERE package_id='maka.agent.scheduler' AND key=?2",
        params![cut.completed_key(), cut.active_key],
    )
    .unwrap();
    Some(
        TurnPlan::new()
            .push_tool_call("compat-discovery-complete", "DiscoveryComplete", input)
            .with_usage(Usage::new(64, 8))
            .finish(FinishReason::ToolCalls),
    )
}

pub(super) async fn start(
    client: &Client,
    dirs: &EnvDirs,
    connection: &str,
    nonce: &str,
) -> Delivering {
    let agent = |method, input| call(client, "agent", method, input, Attachments::new());
    let opened = agent(
        "openBot",
        json!({"workspace":{"kind":"directory","path":dirs.workspace}}),
    )
    .await;
    let bot = opened["sessionId"].as_str().unwrap();
    let model = json!({"connectionId":connection,"modelId":"gpt-4.1"});
    let backend =
        json!({"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null});
    agent("selectBackend", json!({"sessionId":bot,"backend":backend})).await;
    let observed = agent("observe", json!({"sessionId":bot})).await;
    let session = &observed["session"];
    let effect = json!({
        "kind": "discovery",
        "target": {
            "sessionId": bot,
            "workspace": session["workspace"],
            "binding": session["binding"],
            "permissions": session["permissions"],
            "boundaryRevision": session["boundaryRevision"],
        },
        "model": model,
        "thinkingLevel": null,
        "workerTools": "read_only",
    });
    let preview = agent(
        "schedules",
        json!({"kind":"preview_discovery","effect":effect}),
    )
    .await;
    let created = agent(
        "schedule",
        json!({
            "kind": "create",
            "input": {
                "task": {
                    "title": "Compatibility report",
                    "intentBody": format!("compat-legacy-investigation-{nonce}"),
                    "effect": effect,
                    "schedule": {"kind":"once","runAt":4102444800000i64},
                    "maxFires": null,
                    "expiresAt": null,
                },
                "approvedTools": preview["names"],
                "timezone": "UTC",
                "misfire": "latest",
            }
        }),
    )
    .await;
    assert_eq!(created["kind"], "committed", "{created}");
    let task = &created["taskId"];
    let info = agent("schedules", json!({"kind":"get","taskId":task})).await;
    let fired = agent(
        "schedule",
        json!({"kind":"trigger_now","taskId":task,"revision":info["detail"]["revision"]}),
    )
    .await;
    assert_eq!(fired["kind"], "committed", "{fired}");
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            {
                let db = database(&dirs.root);
                if let Some((key, job)) = active(&db)
                    && job["task_id"] == *task
                    && job["phase"]["kind"] == "delivering"
                {
                    let cut = Delivering::from_job(key, &job);
                    if cut.enqueue_count(&db) == 1 {
                        return cut;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("legacy report did not reach the Bot queue before settlement")
}
