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

use std::path::Path;

use nsh_core::element::Instance;
use nsh_js::{Host, HostOptions};

#[nsh_core::element::class]
struct BundleLoadHost;

#[nsh_core::element::class]
impl BundleLoadHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn verify_plugin_bundle_loads_in_nsh_host(relative_entry: &str) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.join("../../..").canonicalize().unwrap();
    let entry = repo_root.join(relative_entry).canonicalize().unwrap();

    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(BundleLoadHost));
    let ui_sets = vec![nsh_base::registry(), registry];

    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: ui_sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(repo_root),
        ..Default::default()
    })
    .unwrap_or_else(|err| panic!("failed to bundle {relative_entry}: {err}"));

    assert!(
        !bundle
            .code
            .contains("decode-named-character-reference/index.dom.js"),
        "{relative_entry} resolved browser DOM entity decoder instead of worker entry"
    );
    assert!(
        !bundle.code.contains("document.createElement('i')")
            && !bundle.code.contains("document.createElement(\"i\")"),
        "{relative_entry} pulled DOM document.createElement('i') into NSH bundle"
    );

    let host = Host::with_options(HostOptions {
        ui_sets,
        ..Default::default()
    })
    .unwrap_or_else(|err| panic!("failed to create nsh_js::Host for {relative_entry}: {err}"));

    host.eval_source(&bundle.code)
        .unwrap_or_else(|err| panic!("failed to evaluate {relative_entry} in nsh_js::Host: {err}"));
}

#[test]
fn notes_and_quick_notes_bundles_load_in_nsh_host_without_dom_globals() {
    verify_plugin_bundle_loads_in_nsh_host("plugins/application/notes/ui/index.tsx");
    verify_plugin_bundle_loads_in_nsh_host("plugins/application/quick-notes/ui/index.tsx");
}
