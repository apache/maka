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

#[path = "cua.rs"]
mod input;
mod watch;
pub(super) use watch::Observation;
use watch::Watch;

use maka_workspace_api::computer::{
    BrowserInclude as Include, BrowserRequest as Request, BrowserStep as Step, Tabs, Target,
};

fn is_observation_independent(step: &Step) -> bool {
    matches!(
        step,
        Step::Navigate { .. } | Step::EvalJs { .. } | Step::Wait { .. } | Step::Observe { .. }
    )
}

fn can_continue_after_context_change(request: &Request) -> bool {
    request.observation.is_none() && request.steps.iter().all(is_observation_independent)
}

fn dialog_origin_proof<'a>(
    proof: Option<&'a origin::DocumentOrigin>,
    observed_main_document: Option<&str>,
) -> Result<&'a origin::DocumentOrigin, ToolError> {
    proof
        .filter(|proof| {
            !proof.is_chrome_error()
                && observed_main_document
                    .is_none_or(|token| token == proof.document_identity().frame_token())
        })
        .ok_or_else(|| {
            failed(
                "JavaScript dialog originated from an unverified document; resolve or dismiss it manually",
            )
        })
}
#[derive(Default)]
struct Batch {
    executed: usize,
    stop: Option<&'static str>,
    unknown: Option<usize>,
    results: Vec<Value>,
    frame: Value,
    elements: Vec<Value>,
    observation: Option<String>,
    error: Option<String>,
    watch: Option<Watch>,
}
impl Batch {
    fn failure(&mut self, error: ToolError) -> Result<(), ToolError> {
        match error {
            ToolError::OutcomeUnknown(_) => self.unknown = Some(self.executed),
            ToolError::Failed(_) => {}
            _ => return Err(error),
        }
        if let Some(w) = &mut self.watch {
            if w.drain().is_err() {
                self.stop = w.stop;
            }
        }
        self.stop.get_or_insert(if self.unknown.is_some() {
            "outcome_unknown"
        } else {
            "step_failed"
        });
        self.error = Some(error.to_string());
        Ok(())
    }
    fn complete(&mut self, value: Value) {
        self.executed += 1;
        self.results.push(value);
    }
    fn reset_context(&mut self) {
        self.watch = None;
        self.observation = None;
        self.elements.clear();
        self.frame = Value::Null;
    }
    fn finish(self, target: Option<String>) -> Value {
        let next = self.executed + usize::from(self.unknown.is_some());
        json!({"target":target,"observation":self.observation,"executed":self.executed,
          "stop":self.stop.map(|reason|json!({"reason":reason,"nextStep":next})),
          "unknownStep":self.unknown,"elements":self.elements,"frame":self.frame,
          "results":self.results,"error":self.error})
    }
}

impl Browsers {
    async fn step_page(&mut self, id: &str, call: BrowserCall<'_>) -> Result<&mut Tab, ToolError> {
        let tab = self
            .targets
            .get(id)
            .ok_or_else(|| failed("Tab is not attached"))?;
        let identity = tab.identity()?;
        if let Some(dialog) = tab.active_dialog().await {
            self.host()
                .await
                .lock()
                .await
                .check_tab_owner(&identity, self.owner)?;
            let tab = self.targets.get_mut(id).unwrap();
            // A modal blocks even Page.getFrameTree. Bind the fresh Host admission
            // to the existing dialog and never transfer it to a replacement page.
            tab.prepare_origin_transport(call.invocation, call.cancellation, call.language)
                .await?;
            let observed_doc = tab.observed_main_document();
            let proof = dialog_origin_proof(tab.origin_proof.as_ref(), observed_doc.as_deref())?;
            let access = proof.access();
            call.invocation
                .authorize_browser(access.clone(), call.cancellation)
                .await?;

            if tab
                .active_dialog()
                .await
                .is_none_or(|d| d.metadata.id != dialog.metadata.id)
            {
                return Err(failed("JavaScript dialog changed during admission"));
            }
            tab.attachment_settlement = call.invocation.operation_settlement();
            return Ok(tab);
        }
        self.use_tab(&identity).await?;
        let tab = self.targets.get_mut(id).unwrap();
        tab.last_turn = call.invocation.turn().into();
        tab.last_execution = call.invocation.execution_correlation().clone();
        tab.authorize(None, call.invocation, call.cancellation, call.language)
            .await?;
        tab.verify(call).await?;
        Ok(tab)
    }

