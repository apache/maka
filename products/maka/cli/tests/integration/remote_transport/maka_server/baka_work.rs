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

use super::{Client, Host, Sandbox, agent_call, command_for_in};
use crate::baka_watch::{save_connection, wait_completed};
use maka_host_runtime::application::transport::Reply;
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRole, TurnPlan,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinHandle,
    time::{sleep, timeout},
};

const CHANGE: &str = "changeBakaWorkItem";

struct Site {
    sandbox: Sandbox,
    host: Host,
    client: Client,
    socket: PathBuf,
    backend: Value,
}

impl Site {
    async fn start(base: &str) -> Self {
        let sandbox = Sandbox::new().await.unwrap();
        let command = command_for_in(
            &crate::maka_executable(),
            &sandbox.home,
            &sandbox.workspace,
            sandbox.directory.path(),
        );
        let mut host = Host::spawn_command(command, &sandbox.root).unwrap();
        let (client, socket) = host.ready().await.unwrap();
        let connection = save_connection(&client, base).await;
        let backend = json!({"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null});
        Self {
            sandbox,
            host,
            client,
            socket,
            backend,
        }
    }

    fn root(&self) -> &str {
        &self.client.source().state_domain
    }

    fn uri(&self, id: &str) -> String {
        format!("maka://root/{}/session/{id}", self.root())
    }

    async fn call(&self, method: &str, input: Value) -> Value {
        agent_call(&self.client, method, input)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    async fn run(&self, id: &str, message: &str) {
        let sent = self
            .call(
                "send",
                json!({"sessionId":id,"message":message,"backend":self.backend,"delivery":"queue"}),
            )
            .await;
        assert_eq!(sent["kind"], "queued", "{sent}");
        wait_completed(&self.client, id, &sent["messageId"]).await;
    }

    async fn ordinary(&self) -> String {
        let created = self
            .call(
                "sessionCreate",
                json!({
                    "title":"Review",
                    "workspace":{"kind":"directory","path":self.sandbox.workspace},
                    "backend":self.backend,
                }),
            )
            .await;
        created["session"]["id"].as_str().unwrap().into()
    }

    async fn archived(&self, id: &str) -> bool {
        self.call("sessionRead", json!({"sessionId":id})).await["session"]["archived"]
            .as_bool()
            .unwrap()
    }

    async fn items(&self) -> Vec<Value> {
        let mut result = self.call("bakaWorkItems", json!({})).await;
        serde_json::from_value(result["items"].take()).unwrap()
    }

    async fn restart(&mut self, mutate_db: impl FnOnce(&std::path::Path)) {
        self.host.quit(&mut self.client).await.unwrap();
        mutate_db(&self.sandbox.root.join("runtime-rust.sqlite"));
        let command = command_for_in(
            &crate::maka_executable(),
            &self.sandbox.home,
            &self.sandbox.workspace,
            self.sandbox.directory.path(),
        );
        let mut host = Host::spawn_command(command, &self.sandbox.root).unwrap();
        let (client, socket) = host.ready().await.unwrap();
        self.host = host;
        self.client = client;
        self.socket = socket;
    }

    async fn stop(mut self) {
        self.host.quit(&mut self.client).await.unwrap();
        self.sandbox.directory.close().unwrap();
    }
}

const CREATE: &[u8] = br#""kind":"create""#;
const BIND: &[u8] = br#""kind":"bind""#;
const OFFLINE_RESULT: &[u8] = br#""summary":"Offline result""#;

enum Link {
    Normal,
    LoseReceiptAfter(&'static [u8]),
    UnbindAndCompletion,
}

enum Exchange {
    Request(&'static [u8], Vec<u8>),
    Receipt(Vec<u8>),
    Done,
}

impl Exchange {
    fn observe(&mut self, bytes: &[u8], from_caller: bool) {
        let (tag, tail) = match self {
            Self::Request(tag, tail) if from_caller => (*tag, tail),
            Self::Receipt(tail) if !from_caller => {
                (br#""kind":"mutation","reply":"#.as_slice(), tail)
            }
            _ => return,
        };
        // The local peer tunnel can split a JSON tag across IPC reads.
        tail.extend_from_slice(bytes);
        if tail.windows(tag.len()).any(|part| part == tag) {
            *self = if tag == CREATE || tag == BIND {
                // The prepared response must reach the caller before it can commit.
                Self::Request(br#""kind":"confirm""#, Vec::new())
            } else if from_caller {
                Self::Receipt(Vec::new())
            } else {
                Self::Done
            };
        } else {
            tail.drain(..tail.len().saturating_sub(tag.len() - 1));
        }
    }
}

async fn connect(caller: &Site, peer: &Site, link: Link) -> JoinHandle<()> {
    let a = maka_host_runtime::ipc::connect(&caller.socket)
        .await
        .unwrap();
    let b = maka_host_runtime::ipc::connect(&peer.socket).await.unwrap();
    let (mut a, mut b) = tokio::try_join!(
        Client::attach_local_peer(
            a,
            Some(caller.client.epoch()),
            peer.root().into(),
            "Studio".into(),
            true
        ),
        Client::attach_local_peer(
            b,
            Some(peer.client.epoch()),
            caller.root().into(),
            "Studio".into(),
            false
        ),
    )
    .unwrap();
    tokio::spawn(async move {
        let (request, mut reverse) = match link {
            Link::Normal => {
                tokio::io::copy_bidirectional(&mut a, &mut b).await.unwrap();
                return;
            }
            Link::LoseReceiptAfter(request) => (request, Exchange::Done),
            Link::UnbindAndCompletion => (
                br#""kind":"unbind""#.as_slice(),
                Exchange::Request(OFFLINE_RESULT, Vec::new()),
            ),
        };
        let mut forward = Exchange::Request(request, Vec::new());
        let mut outbound = [0; 8192];
        let mut inbound = [0; 8192];
        loop {
            let (bytes, writer, from_caller) = tokio::select! {
                n = a.read(&mut outbound) => (&outbound[..n.unwrap()], &mut b, true),
                n = b.read(&mut inbound) => (&inbound[..n.unwrap()], &mut a, false),
            };
            assert!(!bytes.is_empty(), "link closed before receipt");
            forward.observe(bytes, from_caller);
            reverse.observe(bytes, !from_caller);
            if matches!((&forward, &reverse), (Exchange::Done, Exchange::Done)) {
                return;
            }
            // The first WorkUpdate can overtake the Create or Bind receipt on the reverse stream.
            if !from_caller
                && (request == CREATE || request == BIND)
                && matches!(forward, Exchange::Receipt(_))
            {
                continue;
            }
            writer.write_all(bytes).await.unwrap();
        }
    })
}

async fn lose_completion_receipt(worker: &Site, manager: &Site) {
    let link = connect(worker, manager, Link::LoseReceiptAfter(OFFLINE_RESULT)).await;
    timeout(Duration::from_secs(30), link)
        .await
        .expect("missing offline completion receipt")
        .unwrap();
    disconnected(manager, worker).await;
}

async fn disconnect(link: JoinHandle<()>, a: &Site, b: &Site) {
    link.abort();
    assert!(link.await.unwrap_err().is_cancelled());
    disconnected(a, b).await;
}

async fn disconnected(a: &Site, b: &Site) {
    for site in [a, b] {
        loop {
            let list = site.call("sessionList", json!({})).await;
            if list["peers"].as_array().is_none_or(Vec::is_empty) {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    }
}

struct Step {
    id: String,
    name: &'static str,
    input: Value,
    output: Option<String>,
}

struct Manager<'a> {
    site: &'a Site,
    session: String,
    step: Arc<Mutex<Option<Step>>>,
}

impl<'a> Manager<'a> {
    async fn open(site: &'a Site, step: Arc<Mutex<Option<Step>>>) -> Self {
        let opened = site.call("openBaka", json!({})).await;
        Self {
            site,
            session: opened["sessionId"].as_str().unwrap().into(),
            step,
        }
    }

    async fn reset(&self) -> Manager<'a> {
        let current = self
            .site
            .call("sessionRead", json!({"sessionId":self.session}))
            .await;
        let archived = self
            .site
            .call(
                "changeSession",
                json!({
                    "sessionId":self.session, "action":"archive",
                    "expectedRevision":current["session"]["revision"]
                }),
            )
            .await;
        assert_eq!(archived["kind"], "changed", "{archived}");
        let replacement = Manager::open(self.site, self.step.clone()).await;
        assert_ne!(replacement.session, self.session);
        assert!(self.site.items().await.is_empty());

        replacement
    }

    async fn invoke(&self, name: &'static str, input: Value) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        *self.step.lock().unwrap() = Some(Step {
            id: id.clone(),
            name,
            input,
            output: None,
        });
        self.site.run(&self.session, &format!("Execute {id}")).await;
        let step = self.step.lock().unwrap().take().unwrap();
        step.output
            .unwrap_or_else(|| panic!("missing {name} result"))
    }

    async fn request_create(&self, site: &Site, mode: &str) -> String {
        self.invoke(
            "SessionCreate",
            json!({
                "title":"Review", "targetRoot":site.root(), "workMode":mode,
                "workspace":{"kind":"directory","path":site.sandbox.workspace},
                "backend":site.backend,
            }),
        )
        .await
    }

    async fn create(&self, site: &Site, mode: &str) -> String {
        let raw = self.request_create(site, mode).await;
        let created: Value =
            serde_json::from_str(&raw).unwrap_or_else(|e| panic!("SessionCreate: {e}: {raw}"));
        assert_eq!(created["kind"], "created", "{created}");
        created["session"]["id"].as_str().unwrap().into()
    }

    async fn wakes(&self) -> Vec<Value> {
        let mut input =
            json!({"sessionId":self.session, "position":{"kind":"tail"}, "view":"conversation"});
        let mut wakes = Vec::new();
        loop {
            let page = self.site.call("history", input.clone()).await;
            assert_eq!(page["kind"], "ready", "{page}");
            wakes.extend(
                page["chunks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| {
                        row["role"] == "user"
                            && row["offset"] == 0
                            && matches!(
                                row["origin"]["kind"].as_str(),
                                Some("baka_worker" | "cross_root" | "session_completion")
                            )
                    })
                    .map(|row| row["origin"].clone()),
            );
            if page["before"].is_null() {
                return wakes;
            }
            input["through"] = page["through"].clone();
            input["position"] = json!({"kind":"before","cursor":page["before"]});
        }
    }
}

fn item<'a>(items: &'a [Value], root: &str, session: &str) -> &'a Value {
    items
        .iter()
        .find(|item| {
            item["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["rootId"] == root && m["sessionId"] == session)
        })
        .unwrap_or_else(|| panic!("missing {root}/{session}: {items:?}"))
}

async fn wait_member(a: &Site, b: &Site, session: &str, ready: impl Fn(&Value) -> bool) {
    let mut watch = a
        .client
        .call(
            "agent",
            "watchBakaWorkItems".into(),
            json!({}),
            Default::default(),
        )
        .await
        .unwrap();
    watch.start().await.unwrap();
    assert!(matches!(watch.receive().await.unwrap(), Reply::Subscribed));
    loop {
        let reply = watch.pull().await.unwrap();
        let Reply::Item { value } = reply else {
            panic!("{reply:?}")
        };
        let worker = value["items"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| item["members"].as_array().unwrap())
            .find(|m| m["rootId"] == b.root() && m["sessionId"] == session)
            .unwrap();
        if ready(worker) {
            break;
        }
    }
    watch.close().await.unwrap();
}

fn reviewed(worker: &Value) -> bool {
    worker["working"] == false && worker["preview"] == "Review completed"
}

async fn start_mock(script: Arc<Mutex<Option<Step>>>) -> maka_mock_ai::MockAiServer {
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("gpt-4.1"),
                ModelEntry::simple("gpt-4.1-mini"),
            ],
            ..Default::default()
        })
        .handler_fn(move |request, _| {
            let mut script = script.lock().unwrap();
            if let Some(step) = script.as_mut()
                && request
                    .messages
                    .iter()
                    .any(|m| m.role == NormalizedRole::User && m.text.contains(&step.id))
            {
                if let Some(result) = request.messages.iter().find(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some(&step.id)
                }) {
                    step.output = Some(result.text.clone());
                } else if !request.tools.is_empty() {
                    let plan = TurnPlan::new();
                    return if request.tools.iter().any(|t| t.name == step.name) {
                        plan.push_tool_call(&step.id, step.name, step.input.clone())
                    } else {
                        plan.push_tool_call(
                            format!("search_{}", step.id),
                            "tool_search",
                            json!({"query":step.name, "limit":5}),
                        )
                    }
                    .finish(FinishReason::ToolCalls);
                }
            }
            if request
                .messages
                .iter()
                .any(|m| m.role == NormalizedRole::User && m.text.contains("Offline review"))
            {
                return TurnPlan::text("Offline result");
            }
            TurnPlan::text("Review completed")
        })
        .start()
        .await
        .unwrap()
}

