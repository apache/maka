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

#[derive(Default)]
struct Routes {
    peers: StdMutex<BTreeMap<String, HostClient>>,
    lost_ack: StdMutex<Option<(Value, Value)>>,
    accepted: tokio::sync::Notify,
    direct_send_ack: StdMutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    session_completion: tokio::sync::Notify,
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
    ) -> Result<Value, RootCallError> {
        let wire = self
            .peers
            .lock()
            .unwrap()
            .get(root)
            .ok_or_else(|| RootCallError::Unavailable(root.into()))?
            .call(endpoint, method.into(), input, Attachments::new());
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
    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
        _mutation: Option<Uuid>,
    ) -> BoxFuture<'a, Result<Value, RootCallError>> {
        Box::pin(async move {
            let action = input.pointer("/operation/action");
            let kind = action.and_then(|action| action["kind"].as_str());
            let value = self.transmit(root, endpoint, method, input.clone()).await?;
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
        let pending = a.store.as_ref().unwrap().data_writer()?
            .query(maka_agent_state::cross_root::NextOutgoing(owner_a.run_owner())).await?
            .ok_or("Room post has no persisted outbox request")?;
        assert_eq!(pending.0, posted["deliveries"][0]["opId"].as_str().unwrap());
        assert_eq!(pending.2.pointer("/operation/action/sourceMessageId"), Some(&posted["messageId"]));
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
        assert_eq!(delivery, pending.2);
        assert_eq!(receipt["kind"], "queued", "{receipt}");
        assert!(receipt["revision"].as_u64().unwrap() > concurrent["revision"].as_u64().unwrap());
        for _ in 0..2 {
            assert_eq!(routes.transmit(&root_b, ENDPOINT, DELIVER, delivery.clone()).await?, receipt);
        }
        let mut conflict: DeliveryRequest = serde_json::from_value(delivery)?;
        let maka_agent_api::contract::cross_root::Action::Wake { message, .. } = &mut conflict.operation.action else {
            return Err("lost ACK was not a Room wake".into());
        };
        message.push_str(" different request");
        conflict.request_digest = content_digest(&serde_json::to_vec(&conflict.operation)?);
        let rejected = routes.transmit(&root_b, ENDPOINT, DELIVER, serde_json::to_value(conflict)?).await.unwrap_err();
        assert!(rejected.to_string().contains("cross_root_operation_digest_conflict"), "{rejected}");

        let (prompt, reply) = model_b.next().await?;
        assert!(prompt.to_string().contains(ROOM_MARKER), "{prompt}");
        assert!(prompt.to_string().contains(&evidence_uri), "{prompt}");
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
            if history["page"]["items"].as_array().unwrap().iter().any(|post| {
                post["replyTo"] == posted["messageId"]
                    && post["author"]["rootId"] == root_b
                    && post["content"]["text"].as_str().is_some_and(|text| text.contains("completed message"))
            }) {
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
            })).await.unwrap_err();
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
            },
        };
        let request_digest = content_digest(&serde_json::to_vec(&operation)?);
        let denied = routes.transmit(&root_a, ENDPOINT, DELIVER, serde_json::to_value(DeliveryRequest {
            operation, request_digest,
        })?).await.unwrap_err();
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
            action: Action::Send { input, caller: None },
        };
        let request_digest = content_digest(&serde_json::to_vec(&operation)?);
        let sent = routes.transmit(&root_b, ENDPOINT, DELIVER, serde_json::to_value(DeliveryRequest {
            operation, request_digest,
        })?).await?;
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