    async fn select_step_tab(
        &mut self,
        step: Step,
        call: BrowserCall<'_>,
    ) -> Result<Value, ToolError> {
        let discovered = provider::discover(&self.driver, self.owner).await;
        self.extension_providers = discovered.providers;
        self.extension_errors = discovered.errors;
        let bound = match step {
            Step::Tabs {
                action: Tabs::List, ..
            } => {
                let mut tabs = vec![];
                let mut succeeded = 0usize;
                let mut first_error = None;
                for provider in self.providers(None)? {
                    match self.visible_inventory(&provider).await {
                        Ok((_, rows)) => {
                            succeeded += 1;
                            tabs.extend(rows.iter().map(|t| tab_info(&provider, t)));
                        }
                        Err(err) => {
                            if first_error.is_none() {
                                first_error = Some(err);
                            }
                        }
                    }
                }
                if succeeded == 0 {
                    if let Some(err) = first_error {
                        return Err(err);
                    }
                }
                return Ok(Value::Array(tabs));
            }
            Step::Tabs {
                action: Tabs::Attach,
                tab,
            } => {
                let id = tab.ok_or_else(|| failed("tabs.attach requires tab"))?;
                self.attach_tab(TabReference::Id(id), None, call).await?
            }
            Step::Open { url } => {
                validate_url(&url)?;
                let provider = if let Some(tab) =
                    self.active_tab.as_ref().and_then(|id| self.targets.get(id))
                {
                    tab.provider.clone()
                } else {
                    let mut providers = self.providers(None)?;
                    if providers.is_empty() {
                        return Err(failed(
                            "No browser is connected. Open a browser with the Maka extension or enable remote debugging first.",
                        ));
                    }
                    if providers.len() > 1 {
                        return Err(failed(
                            "Multiple browsers connected; select one with tabs.attach before open",
                        ));
                    }
                    providers.pop().unwrap()
                };
                self.create(
                    provider,
                    Some(url),
                    call.invocation,
                    call.cancellation,
                    call.language,
                )
                .await?
            }
            _ => unreachable!(),
        };
        let Handle::Tab(id) = serde_json::from_value(bound["handle"].clone()).map_err(failed)?
        else {
            unreachable!()
        };
        self.active_tab = Some(id);
        Ok(json!({"target":self.active_tab,"id":bound["id"]}))
    }

    async fn release_step_tab(
        &mut self,
        id: &str,
        _call: BrowserCall<'_>,
    ) -> Result<(), ToolError> {
        let tab = self
            .targets
            .get(id)
            .ok_or_else(|| failed("Tab is not attached"))?;
        let identity = tab.identity()?;
        self.use_tab(&identity).await?;
        self.targets.get_mut(id).unwrap().disconnect().await?;
        let host = self.host().await;
        let mut host = host.lock().await;
        if host
            .tabs
            .get(&identity)
            .is_some_and(|lease| lease.origin == ownership::Origin::UserClaimed)
        {
            host.tabs.remove(&identity);
        }
        self.targets.remove(id);
        self.preview.remove(self.epoch, id);
        if self.active_tab.as_deref() == Some(id) {
            self.active_tab = None;
        }
        Ok(())
    }

    async fn capture_latest(
        &mut self,
        id: &str,
        batch: &mut Batch,
        include: Include,
        call: BrowserCall<'_>,
    ) -> Result<(), ToolError> {
        if let Some(watch) = &mut batch.watch
            && watch.drain().is_err()
        {
            batch.stop = watch.stop;
        }
        let tab = if batch.stop.is_none() && batch.watch.is_some() {
            self.targets.get_mut(id).unwrap()
        } else {
            Box::pin(self.step_page(id, call)).await?
        };
        if let Some(dialog) = tab.active_dialog().await {
            batch.stop = Some("dialog_opened");
            batch.elements = vec![
                json!({"role":"alertdialog","name":dialog.message,"type":dialog.metadata.kind}),
            ];
            batch.frame = Value::Null;
            batch.observation = None;
            return Ok(());
        }
        tab.wait_ready(call.language).await?;
        if batch.stop.is_some() || batch.watch.is_none() {
            batch.watch = Some(Watch::start(tab).await?);
        }
        Box::pin(batch.capture(tab, include, None, call)).await
    }

