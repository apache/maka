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

//! Generates a fresh TypeScript project checking the real workbench sources.
//!
//! Pass a task-private output directory outside the checkout. It must not exist.
//! The entry and permission components use the current NSH and Host declarations.

use std::{
    env,
    error::Error,
    fmt, fs, io,
    path::{Path, PathBuf},
};

const USAGE: &str = "usage: cargo run -p maka-workbench --example ui_types -- OUTPUT_DIR\n\
OUTPUT_DIR must not exist; choose a task-private directory outside the checkout";
const SOURCES: &[&str] = &[
    "products/maka/ios-shell/app/Entry.tsx",
    "products/maka/ios-shell/app/native.d.ts",
    "products/maka/web-nsh/App.tsx",
    "products/maka/workbench/app/Bootstrap.tsx",
    "products/maka/workbench/app/ComputerPermissionSetupEntry.tsx",
    "products/maka/workbench/app/App.tsx",
    "products/maka/workbench/app/CapabilityRequest.tsx",
    "products/maka/workbench/tests/fixtures/current-file-reveal.tsx",
    "products/maka/workbench/tests/fixtures/csv-table-viewer.tsx",
    "products/maka/workbench/tests/fixtures/docx-document-viewer.tsx",
    "products/maka/workbench/tests/fixtures/spreadsheet-viewer.tsx",
    "products/maka/workbench/tests/fixtures/room-split.tsx",
    "products/maka/workbench/tests/fixtures/pdf-viewer.tsx",
    "products/maka/workbench/tests/fixtures/composer-completion.tsx",
    "products/maka/workbench/tests/fixtures/computer-stage.tsx",
    "products/maka/workbench/tests/fixtures/general-dictation-settings.tsx",
    "products/maka/workbench/tests/fixtures/inline-dictation.tsx",
    "products/maka/workbench/tests/fixtures/messages-dock.tsx",
    "products/maka/workbench/tests/fixtures/discovery.tsx",
    "products/maka/workbench/tests/fixtures/local-day-clock.tsx",
    "products/maka/workbench/tests/fixtures/reply-footer-timestamp.tsx",
    "products/maka/workbench/tests/fixtures/selection-context-copy.tsx",
    "products/maka/workbench/tests/fixtures/stage-quotes.tsx",
    "products/maka/workbench/tests/fixtures/model-select.tsx",
    "products/maka/workbench/tests/fixtures/permission-settings.tsx",
    "products/maka/workbench/tests/fixtures/models-settings.tsx",
    "products/maka/workbench/tests/fixtures/connection-models.tsx",
    "products/maka/workbench/tests/fixtures/channels-settings-hub.tsx",
    "products/maka/workbench/tests/fixtures/quick-fallbacks.tsx",
    "products/maka/workbench/tests/fixtures/quick-launcher-split-layout.tsx",
    "products/maka/workbench/tests/fixtures/quick-settings.tsx",
    "products/maka/workbench/tests/fixtures/quick-tool-registry.tsx",
    "products/maka/workbench/tests/fixtures/settings-journal.tsx",
    "products/maka/workbench/tests/fixtures/terminal-sidebar.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-add-project.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-project-menu.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-hover-peek.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-row-stability.tsx",
    "products/maka/workbench/tests/fixtures/subagent-panel-menu.tsx",
    "products/maka/workbench/tests/fixtures/rich-input.tsx",
    "products/maka/workbench/tests/fixtures/rich-input-height.tsx",
    "products/maka/workbench/tests/fixtures/composer-selection.tsx",
    "products/maka/workbench/tests/fixtures/prompt-dialogs.tsx",
    "products/maka/workbench/tests/fixtures/interaction-question-stepper.tsx",
    "products/maka/workbench/tests/fixtures/role-select.tsx",
    "products/maka/workbench/tests/fixtures/role-settings.tsx",
    "products/maka/workbench/tests/fixtures/mermaid-view.tsx",
    "products/maka/workbench/tests/fixtures/spec-view.tsx",
    "products/maka/workbench/tests/fixtures/request-metrics.tsx",
    "products/maka/workbench/tests/fixtures/room-members.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-sort-segment.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-relative-time.tsx",
    "products/maka/workbench/tests/fixtures/turn-usage.tsx",
    "products/maka/workbench/tests/fixtures/tool-image-gallery.tsx",
    "products/maka/workbench/tests/fixtures/whats-new.tsx",
    "products/maka/terminal-shell/tests/real_host/permission_preview.tsx",
    "plugins/agent/conversations/ui/index.tsx",
    "plugins/agent/composer/ui/index.tsx",
    "plugins/settings/settings/ui.tsx",
    "plugins/application/applications/ui.tsx",
    "plugins/application/calculator/ui.tsx",
    "plugins/application/dictation/ui.tsx",
    "plugins/application/clipboard-history/ui.tsx",
    "plugins/application/file-search/ui.tsx",
    "plugins/application/quick-library/ui.tsx",
    "plugins/application/quick-chat/ui/index.tsx",
    "plugins/application/quick-notes/ui/index.tsx",
    "plugins/application/quick-qa/ui/index.tsx",
    "plugins/application/notes/ui/index.tsx",
    "plugins/application/screenshot/ui.tsx",
    "plugins/application/symbols/ui.tsx",
    "plugins/workspace/workspace-files/ui/index.tsx",
    "skills/maka-plugin-authoring/assets/starter/ui.tsx",
    "plugins/application/stage-browser/ui/index.tsx",
    "skills/maka-plugin-authoring/assets/composer-ui/index.tsx",
];

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let Some(output) = args.next() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into());
    };
    if args.next().is_some() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into());
    }
    if output == "--help" || output == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let output = PathBuf::from(output);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sources = SOURCES
        .iter()
        .map(|name| {
            let path = repo.join(name);
            path.canonicalize()
                .map_err(|source| FileError::new("resolve source", &path, source))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let sources = serde_json::to_value(sources)?;
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|source| FileError::new("create parent", parent, source))?;
    }
    // A fresh tree prevents stale declarations from participating in the check.
    fs::create_dir(&output)
        .map_err(|source| FileError::new("create fresh output", &output, source))?;

    let base = nsh_base::registry();
    let ui_sets: Vec<_> = base
        .sets()
        .into_iter()
        .map(Into::into)
        .chain(std::iter::once(nsh_system_controls::registry().into()))
        .chain(std::iter::once(
            maka_workbench::bindings::ui_set_description(),
        ))
        .collect();
    let mut definitions = nsh_js::type_definitions(&ui_sets);
    definitions.extend(nsh_bundler::type_definitions());
    let tokens = nsh_base::Theme::default().into_tokens();
    definitions.push((
        "nsh/tokens.d.ts".to_owned(),
        nsh_bundler::tokens_declaration(&tokens),
    ));
    // Both shells type their message catalogs independently of nsh/i18n.
    definitions.push((
        "nsh/translations.d.ts".to_owned(),
        nsh_bundler::translations_declaration(&Default::default()),
    ));

    let types = output.join(".nsh/types");
    for (name, contents) in definitions {
        write(&types.join(name), contents.as_bytes())?;
    }
    write(
        &output.join(".nsh/tsconfig.json"),
        nsh_bundler::TSCONFIG_BASE.as_bytes(),
    )?;
    // Keep NSH's generated declarations in `files`.
    let config = serde_json::json!({
        "extends": "./.nsh/tsconfig.json",
        "compilerOptions": {
            "skipLibCheck": false,
            "resolveJsonModule": true,
            "allowImportingTsExtensions": true,
            "paths": {
                "nsh": ["./.nsh/types/nsh/index.d.ts"],
                "nsh/*": ["./.nsh/types/nsh/*.d.ts"],
                "*": ["./.nsh/types/*.d.ts"],
                "@maka-agent/plugin-sdk": [repo.join("packages/plugin-sdk/src/index.ts").canonicalize()?],
            }
        },
        "include": sources,
    });
    let mut config = serde_json::to_vec_pretty(&config)?;
    config.push(b'\n');
    write(&output.join("tsconfig.json"), &config)?;
    println!("{}", output.join("tsconfig.json").display());
    Ok(())
}

fn write(path: &Path, contents: &[u8]) -> Result<(), FileError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|source| FileError::new("create directory", parent, source))?;
    }
    fs::write(path, contents).map_err(|source| FileError::new("write", path, source))
}

#[derive(Debug)]
struct FileError {
    action: &'static str,
    path: PathBuf,
    source: io::Error,
}

impl FileError {
    fn new(action: &'static str, path: &Path, source: io::Error) -> Self {
        Self {
            action,
            path: path.to_path_buf(),
            source,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {}: {}",
            self.action,
            self.path.display(),
            self.source
        )
    }
}

impl Error for FileError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}
