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
use maka_agent_api::contract::cross_root::{DELIVER, DeliveryRequest, ENDPOINT};
use maka_agent_facts::artifact::content_digest;
use maka_host_runtime::application::{
    RootCallError, RootRouter,
    host::{Channel, OpenChannel, websocket},
};
use std::ops::Range;

const EVIDENCE: &[u8] = b"Cross-Root evidence survives the source Host shutdown.\n";
const TOOL_MARKER: &str = "Remote tool result from B";
const ROOM_MARKER: &str = "Please review the cross-Root evidence.";

struct MidDialGate {
    root: String,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

struct Routes {
    peers: StdMutex<BTreeMap<String, HostClient>>,
    online_tx: tokio::sync::broadcast::Sender<String>,
    slow_root: StdMutex<Option<(String, Arc<tokio::sync::Notify>)>>,
    fail_after_gate: StdMutex<Option<MidDialGate>>,
    lost_ack: StdMutex<Option<(Value, Value)>>,
    accepted: tokio::sync::Notify,
    direct_send_ack: StdMutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    session_completion: tokio::sync::Notify,
}

impl Default for Routes {
    fn default() -> Self {
        let (online_tx, _) = tokio::sync::broadcast::channel(32);
        Self {
            peers: StdMutex::default(),
            online_tx,
            slow_root: StdMutex::default(),
            fail_after_gate: StdMutex::default(),
            lost_ack: StdMutex::default(),
            accepted: tokio::sync::Notify::new(),
            direct_send_ack: StdMutex::default(),
            session_completion: tokio::sync::Notify::new(),
        }
    }
}

impl Routes {
    async fn connect(&self, rig: &Rig) -> TestResult<String> {
        let host = rig.host.as_ref().unwrap();
        let root = host.root_id().to_owned();
        let address = rig.peer_address.unwrap();
        let pairing = host
            .prepare_access("cross-root-integration-peer".into())
            .await?;
        let tcp: OpenChannel = Arc::new(move || {
            Box::pin(async move {
                Ok(Box::new(tokio::net::TcpStream::connect(address).await?) as Channel)
            })
        });
        let client_id: Arc<str> = Uuid::new_v4().to_string().into();
        let bearer: Arc<str> = pairing.credential.into();
        HostClient::finalize_access(
            websocket::channel_opener(tcp.clone(), bearer.clone()),
            client_id.clone(),
            &root,
            None,
        )
        .await?;
        let client = HostClient::connect_websocket(tcp, bearer, client_id, None).await?;
        assert_eq!(client.source().state_domain, root);
        assert!(
            self.peers
                .lock()
                .unwrap()
                .insert(root.clone(), client)
                .is_none()
        );
        let _ = self.online_tx.send(root.clone());
        Ok(root)
    }

    async fn disconnect(&self, root: &str) -> TestResult<()> {
        let peer = self.peers.lock().unwrap().remove(root);
        if let Some(mut peer) = peer {
            peer.close().await?;
        }
        Ok(())
    }

    async fn transmit(
        &self,
        root: &str,
        endpoint: &str,
        method: &str,
        input: Value,
        attachments: Attachments,
    ) -> Result<Value, RootCallError> {
        let wire = self
            .peers
            .lock()
            .unwrap()
            .get(root)
            .ok_or_else(|| RootCallError::Unavailable(root.into()))?
            .call(endpoint, method.into(), input, attachments);
        let mut wire = wire.await.map_err(RootCallError::Unavailable)?;
        wire.start().await.map_err(RootCallError::Unavailable)?;
        let reply = wire.receive().await.map_err(RootCallError::Unavailable)?;
        let result = match reply {
            Reply::Prepared { .. } => {
                let Reply::Mutation { reply, cleanup } = wire
                    .confirm(json!({"test":"cross-root"}))
                    .await
                    .map_err(RootCallError::Unavailable)?
                else {
                    return Err(RootCallError::Rejected(
                        "peer did not return a mutation receipt".into(),
                    ));
                };
                cleanup.map_err(RootCallError::Unavailable)?;
                match reply.receipt {
                    Receipt::Recorded {
                        outcome:
                            OperationOutcome::Returned {
                                result: OperationResult::Success { value },
                            },
                        cleanup: OperationCleanup::Confirmed,
                    } => Ok(value),
                    receipt => Err(RootCallError::Rejected(format!("{receipt:?}"))),
                }
            }
            Reply::Finished { result, cleanup } => {
                cleanup.map_err(RootCallError::Unavailable)?;
                result.map_err(RootCallError::Rejected)
            }
            reply => Err(RootCallError::Rejected(format!(
                "unexpected peer reply {reply:?}"
            ))),
        };
        wire.close().await.map_err(RootCallError::Unavailable)?;
        result
    }
}

impl RootRouter for Routes {
    fn peers(&self) -> Vec<maka_host_runtime::application::PeerRootSummary> {
        self.peers
            .lock()
            .unwrap()
            .keys()
            .map(|root_id| maka_host_runtime::application::PeerRootSummary {
                root_id: root_id.clone(),
                name: format!("Peer {root_id}"),
                online: true,
            })
            .collect()
    }

    fn subscribe_online(&self) -> Option<tokio::sync::broadcast::Receiver<String>> {
        Some(self.online_tx.subscribe())
    }

    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
        attachments: Attachments,
        _mutation: Option<Uuid>,
    ) -> BoxFuture<'a, Result<Value, RootCallError>> {
        Box::pin(async move {
            let slow_gate = self
                .slow_root
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(slow, _)| slow == root)
                .map(|(_, notify)| notify.clone());
            if let Some(gate) = slow_gate {
                gate.notified().await;
            }
            let mid_dial_fail = {
                let mut guard = self.fail_after_gate.lock().unwrap();
                if guard.as_ref().is_some_and(|g| g.root == root) {
                    guard.take().map(|g| (g.started, g.release))
                } else {
                    None
                }
            };
            if let Some((started, release)) = mid_dial_fail {
                started.notify_one();
                release.notified().await;
                return Err(RootCallError::Unavailable(
                    "simulated pre-reconnect dial failure".into(),
                ));
            }
            let action = input.pointer("/operation/action");
            let kind = action.and_then(|action| action["kind"].as_str());
            let value = self
                .transmit(root, endpoint, method, input.clone(), attachments)
                .await?;
            if kind == Some("send") {
                let hold = self.direct_send_ack.lock().unwrap().take();
                if let Some(hold) = hold {
                    hold.await
                        .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
                }
            }
            if kind == Some("complete")
                && action.is_some_and(|action| action["destination"]["kind"] == "session")
            {
                self.session_completion.notify_one();
            }
            if kind == Some("wake") {
                let mut ack = self.lost_ack.lock().unwrap();
                if ack.is_none() {
                    *ack = Some((input, value));
                    self.accepted.notify_one();
                    return Err(RootCallError::Unavailable(
                        "first wake ACK lost after Host B committed".into(),
                    ));
                }
            }
            Ok(value)
        })
    }
}