    pub(crate) async fn run_steps(
        &mut self,
        mut request: Request,
        call: BrowserCall<'_>,
        cursor: &crate::cursor::Spec,
    ) -> Result<Value, ToolError> {
        if let Some(tab) = request.target.take() {
            if !self.targets.contains_key(&tab) {
                return Err(failed("Tab is not attached"));
            }
            self.active_tab = Some(tab);
        }
        let mut batch = Batch::default();
        let mut observe = request.steps.is_empty();
        while let Some(step) = request.steps.pop_front() {
            let began = tokio::time::Instant::now();
            let outcome: Result<(), ToolError> = async {
                check_input(call.cancellation)?;
                if let Some(w) = &mut batch.watch {
                    w.drain()?;
                }
                match step {
                    Step::Tabs {
                        action: Tabs::Release,
                        tab,
                    } => {
                        let id = tab
                            .or_else(|| self.active_tab.clone())
                            .ok_or_else(|| failed("No attached tab"))?;
                        self.release_step_tab(&id, call).await?;
                        batch.complete(Value::Null);
                        observe = false;
                        batch.stop = Some("tab_released");
                    }
                    Step::Tabs { .. } | Step::Open { .. } => {
                        let list = matches!(
                            step,
                            Step::Tabs {
                                action: Tabs::List,
                                ..
                            }
                        );
                        let old = self.active_tab.clone();
                        let result = Box::pin(self.select_step_tab(step, call)).await?;
                        batch.complete(result);
                        if !list {
                            observe = true;
                            let switched = old != self.active_tab;
                            if switched {
                                batch.reset_context();
                            }
                            let should_stop = switched
                                && !request.steps.is_empty()
                                && !can_continue_after_context_change(&request);
                            if request.observe == Include::None
                                && (request.steps.is_empty() || should_stop)
                                && let Some(id) = self.active_tab.clone()
                            {
                                Box::pin(self.step_page(&id, call)).await?;
                            }
                            if should_stop {
                                batch.stop = Some("tab_switched");
                            }
                        }
                    }
                    step => {
                        let id = self
                            .active_tab
                            .clone()
                            .ok_or_else(|| failed("No attached tab"))?;
                        observe = true;
                        if let Step::Navigate { url } = step {
                            Box::pin(self.navigate(&id, url, call)).await?;
                            batch.complete(Value::Null);
                            batch.reset_context();
                            if !request.steps.is_empty()
                                && !can_continue_after_context_change(&request)
                            {
                                batch.stop = Some("frame_navigated");
                            }
                            return Ok(());
                        }
                        if batch.watch.is_none() {
                            let tab = Box::pin(self.step_page(&id, call)).await?;
                            if let Some(dialog) = tab.active_dialog().await {
                                if matches!(
                                    step,
                                    Step::Press { .. } | Step::Type { target: None, .. }
                                ) {
                                    if let Some(policy) = &call.invocation.safety {
                                        let keys = if let Step::Press { keys, .. } = &step {
                                            keys.clone()
                                        } else {
                                            String::new()
                                        };
                                        let ev = crate::Evidence {
                                            action: if keys.is_empty() { "type" } else { "press" },
                                            keys,
                                            anchor: None,
                                            application: match &tab.origin_proof {
                                                Some(proof) => proof.access().origin()?,
                                                None => None,
                                            }
                                            .unwrap_or_else(|| tab.provider.id().into()),
                                            role: "dialog".into(),
                                            name: dialog.message.clone(),
                                            secure: false,
                                        };
                                        match policy.assess(&ev).await? {
                                            crate::Decision::Allow => {}
                                            crate::Decision::Confirm
                                                if policy.confirm(&ev).await? => {}
                                            other => {
                                                batch.stop = Some(match other {
                                                    crate::Decision::Deny => "denied",
                                                    crate::Decision::HandOver => "hand_over",
                                                    _ => "confirmation_cancelled",
                                                });
                                                return Ok(());
                                            }
                                        }
                                    }
                                    let value = tab
                                        .dialog_action(
                                            dialog,
                                            step,
                                            call.invocation,
                                            call.cancellation,
                                        )
                                        .await?;
                                    batch.complete(value);
                                    batch.stop = Some("dialog_changed");
                                    if tab.active_dialog().await.is_none() {
                                        let pending = tab
                                            .cursor_host
                                            .lock()
                                            .await
                                            .owned_inputs
                                            .get(&tab.identity()?)
                                            .cloned();
                                        if let Some(input) = pending {
                                            input.after_dialog().await?;
                                        }
                                    }
                                } else {
                                    batch.stop = Some("dialog_opened");
                                }
                                return Ok(());
                            }
                            tab.wait_ready(call.language).await?;
                            let mut watch = Watch::start(tab).await?;
                            let document = tab.frame().await?;
                            if tab
                                .origin_proof
                                .as_ref()
                                .unwrap()
                                .document_identity()
                                .frame_token()
                                != document
                            {
                                batch.stop = Some("document_updated");
                                return Ok(());
                            }
                            let require_prior = request.observation.is_some()
                                || !is_observation_independent(&step)
                                || !request.steps.iter().all(is_observation_independent);
                            if let Some(prior) = &tab.observation {
                                if prior.document != document {
                                    if require_prior {
                                        batch.stop = Some("document_updated");
                                        return Ok(());
                                    }
                                    tab.observation = None;
                                } else if require_prior {
                                    watch.view = prior.view.clone();
                                }
                            }
                            if let Some(ref expected) = request.observation
                                && tab.observation.as_ref().map(|o| &o.id) != Some(expected)
                            {
                                batch.stop = Some("stale_observation");
                                return Ok(());
                            }
                            let points: Vec<_> = std::iter::once(&step)
                                .chain(&request.steps)
                                .flat_map(Step::targets)
                                .filter_map(|target| match target {
                                    Target::Point(point) => Some(point),
                                    Target::Id(_) => None,
                                })
                                .collect();
                            if !points.is_empty() {
                                watch.anchor(tab, &points).await?;
                            }
                            tab.frame = Some(document);
                            batch.watch = Some(watch);
                            self.publish_preview(&id, &self.preview, call.invocation);
                        }
                        let tab = self.targets.get_mut(&id).unwrap();
                        let watch = batch.watch.as_mut().unwrap();
                        watch
                            .check(tab, matches!(step, Step::Inspect { .. }))
                            .await?;
                        match step {
                            Step::Observe { include } => {
                                Box::pin(batch.capture(tab, include, None, call)).await?;
                                batch.complete(Value::Null);
                                observe = false;
                            }
                            Step::Inspect { rect } => {
                                Box::pin(batch.capture(tab, Include::Screenshot, Some(rect), call))
                                    .await?;
                                batch.complete(Value::Null);
                                observe = false;
                            }
                            Step::Wait { ms } => {
                                watch.wait(ms, call.cancellation).await?;
                                batch.complete(Value::Null);
                            }
                            Step::EvalJs { script } => {
                                let value = tab.eval_js(script, call.cancellation).await?;
                                batch.complete(value);
                            }
                            Step::Upload { .. } | Step::Download { .. } => {
                                let value =
                                    Box::pin(self.transfer(&id, step, &mut batch, call, cursor))
                                        .await?;
                                batch.complete(value);
                            }
                            step => {
                                let mut group = vec![step];
                                while let Some(next) = request.steps.front() {
                                    if !next.input()
                                        && !(matches!(next, Step::EvalJs { .. })
                                            && group
                                                .iter()
                                                .any(|step| matches!(step, Step::Hold { .. })))
                                    {
                                        break;
                                    }
                                    group.push(request.steps.pop_front().unwrap());
                                }
                                Box::pin(batch.input(tab, group, call, cursor)).await?;
                            }
                        }
                        if let Some(watch) = &mut batch.watch {
                            if !request.steps.is_empty() && observe {
                                watch.pace(began, call.cancellation).await?;
                            }
                            watch.check(&self.targets[&id], false).await?;
                        }
                    }
                }
                Ok(())
            }
            .await;
            if let Err(error) = outcome {
                batch.failure(error)?;
            }
            if batch.stop.is_some() {
                break;
            }
        }
        if observe && request.observe != Include::None && !call.cancellation.is_cancelled() {
            let id = self
                .active_tab
                .clone()
                .ok_or_else(|| failed("No attached tab"))?;
            let capture =
                Box::pin(self.capture_latest(&id, &mut batch, request.observe, call)).await;
            if let Err(error) = capture {
                if let ToolError::Failed(message) = error {
                    batch.stop.get_or_insert("observation_failed");
                    batch.error = Some(match batch.error {
                        Some(e) => format!("{e}; {message}"),
                        None => message,
                    });
                } else {
                    return Err(error);
                }
            }
        }
        if (observe || batch.observation.is_some())
            && let Some(id) = &self.active_tab
        {
            self.publish_preview(id, &self.preview, call.invocation);
        }
        Ok(batch.finish(self.active_tab.clone()))
    }
}

