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
use crate::preview;
#[cfg(any(target_os = "linux", windows))]
use crate::{Decision, Evidence, Safety, preview::PreviewSubject};
#[cfg(any(target_os = "linux", windows))]
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(any(target_os = "linux", windows))]
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "linux", windows))]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[cfg(any(target_os = "linux", windows))]
pub(super) const ENTRY: &str = "__maka-desktop-steps";
#[cfg(any(target_os = "linux", windows))]
#[derive(Serialize, Deserialize)]
enum Request {
    Desktop(DesktopRequest),
    Decision(Decision),
    Preview(String),
    Present(String, preview::PresentationArea),
    Cancel,
}
#[cfg(any(target_os = "linux", windows))]
#[derive(Serialize, Deserialize)]
enum Response {
    Reply(Value, Option<preview::PreviewTarget>),
    Assess(Evidence),
    Confirm(Evidence),
    Frame(String, u32, u32),
    Presented(preview::PresentationResult),
    Error(String),
    Cleanup(String),
}
#[cfg(any(target_os = "linux", windows))]
async fn send(
    out: &mut (impl tokio::io::AsyncWrite + Unpin),
    message: &impl Serialize,
) -> Result<(), ToolError> {
    let mut bytes = serde_json::to_vec(message).map_err(failed)?;
    bytes.push(b'\n');
    out.write_all(&bytes).await.map_err(failed)?;
    out.flush().await.map_err(failed)
}

fn is_stale_observation_reply(reply: &Value) -> bool {
    reply["stop"]["reason"].as_str() == Some("stale_observation")
}

#[cfg(any(test, windows))]
fn reply_preview_target(
    preview: &PreviewRegistry,
    reply: &Value,
) -> Option<preview::PreviewTarget> {
    if is_stale_observation_reply(reply) {
        return None;
    }
    reply["target"].as_str().and_then(|key| preview.target(key))
}

