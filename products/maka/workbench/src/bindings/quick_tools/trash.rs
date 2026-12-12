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

//! Native reversible Trash operations for Applications and File Search.

#[cfg(target_os = "macos")]
use super::{LOCALIZED_NAME_CACHE, LocalizedNameCache, blocking, bundle_matches};
#[cfg(target_os = "macos")]
use std::path::{Component, Path, PathBuf};
#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
fn enclosing_app_bundle(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .filter(|ancestor| {
            ancestor
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        })
        .last()
        .map(Path::to_path_buf)
}

#[cfg(target_os = "macos")]
fn current_executable_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(std::fs::canonicalize(&exe).unwrap_or(exe))
}

#[cfg(target_os = "macos")]
fn current_app_bundle() -> Option<PathBuf> {
    let exe = current_executable_path()?;
    enclosing_app_bundle(&exe)
}

#[cfg(target_os = "macos")]
fn removable_application_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::home_dir() {
        roots.push(home.join("Applications"));
    }
    roots
}

// Check raw segments directly because Path::components() silently strips interior "." segments.
#[cfg(target_os = "macos")]
fn has_traversal_components(raw: &str, path: &Path) -> bool {
    raw.split(['/', '\\'])
        .any(|segment| segment == "." || segment == "..")
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
}

#[cfg(target_os = "macos")]
fn has_trailing_separator(raw: &str) -> bool {
    raw.ends_with('/') || raw.ends_with('\\')
}

#[cfg(target_os = "macos")]
fn path_starts_with(candidate: &Path, prefix: &Path) -> bool {
    let mut cand_iter = candidate.components();
    for pref_comp in prefix.components() {
        let Some(cand_comp) = cand_iter.next() else {
            return false;
        };
        let cand_s = cand_comp.as_os_str().to_string_lossy();
        let pref_s = pref_comp.as_os_str().to_string_lossy();
        if !cand_s.eq_ignore_ascii_case(&pref_s) {
            return false;
        }
    }
    true
}

#[cfg(target_os = "macos")]
fn paths_equal(a: &Path, b: &Path) -> bool {
    path_starts_with(a, b) && path_starts_with(b, a)
}

#[cfg(target_os = "macos")]
fn has_nested_app_ancestor(parent: &Path, root: &Path) -> bool {
    parent
        .components()
        .skip(root.components().count())
        .any(|component| {
            Path::new(component.as_os_str())
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        })
}

#[cfg(target_os = "macos")]
pub(super) struct RemovableAppPolicy {
    allowed_roots: Vec<PathBuf>,
    self_app: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl RemovableAppPolicy {
    pub(super) fn new(roots: &[PathBuf], self_app: Option<&Path>) -> Self {
        let allowed_roots = roots
            .iter()
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .collect();
        let self_app = self_app
            .map(|bundle| std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf()));
        Self {
            allowed_roots,
            self_app,
        }
    }

    pub(super) fn default_system() -> Self {
        let roots = removable_application_roots();
        let self_app = current_app_bundle();
        Self::new(&roots, self_app.as_deref())
    }

    pub(super) fn is_removable_collected(&self, path: &Path, canonical: &Path) -> bool {
        if !path.is_absolute()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return false;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
        let Some(canonical_parent) = canonical.parent() else {
            return false;
        };
        let Some(matched_root) = self
            .allowed_roots
            .iter()
            .find(|root| path_starts_with(canonical_parent, root))
        else {
            return false;
        };
        if has_nested_app_ancestor(canonical_parent, matched_root) {
            return false;
        }
        if let Some(self_bundle) = self.self_app.as_deref()
            && (path_starts_with(canonical, self_bundle)
                || path_starts_with(self_bundle, canonical))
        {
            return false;
        }
        true
    }