impl Batch {
    async fn capture(
        &mut self,
        tab: &mut Tab,
        include: Include,
        rect: Option<[f64; 4]>,
        call: BrowserCall<'_>,
    ) -> Result<(), ToolError> {
        let watch = self.watch.as_mut().unwrap();
        let proof = tab
            .origin_proof
            .clone()
            .ok_or_else(|| failed("Browser observation lacks its admitted document"))?;
        let document = proof.document_identity().frame_token();
        let max_attempts = if rect.is_some() { 1 } else { 2 };
        for attempt in 0..max_attempts {
            let view = watch.check(tab, rect.is_some()).await?;
            let elements = if matches!(include, Include::Auto | Include::Both | Include::Dom) {
                let Value::Array(rows) = tab.cua_dom_snapshot(&proof, call).await? else {
                    unreachable!()
                };
                rows
            } else {
                Vec::new()
            };
            let frame = if matches!(include, Include::Auto | Include::Both | Include::Screenshot) {
                let [x, y, width, height] = rect.unwrap_or([0., 0., view.width, view.height]);
                if x < 0. || y < 0. || x + width > view.width || y + height > view.height {
                    return Err(failed("inspect rect is outside the viewport"));
                }
                let clip = BrowserScreenshotClip {
                    x: x + view.x,
                    y: y + view.y,
                    width,
                    height,
                };
                let image = tab
                    .screenshot_data(
                        BrowserScreenshotOptions {
                            clip: Some(clip),
                            full_page: None,
                        },
                        call.cancellation,
                    )
                    .await?;
                json!({"width":width.round() as u32,"height":height.round() as u32,"image":image,"x":x,"y":y})
            } else {
                Value::Null
            };
            proof.check_current(tab).await?;
            let after = watch.check(tab, false).await?;
            if after != view {
                if attempt + 1 < max_attempts {
                    watch.reset_view(after);
                    continue;
                }
                return Err(failed("Viewport changed during browser capture"));
            }
            watch.reset_view(view.clone());
            let id = uuid::Uuid::new_v4().to_string();
            tab.observation = Some(Observation {
                id: id.clone(),
                document,
                view,
            });
            self.observation = Some(id);
            self.elements = elements;
            self.frame = frame;
            return Ok(());
        }
        unreachable!()
    }
}

