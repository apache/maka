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

//! On-demand filename catalog. Each directory is listed again only when its mtime changes.
use nsh_core::prelude::*;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[cfg(not(windows))]
const PERSONAL: &[&str] = &[
    "Downloads",
    "Desktop",
    "Documents",
    "Pictures",
    "Music",
    "Movies",
];

#[cfg(not(windows))]
pub(super) fn personal_folders() -> Vec<String> {
    PERSONAL
        .iter()
        .map(|name| format!("~/{name}"))
        .chain(std::iter::once("~".into()))
        .collect()
}

#[cfg(windows)]
pub(super) fn personal_folders() -> Vec<String> {
    [
        dirs::download_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::picture_dir(),
        dirs::audio_dir(),
        dirs::video_dir(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path| path.into_os_string().into_string().ok())
    .collect()
}

#[derive(Clone, JsObject)]
pub struct ScopeStatus {
    pub root: String,
    pub state: String,
}
#[derive(Clone, JsObject)]
pub struct SearchResult {
    pub paths: Vec<String>,
    pub scopes: Vec<ScopeStatus>,
    pub volumes: Vec<String>,
}

struct Entry {
    name: String,
    lower: String,
    directory: bool,
}
struct Listing {
    modified: Option<SystemTime>,
    entries: Vec<Entry>,
    partial: bool,
}
#[derive(Default)]
struct Catalog {
    dirs: HashMap<PathBuf, Arc<Listing>>,
    checked: Option<Instant>,
    running: bool,
    state: &'static str,
}
#[derive(Default)]
struct Scope {
    independent: Vec<PathBuf>,
    catalog: Mutex<Catalog>,
    cancelled: AtomicBool,
}
static SCOPES: LazyLock<Mutex<HashMap<String, Arc<Scope>>>> = LazyLock::new(Default::default);

fn excluded_directory(_parent: &Path, name: &str) -> bool {
    const COMMON: &[&str] = &["node_modules", "target", "Caches", "__pycache__"];
    #[cfg(windows)]
    return COMMON
        .iter()
        .chain(&["AppData", "$RECYCLE.BIN", "System Volume Information"])
        .any(|excluded| name.eq_ignore_ascii_case(excluded))
        || (_parent.parent().is_none()
            && [
                "Windows",
                "ProgramData",
                "Program Files",
                "Program Files (x86)",
            ]
            .iter()
            .any(|excluded| name.eq_ignore_ascii_case(excluded)));
    #[cfg(not(windows))]
    COMMON.contains(&name)
}

fn directory_metadata(dir: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(dir)?;
    // On Windows is_symlink checks the name-surrogate tag (including junctions),
    // not the reparse attribute also used by OneDrive placeholders.
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::other("Not scanning a link or non-directory"));
    }
    Ok(meta)
}

fn read_listing(
    dir: &Path,
    independent: &[PathBuf],
    modified: Option<SystemTime>,
) -> io::Result<Listing> {
    let mut entries = Vec::new();
    let mut partial = false;
    for item in fs::read_dir(dir)? {
        let item = match item {
            Ok(item) => item,
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                partial = true;
                continue;
            }
            Err(err) => return Err(err),
        };
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || (!independent.is_empty() && independent.contains(&item.path()))
        {
            continue;
        }
        let directory = match item.file_type() {
            Ok(kind) if kind.is_symlink() => continue,
            Ok(kind) => kind.is_dir(),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                partial = true;
                continue;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        if directory && excluded_directory(dir, &name) {
            continue;
        }
        entries.push(Entry {
            lower: name.to_lowercase(),
            directory: directory
                && (cfg!(windows)
                    || ![".app", ".photoslibrary", ".bundle", ".framework"]
                        .iter()
                        .any(|suffix| name.ends_with(suffix))),
            name,
        });
    }
    Ok(Listing {
        modified,
        entries,
        partial,
    })
}

fn failure(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::PermissionDenied => "denied",
        io::ErrorKind::NotFound => "missing",
        _ => "unavailable",
    }
}

