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

//! Generates or checks the TypeScript project for the real workbench and UI plugin sources.
//!
//! Use `--write` to refresh the checked-in declarations under `products/maka/workbench`,
//! `--check` to verify they match current NSH and Host bindings, or pass a fresh OUTPUT_DIR.

use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fmt, fs, io,
    path::{Path, PathBuf},
};

const USAGE: &str = "usage: cargo run -p maka-workbench --example ui_types -- (--write | --check | OUTPUT_DIR)\n\
  --write     Refresh products/maka/workbench/.nsh and products/maka/workbench/tsconfig.json\n\
  --check     Verify checked-in workbench UI declarations match current Rust bindings\n\
  OUTPUT_DIR  Write a fresh standalone project to a non-existent directory";
const SOURCES: &[&str] = &[
    "products/maka/mobile-core/app/Entry.tsx",
    "products/maka/mobile-core/app/native.d.ts",
    "products/maka/web-nsh/App.tsx",
    "products/maka/workbench/app/Bootstrap.tsx",
    "products/maka/workbench/app/ComputerPermissionSetupEntry.tsx",
    "products/maka/workbench/app/StartupProgressEntry.tsx",
    "products/maka/workbench/app/App.tsx",
    "products/maka/workbench/app/CapabilityRequest.tsx",
    "products/maka/workbench/tests/fixtures/csv-table-viewer.tsx",
    "products/maka/workbench/tests/fixtures/docx-document-viewer.tsx",
    "products/maka/workbench/tests/fixtures/spreadsheet-viewer.tsx",
    "products/maka/workbench/tests/fixtures/room-split.tsx",
    "products/maka/workbench/tests/fixtures/room-space-escape.tsx",
    "products/maka/workbench/tests/fixtures/room-switch-perf.tsx",
    "products/maka/workbench/tests/fixtures/pdf-viewer.tsx",
    "products/maka/workbench/tests/fixtures/room-composer-delivery.tsx",
    "products/maka/workbench/tests/fixtures/dictation-polish-undo.tsx",
    "products/maka/workbench/tests/fixtures/dictation-settings-page.tsx",
    "products/maka/workbench/tests/fixtures/hold-dictation.tsx",
    "products/maka/workbench/tests/fixtures/inline-dictation.tsx",
    "products/maka/workbench/tests/fixtures/local-day-clock.tsx",
    "products/maka/workbench/tests/fixtures/reply-footer-timestamp.tsx",
    "products/maka/workbench/tests/fixtures/selection-context-copy.tsx",
    "products/maka/workbench/tests/fixtures/model-select.tsx",
    "products/maka/workbench/tests/fixtures/permission-settings-copy-path.tsx",
    "products/maka/workbench/tests/fixtures/channels-settings-hub.tsx",
    "products/maka/workbench/tests/fixtures/quick-fallbacks.tsx",
    "products/maka/workbench/tests/fixtures/quick-launcher-split-layout.tsx",
    "products/maka/workbench/tests/fixtures/quick-note-preview/index.tsx",
    "products/maka/workbench/tests/fixtures/quick-settings.tsx",
    "products/maka/workbench/tests/fixtures/quick-tool-registry.tsx",
    "products/maka/workbench/tests/fixtures/settings-journal.tsx",
    "products/maka/workbench/tests/fixtures/frontend-list-parse.tsx",
    "products/maka/workbench/tests/fixtures/terminal-sidebar.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-add-project.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-hover-peek.tsx",
    "products/maka/workbench/tests/fixtures/sidebar-row-stability.tsx",
    "products/maka/workbench/tests/fixtures/unread-sync.tsx",
    "products/maka/workbench/tests/fixtures/rich-input-height.tsx",
    "products/maka/workbench/tests/fixtures/composer-selection.tsx",
    "packages/maka-ui/src/gallery/entry.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-patterns.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr5-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr6-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr7-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr8-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr9/maka-ui-pr9-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-pr15/maka-ui-pr15-migration.tsx",
    "products/maka/workbench/tests/fixtures/maka-ui-provider.tsx",
    "products/maka/workbench/tests/fixtures/prompt-dialogs.tsx",
    "products/maka/workbench/tests/fixtures/interaction-question-stepper.tsx",
    "products/maka/workbench/tests/fixtures/role-select.tsx",
    "products/maka/workbench/tests/fixtures/storage-search-anchors.tsx",
    "products/maka/workbench/tests/fixtures/spec-statusline-layout.tsx",
    "products/maka/workbench/tests/fixtures/session-inspector-changes.tsx",
    "products/maka/workbench/tests/fixtures/quick-tool-rows.tsx",
    "products/maka/workbench/tests/fixtures/whats-new.tsx",
    "products/maka/workbench/tests/fixtures/plugin-error-escape-hatch.tsx",
    "products/maka/workbench/tests/fixtures/baka-choice-pill.tsx",
    "products/maka/workbench/tests/fixtures/baka-workbench.tsx",
    "products/maka/workbench/tests/fixtures/memory-tool-cards.tsx",
    "products/maka/workbench/tests/fixtures/runtime-snapshot-tool-cards.tsx",
    "products/maka/workbench/tests/fixtures/composer-todo-bar.tsx",
    "products/maka/workbench/tests/fixtures/baka-root-quick-terminal.tsx",
    "products/maka/workbench/tests/fixtures/panel-toggle-symmetry.tsx",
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
    let Some(arg) = args.next() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into());
    };
    if args.next().is_some() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into());
    }
    if arg == "--help" || arg == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let workbench = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = workbench.join("../../..");
    if arg == "--write" || arg == "--check" {
        for name in SOURCES {
            let path = repo.join(name);
            if !path.is_file() {
                return Err(FileError::new(
                    "resolve source",
                    &path,
                    io::Error::new(io::ErrorKind::NotFound, "source file not found"),
                )
                .into());
            }
        }
        let include: Vec<String> = SOURCES
            .iter()
            .map(|name| format!("../../../{name}"))
            .collect();
        let expected = build_project_files(
            "../../../packages/plugin-sdk/src/index.ts",
            "../../../packages/maka-ui/src/index.ts",
            "../../../packages/maka-ui/src/tokens/index.ts",
            &include,
        )?;
        if arg == "--write" {
            let nsh_dir = workbench.join(".nsh");
            if nsh_dir.exists() {
                fs::remove_dir_all(&nsh_dir)
                    .map_err(|source| FileError::new("clean .nsh directory", &nsh_dir, source))?;
            }
            for (rel, contents) in &expected {
                write(&workbench.join(rel), contents)?;
            }
            println!("{}", workbench.join("tsconfig.json").display());
            return Ok(());
        }
        verify_project_files(workbench, &expected)?;
        println!(
            "Workbench UI declarations are up to date ({} files).",
            expected.len()
        );
        return Ok(());
    }

    let output = PathBuf::from(arg);
    let sources = SOURCES
        .iter()
        .map(|name| {
            let path = repo.join(name);
            path.canonicalize()
                .map_err(|source| FileError::new("resolve source", &path, source))?
                .into_os_string()
                .into_string()
                .map_err(|_| {
                    FileError::new(
                        "resolve source",
                        &path,
                        io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 source path"),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let canonical_entry = |rel: &str, label: &'static str| -> Result<String, Box<dyn Error>> {
        let path = repo.join(rel);
        Ok(path
            .canonicalize()
            .map_err(|source| FileError::new(label, &path, source))?
            .into_os_string()
            .into_string()
            .map_err(|_| {
                FileError::new(
                    label,
                    &path,
                    io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 entry path"),
                )
            })?)
    };
    let sdk_path = canonical_entry("packages/plugin-sdk/src/index.ts", "resolve plugin-sdk")?;
    let ui_path = canonical_entry("packages/maka-ui/src/index.ts", "resolve maka-ui")?;
    let ui_tokens_path = canonical_entry(
        "packages/maka-ui/src/tokens/index.ts",
        "resolve maka-ui tokens",
    )?;
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|source| FileError::new("create parent", parent, source))?;
    }
    // A fresh tree prevents stale declarations from participating in the check.
    fs::create_dir(&output)
        .map_err(|source| FileError::new("create fresh output", &output, source))?;

    let files = build_project_files(&sdk_path, &ui_path, &ui_tokens_path, &sources)?;
    for (rel, contents) in &files {
        write(&output.join(rel), contents)?;
    }
    println!("{}", output.join("tsconfig.json").display());
    Ok(())
}

fn build_project_files(
    plugin_sdk_entry: &str,
    ui_entry: &str,
    ui_tokens_entry: &str,
    sources: &[String],
) -> Result<BTreeMap<String, Vec<u8>>, Box<dyn Error>> {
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

    let mut files = BTreeMap::new();
    for (name, contents) in definitions {
        files.insert(
            format!(".nsh/types/{name}"),
            normalize_generated_text(&contents),
        );
    }
    files.insert(
        ".nsh/tsconfig.json".to_owned(),
        normalize_generated_text(nsh_bundler::TSCONFIG_BASE),
    );
    files.insert(
        "tsconfig.json".to_owned(),
        render_tsconfig(plugin_sdk_entry, ui_entry, ui_tokens_entry, sources)?,
    );
    Ok(files)
}

fn render_tsconfig(
    plugin_sdk_entry: &str,
    ui_entry: &str,
    ui_tokens_entry: &str,
    sources: &[String],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"extends\": \"./.nsh/tsconfig.json\",\n");
    out.push_str("  \"compilerOptions\": {\n");
    out.push_str("    \"skipLibCheck\": false,\n");
    out.push_str("    \"resolveJsonModule\": true,\n");
    out.push_str("    \"allowImportingTsExtensions\": true,\n");
    out.push_str("    \"paths\": {\n");
    out.push_str("      \"nsh\": [\"./.nsh/types/nsh/index.d.ts\"],\n");
    out.push_str("      \"nsh/*\": [\"./.nsh/types/nsh/*.d.ts\"],\n");
    out.push_str("      \"*\": [\"./.nsh/types/*.d.ts\"],\n");
    out.push_str(&format!(
        "      \"@maka-agent/plugin-sdk\": [{}],\n",
        serde_json::to_string(plugin_sdk_entry)?
    ));
    out.push_str(&format!(
        "      \"@maka-agent/ui\": [{}],\n",
        serde_json::to_string(ui_entry)?
    ));
    out.push_str(&format!(
        "      \"@maka-agent/ui/tokens\": [{}]\n",
        serde_json::to_string(ui_tokens_entry)?
    ));
    out.push_str("    }\n");
    out.push_str("  },\n");
    out.push_str("  \"include\": [\n");
    for (index, source) in sources.iter().enumerate() {
        let comma = if index + 1 < sources.len() { "," } else { "" };
        out.push_str(&format!(
            "    {}{}\n",
            serde_json::to_string(source)?,
            comma
        ));
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    Ok(out.into_bytes())
}

fn verify_project_files(
    workbench: &Path,
    expected: &BTreeMap<String, Vec<u8>>,
) -> Result<(), Box<dyn Error>> {
    let mut drifted = Vec::new();
    for (rel, want) in expected {
        let path = workbench.join(rel);
        match fs::read(&path) {
            Ok(actual) if actual == *want => {}
            Ok(_) => drifted.push(format!("modified: {rel}")),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                drifted.push(format!("missing: {rel}"));
            }
            Err(err) => return Err(FileError::new("read generated file", &path, err).into()),
        }
    }
    let nsh_dir = workbench.join(".nsh");
    if nsh_dir.exists() {
        let mut actual_nsh = Vec::new();
        collect_files(&nsh_dir, workbench, &mut actual_nsh)?;
        for rel in actual_nsh {
            if !expected.contains_key(&rel) {
                drifted.push(format!("unexpected: {rel}"));
            }
        }
    }
    if !drifted.is_empty() {
        return Err(io::Error::other(format!(
            "Checked-in workbench UI TypeScript declarations are out of date ({}):\n  {}\nRun: cargo run --locked -p maka-workbench --example ui_types -- --write",
            drifted.len(),
            drifted.join("\n  ")
        ))
        .into());
    }
    Ok(())
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<String>) -> Result<(), FileError> {
    let entries =
        fs::read_dir(dir).map_err(|source| FileError::new("read directory", dir, source))?;
    for entry in entries {
        let entry = entry.map_err(|source| FileError::new("read directory entry", dir, source))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|_| {
                    FileError::new(
                        "strip prefix",
                        &path,
                        io::Error::other("path outside workbench root"),
                    )
                })?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

fn normalize_generated_text(contents: &str) -> Vec<u8> {
    let mut lines: Vec<&str> = contents
        .lines()
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out.into_bytes()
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
