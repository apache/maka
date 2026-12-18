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

use nsh_core::element::description::SetDescription;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Clone, Deserialize, Serialize)]
pub struct CompiledUi {
    pub module: PathBuf,
    pub assets: Vec<Asset>,
    pub inputs: Vec<PathBuf>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Asset {
    pub path: String,
    pub file: PathBuf,
}

#[derive(Deserialize, Serialize)]
struct Cache {
    entry: PathBuf,
    output: PathBuf,
    configuration: Option<PathBuf>,
    asset_root: Option<PathBuf>,
    #[serde(default)]
    include_locales: bool,
    compiler: String,
    inputs: BTreeMap<PathBuf, String>,
    outputs: BTreeMap<PathBuf, String>,
    manifest: CompiledUi,
}

/// Use only for the UI tool or Cargo build script, never the complete product executable.
pub fn compiler_identity() -> Result<String> {
    let path = std::env::current_exe()?;
    let metadata = fs::metadata(&path)?;
    // Cargo recreates these local compiler artifacts when their code or dependencies change.
    Ok(format!(
        "{path:?}:{}:{:?}",
        metadata.len(),
        metadata.modified()?
    ))
}

/// Compile a plugin UI chunk (loaded into a root VM that already registered nsh:i18n).
pub fn compile_cached(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    compiler: &str,
) -> Result<CompiledUi> {
    compile_cached_with_locales(entry, output, asset_root, compiler, false)
}

/// Compile a standalone root UI surface (such as Bootstrap or PermissionSetup),
/// optionally embedding all locales from locales.manifest.json into nsh:i18n.
pub fn compile_cached_with_locales(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    compiler: &str,
    include_locales: bool,
) -> Result<CompiledUi> {
    compile_cached_impl(
        entry,
        output,
        asset_root,
        compiler,
        include_locales,
        Vec::new(),
    )
}

/// Additional native modules must be linked into the caller so its compiler
/// identity also covers their registration and JSX contracts.
pub fn compile_cached_with_modules(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    compiler: &str,
    modules: Vec<SetDescription>,
) -> Result<CompiledUi> {
    compile_cached_impl(entry, output, asset_root, compiler, false, modules)
}

fn compile_cached_impl(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    compiler: &str,
    include_locales: bool,
    modules: Vec<SetDescription>,
) -> Result<CompiledUi> {
    let entry = fs::canonicalize(entry)?;
    let output = std::path::absolute(output)?;
    let asset_root = asset_root.map(fs::canonicalize).transpose()?;
    let record = output.join("cache.json");
    if let Some(bytes) = read_optional(&record)? {
        match serde_json::from_slice::<Cache>(&bytes) {
            Ok(cache)
                if cache.entry == entry
                    && cache.output == output
                    && cache.asset_root == asset_root
                    && cache.include_locales == include_locales
                    && cache.configuration == configuration(&entry)
                    && cache.compiler == compiler
                    && matches_files(&cache.inputs)?
                    && matches_files(&cache.outputs)? =>
            {
                return Ok(cache.manifest);
            }
            Ok(_) => {}
            Err(error) => eprintln!("rebuilding UI cache {}: {error}", record.display()),
        }
    }
    let started = SystemTime::now();
    let manifest = compile_ui(
        &entry,
        &output,
        asset_root.as_deref(),
        include_locales,
        modules,
    )?;
    let inputs = fingerprint(&manifest.inputs)?;
    let outputs = fingerprint(
        &std::iter::once(manifest.module.clone())
            .chain(manifest.assets.iter().map(|asset| asset.file.clone()))
            .chain(std::iter::once(output.join("manifest.json")))
            .collect::<Vec<_>>(),
    )?;
    // Inputs written during compilation may not match the bytes read by the bundler.
    if manifest.inputs.iter().try_fold(true, |stable, input| {
        Ok::<_, io::Error>(stable && fs::metadata(input)?.modified()? <= started)
    })? {
        write_if_changed(
            &record,
            &serde_json::to_vec(&Cache {
                configuration: configuration(&entry),
                asset_root,
                include_locales,
                entry,
                output,
                compiler: compiler.into(),
                inputs,
                outputs,
                manifest: manifest.clone(),
            })?,
        )?;
    } else if record.exists() {
        fs::remove_file(record)?;
    }
    Ok(manifest)
}

/// Compile and stage a plugin's NSH module and assets without a persistent input cache.
pub fn compile(entry: &Path, output: &Path, asset_root: Option<&Path>) -> Result<CompiledUi> {
    compile_with_locales(entry, output, asset_root, false)
}

pub fn compile_with_locales(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    include_locales: bool,
) -> Result<CompiledUi> {
    compile_ui(entry, output, asset_root, include_locales, Vec::new())
}

fn compile_ui(
    entry: &Path,
    output: &Path,
    asset_root: Option<&Path>,
    include_locales: bool,
    modules: Vec<SetDescription>,
) -> Result<CompiledUi> {
    let entry = fs::canonicalize(entry)?;
    let output = std::path::absolute(output)?;
    let mut host = nsh_core::element::Registry::ui_set("maka/host");
    host.native_values(&[
        "host",
        "AttachmentPicker",
        "ComposerInput",
        "LiveImage",
        "MarkdownFileEditor",
        "TerminalGrid",
        "TerminalView",
        "UploadIntake",
        "iosAttachments",
        "workbenchLocales",
    ]);
    let base = nsh_base::registry();
    let ui_sets = base
        .sets()
        .into_iter()
        .map(Into::into)
        .chain(std::iter::once(host.into()))
        .chain(modules)
        .collect();
    let (manifest_path, locales) = if include_locales {
        bundled_locales(&entry)?
    } else {
        (None, None)
    };
    let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: entry.clone(),
        minify: false,
        split: false,
        ui_sets,
        asset_root_from: asset_root.map(Path::to_path_buf),
        locales,
        ..Default::default()
    })?;
    fs::create_dir_all(&output)?;
    let module = output.join("bundle.js");
    write_if_changed(&module, bundled.code.as_bytes())?;
    let mut assets = Vec::with_capacity(bundled.assets.len());
    for (index, asset) in bundled.assets.iter().enumerate() {
        let file = output.join("assets").join(index.to_string());
        write_if_changed(&file, &fs::read(bundled.asset_root.join(asset))?)?;
        assets.push(Asset {
            path: asset
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            file,
        });
    }
    let asset_directory = output.join("assets");
    if asset_directory.exists() {
        for entry in fs::read_dir(asset_directory)? {
            let path = entry?.path();
            if !assets.iter().any(|asset| asset.file == path) {
                fs::remove_file(path)?;
            }
        }
    }
    let mut inputs = bundled.watch_files;
    inputs.push(entry.clone());
    if let Some(configuration) = configuration(&entry) {
        inputs.push(configuration);
    }
    if let Some(manifest_path) = manifest_path {
        inputs.push(manifest_path);
    }
    let package_manifests: Vec<PathBuf> = inputs
        .iter()
        .filter_map(|path| nearest_package_manifest(path))
        .collect();
    inputs.extend(package_manifests);
    inputs.sort();
    inputs.dedup();
    let manifest = CompiledUi {
        module,
        assets,
        inputs,
    };
    write_if_changed(
        &output.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(manifest)
}

pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if read_optional(path)?.as_deref() != Some(bytes) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn bundled_locales(entry: &Path) -> Result<(Option<PathBuf>, Option<Vec<String>>)> {
    #[derive(Deserialize)]
    struct LocaleManifest {
        locales: Vec<LocaleManifestEntry>,
    }
    #[derive(Deserialize)]
    struct LocaleManifestEntry {
        tag: String,
    }
    let Some(path) = entry
        .ancestors()
        .map(|dir| dir.join("locales.manifest.json"))
        .find(|candidate| candidate.is_file())
    else {
        return Ok((None, None));
    };
    let manifest: LocaleManifest = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let tags = manifest.locales.into_iter().map(|l| l.tag).collect();
    Ok((Some(fs::canonicalize(path)?), Some(tags)))
}

fn configuration(entry: &Path) -> Option<PathBuf> {
    let directory = entry.parent().expect("canonical entry parent");
    let configuration = directory.join("nsh.json");
    if configuration.is_file() {
        return Some(configuration);
    }
    // An app's own entry stops discovery before an enclosing app's config.
    if fs::read_dir(directory).is_ok_and(|entries| {
        entries.filter_map(std::result::Result::ok).any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("App.tsx"))
        })
    }) {
        return None;
    }
    directory
        .ancestors()
        .skip(1)
        .map(|parent| parent.join("nsh.json"))
        .find(|path| path.is_file())
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn fingerprint(paths: &[PathBuf]) -> io::Result<BTreeMap<PathBuf, String>> {
    paths
        .iter()
        .map(|path| Ok((path.clone(), digest(&fs::read(path)?))))
        .collect()
}

fn matches_files(expected: &BTreeMap<PathBuf, String>) -> io::Result<bool> {
    for (path, expected) in expected {
        if read_optional(path)?.is_none_or(|bytes| digest(&bytes) != *expected) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn nearest_package_manifest(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors().skip(1) {
        let manifest = ancestor.join("package.json");
        if manifest.is_file() {
            return Some(manifest);
        }
    }
    None
}