#[cfg(any(test, target_os = "linux"))]
fn sync_preview(
    preview: &PreviewRegistry,
    epoch: NativeEpochId,
    reply: &Value,
    target: Option<preview::PreviewTarget>,
    capture: impl FnOnce(String) -> Arc<dyn preview::Capture>,
) {
    if is_stale_observation_reply(reply) {
        return;
    }
    if let Some(key) = reply["target"].as_str() {
        if let Some(target) = target {
            preview.register(
                epoch,
                key.into(),
                preview::PreviewKind::App,
                target.label,
                capture(target.id),
            );
            preview.mode(maka_workspace_api::computer::StageMode::Drive);
        } else {
            preview.remove(epoch, key)
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use client::Client;
#[cfg(target_os = "linux")]
mod client {
    use super::*;
    use std::process::Stdio;
    use tokio::{
        process::{Child, ChildStdin, ChildStdout, Command},
        sync::Mutex,
    };
    struct Pipe {
        child: Child,
        input: ChildStdin,
        output: tokio::io::Lines<BufReader<ChildStdout>>,
    }
    impl Pipe {
        async fn start() -> Result<Self, ToolError> {
            let path = match std::env::var_os("MAKA_CUA_WINDOWS_EXECUTABLE") {
                Some(path) => {
                    let path = PathBuf::from(path);
                    if !path.is_absolute() {
                        return Err(failed(
                            "MAKA_CUA_WINDOWS_EXECUTABLE must be an absolute path",
                        ));
                    }
                    path
                }
                None => {
                    let resolve = WINDOWS_HELPER
                        .get()
                        .ok_or_else(|| failed("Windows desktop helper is not configured"))?;
                    resolve().await?
                }
            };
            let mut child = Command::new(path)
                .arg(ENTRY)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(failed)?;
            Ok(Self {
                input: child.stdin.take().unwrap(),
                output: BufReader::new(child.stdout.take().unwrap()).lines(),
                child,
            })
        }
    }
    #[derive(Clone, Default)]
    pub(in crate::desktop) struct Client(Arc<Mutex<Option<Pipe>>>);
    impl Client {
        async fn exchange(
            &self,
            request: Request,
            safety: Option<&dyn Safety>,
            cancel: CancellationToken,
        ) -> Result<Response, ToolError> {
            let mut session = self.0.lock().await;
            if cancel.is_cancelled() {
                return Err(failed("Desktop cancelled"));
            }
            let mut pipe = match session.take() {
                Some(pipe) => pipe,
                None => Pipe::start().await?,
            };
            send(&mut pipe.input, &request).await?;
            let mut cancelled = false;
            loop {
                let line = tokio::select! {
                    _=cancel.cancelled(),if !cancelled=>{
                        send(&mut pipe.input,&Request::Cancel).await?;
                        cancelled=true;continue
                    }
                    line=pipe.output.next_line()=>line.map_err(failed)?.ok_or_else(||ToolError::OutcomeUnknown("Windows Desktop worker disconnected".into()))?
                };
                let response: Response = serde_json::from_str(&line).map_err(failed)?;
                let decision = match response {
                    Response::Assess(e) => {
                        safety
                            .ok_or_else(|| failed("Unexpected assessment"))?
                            .assess(&e)
                            .await?
                    }
                    Response::Confirm(e) => {
                        if safety
                            .ok_or_else(|| failed("Unexpected confirmation"))?
                            .confirm(&e)
                            .await?
                        {
                            Decision::Allow
                        } else {
                            Decision::Deny
                        }
                    }
                    done => {
                        *session = Some(pipe);
                        return match done {
                            Response::Error(e) => Err(failed(e)),
                            Response::Cleanup(e) => Err(ToolError::CleanupUnconfirmed(e)),
                            _ => Ok(done),
                        };
                    }
                };
                if !cancelled {
                    send(&mut pipe.input, &Request::Decision(decision)).await?
                }
            }
        }
        pub(in crate::desktop) async fn run(
            &self,
            request: DesktopRequest,
            safety: Arc<dyn Safety>,
            cancel: CancellationToken,
            preview: &PreviewRegistry,
            epoch: NativeEpochId,
        ) -> Result<Value, ToolError> {
            let Response::Reply(reply, target) = self
                .exchange(Request::Desktop(request), Some(&*safety), cancel)
                .await?
            else {
                return Err(failed("Expected Desktop reply"));
            };
            sync_preview(preview, epoch, &reply, target, |id| {
                Arc::new(Remote(self.clone(), id))
            });
            Ok(reply)
        }
        pub(in crate::desktop) async fn close(&self) -> Result<(), ToolError> {
            if let Some(mut pipe) = self.0.lock().await.take() {
                drop(pipe.input);
                let status = pipe.child.wait().await.map_err(failed)?;
                if !status.success() {
                    return Err(failed(format!("Desktop worker exited: {status}")));
                }
            }
            Ok(())
        }
    }
    struct Remote(Client, String);
    impl preview::Capture for Remote {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn same_source(&self, other: &dyn preview::Capture) -> bool {
            other
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|o| o.1 == self.1)
        }
        fn authorize(
            &self,
            a: Arc<dyn preview::PreviewAuthority>,
            stop: CancellationToken,
        ) -> crate::AuthorizationFuture {
            a.authorize(PreviewSubject::Native, stop)
        }
        fn capture(
            &self,
            a: Arc<dyn preview::PreviewAuthority>,
            stop: CancellationToken,
        ) -> preview::CaptureFuture {
            let client = self.0.clone();
            let id = self.1.clone();
            Box::pin(async move {
                a.authorize(PreviewSubject::Native, stop.clone()).await?;
                let Response::Frame(data, w, h) = client
                    .exchange(Request::Preview(id), None, stop.clone())
                    .await?
                else {
                    return Err(failed("Expected preview frame"));
                };
                a.authorize(PreviewSubject::Native, stop).await?;
                Ok((STANDARD.decode(data).map_err(failed)?, w, h))
            })
        }
        fn present(
            &self,
            a: Arc<dyn preview::ForegroundAuthority>,
            area: preview::PresentationArea,
            stop: CancellationToken,
        ) -> preview::PresentationFuture {
            let client = self.0.clone();
            let id = self.1.clone();
            Box::pin(async move {
                a.authorize(PreviewSubject::Native, stop.clone()).await?;
                let Response::Presented(result) = client
                    .exchange(Request::Present(id, area), None, stop)
                    .await?
                else {
                    return Err(failed("Expected presentation result"));
                };
                Ok(result)
            })
        }
    }
}

#[cfg(windows)]
pub(super) fn worker() -> std::process::ExitCode {
    super::enable_process_dpi_awareness();
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(failed)
        .and_then(|rt| rt.block_on(server::run()))
    {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Desktop worker: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
#[cfg(windows)]
mod server {
    use super::*;
    use futures_util::future::BoxFuture;
    use tokio::sync::{Mutex, mpsc};
    struct Host {
        decisions: Mutex<mpsc::Receiver<Decision>>,
        cancel: CancellationToken,
    }
    impl Host {
        async fn ask(&self, message: Response) -> Result<Decision, ToolError> {
            send(&mut tokio::io::stdout(), &message).await?;
            let mut rx = self.decisions.lock().await;
            tokio::select! {
                _=self.cancel.cancelled()=>Ok(Decision::Deny),
                d=rx.recv()=>d.ok_or_else(||failed("Host disconnected"))
            }
        }
    }
    impl Safety for Host {
        fn assess<'a>(&'a self, e: &'a Evidence) -> BoxFuture<'a, Result<Decision, ToolError>> {
            Box::pin(self.ask(Response::Assess(e.clone())))
        }
        fn confirm<'a>(&'a self, e: &'a Evidence) -> BoxFuture<'a, Result<bool, ToolError>> {
            Box::pin(
                async move { Ok(self.ask(Response::Confirm(e.clone())).await? == Decision::Allow) },
            )
        }
    }
    struct AdmittedPreview;
    impl preview::PreviewAuthority for AdmittedPreview {
        fn authorize(&self, _: PreviewSubject, _: CancellationToken) -> crate::AuthorizationFuture {
            Box::pin(async { Ok(()) })
        }
    }
    impl preview::ForegroundAuthority for AdmittedPreview {
        fn authorize(&self, _: PreviewSubject, _: CancellationToken) -> crate::AuthorizationFuture {
            Box::pin(async { Ok(()) })
        }
    }
    async fn handle(
        session: &Session,
        req: Request,
        host: Arc<Host>,
    ) -> Result<Response, ToolError> {
        let cancel = host.cancel.clone();
        match req {
            Request::Desktop(r) => {
                let value = session
                    .desktop(maka_capabilities::computer::Desktop::Local, r, host, cancel)
                    .await?;
                let target = reply_preview_target(&session.preview, &value);
                Ok(Response::Reply(value, target))
            }
            Request::Preview(id) => {
                let frame = session
                    .preview
                    .capture(&id, Arc::new(AdmittedPreview), cancel)
                    .await?;
                Ok(Response::Frame(
                    STANDARD.encode(frame.bytes),
                    frame.width,
                    frame.height,
                ))
            }
            Request::Present(id, area) => {
                let target = session
                    .preview
                    .targets()
                    .into_iter()
                    .find(|t| t.id == id)
                    .ok_or_else(|| failed("Preview retired"))?;
                Ok(Response::Presented(
                    session
                        .preview
                        .present(
                            &id,
                            target.revision,
                            Arc::new(AdmittedPreview),
                            area,
                            cancel,
                        )
                        .await?,
                ))
            }
            _ => Err(failed("No pending request")),
        }
    }
    pub(super) async fn run() -> Result<(), ToolError> {
        let mut input = BufReader::new(tokio::io::stdin()).lines();
        let mut session = Session::new(Default::default());
        while let Some(line) = input.next_line().await.map_err(failed)? {
            let req = serde_json::from_str(&line).map_err(failed)?;
            if matches!(req, Request::Cancel) {
                continue;
            }
            let cancel = CancellationToken::new();
            let (tx, rx) = mpsc::channel(1);
            let host = Arc::new(Host {
                decisions: Mutex::new(rx),
                cancel: cancel.clone(),
            });
            let task = handle(&session, req, host);
            tokio::pin!(task);
            let outcome = loop {
                tokio::select! {
                    response=&mut task=>break response,
                    line=input.next_line()=>{
                        let Some(line)=line.map_err(failed)? else{
                            cancel.cancel();
                            task.await?;
                            return Ok(())
                        };
                        match serde_json::from_str(&line).map_err(failed)?{
                            Request::Decision(d)=>tx.send(d).await.map_err(failed)?,
                            Request::Cancel=>cancel.cancel(),
                            _=>return Err(failed("Unexpected Desktop request"))
                        }
                    }
                }
            };
            let response = match outcome {
                Ok(result) => result,
                Err(ToolError::CleanupUnconfirmed(e)) => Response::Cleanup(e),
                Err(e) => Response::Error(e.to_string()),
            };
            send(&mut tokio::io::stdout(), &response).await?;
        }
        session.close().await
    }
}

#[cfg(all(test, feature = "native-desktop"))]
mod tests {
    use super::*;
    use crate::{Decision, Evidence, Safety};
    use futures_util::future::BoxFuture;
    use serde_json::json;

    struct DummyCapture(String);
    impl preview::Capture for DummyCapture {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn same_source(&self, other: &dyn preview::Capture) -> bool {
            other
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|o| o.0 == self.0)
        }
        fn authorize(
            &self,
            _authority: Arc<dyn preview::PreviewAuthority>,
            _stop: CancellationToken,
        ) -> crate::AuthorizationFuture {
            Box::pin(async { Ok(()) })
        }
        fn capture(
            &self,
            _authority: Arc<dyn preview::PreviewAuthority>,
            _stop: CancellationToken,
        ) -> preview::CaptureFuture {
            Box::pin(async { Ok((Vec::new(), 1, 1)) })
        }
        fn present(
            &self,
            _authority: Arc<dyn preview::ForegroundAuthority>,
            _area: preview::PresentationArea,
            _stop: CancellationToken,
        ) -> preview::PresentationFuture {
            Box::pin(async { Err(failed("unused in test")) })
        }
    }

    struct DenySafety;
    impl Safety for DenySafety {
        fn assess<'a>(
            &'a self,
            _evidence: &'a Evidence,
        ) -> BoxFuture<'a, Result<Decision, ToolError>> {
            Box::pin(async { Ok(Decision::Deny) })
        }
        fn confirm<'a>(
            &'a self,
            _evidence: &'a Evidence,
        ) -> BoxFuture<'a, Result<bool, ToolError>> {
            Box::pin(async { Ok(false) })
        }
    }

    #[tokio::test]
    async fn cross_target_stale_observation_keeps_active_preview_and_implicit_target_aligned() {
        tokio::task::spawn_blocking(|| {
            let mut desktop = super::super::steps::Desktop::default();
            let worker_preview = PreviewRegistry::default();
            let host_preview = PreviewRegistry::default();
            let epoch = NativeEpochId::new();
            let cursor = crate::cursor::Spec::default();
            let safety: Arc<dyn Safety> = Arc::new(DenySafety);

            #[cfg(target_os = "macos")]
            let (target_a_key, target_b_key, obs_a, obs_b) = {
                // Pick a real visible window for A when available so steps.rs observes A -> B live.
                if let Some(win) = platform_macos::windows::visible_windows()
                    .into_iter()
                    .find(|w| w.layer == 0)
                {
                    let key_a = format!("w{}", win.window_id);
                    let req_a: DesktopRequest = serde_json::from_value(json!({
                        "target": key_a,
                        "observe": "ax"
                    }))
                    .unwrap();
                    let reply_a = desktop
                        .run(
                            req_a,
                            safety.clone(),
                            CancellationToken::new(),
                            worker_preview.clone(),
                            epoch,
                            &cursor,
                        )
                        .unwrap();
                    assert!(reply_a["stop"].is_null(), "observe A failed: {reply_a}");
                    let worker_a = reply_preview_target(&worker_preview, &reply_a)
                        .expect("worker preview target for A");
                    sync_preview(&host_preview, epoch, &reply_a, Some(worker_a), |id| {
                        Arc::new(DummyCapture(id))
                    });
                    let obs_a = reply_a["observation"].as_str().unwrap().to_string();

                    let req_b: DesktopRequest = serde_json::from_value(json!({
                        "target": "screen",
                        "observe": "ax"
                    }))
                    .unwrap();
                    let reply_b = desktop
                        .run(
                            req_b,
                            safety.clone(),
                            CancellationToken::new(),
                            worker_preview.clone(),
                            epoch,
                            &cursor,
                        )
                        .unwrap();
                    assert!(reply_b["stop"].is_null(), "observe B failed: {reply_b}");
                    let worker_b = reply_preview_target(&worker_preview, &reply_b)
                        .expect("worker preview target for B");
                    sync_preview(&host_preview, epoch, &reply_b, Some(worker_b), |id| {
                        Arc::new(DummyCapture(id))
                    });
                    let obs_b = reply_b["observation"].as_str().unwrap().to_string();
                    (key_a, "screen".to_string(), obs_a, obs_b)
                } else {
                    worker_preview.register(
                        epoch,
                        "screen".into(),
                        preview::PreviewKind::App,
                        "screen".into(),
                        Arc::new(DummyCapture("worker-screen".into())),
                    );
                    let reply_a = json!({"target": "screen", "executed": 0, "stop": null});
                    let worker_a = reply_preview_target(&worker_preview, &reply_a).unwrap();
                    sync_preview(&host_preview, epoch, &reply_a, Some(worker_a), |id| {
                        Arc::new(DummyCapture(id))
                    });
                    desktop.seed_observed_window_for_test(42, "Editor", "obs-b");
                    worker_preview.register(
                        epoch,
                        "w42".into(),
                        preview::PreviewKind::App,
                        "Editor".into(),
                        Arc::new(DummyCapture("worker-w42".into())),
                    );
                    let reply_b = json!({"target": "w42", "executed": 0, "stop": null});
                    let worker_b = reply_preview_target(&worker_preview, &reply_b).unwrap();
                    sync_preview(&host_preview, epoch, &reply_b, Some(worker_b), |id| {
                        Arc::new(DummyCapture(id))
                    });
                    (
                        "screen".to_string(),
                        "w42".to_string(),
                        "obs-a".to_string(),
                        "obs-b".to_string(),
                    )
                }
            };

            #[cfg(not(target_os = "macos"))]
            let (target_a_key, target_b_key, obs_a, obs_b) = {
                worker_preview.register(
                    epoch,
                    "screen".into(),
                    preview::PreviewKind::App,
                    "screen".into(),
                    Arc::new(DummyCapture("worker-screen".into())),
                );
                let reply_a = json!({"target": "screen", "executed": 0, "stop": null});
                let worker_a = reply_preview_target(&worker_preview, &reply_a)
                    .expect("worker preview target for A");
                sync_preview(&host_preview, epoch, &reply_a, Some(worker_a), |id| {
                    Arc::new(DummyCapture(id))
                });
                desktop.seed_observed_window_for_test(42, "Editor", "obs-b");
                worker_preview.register(
                    epoch,
                    "w42".into(),
                    preview::PreviewKind::App,
                    "Editor".into(),
                    Arc::new(DummyCapture("worker-w42".into())),
                );
                let reply_b = json!({"target": "w42", "executed": 0, "stop": null});
                let worker_b = reply_preview_target(&worker_preview, &reply_b)
                    .expect("worker preview target for B");
                sync_preview(&host_preview, epoch, &reply_b, Some(worker_b), |id| {
                    Arc::new(DummyCapture(id))
                });
                (
                    "screen".to_string(),
                    "w42".to_string(),
                    "obs-a".to_string(),
                    "obs-b".to_string(),
                )
            };

            let worker_b_id = worker_preview
                .target(&target_b_key)
                .expect("worker preview B registered")
                .id;
            let host_b_id = host_preview
                .target(&target_b_key)
                .expect("host preview B registered")
                .id;
            assert_eq!(
                host_preview.snapshot().active_target.as_deref(),
                Some(host_b_id.as_str())
            );
            // A remains in worker preview history (the exact condition that triggered P1 #2).
            let historical_a = worker_preview
                .target(&target_a_key)
                .expect("historical preview A still retained in worker");

            // 3. Cross-target mutating click on A with A's stale observation must be rejected
            // without promoting A or removing A from PreviewRegistry.
            let stale_req: DesktopRequest = serde_json::from_value(json!({
                "target": target_a_key,
                "observation": obs_a,
                "steps": [{"op": "click", "target": [10, 20]}]
            }))
            .unwrap();
            let stale_reply = desktop
                .run(
                    stale_req,
                    safety.clone(),
                    CancellationToken::new(),
                    worker_preview.clone(),
                    epoch,
                    &cursor,
                )
                .unwrap();
            assert_eq!(stale_reply["executed"], 0);
            assert_eq!(stale_reply["target"], target_a_key);
            assert_eq!(stale_reply["stop"]["reason"], "stale_observation");
            assert!(
                reply_preview_target(&worker_preview, &stale_reply).is_none(),
                "worker must not look up historical preview on stale_observation"
            );

            // Guard both the worker-filtered None case and a legacy Some(historical_a) case.
            sync_preview(&host_preview, epoch, &stale_reply, None, |id| {
                Arc::new(DummyCapture(id))
            });
            sync_preview(
                &host_preview,
                epoch,
                &stale_reply,
                Some(historical_a),
                |id| Arc::new(DummyCapture(id)),
            );
            assert_eq!(
                host_preview.snapshot().active_target.as_deref(),
                Some(host_b_id.as_str()),
                "active_target must remain B after cross-target stale_observation"
            );
            assert!(
                host_preview.target(&target_a_key).is_some(),
                "rejected stale_observation must not remove target A from preview"
            );
            assert_eq!(
                worker_preview.snapshot().active_target.as_deref(),
                Some(worker_b_id.as_str())
            );

            // 4. Subsequent implicit-target input (target omitted) still lands on B.
            if target_b_key == "screen" {
                let implicit_req: DesktopRequest = serde_json::from_value(json!({
                    "observation": obs_b,
                    "observe": "ax",
                    "steps": [{"op": "press", "keys": "a"}]
                }))
                .unwrap();
                let implicit_reply = desktop
                    .run(
                        implicit_req,
                        safety,
                        CancellationToken::new(),
                        worker_preview,
                        epoch,
                        &cursor,
                    )
                    .unwrap();
                assert_eq!(implicit_reply["target"], "screen");
                assert_eq!(
                    implicit_reply["stop"]["reason"], "denied",
                    "implicit target reply: {implicit_reply}"
                );
            } else {
                let implicit_req: DesktopRequest = serde_json::from_value(json!({
                    "observation": "obs-wrong",
                    "steps": [{"op": "click", "target": [10, 20]}]
                }))
                .unwrap();
                let implicit_reply = desktop
                    .run(
                        implicit_req,
                        safety,
                        CancellationToken::new(),
                        worker_preview,
                        epoch,
                        &cursor,
                    )
                    .unwrap();
                assert_eq!(implicit_reply["target"], target_b_key);
                assert_eq!(implicit_reply["observation"], obs_b);
                assert_eq!(implicit_reply["stop"]["reason"], "stale_observation");
            }
            assert_eq!(
                host_preview.snapshot().active_target.as_deref(),
                Some(host_b_id.as_str())
            );
        })
        .await
        .unwrap();
    }
}
