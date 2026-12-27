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
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::Role},
};
use tokio_util::sync::CancellationToken;

fn http_response(body: String, content_type: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .header("content-type", content_type)
        .header("connection", "close")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}

// A protocol regression: the model and Chrome peers are controlled fixtures.
// The child Host still uses the real Root, authority, Bridge, REPL and CDP driver.
struct Peer {
    code_mode: bool,
    full_access: bool,
    origin: String,
    marker: String,
    pixels: String,
    url: String,
    created: bool,
    methods: Vec<String>,
    preview_screenshots: usize,
    window_bounds: Value,
    canonical_sent: Option<tokio::sync::oneshot::Sender<()>>,
    canonical_ready: Option<tokio::sync::oneshot::Receiver<()>>,
    presentation_done: Option<tokio::sync::oneshot::Sender<()>>,
    resume_model: Option<tokio::sync::oneshot::Receiver<()>>,
    release_result_seen: bool,
    model_requests: usize,
    model_result: Option<Value>,
}
impl Peer {
    fn tab(&self) -> Value {
        json!({"id":"owned","type":"page","title":self.marker,"url":self.url,
            "webSocketDebuggerUrl":format!("{}/devtools/page/owned",self.origin.replacen("http", "ws", 1))})
    }
    fn generation(&self) -> String {
        format!(
            "{}/devtools/browser/fixture",
            self.origin.replacen("http", "ws", 1)
        )
    }
    fn frame(&self) -> Value {
        json!({"frameTree":{"frame":{"id":"main","loaderId":self.url,"url":self.url,
            "securityOrigin":if self.url=="about:blank" {"null"} else {&self.origin}}}})
    }
    fn cdp(&mut self, request: &Value) -> Result<(Value, Option<Value>)> {
        let method = request["method"].as_str().ok_or("CDP method missing")?;
        let p = &request["params"];
        // Preserve original-tool counts while observing live viewport reads separately.
        if method == "Page.captureScreenshot" && p["quality"] == 75 {
            self.preview_screenshots += 1;
        } else {
            self.methods.push(method.into());
        }
        let mut event = None;
        let result = match method {
            "Target.createTarget" => {
                assert_eq!(p, &json!({"url":"about:blank","background":true}));
                assert!(!self.created, "target creation replayed");
                self.created = true;
                json!({"targetId":"owned"})
            }
            "Page.getFrameTree" => self.frame(),
            "DOM.enable"
            | "Runtime.enable"
            | "Page.enable"
            | "Target.setAutoAttach"
            | "Runtime.releaseObjectGroup" => json!({}),
            "Page.createIsolatedWorld" => {
                assert_eq!(p["frameId"], "main");
                if p["worldName"] == "maka-browser" {
                    assert_eq!(p, &json!({"frameId":"main","worldName":"maka-browser"}));
                    return Ok((json!({"executionContextId":18}), None));
                }
                assert!(
                    p["worldName"]
                        .as_str()
                        .unwrap()
                        .starts_with("maka-browser-origin-metadata-")
                );
                assert_eq!(p["grantUniveralAccess"], false);
                event = Some(
                    json!({"method":"Runtime.executionContextCreated","params":{"context":{
                    "id":17,"uniqueId":format!("realm:{}",self.url),"name":p["worldName"],
                    "auxData":{"frameId":"main","isDefault":false}}}}),
                );
                json!({"executionContextId":17})
            }
            "Runtime.evaluate" => {
                let expression = p["expression"].as_str().ok_or("expression missing")?;
                match expression {
                    expr if expr.contains("globalThis.makaSwitches") => {
                        assert_eq!(p["contextId"], 18);
                        json!({"result":{"type":"object","value":{"width":2,"height":2,"x":0,"y":0,"scale":1,"dpr":1,"switches":0,"hidden":false}}})
                    }
                    "document.readyState" => json!({"result":{"type":"string","value":"complete"}}),
                    "window.devicePixelRatio" => json!({"result":{"type":"number","value":1}}),
                    expr if expr.contains("document.title") => {
                        json!({"result":{"type":"string","value":self.marker}})
                    }
                    expression
                        if expression.contains(
                            "Object.getOwnPropertyDescriptor(Window.prototype, 'origin')",
                        ) =>
                    {
                        assert_eq!(p["uniqueContextId"], format!("realm:{}", self.url));
                        json!({"result":{"type":"string","value":if self.url=="about:blank" {"null"} else {&self.origin}}})
                    }
                    other => return Err(format!("unexpected CDP expression: {other}")),
                }
            }
            "Page.navigate" => {
                assert_eq!(p["url"], format!("{}/fixture", self.origin));
                assert_eq!(self.url, "about:blank", "navigation replayed");
                self.url = p["url"].as_str().unwrap().into();
                json!({"frameId":"main","loaderId":self.url})
            }
            "Runtime.callFunctionOn"
                if p["executionContextId"] == 18 && p["returnByValue"] == true =>
            {
                let function = p["functionDeclaration"].as_str().unwrap();
                if function.contains("makaPointCurrent") {
                    json!({"result":{"type":"boolean","value":true}})
                } else {
                    assert_eq!(p["arguments"][0]["value"], json!([1.0, 1.0]));
                    json!({"result":{"type":"object","value":{"role":"button","name":"Send","secure":false}}})
                }
            }
            "Runtime.callFunctionOn" if p["executionContextId"] == 18 => {
                json!({"result":{"type":"object","objectId":"snapshot"}})
            }
            "Runtime.callFunctionOn" if p["objectId"] == "snapshot" => {
                if p["returnByValue"] == true {
                    json!({"result":{"type":"object","value":{"viewport":[0,0,2,2],"clip":[0,0,2,2],"items":[{"order":0,"point":[1,1],"role":"button","name":self.marker}],"frames":[]}}})
                } else {
                    json!({"result":{"type":"object","objectId":p["arguments"][0]["value"]}})
                }
            }
            "Runtime.getProperties" if p["objectId"] == "items" => {
                json!({"result":[{"name":"0","value":{"objectId":"button"}}]})
            }
            "Runtime.getProperties" if p["objectId"] == "frames" => json!({"result":[]}),
            "DOM.describeNode" if p["objectId"] == "button" => json!({"node":{"backendNodeId":2}}),
            "Page.getLayoutMetrics" => json!({"cssContentSize":{"x":0,"y":0,"width":2,"height":2},
                "cssVisualViewport":{"pageX":0,"pageY":0,"clientWidth":2,"clientHeight":2,"scale":1}}),
            "Page.captureScreenshot" => {
                assert_eq!(p["format"], "jpeg");
                if p["quality"] == 75 {
                    assert_eq!(
                        p,
                        &json!({"format":"jpeg","quality":75,"captureBeyondViewport":false}),
                    );
                } else {
                    assert_eq!(p["quality"], 80);
                    assert_eq!(p["clip"]["width"], 2.0);
                    assert_eq!(p["clip"]["height"], 2.0);
                }
                json!({"data":self.pixels})
            }
            "Browser.getWindowForTarget" | "Browser.getWindowBounds" => {
                assert!(self.created, "window queried after owned tab closed");
                if method == "Browser.getWindowForTarget" {
                    assert_eq!(p, &json!({}));
                    json!({"windowId":7,"bounds":self.window_bounds})
                } else {
                    assert_eq!(p, &json!({"windowId":7}));
                    json!({"bounds":self.window_bounds})
                }
            }
            "Browser.setWindowBounds" => {
                assert!(self.created);
                assert_eq!(p["windowId"], 7);
                if self.window_bounds["windowState"] != "normal" {
                    assert_eq!(p["bounds"], json!({"windowState":"normal"}));
                    self.window_bounds["windowState"] = json!("normal");
                    return Ok((json!({}), None));
                }
                assert_eq!(
                    p["bounds"],
                    json!({"left":200,"top":100,"width":800,"height":600})
                );
                self.window_bounds = p["bounds"].clone();
                self.window_bounds["windowState"] = json!("normal");
                json!({})
            }
            "Page.bringToFront" => {
                assert!(self.created);
                assert_eq!(p, &json!({}));
                assert_eq!(
                    self.window_bounds,
                    json!({"left":200,"top":100,"width":800,"height":600,"windowState":"normal"})
                );
                json!({})
            }
            "Target.closeTarget" => {
                assert_eq!(p["targetId"], "owned");
                assert!(self.created);
                self.created = false;
                json!({"success":true})
            }
            "Page.close" => {
                assert!(self.created);
                self.created = false;
                json!({})
            }
            other => return Err(format!("unexpected CDP method: {other}")),
        };
        Ok((result, event))
    }
}

