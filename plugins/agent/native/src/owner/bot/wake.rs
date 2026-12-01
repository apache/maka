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

//! Waking the Bot when a worker it created finishes a run. The worker stays an
//! ordinary Session; the Bot only keeps a durable watch per worker so that each
//! finished run is reported to it once, even across restarts.
use super::*;
use crate::owner::notifications::NotificationBackend;
use maka_agent_facts::durable::{BackendSpec, ExecutionIdentity, RunId, Terminal};

const WATCH_PREFIX: &str = "watch/";
const POLL: Duration = Duration::from_secs(2);

fn watch_key(worker: &str) -> String {
    format!("{WATCH_PREFIX}{worker}")
}

/// One worker the Bot waits on. It keeps only what a wake needs to start a Turn: the
/// Bot's model selection and workspace as of its latest call about this worker. The
/// model is resolved again when the Bot is woken, so a later change to what an accepted
/// model contains cannot make a stored watch unreadable.
#[derive(Serialize, Deserialize)]
struct Watch {
    #[serde(flatten)]
    backend: NotificationBackend,
    workspace: Workspace,
    binding: maka_sandbox::workspace::BindingStamp,
    /// The last finished logical Run already reported to the Bot.
    notified: Option<RunId>,
}

impl Bot {
    /// Record or refresh the watch for `worker`, keeping what was already reported.
    async fn watch_mutation(
        &self,
        worker: &str,
        backend: NotificationBackend,
        workspace: Workspace,
        binding: maka_sandbox::workspace::BindingStamp,
    ) -> Result<Mutation, StoreError> {
        let key = watch_key(worker);
        // Read the record itself: one an earlier build wrote may no longer decode, and a
        // refresh has to be able to replace it. What it had reported is then unknown.
        let record = self.storage.read(key.clone()).await?;
        let revision = record.as_ref().map(|record| record.revision);
        let notified = record
            .and_then(|record| record.data.value().cloned())
            .and_then(|value| serde_json::from_value::<Watch>(value).ok())
            .and_then(|watch| watch.notified);
        let watch = Watch {
            backend,
            workspace,
            binding,
            notified,
        };
        Self::mutation(key, revision, &watch)
    }
    /// Every stored watch with its revision. A record that does not decode is returned as
    /// its error, so the caller can still retire it when its worker is gone.
    async fn watches(
        &self,
    ) -> Result<Vec<(String, Option<u64>, Result<Watch, StoreError>)>, StoreError> {
        let mut found = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .storage
                .scan(Scan {
                    prefix: WATCH_PREFIX.into(),
                    after: after.take(),
                })
                .await?;
            for entry in page.entries {
                if let Some(value) = entry.record.data.value() {
                    let worker = entry.key[WATCH_PREFIX.len()..].to_owned();
                    let watch = serde_json::from_value(value.clone())
                        .map_err(|error| StoreError::Unavailable(error.to_string()));
                    found.push((worker, Some(entry.record.revision), watch));
                }
            }
            match page.next_after {
                Some(next) => after = Some(next),
                None => return Ok(found),
            }
        }
    }

    pub(in crate::owner) async fn mark_completion(
        &self,
        worker: &str,
        invocation: RunId,
    ) -> Result<(), StoreError> {
        let key = watch_key(worker);
        let Some(record) = self.storage.read(key.clone()).await? else {
            return Ok(());
        };
        let Some(value) = record.data.value() else {
            return Ok(());
        };
        let mut watch: Watch = serde_json::from_value(value.clone())
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        watch.notified = Some(invocation);
        self.storage
            .batch(vec![Self::mutation(key, Some(record.revision), &watch)?])
            .await
            .map(drop)
    }
    async fn forget(&self, worker: &str, revision: Option<u64>) -> Result<(), StoreError> {
        self.storage
            .batch(vec![Mutation {
                key: watch_key(worker),
                expected_revision: revision,
                data: Data::Deleted,
            }])
            .await
            .map(drop)
    }
}

impl Owner {
    pub(in crate::owner) async fn prepare_bot_watch(
        &self,
        scope: &maka_capabilities::call::Scope,
        worker: &str,
    ) -> Result<Vec<Mutation>, String> {
        let Some(source) = scope.identity.agent() else {
            return Ok(Vec::new());
        };
        if self.settings.bot {
            self.bot.load().await.map_err(|error| error.to_string())?;
        }
        if !self.bot.is(&source.session_id) || !self.owns(worker) {
            return Ok(Vec::new());
        }
        let route = self.return_route(source).await?;
        self.bot
            .watch_mutation(worker, route.backend, route.workspace, route.binding)
            .await
            .map(|mutation| vec![mutation])
            .map_err(|error| error.to_string())
    }

