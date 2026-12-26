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

use std::time::Duration;

use nsh_core::{Command, EventKind, EventPayload, PayloadValue, ViewKind};

pub fn viewer_id(app: &nsh_testing::Headless) -> nsh_core::NodeId {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.kind == ViewKind::WebView)
        .unwrap()
        .id
}

pub fn post(app: &mut nsh_testing::Headless, data: serde_json::Value) {
    let id = viewer_id(app);
    app.engine().control().dispatch_event(
        id,
        EventKind::Message,
        EventPayload::Map(vec![("data", PayloadValue::Str(data.to_string()))]),
    );
    app.settle();
}

pub fn wait_command(app: &mut nsh_testing::Headless, expected: serde_json::Value) {
    app.wait_until("PDF command", Duration::from_secs(5), |screen| {
        screen.commands().iter().any(|(_, command)| {
            let Command::PostMessage(data) = command else {
                return false;
            };
            let message: serde_json::Value = serde_json::from_str(data).unwrap();
            expected
                .as_object()
                .unwrap()
                .iter()
                .all(|(key, value)| message.get(key) == Some(value))
        })
    })
    .unwrap();
}

pub fn load_pdf(app: &mut nsh_testing::Headless, id: u32) {
    wait_command(app, serde_json::json!({"type":"open", "docId":id}));
    post(
        app,
        serde_json::json!({"type":"loaded","docId":id,"currentPage":1,"pageCount":3,"scale":1,"zoomMode":"fit-width"}),
    );
    app.wait_for_gone("text:Loading PDF preview…", Duration::from_secs(5))
        .unwrap();
}

pub fn selection(doc_id: u32, seq: u32, page: u32) -> serde_json::Value {
    serde_json::json!({"type":"selection","docId":doc_id,"seq":seq,"page":page,
        "text":"Notice within 30 days.","anchor":{"left":0.1,"top":0.4,"right":0.4,"bottom":0.5}})
}

pub fn ready(app: &mut nsh_testing::Headless) {
    app.wait_for("text:Loading PDF preview…").unwrap();
    app.wait_until("PDF web view", Duration::from_secs(5), |s| {
        s.layout_nodes().iter().any(|n| n.kind == ViewKind::WebView)
    })
    .unwrap();
    post(app, serde_json::json!({"type":"ready"}));
    load_pdf(app, 1);
}
