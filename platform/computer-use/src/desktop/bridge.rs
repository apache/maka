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
use crate::{
    Decision, Evidence, Safety,
    preview::{self, PreviewSubject},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(super) const ENTRY: &str = "__maka-desktop-steps";
#[derive(Serialize, Deserialize)]
enum Request {
    Desktop(DesktopRequest),
    Decision(Decision),
    Preview(String),
    Present(String, preview::PresentationArea),
    Cancel,
}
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
async fn send(
    out: &mut (impl tokio::io::AsyncWrite + Unpin),
    message: &impl Serialize,
) -> Result<(), ToolError> {
    let mut bytes = serde_json::to_vec(message).map_err(failed)?;
    bytes.push(b'\n');
    out.write_all(&bytes).await.map_err(failed)?;
    out.flush().await.map_err(failed)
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
            if let Some(key) = reply["target"].as_str() {
                if let Some(target) = target {
                    preview.register(
                        epoch,
                        key.into(),
                        preview::PreviewKind::App,
                        target.label,
                        Arc::new(Remote(self.clone(), target.id)),
                    );
                    preview.mode(maka_workspace_api::computer::StageMode::Drive);
                } else {
                    preview.remove(epoch, key)
                }
            }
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
        fn browser_effect_scope(&self) -> Option<Arc<dyn crate::BrowserEffectScope>> {
            None
        }
    }
    impl preview::ForegroundAuthority for AdmittedPreview {
        fn authorize(&self, _: PreviewSubject, _: CancellationToken) -> crate::AuthorizationFuture {
            Box::pin(async { Ok(()) })
        }
        fn browser_effect_scope(&self) -> Option<Arc<dyn crate::BrowserEffectScope>> {
            None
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
                let target = value["target"]
                    .as_str()
                    .and_then(|key| session.preview.target(key));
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
