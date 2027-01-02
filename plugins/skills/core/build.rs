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

use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

const GENERATIVE_UI_RESOURCES: &[&str] = &[
    "references/charts-and-overlays.md",
    "references/engineering-primitives.md",
    "references/forms-and-actions.md",
    "references/layout-and-data.md",
];
const DESIGN_RESOURCES: &[&str] = &[
    "decisions.json",
    "references/anti-patterns-and-verification.md",
    "references/components-and-runtime.md",
    "references/foundations-and-recipes.md",
    "references/task-patterns.md",
];
const AUTHORING_RESOURCES: &[&str] = &[
    "agents/openai.yaml",
    "assets/composer-ui/README.md",
    "assets/composer-ui/README.zh-CN.md",
    "assets/composer-ui/build.mjs",
    "assets/composer-ui/index.tsx",
    "assets/composer-ui/package.ts",
    "assets/starter/create.mjs",
    "assets/starter/host.mjs",
    "assets/starter/ui.tsx",
    "assets/starter/verify-host.py",
    "references/api-map.md",
    "references/models-and-execution.md",
    "references/native-rust.md",
    "references/product-sources.md",
    "references/quickstart.md",
    "references/runtime-ui.md",
    "references/state-and-authority.md",
    "references/ui-plugins.md",
    "references/testing-and-shipping.md",
    "references/tools-and-input.md",
];
const SDK_RESOURCES: &[&str] = &[
    "composer-view.ts",
    "configurations.ts",
    "contract-subset.ts",
    "contracts.ts",
    "decisions.ts",
    "generated/methods.ts",
    "generated/runtime.ts",
    "gpu.ts",
    "i18n.ts",
    "index.ts",
    "native.ts",
    "rtc.ts",
    "space-webview-bridge.ts",
    "space.ts",
    "stage.ts",
    "workbench-views.ts",
    "workbench.ts",
    "workspace-view.ts",
];
const SOURCE_RESOURCES: &[&str] = &[
    "plugins/application/gateway/package.ts",
    "plugins/application/notes/package.ts",
    "plugins/application/stage-browser/contract.ts",
    "plugins/application/stage-browser/package.ts",
    "plugins/shared/package.ts",
    "products/maka/bundle/src/composition.ts",
];

fn declared_file(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_owned();
    let mut components = Path::new(relative).components().peekable();
    while let Some(component) = components.next() {
        path.push(component);
        let kind = fs::symlink_metadata(&path)
            .expect("declared bundled skill input")
            .file_type();
        assert!(
            if components.peek().is_some() {
                kind.is_dir()
            } else {
                kind.is_file()
            },
            "declared bundled skills contain only regular files/directories, not symlinks: {}",
            path.display()
        );
    }
    println!("cargo:rerun-if-changed={}", path.display());
    path
}

fn collect_declared(
    root: &Path,
    resources: &[&str],
    prefix: &str,
    files: &mut BTreeMap<String, PathBuf>,
) {
    for relative in resources {
        let path = declared_file(root, relative);
        assert!(
            files.insert(format!("{prefix}{relative}"), path).is_none(),
            "duplicate bundled resource"
        );
    }
}

fn resolve_sdk_import(from_resource: &str, specifier: &str) -> String {
    let mut parts: Vec<&str> = from_resource
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect())
        .unwrap_or_default();
    for segment in specifier.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                assert!(
                    parts.pop().is_some(),
                    "relative SDK import escapes root: {from_resource} -> {specifier}"
                );
            }
            other => parts.push(other),
        }
    }
    let resolved = parts.join("/");
    if let Some(stem) = resolved.strip_suffix(".js") {
        format!("{stem}.ts")
    } else if resolved.ends_with(".ts") {
        resolved
    } else {
        format!("{resolved}.ts")
    }
}

enum TsToken<'a> {
    Ident(&'a str),
    Str(String),
    LParen,
    Other,
}