impl Browsers {
    async fn transfer(
        &mut self,
        id: &str,
        step: Step,
        batch: &mut Batch,
        call: BrowserCall<'_>,
        cursor: &crate::cursor::Spec,
    ) -> Result<Value, ToolError> {
        let handle = || Handle::Tab(id.to_string());
        let cancel = call.cancellation.child_token();
        let _guard = cancel.clone().drop_guard();
        let (target, paths, armed) = match step {
            Step::Upload { target, paths } => {
                self.targets[id].check_upload_support()?;
                let armed = self
                    .prepare_file_chooser(
                        handle(),
                        Default::default(),
                        call.invocation,
                        &cancel,
                        call.language,
                    )
                    .await?;
                (target, Some(paths), armed)
            }
            Step::Download { target, timeout_ms } => {
                let options = BrowserDownloadOptions {
                    timeout_ms: timeout_ms.map(Value::from),
                };
                let armed = self
                    .prepare_download(handle(), options, call.invocation, &cancel, call.language)
                    .await?;
                (target, None, armed)
            }
            _ => unreachable!(),
        };
        let click = Step::Click {
            target,
            button: Button::Left,
            count: None,
        };
        let mut trigger = Batch {
            watch: batch.watch.take(),
            ..Default::default()
        };
        let result = trigger
            .input(self.targets.get_mut(id).unwrap(), vec![click], call, cursor)
            .await;
        batch.watch = trigger.watch;
        let wait = armed.wait();
        tokio::pin!(wait);
        if let Err(error) = result {
            cancel.cancel();
            match wait.await {
                Err(e @ (ToolError::CleanupUnconfirmed(_) | ToolError::Persistence(_))) => {
                    return Err(e);
                }
                _ => return Err(error),
            }
        }
        let watch = batch.watch.as_mut().unwrap();
        let receipt = tokio::select! {biased;
            value=&mut wait=>value,
            stopped=watch.interrupted(call.cancellation)=>{
                cancel.cancel();
                match wait.await{
                    Err(ToolError::Failed(_))=>Err(stopped),
                    value=>value
                }
            }
        }?;
        if let Some(files) = paths {
            let chooser = receipt["fileChooserId"]
                .as_str()
                .ok_or_else(|| failed("File chooser ID unavailable"))?;
            watch.drain()?;
            self.set_file_chooser_files(handle(), chooser.into(), files, Default::default(), call)
                .await
        } else {
            let scope = receipt["downloadScope"]
                .as_str()
                .ok_or_else(|| failed("Download scope unavailable"))?;
            let download_id = receipt["downloadId"]
                .as_str()
                .ok_or_else(|| failed("Download ID unavailable"))?;
            self.download_path(id, scope, download_id, call).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_target_stops_before_the_next_step() {
        let mut browsers = Browsers::default();
        let invocation = crate::InvocationContext::new(
            "browser",
            "test",
            crate::ExecutionCorrelation::new("test").unwrap(),
        );
        let cancel = CancellationToken::new();
        let call = BrowserCall::new(&invocation, &cancel, Language::EN);
        let request: Request = serde_json::from_str(
            r#"{"observe":"none","steps":[{"op":"click","target":"@42"},{"op":"tabs"}]}"#,
        )
        .unwrap();
        let result = Box::pin(browsers.run_steps(request, call, &crate::cursor::Spec::default()))
            .await
            .unwrap();
        assert_eq!(result["executed"], 0);
        assert_eq!(result["results"], json!([]));
        assert_eq!(result["stop"]["nextStep"], 0);
        assert_eq!(result["unknownStep"], Value::Null);
    }

    #[test]
    fn fractional_css_points_survive_the_wire() {
        let request: Request = serde_json::from_str(
            r#"{"steps":[
            {"op":"click","target":[127.890625,18.75]},
            {"op":"scroll","target":"@3","dy":12.5},
            {"op":"inspect","rect":[1.5,2.5,42.0,13.0]}
        ]}"#,
        )
        .unwrap();
        let Step::Click {
            target: Target::Point(point),
            ..
        } = request.steps[0]
        else {
            panic!("expected coordinate click")
        };
        assert_eq!(point, [127.890625, 18.75]);
    }