async fn with_sites(test: impl AsyncFnOnce(&Site, &Site, Manager<'_>)) {
    timeout(Duration::from_secs(120), async {
        let step = Arc::new(Mutex::new(None::<Step>));
        let server = start_mock(step.clone()).await;
        let base = server.base_url();
        let (a, b) = tokio::join!(Site::start(&base), Site::start(&base));
        let manager = Manager::open(&a, step).await;
        test(&a, &b, manager).await;
        tokio::join!(a.stop(), b.stop());
        server.assert_no_panics();
        server.shutdown().await;
    })
    .await
    .expect("cross root Baka work timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bind_receipt_recovers_the_original_adoption() {
    with_sites(async |a, b, manager| {
        let worker = b.ordinary().await;
        b.run(&worker, "Check the draft").await;
        let adopt = json!({"kind":"adopt","rootId":b.root(),"sessionId":worker,"mode":"direct"});
        let lost = connect(a, b, Link::LoseReceiptAfter(BIND)).await;
        agent_call(&a.client, CHANGE, adopt.clone())
            .await
            .unwrap_err();
        lost.await.unwrap();
        disconnected(a, b).await;
        assert!(a.items().await.is_empty());

        let link = connect(a, b, Link::Normal).await;
        a.call(CHANGE, adopt).await;
        let items = a.items().await;
        assert_eq!(items.len(), 1);
        let recovered = item(&items, b.root(), &worker);
        assert_eq!(recovered["mode"], "direct");
        assert_eq!(recovered["members"][0]["adopted"], true);
        assert!(reviewed(&recovered["members"][0]));
        b.run(&worker, "Offline review").await;
        wait_member(a, b, &worker, |m| {
            m["working"] == false && m["preview"] == "Offline result"
        })
        .await;
        assert!(manager.wakes().await.is_empty());
        disconnect(link, a, b).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_progress_replays_lost_bind_without_losing_the_input() {
    with_sites(async |a, b, manager| {
        let worker = b.ordinary().await;
        b.run(&worker, "Check the draft").await;
        let adopt = json!({"kind":"adopt","rootId":b.root(),"sessionId":worker,"mode":"direct"});
        let lost = connect(a, b, Link::LoseReceiptAfter(BIND)).await;
        agent_call(&a.client, CHANGE, adopt).await.unwrap_err();
        lost.await.unwrap();
        disconnected(a, b).await;
        assert!(a.items().await.is_empty());
        b.run(&worker, "Offline review").await;
        lose_completion_receipt(b, a).await;
        let link = connect(a, b, Link::Normal).await;
        let items = a.items().await;
        let recovered = item(&items, b.root(), &worker);
        assert_eq!(recovered["mode"], "direct");
        assert_eq!(recovered["members"][0]["preview"], "Offline result");
        a.run(&manager.session, "Collect updates").await;
        let history = a.call("history",json!({"sessionId":manager.session, "position":{"kind":"tail"}, "view":"conversation"})).await;
        let fact = history["chunks"].as_array().unwrap().iter()
            .find(|row| row["origin"]["kind"] == "work_facts_delta").unwrap();
        let body = fact["text"].as_str().unwrap();
        assert!(body.contains("Offline review") && body.contains("Offline result"), "{body}");
        assert!(!body.contains("Check the draft"), "{body}");
        assert!(manager.wakes().await.is_empty());
        disconnect(link, a, b).await;
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resetting_during_bind_retires_the_late_worker() {
    with_sites(async |a, b, manager| {
        let worker = b.ordinary().await;
        let adopt = json!({"kind":"adopt","rootId":b.root(),"sessionId":worker,"mode":"delegated"});
        let lost = connect(a, b, Link::LoseReceiptAfter(BIND)).await;
        agent_call(&a.client, CHANGE, adopt.clone())
            .await
            .unwrap_err();
        lost.await.unwrap();
        disconnected(a, b).await;
        assert!(a.items().await.is_empty());

        b.run(&worker, "Offline review").await;
        let replacement = manager.reset().await;
        // Observe both the stale progress and the matching Unbind before
        // reconnecting. Neither may attach the worker to the new manager.
        let unbind = connect(a, b, Link::UnbindAndCompletion).await;
        unbind.await.unwrap();
        disconnected(a, b).await;
        assert!(a.items().await.is_empty());
        let link = connect(a, b, Link::Normal).await;
        a.call(CHANGE, adopt).await;
        assert_eq!(
            item(&a.items().await, b.root(), &worker)["members"][0]["preview"],
            "Offline result"
        );
        assert!(replacement.wakes().await.is_empty());
        disconnect(link, a, b).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_watch_and_remote_binding_exclude_each_other() {
    with_sites(async |a, b, _| {
        b.call("openBaka", json!({})).await;
        let worker = b.ordinary().await;
        let local = json!({"kind":"adopt","sessionId":worker,"mode":"direct"});
        let remote = json!({"kind":"adopt","sessionId":worker,"rootId":b.root(),"mode":"direct"});
        let link = connect(a, b, Link::Normal).await;
        b.call(CHANGE, local.clone()).await;
        let error = agent_call(&a.client, CHANGE, remote.clone())
            .await
            .unwrap_err();
        assert!(error.contains("baka_work_binding_conflict"), "{error}");
        assert!(a.items().await.is_empty());
        assert_eq!(b.items().await.len(), 1);
        b.call(CHANGE, json!({"kind":"detach","sessionId":worker}))
            .await;
        a.call(CHANGE, remote).await;
        let error = agent_call(&b.client, CHANGE, local).await.unwrap_err();
        assert!(error.contains("baka_work_binding_conflict"), "{error}");
        assert!(b.items().await.is_empty());
        assert_eq!(a.items().await.len(), 1);
        disconnect(link, a, b).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_work_update_recovers_direct_work_after_lost_create_receipt() {
    with_sites(async |a, b, manager| {
        let lost = connect(a, b, Link::LoseReceiptAfter(CREATE)).await;
        let raw = manager.request_create(b, "direct").await;
        lost.await.unwrap();
        disconnected(a, b).await;
        assert!(a.items().await.is_empty(), "{raw}");
        let list = b.call("sessionList", json!({})).await;
        let [worker] = list["sessions"].as_array().unwrap().as_slice() else {
            panic!("expected one remote worker: {list}");
        };
        let id = worker["id"].as_str().unwrap();

        let update = connect(b, a, Link::LoseReceiptAfter(br#""kind":"work_update""#)).await;
        timeout(Duration::from_secs(30), update).await.expect("missing first WorkUpdate receipt").unwrap();
        disconnected(a, b).await;
        let items = a.items().await;
        assert_eq!(items.len(), 1, "{items:?}");
        let recovered = item(&items, b.root(), id);
        assert_eq!(recovered["mode"], "direct", "{recovered}");
        assert_eq!(recovered["members"][0]["adopted"], false);
        assert_eq!(recovered["members"][0]["title"], "Review");

        let link = connect(a, b, Link::Normal).await;
        b.run(id, "Check the draft").await;
        wait_member(a, b, id, reviewed).await;
        b.run(id, "Offline review").await;
        wait_member(a, b, id, |m| m["working"] == false && m["preview"] == "Offline result").await;
        a.run(&manager.session, "Collect updates").await;
        a.run(&manager.session, "Check again").await;
        let history = a.call("history", json!({
            "sessionId":manager.session,"position":{"kind":"tail"},"view":"conversation"
        })).await;
        let mut facts = history["chunks"].as_array().unwrap().iter()
            .filter(|row| row["origin"]["kind"] == "work_facts_delta");
        let body = facts.next().unwrap()["text"].as_str().unwrap();
        assert!(facts.next().is_none(), "{history}");
        let data = body.strip_prefix("<work_facts_delta>\n").unwrap()
            .strip_suffix("\n</work_facts_delta>").unwrap();
        assert_eq!(serde_json::from_str::<Value>(data).unwrap(), json!([{
            "sessionId":id,"rootId":b.root(),"mode":"direct","turns":2,
            "user":"Check the draft\nOffline review","result":"completed","summary":"Offline result"
        }]));
        assert!(manager.wakes().await.is_empty());
        disconnect(link, a, b).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_baka_offline_unbinds_remote_work_on_reconnect() {
    with_sites(async |a, b, manager| {
        let link = connect(a, b, Link::Normal).await;
        let id = manager.create(b, "delegated").await;
        let items = a.items().await;
        assert_eq!(item(&items, b.root(), &id)["mode"], "delegated");
        disconnect(link, a, b).await;
        b.run(&id, "Offline review").await;

        let replacement = manager.reset().await;

        let unbind = connect(a, b, Link::UnbindAndCompletion).await;
        unbind.await.unwrap();
        disconnected(a, b).await;
        let link = connect(a, b, Link::Normal).await;
        assert!(a.items().await.is_empty());
        assert!(replacement.wakes().await.is_empty());

        a.call(
            CHANGE,
            json!({
                "kind":"adopt", "rootId":b.root(), "sessionId":id, "mode":"direct"
            }),
        )
        .await;
        let items = a.items().await;
        let adopted = item(&items, b.root(), &id);
        assert_eq!(adopted["members"][0]["adopted"], true, "{adopted}");
        assert_eq!(adopted["members"][0]["preview"], "Offline result");
        assert!(manager.wakes().await.is_empty());
        assert!(replacement.wakes().await.is_empty());
        disconnect(link, a, b).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_upgraded_archiving_outbox_marks_remote_worker_read_on_reconnect() {
    let step = Arc::new(Mutex::new(None::<Step>));
    let mock = start_mock(step.clone()).await;
    let base_url = mock.base_url();
    let (mut a, b) = tokio::join!(Site::start(&base_url), Site::start(&base_url));
    let link = connect(&a, &b, Link::Normal).await;
    let (manager_id, worker) = {
        let manager = Manager::open(&a, step).await;
        let worker = manager.create(&b, "delegated").await;
        (manager.session, worker)
    };

    // Disconnect before running the worker so b keeps hasUnread == true and receives no MarkRead yet.
    disconnect(link, &a, &b).await;
    b.run(&worker, "run while manager offline").await;
    let run_id = b.call("sessionRead", json!({"sessionId": worker})).await["run"]["runId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        b.call("observe", json!({"sessionId": worker})).await["session"]["hasUnread"],
        true
    );

    // Simulate pre-v121 #8984 manager state: watch is Archiving(old_op_id) with pending WorkBinding::Archive in outbox.
    let b_root = b.root().to_owned();
    let a_root = a.root().to_owned();
    let worker_uri = b.uri(&worker);
    a.restart(|db_path| {
        let db = rusqlite::Connection::open(db_path).unwrap();
        let watch_row: (String, String) = db
            .query_row(
                "SELECT key, value_json FROM plugin_data
                 WHERE package_id = 'maka.baka' AND scope_id = 'profile'
                   AND (key = ?1 OR key GLOB '*_' || ?1)",
                [format!("watch/{worker_uri}")],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let mut watch_val: Value = serde_json::from_str(&watch_row.1).unwrap();
        let binding_id = watch_val["remote"]["bindingId"]
            .as_str()
            .unwrap()
            .to_owned();
        let old_op_id = uuid::Uuid::new_v4().to_string();
        watch_val["notified"] = json!(run_id);
        watch_val["report"] = json!({"archiving": old_op_id});
        db.execute(
            "UPDATE plugin_data SET value_json = ?1, revision = revision + 1
             WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = ?2",
            rusqlite::params![watch_val.to_string(), watch_row.0],
        )
        .unwrap();
        let owner: String = db
            .query_row("SELECT owner FROM agent_runs LIMIT 1", [], |r| r.get(0))
            .unwrap_or_else(|_| {
                let (dep, ns): (String, String) = db
                    .query_row(
                        "SELECT deployment, namespace FROM application_operations LIMIT 1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                json!({
                    "deployment": dep,
                    "namespace": serde_json::from_str::<Value>(&ns).unwrap()
                })
                .to_string()
            });
        let legacy_archive_req = json!({
            "requestDigest": "legacy",
            "operation": {
                "opId": old_op_id,
                "sourceRoot": a_root,
                "targetRoot": b_root,
                "hopCount": 0,
                "action": {
                    "kind": "work_binding",
                    "managerSessionId": manager_id,
                    "workerSessionId": worker,
                    "binding": {
                        "kind": "archive",
                        "bindingId": binding_id,
                        "run": run_id
                    }
                }
            }
        });
        db.execute(
            "INSERT INTO agent_cross_root_outbox(owner, op_id, target_root, request_json, next_attempt)
             VALUES (?1, ?2, ?3, ?4, 0)",
            rusqlite::params![owner, old_op_id, b_root, legacy_archive_req.to_string()],
        )
        .unwrap();
        assert_eq!(
            db.execute("DELETE FROM _sqlx_migrations WHERE version = 121", [])
                .unwrap(),
            1
        );
    })
    .await;

    // Reconnect: rewritten MarkRead outbox entry must deliver to b, clear hasUnread, and keep worker unarchived.
    let link = connect(&a, &b, Link::Normal).await;
    timeout(Duration::from_secs(15), async {
        loop {
            let obs = b.call("observe", json!({"sessionId": worker})).await;
            if obs["session"]["hasUnread"] == false {
                assert_eq!(obs["session"]["archived"], false, "{obs}");
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("rewritten MarkRead delivered on reconnect");
    let active_or_unread = b
        .call(
            "list",
            json!({"filter": "active_or_unread", "position": {"kind": "start"}}),
        )
        .await;
    assert!(
        active_or_unread["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != worker),
        "{active_or_unread}"
    );
    assert!(!b.archived(&worker).await);
    disconnect(link, &a, &b).await;
    a.stop().await;
    b.stop().await;
    mock.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_root_baka_work_survives_lost_receipts() {
    with_sites(scenario).await;
}

async fn scenario(a: &Site, b: &Site, manager: Manager<'_>) {
    let link = connect(a, b, Link::Normal).await;
    let local = manager.create(a, "delegated").await;
    let direct = manager.create(b, "direct").await;
    let raw = manager.invoke(
        "SessionSend",
        json!({
            "sessionId":direct, "rootId":b.root(), "message":"Check the draft", "delivery":"queue"
        }),
    ).await;
    let sent: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("SessionSend: {e}: {raw}"));
    assert_eq!(sent["kind"], "queued", "{sent}");
    assert!(sent["completion"].is_null(), "{sent}");
    wait_completed(&b.client, &direct, &sent["messageId"]).await;
    wait_member(a, b, &direct, reviewed).await;
    let delegated = manager.create(b, "delegated").await;
    let items = a.items().await;
    assert_eq!(items.len(), 3, "{items:?}");
    for (site, session, mode) in [
        (a, &local, "delegated"),
        (b, &direct, "direct"),
        (b, &delegated, "delegated"),
    ] {
        let entry = item(&items, site.root(), session);
        assert_eq!(entry["mode"], mode, "{entry}");
        assert_eq!(entry["members"].as_array().unwrap().len(), 1);
        assert_eq!(entry["members"][0]["title"], "Review");
        assert_eq!(entry["members"][0]["adopted"], false);
        assert!(!site.archived(session).await);
    }
    let remote_id = &item(&items, b.root(), &direct)["id"];
    assert_eq!(remote_id.as_str().unwrap(), b.uri(&direct));
    agent_call(
        &a.client,
        CHANGE,
        json!({"kind":"detach","rootId":b.root(),"sessionId":local}),
    )
    .await
    .unwrap_err();
    agent_call(
        &a.client,
        CHANGE,
        json!({"kind":"adopt","sessionId":direct}),
    )
    .await
    .unwrap_err();

    assert!(manager.wakes().await.is_empty());
    a.call(
        CHANGE,
        json!({"kind":"set_mode","id":remote_id,"mode":"delegated"}),
    )
    .await;
    assert_eq!(
        item(&a.items().await, b.root(), &direct)["mode"],
        "delegated"
    );

    let ordinary = b.ordinary().await;
    let adopted = ordinary.as_str();
    let adopt = json!({"kind":"adopt","rootId":b.root(),"sessionId":adopted,"mode":"delegated"});
    a.call(CHANGE, adopt).await;
    let items = a.items().await;
    let entry = item(&items, b.root(), adopted);
    assert_eq!(entry["members"][0]["adopted"], true);
    assert_eq!(entry["mode"], "delegated");

    disconnect(link, a, b).await;
    a.call(
        CHANGE,
        json!({"kind":"detach","rootId":b.root(),"sessionId":adopted}),
    )
    .await;
    assert_eq!(a.items().await.len(), 3);
    b.run(adopted, "Detached review").await;
    b.run(&direct, "Offline review").await;
    assert!(manager.wakes().await.is_empty());
    lose_completion_receipt(b, a).await;
    let run = b.call("sessionRead", json!({"sessionId":direct})).await["run"]["runId"].clone();
    assert!(!run.is_null());
    loop {
        let wakes = manager.wakes().await;
        if !wakes.is_empty() {
            assert_eq!(wakes.len(), 1, "{wakes:?}");
            assert_eq!(wakes[0]["kind"], "baka_worker");
            assert_eq!(wakes[0]["sessionId"], b.uri(&direct), "{wakes:?}");
            assert_eq!(wakes[0]["runId"], run, "{wakes:?}");
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }

    lose_completion_receipt(b, a).await;
    let link = connect(a, b, Link::Normal).await;
    loop {
        if item(&a.items().await, b.root(), &direct)["bucket"] == "done" {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(!b.archived(&direct).await);
    loop {
        let obs = b.call("observe", json!({"sessionId": direct})).await;
        if obs["session"]["hasUnread"] == false {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    let active_or_unread = b
        .call(
            "list",
            json!({"filter": "active_or_unread", "position": {"kind": "start"}}),
        )
        .await;
    assert!(
        active_or_unread["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != direct),
        "settled remote worker must exit active_or_unread on target root: {active_or_unread}"
    );
    assert_eq!(a.items().await.len(), 3);
    a.call(
        CHANGE,
        json!({"kind":"adopt","rootId":b.root(),"sessionId":adopted}),
    )
    .await;

    let group = manager
        .invoke(
            "GroupWork",
            json!({
                "title":"Release",
                "memberSessionIds":[local,b.uri(&direct),b.uri(&delegated),b.uri(adopted)]
            }),
        )
        .await;
    let grouped = a.items().await;
    assert_eq!(grouped.len(), 1, "{grouped:?}");
    let group_id = grouped[0]["id"].as_str().unwrap();
    assert!(group.contains(group_id), "{group}");
    assert_eq!(grouped[0]["mode"], "delegated");
    a.call(
        CHANGE,
        json!({"kind":"set_mode","id":group_id,"mode":"direct"}),
    )
    .await;
    assert_eq!(a.items().await[0]["mode"], "direct");
    assert_eq!(grouped[0]["members"].as_array().unwrap().len(), 4);
    for (site, session) in [
        (a, local.as_str()),
        (b, direct.as_str()),
        (b, delegated.as_str()),
        (b, adopted),
    ] {
        assert_eq!(item(&grouped, site.root(), session)["id"], group_id);
    }
    tokio::join!(
        a.run(&local, "Local group review"),
        b.run(&delegated, "Remote group review")
    );
    wait_member(a, b, &delegated, reviewed).await;
    let wakes = manager.wakes().await;
    assert_eq!(wakes.len(), 1, "{wakes:?}");

    let completed = a.items().await;
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0]["id"], group_id);
    assert_eq!(completed[0]["members"].as_array().unwrap().len(), 4);
    assert_eq!(completed[0]["bucket"], "done", "{completed:?}");
    assert!(!a.archived(&local).await);
    assert!(!b.archived(&direct).await);
    assert!(!b.archived(&delegated).await);
    assert!(!b.archived(adopted).await);
    assert_eq!(manager.wakes().await, wakes);
    disconnect(link, a, b).await;
}