    /// The backend the Bot last ran with. A watch that no longer decodes has no usable
    /// stored route, and the Bot is normally idle when it wakes, so its latest Run is
    /// the only remaining source for one.
    async fn bot_backend(&self, bot: &str) -> Result<NotificationBackend, String> {
        let run = self
            .durable
            .latest_run(bot.to_owned())
            .await
            .map_err(|error| error.to_string())?
            .ok_or("notification_backend_unavailable")?;
        let view = self
            .durable
            .frontier(run)
            .await
            .map_err(|error| error.to_string())?;
        match &view.spec.backend {
            BackendSpec::Model { descriptor, .. } => {
                let bytes = self
                    .durable
                    .content(run, descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let model = crate::model::AcceptedModel::from_backend(&view.spec.backend, &bytes)
                    .map_err(public_error)?;
                Ok(NotificationBackend::Model {
                    model: model.selection(),
                    thinking_level: model.thinking_level,
                })
            }
            BackendSpec::Executor { selection, .. } if selection.executor == "external" => {
                Ok(NotificationBackend::Executor {
                    selection: selection.clone(),
                })
            }
            _ => Err("notification_backend_unavailable".into()),
        }
    }

    /// Native workers inherit the Bot's admitted model; an explicitly selected
    /// executor remains a different backend and goes through ordinary admission.
    /// Source-specific thinking levels stay only when they already name that model.
    pub(crate) async fn use_bot_model(
        &self,
        scope: &maka_capabilities::call::Scope,
        backend: Option<crate::contract::BackendPreference>,
    ) -> Result<Option<crate::contract::BackendPreference>, String> {
        if matches!(
            backend,
            Some(crate::contract::BackendPreference::Executor { .. })
        ) {
            return Ok(backend);
        }
        let Some(source) = scope.identity.agent() else {
            return Ok(backend);
        };
        if !self.bot.is(&source.session_id) {
            return Ok(backend);
        }
        let route = self.return_route(source).await?;
        let NotificationBackend::Model { model, .. } = route.backend else {
            return Ok(backend.or_else(|| Some(route.backend.preference())));
        };
        if matches!(&backend, Some(crate::contract::BackendPreference::Model {
            connection_id, model_id, ..
        }) if *connection_id == model.connection_id && *model_id == model.model_id)
        {
            return Ok(backend);
        }
        Ok(Some(crate::contract::BackendPreference::model(model, None)))
    }

    pub(in crate::owner) fn start_bot_wake(self: &Arc<Self>) {
        if !self.settings.bot {
            return;
        }
        let owner = self.clone();
        self.background(move |stop| async move {
            use maka_event_log::CommitTopic;

            let mut commits = owner.store.subscribe_topic(CommitTopic::BotWatches);
            let mut runs = owner.store.subscribe_topic(CommitTopic::RunFinished);
            let mut registration = owner.bot_changes();
            let mut previous_error = None;
            loop {
                commits.borrow_and_update();
                runs.borrow_and_update();
                registration.borrow_and_update();
                if stop.is_cancelled() {
                    return;
                }
                let Some(producer) = owner.producer().await else {
                    return;
                };
                let result = async {
                    owner.bot.load().await.map_err(|error| error.to_string())?;
                    owner.wake_bot_pass().await
                }
                .await;
                drop(producer);
                match result {
                    Ok(()) => previous_error = None,
                    Err(error) => {
                        if previous_error.as_ref() != Some(&error) && !stop.is_cancelled() {
                            eprintln!("Bot worker wake: {error}");
                        }
                        previous_error = Some(error);
                    }
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(POLL), if owner.bot.session().is_some() || previous_error.is_some() => {},
                    result = commits.changed() => if result.is_err() { return; },
                    result = runs.changed(), if owner.bot.session().is_some() => if result.is_err() { return; },
                    result = registration.changed() => if result.is_err() { return; },
                }
                // Coalesce a burst of completed worker runs.
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_millis(250)) => {},
                }
            }
        });
    }

    /// Report each finished worker run to the Bot once. A Bot that is busy keeps the
    /// report pending; it is retried on the next pass.
    async fn wake_bot_pass(self: &Arc<Self>) -> Result<(), String> {
        let Some(bot) = self.bot.session() else {
            return Ok(());
        };
        let watches = self.bot.watches().await.map_err(|e| e.to_string())?;
        let mut bot_session = None;
        let mut bot_missing = false;
        let mut fallback_backend = None;
        let mut unreadable = Vec::new();
        for (worker, revision, watch) in watches {
            let stored = self
                .store
                .get_session::<StoredSessionConfiguration>(&worker)
                .await
                .map_err(|_| "agent_store_unavailable")?;
            let Some(stored) = stored.filter(|stored| {
                !stored.archived
                    && stored.configuration.parent_session_id.as_deref() == Some(bot.as_str())
            }) else {
                self.bot
                    .forget(&worker, revision)
                    .await
                    .map_err(|e| e.to_string())?;
                continue;
            };
            // Every watch has to name the Bot's current route: a workspace rebind after
            // the worker was created makes the recorded one stale.
            if !bot_missing && bot_session.is_none() {
                match self.session(&bot).await {
                    Ok(session) => bot_session = Some(session),
                    // A deleted Bot cannot report anything, but the pass still retires
                    // watches whose worker is gone.
                    Err(error) if error == "agent_session_unavailable" => bot_missing = true,
                    Err(error) => return Err(error),
                }
            }
            let Some(bot_session) = bot_session.as_ref() else {
                continue;
            };
            // A worker that is gone was retired above without decoding anything. A live one
            // keeps its watch: an unreadable or stale record is replaced with the Bot's
            // current route instead of waiting for a refresh that no longer exists.
            let watch = match watch {
                Ok(watch)
                    if watch.workspace == bot_session.configuration.workspace
                        && watch.binding == bot_session.configuration.binding =>
                {
                    watch
                }
                stale => {
                    let backend = match stale {
                        Ok(watch) => watch.backend,
                        Err(error) => {
                            if fallback_backend.is_none() {
                                fallback_backend = Some(self.bot_backend(&bot).await);
                            }
                            match fallback_backend.as_ref().expect("backend read above") {
                                Ok(backend) => backend.clone(),
                                Err(reason) => {
                                    unreadable
                                        .push(format!("watch for {worker}: {error}; {reason}"));
                                    continue;
                                }
                            }
                        }
                    };
                    let change = self
                        .bot
                        .watch_mutation(
                            &worker,
                            backend,
                            bot_session.configuration.workspace.clone(),
                            bot_session.configuration.binding,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                    match self.bot.storage.batch(vec![change]).await {
                        Ok(_) => {}
                        // The next pass reads whichever refresh won.
                        Err(StoreError::Conflict { .. }) => {}
                        Err(error) => return Err(error.to_string()),
                    }
                    continue;
                }
            };
            if self
                .store
                .has_message_completions(&self.prefix, &worker, &bot)
                .await
                .map_err(|e| e.to_string())?
            {
                continue;
            }
            if self.runs.lock().await.busy(&worker) {
                continue;
            }
            let Some(run) = self
                .durable
                .latest_run(worker.clone())
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            let view = self
                .durable
                .frontier(run)
                .await
                .map_err(|e| e.to_string())?;
            let Some(terminal) = view.terminal else {
                continue;
            };
            let result = match terminal {
                Terminal::Completed => WorkerResult::Completed,
                Terminal::Failed => WorkerResult::Failed,
                Terminal::Cancelled => WorkerResult::Cancelled,
            };
            if watch.notified == Some(run) {
                continue;
            }
            let identity = hex::encode(Sha256::digest(
                format!("bot-worker/{worker}/{run}").as_bytes(),
            ))[..32]
                .to_owned();
            let Some(bot_run) = self
                .durable
                .latest_run(bot.clone())
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            let bot_view = self
                .durable
                .frontier(bot_run)
                .await
                .map_err(|e| e.to_string())?;
            let source = ExecutionIdentity {
                session_id: bot.clone(),
                turn_id: bot_view.spec.turn_id,
                run_id: bot_run,
            };
            let run_label = run.to_string();
            let title = stored.configuration.title.clone();
            // The Bot's model as it is now, not as it was when the watch was written.
            let route = match self
                .resolve_notification_route(
                    watch.backend.clone(),
                    &bot,
                    watch.workspace.clone(),
                    watch.binding,
                )
                .await
            {
                Ok(route) => route,
                Err(error) => {
                    unreadable.push(format!("backend for {worker}: {error}"));
                    continue;
                }
            };
            let inline = self.run_result(&worker, run, &terminal).await.inline();
            let Some(admission) = self
                .prepare_notification(
                    &source,
                    &route,
                    &identity,
                    |language| {
                        worker_message(language, &worker, &title, &run_label, result)
                            + inline.as_str()
                    },
                    MessageOrigin::BotWorker {
                        session_id: worker.clone(),
                    },
                )
                .await?
            else {
                continue;
            };
            if self.admit_notification(&admission).await? {
                let next = Watch {
                    notified: Some(run),
                    ..watch
                };
                match self
                    .bot
                    .storage
                    .batch(vec![
                        Bot::mutation(watch_key(&worker), revision, &next)
                            .map_err(|e| e.to_string())?,
                    ])
                    .await
                {
                    Ok(_) => {}
                    // A concurrent refresh keeps the older report marker; the original
                    // message identity makes a repeat admission a no-op.
                    Err(StoreError::Conflict { .. }) => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        // The caller reports a repeated error once.
        if unreadable.is_empty() {
            Ok(())
        } else {
            Err(unreadable.join("\n"))
        }
    }
}

#[derive(Clone, Copy)]
enum WorkerResult {
    Completed,
    Failed,
    Cancelled,
}

fn worker_message(
    language: Language,
    worker: &str,
    title: &str,
    invocation: &str,
    result: WorkerResult,
) -> String {
    let outcome = match result {
        WorkerResult::Completed => "completed",
        WorkerResult::Failed => "failed",
        WorkerResult::Cancelled => "cancelled",
    };
    maka_agent_facts::i18n::bot::worker_wake(language, invocation, outcome, title, worker)
}