fn scan(scope: &Scope, root: &Path) {
    let mut pending = VecDeque::from([root.to_owned()]);
    let mut visited = std::collections::HashSet::new();
    let mut state = "ready";
    while let Some(dir) = pending.pop_front() {
        if scope.cancelled.load(Ordering::Relaxed) {
            return;
        }
        let old = scope.catalog.lock().unwrap().dirs.get(&dir).cloned();
        let result = directory_metadata(&dir).and_then(|meta| {
            let modified = meta.modified().ok();
            if let Some(old) =
                old.filter(|old| !old.partial && modified.is_some() && modified == old.modified)
            {
                return Ok(old);
            }
            read_listing(&dir, &scope.independent, modified).map(Arc::new)
        });
        match result {
            Ok(list) => {
                if list.partial {
                    state = "partial";
                }
                for entry in &list.entries {
                    if entry.directory {
                        pending.push_back(dir.join(&entry.name));
                    }
                }
                visited.insert(dir.clone());
                scope.catalog.lock().unwrap().dirs.insert(dir, list);
            }
            Err(err) if dir == root => {
                state = failure(&err);
                break;
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => state = "partial",
            Err(_) => {}
        }
    }
    let mut catalog = scope.catalog.lock().unwrap();
    catalog.dirs.retain(|dir, _| visited.contains(dir));
    catalog.checked = Some(Instant::now());
    catalog.state = state;
    catalog.running = false;
}

fn expand(raw: &str, home: &Path) -> Option<PathBuf> {
    if raw == "~" {
        return Some(home.to_owned());
    }
    #[cfg(windows)]
    if let Some(path) = raw.strip_prefix(r"~\") {
        return Some(home.join(path));
    }
    if let Some(path) = raw.strip_prefix("~/") {
        return Some(home.join(path));
    }
    Path::new(raw).is_absolute().then(|| PathBuf::from(raw))
}

fn home_exclusions(home: &Path, roots: &[String]) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        // Only skip selected nested scopes. Known folders can be redirected
        // below OneDrive, and a home-only scan must still include them.
        let mut nested: Vec<_> = roots
            .iter()
            .filter_map(|r| expand(r, home))
            .filter(|r| r != home && r.starts_with(home))
            .collect();
        nested.sort();
        nested.dedup();
        nested
    }
    #[cfg(not(windows))]
    {
        let _ = roots;
        PERSONAL
            .iter()
            .chain(&["Library"])
            .map(|name| home.join(name))
            .collect()
    }
}