    #[test]
    fn unknown_step_separates_confirmed_and_unsent_steps() {
        let mut batch = Batch::default();
        batch.complete(json!("saved"));
        batch.failure(unknown("lost reply")).unwrap();
        let reply = batch.finish(None);
        assert_eq!(reply["executed"], 1);
        assert_eq!(reply["results"], json!(["saved"]));
        assert_eq!(reply["unknownStep"], 1);
        assert_eq!(reply["stop"]["nextStep"], 2);
    }

    #[test]
    fn context_change_only_continues_into_observation_independent_steps() {
        let eval_after: Request = serde_json::from_str(
            r#"{"steps":[{"op":"navigate","url":"https://example.org"},{"op":"wait","ms":50},{"op":"eval_js","script":"document.title"},{"op":"observe","include":"dom"}]}"#,
        )
        .unwrap();
        assert!(can_continue_after_context_change(&eval_after));

        let with_observation: Request = serde_json::from_str(
            r#"{"observation":"obs-1","steps":[{"op":"eval_js","script":"1+1"}]}"#,
        )
        .unwrap();
        assert!(!can_continue_after_context_change(&with_observation));

        let click_later: Request = serde_json::from_str(
            r#"{"steps":[{"op":"wait","ms":50},{"op":"click","target":[10,20]}]}"#,
        )
        .unwrap();
        assert!(!can_continue_after_context_change(&click_later));
    }