fn tokenize_ts(source: &str) -> Vec<TsToken<'_>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            let start = i;
            let mut value = String::new();
            let mut chunk_start = start;
            while i < bytes.len() && bytes[i] != quote {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    value.push_str(&source[chunk_start..i]);
                    i += 2;
                    chunk_start = i;
                } else {
                    i += 1;
                }
            }
            value.push_str(&source[chunk_start..i]);
            if i < bytes.len() {
                i += 1;
            }
            tokens.push(TsToken::Str(value));
            continue;
        }
        if b == b'`' {
            i += 1;
            let start = i;
            let mut has_interpolation = false;
            let mut value = String::new();
            let mut chunk_start = start;
            while i < bytes.len() && bytes[i] != b'`' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    value.push_str(&source[chunk_start..i]);
                    i += 2;
                    chunk_start = i;
                } else if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    has_interpolation = true;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            value.push_str(&source[chunk_start..i]);
            if i < bytes.len() {
                i += 1;
            }
            if has_interpolation {
                tokens.push(TsToken::Other);
            } else {
                tokens.push(TsToken::Str(value));
            }
            continue;
        }
        if b == b'(' {
            tokens.push(TsToken::LParen);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            tokens.push(TsToken::Ident(&source[start..i]));
            continue;
        }
        tokens.push(TsToken::Other);
        i += 1;
    }
    tokens
}

fn extract_relative_import_specifiers(source: &str) -> Vec<String> {
    let tokens = tokenize_ts(source);
    let mut specifiers = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let candidate = match (&tokens[i], tokens.get(i + 1), tokens.get(i + 2)) {
            (TsToken::Ident("from" | "import"), Some(TsToken::Str(s)), _) => {
                i += 2;
                Some(s.as_str())
            }
            (TsToken::Ident("import"), Some(TsToken::LParen), Some(TsToken::Str(s))) => {
                i += 3;
                Some(s.as_str())
            }
            _ => {
                i += 1;
                None
            }
        };
        if let Some(specifier) = candidate
            && (specifier.starts_with("./") || specifier.starts_with("../"))
        {
            specifiers.push(specifier.to_owned());
        }
    }
    specifiers
}