async fn connection(
    stream: TcpStream,
    state: Arc<Mutex<Peer>>,
    stop: CancellationToken,
) -> Result<()> {
    let upgrade = Arc::new(Mutex::new(None));
    let accepted = upgrade.clone();
    let service = service_fn(|mut request: Request<Incoming>| {
        let (state, upgrade) = (state.clone(), accepted.clone());
        async move {
            let path = request.uri().path().to_owned();
            if path == "/v1/decisions" {
                assert_eq!(request.method(), hyper::Method::POST);
            } else {
                assert_eq!(request.method(), hyper::Method::GET);
            }
            if path.starts_with("/devtools/") {
                assert!(matches!(
                    path.as_str(),
                    "/devtools/page/owned" | "/devtools/browser/fixture"
                ));
                let key = request
                    .headers()
                    .get("sec-websocket-key")
                    .ok_or("WebSocket key missing")?;
                let key =
                    tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
                *upgrade.lock().unwrap() = Some(hyper::upgrade::on(&mut request));
                return Response::builder()
                    .status(hyper::StatusCode::SWITCHING_PROTOCOLS)
                    .header("upgrade", "websocket")
                    .header("connection", "Upgrade")
                    .header("sec-websocket-accept", key)
                    .body(Full::new(Bytes::new()))
                    .map_err(|e| e.to_string());
            }
            let (body, mime) = {
                let peer = state.lock().unwrap();
                match path.as_str() {
                    "/json/version" => (
                        json!({"webSocketDebuggerUrl":peer.generation()}).to_string(),
                        "application/json",
                    ),
                    "/json/list" => (
                        if peer.created {
                            json!([peer.tab()])
                        } else {
                            json!([])
                        }
                        .to_string(),
                        "application/json",
                    ),
                    "/fixture" => (format!("<button>{}</button>", peer.marker), "text/html"),
                    "/v1/decisions" => (
                        json!({
                            "model": "test-risk",
                            "answers": [{"type": "predicate", "name": "confirm", "probability": 0.95}],
                            "usage": {"input_tokens": 10, "output_tokens": 1}
                        })
                        .to_string(),
                        "application/json",
                    ),
                    other => return Err(format!("unexpected CDP HTTP path {other}")),
                }
            };
            Ok::<_, String>(http_response(body, mime))
        }
    });
    tokio::select! {
        _ = stop.cancelled() => return Ok(()),
        result = hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service).with_upgrades() => {
                result.map_err(|e| format!("{e:?}"))?;
            }
    }
    let upgraded = upgrade.lock().unwrap().take();
    if let Some(upgraded) = upgraded {
        let stream = upgraded.await.map_err(|e| e.to_string())?;
        let mut ws =
            WebSocketStream::from_raw_socket(TokioIo::new(stream), Role::Server, None).await;
        loop {
            let message = tokio::select! {_ = stop.cancelled()=>break,message=ws.next()=>message};
            let Some(message) = message else { break };
            let message = match message {
                Ok(message) => message,
                // CdpConnection::drop aborts its reader without a close frame.
                Err(tokio_tungstenite::tungstenite::Error::Protocol(
                    tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
                )) => break,
                Err(tokio_tungstenite::tungstenite::Error::Io(error))
                    if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(error) => return Err(error.to_string()),
            };
            if message.is_close() {
                break;
            }
            if let Message::Ping(bytes) = message {
                ws.send(Message::Pong(bytes))
                    .await
                    .map_err(|e| e.to_string())?;
                continue;
            }
            let request: Value =
                serde_json::from_str(message.to_text().map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let result = state.lock().unwrap().cdp(&request);
            match result {
                Ok((result, event)) => {
                    if let Some(event) = event {
                        ws.send(Message::Text(event.to_string().into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    ws.send(Message::Text(
                        json!({"id":request["id"],"result":result})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                }
                Err(error) => {
                    ws.send(Message::Text(
                        json!({"id":request["id"],"error":{"code":-32601,"message":error}})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

fn nested_browser(peer: &Peer, input: &Value) -> TurnPlan {
    let tools = input["tools"].as_array().unwrap();
    let exec = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "exec")
        .unwrap();
    let inventory = exec["function"]["description"].as_str().unwrap();
    for name in ["Browser", "Desktop"] {
        assert!(!tools.iter().any(|tool| tool["function"]["name"] == name));
        assert!(inventory.contains(name));
    }
    if peer.model_requests == 1 {
        let open = json!({"steps":[{"op":"open","url":format!("{}/fixture",peer.origin)},{"op":"eval_js","script":"document.title"}],"observe":"both"});
        TurnPlan::new()
            .with_response_id("browser-stack")
            .push_tool_call(
                "nested_browser",
                "exec",
                json!({
                    "code": format!("text(await tools.Browser({open}))"),
                    "yield_time_ms": 10000
                }),
            )
            .with_usage(Usage::new(100, 10))
            .finish(FinishReason::ToolCalls)
    } else {
        assert_eq!(peer.model_requests, 2);
        let messages = input["messages"].as_array().unwrap();
        let result = messages
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == "nested_browser")
            .unwrap();
        let report = frame_result(&result["content"]);
        assert_eq!(report["error"], Value::Null, "{report}");
        assert_eq!(report["executed"], 2, "{report}");
        assert_eq!(report["stop"], Value::Null, "{report}");
        assert_eq!(report["results"][1], peer.marker, "{report}");
        assert_eq!(report["elements"][0]["name"], peer.marker, "{report}");
        assert_eq!(report["elements"][0]["role"], "button");
        assert_eq!(report["frame"]["image"]["mimeType"], "image/jpeg");
        let images = model_images(messages);
        assert_eq!(
            images.len(),
            1,
            "Cell must emit exactly one frame: {messages:?}"
        );
        check_image(images[0]);
        plan_text("nested Browser regression complete")
    }
}

async fn start_browser_mock_ai(state: Arc<Mutex<Peer>>, stop: CancellationToken) -> MockAiServer {
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_async(move |req: NormalizedRequest, _ctx: TurnContext| {
            let state = state.clone();
            let stop = stop.clone();
            async move {
                assert_eq!(req.protocol, Protocol::OpenaiChatCompletions);
                let input = &req.raw_body;
                let mut wait_for_presentation = None;
                let plan = {
                    let mut peer = state.lock().unwrap();
                    peer.model_requests += 1;
                    if peer.code_mode {
                        nested_browser(&peer, input)
                    } else if peer.model_requests == 1 {
                        TurnPlan::new()
                            .with_response_id("browser-stack")
                            .push_tool_call(
                                "discover_computer",
                                "tool_search",
                                json!({"query":"Desktop Browser","limit":2}),
                            )
                            .with_usage(Usage::new(100, 10))
                            .finish(FinishReason::ToolCalls)
                    } else if peer.model_requests == 2 {
                        let names: Vec<_> = input["tools"]
                            .as_array()
                            .expect("model tools missing")
                            .iter()
                            .filter_map(|tool| tool["function"]["name"].as_str())
                            .collect();
                        assert!(
                            !names.contains(&"exec") && names.contains(&"Browser") && names.contains(&"Desktop"),
                            "expected direct Browser and Desktop without exec: {names:?}"
                        );
                        TurnPlan::new()
                            .with_response_id("browser-stack")
                            .push_tool_call(
                                peer.marker.clone(),
                                "Browser",
                                json!({"steps":[{"op":"open","url":format!("{}/fixture",peer.origin)}],"observe":"both"}),
                            )
                            .with_usage(Usage::new(100, 10))
                            .finish(FinishReason::ToolCalls)
                    } else {
                        let messages = input["messages"].as_array().unwrap();
                        let result = messages.iter().rev().find(|m| m["role"]=="tool").unwrap();
                        let content=&result["content"];
                        let images = model_images(messages);
                        match peer.model_requests {
                            3 => {
                                assert_eq!(result["tool_call_id"],peer.marker);
                                let report=frame_result(content);
                                check_report(&report,&peer.marker);
                                assert_eq!(images.len(),1,"direct frame: {messages:?}");
                                check_image(images[0]);
                                let click=json!({"observation":report["observation"],"steps":[{"op":"click","target":[1,1]}],"observe":"none"});
                                peer.model_result=Some(report);
                                TurnPlan::new().with_response_id("browser-stack")
                                    .push_tool_call("confirm_click","Browser",click)
                                    .with_usage(Usage::new(100,10)).finish(FinishReason::ToolCalls)
                            }
                            4 => {
                                assert_eq!(result["tool_call_id"],"confirm_click");
                                let declined=tool_objects(content).unwrap().remove(0);
                                assert_eq!(declined["executed"],0,"{declined}");
                                assert_eq!(declined["stop"]["reason"],"confirmation_cancelled","{declined}");
                                assert!(declined["frame"].is_null());
                                assert_eq!(images.len(),1);
                                TurnPlan::new().with_response_id("browser-stack").push_tool_call(
                                    "second_frame","Browser",json!({"observe":"screenshot"})
                                ).with_usage(Usage::new(100,10)).finish(FinishReason::ToolCalls)
                            }
                            5 => {
                                assert_eq!(result["tool_call_id"],"second_frame");
                                let second=frame_result(content);
                                assert_eq!(second["frame"]["image"]["mimeType"],"image/jpeg");
                                assert_ne!(second["frame"]["image"]["ref"],peer.model_result.as_ref().unwrap()["frame"]["image"]["ref"]);
                                assert_eq!(images.len(),2,"expected a second direct frame: {messages:?}");
                                check_image(images[1]);
                                wait_for_presentation=Some(peer.resume_model.take().unwrap());
                                peer.canonical_sent.take().unwrap().send(()).unwrap();
                                if peer.full_access {
                                    TurnPlan::new().with_response_id("browser-stack").push_text("owned Browser regression complete")
                                        .with_usage(Usage::new(100,10)).finish(FinishReason::Stop)
                                } else {
                                    TurnPlan::new().with_response_id("browser-stack").push_tool_call(
                                        "release_owned","Browser",json!({"steps":[{"op":"tabs","action":"release"}],"observe":"none"})
                                    ).with_usage(Usage::new(100,10)).finish(FinishReason::ToolCalls)
                                }
                            }
                            6 => {
                                assert_eq!(result["tool_call_id"],"release_owned");
                                let release=tool_objects(content).unwrap().remove(0);
                                assert_eq!(release["stop"]["reason"],"tab_released","{release}");
                                assert_eq!(release["executed"],1);
                                assert!(release["frame"].is_null());
                                assert_eq!(images.len(),2);
                                assert!(peer.created,"release must leave the tab open");
                                peer.release_result_seen=true;
                                TurnPlan::new().with_response_id("browser-stack").push_text("owned Browser regression complete")
                                    .with_usage(Usage::new(100,10)).finish(FinishReason::Stop)
                            }
                            _ => panic!("unexpected model replay"),
                        }
                    }
                };
                if let Some(resume) = wait_for_presentation {
                    // The Peer mutex is released: CDP must remain serviceable during this hold.
                    tokio::select! {
                        biased;
                        () = stop.cancelled() => return None,
                        result = tokio::time::timeout(Duration::from_secs(30), resume) => {
                            result
                                .expect("presentation release deadline")
                                .expect("presentation observer closed");
                        }
                    }
                }
                Some(plan)
            }
        })
        .start()
        .await
        .unwrap()
}

async fn serve_peer(
    listener: TcpListener,
    state: Arc<Mutex<Peer>>,
    stop: CancellationToken,
) -> Result<()> {
    let mut tasks = JoinSet::new();
    let mut errors = Vec::new();
    loop {
        tokio::select! {
            _ = stop.cancelled()=>break,
            joined=tasks.join_next(),if !tasks.is_empty()=>match joined.unwrap(){Ok(Ok(()))=>{},other=>{errors.push(format!("peer: {other:?}"));break;}},
            accepted=listener.accept()=>{let(stream,_)=accepted.map_err(|e|e.to_string())?;let(s,c)=(state.clone(),stop.clone());
                tasks.spawn(async move{tokio::select!{_ = c.cancelled()=>Ok(()),result=connection(stream,s,c.clone())=>result}});}
        }
    }
    stop.cancel();
    while let Some(joined) = tasks.join_next().await {
        if !matches!(joined, Ok(Ok(()))) {
            errors.push(format!("peer join: {joined:?}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn model_images(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter_map(|part| part["image_url"]["url"].as_str())
        .collect()
}

fn frame_result(content: &Value) -> Value {
    let parts: Vec<TextPart> = serde_json::from_str(content.as_str().unwrap())
        .unwrap_or_else(|e| panic!("{e}: {content}"));
    let mut frames = parts
        .iter()
        .filter_map(|TextPart::Text { text }| serde_json::from_str::<Value>(text).ok())
        .filter(|value| value["frame"].is_object());
    let frame = frames
        .next()
        .unwrap_or_else(|| panic!("missing frame: {content}"));
    assert!(frames.next().is_none(), "duplicate frame: {content}");
    frame
}

fn check_report(report: &Value, marker: &str) {
    assert_eq!(report["error"], Value::Null, "{report}");
    assert_eq!(report["executed"], 1, "{report}");
    assert_eq!(report["stop"], Value::Null, "{report}");
    assert_eq!(report["elements"][0]["name"], marker, "{report}");
    assert_eq!(report["elements"][0]["role"], "button");
    assert_eq!(report["frame"]["image"]["mimeType"], "image/jpeg");
    assert_eq!(report["frame"]["width"], 2);
    assert_eq!(report["frame"]["height"], 2);
}

fn check_image(url: &str) {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(url.strip_prefix("data:image/jpeg;base64,").unwrap())
        .unwrap();
    check_pixels(&bytes);
}

fn check_pixels(bytes: &[u8]) {
    assert_eq!(
        image::guess_format(bytes).unwrap(),
        image::ImageFormat::Jpeg
    );
    let pixels = image::load_from_memory(bytes).unwrap().to_rgb8();
    assert_eq!(pixels.dimensions(), (2, 2));
    for pixel in pixels.pixels() {
        for (a, b) in pixel.0.into_iter().zip([17u8, 71, 139]) {
            assert!(a.abs_diff(b) <= 3, "original JPEG pixels differ");
        }
    }
}

async fn scenario(
    sandbox: &Sandbox,
    hosts: &mut Vec<Host>,
    clients: &mut Vec<Client>,
    inspectors: &mut Vec<(Child, ChildStdout)>,
    peer: &Arc<Mutex<Peer>>,
    model_base_url: &str,
    progress: &mut Value,
) -> Result<()> {
    progress["phase"] = json!("bootstrap Host ready");
    hosts.push(Host::spawn(sandbox)?);
    let (first, address) = phase("ordinary worker Host ready", hosts[0].ready()).await?;
    let epoch = first.epoch();
    clients.push(Client::new(
        first,
        Journal::open(&sandbox.journal).await?,
        "receipts".into(),
    )?);
    progress["phase"] = json!("read source and commit Browser configuration");
    let initial_source = clients[0].query("management", "read", json!({})).await?;
    let mut input = initial_source["source"]["input"].clone();
    let (code_mode, origin) = {
        let peer = peer.lock().unwrap();
        (peer.code_mode, peer.origin.clone())
    };
    input["base"]["overrides"].as_array_mut().ok_or("base overrides missing")?.push(json!({
        "path":["workspace-computer"],"configuration":{"browsers":[{"id":"owned-stack","endpoint":origin}]}}));
    let cas=mutate(&clients[0],"management","replaceSource",json!({"expectedRevision":initial_source["source"]["reference"]["revision"],
        "document":{"input":input,"remoteExports":initial_source["source"]["remoteExports"],"packages":initial_source["packages"]}}),Attachments::new()).await?;
    assert_eq!(cas["status"], "committed");
    progress["committedSource"] = cas["value"].clone();
    progress["phase"] = json!("bootstrap Host quit before configured startup");
    phase("retired activation close", clients[0].close()).await?;
    let mut quit = phase(
        "bootstrap quit connection",
        HostClient::connect(&address, Some(epoch)),
    )
    .await?;
    phase(
        "bootstrap Host physical wait and EOF",
        hosts[0].quit(&mut quit),
    )
    .await?;
    progress["phase"] = json!("configured Host ready from committed source");
    hosts.push(Host::spawn(sandbox)?);
    let (anchor, address) =
        phase("configured ordinary worker Host ready", hosts[1].ready()).await?;
    let epoch = anchor.epoch();
    progress["ownerSource"] = serde_json::to_value(anchor.source()).map_err(|e| e.to_string())?;
    progress["registrations"] =
        serde_json::to_value(anchor.catalogue().epochs()).map_err(|e| e.to_string())?;
    assert_eq!(
        progress["ownerSource"], cas["value"],
        "configured Host must start at the committed source"
    );
    clients.push(Client::new(
        anchor,
        Journal::open(&sandbox.directory.path().join("configured-client.db")).await?,
        "receipts".into(),
    )?);
    let client = clients.last().unwrap();
    progress["phase"] = json!("controlled connection and Session setup");
    let catalog = client
        .query("settings", "connections", json!({"kind":"start"}))
        .await?;
    let connection=mutate(client,"settings","create",json!({"expectedCatalogRevision":catalog["revision"],"connection":{
        "slug":"owned-browser","name":"Controlled Browser protocol","provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"openai-compatible"},
        "configuration":{"baseUrl":model_base_url},"enabled":true,"enabledModelIds":["gpt-4.1"],
        "modelOverrides":{"gpt-4.1":{"codeMode":code_mode,"vision":true,"imageInput":{"mimeTypes":["image/jpeg"],"maxWidth":96,"maxHeight":96},"apiProtocol":"openai-chat-completions"}}
    }}),Attachments::new()).await?;
    let id = connection["connection"]["connectionId"].clone();
    let detail = client
        .query("settings", "connection", json!({"connectionId":id}))
        .await?;
    let secret: Arc<dyn ReadResource> = Arc::new(FixtureKey);
    mutate(
        client,
        "settings",
        "saveCredential",
        json!({"expected":detail["target"],"expectedCredential":null}),
        Attachments::from([("secret".into(), secret)]),
    )
    .await?;
    if !code_mode {
        let decisions_url = format!("{}/v1/decisions", peer.lock().unwrap().origin);
        let snap = client.query("decisions_api", "snapshot", json!({})).await?;
        let saved = mutate(
            client,
            "decisions_api",
            "save",
            json!({
                "revision": snap["revision"],
                "settings": {
                    "protocol": "openai_decisions",
                    "enabled": true,
                    "url": decisions_url,
                    "model": "test-risk",
                    "timeoutMs": 2000
                }
            }),
            Attachments::new(),
        )
        .await?;
        assert_eq!(saved["kind"], "updated", "{saved}");
        let cred = mutate(
            client,
            "decisions_api",
            "credential",
            json!({
                "url": decisions_url,
                "revision": saved["snapshot"]["credentialRevision"],
                "target": {"kind": "api_key"},
                "change": "replace"
            }),
            Attachments::from([(
                "secret".into(),
                Arc::new(FixtureKey) as Arc<dyn ReadResource>,
            )]),
        )
        .await?;
        assert_eq!(cred["kind"], "updated", "{cred}");
        let prefs = client
            .query("settings", "assistantPreferences", json!({}))
            .await?;
        let updated = mutate(
            client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {
                    "kind": "decisions",
                    "value": { "recommendTools": false, "recommendSkills": false, "computerRisk": true, "dynamicEffort": false }
                }
            }),
            Attachments::new(),
        )
        .await?;
        assert_eq!(updated["kind"], "committed", "{updated}");
    }
    let created=mutate(client,"agent","create",json!({"title":"Browser normal Host worker regression","automaticTitle":false,"labels":[],"tools":["Browser","Desktop","Read"],
        "workspace":{"kind":"directory","path":sandbox.workspace},"backend":{"kind":"model","connectionId":id,"modelId":"gpt-4.1","thinkingLevel":null}}),Attachments::new()).await?;
    let session = &created["session"];
    let sid = session["id"].as_str().unwrap();
    let full_access = peer.lock().unwrap().full_access;
    let access_mode = if full_access {
        "danger_full_access"
    } else {
        "workspace_write"
    };
    mutate(client,"agent","metadata",json!({"sessionId":sid,"expectedRevision":session["revision"],"title":session["title"],"labels":[],
        "hostCapabilities":{"browser":true,"desktop":true},"permissions":{"settings":{"access":access_mode,"requestPermissions":true},"revokeGrants":false}}),Attachments::new()).await?;
    progress["phase"] = json!("admit original Browser Run");
    let sent=mutate(client,"agent","send",json!({"sessionId":sid,"message":"Use Browser only for the owned-stack loopback protocol peer and its /fixture URL. Perform the one Browser regression and release the owned tab.","delivery":"queue"}),Attachments::new()).await?;
    let work_target = json!({"kind":"message","messageId":sent["messageId"]});
    progress["phase"] = json!("Browser origin approval");
    let approvals: &[(&str, &str)] = if full_access {
        &[("service_approval", "deny")]
    } else {
        &[("client_capability", "allow"), ("service_approval", "deny")]
    };
    for &(kind, decision) in approvals {
        let request_id = loop {
            let pending = client
                .query("agent", "pendingInteractions", json!({"sessionId":sid}))
                .await?;
            if let Some(entry) = pending["entries"].as_array().unwrap().first() {
                assert_eq!(entry["kind"], kind);
                break entry["requestId"].clone();
            }
            let requests = peer.lock().unwrap().model_requests;
            let expected = if code_mode {
                1
            } else if kind == "client_capability" {
                2
            } else {
                3
            };
            if requests > expected {
                return Err(format!("Browser continued without {kind}"));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let interaction = client
            .query(
                "agent",
                "interaction",
                json!({"sessionId":sid,"requestId":request_id}),
            )
            .await?;
        let request = &interaction["request"];
        let origin = peer.lock().unwrap().origin.clone();
        if kind == "client_capability" {
            let target = &request["target"];
            assert_eq!(target["toolName"], "Browser");
            assert_eq!(target["capability"], "browser");
            assert_eq!(
                target["scope"],
                json!({"kind":"browser_origin","origin":origin})
            );
        } else {
            assert_eq!(request["toolName"], "Browser");
            assert_eq!(request["method"], "Click “Send”");
            assert_eq!(request["service"], origin);
            assert!(
                request["binding"]
                    .as_str()
                    .unwrap()
                    .ends_with(":confirm_click")
            );
        }
        let response=mutate(client,"agent","respond",json!({"sessionId":sid,"requestId":request_id,"answer":{"kind":kind,"decision":decision}}),Attachments::new()).await?;
        assert_eq!(response["kind"], "recorded", "{response}");
        assert_eq!(response["record"]["outcome"]["decision"], decision);
        if code_mode {
            execution(client, sid, &work_target, None, None).await?;
            assert_eq!(peer.lock().unwrap().model_requests, 2);
            return Ok(());
        }
    }
    let (canonical_ready, presentation_done) = {
        let mut state = peer.lock().unwrap();
        (
            state
                .canonical_ready
                .take()
                .ok_or("canonical receiver already consumed")?,
            state
                .presentation_done
                .take()
                .ok_or("presentation sender already consumed")?,
        )
    };
    progress["phase"] = json!("waiting for direct Browser frames");
    tokio::select! {
        ready=canonical_ready=>ready.map_err(|_|"canonical sender closed")?,
        result=execution(client,sid,&work_target,None,None)=>return Err(format!("Browser Run ended before presentation: {result:?}")),
    }
    let held_requests = {
        let state = peer.lock().unwrap();
        check_report(
            state
                .model_result
                .as_ref()
                .ok_or("canonical model result missing")?,
            &state.marker,
        );
        assert!(
            state.created,
            "original tool closed its tab before client presentation"
        );
        assert!(
            !state
                .methods
                .iter()
                .any(|method| method == "Page.bringToFront")
        );
        state.model_requests
    };
    let held = client
        .query(
            "agent",
            "work",
            json!({"sessionId":sid,"target":work_target}),
        )
        .await?;
    assert_eq!(held["kind"], "delivered");
    assert_eq!(held["execution"]["state"]["kind"], "running");
    let held_run = held["execution"]["runId"].clone();
    let stage = client
        .subscribe("computer", "watchStage", json!({"sessionId":sid}))
        .await?;
    let snapshot = match phase("live stage snapshot", stage.next()).await? {
        Some(maka_app_client::SubscriptionEvent::Item(value)) => value,
        _ => return Err("stage ended before its snapshot".into()),
    };
    assert_eq!(snapshot["phase"], "live");
    assert_eq!(snapshot["mode"], "browser");
    let binding = snapshot["bindingId"]
        .as_str()
        .ok_or("stage binding missing")?;
    let targets = snapshot["targets"]
        .as_array()
        .ok_or("stage targets missing")?;
    assert_eq!(targets.len(), 1);
    let target = &targets[0];
    assert_eq!(target["kind"], "browser");
    let frames = client.subscribe("computer", "watchFrames", json!({
        "sessionId":sid,"bindingId":binding,"targetIds":[target["id"]],"selectedTargetId":target["id"]
    })).await?;
    let notice = match phase("live viewport frame notice", frames.next()).await? {
        Some(maka_app_client::SubscriptionEvent::Item(value)) => value,
        _ => return Err("frame stream ended before its notice".into()),
    };
    assert_eq!(notice["sessionId"], sid);
    assert_eq!(notice["bindingId"], binding);
    assert_eq!(notice["targetId"], target["id"]);
    assert!(
        notice["sequence"]
            .as_u64()
            .is_some_and(|sequence| sequence > 0)
    );
    {
        let value = client.query("computer", "readFrame", json!({
            "sessionId":sid,"bindingId":binding,"feedId":notice["feedId"],"targetId":target["id"],"after":0
        })).await?;
        assert_eq!(value["kind"], "frame", "live frame was not available");
        let frame = &value["frame"];
        assert_eq!(frame["sessionId"], sid);
        assert_eq!(frame["bindingId"], binding);
        assert_eq!(frame["targetId"], target["id"]);
        assert_eq!(frame["revision"], target["revision"]);
        assert!(
            frame["sequence"].as_u64().ok_or("frame sequence missing")?
                >= notice["sequence"]
                    .as_u64()
                    .ok_or("notice sequence missing")?
        );
        assert_eq!(frame["mimeType"], "image/jpeg");
        assert_eq!(
            (frame["width"].as_u64(), frame["height"].as_u64()),
            (Some(2), Some(2))
        );
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(frame["dataBase64"].as_str().ok_or("frame data missing")?)
            .map_err(|_| "invalid live frame encoding")?;
        let image = image::load_from_memory(&bytes).map_err(|_| "invalid live frame image")?;
        assert_eq!((image.width(), image.height()), (2, 2));
    }
    progress["phase"] = json!("new client foreground operation after original tool settlement");
    // The first presentation restores the minimized window. The second must
    // position and activate the same, now normal window without restoring it.
    for normalizing in [true, false] {
        let before = peer.lock().unwrap().methods.len();
        let foreground_id = Uuid::new_v4();
        let foreground = client.mutation(
            foreground_id, "computer", "presentTarget",
            json!({"sessionId":sid,"bindingId":binding,"feedId":notice["feedId"],"targetId":target["id"],
                "revision":target["revision"],"area":{"x":100,"y":50,"width":1000,"height":700}}),
            Attachments::new(), None, json!({"kind":"post-settled-browser-presentation"}),
        ).await?;
        phase("foreground operation prepared", foreground.prepare()).await?;
        let foreground_reply =
            phase("foreground operation confirmed", foreground.confirm()).await?;
        let presented = success(&foreground_reply);
        assert_eq!(presented["kind"], "requested");
        assert_eq!(presented["details"]["windowId"], 7);
        if normalizing {
            assert_eq!(
                presented["details"]["normalizationRequested"],
                json!({"windowState":"normal"})
            );
            assert_eq!(
                presented["details"]["normalizationObserved"]["bounds"],
                json!({"left":20,"top":30,"width":800,"height":600,"windowState":"normal"})
            );
        } else {
            assert!(presented["details"].get("normalizationRequested").is_none());
        }
        assert_eq!(
            presented["details"]["placementRequested"],
            json!({"left":200,"top":100,"width":800,"height":600})
        );
        assert_eq!(
            presented["details"]["placementObserved"]["bounds"],
            json!({"left":200,"top":100,"width":800,"height":600,"windowState":"normal"})
        );
        assert_eq!(presented["details"]["activationRequested"], json!({}));
        {
            let state = peer.lock().unwrap();
            assert_eq!(
                state.model_requests, held_requests,
                "model hold ended before presentation"
            );
            assert!(!state.release_result_seen);
            assert!(state.created);
            assert!(state.preview_screenshots > 0);
            assert_eq!(
                state.window_bounds,
                json!({"left":200,"top":100,"width":800,"height":600,"windowState":"normal"})
            );
            let effects: Vec<_> = state.methods[before..]
                .iter()
                .map(String::as_str)
                .filter(|method| matches!(*method, "Browser.setWindowBounds" | "Page.bringToFront"))
                .collect();
            let expected: &[_] = if normalizing {
                &[
                    "Browser.setWindowBounds",
                    "Browser.setWindowBounds",
                    "Page.bringToFront",
                ]
            } else {
                &["Browser.setWindowBounds", "Page.bringToFront"]
            };
            assert_eq!(effects, expected);
        }
        progress["foreground"] =
            json!({"operationId":foreground_id,"kind":presented["kind"],"cleanup":"confirmed"});
    }
    phase("viewport subscription closed", frames.close()).await?;
    if !full_access {
        phase("stage subscription closed", stage.close()).await?;
    }
    presentation_done
        .send(())
        .map_err(|_| "held model response disappeared")?;
    progress["phase"] = json!("original Run completed");
    let execution = execution(client, sid, &work_target, None, None).await?;
    if full_access {
        progress["phase"] =
            json!("verify Finished stage retains last frame under DangerFullAccess");
        let finished_snapshot = loop {
            match phase("finished stage snapshot", stage.next()).await? {
                Some(maka_app_client::SubscriptionEvent::Item(value)) => {
                    if value["phase"] == "finished" {
                        break value;
                    }
                    assert_ne!(
                        value["phase"], "stopped",
                        "Finished stage was unexpectedly cleared under DangerFullAccess: {value}"
                    );
                }
                _ => {
                    return Err("stage subscription ended before Finished phase".into());
                }
            }
        };
        assert_eq!(finished_snapshot["bindingId"], binding);
        assert!(
            finished_snapshot["targets"]
                .as_array()
                .is_some_and(|targets| targets.iter().any(|t| t["id"] == target["id"])),
            "Finished stage lost browser target: {finished_snapshot}"
        );
        let finished_frames = client
            .subscribe(
                "computer",
                "watchFrames",
                json!({"sessionId":sid,"bindingId":binding,"targetIds":[target["id"]],"selectedTargetId":target["id"]}),
            )
            .await?;
        let finished_notice = match phase("finished frame notice", finished_frames.next()).await? {
            Some(maka_app_client::SubscriptionEvent::Item(value)) => value,
            _ => return Err("finished watchFrames ended before frame notice".into()),
        };
        let finished_frame = client
            .query(
                "computer",
                "readFrame",
                json!({"sessionId":sid,"bindingId":binding,"feedId":finished_notice["feedId"],"targetId":target["id"],"after":0}),
            )
            .await?;
        phase(
            "finished viewport subscription closed",
            finished_frames.close(),
        )
        .await?;
        assert_eq!(
            finished_frame["kind"], "frame",
            "Finished stage last frame unreadable under DangerFullAccess: {finished_frame}"
        );
        assert_eq!(finished_frame["frame"]["mimeType"], "image/jpeg");
        assert!(
            !finished_frame["frame"]["dataBase64"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        );
        phase("stage subscription closed", stage.close()).await?;
    }
    assert_eq!(
        execution["runId"], held_run,
        "presentation must not replace the original Run"
    );
    let marker = peer.lock().unwrap().marker.clone();
    let model_result = peer
        .lock()
        .unwrap()
        .model_result
        .take()
        .ok_or("no actual provider tool result")?;
    check_report(&model_result, &marker);
    progress["phase"] = json!("completed Host quit before offline inspect");
    phase("configured client closed", client.close()).await?;
    let mut quit = phase(
        "completed Host quit connection",
        HostClient::connect(&address, Some(epoch)),
    )
    .await?;
    phase(
        "completed Host physical wait and EOF",
        hosts[1].quit(&mut quit),
    )
    .await?;
    progress["phase"] = json!("offline original canonical facts");
    let inspection = phase(
        "offline original canonical facts",
        inspect(sandbox, sid, inspectors),
    )
    .await?;
    progress["phase"] = json!("reopened Host for original durable receipt");
    hosts.push(Host::spawn(sandbox)?);
    let (anchor, address) = phase("durable evidence Host ready", hosts[2].ready()).await?;
    let epoch = anchor.epoch();
    progress["ownerSource"] = serde_json::to_value(anchor.source()).map_err(|e| e.to_string())?;
    progress["registrations"] =
        serde_json::to_value(anchor.catalogue().epochs()).map_err(|e| e.to_string())?;
    assert_eq!(progress["ownerSource"], cas["value"]);
    clients.push(Client::new(
        anchor,
        Journal::open(&sandbox.directory.path().join("evidence-client.db")).await?,
        "receipts".into(),
    )?);
    let client = clients.last().unwrap();
    let run = &execution["runId"];
    let facts = records(&inspection, run);
    assert_eq!(
        facts
            .iter()
            .filter(|r| r["fact"]["kind"] == "run_admitted")
            .count(),
        1
    );
    let returned: Vec<_> = inspection["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["item"]["recorded"]["run"] == *run
                && r["item"]["recorded"]["fact"]["kind"] == "host_tool_result_recorded"
                && r["item"]["recorded"]["fact"]["tool"]["call"] == marker
        })
        .collect();
    assert_eq!(returned.len(), 1);
    let release_results: Vec<_> = inspection["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            let recorded = &row["item"]["recorded"];
            recorded["run"] == *run
                && recorded["fact"]["kind"] == "host_tool_result_recorded"
                && recorded["fact"]["tool"]["call"] == "release_owned"
        })
        .collect();
    if full_access {
        assert!(release_results.is_empty());
    } else {
        assert_eq!(
            release_results.len(),
            1,
            "fresh release call has one canonical result"
        );
        assert_eq!(
            release_results[0]["item"]["recorded"]["fact"]["is_error"],
            false
        );
        let release_tool = &release_results[0]["item"]["recorded"]["fact"]["tool"];
        for kind in ["tool_admitted", "tool_result_accepted"] {
            assert_eq!(
                facts
                    .iter()
                    .filter(|row| {
                        row["fact"]["kind"] == kind && row["fact"]["tool"] == *release_tool
                    })
                    .count(),
                1
            );
        }
    }
    let fact = &returned[0]["item"]["recorded"]["fact"];
    assert_eq!(fact["is_error"], false);
    let tool = &fact["tool"];
    assert_eq!(tool["call"], marker, "original provider call correlation");
    for kind in ["tool_admitted", "tool_result_accepted"] {
        assert_eq!(
            facts
                .iter()
                .filter(|r| r["fact"]["kind"] == kind && r["fact"]["tool"] == *tool)
                .count(),
            1,
            "same original {kind}"
        );
    }
    let bindings: Vec<_> = facts
        .iter()
        .filter(|r| r["fact"]["kind"] == "tool_original_bound" && r["fact"]["tool"] == *tool)
        .collect();
    assert!(!bindings.is_empty(), "original operation was bound");
    for binding in bindings {
        assert_eq!(binding["fact"]["reference"], fact["reference"]);
    }
    let observed_rows: Vec<_> = inspection["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            let r = &row["item"]["recorded"];
            r["run"] == *run
                && r["fact"]["kind"] == "operation_observed"
                && r["fact"]["tool"] == *tool
        })
        .collect();
    let observed_row = observed_rows
        .last()
        .ok_or("original operation observation missing")?;
    let recorded: RecordedOperationReply =
        serde_json::from_value(observed_row["item"]["recorded"]["fact"]["reply"].clone())
            .map_err(|e| e.to_string())?;
    progress["phase"] = json!("resolve original durable receipt");
    let receipt = phase(
        "original durable receipt",
        source(client, sid, &inspection, observed_row, "receipt"),
    )
    .await?;
    let resolved: OperationReply =
        serde_json::from_value(receipt.clone()).map_err(|e| e.to_string())?;
    assert_eq!(serde_json::to_value(&resolved).unwrap(), receipt);
    assert_eq!(
        serde_json::to_value(&resolved.reference).unwrap(),
        fact["reference"]
    );
    let inline = inline_reply(resolved.clone());
    match (&recorded.receipt, &inline.receipt) {
        (
            Receipt::Recorded {
                outcome: a,
                cleanup: OperationCleanup::Confirmed,
            },
            Receipt::Recorded {
                outcome: b,
                cleanup: OperationCleanup::Confirmed,
            },
        ) => assert!(same_outcome(a, b).map_err(|e| e.to_string())?),
        other => return Err(format!("original cleanup not confirmed: {other:?}")),
    }
    let completed = success(&resolved);
    assert_eq!(completed, model_result);
    let artifact = completed["frame"]["image"]["ref"]["relativePath"]
        .as_str()
        .ok_or("Completed artifact missing")?
        .to_owned();
    let (db, session_id, run_id, turn_id) = (
        sandbox.root.join("runtime-rust.sqlite"),
        sid.to_owned(),
        run.as_str().unwrap().to_owned(),
        execution["turnId"].clone(),
    );
    progress["phase"] = json!("original artifact provenance and JPEG bytes");
    let original_reference = fact["reference"].clone();
    let original_tool = tool.clone();
    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let connection = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ).map_err(|e|e.to_string())?;
        maka_event_log::content::register_sql_functions(&connection).map_err(|e| e.to_string())?;
        let (record, bytes, provenance): (String, Vec<u8>, Vec<u8>) = connection.query_row(
            "SELECT a.record_json,maka_content_bytes(c.payload,c.encoding),maka_content_bytes(p.payload,p.encoding) FROM agent_artifacts a JOIN agent_session_artifact_registrations r ON r.session=a.session AND r.artifact=a.artifact AND r.owner=a.owner JOIN agent_run_specs s ON s.run=?1 AND s.session=a.session AND s.owner=a.owner JOIN contents c ON c.id=a.content_id JOIN contents p ON p.id=r.provenance_content_id WHERE a.session=?2 AND a.artifact=?3",
            rusqlite::params![run_id, session_id, artifact],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).map_err(|e|e.to_string())?;
        let record: maka_agent_facts::artifact::PublishedArtifact =
            serde_json::from_str(&record).map_err(|e|e.to_string())?;
        let provenance: Value = serde_json::from_slice(&provenance).map_err(|e|e.to_string())?;
        assert_eq!(record.artifact.id, artifact);
        assert_eq!(record.artifact.session_id, session_id);
        assert_eq!(record.artifact.turn_id, turn_id.as_str().unwrap());
        assert_eq!(record.payload.bytes, bytes.len() as u64);
        assert_eq!(record.payload.digest, maka_agent_facts::artifact::content_digest(&bytes));
        assert_eq!(provenance["kind"], "computer_output");
        assert_eq!(provenance["execution"]["sessionId"], session_id);
        assert_eq!(provenance["execution"]["turnId"], turn_id);
        assert_eq!(provenance["call"]["tool_call_id"], original_tool["call"]);
        assert_eq!(provenance["call"]["origin"]["kind"], "provider");
        assert_eq!(provenance["call"]["origin"]["link"]["run"], run_id);
        assert_eq!(provenance["call"]["origin"]["link"]["attempt"], original_tool["attempt"]);
        assert_eq!(provenance["original"], original_reference);
        Ok(bytes)
    }).await.map_err(|e|e.to_string())??;
    check_pixels(&bytes);
    assert_eq!(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        peer.lock().unwrap().pixels
    );
    {
        let state = peer.lock().unwrap();
        assert_eq!(state.model_requests, if full_access { 5 } else { 6 });
        assert!(!state.created);
        assert!(!state.methods.iter().any(|m| m == "Page.close"));
        assert_eq!(state.release_result_seen, !full_access);
        assert!(state.preview_screenshots > 0);
        for method in [
            "Target.createTarget",
            "Target.closeTarget",
            "Page.navigate",
            "Page.captureScreenshot",
        ] {
            assert_eq!(
                state
                    .methods
                    .iter()
                    .filter(|s| s.as_str() == method)
                    .count(),
                if method == "Page.captureScreenshot" {
                    2
                } else {
                    1
                },
                "original {method} only"
            );
        }
    }
    progress["phase"] = json!("durable evidence Host quit");
    phase("evidence client closed", client.close()).await?;
    let mut quit = phase(
        "evidence Host quit connection",
        HostClient::connect(&address, Some(epoch)),
    )
    .await?;
    phase(
        "evidence Host physical wait and EOF",
        hosts[2].quit(&mut quit),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_stage_presents_the_same_window_after_tool_settlement() {
    browser_stack(false, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_emits_the_browser_frame_without_an_image_call() {
    browser_stack(true, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn danger_full_access_skips_browser_origin_approval_and_streams_preview() {
    browser_stack(false, true).await;
}

async fn browser_stack(code_mode: bool, full_access: bool) {
    let sandbox = Sandbox::new().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(2, 2, image::Rgb([17, 71, 139]))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let (canonical_sent, canonical_ready) = tokio::sync::oneshot::channel();
    let (presentation_done, resume_model) = tokio::sync::oneshot::channel();
    let peer = Arc::new(Mutex::new(Peer {
        code_mode,
        full_access,
        origin: format!("http://{}", listener.local_addr().unwrap()),
        marker: Uuid::new_v4().to_string(),
        pixels: base64::engine::general_purpose::STANDARD.encode(jpeg.into_inner()),
        url: "about:blank".into(),
        created: false,
        methods: Vec::new(),
        preview_screenshots: 0,
        window_bounds: json!({"left":20,"top":30,"width":800,"height":600,"windowState":"minimized"}),
        canonical_sent: Some(canonical_sent),
        canonical_ready: Some(canonical_ready),
        presentation_done: Some(presentation_done),
        resume_model: Some(resume_model),
        release_result_seen: false,
        model_requests: 0,
        model_result: None,
    }));
    let stop = CancellationToken::new();
    let mock_ai = start_browser_mock_ai(peer.clone(), stop.clone()).await;
    let model_base_url = mock_ai.base_url();
    let mut server = tokio::spawn(serve_peer(listener, peer.clone(), stop.clone()));
    let mut collected = false;
    let (mut hosts, mut clients, mut inspectors) = (Vec::new(), Vec::new(), Vec::new());
    let mut progress = json!({"phase":"fixture initialization"});
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), async {
        tokio::select! {
            r=scenario(&sandbox,&mut hosts,&mut clients,&mut inspectors,&peer,&model_base_url,&mut progress)=>r,
            r=&mut server=>{collected=true;Err(format!("protocol peer ended: {r:?}"))}
        }
    }))
    .catch_unwind()
    .await;
    let mut cleanup = Vec::new();
    for client in &clients {
        if let Err(e) = phase("client cleanup", client.close()).await {
            cleanup.push(e);
        }
    }
    for host in &mut hosts {
        if let Err(e) = phase("Host child cleanup", host.cleanup()).await {
            cleanup.push(e);
        }
    }
    for (child, stdout) in &mut inspectors {
        let result = phase("inspect cleanup", async {
            if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                child.start_kill().map_err(|e| e.to_string())?;
            }
            let mut tail = Vec::new();
            let (eof, status) = tokio::join!(stdout.read_to_end(&mut tail), child.wait());
            eof.map_err(|e| e.to_string())?;
            status.map_err(|e| e.to_string())?;
            Ok(())
        })
        .await;
        if let Err(e) = result {
            cleanup.push(e);
        }
    }
    stop.cancel();
    let panics = mock_ai.shutdown_taking_panics().await;
    if !panics.is_empty() {
        cleanup.push(format!("mock-ai handler panics: {}", panics.join("; ")));
    }
    if !collected {
        match tokio::time::timeout(Duration::from_secs(30), &mut server).await {
            Ok(Ok(Ok(()))) => {}
            Ok(other) => cleanup.push(format!("protocol peer join: {other:?}")),
            Err(error) => {
                cleanup.push(format!("protocol peer drain: {error}"));
                server.abort();
                cleanup.push(format!(
                    "protocol peer after cancellation: {:?}",
                    server.await
                ));
            }
        }
    }
    if !matches!(&outcome, Ok(Ok(Ok(())))) {
        let state = peer.lock().unwrap();
        progress["peer"] = json!({"modelRequests":state.model_requests,"methods":state.methods,"tabCreated":state.created});
        eprintln!("Browser Root failure metadata: {progress}");
    }
    match outcome {
        Ok(Ok(Ok(()))) => assert!(cleanup.is_empty(), "{cleanup:?}"),
        other => {
            panic!("Browser Root regression: {other:?}; progress={progress}; cleanup={cleanup:?}")
        }
    }
}
