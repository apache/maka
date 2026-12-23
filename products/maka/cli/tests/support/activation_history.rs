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

use maka_agent_state::session_history::snapshot::read_archive_manifest;
use maka_event_log::checkpoints::{Manifest, repository::files::FileRepository};
use std::path::Path;

pub async fn discovery(repository: &Path, checkpoint: &serde_json::Value) -> Vec<String> {
    let repository = repository.to_owned();
    let reference = serde_json::from_value(checkpoint["manifest"].clone()).unwrap();
    tokio::task::spawn_blocking(move || {
        let objects = FileRepository::open(&repository).unwrap().objects();
        let manifest: Manifest =
            serde_json::from_reader(objects.read(&reference).unwrap()).unwrap();
        read_archive_manifest(&manifest.history, objects.as_ref())
            .unwrap()
            .loaded_tools
    })
    .await
    .unwrap()
}
