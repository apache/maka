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

use nsh_core::element::{Instance, JsError, Registry};

#[nsh_core::element::class]
struct IosDictation;

#[nsh_core::element::class]
impl IosDictation {
    /// Reports that native dictation is unavailable outside iOS.
    pub fn open(
        &self,
        _root: String,
        _generation: u64,
        _connection: String,
        _revision: u64,
    ) -> Result<(), JsError> {
        Err(JsError::Error("unavailable".into()))
    }
}

pub fn registry() -> Registry {
    let mut registry = Registry::ui_set("maka/ios");
    registry.value("iosDictation", || Instance::new(IosDictation));
    registry
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_ios_bundle_can_import_dictation_but_cannot_open_it() {
    use nsh_engine::{Bundle, HostChannel};
    use std::time::Duration;

    let channel = HostChannel::new();
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.dictation", move |mut call| {
        send.send(call.take_data()).unwrap();
    });
    let mut config = crate::engine_config(channel, tokio::runtime::Handle::current());
    config.app = Bundle::source(
        r#"
        import { host } from 'nsh';
        import { iosDictation } from 'maka/ios';
        try {
            iosDictation.open('computer', 1, 'connection', 1);
            host.post('test.dictation', { opened: true });
        } catch (error) {
            host.post('test.dictation', { opened: false, message: error.message });
        }
        "#
        .into(),
    )
    .with_capabilities_json(Some(r#"{"host":["test.dictation"]}"#))
    .unwrap()
    .into();
    let _app = nsh_testing::Headless::start(config).unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap();
    assert_eq!(
        reply,
        Some(serde_json::json!({"opened":false,"message":"unavailable"}))
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memoized_session_owner_does_not_cancel_when_upstream_signals_keep_same_owner() {
    use nsh_engine::{Bundle, HostChannel};
    use std::time::Duration;

    let channel = HostChannel::new();
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.owner", move |mut call| {
        send.send(call.take_data()).unwrap();
    });
    let mut config = crate::engine_config(channel, tokio::runtime::Handle::current());
    config.app = Bundle::source(
        r#"
        import { computed, effect, host, signal } from 'nsh';

        const active = signal(true);
        const draftMap = signal({ 'host-1:chat-1': '' });
        const sending = signal(false);
        const sessionKey = signal('host-1:chat-1');

        const owner = computed(() => {
            // Read upstream signals (including draftMap) that may update during polishing.
            draftMap();
            return active() && !sending() ? sessionKey() : undefined;
        });

        let cancels = 0;
        effect(() => {
            owner();
            return () => {
                cancels += 1;
            };
        });

        // Typing into the composer updates draftMap without changing the owner string.
        draftMap.set({ 'host-1:chat-1': 'typing while polishing' });
        draftMap.set({ 'host-1:chat-1': 'typing more' });
        const afterDraftEdits = cancels;

        // Switching to a different chat changes owner and must run cleanup once.
        sessionKey.set('host-1:chat-2');
        const afterSwitch = cancels;

        // Leaving chat changes owner to undefined and must run cleanup once more.
        active.set(false);
        const afterInactive = cancels;

        host.post('test.owner', { afterDraftEdits, afterSwitch, afterInactive });
        "#
        .into(),
    )
    .with_capabilities_json(Some(r#"{"host":["test.owner"]}"#))
    .unwrap()
    .into();
    let _app = nsh_testing::Headless::start(config).unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap();
    assert_eq!(
        reply,
        Some(serde_json::json!({
            "afterDraftEdits": 0,
            "afterSwitch": 1,
            "afterInactive": 2
        }))
    );
}