struct Evidence;
impl maka_capabilities::call::ReadResource for Evidence {
    fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
        maka_plugin_core::contract::binary_resource_type()
    }
    fn bytes(&self) -> usize {
        EVIDENCE.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        EVIDENCE
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or("invalid evidence range".into())
    }
}

async fn read_round(
    client: &HostClient,
    provider: &mut Provider,
    session: &str,
    path: String,
    marker: &str,
) -> TestResult<()> {
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId":session, "message":"Read this evidence."}),
    )
    .await?;
    provider
        .next()
        .await?
        .1
        .send_plan(tool_response("Read", json!({"path":path})));
    let (result, reply) = provider.next().await?;
    assert!(result.to_string().contains(marker), "{result}");
    reply.reply_text("Evidence read.");
    quiescent_message(client, session, &sent["messageId"]).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hosts_relay_room_work_replay_and_read_published_evidence() -> TestResult<()> {
    let (mut a, mut b) = tokio::task::spawn_blocking(|| {
        Ok::<_, Box<dyn Error + Send + Sync>>((Rig::new()?, Rig::new()?))
    })
    .await??;
    let paths = [a.directory.path().to_owned(), b.directory.path().to_owned()];
    let mut model_a = Provider::start().await?;
    let mut model_b = Provider::start().await?;
    let routes = Arc::new(Routes::default());
    a.root_router = Some(routes.clone());
    b.root_router = Some(routes.clone());

    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let read = |config: &mut Value| {
            config["tools"] = json!([{
                "name":"Read", "description":"Read a file or Session resource",
                "target":{"kind":"import","name":"files"}, "method":"read", "result":"image",
                "confirmation":"preapproved",
            }, {
                "name":"SessionSend", "description":"Send a message to an Agent or Room",
                "target":{"kind":"export", "name":"agent"}, "method":"sessionSend", "result":"json",
                "confirmation":"preapproved",
            }]);
        };
        let boot_a = bootstrap_with(&paths[0], model_a.server.base_url(), read).await?;
        let boot_b = bootstrap_with(&paths[1], model_b.server.base_url(), read).await?;
        tokio::fs::write(paths[1].join("workspace/result.txt"), TOOL_MARKER).await?;
        attach(&mut a, &boot_a).await?;
        attach(&mut b, &boot_b).await?;
        let root_a = routes.connect(&a).await?;
        let root_b = routes.connect(&b).await?;
        let client_a = a.client.as_ref().unwrap();
        let client_b = b.client.as_ref().unwrap();
        let selection_a = model(client_a, &model_a.server.base_url(), false).await?;
        let mut selection_b = model(client_b, &model_b.server.base_url(), false).await?;
        selection_b["kind"] = json!("model");
        let caller = create(client_a, &paths[0], &selection_a, None).await?;
        let caller = caller["id"].as_str().unwrap().to_owned();
        let room = call(client_a, "agent", "create", json!({
            "kind":"room", "title":"Cross-root review", "labels":[],
            "workspace":{"kind":"directory","path":paths[0].join("workspace")}
        })).await?;
        let room = room["session"]["id"].as_str().unwrap().to_owned();
        let worker = call(client_a, "agent", "sessionCreate", json!({
            "title":"Remote worker", "targetRoot":root_b, "sourceRevision":"a1b2c3d4",
            "patchDigest":content_digest(b"test patch"),
            "workspace":{"kind":"directory","path":paths[1].join("workspace")},
            "backend":selection_b,
        })).await?;
        assert_eq!(worker["kind"], "created", "{worker}");
        assert_eq!(worker["session"]["dataSource"]["stateDomain"], root_b);
        let worker = worker["session"]["id"].as_str().unwrap().to_owned();
        let member = call(client_a, "agent", "roomManage", json!({
            "sessionId":room, "action":{"kind":"add_remote_member","rootId":root_b,"sessionId":worker}
        })).await?;
        let worker_uri = format!("maka://root/{root_b}/session/{worker}");
        assert_eq!(member["added"], json!([worker_uri]));

        let bytes: Arc<dyn maka_capabilities::call::ReadResource> = Arc::new(Evidence);
        let uploaded = call_with_attachments(client_a, "agent", "uploadAttachment", json!({
            "sessionId":room,"name":"evidence.txt","bytes":EVIDENCE.len(),"digest":content_digest(EVIDENCE),
        }), Attachments::from([("file".into(), bytes)])).await?;
        assert_eq!(uploaded["kind"], "uploaded", "{uploaded}");
        routes.disconnect(&root_b).await?;
        let posted = call(client_a, "agent", "send", json!({
            "sessionId":room,"message":format!("{ROOM_MARKER} [@Worker]({worker_uri})"),
            "attachments":[uploaded["attachment"]["id"]],
        })).await?;
        assert_eq!(posted["kind"], "posted", "{posted}");
        assert_eq!(posted["deliveries"][0]["kind"], "remote_pending");
        let room_history = async |client: &HostClient| {
            call(client, "agent", "history", json!({"sessionId":room,"position":{"kind":"tail"}})).await
        };
        let history = room_history(client_a).await?;
        let posts = history["page"]["items"].as_array().ok_or_else(|| format!("Room items: {history}"))?;
        let first = posts.iter().find(|item| item["id"] == posted["messageId"]).ok_or("Room post missing")?;
        let evidence = &first["publishedEvidence"][0];
        assert_eq!(evidence["digest"], content_digest(EVIDENCE));
        let evidence_uri = evidence["uri"].as_str().ok_or("published evidence has no URI")?.to_owned();

        let owner_a = a.captured.lock().unwrap().clone().unwrap();
        let batch = a.store.as_ref().unwrap().data_writer()?
            .query(maka_agent_state::cross_root::NextOutgoingPerRoot {
                owner: owner_a.run_owner(),
                now: i64::MAX,
                exclude_roots: Vec::new(),
                limit: 16,
            }).await?;
        let pending = batch.ready.into_iter().next()
            .ok_or("Room post has no persisted outbox request")?;
        assert_eq!(pending.op_id, posted["deliveries"][0]["opId"].as_str().unwrap());
        assert_eq!(pending.request.pointer("/operation/action/sourceMessageId"), Some(&posted["messageId"]));
        drop(owner_a);
        routes.disconnect(&root_a).await?;
        let stopped = a.finish().await;
        assert!(stopped.is_empty(), "{stopped:?}");
        a.client = None;
        a.host = None;
        a.store = None;
        a.captured.lock().unwrap().take();
        a.stop_serving = CancellationToken::new();

        let wake_prepared = b.completion_gate.arm(DELIVER);
        attach(&mut a, &boot_a).await?;
        assert_eq!(routes.connect(&a).await?, root_a);
        let client_a = a.client.as_ref().unwrap();
        assert_eq!(routes.connect(&b).await?, root_b);
        let release = wake_prepared.await?;
        let concurrent = call(client_b, "agent", "send", json!({
            "sessionId":worker, "message":"Advance the worker queue before the prepared wake commits.",
            "delivery":"queue",
        })).await?;
        assert_eq!(concurrent["kind"], "queued");
        let (_, concurrent_turn) = model_b.next().await?;
        release.send(()).map_err(|()| "prepared wake no longer held")?;
        routes.accepted.notified().await;
        concurrent_turn.reply_text("Independent task complete.");
        let (delivery, receipt) = routes.lost_ack.lock().unwrap().clone().unwrap();
        assert_eq!(delivery, pending.request);
        assert_eq!(receipt["kind"], "queued", "{receipt}");
        assert!(receipt["revision"].as_u64().unwrap() > concurrent["revision"].as_u64().unwrap());
        for _ in 0..2 {
            assert_eq!(
                routes.transmit(&root_b, ENDPOINT, DELIVER, delivery.clone(), Attachments::new()).await?,
                receipt
            );
        }
        let mut conflict: DeliveryRequest = serde_json::from_value(delivery)?;
        let maka_agent_api::contract::cross_root::Action::Wake { message, .. } = &mut conflict.operation.action else {
            return Err("lost ACK was not a Room wake".into());
        };
        message.push_str(" different request");
        conflict.request_digest = content_digest(&serde_json::to_vec(&conflict.operation)?);
        let rejected = routes.transmit(&root_b, ENDPOINT, DELIVER, serde_json::to_value(conflict)?, Attachments::new()).await.unwrap_err();
        assert!(rejected.to_string().contains("cross_root_operation_digest_conflict"), "{rejected}");

        let (prompt, reply) = model_b.next().await?;
        let prompt_str = prompt.to_string();
        assert!(prompt_str.contains(ROOM_MARKER), "{prompt}");
        assert!(prompt_str.contains("<room_context>"), "{prompt}");
        assert!(prompt_str.contains(&format!("maka://root/{root_a}/session/{room}")), "{prompt}");
        assert!(prompt_str.contains("evidence.txt"), "{prompt}");
        let _ = &evidence_uri;
        reply.send_plan(tool_response("Read", json!({"path":"result.txt"})));
        let (tool, reply) = model_b.next().await?;
        assert!(tool.to_string().contains(TOOL_MARKER), "{tool}");
        reply.reply_text("Review completed on B.");
        quiescent_message(client_b, &worker, &receipt["messageId"]).await?;
        let worker_transcript = call(client_b, "agent", "sessionRead", json!({"sessionId":worker})).await?;
        let items = worker_transcript["transcript"]["items"].as_array().unwrap();
        assert_eq!(items.iter().filter(|item| item["role"] == "user" &&
            item["text"].as_str().is_some_and(|text| text.contains(ROOM_MARKER))).count(), 1, "{worker_transcript}");
        let result_path = items.iter().find_map(|item| item["resultPath"].as_str()).ok_or("tool result URI missing")?;
        let path = result_path.replacen("maka://session/", &format!("maka://root/{root_b}/session/"), 1);
        read_round(client_a, &mut model_a, &caller, path, TOOL_MARKER).await?;

        loop {
            let history = room_history(client_a).await?;
            let items = history["page"]["items"].as_array().unwrap();
            let post = items.iter().find(|post| post["id"] == posted["messageId"]).unwrap();
            if post["deliveryStates"].as_array().is_some_and(|states| states.iter().any(|state|
                state["kind"] == "silent" && state["sessionId"] == worker_uri
            )) {
                assert!(
                    !items.iter().any(|p| p["content"]["text"].as_str().is_some_and(|t| t.contains("completed message"))),
                    "Room completion must settle into deliveryStates without posting robot receipt text: {items:?}"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let rejected_post = call(client_a, "agent", "send", json!({
            "sessionId":room, "message":"Address an unavailable remote worker",
            "mentions":[format!("maka://root/{root_b}/session/unknown-worker")],
        })).await?;
        let rejected_post_id = &rejected_post["messageId"];
        loop {
            let history = room_history(client_a).await?;
            let post = history["page"]["items"].as_array().unwrap().iter()
                .find(|post| post["id"] == *rejected_post_id).unwrap();
            if post["deliveryStates"].as_array().is_some_and(|states| states.iter().any(|state|
                state["kind"] == "rejected" && state["sessionId"] == format!("maka://root/{root_b}/session/unknown-worker")
            )) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let private = call(client_b, "agent", "create", json!({
            "kind":"room", "title":"private room", "labels":[], "incognito":true,
            "workspace":{"kind":"directory","path":paths[1].join("workspace")}
        })).await?;
        let private_id = private["session"]["id"].as_str().unwrap();
        for suffix in ["", "/attachments/missing-attachment", "/tool-results/missing-event"] {
            let denied = routes.transmit(&root_b, ENDPOINT, maka_agent_api::contract::cross_root::READ, json!({
                "path":format!("maka://root/{root_b}/session/{private_id}{suffix}"),
            }), Attachments::new()).await.unwrap_err();
            assert!(denied.to_string().contains("Private Sessions cannot be read across Roots"), "{denied}");
        }

        use maka_agent_api::contract::cross_root::{Action, CompletionDestination, CompletionStatus, Operation};
        let original_op_id = Uuid::new_v4();
        let operation = Operation {
            op_id: crate::owner::cross_root::related_id(original_op_id, &["complete", &root_a, &root_b]),
            source_root: root_b.clone(),
            target_root: root_a.clone(),
            hop_count: 0,
            action: Action::Complete {
                original_op_id, destination: CompletionDestination::Session { session_id: caller.clone() },
                worker_session_id: worker.clone(), message_id: receipt["messageId"].as_str().unwrap().to_owned(),
                status: CompletionStatus::Completed,
                error: None,
            },
        };
        let request_digest = content_digest(&serde_json::to_vec(&operation)?);
        let denied = routes.transmit(&root_a, ENDPOINT, DELIVER, serde_json::to_value(DeliveryRequest {
            operation, request_digest,
        })?, Attachments::new()).await.unwrap_err();
        assert!(denied.to_string().contains("cross_root_completion_without_original_delivery"), "{denied}");

        let (release_ack, hold_ack) = tokio::sync::oneshot::channel();
        *routes.direct_send_ack.lock().unwrap() = Some(hold_ack);
        call(client_a, "agent", "send", json!({
            "sessionId":caller, "message":"Ask the remote Agent for a result.",
        })).await?;
        model_a.next().await?.1.send_plan(tool_response("SessionSend", json!({
            "sessionId":worker_uri, "message":"Work that finishes before the send ACK",
            "delivery":"queue",
        })));
        let (prompt, reply) = model_b.next().await?;
        assert!(prompt.to_string().contains("Work that finishes before the send ACK"), "{prompt}");
        reply.reply_text("Done on the remote Host.");
        tokio::time::timeout(Duration::from_secs(20), routes.session_completion.notified())
            .await.map_err(|_| "Session completion did not commit before the direct send ACK")?;
        release_ack.send(()).map_err(|()| "direct send ACK no longer held")?;
        let (tool, reply) = model_a.next().await?;
        assert!(tool.to_string().contains("registered"), "{tool}");
        reply.reply_text("The remote request was queued.");
        let (completion, reply) = model_a.next().await?;
        assert!(completion.to_string().contains(&format!("Remote Agent {worker_uri} completed message")), "{completion}");
        reply.reply_text("The remote result arrived.");

        let local_worker = create(client_b, &paths[1], &selection_b, None).await?;
        let local_worker = local_worker["id"].as_str().unwrap();
        let input = serde_json::from_value(json!({
            "sessionId":worker, "message":"Forward a request at the cross-Root hop limit.",
            "onComplete":"none", "delivery":"queue",
        }))?;
        let operation = Operation {
            op_id: Uuid::new_v4(), source_root: root_a.clone(), target_root: root_b.clone(),
            hop_count: maka_agent_api::contract::cross_root::MAX_HOPS,
            action: Action::Send { input, caller: None, attachments: Vec::new() },
        };
        let request_digest = content_digest(&serde_json::to_vec(&operation)?);
        let sent = routes.transmit(&root_b, ENDPOINT, DELIVER, serde_json::to_value(DeliveryRequest {
            operation, request_digest,
        })?, Attachments::new()).await?;
        assert_eq!(sent["kind"], "queued");
        model_b.next().await?.1.send_plan(tool_response("SessionSend", json!({
            "sessionId":local_worker, "message":"Local relay carrying the cross-Root hop",
            "onComplete":"none", "delivery":"queue",
        })));
        let mut hop_rejected = false;
        for _ in 0..3 {
            let (prompt, reply) = model_b.next().await?;
            let messages = prompt["messages"].as_array().ok_or("model messages missing")?;
            let last = messages.last().ok_or("model message missing")?;
            if last["role"] == "user" {
                assert!(last.to_string().contains("Local relay carrying the cross-Root hop"), "{prompt}");
                reply.send_plan(tool_response("SessionSend", json!({
                    "sessionId":format!("maka://root/{root_a}/session/{room}"),
                    "message":"This message must never reach the Room.", "onComplete":"none",
                })));
            } else if last.to_string().contains("agent_room_hop_limit_reached") {
                hop_rejected = true;
                reply.reply_text("The remote hop limit is enforced.");
            } else {
                assert!(last.to_string().contains("queued"), "{prompt}");
                reply.reply_text("Forwarded to the local worker.");
            }
        }
        assert!(hop_rejected, "local SessionSend lost the inherited hop count");
        let history = room_history(client_a).await?;
        assert!(!history.to_string().contains("This message must never reach the Room."));

        routes.disconnect(&root_b).await?;
        let stopped = b.finish().await;
        assert!(stopped.is_empty(), "{stopped:?}");
        routes.disconnect(&root_a).await?;
        read_round(client_a, &mut model_a, &caller, evidence_uri, std::str::from_utf8(EVIDENCE)?.trim_end()).await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    })).catch_unwind().await;

    for rig in [&mut a, &mut b] {
        if rig.serving.is_none() {
            continue;
        }
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }
    model_a.server.shutdown().await;
    model_b.server.shutdown().await;
    match outcome {
        Ok(result) => result?,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_root_attachments_list_read_pagination_and_per_root_outbox() -> TestResult<()> {
    let (mut a, mut b) = tokio::task::spawn_blocking(|| {
        Ok::<_, Box<dyn Error + Send + Sync>>((Rig::new()?, Rig::new()?))
    })
    .await??;
    let paths = [a.directory.path().to_owned(), b.directory.path().to_owned()];
    let model_a = Provider::start().await?;
    let mut model_b = Provider::start().await?;
    let routes = Arc::new(Routes::default());
    a.root_router = Some(routes.clone());
    b.root_router = Some(routes.clone());

    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let tools_cfg = |config: &mut Value| {
            config["tools"] = json!([{
                "name":"Read", "description":"Read a file or Session resource",
                "target":{"kind":"import","name":"files"}, "method":"read", "result":"image",
                "confirmation":"preapproved",
            }, {
                "name":"SessionSend", "description":"Send a message to an Agent or Room",
                "target":{"kind":"export", "name":"agent"}, "method":"sessionSend", "result":"json",
                "confirmation":"preapproved",
            }]);
        };
        let boot_a = bootstrap_with(&paths[0], model_a.server.base_url(), tools_cfg).await?;
        let boot_b = bootstrap_with(&paths[1], model_b.server.base_url(), tools_cfg).await?;
        attach(&mut a, &boot_a).await?;
        attach(&mut b, &boot_b).await?;
        let root_a = routes.connect(&a).await?;
        let root_b = routes.connect(&b).await?;
        let client_a = a.client.as_ref().unwrap();
        let client_b = b.client.as_ref().unwrap();

        let mut selection_b = model(client_b, &model_b.server.base_url(), false).await?;
        selection_b["kind"] = json!("model");
        let room = call(
            client_a,
            "agent",
            "create",
            json!({
                "kind": "room",
                "title": "Cross-Root Upgrade Room",
                "labels": [],
                "workspace": { "kind": "directory", "path": paths[0].join("workspace") }
            }),
        )
        .await?;
        let room = room["session"]["id"].as_str().unwrap().to_owned();
        let worker_b = create(client_b, &paths[1], &selection_b, None).await?;
        let worker_b_id = worker_b["id"].as_str().unwrap().to_owned();
        let worker_b_uri = format!("maka://root/{root_b}/session/{worker_b_id}");

        // 1. AddRemoteMember persists memberTitle & rootName onto roomState.
        let added = call(
            client_a,
            "agent",
            "roomManage",
            json!({
                "sessionId": room,
                "action": {
                    "kind": "add_remote_member",
                    "rootId": root_b,
                    "sessionId": worker_b_id,
                    "memberTitle": "GPU Worker",
                    "rootName": "Linux Workstation"
                }
            }),
        )
        .await?;
        assert_eq!(added["added"], json!([worker_b_uri]));
        let state = call(
            client_a,
            "agent",
            "roomState",
            json!({ "sessionId": room }),
        )
        .await?;
        assert!(
            state["members"].as_array().unwrap().iter().any(|m| {
                m["rootId"] == root_b
                    && m["sessionId"] == worker_b_id
                    && m["title"] == "GPU Worker"
                    && m["rootName"] == "Linux Workstation"
            }),
            "remote member metadata missing: {state}"
        );

        // 2. cross_root::LIST discovery + incognito privacy filter + local peers list.
        let private_b = call(
            client_b,
            "agent",
            "create",
            json!({
                "kind": "agent",
                "title": "Secret Private Agent",
                "labels": [],
                "incognito": true,
                "workspace": { "kind": "directory", "path": paths[1].join("workspace") },
                "backend": selection_b
            }),
        )
        .await?;
        let private_b_id = private_b["session"]["id"].as_str().unwrap().to_owned();
        let local_list = call(client_a, "agent", "sessionList", json!({ "limit": 20 })).await?;
        assert!(
            local_list["peers"]
                .as_array()
                .is_some_and(|peers| peers.iter().any(|p| p["rootId"] == root_b && p["online"] == true)),
            "local sessionList must include online peers: {local_list}"
        );
        let remote_list = call(
            client_a,
            "agent",
            "sessionList",
            json!({ "rootId": root_b, "limit": 50 }),
        )
        .await?;
        let remote_sessions = remote_list["sessions"].as_array().unwrap();
        assert!(
            remote_sessions.iter().any(|s| s["id"] == worker_b_id),
            "remote sessionList missing public worker: {remote_list}"
        );
        assert!(
            !remote_sessions.iter().any(|s| s["id"] == private_b_id),
            "remote sessionList leaked incognito session: {remote_list}"
        );

        // 3. Per-root outbox concurrency: a HANGING slow Root C never stalls Root B's 1st OR 2nd wake.
        let offline_root_c = "c".repeat(64);
        let slow_release = Arc::new(tokio::sync::Notify::new());
        *routes.slow_root.lock().unwrap() = Some((offline_root_c.clone(), slow_release.clone()));
        let offline_uri = format!("maka://root/{offline_root_c}/session/offline_worker");
        let posted = call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": room,
                "message": format!("Coordinate [@Offline]({offline_uri}) and [@GPU]({worker_b_uri})"),
            }),
        )
        .await?;
        assert_eq!(posted["kind"], "posted", "{posted}");

        // Worker B receives its 1st wake while Root C's RPC is still actively hanging in-flight.
        let (prompt, reply) = tokio::time::timeout(Duration::from_secs(10), model_b.next())
            .await
            .map_err(|_| "slow Root C blocked Root B's first wake")??;
        assert!(prompt.to_string().contains("<room_context>"), "{prompt}");
        assert!(prompt.to_string().contains("Linux Workstation · GPU Worker"), "{prompt}");
        assert!(prompt.to_string().contains(posted["messageId"].as_str().unwrap()), "{prompt}");

        // 4. Bidirectional streaming attachment (Action::Send from Worker B -> Room A) + SHA-256 dedup.
        const REPORT: &[u8] = b"Remote GPU benchmark: 99.9% pass\n";
        struct ReportResource;
        impl maka_capabilities::call::ReadResource for ReportResource {
            fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
                maka_plugin_core::contract::binary_resource_type()
            }
            fn bytes(&self) -> usize {
                REPORT.len()
            }
            fn metadata(&self) -> Value {
                json!({ "name": "report.txt", "bytes": REPORT.len(), "digest": content_digest(REPORT) })
            }
            fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
                REPORT
                    .get(range)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| "invalid range".into())
            }
        }
        let uploaded_b = call_with_attachments(
            client_b,
            "agent",
            "uploadAttachment",
            json!({
                "sessionId": worker_b_id,
                "name": "report.txt",
                "bytes": REPORT.len(),
                "digest": content_digest(REPORT),
            }),
            Attachments::from([("file".into(), Arc::new(ReportResource) as Arc<dyn maka_capabilities::call::ReadResource>)]),
        )
        .await?;
        assert_eq!(uploaded_b["kind"], "uploaded", "{uploaded_b}");
        let att_b_id = uploaded_b["attachment"]["id"].as_str().unwrap().to_owned();

        // Worker B sends report.txt back to Room A twice (testing streaming + SHA-256 dedup).
        reply.send_plan(tool_response(
            "SessionSend",
            json!({
                "rootId": root_a,
                "sessionId": room,
                "message": "Benchmark report attached.",
                "attachments": [att_b_id],
                "onComplete": "none",
            }),
        ));
        let (tool1, reply1) = model_b.next().await?;
        assert!(tool1.to_string().contains("posted"), "first cross-root attachment send failed: {tool1}");
        reply1.send_plan(tool_response(
            "SessionSend",
            json!({
                "rootId": root_a,
                "sessionId": room,
                "message": "Benchmark report re-attached (dedup check).",
                "attachments": [att_b_id],
                "onComplete": "none",
            }),
        ));
        let (tool2, reply2) = model_b.next().await?;
        assert!(tool2.to_string().contains("posted"), "dedup cross-root attachment send failed: {tool2}");
        reply2.reply_text("Both reports posted.");

        // Verify Room A received both posts with matching deduped attachment ID & digest.
        let history_a = call(
            client_a,
            "agent",
            "history",
            json!({ "sessionId": room, "position": { "kind": "tail" } }),
        )
        .await?;
        let items_a = history_a["page"]["items"].as_array().unwrap();
        let p1 = items_a.iter().find(|p| p["content"]["text"] == "Benchmark report attached.").unwrap();
        let p2 = items_a.iter().find(|p| p["content"]["text"] == "Benchmark report re-attached (dedup check).").unwrap();
        assert_eq!(p1["publishedEvidence"][0]["digest"], content_digest(REPORT));
        assert_eq!(p2["publishedEvidence"][0]["digest"], content_digest(REPORT));
        assert_eq!(
            p1["content"]["attachments"][0]["storageRef"]["relativePath"],
            p2["content"]["attachments"][0]["storageRef"]["relativePath"],
            "repeated cross-root attachment should deduplicate to the same local artifact ID"
        );
        // Verify B6: Worker B's unrelated posts (replyTo: null) do NOT mark original wake as Replied.
        loop {
            let h = call(
                client_a,
                "agent",
                "history",
                json!({ "sessionId": room, "position": { "kind": "tail" } }),
            )
            .await?;
            let orig = h["page"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == posted["messageId"])
                .unwrap();
            let states = orig["deliveryStates"].as_array().unwrap();
            if states.iter().any(|s| s["sessionId"] == worker_b_uri && s["kind"] == "silent") {
                assert!(
                    states.iter().any(|s| s["sessionId"] == offline_uri && s["kind"] == "queued"),
                    "slow offline root should remain queued: {states:?}"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // Verify B5 (second wake to B while slow Root C is STILL hanging) + B6 (explicit replyTo marks Replied).
        let posted2 = call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": room,
                "message": format!("SECOND_WAKE_WHILE_C_HANGS [@GPU]({worker_b_uri})"),
            }),
        )
        .await?;
        let (prompt2, reply_b2) = tokio::time::timeout(Duration::from_secs(10), model_b.next())
            .await
            .map_err(|_| "slow Root C blocked Root B's second wake")??;
        assert!(prompt2.to_string().contains("SECOND_WAKE_WHILE_C_HANGS"), "{prompt2}");
        // Reply explicitly with replyTo so deliveryStates transitions to Replied.
        reply_b2.send_plan(tool_response(
            "SessionSend",
            json!({
                "rootId": root_a,
                "sessionId": room,
                "replyTo": posted2["messageId"],
                "message": "Explicit threaded reply.",
                "onComplete": "none",
            }),
        ));
        let (_, reply_b2_done) = model_b.next().await?;
        reply_b2_done.reply_text("Threaded reply sent.");
        let h_replied = call(
            client_a,
            "agent",
            "history",
            json!({ "sessionId": room, "position": { "kind": "tail" } }),
        )
        .await?;
        let post2_entry = h_replied["page"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == posted2["messageId"])
            .unwrap();
        assert!(
            post2_entry["deliveryStates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == worker_b_uri && s["kind"] == "replied"),
            "explicit replyTo must mark deliveryState as replied: {post2_entry}"
        );
        // Release slow Root C so it fails cleanly into backoff.
        routes.slow_root.lock().unwrap().take();
        slow_release.notify_waiters();

        // Verify B4: rejected Action::Send with attachment leaves ZERO orphan UserUpload in Room A.
        let orphan_bytes = b"orphan-check-payload";
        let orphan_digest = content_digest(orphan_bytes);
        let orphan_manifest = maka_agent_api::contract::cross_root::CrossRootAttachment {
            key: "att_0".into(),
            source_artifact_id: "src_orphan".into(),
            name: "orphan.txt".into(),
            mime_type: "text/plain".into(),
            bytes: orphan_bytes.len() as u64,
            digest: orphan_digest.clone(),
        };
        let mut orphan_bundle = Vec::new();
        orphan_bundle.extend_from_slice(&(5u32).to_le_bytes());
        orphan_bundle.extend_from_slice(b"att_0");
        orphan_bundle.extend_from_slice(&(orphan_bytes.len() as u64).to_le_bytes());
        orphan_bundle.extend_from_slice(orphan_bytes);
        let bad_send_op = maka_agent_api::contract::cross_root::Operation {
            op_id: Uuid::new_v4(),
            source_root: root_b.clone(),
            target_root: root_a.clone(),
            hop_count: 0,
            action: maka_agent_api::contract::cross_root::Action::Send {
                input: Box::new(serde_json::from_value(json!({
                    "sessionId": room,
                    "message": "Should fail on missing replyTo",
                    "replyTo": "missing-message-id",
                    "onComplete": "none",
                }))?),
                caller: None,
                attachments: vec![orphan_manifest],
            },
        };
        let bad_digest = content_digest(&serde_json::to_vec(&bad_send_op)?);
        let bad_res = routes
            .transmit(
                &root_a,
                ENDPOINT,
                DELIVER,
                serde_json::to_value(DeliveryRequest {
                    operation: bad_send_op,
                    request_digest: bad_digest,
                })?,
                Attachments::from([(
                    "attachments".into(),
                    maka_capabilities::call::immutable_bytes("attachments".into(), orphan_bundle),
                )]),
            )
            .await
            .unwrap_err();
        assert!(bad_res.to_string().contains("agent_room_reply_unavailable"), "{bad_res}");
        let owner_a = a.captured.lock().unwrap().clone().unwrap();
        let dedup_key = serde_json::to_vec(&(&orphan_digest, "orphan.txt"))?;
        let orphan_logical = format!("cross_root_{}", &content_digest(&dedup_key)[7..39]);
        let orphan_art_id = maka_agent_facts::artifact::upload_artifact_id(&room, &orphan_logical);
        let leaked = owner_a
            .durable
            .artifacts()
            .get(
                maka_agent_state::artifacts::SessionScope {
                    owner: owner_a.run_owner(),
                    session: room.clone(),
                },
                orphan_art_id,
            )
            .await?;
        assert!(leaked.is_none(), "rejected Action::Send must not commit orphan UserUpload");
        drop(owner_a);

        // Verify attachment-only (empty message) cross-Root Room Action::Send succeeds.
        let att_only_bytes = b"attachment-only room post bytes";
        let att_only_digest = content_digest(att_only_bytes);
        let mut att_only_bundle = Vec::new();
        let att_only_key = "att_0";
        att_only_bundle.extend_from_slice(&(att_only_key.len() as u32).to_le_bytes());
        att_only_bundle.extend_from_slice(att_only_key.as_bytes());
        att_only_bundle.extend_from_slice(&(att_only_bytes.len() as u64).to_le_bytes());
        att_only_bundle.extend_from_slice(att_only_bytes);
        let att_only_op = maka_agent_api::contract::cross_root::Operation {
            op_id: Uuid::new_v4(),
            source_root: root_b.clone(),
            target_root: root_a.clone(),
            hop_count: 0,
            action: maka_agent_api::contract::cross_root::Action::Send {
                input: Box::new(serde_json::from_value(json!({
                    "sessionId": room,
                    "message": "",
                    "onComplete": "none",
                }))?),
                caller: None,
                attachments: vec![maka_agent_api::contract::cross_root::CrossRootAttachment {
                    key: att_only_key.into(),
                    source_artifact_id: "att_only_src".into(),
                    name: "only.txt".into(),
                    mime_type: "text/plain".into(),
                    bytes: att_only_bytes.len() as u64,
                    digest: att_only_digest,
                }],
            },
        };
        let att_only_req_digest = content_digest(&serde_json::to_vec(&att_only_op)?);
        let att_only_receipt = routes
            .transmit(
                &root_a,
                ENDPOINT,
                DELIVER,
                serde_json::to_value(DeliveryRequest {
                    operation: att_only_op,
                    request_digest: att_only_req_digest,
                })?,
                Attachments::from([(
                    "attachments".into(),
                    maka_capabilities::call::immutable_bytes("attachments".into(), att_only_bundle),
                )]),
            )
            .await?;
        assert_eq!(att_only_receipt["kind"], "posted", "{att_only_receipt}");

        // Verify mid-dial online wakeup race: online event arrives while a pre-reconnect dial
        // is still in flight and later writes RetryAt; pending_online_wakes must retry immediately.
        let dial_started = Arc::new(tokio::sync::Notify::new());
        let dial_release = Arc::new(tokio::sync::Notify::new());
        *routes.fail_after_gate.lock().unwrap() = Some(MidDialGate {
            root: root_b.clone(),
            started: dial_started.clone(),
            release: dial_release.clone(),
        });
        call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": room,
                "message": format!("MID_DIAL_ONLINE_WAKE [@GPU]({worker_b_uri})"),
            }),
        )
        .await?;
        dial_started.notified().await;
        let _ = routes.online_tx.send(root_b.clone());
        dial_release.notify_one();
        let (mid_prompt, mid_reply) =
            tokio::time::timeout(Duration::from_millis(1200), model_b.next())
                .await
                .map_err(|_| "mid-dial online wakeup was lost and stalled in backoff")??;
        assert!(mid_prompt.to_string().contains("MID_DIAL_ONLINE_WAKE"), "{mid_prompt}");
        mid_reply.reply_text("Mid-dial wake delivered.");

        // Verify B1: incognito Room Wake omits historical <room_context> and reply quotes.
        let secret_room = call(
            client_a,
            "agent",
            "create",
            json!({
                "kind": "room",
                "title": "Incognito Secret Room",
                "labels": [],
                "incognito": true,
                "workspace": { "kind": "directory", "path": paths[0].join("workspace") }
            }),
        )
        .await?;
        let secret_room_id = secret_room["session"]["id"].as_str().unwrap().to_owned();
        let secret_msg = call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": secret_room_id,
                "message": "SECRET_INCOGNITO_HISTORY_LINE",
            }),
        )
        .await?;
        call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": secret_room_id,
                "replyTo": secret_msg["messageId"],
                "message": format!("EXPLICIT_CURRENT_MSG [@GPU]({worker_b_uri})"),
            }),
        )
        .await?;
        let (incog_prompt, incog_reply) = model_b.next().await?;
        let incog_last = incog_prompt["messages"]
            .as_array()
            .and_then(|m| m.last())
            .ok_or("incognito prompt missing last message")?
            .to_string();
        assert!(incog_last.contains("EXPLICIT_CURRENT_MSG"), "{incog_last}");
        assert!(
            !incog_last.contains("SECRET_INCOGNITO_HISTORY_LINE"),
            "incognito Room history leaked into outbound Wake: {incog_last}"
        );
        assert!(
            !incog_last.contains("<room_context>"),
            "incognito Room must not emit <room_context> envelope across Roots: {incog_last}"
        );
        incog_reply.reply_text("Incognito checked.");

        // Verify B2: partial Action::Wake transfer with identical-digest, distinct-name files
        // suppresses the ingested item's URI while preserving the skipped item's PublishedEvidence URI.
        let shared_bytes = b"identical payload under two filenames";
        let shared_digest = content_digest(shared_bytes);
        let mut partial_bundle = Vec::new();
        let partial_key = "att_0";
        partial_bundle.extend_from_slice(&(partial_key.len() as u32).to_le_bytes());
        partial_bundle.extend_from_slice(partial_key.as_bytes());
        partial_bundle.extend_from_slice(&(shared_bytes.len() as u64).to_le_bytes());
        partial_bundle.extend_from_slice(shared_bytes);
        let partial_wake = maka_agent_api::contract::cross_root::Operation {
            op_id: Uuid::new_v4(),
            source_root: root_a.clone(),
            target_root: root_b.clone(),
            hop_count: 0,
            action: maka_agent_api::contract::cross_root::Action::Wake {
                source_room_id: room.clone(),
                source_message_id: posted["messageId"].as_str().unwrap().to_owned(),
                target_session_id: worker_b_id.clone(),
                author: maka_agent_facts::room::RoomAuthor::Human,
                message: "PARTIAL_WAKE_FALLBACK".into(),
                evidence: vec![
                    maka_agent_facts::room::PublishedEvidence {
                        uri: format!("maka://root/{root_a}/session/{room}/attachments/same1"),
                        name: "same_1.txt".into(),
                        digest: shared_digest.clone(),
                        bytes: shared_bytes.len() as u64,
                    },
                    maka_agent_facts::room::PublishedEvidence {
                        uri: format!("maka://root/{root_a}/session/{room}/attachments/same2"),
                        name: "same_2.txt".into(),
                        digest: shared_digest.clone(),
                        bytes: shared_bytes.len() as u64,
                    },
                ],
                context_envelope: None,
                delivery: Some(maka_agent_api::contract::SendDelivery::Queue),
                attachments: vec![
                    maka_agent_api::contract::cross_root::CrossRootAttachment {
                        key: partial_key.into(),
                        source_artifact_id: "same1".into(),
                        name: "same_1.txt".into(),
                        mime_type: "text/plain".into(),
                        bytes: shared_bytes.len() as u64,
                        digest: shared_digest.clone(),
                    },
                    maka_agent_api::contract::cross_root::CrossRootAttachment {
                        key: "att_1".into(),
                        source_artifact_id: "same2".into(),
                        name: "same_2.txt".into(),
                        mime_type: "text/plain".into(),
                        bytes: 40u64 * 1024 * 1024,
                        digest: shared_digest,
                    },
                ],
            },
        };
        let partial_digest = content_digest(&serde_json::to_vec(&partial_wake)?);
        let partial_receipt = routes
            .transmit(
                &root_b,
                ENDPOINT,
                DELIVER,
                serde_json::to_value(DeliveryRequest {
                    operation: partial_wake,
                    request_digest: partial_digest,
                })?,
                Attachments::from([(
                    "attachments".into(),
                    maka_capabilities::call::immutable_bytes("attachments".into(), partial_bundle),
                )]),
            )
            .await?;
        assert_eq!(partial_receipt["kind"], "queued", "{partial_receipt}");
        let (partial_prompt, partial_reply) = model_b.next().await?;
        let partial_str = partial_prompt.to_string();
        assert!(partial_str.contains("PARTIAL_WAKE_FALLBACK"), "{partial_str}");
        assert!(
            !partial_str.contains("attachments/same1"),
            "ingested attachment URI should be suppressed: {partial_str}"
        );
        assert!(
            partial_str.contains("attachments/same2"),
            "skipped same-digest distinct-name attachment URI must be preserved: {partial_str}"
        );
        partial_reply.reply_text("Partial fallback verified.");

        // 5. cross_root::READ root-qualified URIs + ?before= pagination.
        let padding = "x".repeat(600);
        for i in 0..14 {
            call(
                client_a,
                "agent",
                "send",
                json!({
                    "sessionId": room,
                    "message": format!("ROOM_PAGE_ITEM_{i:02} {padding}"),
                }),
            )
            .await?;
        }
        let read_tail = routes
            .transmit(
                &root_a,
                ENDPOINT,
                maka_agent_api::contract::cross_root::READ,
                json!({ "path": format!("maka://root/{root_a}/session/{room}") }),
                Attachments::new(),
            )
            .await?;
        let tail_md = read_tail["value"]["content"].as_str().unwrap();
        assert!(
            tail_md.contains(&format!("maka://root/{root_a}/session/{room}")),
            "Room header must be root-qualified: {tail_md}"
        );
        assert!(
            !tail_md.contains("call SessionRead("),
            "cross-root Room read must not emit local-only SessionRead hint: {tail_md}"
        );
        let hint_prefix = "call Read({\"path\":\"";
        let start = tail_md.find(hint_prefix).ok_or("missing cross-root pagination Read hint")? + hint_prefix.len();
        let end = start + tail_md[start..].find("\"}").unwrap();
        let before_uri = &tail_md[start..end];
        assert!(before_uri.contains("?through=") && before_uri.contains("&before="), "{before_uri}");
        let read_older = routes
            .transmit(
                &root_a,
                ENDPOINT,
                maka_agent_api::contract::cross_root::READ,
                json!({ "path": before_uri }),
                Attachments::new(),
            )
            .await?;
        let older_md = read_older["value"]["content"].as_str().unwrap();
        assert!(
            older_md.contains("ROOM_PAGE_ITEM_00") || older_md.contains("Benchmark report attached."),
            "following cross-root ?before= hint must return earlier Room posts: {older_md}"
        );

        // 6. Online wakeup (WakeRootOutbox): disconnect B, queue a wake (triggers backoff), reconnect B -> immediate delivery.
        routes.disconnect(&root_b).await?;
        call(
            client_a,
            "agent",
            "send",
            json!({
                "sessionId": room,
                "message": format!("WAKE_AFTER_RECONNECT [@GPU]({worker_b_uri})"),
            }),
        )
        .await?;
        // Wait briefly so outbox attempts delivery and backs off (>= 2s).
        tokio::time::sleep(Duration::from_millis(250)).await;
        let start_reconnect = tokio::time::Instant::now();
        assert_eq!(routes.connect(&b).await?, root_b);
        let (woke_prompt, woke_reply) = tokio::time::timeout(Duration::from_secs(5), model_b.next())
            .await
            .map_err(|_| "online wakeup did not deliver backed-off wake promptly")??;
        assert!(woke_prompt.to_string().contains("WAKE_AFTER_RECONNECT"), "{woke_prompt}");
        assert!(
            start_reconnect.elapsed() < Duration::from_secs(2),
            "WakeRootOutbox should wake backed-off entry immediately instead of waiting for backoff timer"
        );
        woke_reply.reply_text("Back online!");

        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;

    for rig in [&mut a, &mut b] {
        if rig.serving.is_none() {
            continue;
        }
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }
    model_a.server.shutdown().await;
    model_b.server.shutdown().await;
    match outcome {
        Ok(result) => result?,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
