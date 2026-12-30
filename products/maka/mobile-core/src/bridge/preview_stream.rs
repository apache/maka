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

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use tokio_util::sync::{CancellationToken, DropGuard};

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub session_id: String,
    pub binding_id: String,
    pub target_id: String,
    pub revision: u64,
}

impl Target {
    pub fn owns(&self, value: &Value) -> bool {
        value["sessionId"] == self.session_id
            && value["bindingId"] == self.binding_id
            && value["targetId"] == self.target_id
    }
}

pub(super) struct Stage {
    retired: CancellationToken,
    targets: BTreeMap<Target, DropGuard>,
}

impl Stage {
    pub fn new(retired: CancellationToken) -> Self {
        Self {
            retired,
            targets: BTreeMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.targets.clear();
    }

    pub fn update(&mut self, snapshot: &Value) {
        let (Some(session), Some(binding), Some(targets)) = (
            snapshot["sessionId"].as_str(),
            snapshot["bindingId"].as_str(),
            snapshot["targets"].as_array(),
        ) else {
            return self.clear();
        };
        self.targets = targets
            .iter()
            .filter_map(|target| {
                let key = Target {
                    session_id: session.to_owned(),
                    binding_id: binding.to_owned(),
                    target_id: target["id"].as_str()?.to_owned(),
                    revision: target["revision"].as_u64()?,
                };
                let grant = self
                    .targets
                    .remove(&key)
                    .unwrap_or_else(|| self.retired.child_token().drop_guard());
                Some((key, grant))
            })
            .collect();
    }

    pub fn grant(&self, target: &Target) -> Option<CancellationToken> {
        self.targets.get(target).map(|grant| grant.token().clone())
    }
}

pub mod frames {
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    const TTL: Duration = Duration::from_secs(4);
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

    #[derive(Debug, PartialEq)]
    pub enum Update<T> {
        Stale,
        Frame { image: T, ready: bool },
    }

    pub async fn refresh<T, F>(
        grant: &CancellationToken,
        visible: bool,
        read: impl Future<Output = Result<T>>,
        mut present: impl FnMut(Update<T>) -> F,
    ) -> Result<()>
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        // Dropping RemoteSubscription::next mid-pull closes the channel.
        tokio::pin!(read);
        let mut ready = !visible;
        let image = tokio::select! {
            biased;
            _ = tokio::time::sleep(TTL), if visible => {
                present(Update::Stale).await?;
                ready = true;
                read.await?
            }
            result = &mut read => result?,
        };
        if grant.is_cancelled() {
            return Err("Preview revoked".into());
        }
        present(Update::Frame { image, ready }).await
    }
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
mod tests {
    use super::{
        Stage, Target,
        frames::{Update, refresh},
    };
    use serde_json::json;
    use std::time::Duration;
    use tokio::time::{Instant, sleep};
    use tokio_util::sync::CancellationToken;

    fn stage() -> (Stage, Target) {
        let mut stage = Stage::new(CancellationToken::new());
        let target = Target {
            session_id: "session".into(),
            binding_id: "binding".into(),
            target_id: "target".into(),
            revision: 7,
        };
        stage.update(&json!({
            "sessionId": "session", "bindingId": "binding",
            "targets": [{"id": "target", "revision": 7}],
        }));
        (stage, target)
    }

    #[tokio::test(start_paused = true)]
    async fn slow_frame_clears_then_restores_the_same_target_and_revision() {
        let (mut stage, target) = stage();
        let grant = stage.grant(&target).unwrap();
        let start = Instant::now();
        let mut updates = Vec::new();
        let mut present = |update| {
            updates.push((start.elapsed().as_secs(), update));
            std::future::ready(Ok(()))
        };
        refresh(&grant, false, async { Ok(1) }, &mut present)
            .await
            .unwrap();
        let read = async {
            sleep(Duration::from_secs(5)).await;
            stage.update(&json!({
                "sessionId": "session", "bindingId": "binding",
                "targets": [{"id": "target", "revision": 7, "title": "changed"}],
            }));
            Ok(2)
        };
        refresh(&grant, true, read, present).await.unwrap();
        let ready = |image| Update::Frame { image, ready: true };
        assert_eq!(updates, [(0, ready(1)), (4, Update::Stale), (5, ready(2))]);
    }

    #[tokio::test(start_paused = true)]
    async fn withdrawal_during_read_rejects_a_late_successful_frame() {
        let (mut stage, target) = stage();
        let grant = stage.grant(&target).unwrap();
        let mut updates = Vec::new();
        let read = async {
            sleep(Duration::from_secs(5)).await;
            stage.update(&json!({
                "sessionId": "session", "bindingId": "binding", "targets": [],
            }));
            tokio::task::yield_now().await;
            Ok(2)
        };
        let result = refresh(&grant, true, read, |update| {
            updates.push(update);
            std::future::ready(Ok(()))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(updates, [Update::Stale]);
    }
}