fn verify_sdk_imports(files: &BTreeMap<String, PathBuf>) {
    let mut missing = Vec::new();
    for (name, path) in files {
        if !name.starts_with("references/sdk/") || !name.ends_with(".ts") {
            continue;
        }
        let source = fs::read_to_string(path).expect("bundled SDK TypeScript file");
        for specifier in extract_relative_import_specifiers(&source) {
            let target = resolve_sdk_import(name, &specifier);
            if !files.contains_key(&target) {
                missing.push(format!("{name} -> {specifier} (expected {target})"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "bundled SDK resources contain dangling relative imports; add them to SDK_RESOURCES:\n  {}",
        missing.join("\n  ")
    );
}

// Contracts are one generated object in the SDK. Publish its members separately
// so every contract remains readable through the skill's 1 MiB resource bound.
fn split_contracts(files: &mut BTreeMap<String, PathBuf>) {
    let original = files
        .remove("references/sdk/contracts.ts")
        .expect("SDK contracts");
    println!("cargo:rerun-if-changed={}", original.display());
    let source = fs::read_to_string(original).unwrap();
    let mut members = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some(name) = line
            .strip_prefix("  ")
            .and_then(|line| line.strip_suffix(": {\n"))
            && !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            members.push((name.to_owned(), offset));
        }
        offset += line.len();
    }
    assert!(!members.is_empty(), "generated contract layout changed");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("authoring-sdk");
    fs::create_dir_all(out.join("contracts")).unwrap();
    let header = source.split("// Generated from").next().unwrap();
    let mut index = header.to_owned();
    for (at, (name, start)) in members.iter().enumerate() {
        let end = members
            .get(at + 1)
            .map(|(_, offset)| *offset)
            .unwrap_or_else(|| source.rfind("\n};").expect("contract object ending"));
        let entry = source[*start..end].trim();
        let body = entry
            .strip_prefix(&format!("{name}: "))
            .unwrap()
            .strip_suffix(',')
            .unwrap();
        let path = out.join("contracts").join(format!("{name}.ts"));
        fs::write(&path, format!("{header}import type {{ Contract }} from '../generated/runtime.js';\nexport const {name} = {body} satisfies Contract;\n")).unwrap();
        files.insert(format!("references/sdk/contracts/{name}.ts"), path);
        index.push_str(&format!(
            "import {{ {name} }} from './contracts/{name}.js';\n"
        ));
    }
    index.push_str(&format!(
        "export const contracts = {{ {} }};\n",
        members
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let path = out.join("contracts.ts");
    fs::write(&path, index).unwrap();
    files.insert("references/sdk/contracts.ts".into(), path);
}

fn build_design_index(root: &Path, files: &mut BTreeMap<String, PathBuf>) {
    let manifest_path = files
        .get("decisions.json")
        .expect("maka-design decisions.json");
    let raw = fs::read_to_string(manifest_path).expect("read maka-design decisions.json");
    let doc: serde_json::Value =
        serde_json::from_str(&raw).expect("parse maka-design decisions.json");
    assert_eq!(
        doc["schemaVersion"].as_u64(),
        Some(1),
        "maka-design decisions.json must declare schemaVersion: 1"
    );
    let decisions = doc["decisions"]
        .as_array()
        .expect("maka-design decisions array");
    assert!(
        !decisions.is_empty(),
        "maka-design decisions cannot be empty"
    );

    let mut index = String::from(
        "# Maka Design System — Generated Decision Index\n\n\
         Generated at build time from `decisions.json` (single source of truth). \
         Every decision ID links universal `rule` / optional `effect` semantics, code `signals`, \
         `skip` conditions, `@maka-agent/ui` exports, and Gallery scenario IDs.\n\n\
         ## Summary Table\n\n\
         | ID | Layer | Kind | Title | Reference | Gallery Scenarios |\n\
         | --- | --- | --- | --- | --- | --- |\n",
    );
    let mut details = String::from("\n## Decision Details\n");
    for entry in decisions {
        let id = entry["id"].as_str().expect("decision id");
        let layer = entry["layer"].as_str().expect("decision layer");
        let kind = entry["kind"].as_str().expect("decision kind");
        assert!(
            matches!(kind, "rule" | "effect"),
            "maka-design decision {id} has invalid kind {kind:?}"
        );
        let title = entry["title"].as_str().expect("decision title");
        let reference = entry["reference"].as_str().expect("decision reference");
        assert!(
            files.contains_key(reference),
            "maka-design decision {id} references undeclared file {reference:?} under {}",
            root.display()
        );
        let decision_text = entry["decision"].as_str().expect("decision text");
        let symptoms: Vec<&str> = entry["symptoms"]
            .as_array()
            .expect("symptoms")
            .iter()
            .map(|v| v.as_str().expect("symptom string"))
            .collect();
        let signals: Vec<&str> = entry["signals"]
            .as_array()
            .expect("signals")
            .iter()
            .map(|v| v.as_str().expect("signal string"))
            .collect();
        let skip: Vec<&str> = entry["skip"]
            .as_array()
            .expect("skip")
            .iter()
            .map(|v| v.as_str().expect("skip string"))
            .collect();
        let exports: Vec<&str> = entry["exports"]
            .as_array()
            .expect("exports")
            .iter()
            .map(|v| v.as_str().expect("export string"))
            .collect();
        let scenarios: Vec<&str> = entry["galleryScenarios"]
            .as_array()
            .expect("galleryScenarios")
            .iter()
            .map(|v| v.as_str().expect("scenario string"))
            .collect();
        let scenario_list = scenarios
            .iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let export_list = exports
            .iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let relative_link = reference.strip_prefix("references/").unwrap_or(reference);
        index.push_str(&format!(
            "| `{id}` | `{layer}` | `{kind}` | {title} | [{relative_link}]({relative_link}) | {scenario_list} |\n"
        ));
        details.push_str(&format!(
            "\n### `{id}` (`{kind}` · `{layer}`)\n\n\
             **{title}**\n\n\
             - **Decision**: {decision_text}\n\
             - **Symptoms**: {}\n\
             - **Code signals**: {}\n\
             - **Skip when**: {}\n\
             - **Public exports (`@maka-agent/ui`)**: {export_list}\n\
             - **Gallery scenarios**: {scenario_list}\n\
             - **Reference**: [{relative_link}]({relative_link})\n",
            symptoms.join("; "),
            signals.join("; "),
            skip.join("; "),
        ));
    }
    index.push_str(&details);
    let out_path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("design-decision-index.md");
    fs::write(&out_path, index).unwrap();
    files.insert("references/index.md".into(), out_path);
}

fn main() {
    let crate_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let repo = crate_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut source = String::from("const BUNDLED: &[Bundled] = &[\n");
    for (id, relative, resources) in [
        ("maka-design", "skills/maka-design", DESIGN_RESOURCES),
        (
            "maka-generative-ui",
            "skills/maka-generative-ui",
            GENERATIVE_UI_RESOURCES,
        ),
        ("maka-theme", "skills/maka-theme", &[][..]),
        (
            "maka-plugin-authoring",
            "skills/maka-plugin-authoring",
            AUTHORING_RESOURCES,
        ),
    ] {
        let root = repo.join(relative);
        let mut files = BTreeMap::new();
        collect_declared(&root, resources, "", &mut files);
        if id == "maka-design" {
            build_design_index(&root, &mut files);
        }
        if id == "maka-plugin-authoring" {
            let sdk = repo.join("packages/plugin-sdk/src");
            collect_declared(&sdk, SDK_RESOURCES, "references/sdk/", &mut files);
            split_contracts(&mut files);
            verify_sdk_imports(&files);
            collect_declared(repo, SOURCE_RESOURCES, "references/source/", &mut files);
            let mut index = String::from(
                "# Sources from this build\n\nRead a path with the skill resource reader. Paths under `references/source/` preserve checkout paths; SDK imports resolve to the existing `references/sdk/` resources.\n\n",
            );
            for (name, path) in &files {
                if name.starts_with("references/source/") {
                    index.push_str(&format!(
                        "- `{name}` ({} bytes)\n",
                        fs::metadata(path).unwrap().len()
                    ));
                }
            }
            let index_path =
                PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("authoring-source-index.md");
            fs::write(&index_path, index).unwrap();
            files.insert("references/source-index.md".into(), index_path);
        }
        let document = declared_file(&root, "SKILL.md");
        source.push_str(&format!(
            "Bundled {{ id: {id:?}, content: include_str!({:?}), files: &[\n",
            document.to_str().unwrap()
        ));
        for (i, (name, path)) in files.into_iter().enumerate() {
            let bytes = fs::read(&path).unwrap();
            let text = if std::str::from_utf8(&bytes).is_ok() {
                let digest = hex::encode(Sha256::digest(&bytes));
                let frame = output.join(format!("{id}-{i}.zst"));
                fs::write(&frame, zstd::bulk::compress(&bytes, 9).unwrap()).unwrap();
                format!(
                    "Some({{ static TEXT: EmbeddedText = EmbeddedText::new(include_bytes!({frame:?}), {hash:?}); &TEXT }})",
                    hash = format!("sha256:{digest}")
                )
            } else {
                "None".into()
            };
            source.push_str(&format!("({name:?}, {text}),\n"));
        }
        source.push_str("] },\n");
    }
    source.push_str("];\n");
    fs::write(output.join("bundled.rs"), source).unwrap();
}