    fn validate_path(&self, raw: &str) -> Result<PathBuf, String> {
        // Reject trailing separators before symlink_metadata because POSIX lstat follows a
        // symlink when a trailing '/' is present.
        if raw.is_empty() || raw.contains('\0') || has_trailing_separator(raw) {
            return Err("Invalid application path.".into());
        }
        let path = Path::new(raw);
        if !path.is_absolute() || has_traversal_components(raw, path) {
            return Err("Invalid application path.".into());
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return Err("Target is not an application bundle.".into());
        }
        let meta =
            std::fs::symlink_metadata(path).map_err(|_| "Application not found.".to_owned())?;
        if meta.file_type().is_symlink() {
            return Err("Symbolic links cannot be moved to Trash from Applications.".into());
        }
        if !meta.is_dir() {
            return Err("Target is not an application bundle.".into());
        }
        let parent = path.parent().ok_or("Invalid application path.")?;
        let file_name = path.file_name().ok_or("Invalid application path.")?;
        let canonical_parent = std::fs::canonicalize(parent)
            .map_err(|_| "Application folder not found.".to_owned())?;
        let matched_root = self
            .allowed_roots
            .iter()
            .find(|root| path_starts_with(&canonical_parent, root))
            .ok_or_else(|| {
                "Only applications in /Applications or ~/Applications can be moved to Trash."
                    .to_owned()
            })?;
        if has_nested_app_ancestor(&canonical_parent, matched_root) {
            return Err("Embedded helper applications cannot be moved to Trash directly.".into());
        }
        let joined = canonical_parent.join(file_name);
        let joined_meta =
            std::fs::symlink_metadata(&joined).map_err(|_| "Application not found.".to_owned())?;
        if joined_meta.file_type().is_symlink() {
            return Err("Symbolic links cannot be moved to Trash from Applications.".into());
        }
        if !joined_meta.is_dir() {
            return Err("Target is not an application bundle.".into());
        }
        let canonical_target =
            std::fs::canonicalize(&joined).map_err(|_| "Application not found.".to_owned())?;
        if !path_starts_with(&canonical_target, matched_root) {
            return Err(
                "Only applications in /Applications or ~/Applications can be moved to Trash."
                    .to_owned(),
            );
        }
        if let Some(self_bundle) = self.self_app.as_deref()
            && (path_starts_with(&canonical_target, self_bundle)
                || path_starts_with(self_bundle, &canonical_target))
        {
            return Err("Maka cannot move itself to Trash.".into());
        }
        Ok(canonical_target)
    }
}