    #[test]
    fn reset_context_drops_prior_observation_but_keeps_step_results() {
        let mut batch = Batch::default();
        batch.complete(json!({"target": "tab-a"}));
        batch.observation = Some("obs-a".into());
        batch.elements = vec![json!({"id": "@1", "role": "button", "name": "Old"})];
        batch.frame = json!({"width": 2, "height": 2});
        batch.reset_context();
        let reply = batch.finish(Some("tab-b".into()));
        assert_eq!(reply["executed"], 1);
        assert_eq!(reply["results"], json!([{"target": "tab-a"}]));
        assert_eq!(reply["observation"], Value::Null);
        assert_eq!(reply["elements"], json!([]));
        assert_eq!(reply["frame"], Value::Null);
    }

    #[tokio::test]
    async fn dialog_admission_allows_same_document_site_and_rejects_error_or_navigated_proof() {
        use futures_util::{SinkExt, StreamExt};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        struct FrameState {
            loader: &'static str,
            url: &'static str,
            origin: &'static str,
        }
        let state = Arc::new(Mutex::new(FrameState {
            loader: "loader-err",
            url: "chrome-error://chromewebdata/",
            origin: "null",
        }));
        let server_state = Arc::clone(&state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap();
                let (loader, url, origin) = {
                    let s = server_state.lock().unwrap();
                    (s.loader, s.url, s.origin)
                };
                match method {
                    "Page.getFrameTree" => {
                        ws.send(Message::Text(
                            json!({
                                "id": id,
                                "result": {
                                    "frameTree": {
                                        "frame": { "id": "main", "loaderId": loader, "url": url }
                                    }
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    "Runtime.enable" => {
                        ws.send(Message::Text(
                            json!({"id": id, "result": {}}).to_string().into(),
                        ))
                        .await
                        .unwrap();
                    }
                    "Page.createIsolatedWorld" => {
                        let world_name = req["params"]["worldName"].as_str().unwrap();
                        ws.send(Message::Text(
                            json!({
                                "method": "Runtime.executionContextCreated",
                                "params": {
                                    "context": {
                                        "id": 9,
                                        "uniqueId": "realm-app",
                                        "name": world_name,
                                        "auxData": { "frameId": "main", "isDefault": false }
                                    }
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({"id": id, "result": {"executionContextId": 9}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    "Runtime.evaluate" => {
                        ws.send(Message::Text(
                            json!({
                                "id": id,
                                "result": { "result": { "type": "string", "value": origin } }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    other => panic!("unexpected CDP method: {other}"),
                }
            }
        });
        let conn = cua_driver_core::browser::cdp_ws::CdpConnection::connect_bounded(
            &format!("ws://{addr}"),
            usize::MAX,
        )
        .await
        .unwrap();
        let cdp = Cdp {
            connection: std::sync::Arc::new(conn),
            dialogs: None,
        };
        let doc = crate::BrowserDocument {
            browser_id: "chrome".into(),
            generation: "gen-1".into(),
            tab_id: "tab-1".into(),
            url: "https://restricted.example/app".into(),
        };

        // 1. Cached chrome-error Opaque proof is never accepted for a JS dialog.
        let err_proof = origin::resolve_document_origin(&cdp, doc.clone(), None)
            .await
            .unwrap();
        assert!(dialog_origin_proof(Some(&err_proof), None).is_err());
        assert!(dialog_origin_proof(Some(&err_proof), Some("main:loader-err")).is_err());
        assert!(dialog_origin_proof(None, None).is_err());

        // 2. Same-document real Site proof (including SPA route changes where no main
        //    Page.frameNavigated occurred) is accepted, while a new main-frame loaderId is rejected.
        {
            let mut s = state.lock().unwrap();
            s.loader = "loader-app";
            s.url = "https://restricted.example/app";
            s.origin = "https://restricted.example";
        }
        let site_proof = origin::resolve_document_origin(&cdp, doc, None)
            .await
            .unwrap();
        assert!(dialog_origin_proof(Some(&site_proof), None).is_ok());
        assert!(dialog_origin_proof(Some(&site_proof), Some("main:loader-app")).is_ok());
        assert!(dialog_origin_proof(Some(&site_proof), Some("main:loader-next")).is_err());

        drop(cdp);
        server.abort();
    }
}