fn collect(query: String, roots: Vec<String>) -> Result<SearchResult, String> {
    let home = std::env::home_dir().ok_or("Home folder unavailable")?;
    let needle = query.trim().to_lowercase();
    let mut matches = BTreeSet::new();
    let mut scopes = Vec::new();
    let active = {
        let mut active = SCOPES.lock().unwrap();
        active.retain(|key, scope| {
            let keep = roots.contains(key);
            if !keep {
                scope.cancelled.store(true, Ordering::Relaxed);
            }
            keep
        });
        let independent = home_exclusions(&home, &roots);
        roots
            .into_iter()
            .map(|root| {
                let entry = active.entry(root.clone()).or_default();
                let excluded = if expand(&root, &home).as_ref() == Some(&home) {
                    independent.as_slice()
                } else {
                    &[]
                };
                if entry.independent != excluded {
                    entry.cancelled.store(true, Ordering::Relaxed);
                    *entry = Arc::new(Scope {
                        independent: excluded.to_vec(),
                        ..Scope::default()
                    });
                }
                let scope = entry.clone();
                (root, scope)
            })
            .collect::<Vec<_>>()
    };
    for (key, scope) in active {
        let Some(root) = expand(&key, &home) else {
            continue;
        };
        let meta = directory_metadata(&root);
        let mut catalog = scope.catalog.lock().unwrap();
        if let Err(err) = meta {
            catalog.dirs.clear();
            catalog.checked = None;
            scopes.push(ScopeStatus {
                root: key,
                state: failure(&err).into(),
            });
            continue;
        }
        let changed = catalog
            .dirs
            .get(&root)
            .is_some_and(|d| meta.as_ref().ok().and_then(|m| m.modified().ok()) != d.modified);
        if !catalog.running
            && (changed
                || catalog
                    .checked
                    .is_none_or(|at| at.elapsed() >= Duration::from_secs(30)))
        {
            catalog.running = true;
            let worker = scope.clone();
            let root = root.clone();
            std::thread::spawn(move || scan(&worker, &root));
        }
        let state = if catalog.running {
            "indexing"
        } else {
            catalog.state
        };
        scopes.push(ScopeStatus {
            root: key,
            state: state.into(),
        });
        if needle.is_empty() {
            continue;
        }
        let listings: Vec<_> = catalog
            .dirs
            .iter()
            .map(|(dir, list)| (dir.clone(), list.clone()))
            .collect();
        drop(catalog);
        for (dir, list) in listings {
            for item in &list.entries {
                if !item.lower.contains(&needle) {
                    continue;
                }
                let rank = if item.lower == needle {
                    0
                } else if item.lower.starts_with(&needle) {
                    1
                } else {
                    2
                };
                let path = dir.join(&item.name);
                let score = (rank, item.lower.as_str(), &path);
                if matches.len() >= 6
                    && matches
                        .last()
                        .is_some_and(|(r, n, p): &(u8, String, PathBuf)| {
                            (*r, n.as_str(), p) <= score
                        })
                {
                    continue;
                }
                if path.symlink_metadata().is_err() {
                    continue;
                }
                matches.insert((rank, item.lower.clone(), path));
                if matches.len() > 6 {
                    matches.pop_last();
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    let volumes = {
        let mut volumes = Vec::new();
        if let Ok(entries) = fs::read_dir("/Volumes") {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    volumes.push(entry.path().to_string_lossy().into_owned());
                }
            }
        }
        volumes.sort();
        volumes
    };
    #[cfg(not(target_os = "macos"))]
    let volumes = Vec::new();
    Ok(SearchResult {
        paths: matches
            .into_iter()
            .map(|(_, _, p)| p.to_string_lossy().into_owned())
            .collect(),
        scopes,
        volumes,
    })
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn forget_path(path: &Path) {
    let scopes: Vec<Arc<Scope>> = {
        let active = SCOPES.lock().unwrap();
        active.values().cloned().collect()
    };
    let parent = path.parent();
    let file_name = path.file_name().and_then(|name| name.to_str());
    for scope in scopes {
        let mut catalog = scope.catalog.lock().unwrap();
        catalog
            .dirs
            .retain(|dir, _| dir != path && !dir.starts_with(path));
        if let (Some(parent), Some(file_name)) = (parent, file_name)
            && let Some(listing) = catalog.dirs.get_mut(parent)
            && listing.entries.iter().any(|entry| entry.name == file_name)
        {
            let entries = listing
                .entries
                .iter()
                .filter(|entry| entry.name != file_name)
                .map(|entry| Entry {
                    name: entry.name.clone(),
                    lower: entry.lower.clone(),
                    directory: entry.directory,
                })
                .collect();
            *listing = Arc::new(Listing {
                modified: listing.modified,
                entries,
                partial: listing.partial,
            });
        }
    }
}

pub async fn search(query: String, roots: Vec<String>) -> Result<SearchResult, String> {
    tokio::task::spawn_blocking(move || collect(query, roots))
        .await
        .map_err(|err| err.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(query: &str, roots: &[String]) -> SearchResult {
        let start = Instant::now();
        loop {
            let result = collect(query.into(), roots.to_vec()).unwrap();
            if !result.scopes.iter().any(|scope| scope.state == "indexing") {
                return result;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn scoped_catalog_matches_nested_names_and_handles_volume_reconnects() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Drive");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        for name in ["周报.pdf", "旧周报.txt", ".周报"] {
            fs::write(nested.join(name), []).unwrap();
        }
        let hidden = root.join(".archive");
        fs::create_dir(&hidden).unwrap();
        fs::write(hidden.join("周报"), []).unwrap();
        let key = root.to_string_lossy().into_owned();
        let roots = vec![key.clone(), nested.to_string_lossy().into_owned()];
        let found = settled("周", &roots);
        assert_eq!(
            found.paths,
            ["周报.pdf", "旧周报.txt"].map(|n| nested.join(n).to_string_lossy().into_owned())
        );
        assert_eq!(
            settled("周", &[hidden.to_string_lossy().into_owned()])
                .paths
                .len(),
            1
        );
        assert!(settled("周", &[]).paths.is_empty());
        let away = temp.path().join("unmounted");
        fs::rename(&root, &away).unwrap();
        let missing = settled("周", std::slice::from_ref(&key));
        assert_eq!(missing.scopes[0].state, "missing");
        assert!(missing.paths.is_empty());
        fs::rename(away, &root).unwrap();
        assert_eq!(settled("周", std::slice::from_ref(&key)).paths.len(), 2);
        fs::write(root.join("Report.PDF"), []).unwrap();
        assert_eq!(settled("port", std::slice::from_ref(&key)).paths.len(), 1);

        let trashed_file = nested.join("周报.pdf");
        fs::remove_file(&trashed_file).unwrap();
        forget_path(&trashed_file);
        assert_eq!(
            settled("周", std::slice::from_ref(&key)).paths,
            vec![nested.join("旧周报.txt").to_string_lossy().into_owned()]
        );
        fs::remove_dir_all(&nested).unwrap();
        forget_path(&nested);
        assert!(settled("周", &[key]).paths.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn system_directories_excluded_only_at_drive_root() {
        for name in [
            "WINDOWS",
            "ProgramData",
            "Program Files",
            "Program Files (x86)",
        ] {
            assert!(excluded_directory(Path::new(r"C:\"), name));
            assert!(!excluded_directory(Path::new(r"C:\Projects"), name));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_scopes_skip_private_directories_and_junctions_even_on_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Documents");
        fs::create_dir(&root).unwrap();
        assert_eq!(expand(r"~\Documents", temp.path()), Some(root.clone()));
        for name in [
            "appdata",
            "$Recycle.Bin",
            "System Volume Information",
            "NODE_MODULES",
        ] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let child = root.join("资料");
        fs::create_dir(&child).unwrap();
        let scope = Scope::default();
        scan(&scope, &root);
        let first = scope.catalog.lock().unwrap().dirs[&root].clone();
        assert_eq!(first.entries.len(), 1);
        scan(&scope, &root);
        assert!(Arc::ptr_eq(
            &first,
            &scope.catalog.lock().unwrap().dirs[&root]
        ));

        fs::remove_dir(&child).unwrap();
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&child)
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        assert!(directory_metadata(&child).is_err());
        scan(&scope, &root);
        assert_eq!(scope.catalog.lock().unwrap().dirs.len(), 1);
        fs::remove_dir(child).unwrap();
    }

    #[test]
    fn redirected_known_folder_is_excluded_at_its_actual_parent() {
        let temp = tempfile::tempdir().unwrap();
        let cloud = temp.path().join("OneDrive");
        let redirected = cloud.join("Work docs");
        fs::create_dir_all(&redirected).unwrap();
        fs::create_dir(temp.path().join("Work docs")).unwrap();
        let independent = [redirected];
        #[cfg(windows)]
        {
            assert!(home_exclusions(temp.path(), &[]).is_empty());
            assert_eq!(
                home_exclusions(temp.path(), &[independent[0].display().to_string()]),
                independent
            );
        }
        assert_eq!(
            read_listing(temp.path(), &independent, None)
                .unwrap()
                .entries
                .len(),
            2
        );
        assert!(
            read_listing(&cloud, &independent, None)
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn home_remainder_excludes_independently_selectable_and_private_folders() {
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "Downloads",
            "Desktop",
            "Documents",
            "Library",
            ".hidden",
            "Projects",
        ] {
            fs::create_dir(temp.path().join(name)).unwrap();
        }
        let independent =
            ["Downloads", "Desktop", "Documents", "Library"].map(|s| temp.path().join(s));
        let list = read_listing(temp.path(), &independent, None).unwrap();
        assert_eq!(
            list.entries.iter().map(|e| &e.name).collect::<Vec<_>>(),
            ["Projects"]
        );
    }
}