#[cfg(target_os = "macos")]
struct FileTrashPolicy {
    protected_exact_and_ancestors: Vec<PathBuf>,
    protected_direct_children_of: Vec<PathBuf>,
    self_app: Option<PathBuf>,
    self_exe: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl FileTrashPolicy {
    fn push_with_canonical(list: &mut Vec<PathBuf>, path: PathBuf) {
        if let Ok(canonical) = std::fs::canonicalize(&path)
            && canonical != path
        {
            list.push(canonical);
        }
        list.push(path);
    }

    fn system() -> Self {
        let mut protected_exact_and_ancestors = Vec::new();
        let mut protected_direct_children_of = Vec::new();

        for dir in ["/", "/Volumes"] {
            Self::push_with_canonical(&mut protected_exact_and_ancestors, PathBuf::from(dir));
        }
        Self::push_with_canonical(&mut protected_direct_children_of, PathBuf::from("/Volumes"));
        if let Some(home) = std::env::home_dir() {
            Self::push_with_canonical(&mut protected_exact_and_ancestors, home);
        }

        Self {
            protected_exact_and_ancestors,
            protected_direct_children_of,
            self_app: current_app_bundle(),
            self_exe: current_executable_path(),
        }
    }

    fn validate_path(&self, raw: &str) -> Result<PathBuf, String> {
        // Reject trailing separators so root paths and symlink-trailing-slash forms cannot bypass lstat.
        if raw.is_empty() || raw.contains('\0') || has_trailing_separator(raw) {
            return Err("Invalid file path.".into());
        }
        let path = Path::new(raw);
        if !path.is_absolute() || has_traversal_components(raw, path) {
            return Err("Invalid file path.".into());
        }
        let parent = path
            .parent()
            .ok_or("Root directories cannot be moved to Trash.")?;
        let file_name = path
            .file_name()
            .ok_or("Root directories cannot be moved to Trash.")?;
        // Use symlink_metadata without following the final link so trashing a symlink only removes
        // the link itself rather than resolving and deleting its target.
        std::fs::symlink_metadata(path).map_err(|_| "File or folder not found.".to_owned())?;
        let canonical_parent =
            std::fs::canonicalize(parent).map_err(|_| "Parent folder not found.".to_owned())?;
        let resolved_target = canonical_parent.join(file_name);
        std::fs::symlink_metadata(&resolved_target)
            .map_err(|_| "File or folder not found.".to_owned())?;

        for candidate in [path, resolved_target.as_path()] {
            for protected in &self.protected_exact_and_ancestors {
                if path_starts_with(protected, candidate) {
                    return Err("This protected folder cannot be moved to Trash.".into());
                }
            }
            for container in &self.protected_direct_children_of {
                if candidate
                    .parent()
                    .is_some_and(|candidate_parent| paths_equal(candidate_parent, container))
                {
                    return Err("Mounted volumes cannot be moved to Trash.".into());
                }
            }
            if let Some(self_bundle) = self.self_app.as_deref()
                && (path_starts_with(candidate, self_bundle)
                    || path_starts_with(self_bundle, candidate))
            {
                return Err("Maka cannot move itself to Trash.".into());
            }
            if let Some(self_exe) = self.self_exe.as_deref()
                && (path_starts_with(candidate, self_exe) || path_starts_with(self_exe, candidate))
            {
                return Err("Maka cannot move itself to Trash.".into());
            }
        }
        Ok(resolved_target)
    }
}

#[cfg(target_os = "macos")]
fn canonical_macos_app_bundle(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return None;
    }
    Some(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

#[cfg(target_os = "macos")]
fn format_macos_trash_error(error: &objc2_foundation::NSError) -> String {
    let domain = error.domain().to_string();
    let code = error.code();
    let is_permission_denied = (domain == "NSCocoaErrorDomain" && matches!(code, 257 | 513))
        || (domain == "NSPOSIXErrorDomain" && matches!(code, 1 | 13));
    if is_permission_denied {
        return "Permission denied. Move this item to Trash in Finder if administrator privileges are required."
            .to_owned();
    }
    error.localizedDescription().to_string()
}

#[cfg(target_os = "macos")]
fn move_path_to_system_trash(path: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let meta = std::fs::symlink_metadata(path)
        .map_err(|error| format!("Could not access path: {error}"))?;
    let path_str = path
        .to_str()
        .ok_or_else(|| "Path contains invalid UTF-8.".to_owned())?;
    objc2::rc::autoreleasepool(|_| {
        let is_dir = !meta.file_type().is_symlink() && meta.is_dir();
        let url = NSURL::fileURLWithPath_isDirectory_relativeToURL(
            &NSString::from_str(path_str),
            is_dir,
            None,
        );
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| format_macos_trash_error(&error))
    })
}

#[cfg(target_os = "macos")]
fn terminate_running_instances_before_trash(target: &Path) -> Result<(), String> {
    objc2::rc::autoreleasepool(|_| {
        let running: Vec<_> = objc2_app_kit::NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| !app.isTerminated() && bundle_matches(app, target))
            .collect();
        if running.is_empty() {
            return Ok(());
        }
        let self_pid = std::process::id();
        if running
            .iter()
            .any(|app| app.processIdentifier() as u32 == self_pid)
        {
            return Err("Maka cannot move itself to Trash.".into());
        }
        // Only send graceful terminate() — never forceTerminate() — so unsaved documents are never lost.
        for app in &running {
            if !app.terminate() {
                return Err("Quit the application before moving it to Trash.".into());
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while running.iter().any(|app| !app.isTerminated()) {
            if std::time::Instant::now() >= deadline {
                return Err(
                    "Application is still running. Quit it and check for unsaved documents before moving it to Trash."
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn trash_application_with(
    raw: &str,
    policy: &RemovableAppPolicy,
    cache: &std::sync::Mutex<LocalizedNameCache>,
    before_trash: impl FnOnce(&Path) -> Result<(), String>,
    trash_fn: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let target = policy.validate_path(raw)?;
    before_trash(&target)?;
    trash_fn(&target)?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .remove(&target);
    super::super::file_search::forget_path(Path::new(raw));
    super::super::file_search::forget_path(&target);
    Ok(target)
}

#[cfg(target_os = "macos")]
fn trash_local_path_with(
    raw: &str,
    policy: &FileTrashPolicy,
    cache: &std::sync::Mutex<LocalizedNameCache>,
    before_trash: impl FnOnce(&Path) -> Result<(), String>,
    trash_fn: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let target = policy.validate_path(raw)?;
    let canonical_app = canonical_macos_app_bundle(&target);
    before_trash(canonical_app.as_deref().unwrap_or(&target))?;
    trash_fn(&target)?;
    super::super::file_search::forget_path(Path::new(raw));
    super::super::file_search::forget_path(&target);
    if let Some(app_path) = canonical_app {
        super::super::file_search::forget_path(&app_path);
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .remove(&app_path);
    }
    Ok(target)
}

#[cfg(target_os = "macos")]
pub(super) async fn trash_application(path: String) -> Result<(), String> {
    blocking(move || {
        let policy = RemovableAppPolicy::default_system();
        trash_application_with(
            &path,
            &policy,
            &LOCALIZED_NAME_CACHE,
            terminate_running_instances_before_trash,
            move_path_to_system_trash,
        )
        .map(|_| ())
    })
    .await?
}

pub async fn trash_local_path(path: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        blocking(move || {
            let policy = FileTrashPolicy::system();
            trash_local_path_with(
                &path,
                &policy,
                &LOCALIZED_NAME_CACHE,
                |target| {
                    if canonical_macos_app_bundle(target).is_some() {
                        terminate_running_instances_before_trash(target)?;
                    }
                    Ok(())
                },
                move_path_to_system_trash,
            )
            .map(|_| ())
        })
        .await?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err("Moving items to Trash requires macOS.".into())
    }
}

#[cfg(all(target_os = "macos", test))]
mod tests {
    use super::*;
    use crate::bindings::quick_tools::installed_applications_in_roots_cached;
    use objc2_foundation::{NSArray, NSString};
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn application_trash_allowlist_guards_symlinks_nested_bundles_and_self() {
        let temp = tempfile::tempdir().unwrap();
        let apps = temp.path().join("Applications");
        let user_apps = temp.path().join("Home/Applications");
        let system_apps = temp.path().join("System/Applications");
        let outside = temp.path().join("Outside");
        let foo_app = apps.join("Foo.app");
        let nested_helper = foo_app.join("Contents/Helpers/Helper.app");
        let user_app = user_apps.join("UserTool.app");
        let maka_app = apps.join("Maka.app");
        let system_app = system_apps.join("Calculator.app");
        let outside_app = outside.join("Escape.app");

        for dir in [
            &nested_helper,
            &user_app,
            &maka_app,
            &system_app,
            &outside_app,
        ] {
            fs::create_dir_all(dir).unwrap();
        }

        let outside_symlink = apps.join("LinkToOutside.app");
        symlink(&outside_app, &outside_symlink).unwrap();
        let dir_escape = apps.join("EscapeDir");
        symlink(&outside, &dir_escape).unwrap();

        let policy = RemovableAppPolicy::new(&[apps.clone(), user_apps.clone()], Some(&maka_app));

        assert!(policy.is_removable_collected(&foo_app, &fs::canonicalize(&foo_app).unwrap()));
        assert!(policy.is_removable_collected(&user_app, &fs::canonicalize(&user_app).unwrap()));
        assert!(!policy.is_removable_collected(&maka_app, &fs::canonicalize(&maka_app).unwrap()));
        assert!(
            !policy.is_removable_collected(&system_app, &fs::canonicalize(&system_app).unwrap())
        );
        assert!(
            !policy
                .is_removable_collected(&outside_symlink, &fs::canonicalize(&outside_app).unwrap())
        );
        assert!(
            !policy
                .is_removable_collected(&nested_helper, &fs::canonicalize(&nested_helper).unwrap())
        );
        assert_eq!(
            enclosing_app_bundle(
                &maka_app.join("Contents/Helpers/Helper.app/Contents/MacOS/helper")
            ),
            Some(maka_app.clone())
        );

        let trailing_symlink = format!("{}/", outside_symlink.display());
        let traversal = format!("{}/../System/Applications/Calculator.app", apps.display());
        let escape_child = dir_escape.join("Escape.app");
        for rejected in [
            trailing_symlink.as_str(),
            traversal.as_str(),
            outside_symlink.to_str().unwrap(),
            escape_child.to_str().unwrap(),
            nested_helper.to_str().unwrap(),
            system_app.to_str().unwrap(),
            maka_app.to_str().unwrap(),
        ] {
            assert!(
                policy.validate_path(rejected).is_err(),
                "expected application path to be rejected: {rejected}"
            );
        }
    }

    #[test]
    fn application_trash_aborts_when_running_and_evicts_localized_cache() {
        let temp = tempfile::tempdir().unwrap();
        let apps = temp.path().join("Applications");
        let fake_trash = temp.path().join("Trash");
        let demo_app = apps.join("Demo.app");
        let maka_app = apps.join("Maka.app");
        for dir in [&demo_app, &maka_app, &fake_trash] {
            fs::create_dir_all(dir).unwrap();
        }

        let en = NSArray::from_retained_slice(&[NSString::from_str("en-US")]);
        let cache = std::sync::Mutex::new(LocalizedNameCache::default());
        let policy = RemovableAppPolicy::new(std::slice::from_ref(&apps), Some(&maka_app));

        let listed =
            installed_applications_in_roots_cached(&[(apps.clone(), 1)], &[], &policy, &en, &cache);
        assert!(
            listed
                .iter()
                .find(|app| app.path == demo_app.to_string_lossy())
                .unwrap()
                .removable
        );
        assert!(
            !listed
                .iter()
                .find(|app| app.path == maka_app.to_string_lossy())
                .unwrap()
                .removable
        );

        let canonical_demo = fs::canonicalize(&demo_app).unwrap();
        let mut trash_called = false;
        assert!(
            trash_application_with(
                demo_app.to_str().unwrap(),
                &policy,
                &cache,
                |_| Err("Application is still running.".into()),
                |_| {
                    trash_called = true;
                    Ok(())
                },
            )
            .is_err()
        );
        assert!(!trash_called);
        assert!(cache.lock().unwrap().entries.contains_key(&canonical_demo));

        trash_application_with(
            demo_app.to_str().unwrap(),
            &policy,
            &cache,
            |_| Ok(()),
            |target| fs::rename(target, fake_trash.join("Demo.app")).map_err(|e| e.to_string()),
        )
        .unwrap();
        assert!(!demo_app.exists());
        assert!(!cache.lock().unwrap().entries.contains_key(&canonical_demo));
    }

    #[test]
    fn file_trash_preserves_symlink_targets_allows_cloud_drives_and_blocks_protected_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fake_home = root.join("Users/alice");
        let cloud_file = fake_home.join("Library/CloudStorage/GoogleDrive/report.pdf");
        let icloud_file = fake_home.join("Library/Mobile Documents/com~apple~CloudDocs/notes.txt");
        let docs = fake_home.join("Documents");
        let fake_volumes = root.join("Volumes");
        let external_mount = fake_volumes.join("ExternalDrive");
        let external_file = external_mount.join("archive.zip");
        let maka_app = root.join("Applications/Maka.app");
        let maka_inner = maka_app.join("Contents/MacOS/maka");
        let mixed_app = docs.join("MixedCase.app");

        for dir in [
            cloud_file.parent().unwrap(),
            icloud_file.parent().unwrap(),
            &docs,
            &external_mount,
            maka_inner.parent().unwrap(),
            &mixed_app,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        for file in [&cloud_file, &icloud_file, &external_file, &maka_inner] {
            fs::write(file, b"data").unwrap();
        }

        let target_dir = root.join("ImportantTarget");
        fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("keep.txt");
        fs::write(&target_file, b"keep").unwrap();
        let link = docs.join("link-to-target");
        symlink(&target_dir, &link).unwrap();

        let policy = FileTrashPolicy {
            protected_exact_and_ancestors: vec![
                root.clone(),
                fake_home.clone(),
                fake_volumes.clone(),
            ],
            protected_direct_children_of: vec![fake_volumes.clone()],
            self_app: Some(maka_app.clone()),
            self_exe: Some(maka_inner.clone()),
        };

        assert_eq!(
            policy.validate_path(cloud_file.to_str().unwrap()).unwrap(),
            cloud_file
        );
        assert_eq!(
            policy.validate_path(icloud_file.to_str().unwrap()).unwrap(),
            icloud_file
        );
        assert_eq!(
            policy
                .validate_path(external_file.to_str().unwrap())
                .unwrap(),
            external_file
        );

        let cache = std::sync::Mutex::new(LocalizedNameCache::default());
        let mut trashed = Vec::new();
        trash_local_path_with(
            link.to_str().unwrap(),
            &policy,
            &cache,
            |_| Ok(()),
            |p| {
                trashed.push(p.to_path_buf());
                fs::remove_file(p).map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!(trashed, vec![link.clone()]);
        assert!(!link.exists());
        assert!(target_file.exists());

        let canonical_mixed = fs::canonicalize(&mixed_app).unwrap();
        let en = NSArray::from_retained_slice(&[NSString::from_str("en-US")]);
        let app_policy = RemovableAppPolicy::new(std::slice::from_ref(&docs), None);
        let _ = installed_applications_in_roots_cached(
            &[(docs.clone(), 1)],
            &[],
            &app_policy,
            &en,
            &cache,
        );
        assert!(cache.lock().unwrap().entries.contains_key(&canonical_mixed));
        let lower_mixed = docs.join("mixedcase.app");
        let mut observed_before = None;
        trash_local_path_with(
            lower_mixed.to_str().unwrap(),
            &policy,
            &cache,
            |p| {
                observed_before = Some(p.to_path_buf());
                Ok(())
            },
            |p| fs::remove_dir_all(p).map_err(|e| e.to_string()),
        )
        .unwrap();
        assert_eq!(observed_before.as_deref(), Some(canonical_mixed.as_path()));
        assert!(!cache.lock().unwrap().entries.contains_key(&canonical_mixed));

        let trailing_link = format!("{}/", target_dir.display());
        let traversal = format!("{}/../Documents", docs.display());
        for rejected in [
            "/",
            trailing_link.as_str(),
            traversal.as_str(),
            fake_home.to_str().unwrap(),
            fake_volumes.to_str().unwrap(),
            external_mount.to_str().unwrap(),
            maka_app.to_str().unwrap(),
            maka_inner.to_str().unwrap(),
        ] {
            assert!(
                policy.validate_path(rejected).is_err(),
                "expected file path to be rejected: {rejected}"
            );
        }

        let sys_policy = FileTrashPolicy::system();
        assert!(sys_policy.validate_path("/").is_err());
        if let Some(home) = std::env::home_dir() {
            assert!(sys_policy.validate_path(home.to_str().unwrap()).is_err());
        }
    }
}
