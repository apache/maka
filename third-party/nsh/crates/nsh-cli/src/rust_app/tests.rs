#[test]
fn an_android_library_builds_the_requested_abis_or_every_abi() {
    // An explicit request wins outright: no prebuilt lib/ listing
    // (missing, or holding other ABIs) is consulted.
    assert_eq!(
        super::RustApp::listed_abis(&["x86_64".to_string()]),
        ["x86_64"]
    );
    // No request names every ABI there is.
    assert_eq!(
        super::RustApp::listed_abis(&[]),
        crate::android::ABIS
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
    );
}

/// Parallel `nsh test` runs describing one app (#5950): a peer's Cargo
/// relinks the describing program (removes it, then links the new
/// one) while this run stamps and runs it. Holding the describe lock
/// on both sides, this run never finds it missing; without it, it does.
#[test]
fn the_describe_lock_keeps_a_peers_relink_out_of_a_run() {
    fn race(locked: bool) -> usize {
        let dir =
            std::env::temp_dir().join(format!("nsh-describe-lock-{}-{locked}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("deps")).unwrap();
        let (built, program) = (dir.join("deps/describe"), dir.join("describe"));
        std::fs::write(&built, "program").unwrap();
        std::fs::hard_link(&built, &program).unwrap();
        let lock = dir.join(super::DESCRIBE_LOCK);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let peer = {
            let (lock, built, program, stop) =
                (lock.clone(), built.clone(), program.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _held = locked.then(|| super::lock_file(&lock).unwrap());
                    // Cargo's uplift: remove, then link the new one.
                    std::fs::remove_file(&program).unwrap();
                    std::thread::yield_now();
                    std::fs::hard_link(&built, &program).unwrap();
                }
            })
        };
        let mut missing = 0;
        for _ in 0..5000 {
            let _held = locked.then(|| super::lock_file(&lock).unwrap());
            if super::stamp(&program).is_err() || std::fs::read(&program).is_err() {
                missing += 1;
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        peer.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        missing
    }
    // Windows refuses to remove a file open for reading: no race to
    // show there without the lock.
    if cfg!(unix) {
        assert!(
            race(false) > 0,
            "the unlocked race should show the missing program"
        );
    }
    assert_eq!(race(true), 0);
}

#[test]
fn only_a_new_workspace_starts_from_the_app_lock() {
    use std::fs;

    let dir = std::env::temp_dir().join(format!("nsh-app-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let app = dir.join("app");
    let entry = app.join("App.tsx");
    fs::create_dir_all(&app).unwrap();
    fs::write(&entry, "").unwrap();
    // The nshm taken by path has a lock of its own, which is not used while
    // `"rust"` lists crates, even when those have none to share.
    fs::write(
        app.join("nsh.json"),
        r#"{"rust":["../a","../b"],"dependencies":{"probe-native":{"path":"ext/probe-native"}}}"#,
    )
    .unwrap();
    let nshm = app.join("ext/probe-native");
    write_nshm(&nshm, "probe-native");
    fs::write(nshm.join("Cargo.lock"), "version = 4\n").unwrap();
    // From a checkout: with nsh from crates.io, making the workspace resolves
    // its lock there ([`crate::nsh_lock::share_release`]).
    write_crate(&dir.join("nsh/crates/nsh-core"), "nsh-core", "", "");
    fs::write(
        dir.join("nsh/Cargo.toml"),
        format!(
            "[workspace]\nmembers = [\"crates/nsh-core\"]\n\n[workspace.package]\nversion = \"{}\"\n",
            super::VERSION
        ),
    )
    .unwrap();
    let nsh = "nsh-core = { path = \"../nsh/crates/nsh-core\" }\n";
    write_crate(&dir.join("a"), "a", "", nsh);
    write_crate(&dir.join("b"), "b", "", "");
    let generate = || {
        super::of(&entry, false, None)
            .unwrap()
            .unwrap()
            .workspace
            .join("Cargo.lock")
    };

    // No root lock to inherit, then two crates with separate locks.
    super::seed_lock(&app, &dir).unwrap();
    assert!(!app.join("Cargo.lock").exists());
    assert!(!generate().exists());
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nexclude = [\"app\"]\nresolver = \"3\"\n",
    )
    .unwrap();
    let generated = generate();
    let source = dir.join("Cargo.lock");
    let initial = fs::read(&source).unwrap();
    assert_eq!(fs::read(&generated).unwrap(), initial);

    // A later app change must not discard the runner's own resolution.
    let runner = "version = 4\n\n[[package]]\nname = \"runner\"\nversion = \"0.1.0\"\n";
    fs::write(&generated, runner).unwrap();
    assert_eq!(fs::read(&source).unwrap(), initial);
    let deps = format!("{nsh}b = {{ path = \"../b\" }}\n");
    write_crate(&dir.join("a"), "a", "", &deps);
    assert_eq!(fs::read_to_string(generate()).unwrap(), runner);
    assert_ne!(fs::read(&source).unwrap(), initial);
    fs::remove_dir_all(dir).unwrap();
}

/// The crate of an nshm `package`, written to `dir`.
fn write_nshm(dir: &Path, package: &str) -> AppCrate {
    let lib = format!("#[native_module(\"{package}\")]\npub fn register() {{}}\n");
    write_crate(dir, package, &lib, "");
    AppCrate::new(package.into(), dir.to_owned())
}

#[test]
fn a_new_workspace_starts_from_the_lock_of_a_path_nshm() {
    use std::fs;

    let dir = std::env::temp_dir().join(format!("nsh-path-nshm-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let nshm = dir.join("ext/probe-native");
    write_nshm(&nshm, "probe-native");
    let entry = dir.join("App.tsx");
    fs::write(&entry, "").unwrap();
    fs::write(
        dir.join("nsh.json"),
        r#"{"dependencies":{"probe-native":{"path":"ext/probe-native"}}}"#,
    )
    .unwrap();
    // With this nsh's `nsh-core` locked, making the workspace runs no Cargo
    // that would complete the lock from crates.io
    // ([`crate::nsh_lock::share_release`]).
    let locked = format!(
        "version = 4\n\n[[package]]\nname = \"nsh-core\"\nversion = \"{}\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
         [[package]]\nname = \"probe-native\"\nversion = \"0.1.0\"\n",
        super::VERSION
    );
    fs::write(nshm.join("Cargo.lock"), &locked).unwrap();
    let generate = || {
        let app = super::of(&entry, false, None).unwrap().unwrap();
        fs::read_to_string(app.workspace.join("Cargo.lock")).unwrap()
    };
    assert_eq!(generate(), locked);

    // A later change of the nshm's leaves the runner's own resolution.
    let changed = locked.replace("0.1.0", "0.2.0");
    fs::write(nshm.join("Cargo.lock"), &changed).unwrap();
    assert_eq!(generate(), locked);
    assert_eq!(
        fs::read_to_string(nshm.join("Cargo.lock")).unwrap(),
        changed
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn path_nshm_share_a_lock_only_from_one_workspace() {
    use std::fs;

    let dir = std::env::temp_dir().join(format!("nsh-path-nshm-root-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // As Cargo names it: macOS' temporary directory is a link.
    let dir = dunce::canonicalize(&dir).unwrap();
    let installed = dir.join("nshms");
    let a = write_nshm(&dir.join("ext/a"), "a");
    let b = write_nshm(&dir.join("ext/b"), "b");
    let fetched = write_nshm(&installed.join("fetched/1.0.0"), "fetched");
    let root = |crates: &[&AppCrate]| {
        let crates: Vec<AppCrate> = crates.iter().map(|c| AppCrate::clone(c)).collect();
        super::path_nshm_root(&crates, Some(&installed))
    };
    let lock = |of: &AppCrate, text: &str| fs::write(of.dir.join("Cargo.lock"), text).unwrap();

    // Without a lock there is nothing to start from, and none is written.
    assert_eq!(root(&[&a]).unwrap(), None);
    assert!(!a.dir.join("Cargo.lock").exists());

    // One nshm by path, whatever is installed beside it.
    for krate in [&a, &b, &fetched] {
        lock(krate, "version = 4\n");
    }
    assert_eq!(root(&[&fetched]).unwrap(), None);
    assert_eq!(root(&[&fetched, &a]).unwrap().as_ref(), Some(&a.dir));
    // Two with a lock each.
    assert_eq!(root(&[&a, &b]).unwrap(), None);
    // A lock Cargo cannot read is not copied.
    lock(&a, "<<<<<<< HEAD\nversion = 4\n");
    assert!(root(&[&a]).is_err());

    // Two in one Cargo workspace.
    fs::write(
        dir.join("ext/Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
    )
    .unwrap();
    fs::write(dir.join("ext/Cargo.lock"), "version = 4\n").unwrap();
    assert_eq!(root(&[&a, &b]).unwrap(), Some(dir.join("ext")));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_unreadable_config_is_an_error() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-unreadable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, "").unwrap();
    std::fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
    let error = super::of(&entry, false, None).unwrap_err();
    assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
    let error = super::runner_only(&entry).unwrap_err();
    assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn retargeted_dependency_keeps_library_name() {
    let dep = serde_json::json!({
        "name": "nsh-platform-android", "req": "^0.8", "rename": null,
        "source": "registry+https://github.com/rust-lang/crates.io-index",
        "uses_default_features": false, "optional": false, "features": [],
    });
    let line = super::retargeted_dependency(&dep, &super::Nsh::Registry, None);
    assert!(!line.contains("package"), "{line}");
    assert!(line.contains("default-features = false"), "{line}");
    let renamed = serde_json::json!({
        "name": "serde", "req": "^1", "rename": "serde1",
        "uses_default_features": true, "optional": false, "features": [],
    });
    let line = super::retargeted_dependency(&renamed, &super::Nsh::Registry, None);
    assert!(line.contains("package = \"serde\""), "{line}");
}

/// An executable is moved aside to the first free `.old<n>` name, older
/// copies go, and a failed build puts it back.
#[test]
fn executables_move_aside_and_back() {
    use super::{move_aside, put_back};
    let dir = std::env::temp_dir().join(format!("nsh-move-aside-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("host.exe");
    std::fs::write(&exe, "new").unwrap();
    std::fs::write(dir.join("host.old0.exe"), "older").unwrap();
    std::fs::write(dir.join("host.older.exe"), "not ours").unwrap();

    let old = move_aside(&exe).unwrap();
    assert_eq!(old, dir.join("host.old0.exe"));
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "new");
    assert!(!exe.exists());
    assert!(dir.join("host.older.exe").exists());

    put_back(&[(exe.clone(), old.clone())]);
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
    assert!(!old.exists());
    // Nothing to move.
    assert_eq!(move_aside(&dir.join("missing.exe")), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows lets a running executable be moved aside, which it does not
/// let be replaced: a new build can be written while the old one runs.
#[cfg(windows)]
#[test]
fn a_running_executable_moves_aside() {
    use super::move_aside;
    let dir = std::env::temp_dir().join(format!("nsh-move-running-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let system = std::env::var_os("SystemRoot")
        .map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from);
    let exe = dir.join("pinger.exe");
    std::fs::copy(system.join("System32").join("PING.EXE"), &exe).unwrap();
    let mut child = std::process::Command::new(&exe)
        .args(["-n", "10", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        std::fs::remove_file(&exe).is_err(),
        "a running executable cannot be deleted"
    );
    let old = move_aside(&exe).expect("moved aside while running");
    std::fs::write(&exe, "new build").unwrap();
    assert!(child.try_wait().unwrap().is_none(), "the old one runs on");
    let _ = child.kill();
    let _ = child.wait();
    assert!(old.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An app's runner builds for size the crates nsh's own release
/// runners do: the list follows nsh's `Cargo.toml`.
#[test]
fn runner_profile_optimizes_for_size_what_nsh_does() {
    // A checkout with CRLF line ends (Windows' `core.autocrlf`).
    let manifest = include_str!("../../../../Cargo.toml").replace("\r\n", "\n");
    let mut ours: Vec<&str> = manifest
        .split("[profile.release.package.")
        .skip(1)
        .filter_map(|table| {
            let (name, body) = table.split_once("]\n")?;
            body.lines()
                .next()
                .is_some_and(|l| l.trim() == "opt-level = \"s\"")
                .then_some(name)
        })
        .collect();
    ours.sort_unstable();
    let mut theirs = crate::rust_app::SIZE_OPTIMIZED_CRATES.to_vec();
    theirs.sort_unstable();
    assert_eq!(ours, theirs);
    let tables = crate::rust_app::runner_package_profiles();
    assert!(tables.contains("[profile.runner.package.syntect]\nopt-level = \"s\"\n"));
}

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{AppCrate, BuiltOnce, HACK_KEY, Link, Nsh, RootConfig, RustApp, binary_stamp, write};

/// An app's own `libnsh.so` links as nsh's prebuilt one does: the
/// generated Android build script passes the same cdylib link arguments
/// as `nsh-platform-android`'s, packed relocations among them.
#[test]
fn android_runtimes_link_as_nsh_s_own() {
    let link_args = |script: &str| -> Vec<String> {
        script
            .lines()
            .filter(|line| line.contains("cargo:rustc-link-arg-cdylib="))
            .map(|line| line.trim().to_owned())
            .collect()
    };
    let generated = link_args(super::ANDROID_BUILD_RS);
    assert_eq!(
        generated,
        link_args(include_str!("../../../nsh-platform-android/build.rs"))
    );
    assert!(
        generated
            .iter()
            .any(|arg| arg.contains("-Wl,--pack-dyn-relocs=android\")")),
        "{generated:?}"
    );
}

/// A release runner registers `nsh/base`'s core and the parts chosen,
/// each that needs a feature only with it; all of them is the whole set.
#[test]
fn a_runner_s_base_set_has_only_the_parts_chosen() {
    let parts = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        super::base_set_of(&[]),
        "nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part])"
    );
    // No part needs a runner feature: one array, nothing to guard.
    assert_eq!(
        super::base_set_of(&parts(&["menu", "unknown"])),
        "nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part, \
         nsh_base::parts::menu as nsh_base::parts::Part])"
    );
    // One does: it is pushed in a statement, which is where a `#[cfg]`
    // belongs (`#[cfg(..)] x as T` in the array is E0658).
    let set = super::base_set_of(&parts(&["menu", "rich_editor", "unknown"]));
    assert_eq!(
        set,
        "{ #[allow(unused_mut)] let mut parts = \
         vec![nsh_base::parts::core as nsh_base::parts::Part]; \
         parts.push(nsh_base::parts::menu as nsh_base::parts::Part); \
         #[cfg(feature = \"rich-editor\")] \
         parts.push(nsh_base::parts::rich_editor as nsh_base::parts::Part); \
         nsh_base::registry_of(parts) }"
    );
    assert!(!set.contains("text_view"), "{set}");
    // An app that links only a gated part guards every push.
    assert_eq!(
        super::base_set_of(&parts(&["rich_editor"])),
        "{ #[allow(unused_mut)] let mut parts = \
         vec![nsh_base::parts::core as nsh_base::parts::Part]; \
         #[cfg(feature = \"rich-editor\")] \
         parts.push(nsh_base::parts::rich_editor as nsh_base::parts::Part); \
         nsh_base::registry_of(parts) }"
    );
    let all: Vec<String> = super::BASE_PARTS
        .iter()
        .map(|(n, _)| (*n).to_owned())
        .collect();
    assert_eq!(super::base_set_of(&all), "nsh_base::registry()");
}

/// [`super::BASE_PARTS`] are `nsh/base`'s parts but the core, with the
/// features the release runners gate them on (`build.rs`).
#[test]
fn base_parts_are_nsh_base_s() {
    let listed: Vec<&str> = super::BASE_PARTS.iter().map(|(n, _)| *n).collect();
    for (name, _) in nsh_base::parts::ALL.iter().filter(|(n, _)| *n != "core") {
        assert!(listed.contains(name), "{name} is not in BASE_PARTS");
    }
    let build = include_str!("../../../nsh-macos-app/build.rs");
    for (name, feature) in super::BASE_PARTS {
        let gate = match feature {
            Some(f) => format!("({name:?}, Some({:?}))", f.to_uppercase().replace('-', "_")),
            None => format!("({name:?}, None)"),
        };
        assert!(build.contains(&gate), "build.rs has no {gate}");
    }
}

/// An app may depend on any crate nsh publishes; one missing from
/// `NSH_CRATES` is left on crates.io when nsh's crates are patched to a
/// checkout or a nightly, and its newer release then asks for a newer
/// `nsh-base` than the patched one.
#[test]
fn every_published_nsh_crate_is_patched() {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = std::process::Command::new(super::cargo())
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(checkout.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut published: Vec<_> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| package["publish"] != serde_json::json!([]))
        .map(|package| package["name"].as_str().unwrap())
        .filter(|name| name.starts_with("nsh-") && *name != "nsh-cli")
        .collect();
    // Upstream publishes these from a separate workspace omitted from Maka's checkout.
    published.extend(["nsh-gpui-host", "nsh-platform-gpui"]);
    published.sort_unstable();
    let mut patched: Vec<_> = super::NSH_CRATES
        .iter()
        .chain(super::OWN_NSHM)
        .copied()
        .collect();
    patched.sort_unstable();
    assert_eq!(published, patched);
}

/// Serialises the tests that set [`super::RUNNER_FEATURES`].
static RUNNER_FEATURES_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_linux_development_host_builds_web_views_only_for_an_app_that_makes_one() {
    let _guard = RUNNER_FEATURES_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let set = |v| *super::DEV_BUNDLE_WEB_VIEW.lock().unwrap() = v;
    let on = ["--features", "nsh-platform-linux/webview"];
    // No development session built the bundle (`nsh test`): kept.
    set(None);
    assert_eq!(super::dev_host_web_view(|| false, || true), on);
    // A bundle that makes none, and Rust code that makes none: left out.
    set(Some(false));
    assert!(super::dev_host_web_view(|| false, || true).is_empty());
    // The app's Rust code may make one.
    assert_eq!(super::dev_host_web_view(|| true, || true), on);
    // The bundle makes one.
    set(Some(true));
    assert_eq!(super::dev_host_web_view(|| false, || true), on);
    // The machine cannot build them.
    assert!(super::dev_host_web_view(|| true, || false).is_empty());
    set(None);
}

#[test]
fn a_release_runner_builds_with_the_chosen_features() {
    let _guard = RUNNER_FEATURES_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(super::runner_feature_args("nsh-platform-windows").is_empty());
    super::set_runner_features(vec!["js".into(), "net".into(), "svg".into(), "plot".into()]);
    let args = super::runner_feature_args("nsh-platform-windows");
    assert_eq!(
        args,
        ["--no-default-features", "--features", "js,plot,svg,net"]
    );
    // macOS has no `net`; Linux has no `media`, nor Windows `sound`.
    assert_eq!(
        super::runner_feature_args("nsh-platform-macos")[2],
        "js,plot,svg"
    );
    assert_eq!(
        super::runner_feature_args("nsh-platform-linux")[2],
        "js,plot,svg,net"
    );
    // `webview` only when chosen (#2377), `sound` and `media` too.
    super::set_runner_features(vec!["js".into(), "webview".into()]);
    assert_eq!(
        super::runner_feature_args("nsh-platform-linux")[2],
        "js,webview"
    );
    super::set_runner_features(vec!["js".into(), "sound".into(), "media".into()]);
    assert_eq!(
        super::runner_feature_args("nsh-platform-linux")[2],
        "js,sound"
    );
    assert_eq!(
        super::runner_feature_args("nsh-platform-windows")[2],
        "js,media"
    );
    assert_eq!(super::runner_feature_args("nsh-platform-macos")[2], "js");
    super::set_runner_features(vec!["js".into(), "net".into(), "svg".into(), "plot".into()]);
    // Android: a TSX app's own library, trimmed the same way.
    assert_eq!(
        super::runner_feature_args("nsh-platform-android")[2],
        "js,plot,svg"
    );
    *super::RUNNER_FEATURES.lock().unwrap() = None;
}

#[test]
fn a_rust_runner_turns_web_views_on_like_its_package() {
    use crate::runtime::Platform;
    let _guard = RUNNER_FEATURES_TEST
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *super::RUNNER_FEATURES.lock().unwrap() = None;
    // `nsh run`: when the app's code may make a web view (#2706).
    assert_eq!(
        super::rust_runner_web_view(Platform::Linux, || true),
        ["--features", "nsh-platform-linux/webview"]
    );
    assert_eq!(
        super::rust_runner_web_view(Platform::Windows, || true),
        ["--features", "nsh-platform-windows/webview"]
    );
    assert!(super::rust_runner_web_view(Platform::Linux, || false).is_empty());
    // Web views are no feature on macOS.
    assert!(super::rust_runner_web_view(Platform::MacOs, || true).is_empty());
    // A package: what it chose, whatever the scan says.
    super::set_runner_features(vec!["webview".into()]);
    assert_eq!(
        super::rust_runner_web_view(Platform::Linux, || false).len(),
        2
    );
    super::set_runner_features(vec!["js".into()]);
    assert!(super::rust_runner_web_view(Platform::Linux, || true).is_empty());
    *super::RUNNER_FEATURES.lock().unwrap() = None;
}

#[test]
fn rust_runners_turn_on_every_feature_in_development_and_used_ones_in_packages() {
    use crate::runtime::Platform;
    let unused = || -> (Vec<&'static str>, bool) { panic!("development reads no code") };
    // `nsh run`: every feature the platform crate has of the list.
    let dev = super::rust_runner_features(Platform::MacOs, false, unused);
    assert_eq!(dev[0], "--features");
    let all = super::rust_app_platform_features("nsh-platform-macos");
    assert_eq!(
        dev[1],
        all.iter()
            .map(|f| format!("nsh-platform-macos/{f}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(dev[1].contains("nsh-platform-macos/editor"), "{dev:?}");
    let linux = super::rust_runner_features(Platform::Linux, false, unused);
    assert!(
        linux[1]
            .ends_with("nsh-platform-linux/net,nsh-platform-linux/sound,nsh-platform-linux/webp")
    );
    let windows = super::rust_runner_features(Platform::Windows, false, unused);
    assert!(windows[1].ends_with("nsh-platform-windows/net,nsh-platform-windows/webp"));
    // A package: only what the code uses, of what the crate has.
    assert!(super::rust_runner_features(Platform::MacOs, true, || (vec![], true)).is_empty());
    assert_eq!(
        super::rust_runner_features(Platform::MacOs, true, || (
            vec!["plot", "net", "math"],
            true
        )),
        [
            "--features",
            "nsh-platform-macos/math,nsh-platform-macos/plot"
        ]
    );
    assert_eq!(
        super::rust_runner_features(Platform::Linux, true, || (vec![], true)),
        [
            "--features",
            "nsh-platform-linux/sound,nsh-platform-linux/webp"
        ]
    );
    // The WebP decoder whatever the code spells: data names it.
    assert_eq!(
        super::rust_runner_features(Platform::Linux, true, || (vec![], false)),
        ["--features", "nsh-platform-linux/webp"]
    );
    assert_eq!(
        super::rust_runner_features(Platform::Windows, true, || (vec![], false)),
        ["--features", "nsh-platform-windows/webp"]
    );
    // What `nsh.json` keeps, whatever the code spells.
    super::set_rust_kept_features(vec!["math".into(), "js".into()]);
    assert_eq!(
        super::rust_runner_features(Platform::MacOs, true, || (vec![], false)),
        ["--features", "nsh-platform-macos/math"]
    );
    assert_eq!(
        super::rust_web_features(|| vec!["shader", "websocket", "updater"]),
        ["nsh-platform-web/shader", "nsh-platform-web/math"]
    );
    super::set_rust_kept_features(Vec::new());
    assert!(super::rust_web_features(Vec::new).is_empty());
    assert_eq!(
        super::rust_web_features(|| vec!["plot", "net", "highlight"]),
        ["nsh-platform-web/highlight", "nsh-platform-web/plot"]
    );
    assert!(super::rust_runner_features(Platform::Tui, false, unused).is_empty());
}

/// A Rust app has no bundle, which does not keep `shader` (and with it
/// Windows' `dxcompiler.dll`): its runner has it when its code spells a
/// shader or one of its crates turns the feature on (#7318).
#[test]
fn a_rust_app_keeps_the_shader_compiler_only_with_its_runner_s_shaders() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-dxc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    let app = app(&dir, &[("app-native", native.clone())], None);
    let ws = app.workspace.clone();
    let write = |path: PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    // Stand-ins of nsh's crates, so that Cargo resolves with no registry.
    let package = |name: &str, rest: &str| {
        format!("[package]\nname = {name:?}\nversion = \"0.0.0\"\nedition = \"2024\"\n\n{rest}")
    };
    let krate = |name: &str, rest: &str| {
        write(ws.join(name).join("Cargo.toml"), &package(name, rest));
        write(ws.join(name).join("lib.rs"), "");
    };
    let lib = "[lib]\npath = \"lib.rs\"\n\n";
    krate("nsh-engine", &format!("{lib}[features]\nshader = []\n"));
    let features: String = super::rust_app_platform_features("nsh-platform-windows")
        .into_iter()
        .chain(["webview"])
        .map(|f| match f {
            "shader" => "shader = [\"nsh-engine/shader\"]\n".to_owned(),
            f => format!("{f} = []\n"),
        })
        .collect();
    krate(
        "nsh-platform-windows",
        &format!(
            "{lib}[features]\n{features}\n[dependencies]\nnsh-engine = {{ path = \"../nsh-engine\" }}\n"
        ),
    );
    write(
        ws.join("rust-windows/Cargo.toml"),
        &package(
            &app.bin("rust-windows"),
            "[lib]\npath = \"lib.rs\"\n\n[dependencies]\napp-native = { path = \"../../../native\" }\n\
             nsh-platform-windows = { path = \"../nsh-platform-windows\", default-features = false }\n",
        ),
    );
    write(ws.join("rust-windows/lib.rs"), "");
    write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"rust-windows\"]\n",
    );
    let keeps = |platform_features: &str, code: &str| {
        write(
            native.join("Cargo.toml"),
            &package(
                "app-native",
                &format!(
                    "[target.'cfg(windows)'.dependencies]\nnsh-platform-windows = {{ path = \"../.nsh/rust/nsh-platform-windows\", \
                     default-features = false, features = [{platform_features}] }}\n"
                ),
            ),
        );
        write(native.join("src/lib.rs"), code);
        crate::windows::keeps_shader(
            Some(&app),
            &crate::package::AppConfig::default(),
            &crate::build::rust_root(),
        )
    };
    let plain = "fn view() -> View { text(\"hi\") }";
    assert!(!keeps("\"svg\", \"net\"", plain));
    assert!(keeps("\"svg\", \"net\"", "shader().source(SOURCE)"));
    assert!(keeps("\"shader\"", plain));
    // What Cargo cannot resolve keeps it.
    assert!(keeps("\"no-such-feature\"", plain));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_tree_line_tells_a_package_s_features() {
    let tree = "app v0.0.0 (/a|b/app)|\nnsh-engine v0.10.0 (/a|b/nsh-engine)|net,shader (*)\n\
                nsh-core v0.10.0|shader-x\n";
    assert!(super::tree_has_feature(tree, "nsh-engine", "shader"));
    assert!(!super::tree_has_feature(tree, "nsh-core", "shader"));
    assert!(!super::tree_has_feature(tree, "app", "shader"));
}

#[test]
fn rust_code_names_keep_the_features_they_need() {
    let case = |w: &str| super::code_name_features(w).to_vec();
    assert!(case("text").is_empty());
    assert!(case("View").is_empty());
    assert_eq!(case("TextView"), ["highlight", "math"]);
    assert_eq!(case("text_view"), ["highlight", "math"]);
    assert_eq!(case("Editor"), ["editor", "highlight"]);
    assert_eq!(case("diff_view"), ["editor", "highlight"]);
    assert_eq!(
        case("RichEditor"),
        ["rich-editor", "editor", "highlight", "math"]
    );
    assert_eq!(case("gpu_view"), ["shader"]);
    assert_eq!(case("ShaderEffect"), ["shader"]);
    assert_eq!(case("screen_transition"), ["shader"]);
    assert_eq!(case("emoji_picker"), ["emoji-picker"]);
    assert_eq!(case("plot"), ["plot"]);
    assert_eq!(case("Terminal"), ["term"]);
    assert_eq!(case("WebSocket"), ["websocket"]);
    assert_eq!(case("updater"), ["updater"]);
    assert_eq!(case("prompt_for_update"), ["updater"]);
    assert_eq!(case("UpdatePromptOptions"), ["updater"]);
    assert_eq!(case("set_update_presenter"), ["updater"]);
    assert_eq!(case("PackageVersion"), ["updater"]);

    let dir = std::env::temp_dir().join(format!("nsh-rust-code-features-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(native.join("src")).unwrap();
    std::fs::create_dir_all(native.join("target")).unwrap();
    std::fs::write(native.join("target/x.rs"), "Terminal::new()").unwrap();
    std::fs::write(
        native.join("src/lib.rs"),
        "fn view() -> View { text(\"hi\") }",
    )
    .unwrap();
    let app = app(&dir, &[("app_native", native.clone())], None);
    assert!(super::rust_code_features(&app).is_empty());
    std::fs::write(
        native.join("src/lib.rs"),
        "use nsh_base::text_view; plot(data)",
    )
    .unwrap();
    assert_eq!(
        super::rust_code_features(&app),
        ["highlight", "math", "plot"]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rust_app_platforms_name_only_features_they_have() {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for platform in [
        "nsh-platform-linux",
        "nsh-platform-macos",
        "nsh-platform-windows",
        "nsh-platform-ios",
        "nsh-platform-android",
    ] {
        let manifest = super::nsh_crate(&checkout, platform).join("Cargo.toml");
        let manifest = std::fs::read_to_string(&manifest).unwrap();
        let features: Vec<&str> = super::toml_tables(&manifest)
            .filter(|(table, line)| *table == "features" && !line.starts_with('#'))
            .filter_map(|(_, line)| Some(line.split_once('=')?.0.trim()))
            .collect();
        let named = super::rust_app_platform(platform);
        let (_, list) = named.split_once("features = [").unwrap();
        for feature in list.trim_end_matches(']').split(',') {
            let feature = feature.trim().trim_matches('"');
            assert!(
                features.contains(&feature),
                "{platform} has no feature `{feature}`: {named}"
            );
        }
    }
    let web_manifest =
        std::fs::read_to_string(super::nsh_crate(&checkout, "nsh-platform-web").join("Cargo.toml"))
            .unwrap();
    let web_features: Vec<&str> = super::toml_tables(&web_manifest)
        .filter(|(table, line)| *table == "features" && !line.starts_with('#'))
        .filter_map(|(_, line)| Some(line.split_once('=')?.0.trim()))
        .collect();
    for feature in super::WEB_RUST_FEATURES {
        assert!(
            web_features.contains(feature),
            "nsh-platform-web has no feature `{feature}`"
        );
    }
    // HTTP on ureq where `fetch` is not the system's.
    for (platform, net) in [
        ("nsh-platform-linux", true),
        ("nsh-platform-windows", true),
        ("nsh-platform-macos", false),
        ("nsh-platform-ios", false),
        ("nsh-platform-android", false),
    ] {
        let named = super::rust_app_platform(platform);
        assert_eq!(named.contains("\"net\""), net, "{platform}: {named}");
    }
}

#[test]
fn release_libraries_upgrade_old_caches_and_restore_symbols() {
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.nsh")
        .join(format!("strip-cache-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("linked.so");
    let dest = dir.join("libnsh.so");
    let symbols = dir.join("symbols/libnsh.so");
    fs::write(&source, b"complete library").unwrap();
    let old = SystemTime::now() - Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(old)
        .unwrap();
    // The old CLI copied the complete library after Cargo linked it.
    fs::copy(&source, &dest).unwrap();
    assert!(super::up_to_date(&dest, &source));
    let strip = |_: &Path, to: &Path| -> anyhow::Result<()> {
        fs::write(to, b"stripped library")?;
        Ok(())
    };
    super::install_stripped(&source, &dest, &symbols, strip).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"stripped library");
    assert_eq!(fs::read(&symbols).unwrap(), b"complete library");
    // A complete cache avoids running the NDK again.
    super::install_stripped(&source, &dest, &symbols, |_, _| panic!("cache miss")).unwrap();
    // Losing the symbol backup repairs both artifacts, even with a fresh APK library.
    fs::remove_file(&symbols).unwrap();
    super::install_stripped(&source, &dest, &symbols, strip).unwrap();
    assert_eq!(fs::read(&symbols).unwrap(), b"complete library");
    // A stale backup must also be refreshed.
    fs::File::options()
        .write(true)
        .open(&symbols)
        .unwrap()
        .set_modified(old - Duration::from_secs(60))
        .unwrap();
    super::install_stripped(&source, &dest, &symbols, strip).unwrap();
    assert!(super::up_to_date(&symbols, &source));
    fs::remove_dir_all(dir).unwrap();
}

/// #5333: an app's copy of the runtime's classes.dex follows a replaced
/// runtime even when the new file is dated before the copy.
#[test]
fn a_replaced_runtimes_dex_replaces_the_apps_copy() {
    use std::time::{Duration, SystemTime};
    let dir = std::env::temp_dir().join(format!("nsh-dex-copy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let runtime = dir.join("runtime.dex");
    let copy = dir.join("classes.dex");
    fs::write(&runtime, b"0.8.1 classes").unwrap();
    super::install(&runtime, &copy).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"0.8.1 classes");
    // `nsh component add` unpacks the release's file with its build time.
    fs::write(&runtime, b"0.9.0 classes").unwrap();
    let release = SystemTime::now() - Duration::from_secs(86_400);
    fs::File::options()
        .write(true)
        .open(&runtime)
        .unwrap()
        .set_modified(release)
        .unwrap();
    super::install(&runtime, &copy).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"0.9.0 classes");
    fs::remove_dir_all(dir).unwrap();
}

/// A build that links only generated code is Cargo's once; one with the
/// app's crates retargeted into `app-crates/` (manifests that name the
/// app's own sources) is always Cargo's.
#[test]
fn a_retargeted_build_is_always_cargos() {
    let dir = std::env::temp_dir().join(format!("nsh-built-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let member = dir.join("rust-ios");
    std::fs::create_dir_all(&member).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"rust-ios\"]\n",
    )
    .unwrap();
    std::fs::write(dir.join("Cargo.lock"), "").unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"rust-ios\"\n\n[dependencies]\n\
         app = { path = \"../app-crates/app\" }\n",
    )
    .unwrap();
    let cmd = std::process::Command::new("cargo");
    assert!(super::BuiltOnce::of(&dir, "rust-ios", &cmd).is_some());
    let app = dir.join("app-crates/app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\n\n[lib]\npath = \"/elsewhere/app/src/lib.rs\"\n",
    )
    .unwrap();
    assert!(super::BuiltOnce::of(&dir, "rust-ios", &cmd).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An external path dependency is hashed into the fingerprint: the
/// shortcut hits unchanged, misses a changed external crate, and
/// ignores an external crate only an unrelated member names.
#[test]
fn an_external_path_dependency_is_hashed_into_the_fingerprint() {
    let base = std::env::temp_dir().join(format!("nsh-built-external-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let ws = base.join("ws");
    let host = ws.join("host");
    let other = ws.join("other");
    let ext = base.join("ext-crate");
    let unrelated = base.join("unrelated-crate");
    for dir in [&host, &other, &ext.join("src"), &unrelated.join("src")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"host\", \"other\"]\n",
    )
    .unwrap();
    std::fs::write(ws.join("Cargo.lock"), "").unwrap();
    std::fs::write(
        host.join("Cargo.toml"),
        format!(
            "[package]\nname = \"host\"\n\n[dependencies]\next = {{ path = \"{}\" }}\n",
            ext.display()
        ),
    )
    .unwrap();
    std::fs::write(host.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(
        other.join("Cargo.toml"),
        format!(
            "[package]\nname = \"other\"\n\n[dependencies]\nunrelated = {{ path = \"{}\" }}\n",
            unrelated.display()
        ),
    )
    .unwrap();
    std::fs::write(ext.join("Cargo.toml"), "[package]\nname = \"ext\"\n").unwrap();
    std::fs::write(
        unrelated.join("Cargo.toml"),
        "[package]\nname = \"unrelated\"\n",
    )
    .unwrap();
    let ext_src = ext.join("src").join("lib.rs");
    let unrelated_src = unrelated.join("src").join("lib.rs");
    std::fs::write(&ext_src, "pub fn ext() {}\n").unwrap();
    std::fs::write(&unrelated_src, "pub fn unrelated() {}\n").unwrap();
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"))
        .args(["-p", "host"]);
    let binary = ws.join("target").join("debug").join("host");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"host binary").unwrap();
    let canon = |p: &Path| dunce::canonicalize(p).unwrap();

    let once = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    once.record(&binary, &cargo_profile(binary.parent().unwrap()));
    // Unchanged: a hit, external crate and all.
    let again = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(again.fingerprint, once.fingerprint);
    assert_eq!(again.built(), Some(canon(&binary)));

    // The external crate changes: a miss.
    std::fs::write(&ext_src, "pub fn ext() {} // changed\n").unwrap();
    let changed = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_ne!(changed.fingerprint, once.fingerprint);
    assert_eq!(changed.built(), None);
    std::fs::write(&ext_src, "pub fn ext() {}\n").unwrap();

    // A crate only an unrelated member names does not reach the
    // fingerprint: the closure is the target package's.
    std::fs::write(&unrelated_src, "pub fn unrelated() {} // changed\n").unwrap();
    let scoped = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(scoped.fingerprint, once.fingerprint);

    // Build output inside the external crate is never hashed.
    std::fs::create_dir_all(ext.join("target")).unwrap();
    std::fs::write(ext.join("target").join("junk.rs"), "junk\n").unwrap();
    let junked = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(junked.fingerprint, once.fingerprint);

    // Past the cap, hashing gives up instead of spending the saving.
    use sha2::Digest as _;
    let mut budget = 1u64;
    assert!(super::hash_dir_limited(&mut sha2::Sha256::new(), &ext, &mut budget).is_err());
    std::fs::remove_dir_all(&base).unwrap();
}

/// `dir` made a profile directory Cargo built in (one with a `build`
/// directory), as the one-element list [`BuiltOnce::record`] takes.
fn cargo_profile(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::create_dir_all(dir.join("build")).unwrap();
    vec![dir.to_path_buf()]
}

/// The variables a build's units read beyond Cargo's own (a build
/// script's `rerun-if-env-changed`, a crate's `env!`) are found in both
/// of Cargo's layouts, and only where Cargo built.
#[test]
fn the_variables_a_build_read_are_found_in_its_profile_directories() {
    let base = std::env::temp_dir().join(format!("nsh-built-env-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let write = |path: &Path, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    // `build/<package>-<hash>/output`, `deps/*.d`.
    let old = base.join("old");
    write(
        &old.join("build/ext-0a1b/output"),
        "cargo:rustc-cfg=x\ncargo:rerun-if-env-changed=FOO\n",
    );
    write(
        &old.join("deps/ext-0a1b.d"),
        "/ext/src/lib.rs:\n\n# env-dep:CARGO_PKG_NAME=ext\n# env-dep:UNSET\n",
    );
    // `build/<package>/<hash>/{run/stdout,out/*.d}`.
    let new = base.join("new").join("wasm32-unknown-unknown").join("web");
    write(
        &new.join("build/sys/2c3d/run/stdout"),
        "cargo::rerun-if-env-changed=PKG_CONFIG_PATH\ncargo::rerun-if-changed=build.rs\n",
    );
    write(
        &new.join("build/ext/4e5f/out/ext-4e5f.d"),
        "# env-dep:SCALE=2\n",
    );
    let names = |dirs: &[std::path::PathBuf]| {
        super::tracked_env(dirs).map(|names| names.into_iter().collect::<Vec<_>>())
    };
    assert_eq!(
        names(&[old.clone(), new.clone()]),
        Some(
            ["CARGO_PKG_NAME", "FOO", "PKG_CONFIG_PATH", "SCALE", "UNSET"]
                .map(str::to_owned)
                .to_vec()
        )
    );
    // Nothing Cargo built there: what it tracks is unknown.
    assert_eq!(names(&[base.join("elsewhere")]), None);
    // Built there, nothing read.
    std::fs::create_dir_all(base.join("empty").join("build")).unwrap();
    assert_eq!(names(&[base.join("empty")]), Some(Vec::new()));
    std::fs::remove_dir_all(&base).unwrap();
}

/// #6773: a variable a build script declares with
/// `rerun-if-env-changed` (or a crate reads with `env!`) is one Cargo
/// rebuilds for, so a change of it must miss the record rather than
/// return the binary built with its old value.
#[test]
fn a_changed_variable_the_build_read_misses_the_built_record() {
    use std::ffi::{OsStr, OsString};
    let base = std::env::temp_dir().join(format!("nsh-built-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    let host = ws.join("host");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"host\"]\n").unwrap();
    std::fs::write(ws.join("Cargo.lock"), "").unwrap();
    std::fs::write(host.join("Cargo.toml"), "[package]\nname = \"host\"\n").unwrap();
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"))
        .args(["-p", "host"])
        // Set for Cargo by the command: this value, not the process's.
        .env("NSH_TEST_SET_BY_COMMAND", "1");
    let profile = ws.join("target").join("debug");
    let binary = profile.join("host");
    std::fs::create_dir_all(profile.join("build").join("ext-0a1b")).unwrap();
    std::fs::write(&binary, b"host binary").unwrap();
    std::fs::write(
        profile.join("build").join("ext-0a1b").join("output"),
        "cargo:rerun-if-env-changed=FOO\n",
    )
    .unwrap();
    let canon = |p: &Path| dunce::canonicalize(p).unwrap();
    fn env(foo: Option<&'static str>) -> impl Fn(&OsStr) -> Option<OsString> {
        move |name| (name == "FOO").then_some(foo?.into())
    }

    let once = BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    once.record_in(&binary, std::slice::from_ref(&profile), &env(None));
    assert_eq!(once.built_in(&env(None)), Some(canon(&binary)));
    // The fingerprint is the same: only the record's variables tell.
    let changed = BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(changed.fingerprint, once.fingerprint);
    assert_eq!(changed.built_in(&env(Some("2"))), None);
    assert_eq!(changed.built_in(&env(None)), Some(canon(&binary)));

    // Built again with `FOO=2`: a hit for `FOO=2` only.
    once.record_in(&binary, std::slice::from_ref(&profile), &env(Some("2")));
    assert_eq!(once.built_in(&env(Some("2"))), Some(canon(&binary)));
    assert_eq!(once.built_in(&env(Some("3"))), None);
    assert_eq!(once.built_in(&env(None)), None);

    // The command's own value is the one Cargo sees, whatever the
    // process holds.
    assert_eq!(
        once.var(OsStr::new("NSH_TEST_SET_BY_COMMAND")),
        Some("1".into())
    );

    // A record without the variables (an older nsh's) never holds.
    let text = std::fs::read_to_string(&once.record).unwrap();
    let mut record: serde_json::Value = serde_json::from_str(&text).unwrap();
    record.as_object_mut().unwrap().remove("env");
    std::fs::write(&once.record, record.to_string()).unwrap();
    assert_eq!(once.built_in(&env(Some("2"))), None);

    // Units built elsewhere: no record, Cargo decides.
    std::fs::remove_file(&once.record).unwrap();
    once.record_in(&binary, &[base.join("elsewhere")], &env(None));
    assert!(!once.record.exists());
    std::fs::remove_dir_all(&base).unwrap();
}

/// S1: an external crate inheriting a dependency from its own
/// workspace root (`unicode-linebreak.workspace = true`) is hashed
/// through that root: changing the root's feature list changes
/// the fingerprint, though neither the crate nor the generated
/// lock file changes.
#[test]
fn an_external_crates_workspace_inherited_dependency_is_hashed_into_the_fingerprint() {
    let base =
        std::env::temp_dir().join(format!("nsh-built-external-wsdeps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let ws = base.join("ws");
    let host = ws.join("host");
    let checkout = base.join("checkout");
    let foo = checkout.join("crates/foo");
    for dir in [&host, &foo.join("src")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"host\"]\n").unwrap();
    std::fs::write(ws.join("Cargo.lock"), "").unwrap();
    std::fs::write(
        host.join("Cargo.toml"),
        format!(
            "[package]\nname = \"host\"\n\n[dependencies]\nfoo = {{ path = \"{}\" }}\n",
            foo.display()
        ),
    )
    .unwrap();
    std::fs::write(host.join("main.rs"), "fn main() {}\n").unwrap();
    let root_manifest = |features: &str| {
        format!(
            "[workspace]\nmembers = [\"crates/foo\"]\n\n[workspace.dependencies]\n\
             unicode-linebreak = {{ version = \"0.1\", features = [{features}] }}\n"
        )
    };
    std::fs::write(checkout.join("Cargo.toml"), root_manifest("\"alpha\"")).unwrap();
    std::fs::write(
        foo.join("Cargo.toml"),
        "[package]\nname = \"foo\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
         unicode-linebreak.workspace = true\n",
    )
    .unwrap();
    std::fs::write(foo.join("src/lib.rs"), "pub fn foo() {}\n").unwrap();
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"))
        .args(["-p", "host"]);

    let once = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    let again = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(again.fingerprint, once.fingerprint);

    // Only the workspace root's inherited feature list changes.
    std::fs::write(checkout.join("Cargo.toml"), root_manifest("\"beta\"")).unwrap();
    let changed = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_ne!(changed.fingerprint, once.fingerprint);
    std::fs::remove_dir_all(&base).unwrap();
}

/// S2: an external crate that is a member of its own workspace and
/// inherits a path dependency (`bar.workspace = true`, declared
/// by the root as `bar = { path = "ext/bar" }`) is hashed through
/// that root: changing `ext/bar`'s source changes the fingerprint,
/// though no manifest names it with a literal host path.
#[test]
fn an_external_crates_workspace_path_dependency_is_hashed_into_the_fingerprint() {
    let base =
        std::env::temp_dir().join(format!("nsh-built-external-wspath-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let ws = base.join("ws");
    let host = ws.join("host");
    let approot = base.join("app-ws");
    let foo = approot.join("ext/foo");
    let bar = approot.join("ext/bar");
    for dir in [&host, &foo.join("src"), &bar.join("src")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"host\"]\n").unwrap();
    std::fs::write(ws.join("Cargo.lock"), "").unwrap();
    std::fs::write(
        host.join("Cargo.toml"),
        format!(
            "[package]\nname = \"host\"\n\n[dependencies]\nfoo = {{ path = \"{}\" }}\n",
            foo.display()
        ),
    )
    .unwrap();
    std::fs::write(host.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(
        approot.join("Cargo.toml"),
        "[workspace]\nmembers = [\"ext/foo\", \"ext/bar\"]\n\n[workspace.dependencies]\n\
         bar = { path = \"ext/bar\" }\n",
    )
    .unwrap();
    std::fs::write(
        foo.join("Cargo.toml"),
        "[package]\nname = \"foo\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
         bar.workspace = true\n",
    )
    .unwrap();
    std::fs::write(
        bar.join("Cargo.toml"),
        "[package]\nname = \"bar\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let bar_src = bar.join("src/lib.rs");
    std::fs::write(foo.join("src/lib.rs"), "pub fn foo() {}\n").unwrap();
    std::fs::write(&bar_src, "pub fn bar() {}\n").unwrap();
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"))
        .args(["-p", "host"]);

    let once = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    let again = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_eq!(again.fingerprint, once.fingerprint);

    // Only the workspace-declared path crate's source changes.
    std::fs::write(&bar_src, "pub fn bar() {} // changed\n").unwrap();
    let changed = super::BuiltOnce::of_in(&ws, "host", &cmd, None).unwrap();
    assert_ne!(changed.fingerprint, once.fingerprint);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A symlinked directory inside an external crate (here looping
/// back to the crate itself) gives up on the shortcut instead of
/// recursing through the link until the stack gives out.
#[cfg(unix)]
#[test]
fn a_symlinked_directory_in_an_external_crate_bails_out_of_the_fingerprint() {
    let base =
        std::env::temp_dir().join(format!("nsh-built-external-symlink-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let ws = base.join("ws");
    let host = ws.join("host");
    let ext = base.join("ext-crate");
    for dir in [&host, &ext.join("src")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"host\"]\n").unwrap();
    std::fs::write(ws.join("Cargo.lock"), "").unwrap();
    std::fs::write(
        host.join("Cargo.toml"),
        format!(
            "[package]\nname = \"host\"\n\n[dependencies]\next = {{ path = \"{}\" }}\n",
            ext.display()
        ),
    )
    .unwrap();
    std::fs::write(host.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(ext.join("Cargo.toml"), "[package]\nname = \"ext\"\n").unwrap();
    std::fs::write(ext.join("src/lib.rs"), "pub fn ext() {}\n").unwrap();
    std::os::unix::fs::symlink(&ext, ext.join("loop")).unwrap();
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"))
        .args(["-p", "host"]);
    assert!(super::BuiltOnce::of_in(&ws, "host", &cmd, None).is_none());
    std::fs::remove_dir_all(&base).unwrap();
}

/// A new shared build says which of its inputs changed since the
/// earlier build of the same nshm: nsh, an nshm's version or features,
/// one added or removed, the Apple minimums.
#[test]
fn a_new_shared_build_says_what_changed() {
    let nshm = |p: &str, v: &str, f: &[&str]| {
        (
            p.to_owned(),
            v.to_owned(),
            f.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
        )
    };
    let earlier = super::SharedInputs {
        nsh: "0.8.0 (aaaaaaaaa)".into(),
        nshm: vec![
            nshm("nsh-omarchy", "0.3.0", &[]),
            nshm("nsmetry", "0.1.0", &[]),
        ],
        unify: true,
        minimums: "iOS 15.0, macOS 12.0".into(),
    };
    assert!(earlier.changed_since(&earlier).is_empty());
    let now = super::SharedInputs {
        nsh: "0.8.1 (bbbbbbbbb)".into(),
        nshm: vec![
            nshm("nsh-omarchy", "0.4.0", &["blur"]),
            nshm("nsh-oauth2", "0.1.0", &[]),
        ],
        unify: true,
        minimums: "iOS 16.0, macOS 12.0".into(),
    };
    assert_eq!(
        now.changed_since(&earlier),
        [
            "nsh 0.8.0 (aaaaaaaaa) → 0.8.1 (bbbbbbbbb)",
            "nsh-omarchy 0.3.0 → 0.4.0",
            "nsh-omarchy features [] → [blur]",
            "nsh-oauth2 added",
            "nsmetry removed",
            "Apple minimums iOS 15.0, macOS 12.0 → iOS 16.0, macOS 12.0",
        ]
    );
    assert!(now.shares_nshm(&earlier));
    let other = super::SharedInputs {
        nshm: vec![nshm("nsh-icon", "0.2.3", &[])],
        ..earlier
    };
    assert!(!now.shares_nshm(&other));
}

/// A record holds when NSH's home moves (a CI cache restored under
/// another home) and when the binary's time changes but not its bytes;
/// other bytes are built again.
#[test]
fn a_built_record_survives_a_moved_home_and_a_new_time() {
    use std::time::{Duration, SystemTime};
    let base = std::env::temp_dir().join(format!("nsh-built-move-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    // The long form, joined part by part: Windows' temp directory can be
    // an 8.3 short path (`RUNNER~1`), and `join("a/b")` keeps the `/`;
    // either way the paths in the command never match the canonical roots.
    fs::create_dir_all(&base).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let setup = |home: &Path| {
        let workspace = home.join("builds").join("abc");
        let member = workspace.join("rust-host");
        (workspace, member)
    };
    let first = base.join("one").join(".nsh");
    let (workspace, member) = setup(&first);
    fs::create_dir_all(&member).unwrap();
    fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nmembers = [\"rust-host\"]\n",
    )
    .unwrap();
    fs::write(workspace.join("Cargo.lock"), "").unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"rust-host\"\n",
    )
    .unwrap();
    let binary = first.join("target").join("debug").join("rust-host");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, b"host binary").unwrap();
    let command = |home: &Path, workspace: &Path| {
        let mut cmd = Command::new("cargo");
        cmd.arg("build")
            .arg("--manifest-path")
            .arg(workspace.join("Cargo.toml"))
            .args(["-p", "rust-host"])
            .env("CARGO_TARGET_DIR", home.join("target"));
        cmd
    };
    let canon = |p: &Path| dunce::canonicalize(p).unwrap();
    let once = BuiltOnce::of_in(
        &workspace,
        "rust-host",
        &command(&first, &workspace),
        Some(&first),
    )
    .unwrap();
    once.record(&binary, &cargo_profile(binary.parent().unwrap()));
    let text = fs::read_to_string(&once.record).unwrap();
    assert!(!text.contains(&*base.to_string_lossy()), "{text}");
    assert_eq!(once.built(), Some(canon(&binary)));

    // The whole home elsewhere, the binary with another time.
    let second = base.join("two").join(".nsh");
    fs::create_dir_all(second.parent().unwrap()).unwrap();
    fs::rename(&first, &second).unwrap();
    let (workspace, _) = setup(&second);
    let binary = second.join("target").join("debug").join("rust-host");
    fs::File::options()
        .write(true)
        .open(&binary)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    let once = BuiltOnce::of_in(
        &workspace,
        "rust-host",
        &command(&second, &workspace),
        Some(&second),
    )
    .unwrap();
    assert_eq!(once.built(), Some(canon(&binary)));
    // The record took the new time.
    assert!(
        fs::read_to_string(&once.record)
            .unwrap()
            .contains(&binary_stamp(&binary).unwrap())
    );

    // Other bytes: built again.
    fs::write(&binary, b"other binary").unwrap();
    fs::File::options()
        .write(true)
        .open(&binary)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(7200))
        .unwrap();
    assert_eq!(once.built(), None);
    fs::remove_dir_all(&base).unwrap();
}

/// The generated package that links the app's iOS binary takes the
/// crates' linker arguments from its `build.rs`, one line each.
#[test]
fn the_link_arguments_build_script_keeps_each_argument() {
    let dir = std::env::temp_dir().join(format!("nsh-link-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    super::write_link_args(
        &dir,
        &[
            "-force_load".to_owned(),
            "libA.a".to_owned(),
            "-Wl,-rpath,/usr/lib/swift".to_owned(),
        ],
        false,
    )
    .unwrap();
    let script = std::fs::read_to_string(dir.join("build.rs")).unwrap();
    assert!(
        script.contains(
            r#"let arguments: &[&str] = &["-force_load", "libA.a", "-Wl,-rpath,/usr/lib/swift"];"#
        ),
        "{script}"
    );
    assert!(
        script.contains("println!(\"cargo:rustc-link-arg-bins={argument}\");"),
        "{script}"
    );
    assert!(!script.contains("sectcreate"), "{script}");
    assert!(!script.contains("simulator.xcent"), "{script}");
    // Enabling simulator entitlements emits rerun-if-changed and
    // `-sectcreate __TEXT __entitlements` using `CARGO_MANIFEST_DIR`.
    super::write_link_args(&dir, &["-ObjC".to_owned()], true).unwrap();
    let script = std::fs::read_to_string(dir.join("build.rs")).unwrap();
    assert!(
        script.contains("println!(\"cargo:rerun-if-changed=simulator.xcent\");"),
        "{script}"
    );
    assert!(script.contains("\"-sectcreate\""), "{script}");
    assert!(script.contains("\"__TEXT\""), "{script}");
    assert!(script.contains("\"__entitlements\""), "{script}");
    assert!(script.contains("env!(\"CARGO_MANIFEST_DIR\")"), "{script}");
    assert!(script.contains("\"-ObjC\""), "{script}");
    // An empty list without simulator entitlements still writes the script:
    // a package that linked arguments before must not keep them.
    super::write_link_args(&dir, &[], false).unwrap();
    let script = std::fs::read_to_string(dir.join("build.rs")).unwrap();
    assert!(!script.contains("let arguments"), "{script}");
    assert!(!script.contains("sectcreate"), "{script}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The generated packages that link the app's iOS binary take the
/// crates' linker arguments through their `build.rs`, which
/// [`RustApp::build_with`] writes again before each build.
#[test]
fn the_ios_packages_have_a_link_arguments_build_script() {
    let dir = std::env::temp_dir().join(format!("nsh-link-args-packages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(
        native.join("Cargo.toml"),
        "[package]\nname = \"app_native\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let app = app(&dir, &[("app_native", native)], None);
    app.write_workspace().unwrap();
    let ws = dir.join(".nsh/rust");
    for (what, expected_kind) in [
        ("ios-host", super::IosBinary::Host),
        ("ios-app", super::IosBinary::App),
    ] {
        let package = app.bin(what);
        let (kind, dir) = app.ios_binary(&ws, &package).unwrap();
        assert_eq!(kind, expected_kind);
        assert!(dir.join("build.rs").is_file(), "{}", dir.display());
    }
    // A binary of another platform links no iOS arguments.
    assert!(app.ios_binary(&ws, &app.bin("linux-host")).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Simulator builds embed a unified `.xcent` in `__TEXT,__entitlements`
/// with the right bundle ID per package kind, while physical iOS devices
/// and Mac Catalyst emit zero `-sectcreate` flags and remove stale `.xcent`.
#[test]
fn ios_simulator_link_embeds_entitlements_and_isolates_triples() {
    let dir = std::env::temp_dir().join(format!("nsh-sim-entitlements-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    let mut app = app(&dir, &[("app_native", native)], None);
    app.ios_simulator = super::IosSimulatorConfig {
        app_id: "com.acme.notes".to_owned(),
        id: None,
        entitlements: serde_json::json!({
            "com.apple.security.application-groups": ["group.com.acme.notes"],
            "keychain-access-groups": ["TEAMID.com.acme.shared"]
        })
        .as_object()
        .unwrap()
        .clone(),
        links: Some(serde_json::json!([{ "host": "notes.acme.com" }])),
    };
    let mut meta = crate::module_meta::ModuleMeta::default();
    meta.ios_linker_args.push("-ObjC".to_owned());
    meta.ios_entitlements
        .insert("aps-environment".to_owned(), "development".into());

    // 1. `ios-host` on arm64 simulator of an app without an `nsh.json`
    //    id uses `com.longbridge.nsh.host`, ignores `--id` overrides and
    //    package-only crate entitlements/links.
    let host_dir = dir.join("ios-host");
    app.prepare_ios_link_in(
        &host_dir,
        super::IosBinary::Host,
        "aarch64-apple-ios-sim",
        Some("com.override.ignored"),
        &meta,
    )
    .unwrap();
    let host_xcent = plist::Value::from_file(host_dir.join("simulator.xcent"))
        .unwrap()
        .into_dictionary()
        .unwrap();
    assert_eq!(
        host_xcent["application-identifier"].as_string(),
        Some("FAKETEAMID.com.longbridge.nsh.host")
    );
    assert_eq!(
        host_xcent["keychain-access-groups"],
        plist::Value::Array(vec![
            "TEAMID.com.acme.shared".into(),
            "FAKETEAMID.com.longbridge.nsh.host".into(),
        ])
    );
    assert_eq!(
        host_xcent["com.apple.security.application-groups"],
        plist::Value::Array(vec!["group.com.acme.notes".into()])
    );
    assert!(!host_xcent.contains_key("aps-environment"));
    assert!(!host_xcent.contains_key("com.apple.developer.associated-domains"));
    let host_script = fs::read_to_string(host_dir.join("build.rs")).unwrap();
    assert!(host_script.contains("cargo:rerun-if-changed=simulator.xcent"));
    assert!(host_script.contains("\"-sectcreate\""));
    assert!(host_script.contains("\"-ObjC\""));

    // An app with an id runs its host under it (`nsh run`): the keychain
    // is the app's own.
    app.ios_simulator.id = Some("com.acme.notes".to_owned());
    app.prepare_ios_link_in(
        &host_dir,
        super::IosBinary::Host,
        "aarch64-apple-ios-sim",
        Some("com.override.ignored"),
        &meta,
    )
    .unwrap();
    let host_xcent = plist::Value::from_file(host_dir.join("simulator.xcent"))
        .unwrap()
        .into_dictionary()
        .unwrap();
    assert_eq!(
        host_xcent["application-identifier"].as_string(),
        Some("FAKETEAMID.com.acme.notes")
    );
    assert_eq!(
        host_xcent["keychain-access-groups"],
        plist::Value::Array(vec![
            "TEAMID.com.acme.shared".into(),
            "FAKETEAMID.com.acme.notes".into(),
        ])
    );
    app.ios_simulator.id = None;

    // 2. `ios-app` on x86_64 simulator uses `--id` override and merges
    //    crate `ios.entitlements` + `links` associated domains.
    let app_dir = dir.join("ios-app");
    app.prepare_ios_link_in(
        &app_dir,
        super::IosBinary::App,
        "x86_64-apple-ios",
        Some("com.acme.override"),
        &meta,
    )
    .unwrap();
    let app_xcent = plist::Value::from_file(app_dir.join("simulator.xcent"))
        .unwrap()
        .into_dictionary()
        .unwrap();
    assert_eq!(
        app_xcent["application-identifier"].as_string(),
        Some("FAKETEAMID.com.acme.override")
    );
    assert_eq!(
        app_xcent["keychain-access-groups"],
        plist::Value::Array(vec![
            "TEAMID.com.acme.shared".into(),
            "FAKETEAMID.com.acme.override".into(),
        ])
    );
    assert_eq!(
        app_xcent["aps-environment"].as_string(),
        Some("development")
    );
    assert_eq!(
        app_xcent["com.apple.developer.associated-domains"],
        plist::Value::Array(vec!["applinks:notes.acme.com".into()])
    );

    // 3. `rust-ios` without `--id` uses `config.id`.
    let rust_dir = dir.join("rust-ios");
    app.prepare_ios_link_in(
        &rust_dir,
        super::IosBinary::RustApp,
        "aarch64-apple-ios-sim",
        None,
        &meta,
    )
    .unwrap();
    let rust_xcent = plist::Value::from_file(rust_dir.join("simulator.xcent"))
        .unwrap()
        .into_dictionary()
        .unwrap();
    assert_eq!(
        rust_xcent["application-identifier"].as_string(),
        Some("FAKETEAMID.com.acme.notes")
    );

    // 4. Device (`aarch64-apple-ios`) and Mac Catalyst (`*-apple-ios-macabi`)
    //    must NEVER embed `-sectcreate` and must delete any stale `.xcent`.
    for non_sim in [
        "aarch64-apple-ios",
        "aarch64-apple-ios-macabi",
        "x86_64-apple-ios-macabi",
    ] {
        // Seed a stale simulator.xcent first.
        app.prepare_ios_link_in(
            &app_dir,
            super::IosBinary::App,
            "aarch64-apple-ios-sim",
            None,
            &meta,
        )
        .unwrap();
        assert!(app_dir.join("simulator.xcent").exists());

        app.prepare_ios_link_in(&app_dir, super::IosBinary::App, non_sim, None, &meta)
            .unwrap();
        assert!(
            !app_dir.join("simulator.xcent").exists(),
            "{non_sim} left simulator.xcent behind"
        );
        let script = fs::read_to_string(app_dir.join("build.rs")).unwrap();
        assert!(
            !script.contains("sectcreate") && !script.contains("simulator.xcent"),
            "{non_sim} emitted simulator entitlements in build.rs:\n{script}"
        );
        assert!(script.contains("\"-ObjC\""), "{non_sim} dropped linkerArgs");
    }

    let _ = fs::remove_dir_all(&dir);
}

/// Changing the app's `id`/`--id` or `ios.entitlements` updates
/// `simulator.xcent` inside the member directory and invalidates
/// [`BuiltOnce`]'s fingerprint so the binary is re-linked.
#[test]
fn built_once_invalidates_when_simulator_entitlements_change() {
    let base = std::env::temp_dir().join(format!("nsh-built-once-sim-ent-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let ws = base.join("ws");
    let member = ws.join("ios-app");
    fs::create_dir_all(&member).unwrap();
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"ios-app\"]\n",
    )
    .unwrap();
    fs::write(ws.join("Cargo.lock"), "").unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"ios-app\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    fs::write(member.join("main.rs"), "fn main() {}\n").unwrap();

    let mut app = app(&base, &[], None);
    app.ios_simulator.app_id = "com.acme.alpha".to_owned();
    let meta = crate::module_meta::ModuleMeta::default();

    let mut cmd = Command::new("cargo");
    cmd.args([
        "build",
        "-p",
        "ios-app",
        "--target",
        "aarch64-apple-ios-sim",
    ]);
    let binary = base.join("ios-app-bin");
    fs::write(&binary, b"binary-v1").unwrap();

    app.prepare_ios_link_in(
        &member,
        super::IosBinary::App,
        "aarch64-apple-ios-sim",
        None,
        &meta,
    )
    .unwrap();
    let once_v1 = BuiltOnce::of_in(&ws, "ios-app", &cmd, None).unwrap();
    once_v1.record(&binary, &cargo_profile(&base.join("profile")));
    assert_eq!(once_v1.built(), Some(dunce::canonicalize(&binary).unwrap()));

    // Identical inputs keep the cache warm.
    app.prepare_ios_link_in(
        &member,
        super::IosBinary::App,
        "aarch64-apple-ios-sim",
        None,
        &meta,
    )
    .unwrap();
    let once_same = BuiltOnce::of_in(&ws, "ios-app", &cmd, None).unwrap();
    assert_eq!(once_same.fingerprint, once_v1.fingerprint);
    assert_eq!(
        once_same.built(),
        Some(dunce::canonicalize(&binary).unwrap())
    );

    // Changing `--id` updates `simulator.xcent` and invalidates BuiltOnce.
    app.prepare_ios_link_in(
        &member,
        super::IosBinary::App,
        "aarch64-apple-ios-sim",
        Some("com.acme.beta"),
        &meta,
    )
    .unwrap();
    let once_new_id = BuiltOnce::of_in(&ws, "ios-app", &cmd, None).unwrap();
    assert_ne!(once_new_id.fingerprint, once_v1.fingerprint);
    assert_eq!(once_new_id.built(), None);

    // Changing `ios.entitlements` also invalidates BuiltOnce.
    app.ios_simulator.entitlements.insert(
        "com.apple.security.application-groups".to_owned(),
        serde_json::json!(["group.com.acme.alpha"]),
    );
    app.prepare_ios_link_in(
        &member,
        super::IosBinary::App,
        "aarch64-apple-ios-sim",
        None,
        &meta,
    )
    .unwrap();
    let once_new_ent = BuiltOnce::of_in(&ws, "ios-app", &cmd, None).unwrap();
    assert_ne!(once_new_ent.fingerprint, once_v1.fingerprint);
    assert_ne!(once_new_ent.fingerprint, once_new_id.fingerprint);
    assert_eq!(once_new_ent.built(), None);

    let _ = fs::remove_dir_all(&base);
}

/// What `nsh.json`'s `"watch"` names is out of the watcher's events.
#[test]
fn a_watch_ignore_takes_its_events_out() {
    let dir = std::env::temp_dir().join(format!("nsh-watch-ignore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    let mut app = app(&dir, &[("app_native", native.clone())], None);
    app.watch_ignored = vec![dir.join("vendor"), dir.join("third/jpeg")];
    assert!(app.in_watch_ignore(&dir.join("vendor/lib.rs")));
    assert!(app.in_watch_ignore(&dir.join("third/jpeg/src/lib.rs")));
    // A sibling with a longer name is not inside it.
    assert!(!app.in_watch_ignore(&dir.join("vendors/lib.rs")));
    assert!(!app.in_watch_ignore(&dir.join("third/jpeg-turbo/lib.rs")));
    // The crate's own code stays in.
    assert!(!app.in_watch_ignore(&native.join("src/lib.rs")));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The app's Rust code keeps the web view, sound and media features by
/// the names it spells; what it does not spell leaves them out.
#[test]
fn rust_code_keeps_what_it_spells() {
    use crate::native_features::RustCodeUse;
    let dir = std::env::temp_dir().join(format!("nsh-rust-code-use-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(native.join("src")).unwrap();
    // Not the crate's code: its build output and hidden directories.
    std::fs::create_dir_all(native.join("target")).unwrap();
    std::fs::write(native.join("target/x.rs"), "load_sound(); web_view();").unwrap();
    let app = app(&dir, &[("app_native", native.clone())], None);
    let lib = native.join("src/lib.rs");
    let case = |code: &str| {
        std::fs::write(&lib, code).unwrap();
        super::rust_code_use(&app)
    };
    assert_eq!(
        case("fn view() -> View { text(\"hi\") }"),
        RustCodeUse::default()
    );
    // Only the functions, by whole names: a system query naming sound
    // and video devices plays nothing, nor does an icon named `Video` or
    // a variable named `video`.
    assert_eq!(
        case("q(\"Win32_SoundDevice\"); q(\"Win32_VideoController\"); Icon::Video; let video = 1;"),
        RustCodeUse::default()
    );
    assert_eq!(
        case("let s = load_sound(src).await?;"),
        RustCodeUse {
            sound: true,
            media: true,
            ..Default::default()
        }
    );
    assert_eq!(
        case("let p = audio_player(src, PlayerSettings::default());"),
        RustCodeUse {
            media: true,
            ..Default::default()
        }
    );
    assert_eq!(
        case("nsh::video (url)"),
        RustCodeUse {
            media: true,
            ..Default::default()
        }
    );
    assert_eq!(
        case("use nsh_core::prelude::video as clip;"),
        RustCodeUse {
            media: true,
            ..Default::default()
        }
    );
    assert_eq!(
        case("web_view(url)"),
        RustCodeUse {
            web_view: true,
            ..Default::default()
        }
    );
    // A shader or GPU view, made or named by any of the names that keep
    // a Rust app's `shader` (`code_name_features`).
    for code in [
        "nsh_core::element::gpu_view().renderer(make)",
        "shader().source(SOURCE)",
        "let effect: ShaderEffect = glow();",
        "screen_transition(Fade)",
    ] {
        assert_eq!(
            case(code),
            RustCodeUse {
                shader: true,
                ..Default::default()
            },
            "{code}"
        );
    }
    assert_eq!(
        case("spawn(prompt_for_update(UpdatePromptOptions::default()));"),
        RustCodeUse {
            prompt_for_update: true,
            ..Default::default()
        }
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An app in `dir` with `crates` (package, directory), built against
/// this checkout.
fn app(dir: &Path, crates: &[(&str, PathBuf)], root: Option<RootConfig>) -> RustApp {
    let crates: Vec<AppCrate> = crates
        .iter()
        .map(|(package, dir)| AppCrate::new((*package).into(), dir.clone()))
        .collect();
    RustApp {
        dir: dir.to_owned(),
        workspace: dir.join(".nsh/rust"),
        nsh: Nsh::Source(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
        watched: crates.iter().map(|c| c.dir.clone()).collect(),
        watch_ignored: Vec::new(),
        crates,
        root,
        retargeted: false,
        unify: true,
        modules: Vec::new(),
        minimums: crate::apple::AppleMinimums::default(),
        ios_simulator: super::IosSimulatorConfig {
            app_id: "com.example.app".to_owned(),
            ..Default::default()
        },
        shared: false,
    }
}

/// A step names one or two crates and counts more, so its line stays
/// short.
#[test]
fn steps_name_two_crates_and_count_more() {
    let dir = Path::new("/app");
    let named = |packages: &[&str]| {
        let crates: Vec<(&str, PathBuf)> = packages.iter().map(|p| (*p, dir.join(p))).collect();
        let app = app(dir, &crates, None);
        (app.crates_what(), app.packages())
    };
    assert_eq!(
        named(&["charts"]),
        ("the Rust crate charts".to_owned(), "charts".to_owned())
    );
    assert_eq!(
        named(&["charts", "storage"]),
        (
            "the Rust crates charts, storage".to_owned(),
            "charts, storage".to_owned()
        )
    );
    assert_eq!(
        named(&["nsh-extra", "nsh-icon", "nsh-icon-lucide", "nsmetry"]),
        ("4 Rust crates".to_owned(), "4 crates".to_owned())
    );
}

/// Builds for an Apple system get the deployment target of the app's
/// packages (the raised one when the app raises it); one the user set
/// is theirs.
#[test]
fn apple_builds_set_the_deployment_target_the_user_has_not() {
    use std::process::Command;

    use crate::apple::AppleMinimums;
    let env = |cmd: &Command, name: &str| {
        cmd.get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    };
    let ios = "IPHONEOS_DEPLOYMENT_TARGET";
    let default = AppleMinimums::default();
    let mut cmd = Command::new("cargo");
    super::set_deployment_target(&mut cmd, Some("aarch64-apple-ios"), &default, |_| false);
    assert_eq!(env(&cmd, ios).as_deref(), Some(crate::apple::IOS_MINIMUM));

    let raised = AppleMinimums::of(&serde_json::json!({
        "ios": { "infoPlist": { "MinimumOSVersion": "16.4" } }
    }))
    .unwrap();
    let mut cmd = Command::new("cargo");
    super::set_deployment_target(&mut cmd, Some("aarch64-apple-ios-sim"), &raised, |_| false);
    assert_eq!(env(&cmd, ios).as_deref(), Some("16.4"));

    let mut cmd = Command::new("cargo");
    super::set_deployment_target(&mut cmd, Some("aarch64-apple-ios"), &raised, |name| {
        name == ios
    });
    assert!(cmd.get_envs().next().is_none());

    let mut cmd = Command::new("cargo");
    super::set_deployment_target(&mut cmd, Some("wasm32-unknown-unknown"), &raised, |_| false);
    assert!(cmd.get_envs().next().is_none());
}

#[test]
fn describing_alone_builds_with_an_empty_hack() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-web-hack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    write_crate(&native, "app-native", "", "");
    let mut app = app(&dir, &[("app-native", native)], None);
    app.unify = false;
    // A former session on this machine filled the hack.
    let hack = dir.join(".nsh/rust/hack/Cargo.toml");
    std::fs::create_dir_all(hack.parent().unwrap()).unwrap();
    std::fs::write(
        &hack,
        "# Generated by nsh\n[target.'x86_64-unknown-linux-gnu'.dependencies]\nwebkit6 = \"0.6\"\n",
    )
    .unwrap();
    std::fs::write(dir.join(".nsh/rust").join(HACK_KEY), "abc").unwrap();
    app.write_workspace().unwrap();
    let written = std::fs::read_to_string(&hack).unwrap();
    assert!(!written.contains("dependencies"), "{written}");
    // The key no longer names the hack there.
    assert!(!RustApp::hack_is_current(&dir.join(".nsh/rust"), "abc"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `nsh test` and `nsh check` taking turns: when the features `nsh
/// test` unifies are none, both write the same hack, so neither
/// changes it (Cargo works the features out again on every change),
/// and `nsh test` still finds the hack current for its key. A hack
/// with dependencies is emptied by `nsh check`, and `nsh test` works
/// it out again.
#[test]
fn check_and_test_write_one_empty_hack() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-hack-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    write_crate(&native, "app-native", "", "");
    let mut app = app(&dir, &[("app-native", native)], None);
    app.unify = false;
    let ws = app.workspace.clone();
    let hack = ws.join("hack/Cargo.toml");

    // `nsh test`: nothing to unify.
    app.write_hack(&ws, "abc", "").unwrap();
    let tested = std::fs::read(&hack).unwrap();
    let modified = std::fs::metadata(&hack).unwrap().modified().unwrap();
    // `nsh check`.
    app.write_workspace().unwrap();
    assert_eq!(std::fs::read(&hack).unwrap(), tested);
    assert_eq!(
        std::fs::metadata(&hack).unwrap().modified().unwrap(),
        modified
    );
    assert!(RustApp::hack_is_current(&ws, "abc"));
    // A change to what the hack is worked out from is seen.
    assert!(!RustApp::hack_is_current(&ws, "def"));

    // `nsh test` with features to unify, then `nsh check`.
    app.write_hack(&ws, "abc", "[dependencies]\nlog = \"0.4\"\n")
        .unwrap();
    assert!(RustApp::hack_is_current(&ws, "abc"));
    app.write_workspace().unwrap();
    assert_eq!(std::fs::read(&hack).unwrap(), tested);
    assert!(!RustApp::hack_is_current(&ws, "abc"));

    // The two side by side: `nsh check` empties the hack after `nsh
    // test` wrote it and before `nsh test` wrote its key.
    app.write_hack(&ws, "", "[dependencies]\nlog = \"0.4\"\n")
        .unwrap();
    let filled = std::fs::read_to_string(&hack).unwrap();
    app.write_workspace().unwrap();
    std::fs::write(
        ws.join(HACK_KEY),
        super::hack_key_line("abc", filled.as_bytes()),
    )
    .unwrap();
    assert!(!RustApp::hack_is_current(&ws, "abc"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `write` leaves a file whose contents are the same alone (Cargo
/// rebuilds on a newer manifest), and replaces one whose contents
/// changed with a new file renamed over it, leaving nothing beside it:
/// a reader opens the former file or the new one, never one being
/// written.
#[test]
fn write_renames_changed_contents_into_place() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-write-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let path = dir.join("hack/Cargo.toml");
    write(&path, "[package]\nname = \"one\"\n").unwrap();
    let first = fs::metadata(&path).unwrap();

    write(&path, "[package]\nname = \"one\"\n").unwrap();
    let same = fs::metadata(&path).unwrap();
    assert_eq!(same.modified().unwrap(), first.modified().unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        assert_eq!(same.ino(), first.ino());
    }

    // A reader that opened the former file keeps reading it whole.
    #[cfg(unix)]
    let mut former = fs::File::open(&path).unwrap();
    write(&path, "[package]\nname = \"two\"\n").unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[package]\nname = \"two\"\n"
    );
    #[cfg(unix)]
    {
        use std::{io::Read as _, os::unix::fs::MetadataExt as _};
        assert_ne!(fs::metadata(&path).unwrap().ino(), first.ino());
        let mut text = String::new();
        former.read_to_string(&mut text).unwrap();
        assert_eq!(text, "[package]\nname = \"one\"\n");
    }
    let names: Vec<_> = fs::read_dir(dir.join("hack"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["Cargo.toml"]);
    let _ = fs::remove_dir_all(&dir);
}

/// A rename refused for permission (on Windows, the file held open
/// without delete sharing) writes the contents in place, as before
/// `write` renamed; any other failure stays an error. Either way the
/// partial file is removed.
#[test]
fn write_in_place_when_the_rename_is_refused() {
    use std::io::{Error, ErrorKind};
    let dir = std::env::temp_dir().join(format!("nsh-rust-in-place-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Cargo.toml");
    let partial = dir.join(".Cargo.toml.1-0.partial");
    fs::write(&path, "old").unwrap();

    fs::write(&partial, "new").unwrap();
    let refused = Err(Error::from(ErrorKind::PermissionDenied));
    super::put_in_place(refused, &partial, &path, "new").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    assert!(!partial.exists());

    fs::write(&partial, "newer").unwrap();
    let failed = Err(Error::from(ErrorKind::NotFound));
    let err = super::put_in_place(failed, &partial, &path, "newer").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    assert!(!partial.exists());
    let _ = fs::remove_dir_all(&dir);
}

/// The hack is named after the app's crates: when they change, one
/// left in the workspace is written again under the new name, or the
/// other members' dependency on it finds no package.
#[test]
fn hack_follows_a_change_of_crates() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-hack-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (one, two) = (dir.join("one"), dir.join("two"));
    write_crate(&one, "app-one", "", "");
    write_crate(&two, "app-two", "", "");
    let before = app(&dir, &[("app-one", one.clone())], None);
    let mut after = app(&dir, &[("app-one", one), ("app-two", two)], None);
    after.unify = false;
    let ws = after.workspace.clone();
    let hack = ws.join("hack/Cargo.toml");
    let name = |app: &RustApp| format!("\nname = {:?}\n", app.bin("hack"));
    assert_ne!(name(&before), name(&after));
    let filled = "[dependencies]\nlog = \"0.4\"\n";

    // The placeholder replaces a filled hack of the former crates...
    before.write_hack(&ws, "abc", filled).unwrap();
    after.write_hack_placeholder(&ws).unwrap();
    let written = std::fs::read_to_string(&hack).unwrap();
    assert!(written.contains(&name(&after)), "{written}");
    assert!(!written.contains("dependencies"), "{written}");
    // ...and keeps one of the current crates.
    after.write_hack(&ws, "abc", filled).unwrap();
    after.write_hack_placeholder(&ws).unwrap();
    assert!(RustApp::hack_is_current(&ws, "abc"));

    // Describing alone rewrites an empty hack of the former crates.
    before.write_hack(&ws, "", "").unwrap();
    after.write_workspace().unwrap();
    let written = std::fs::read_to_string(&hack).unwrap();
    assert!(written.contains(&name(&after)), "{written}");
    assert!(!written.contains(&name(&before)), "{written}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes the crate `package` in `dir` with `lib` as its `src/lib.rs`
/// and `deps` in its `[dependencies]`.
fn write_crate(dir: &Path, package: &str, lib: &str, deps: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}"),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), lib).unwrap();
}

#[test]
fn a_crate_ships_svgs_when_its_assets_hold_one() {
    let dir = std::env::temp_dir().join(format!("nsh-ships-svgs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let crate_dir = dir.join("charts");
    write_crate(&crate_dir, "charts", "pub fn x() {}\n", "");
    let app = AppCrate::new("charts".into(), crate_dir.clone());
    assert!(!app.ships_svgs());

    std::fs::create_dir_all(crate_dir.join("assets/icons")).unwrap();
    std::fs::write(crate_dir.join("assets/icons/dash.svg"), "<svg/>").unwrap();
    assert!(app.ships_svgs());

    // The extension is case-insensitive, and other files don't count.
    std::fs::remove_file(crate_dir.join("assets/icons/dash.svg")).unwrap();
    std::fs::write(crate_dir.join("assets/logo.SVG"), "<svg/>").unwrap();
    assert!(app.ships_svgs());
    std::fs::remove_file(crate_dir.join("assets/logo.SVG")).unwrap();
    std::fs::write(crate_dir.join("assets/icon.png"), "").unwrap();
    assert!(!app.ships_svgs());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crate_declares_nsh_core_when_its_manifest_depends_on_it() {
    let dir = std::env::temp_dir().join(format!("nsh-declares-core-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let crate_dir = dir.join("charts");
    write_crate(&crate_dir, "charts", "", "nsh-core = \"0.8\"\n");
    let app = AppCrate::new("charts".into(), crate_dir.clone());
    assert!(app.declares_nsh_core());

    let plain_dir = dir.join("plain");
    write_crate(&plain_dir, "plain", "", "");
    let plain = AppCrate::new("plain".into(), plain_dir);
    assert!(!plain.declares_nsh_core());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_crates_assets_are_its_code() {
    let mut app = app(
        Path::new("/app"),
        &[("app-native", "/app/native".into())],
        None,
    );
    app.watched.push("/shared/ui".into());
    for (path, rust) in [
        ("/app/native/src/lib.rs", true),
        ("/app/native/src/tests.rs", true),
        ("/app/native/src/tests/mod.rs", true),
        ("/app/native/build.rs", true),
        ("/app/native/Cargo.toml", true),
        ("/app/native/Cargo.lock", false),
        ("/app/native/tests.rs", true),
        ("/app/native/tests_helper/mod.rs", true),
        // `asset!` reads them when the crate builds.
        ("/app/native/assets/logo@2x.png", true),
        ("/app/native/assets/fonts/Script.ttf", true),
        ("/app/native/target/debug/build.rs", false),
        ("/app/native/tests/integration.rs", false),
        ("/app/native/tests/common/mod.rs", false),
        ("/app/native/examples/demo.rs", false),
        ("/app/native/benches/throughput.rs", false),
        ("/app/native/.nsh/rust/test/main.rs", false),
        ("/app/native/.git/hooks/build.rs", false),
        ("/app/native/README.md", false),
        ("/app/App.tsx", false),
        // A local crate the app's crates depend on.
        ("/shared/ui/src/card.rs", true),
        ("/shared/ui/src/tests.rs", true),
        ("/shared/ui/tests/integration.rs", false),
        ("/shared/ui/examples/demo.rs", false),
        ("/shared/ui/benches/throughput.rs", false),
        ("/shared/other.rs", false),
    ] {
        assert_eq!(app.is_rust(Path::new(path)), rust, "{path}");
    }
}

#[test]
fn what_builds_write_in_a_crate_is_not_its_code() {
    let app = app(
        Path::new("/app"),
        &[("app-native", "/app/native".into())],
        None,
    );
    let target = Some(Path::new("/app/native/build-cache"));
    for (path, rust) in [
        ("/app/native/src/lib.rs", true),
        ("/app/native/build-cache/debug/build/out.rs", false),
        ("/app/native/build-cache/Cargo.toml", false),
    ] {
        assert_eq!(app.is_rust_in(Path::new(path), target), rust, "{path}");
    }
}

#[test]
fn android_libraries_are_named_after_the_app() {
    let lib = |package: &str, file: &str| {
        let dir =
            std::env::temp_dir().join(format!("nsh-rust-android-{package}-{}", std::process::id()));
        let root = RootConfig {
            component: "App".into(),
            theme: None,
            appearance: None,
            app_id: None,
            status_bar: None,
            url_schemes: Vec::new(),
            links: None,
            window: None,
            application: None,
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        };
        let app = app(&dir, &[(package, dir.join("native"))], Some(root));
        app.write_workspace().unwrap();
        let manifest = std::fs::read_to_string(app.workspace.join(file)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let at = manifest.find("[lib]\nname = ").expect("a [lib]");
        manifest[at..].lines().nth(1).unwrap().to_owned()
    };
    for file in ["android/Cargo.toml", "rust-android/Cargo.toml"] {
        // Apps sharing CARGO_TARGET_DIR build libraries of their own.
        let (charts, notes) = (lib("charts", file), lib("notes", file));
        assert_ne!(charts, notes, "{file}");
        assert!(charts.contains("charts"), "{file}: {charts}");
    }
}

#[test]
fn rust_is_a_crate_or_a_list_of_them() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-crates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_crate(
        &dir.join("native/charts"),
        "charts",
        "#[native_module(\"app/charts\")]\nfn native(r: &mut Registry) {}\n",
        "",
    );
    write_crate(
        &dir.join("native/storage"),
        "storage",
        "use nsh_core::prelude::*;\n\n#[nsh_core::element::native_module( \"app/storage\" )]\nfn native(r: &mut Registry) {}\n",
        "",
    );
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    let packages = |rust: &str| -> Vec<String> {
        super::crates(&dir, &json(rust))
            .unwrap()
            .into_iter()
            .map(|c| c.package)
            .collect()
    };
    assert_eq!(packages(r#""native/charts""#), ["charts"]);
    assert_eq!(
        packages(r#"["native/charts", "native/storage"]"#),
        ["charts", "storage"]
    );
    let crates = super::crates(&dir, &json(r#"["native/storage"]"#)).unwrap();
    assert_eq!(
        crates[0].dir,
        dunce::canonicalize(dir.join("native/storage")).unwrap()
    );
    assert_eq!(crates[0].name(), "app_storage");
    let error = |rust: &str| super::crates(&dir, &json(rust)).unwrap_err().to_string();
    for bad in ["[]", "1", "[\"native/charts\", 2]", "{}"] {
        assert!(error(bad).contains("a list of them"), "{bad}");
    }
    assert!(error(r#"["native/nothing"]"#).contains("no crate at native/nothing"));
    // The same crate twice, by two paths.
    assert!(
        error(r#"["native/charts", "native/../native/charts"]"#)
            .contains("lists the crate native/charts twice")
    );
    // Two packages of one name (Cargo takes `-` as `_`).
    write_crate(&dir.join("native/charts-2"), "charts", "", "");
    write_crate(&dir.join("native/my-ui"), "my-ui", "", "");
    write_crate(&dir.join("native/my_ui"), "my_ui", "", "");
    let same = error(r#"["native/charts", "native/charts-2"]"#);
    assert!(
        same.contains("native/charts and native/charts-2 are both the package `charts`"),
        "{same}"
    );
    assert!(
        error(r#"["native/my-ui", "native/my_ui"]"#)
            .contains("are the packages `my-ui` and `my_ui`, one name to Cargo")
    );
    // Two crates of one specifier: one import could not tell them apart.
    write_crate(
        &dir.join("native/charts-copy"),
        "charts-copy",
        "#[native_module(\"app/charts\")]\nfn native(r: &mut Registry) {}\n",
        "",
    );
    let same = error(r#"["native/charts", "native/charts-copy"]"#);
    assert!(
        same.contains(
            "native/charts and native/charts-copy both have `#[native_module(\"app/charts\")]`"
        ),
        "{same}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_entry_that_registers_nothing_is_told_apart() {
    // nsmetry 0.1.1's root, as published.
    let nsmetry = "//! nsmetry's native part (`nsmetry/native`), deliberately empty.\n\
         //!\n//! It registers nothing.\n\n\
         use nsh_core::prelude::*;\n\n\
         #[native_module(\"nsmetry/native\")]\n\
         fn native(_registry: &mut Registry) {}\n";
    for empty in [
        nsmetry,
        "#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#![allow(unused)]\nuse nsh_core::{prelude::*, Registry};\n/* entry */\n\
         #[nsh_core::element::native_module( \"a\" )]\npub fn native(\n    _r: &mut Registry,\n) {\n    // nothing\n}\n",
    ] {
        assert!(super::is_empty_entry(empty), "{empty}");
    }
    for registers in [
        "#[native_module(\"a\")]\nfn native(r: &mut Registry) { r.module::<A>(); }\n",
        "#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\nmod gauge;\n",
        "mod gauge;\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n#[native_components]\nfn c() {}\n",
        "use side_effects as _;\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#![cfg(target_os = \"ios\")]\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#[cfg(target_os = \"ios\")]\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\nstatic X: u8 = 0;\n",
        "use side_effects::{self as _};\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "use acme::Gauge;\n#[native_module(\"a\")]\nfn native(r: &mut Registry) {}\n",
        "#[native_module(\"a\"\nfn native(r: &mut Registry) {}\n",
        "#[native_module(\"a//b\")]\nfn native(r: &mut Registry) {}\nmod x;\n",
        "#[native_module(\"é\")]\nfn native(r: &mut Registry) { é(); }\n",
        "fn native(r: &mut Registry) {}\n",
        "pub fn backend() {}\n",
        "",
    ] {
        assert!(!super::is_empty_entry(registers), "{registers}");
    }
}

#[test]
fn specifiers_and_path_dependencies_come_from_the_crates() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-deps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let nsh = dir.join("nsh");
    write_crate(&nsh.join("crates/nsh-core"), "nsh-core", "", "");
    write_crate(&dir.join("shared/base"), "base", "", "");
    write_crate(
        &dir.join("shared/ui"),
        "ui",
        "",
        "base = { version = \"1\", path = '../base' }\n",
    );
    write_crate(
        &dir.join("app/charts"),
        "charts",
        "// #[native_module(\"commented/out\")]\n#[native_module(\"app/charts\")]\nfn native(r: &mut Registry) {}\n",
        &format!(
            "nsh-core = {{ path = {:?} }}\nui = {{ path = \"../../shared/ui\" }}\nlog = \"0.4\"\n\n\
             [dev-dependencies]\ntest-only = {{ path = \"../test-only\" }}\n",
            nsh.join("crates/nsh-core").to_string_lossy()
        ),
    );
    write_crate(
        &dir.join("app/storage"),
        "storage",
        "",
        "\n[target.'cfg(unix)'.dependencies.ui]\npath = \"../../shared/ui\"\n",
    );
    std::fs::write(
        dir.join("app/storage/Cargo.toml"),
        std::fs::read_to_string(dir.join("app/storage/Cargo.toml")).unwrap()
            + "\n[lib]\npath = \"lib/root.rs\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("app/storage/lib")).unwrap();
    std::fs::write(
        dir.join("app/storage/lib/root.rs"),
        "#[native_module(\"app/storage\")]\nfn native(r: &mut Registry) {}\n",
    )
    .unwrap();
    assert_eq!(
        super::specifier_of(&dir.join("app/charts")).as_deref(),
        Some("app/charts")
    );
    assert_eq!(
        super::specifier_of(&dir.join("app/storage")).as_deref(),
        Some("app/storage")
    );
    assert_eq!(super::specifier_of(&dir.join("shared/ui")), None);
    let crates = super::crates(&dir, &serde_json::json!(["app/charts", "app/storage"])).unwrap();
    // The crates, then the local crates they build with (not nsh's, not
    // their dev-dependencies), each once.
    let canonical = |p: &str| dunce::canonicalize(dir.join(p)).unwrap();
    assert_eq!(
        super::watched(&crates, Some(&nsh)),
        [
            canonical("app/charts"),
            canonical("app/storage"),
            canonical("shared/ui"),
            canonical("shared/base"),
        ]
    );
    for (line, value) in [
        ("path = \"../a\"", Some("../a")),
        ("x = { version = \"1\", path = \"../a\" }", Some("../a")),
        ("x = {path='../a'}", Some("../a")),
        ("xpath = \"../a\"", None),
        ("path-x = \"../a\"", None),
        ("x = \"1\"", None),
    ] {
        assert_eq!(super::toml_string(line, "path").as_deref(), value, "{line}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_names_come_from_the_package_table() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("Cargo.toml");
    std::fs::write(
        &manifest,
        "[workspace]\nname = \"no\"\n\n[package]\nname = \"gallery-native\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    assert_eq!(super::package_name(&manifest).unwrap(), "gallery-native");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rust_app_declares_its_root_theme_and_appearance() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-root-{}", std::process::id()));
    let ws = dir.join(".nsh/rust");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(dir.join("theme.json"), r#"{ "name": "t", "colors": {} }"#).ok();
    let config = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
    let root = super::root_config(
        &dir,
        &config(r#"{ "root": "shell::Gallery", "appearance": "dark" }"#),
        &ws,
        None,
    )
    .unwrap();
    assert_eq!(root.component, "shell::Gallery");
    assert_eq!(root.appearance.as_deref(), Some("dark"));
    assert_eq!(root.theme, None);
    // `"system"` is the system's appearance: nothing to set.
    let root = super::root_config(
        &dir,
        &config(r#"{ "root": "App", "appearance": "system" }"#),
        &ws,
        None,
    )
    .unwrap();
    assert_eq!(root.appearance, None);
    for bad in [
        r#"{ "root": "my app" }"#,
        r#"{ "root": "App<T>" }"#,
        r#"{ "root": 1 }"#,
    ] {
        assert!(
            super::root_config(&dir, &config(bad), &ws, None).is_err(),
            "{bad}"
        );
    }
    // A value of a newer NSH (or a typo) is warned of and left out.
    let root = super::root_config(
        &dir,
        &config(r#"{ "root": "App", "appearance": "dim" }"#),
        &ws,
        None,
    )
    .unwrap();
    assert_eq!(root.appearance, None);
    let root = super::root_config(
        &dir,
        &config(r#"{ "root": "App", "statusBar": { "foreground": "light" } }"#),
        &ws,
        None,
    )
    .unwrap();
    assert_eq!(
        root.status_bar.as_deref(),
        Some(r#"{"foreground":"light"}"#)
    );
    for bad in [
        r#""light""#,
        r#"{ "foreground": "dim" }"#,
        r#"{ "hidden": "yes" }"#,
    ] {
        let json = format!(r#"{{ "root": "App", "statusBar": {bad} }}"#);
        assert!(
            super::root_config(&dir, &config(&json), &ws, None).is_ok(),
            "{bad}"
        );
    }
    let code = super::root_fn(
        "#[cfg(x)]\n",
        "app_native",
        &super::RootConfig {
            component: "App".into(),
            theme: Some("/app/theme.json".into()),
            appearance: Some("dark".into()),
            app_id: Some("com.example.app".into()),
            status_bar: Some(r#"{"foreground":"light","hidden":false}"#.into()),
            url_schemes: vec!["myapp".into()],
            links: Some(r#"{"links":[{"host":"example.com","paths":["/orders/*"]}]}"#.into()),
            window: Some(r#"{"defaultSize":{"width":900,"height":600},"title":"Notes"}"#.into()),
            application: Some(r#"{"quitMode":"platform"}"#.into()),
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        },
    );
    for line in [
        "#[cfg(x)]\nfn app_root() -> nsh_core::element::Root {",
        "nsh_core::element::Root::of::<app_native::App>()",
        "include_str!(\"/app/theme.json\")",
        ".appearance(nsh_core::element::Appearance::Dark)",
        ".application_json(",
        ".main_window_json(",
        ".status_bar(",
        ".app_id(\"com.example.app\")",
        ".url_schemes([\"myapp\"])",
        r#".links_json("{\"links\":[{\"host\":\"example.com\",\"paths\":[\"/orders/*\"]}]}")"#,
        r#".app_info_json("{}")"#,
        ".status_bar(nsh_core::StatusBarSetting::default().foreground(nsh_core::StatusBarStyle::Light).hidden(false))",
        r#".main_window_json("{\"defaultSize\":{\"width\":900,\"height\":600},\"title\":\"Notes\"}")"#,
    ] {
        assert!(code.contains(line), "no {line:?} in\n{code}");
    }
    // The web links, then the schemes, which `links_json` would reset.
    assert!(
        code.find(".links_json(") < code.find(".url_schemes("),
        "{code}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rust_app_reports_nsh_jsons_or_its_packages_identity() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-info-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let read = |json: &str, package| {
        std::fs::write(dir.join("nsh.json"), json).unwrap();
        let config = serde_json::from_str(json).unwrap();
        let info = super::app_info_json(&dir, &config, package, None).unwrap();
        serde_json::from_str::<serde_json::Value>(&info).unwrap()
    };
    let json =
        r#"{ "root": "App", "id": "com.example.orders", "name": "Orders", "version": "2.1.0" }"#;
    // In development: `nsh.json`'s, as a TSX app's `appInfo()` reports it.
    assert_eq!(
        read(json, None),
        serde_json::json!({
            "id": "com.example.orders", "name": "Orders", "version": "2.1.0", "build": null,
            "development": true,
        })
    );
    // A package's, its flags first.
    let flags = super::PackageIdentity {
        version: Some("3.0.0".into()),
        build: Some(9),
        ..Default::default()
    };
    assert_eq!(
        read(json, Some(flags)),
        serde_json::json!({
            "id": "com.example.orders", "name": "Orders", "version": "3.0.0", "build": 9,
            "development": false,
        })
    );
    // With the package writers' defaults where nothing gives them.
    let info = read(
        r#"{ "root": "App", "id": "com.example.orders", "name": "Orders" }"#,
        Some(super::PackageIdentity::default()),
    );
    assert_eq!(info["version"], "1.0.0");
    assert_eq!(info["build"], 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_android_rust_root_uses_the_platform_identity() {
    use nsh_core::platform::Os;
    let dir = std::env::temp_dir().join(format!("nsh-rust-android-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = r#"{ "root": "App", "id": "com.acme.notes-app.2x" }"#;
    std::fs::write(dir.join("nsh.json"), config).unwrap();
    let config = serde_json::from_str(config).unwrap();
    for (target, id) in [
        (Os::Android, "com.acme.notes_app.a2x"),
        (Os::Ios, "com.acme.notes-app.2x"),
    ] {
        let root = super::root_config(&dir, &config, &dir, Some(target)).unwrap();
        assert_eq!(root.app_id.as_deref(), Some(id));
        let info: serde_json::Value = serde_json::from_str(&root.app_info).unwrap();
        assert_eq!(info["id"], id);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_rust_app_declares_its_capabilities() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-caps-{}", std::process::id()));
    let ws = dir.join(".nsh/rust");
    std::fs::create_dir_all(&ws).unwrap();
    let config = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
    let root = super::root_config(&dir, &config(r#"{ "root": "App" }"#), &ws, None).unwrap();
    assert_eq!(root.capabilities, None);
    // What this NSH does not know is not granted; the rest is kept.
    let root = super::root_config(
        &dir,
        &config(
            r#"{ "root": "App", "capabilities": { "openUrl": { "schemes": ["https"] }, "bluetooth": true } }"#,
        ),
        &ws,
        None,
    )
    .unwrap();
    let json = root.capabilities.clone().unwrap();
    let read = nsh_core::access::Capabilities::from_json(&config(&json)).unwrap();
    let expected = nsh_core::access::Capabilities::from_json(&config(
        r#"{ "openUrl": { "schemes": ["https"] } }"#,
    ))
    .unwrap();
    assert_eq!(read, expected);
    let code = super::root_fn("", "app_native", &root);
    assert!(
        code.contains(&format!(".capabilities_json({json:?})")),
        "{code}"
    );
    // A declaration that is no object grants nothing.
    let root = super::root_config(
        &dir,
        &config(r#"{ "root": "App", "capabilities": 1 }"#),
        &ws,
        None,
    )
    .unwrap();
    let read =
        nsh_core::access::Capabilities::from_json(&config(&root.capabilities.unwrap())).unwrap();
    assert_eq!(read, nsh_core::access::Capabilities::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rust_app_s_runners_take_the_features_its_crates_turn_on() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-features-{}", std::process::id()));
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(
        native.join("Cargo.toml"),
        "[package]\nname = \"app-native\"\n\n[dependencies]\n\
         nsh-base = { version = \"0.8\", default-features = false }\n\n\
         [target.'cfg(target_os = \"android\")'.dependencies]\n\
         nsh-platform-android = { version = \"0.8\", default-features = false, features = [\"svg\"] }\n\n\
         [dev-dependencies]\nnsh-platform-linux = \"0.8\"\n",
    )
    .unwrap();
    assert!(super::declares(&native, "nsh-base"));
    assert!(super::declares(&native, "nsh-platform-android"));
    // Dev dependencies are not in a package.
    assert!(!super::declares(&native, "nsh-platform-linux"));
    let app = app(&dir, &[("app-native", native.clone())], None);
    // Cargo adds features: the runner names none of its own (#3961).
    let android = app.rust_platform_keys("nsh-platform-android");
    assert_eq!(android, ", default-features = false");
    assert_eq!(app.rust_base_keys(), ", default-features = false");
    // A platform crate the app does not name keeps all but `js`.
    assert_eq!(
        app.rust_platform_keys("nsh-platform-linux"),
        super::rust_app_platform("nsh-platform-linux")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rust_app_gets_runners_without_js() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-runners-{}", std::process::id()));
    let app = app(
        &dir,
        &[("app-native", dir.join("native"))],
        Some(super::RootConfig {
            component: "App".into(),
            theme: None,
            appearance: None,
            app_id: None,
            status_bar: None,
            url_schemes: Vec::new(),
            links: None,
            window: None,
            application: None,
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        }),
    );
    app.write_workspace().unwrap();
    app.write_web_lib(&app.workspace, &[]).unwrap();
    app.write_rust_web_lib(&app.workspace, &[]).unwrap();
    let read = |file: &str| std::fs::read_to_string(app.workspace.join(file)).unwrap();
    let manifest = read("Cargo.toml");
    assert!(manifest.contains("\"rust-linux\", \"rust-macos\", \"rust-windows\", \"rust-ios\", \"rust-android\", \"rust-web\", \"rust-app\"]"), "{manifest}");
    for (dir, lib, platform) in [
        ("rust-linux", "nsh-linux-app", "nsh-platform-linux"),
        ("rust-macos", "nsh-macos-app", "nsh-platform-macos"),
        ("rust-windows", "nsh-windows-app", "nsh-platform-windows"),
        ("rust-ios", "nsh-ios-app", "nsh-platform-ios"),
    ] {
        let cargo = read(&format!("{dir}/Cargo.toml"));
        // No `js`: the runner links no QuickJS.
        assert!(cargo.contains(&format!("{lib} = {{ path =")), "{cargo}");
        assert!(
            cargo.contains(&format!("{platform} = {{ path =")),
            "{cargo}"
        );
        assert_eq!(
            cargo.matches("default-features = false").count(),
            2,
            "{cargo}"
        );
        let main = read(&format!("{dir}/main.rs"));
        assert!(
            main.contains(&format!("{}::run_rust(app_root())", lib.replace('-', "_"))),
            "{main}"
        );
        assert!(
            main.contains("nsh_core::element::Root::of::<app_app_native::App>()"),
            "{main}"
        );
    }
    // Optional platform features come from the app, not its runner.
    assert!(!read("rust-linux/Cargo.toml").contains("webview"));
    // `net` only on the platform crates that have it: a feature a crate
    // lacks fails the resolution of the whole workspace.
    for (dir, net) in [
        ("rust-linux", true),
        ("rust-windows", true),
        ("rust-macos", false),
        ("rust-ios", false),
        ("rust-android", false),
    ] {
        let cargo = read(&format!("{dir}/Cargo.toml"));
        assert_eq!(cargo.contains("\"net\""), net, "{cargo}");
    }
    let android = read("rust-android/lib.rs");
    assert!(android.contains("nsh::main!(app_root());"), "{android}");
    assert!(android.contains("nsh::ui_sets!(vec![nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part])"), "{android}");
    assert!(!android.contains("nsh_base::registry()"), "{android}");
    assert!(read("rust-android/Cargo.toml").contains("default-features = false"));
    // A TSX app's Android library names its features itself: all by
    // default, so `nsh package` can turn off those it does not use.
    let lib = read("android/Cargo.toml");
    assert_eq!(lib.matches("default-features = false").count(), 2, "{lib}");
    assert!(
        lib.contains("plot = [\"nsh-platform-android/plot\"]"),
        "{lib}"
    );
    assert!(lib.contains("default = [\"js\", \"shader\""), "{lib}");
    let web = read("rust-web/lib.rs");
    // The theme stays in the main module. Even the core controls must
    // be reachable only by type or through their own gates.
    assert!(web.contains("nsh_platform_web::rust_app!(vec![nsh_base::registry_of([]), set_app_app_native()], app_root());"), "{web}");
    assert!(!web.contains("nsh_base::registry()"), "{web}");
    assert!(!web.contains("nsh_base::parts::core"), "{web}");
    let rust_web_cargo = read("rust-web/Cargo.toml");
    assert_eq!(
        rust_web_cargo.matches("default-features = false").count(),
        2,
        "{rust_web_cargo}"
    );
    assert!(
        !rust_web_cargo.contains("\"highlight\""),
        "{rust_web_cargo}"
    );
    // Linkable for `nsh package`, as the TSX app's runtime.
    assert!(rust_web_cargo.contains("linkable = [\"nsh-platform-web/linkable\"]"));
    assert!(read("rust-web/build.rs").contains("-zstack-size=8388608"));
    // Its headless runner opens the root for the tests.
    let test = read("test/main.rs");
    assert!(
        test.contains(
            "nsh_testing::runner(vec![nsh_base::registry(), set_app_app_native()], Some(app_root))"
        ),
        "{test}"
    );
    assert!(
        test.contains("nsh_core::element::Root::of::<app_app_native::App>()"),
        "{test}"
    );
    // Platforms outside NSH start the root and sets of `nsh_rust_app`.
    let rust_app = read("rust-app/lib.rs");
    assert!(rust_app.contains("pub fn ui_sets() -> Vec<nsh_core::element::Registry> {\n    vec![nsh_base::registry(), set_app_app_native()]\n}"), "{rust_app}");
    assert!(rust_app.contains("pub fn app_ui_sets() -> Vec<nsh_core::element::Registry> {\n    vec![set_app_app_native()]\n}"), "{rust_app}");
    assert!(
        rust_app.contains("pub fn root() -> nsh_core::element::Root {\n    app_root()\n}"),
        "{rust_app}"
    );
    assert!(
        rust_app.contains("nsh_core::element::Root::of::<app_app_native::App>()"),
        "{rust_app}"
    );
    assert!(read("rust-app/Cargo.toml").contains("name = \"nsh_rust_app\""));
    // GPUI has no runner: a Rust app is embedded in GPUI apps instead.
    app.gpui_workspace().unwrap();
    assert!(!read("gpui/Cargo.toml").contains("rust-gpui"));
    // Its development hosts run the root when a test session says so
    // (`nsh test --target`); its release runners are the `rust-*` ones.
    for (dir, platform) in [
        ("linux-host", "nsh_platform_linux"),
        ("macos-host", "nsh_platform_macos"),
        ("windows-host", "nsh_platform_windows"),
        ("ios-host", "nsh_platform_ios"),
        ("gpui/gpui-host", "nsh_platform_gpui"),
    ] {
        let main = read(&format!("{dir}/main.rs"));
        assert!(
            main.contains(&format!("{platform}::set_root(app_root);")),
            "{main}"
        );
        assert!(
            main.contains("nsh_core::element::Root::of::<app_app_native::App>()"),
            "{main}"
        );
    }
    assert!(!read("macos-app/main.rs").contains("set_root"));
    let android = read("android/lib.rs");
    assert!(android.contains("nsh::root!(app_root());"), "{android}");
    let web = read("web/lib.rs");
    assert!(web.contains("nsh_platform_web::rust_app!(vec![nsh_base::registry(), set_app_app_native()], app_root());"), "{web}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Rust app whose code calls `prompt_for_update` registers
/// `nsh/base`'s `text_view` part in its desktop runners, whose setup
/// installs the prompt's window; without it the core asks in the
/// system's alert. iOS and Android ask there anyway, and an app that
/// never prompts keeps the core part alone.
#[test]
fn a_rust_app_that_prompts_for_update_keeps_the_window_on_the_desktops() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-prompt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native = dir.join("native");
    std::fs::create_dir_all(native.join("src")).unwrap();
    let app = app(
        &dir,
        &[("app-native", native.clone())],
        Some(super::RootConfig {
            component: "App".into(),
            theme: None,
            appearance: None,
            app_id: None,
            status_bar: None,
            url_schemes: Vec::new(),
            links: None,
            window: None,
            application: None,
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        }),
    );
    let read = |file: &str| std::fs::read_to_string(app.workspace.join(file)).unwrap();
    let core = "vec![nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part]), set_app_app_native()]";
    let with_window = "vec![nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part, \
                       nsh_base::parts::text_view as nsh_base::parts::Part]), set_app_app_native()]";
    let generated = |code: &str| {
        std::fs::write(native.join("src/lib.rs"), code).unwrap();
        app.write_workspace().unwrap();
        [
            "rust-linux/main.rs",
            "rust-macos/main.rs",
            "rust-windows/main.rs",
            "rust-ios/main.rs",
            "rust-android/lib.rs",
        ]
        .map(read)
    };
    let [linux, macos, windows, ios, android] = generated(
        "use nsh_core::runtime::{UpdatePromptOptions, prompt_for_update};\n\
         fn start() { spawn(prompt_for_update(UpdatePromptOptions::default().quiet(true))); }",
    );
    for main in [&linux, &macos, &windows] {
        assert!(
            main.contains(&format!("::set_ui_sets({with_window});")),
            "{main}"
        );
    }
    assert!(ios.contains(&format!("::set_ui_sets({core});")), "{ios}");
    assert!(
        android.contains(&format!("nsh::ui_sets!({core});")),
        "{android}"
    );
    // Only the function, by its whole name.
    let [linux, macos, windows, ..] =
        generated("fn view() -> View { text(\"my_prompt_for_update_label\") }");
    for main in [&linux, &macos, &windows] {
        assert!(main.contains(&format!("::set_ui_sets({core});")), "{main}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A set made of parts (`#[native_module]`) has a gate per
/// part in the web runtime, each naming its part's function alone, and
/// no function for the whole set; a set of one function keeps its one
/// gate.
#[test]
fn the_web_runtime_gates_a_set_made_of_parts_part_by_part() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-web-parts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = app(
        &dir,
        &[("ui", dir.join("ui")), ("app-storage", dir.join("storage"))],
        None,
    );
    app.write_workspace().unwrap();
    // Written once the app is described: not before.
    assert!(!app.workspace.join("web/lib.rs").exists());
    let part = |name: &str, exports: &[&str]| {
        let mut part = super::PartDescription::default();
        part.name = name.to_owned();
        part.exports = exports.iter().map(|e| (*e).to_owned()).collect();
        part
    };
    let described = [
        crate::web::AppSet {
            specifier: "app_ui".to_owned(),
            parts: vec![
                part("button", &["Button"]),
                part("date_picker", &["DatePicker"]),
                // Named by a keyword.
                part("type", &["Type"]),
            ],
            ..crate::web::AppSet::default()
        },
        crate::web::AppSet {
            specifier: "app_app_storage".to_owned(),
            ..crate::web::AppSet::default()
        },
    ];
    app.write_web_lib(&app.workspace, &described).unwrap();
    let lib = std::fs::read_to_string(app.workspace.join("web/lib.rs")).unwrap();
    let wasm = "#[cfg(target_arch = \"wasm32\")]\n";
    for line in [
        // Each with its place among the set's parts.
        format!(
            "{wasm}nsh_platform_web::ui_set_part!(nsh_ui_set_app_ui__button, \"app_ui\", \"button\", 0, app_ui::__nsh_native_part_button);\n"
        ),
        format!(
            "{wasm}nsh_platform_web::ui_set_part!(nsh_ui_set_app_ui__date_picker, \"app_ui\", \"date_picker\", 1, app_ui::__nsh_native_part_date_picker);\n"
        ),
        format!(
            "{wasm}nsh_platform_web::ui_set_part!(nsh_ui_set_app_ui__type, \"app_ui\", \"type\", 2, app_ui::__nsh_native_part_type);\n"
        ),
        format!(
            "{wasm}nsh_platform_web::ui_set!(nsh_ui_set_app_app_storage, set_app_app_storage());\n"
        ),
        format!("{wasm}fn set_app_app_storage() -> nsh_core::element::Registry {{"),
    ] {
        assert!(lib.contains(&line), "no {line:?} in\n{lib}");
    }
    // Which part registers each component, for Rust code that makes one
    // only by name (#6538): a gate of its own, which `nsh package` keeps
    // only when such a part is split off.
    assert!(
        lib.contains(&format!(
            "{wasm}#[unsafe(no_mangle)]\n{wasm}pub extern \"C\" fn nsh_feature_app_parts() {{\n    \
             nsh_platform_web::ui_set_parts_on_demand(&[\n        \
             (\"Button\", \"nsh_ui_set_app_ui__button\"),\n        \
             (\"DatePicker\", \"nsh_ui_set_app_ui__date_picker\"),\n        \
             (\"Type\", \"nsh_ui_set_app_ui__type\"),\n    ]);\n}}\n"
        )),
        "{lib}"
    );
    let web = std::fs::read_to_string(app.workspace.join("web/Cargo.toml")).unwrap();
    assert!(web.contains("features = [\"app-parts\"]"), "{web}");
    // The whole set's gate and function would link every part.
    assert!(!lib.contains("nsh_ui_set_app_ui,"), "{lib}");
    assert!(!lib.contains("set_app_ui()"), "{lib}");
    // Only sets made of parts: no function for a set, nor nsh's stand-in.
    let ui = super::RustApp {
        crates: vec![AppCrate::new("ui".into(), dir.join("ui"))],
        ..app
    };
    ui.write_web_lib(&ui.workspace, &described[..1]).unwrap();
    let lib = std::fs::read_to_string(ui.workspace.join("web/lib.rs")).unwrap();
    assert!(!lib.contains("fn set_app_"), "{lib}");
    // No set made of parts: no table.
    ui.write_web_lib(&ui.workspace, &described[1..]).unwrap();
    let none = std::fs::read_to_string(ui.workspace.join("web/lib.rs")).unwrap();
    assert!(!none.contains("nsh_feature_app_parts"), "{none}");
    assert!(!lib.contains("no_native_module"), "{lib}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Rust app's web runtime registers a set made of parts through a
/// gate per part, as the TSX runtime does, and tells the runtime which
/// components those parts register, so that one made by name loads its
/// part when first made; a set of one function stays in the sets it
/// starts with.
#[test]
fn a_rust_app_s_web_runtime_gates_a_set_made_of_parts() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-web-root-parts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = app(
        &dir,
        &[("ui", dir.join("ui")), ("app-storage", dir.join("storage"))],
        Some(super::RootConfig {
            component: "App".into(),
            theme: None,
            appearance: None,
            app_id: None,
            status_bar: None,
            url_schemes: Vec::new(),
            links: None,
            window: None,
            application: None,
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        }),
    );
    app.write_workspace().unwrap();
    // Written once the app is described: not before.
    assert!(!app.workspace.join("rust-web/lib.rs").exists());
    let part = |name: &str, exports: &[&str], set_level: bool| {
        let mut part = super::PartDescription::default();
        part.name = name.to_owned();
        part.exports = exports.iter().map(|e| (*e).to_owned()).collect();
        part.set_level = set_level;
        part
    };
    let described = [
        crate::web::AppSet {
            specifier: "app_ui".to_owned(),
            parts: vec![
                part("__set", &[], true),
                part("App", &["App"], false),
                part("Editor", &["Editor"], false),
            ],
            ..crate::web::AppSet::default()
        },
        crate::web::AppSet {
            specifier: "app_app_storage".to_owned(),
            ..crate::web::AppSet::default()
        },
    ];
    // Built with the feature that loads them.
    assert!(app.write_rust_web_lib(&app.workspace, &described).unwrap());
    let manifest = std::fs::read_to_string(app.workspace.join("rust-web/Cargo.toml")).unwrap();
    assert!(
        manifest.contains("app-parts = [\"nsh-platform-web/rust-app-parts\"]"),
        "{manifest}"
    );
    let lib = std::fs::read_to_string(app.workspace.join("rust-web/lib.rs")).unwrap();
    let wasm = "#[cfg(target_arch = \"wasm32\")]\n";
    for line in [
        format!("{wasm}nsh_platform_web::rust_app!(rust_web_sets(), app_root());\n"),
        // The theme and the set of one function, without `app_ui`.
        "    vec![nsh_base::registry_of([]), set_app_app_storage()]\n".to_owned(),
        // Not the root (`App`): the app makes it by type.
        "    nsh_platform_web::ui_set_parts_on_demand(&[\n        (\"Editor\", \"nsh_ui_set_app_ui__Editor\"),\n    ]);\n".to_owned(),
        format!(
            "{wasm}nsh_platform_web::ui_set_part!(nsh_ui_set_app_ui____set, \"app_ui\", \"__set\", 0, app_ui::__nsh_native_part___set);\n"
        ),
        format!(
            "{wasm}nsh_platform_web::ui_set_part!(nsh_ui_set_app_ui__Editor, \"app_ui\", \"Editor\", 2, app_ui::__nsh_native_part_Editor);\n"
        ),
        format!("{wasm}fn set_app_app_storage() -> nsh_core::element::Registry {{"),
        "nsh_core::element::Root::of::<app_ui::App>()".to_owned(),
    ] {
        assert!(lib.contains(&line), "no {line:?} in\n{lib}");
    }
    // The whole set's function would link every part.
    assert!(!lib.contains("fn set_app_ui()"), "{lib}");
    assert!(!lib.contains("set_app_ui(),"), "{lib}");
    // Undescribed, only sets of one function, or a set whose only
    // component in a part of its own is the root: as before, with
    // nothing to load on demand.
    let root_only = [crate::web::AppSet {
        specifier: "app_ui".to_owned(),
        parts: vec![part("__set", &[], true), part("App", &["App"], false)],
        ..crate::web::AppSet::default()
    }];
    for described in [&[][..], &root_only] {
        assert!(!app.write_rust_web_lib(&app.workspace, described).unwrap());
        let lib = std::fs::read_to_string(app.workspace.join("rust-web/lib.rs")).unwrap();
        assert!(lib.contains("nsh_platform_web::rust_app!(vec![nsh_base::registry_of([]), set_app_ui(), set_app_app_storage()], app_root());"), "{lib}");
        assert!(!lib.contains("ui_set_parts_on_demand"), "{lib}");
        assert!(!lib.contains("ui_set_part!"), "{lib}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tsx_app_has_no_rust_runners() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-tsx-{}", std::process::id()));
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    // No `rust-*` members (paths may hold the word: a checkout in
    // `yf-rust-exports`).
    assert!(!manifest.contains("\"rust-"), "{manifest}");
    assert!(!app.workspace.join("rust-web").exists());
    // Its headless runner runs the bytecode the CLI compiles for it.
    let test = std::fs::read_to_string(app.workspace.join("test/main.rs")).unwrap();
    assert!(
        test.contains(
            "nsh_testing::runner(vec![nsh_base::registry(), set_app_app_native()], None)"
        ) && !test.contains("app_root"),
        "{test}"
    );
    let cargo = std::fs::read_to_string(app.workspace.join("test/Cargo.toml")).unwrap();
    assert!(cargo.contains("features = [\"js\"]"), "{cargo}");
    assert!(
        cargo.lines().any(|line| line.starts_with("nsh-base = ")
            && line.contains("features = [\"emoji-picker\"]")),
        "{cargo}"
    );
    assert!(super::is_root(Path::new("/app/nsh.json")));
    assert!(!super::is_root(Path::new("/app/App.tsx")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An app crate on `nsh-platform-linux` (a native entry of its own), in
/// a workspace whose Linux host turns on the platform's `webview`:
/// `nsh test` builds the describing program and the headless runner
/// with the hack, and neither may need WebKitGTK.
#[test]
fn the_hack_leaves_the_hosts_web_views_out() {
    let crates_io = "registry+https://github.com/rust-lang/crates.io-index";
    let metadata = serde_json::json!({
        "workspace_members": ["describe", "hack", "linux-host"],
        "packages": [
            { "id": "describe", "name": "app-describe", "version": "0.0.0", "source": null, "manifest_path": "/ws/describe/Cargo.toml" },
            { "id": "hack", "name": "app-hack", "version": "0.0.0", "source": null, "manifest_path": "/ws/hack/Cargo.toml" },
            { "id": "linux-host", "name": "app-linux-host", "version": "0.0.0", "source": null, "manifest_path": "/ws/linux-host/Cargo.toml" },
            { "id": "native", "name": "app-native", "version": "0.1.0", "source": null, "manifest_path": "/app/native/Cargo.toml" },
            {
                "id": "linux", "name": "nsh-platform-linux", "version": "0.5.0", "source": null,
                "manifest_path": "/nsh/crates/nsh-platform-linux/Cargo.toml",
                "features": { "math": [], "webview": ["dep:webkit6"], "video": ["dep:gstreamer"] },
                "dependencies": [
                    { "name": "gtk4", "rename": "gtk", "optional": false },
                    { "name": "webkit6", "rename": null, "optional": true },
                    { "name": "gstreamer", "rename": null, "optional": true }
                ]
            },
            { "id": "gtk", "name": "gtk4", "version": "0.11.5", "source": crates_io, "manifest_path": "/r/Cargo.toml" },
            { "id": "gst", "name": "gstreamer", "version": "0.24.0", "source": crates_io, "manifest_path": "/r/Cargo.toml" },
            { "id": "webkit", "name": "webkit6", "version": "0.6.1", "source": crates_io, "manifest_path": "/r/Cargo.toml" },
            { "id": "soup", "name": "soup3", "version": "0.9.0", "source": crates_io, "manifest_path": "/r/Cargo.toml" }
        ],
        "resolve": { "nodes": [
            { "id": "describe", "features": [], "deps": [
                { "pkg": "native", "dep_kinds": [{ "kind": null }] },
                { "pkg": "hack", "dep_kinds": [{ "kind": null }] }
            ] },
            { "id": "hack", "features": [], "deps": [] },
            { "id": "linux-host", "features": [], "deps": [{ "pkg": "linux", "dep_kinds": [{ "kind": null }] }] },
            { "id": "native", "features": [], "deps": [{ "pkg": "linux", "dep_kinds": [{ "kind": null }] }] },
            { "id": "linux", "features": ["math", "video", "webview"], "deps": [
                { "pkg": "gtk", "dep_kinds": [{ "kind": null }] },
                { "pkg": "gst", "dep_kinds": [{ "kind": null }] },
                { "pkg": "webkit", "dep_kinds": [{ "kind": null }] }
            ] },
            { "id": "gtk", "features": [], "deps": [] },
            { "id": "gst", "features": [], "deps": [] },
            { "id": "webkit", "features": [], "deps": [
                { "pkg": "gtk", "dep_kinds": [{ "kind": null }] },
                { "pkg": "soup", "dep_kinds": [{ "kind": null }] }
            ] },
            { "id": "soup", "features": [], "deps": [] }
        ] }
    });
    let hack = super::hack_dependencies(
        &metadata,
        "app-describe",
        "app-hack",
        "x86_64-unknown-linux-gnu",
        &super::parse_tree_packages(
            "app-native v0.1.0\nnsh-platform-linux v0.5.0\ngtk4 v0.11.5\ngstreamer v0.24.0\n",
        ),
    );
    // The platform's other features and dependencies stay shared.
    assert!(
        hack.contains(
            "package = \"nsh-platform-linux\", path = \"/nsh/crates/nsh-platform-linux\", \
             default-features = false, features = [\"math\", \"video\"] }"
        ),
        "{hack}"
    );
    assert!(hack.contains("package = \"gtk4\""), "{hack}");
    assert!(hack.contains("package = \"gstreamer\""), "{hack}");
    // WebKitGTK's crates are the host's alone.
    assert!(!hack.contains("webkit6"), "{hack}");
    assert!(!hack.contains("soup3"), "{hack}");
}

/// A dependency a host's feature turns on stays in the hack when
/// another feature the platform has turns it on too.
#[test]
fn the_hack_keeps_what_another_feature_needs() {
    let crates_io = "registry+https://github.com/rust-lang/crates.io-index";
    let metadata = serde_json::json!({
        "workspace_members": ["describe", "hack"],
        "packages": [
            { "id": "describe", "name": "app-describe", "version": "0.0.0", "source": null, "manifest_path": "/ws/describe/Cargo.toml" },
            { "id": "hack", "name": "app-hack", "version": "0.0.0", "source": null, "manifest_path": "/ws/hack/Cargo.toml" },
            {
                "id": "linux", "name": "nsh-platform-linux", "version": "0.5.0", "source": null,
                "manifest_path": "/nsh/crates/nsh-platform-linux/Cargo.toml",
                "features": { "webview": ["dep:webkit6"], "pages": ["dep:webkit6"] },
                "dependencies": [{ "name": "webkit6", "rename": null, "optional": true }]
            },
            { "id": "webkit", "name": "webkit6", "version": "0.6.1", "source": crates_io, "manifest_path": "/r/Cargo.toml" }
        ],
        "resolve": { "nodes": [
            { "id": "describe", "features": [], "deps": [{ "pkg": "linux", "dep_kinds": [{ "kind": null }] }] },
            { "id": "hack", "features": [], "deps": [] },
            { "id": "linux", "features": ["pages", "webview"], "deps": [
                { "pkg": "webkit", "dep_kinds": [{ "kind": null }] }
            ] },
            { "id": "webkit", "features": [], "deps": [] }
        ] }
    });
    let hack = super::hack_dependencies(
        &metadata,
        "app-describe",
        "app-hack",
        "x86_64-unknown-linux-gnu",
        &super::parse_tree_packages("nsh-platform-linux v0.5.0\nwebkit6 v0.6.1\n"),
    );
    assert!(hack.contains("features = [\"pages\"] }"), "{hack}");
    assert!(hack.contains("package = \"webkit6\""), "{hack}");
}

/// A workspace whose describing program builds `nsh-core` and what it
/// depends on; the test runner alone builds `wgpu`.
fn hack_metadata() -> serde_json::Value {
    serde_json::json!({
        "workspace_members": ["describe", "hack", "test"],
        "packages": [
            { "id": "describe", "name": "app-describe", "version": "0.0.0", "source": null, "manifest_path": "/ws/describe/Cargo.toml" },
            { "id": "hack", "name": "app-hack", "version": "0.0.0", "source": null, "manifest_path": "/ws/hack/Cargo.toml" },
            { "id": "test", "name": "app-test", "version": "0.0.0", "source": null, "manifest_path": "/ws/test/Cargo.toml" },
            { "id": "core", "name": "nsh-core", "version": "0.5.0", "source": null, "manifest_path": "/nsh/crates/nsh-core/Cargo.toml" },
            { "id": "sv1", "name": "smallvec", "version": "1.15.1", "source": "registry+https://github.com/rust-lang/crates.io-index", "manifest_path": "/r/Cargo.toml" },
            { "id": "sv2", "name": "smallvec", "version": "2.0.0", "source": "sparse+https://index.crates.io/", "manifest_path": "/r/Cargo.toml" },
            { "id": "git", "name": "taffy", "version": "0.9.0", "source": "git+https://github.com/x/taffy?branch=main#abc", "manifest_path": "/g/Cargo.toml" },
            { "id": "cc", "name": "cc", "version": "1.2.0", "source": "registry+https://github.com/rust-lang/crates.io-index", "manifest_path": "/r/Cargo.toml" },
            { "id": "other", "name": "private", "version": "1.0.0", "source": "registry+https://example.com/index", "manifest_path": "/r/Cargo.toml" },
            { "id": "dev", "name": "pretty", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index", "manifest_path": "/r/Cargo.toml" },
            { "id": "only-test", "name": "wgpu", "version": "27.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index", "manifest_path": "/r/Cargo.toml" }
        ],
        "resolve": { "nodes": [
            { "id": "describe", "features": [], "deps": [
                { "pkg": "core", "dep_kinds": [{ "kind": null }] },
                { "pkg": "hack", "dep_kinds": [{ "kind": null }] },
                { "pkg": "dev", "dep_kinds": [{ "kind": "dev" }] }
            ] },
            { "id": "hack", "features": [], "deps": [{ "pkg": "only-test", "dep_kinds": [{ "kind": null }] }] },
            { "id": "test", "features": [], "deps": [{ "pkg": "only-test", "dep_kinds": [{ "kind": null }] }] },
            { "id": "core", "features": ["declarations", "shader", "svg"], "deps": [
                { "pkg": "sv1", "dep_kinds": [{ "kind": null }] },
                { "pkg": "sv2", "dep_kinds": [{ "kind": null }] },
                { "pkg": "git", "dep_kinds": [{ "kind": null }] },
                { "pkg": "other", "dep_kinds": [{ "kind": null }] },
                { "pkg": "cc", "dep_kinds": [{ "kind": "build" }] }
            ] },
            { "id": "sv1", "features": ["const_generics"], "deps": [] },
            { "id": "sv2", "features": [], "deps": [] },
            { "id": "git", "features": ["default"], "deps": [] },
            { "id": "cc", "features": [], "deps": [] },
            { "id": "other", "features": [], "deps": [] },
            { "id": "dev", "features": [], "deps": [] },
            { "id": "only-test", "features": [], "deps": [] }
        ] }
    })
}

/// `cargo tree -p app-describe` of [`hack_metadata`].
const DESCRIBE_TREE: &str = "app-describe v0.0.0 (/ws/describe)\n\
     nsh-core v0.5.0 (/nsh/crates/nsh-core)\n\
     smallvec v1.15.1\n\
     smallvec v2.0.0\n\
     taffy v0.9.0 (https://github.com/x/taffy?branch=main#abc)\n\
     private v1.0.0 (registry `example`)\n\
     cc v1.2.0\n\
     nsh-core v0.5.0 (/nsh/crates/nsh-core) (*)\n";

fn hack_of(metadata: &serde_json::Value, tree: &str) -> String {
    super::hack_dependencies(
        metadata,
        "app-describe",
        "app-hack",
        "x86_64-unknown-linux-gnu",
        &super::parse_tree_packages(tree),
    )
}

#[test]
fn the_hack_names_what_describe_builds_with_its_resolved_features() {
    let hack = hack_of(&hack_metadata(), DESCRIBE_TREE);
    let (normal, build) = hack
        .split_once("[target.\"x86_64-unknown-linux-gnu\".build-dependencies]")
        .unwrap();
    assert_eq!(
        normal.trim(),
        "[target.\"x86_64-unknown-linux-gnu\".dependencies]\n\
         nsh-core-0-5-0 = { package = \"nsh-core\", path = \"/nsh/crates/nsh-core\", default-features = false, features = [\"declarations\", \"shader\", \"svg\"] }\n\
         smallvec-1-15-1 = { package = \"smallvec\", version = \"1.15.1\", default-features = false, features = [\"const_generics\"] }\n\
         smallvec-2-0-0 = { package = \"smallvec\", version = \"2.0.0\", default-features = false, features = [] }\n\
         taffy-0-9-0 = { package = \"taffy\", git = \"https://github.com/x/taffy\", branch = \"main\", default-features = false, features = [\"default\"] }"
    );
    assert_eq!(
        build.trim(),
        "cc-1-2-0 = { package = \"cc\", version = \"1.2.0\", default-features = false, features = [] }"
    );
}

/// Another program's features add a package to the workspace's graph
/// (`nsh-engine`'s `js` turning QuickJS on): the hack stays empty
/// rather than make the describing program build it.
#[test]
fn the_hack_is_empty_when_the_workspace_adds_to_describes_packages() {
    let tree = DESCRIBE_TREE.replace("smallvec v2.0.0\n", "");
    assert_eq!(hack_of(&hack_metadata(), &tree), "");
}

/// `cargo tree` names packages by name and version: when two sources
/// supply one of describe's, the hack stays empty.
#[test]
fn the_hack_is_empty_when_describes_packages_are_ambiguous() {
    let mut metadata = hack_metadata();
    metadata["packages"].as_array_mut().unwrap().push(serde_json::json!(
        { "id": "sv1-git", "name": "smallvec", "version": "1.15.1", "source": "git+https://example.com/smallvec#abc", "manifest_path": "/g/Cargo.toml" }
    ));
    assert_eq!(hack_of(&metadata, DESCRIBE_TREE), "");
}

#[test]
fn a_packaged_tsx_runner_uses_the_installed_nightly_commit() {
    let rev = "f577c51901a2857956f8ba0580da4db9ce3a3311";
    let nightly = Nsh::for_runner(None, "nightly", rev).unwrap();
    assert_eq!(
        nightly.dep("nsh-platform-macos", ", default-features = false"),
        format!(
            r#"{{ git = "https://github.com/longbridge/nsh", rev = "{rev}", default-features = false }}"#
        ),
    );
    assert_eq!(Nsh::for_runner(None, "stable", rev).unwrap(), Nsh::Registry);
    assert!(Nsh::for_runner(None, "nightly", "unknown").is_err());
    let local = PathBuf::from("checkout");
    assert_eq!(
        Nsh::for_runner(Some(local.clone()), "nightly", rev).unwrap(),
        Nsh::Source(local),
    );
}

/// nsh's own nshm links from where the hosts take nsh's crates, and the
/// crates.io nsh crates other nshm ask for go there too: one `nsh-core`.
#[test]
fn nsh_extra_links_where_nshs_crates_come_from() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-own-nshm-{}", std::process::id()));
    let rev = "f577c51901a2857956f8ba0580da4db9ce3a3311";
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let extra = |nsh: &Nsh| {
        AppCrate::new("nsh-extra".into(), dir.join("installed/nsh-extra"))
            .with_features(vec!["speech".into()])
            .linked_with(nsh)
    };
    let cases = [
        (
            Nsh::Nightly(rev),
            format!(r#"git = "https://github.com/longbridge/nsh", rev = "{rev}""#),
        ),
        (Nsh::Registry, format!(r#"version = "={}""#, super::VERSION)),
        (
            Nsh::Source(checkout.clone()),
            format!(
                "path = {:?}",
                checkout.join("crates").join("nsh-extra").to_string_lossy()
            ),
        ),
    ];
    for (nsh, keys) in cases {
        let mut app = app(&dir, &[], None);
        app.nsh = nsh.clone();
        app.crates = vec![extra(&nsh)];
        // Another Rust nshm from crates.io, which asks for nsh-core there.
        app.modules = vec![(
            "acme-gauge".into(),
            "acme-gauge".into(),
            dir.join("installed/acme-gauge"),
        )];
        assert!(!app.crates[0].is_listed() && app.crates[0].is_fetched());
        app.write_workspace().unwrap();
        let line = format!(
            r#"app_nsh_extra = {{ package = "nsh-extra", {keys}, features = ["speech"] }}"#
        );
        let host = std::fs::read_to_string(app.workspace.join("macos-host/Cargo.toml")).unwrap();
        assert!(host.contains(&line), "{nsh:?}: {host}");
        let core = format!("nsh-core = {}", nsh.dep("nsh-core", ""));
        assert!(host.contains(&core), "{nsh:?}: {host}");
        let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
        assert_eq!(
            manifest.matches("[patch.crates-io]").count(),
            1,
            "{manifest}"
        );
        assert!(manifest.contains("acme-gauge = { path ="), "{manifest}");
        match nsh {
            Nsh::Registry => assert!(!manifest.contains("nsh-core ="), "{manifest}"),
            _ => {
                assert!(manifest.contains(&core), "{nsh:?}: {manifest}");
                let extra = format!("nsh-extra = {}", nsh.dep("nsh-extra", ""));
                assert!(manifest.contains(&extra), "{nsh:?}: {manifest}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn from_crates_io_every_crate_of_nsh_is_this_version() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-registry-{}", std::process::id()));
    let mut app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.nsh = Nsh::Registry;
    app.write_workspace().unwrap();
    app.gpui_workspace().unwrap();
    let exact = format!("{{ version = \"={}\"", super::VERSION);
    for file in [
        "describe/Cargo.toml",
        "test/Cargo.toml",
        "macos-host/Cargo.toml",
        "ios-app/Cargo.toml",
        "android/Cargo.toml",
        "web/Cargo.toml",
        "gpui/gpui-host/Cargo.toml",
    ] {
        let manifest = std::fs::read_to_string(app.workspace.join(file)).unwrap();
        assert!(manifest.contains(&exact), "{file}: {manifest}");
        let by_path = manifest
            .lines()
            .any(|l| l.starts_with("nsh-") && l.contains("path ="));
        assert!(!by_path, "{file}: {manifest}");
    }
    for file in ["Cargo.toml", "gpui/Cargo.toml"] {
        let manifest = std::fs::read_to_string(app.workspace.join(file)).unwrap();
        assert!(
            !manifest.contains("[patch.crates-io]"),
            "{file}: {manifest}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn generated_hosts_optimize_interaction_dependencies_in_debug() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-debug-profile-{}", std::process::id()));
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    app.gpui_workspace().unwrap();
    for file in ["Cargo.toml", "gpui/Cargo.toml"] {
        let manifest = std::fs::read_to_string(app.workspace.join(file)).unwrap();
        for package in ["quickjs-jit-sys", "taffy", "objc2", "objc2-encode"] {
            assert!(
                manifest.contains(&format!("[profile.dev.package.{package}]\nopt-level = 3")),
                "{file} must keep {package} fast in debug builds"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builds_go_to_cargo_target_dir_else_the_app_s_target() {
    let ws = Path::new("/apps/charts/.nsh/rust");
    let app = super::target_dir(ws, None).unwrap();
    assert_eq!(app, Path::new("/apps/charts/target"));
    assert_eq!(super::target_dir(ws, Some("".into())).unwrap(), app);
    // Absolute on this system: `/cache/target` has no drive on Windows.
    let absolute = if cfg!(windows) {
        r"C:\cache\target"
    } else {
        "/cache/target"
    };
    let shared = super::target_dir(ws, Some(absolute.into())).unwrap();
    assert_eq!(shared, Path::new(absolute));
    let relative = super::target_dir(ws, Some("build".into())).unwrap();
    assert_eq!(relative, std::env::current_dir().unwrap().join("build"));
}

#[test]
fn the_app_s_crates_say_where_nsh_comes_from() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-versions-{}", std::process::id()));
    let checkout =
        dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let by_path = |c: &str| {
        let path = checkout.join("crates").join(c);
        format!("{c} = {{ path = {:?} }}\n", path.to_string_lossy())
    };
    let of = |crates: &[(&str, String)]| {
        let crates: Vec<AppCrate> = crates
            .iter()
            .map(|(package, deps)| {
                let crate_dir = dir.join(package);
                write_crate(&crate_dir, package, "", deps);
                AppCrate::new((*package).into(), crate_dir)
            })
            .collect();
        Nsh::of(&crates).map_err(|e| e.to_string())
    };
    let this = super::VERSION;
    // crates.io: this version, exactly or by a requirement it meets.
    let exact = format!("nsh-core = \"={this}\"\n");
    assert_eq!(of(&[("a", exact.clone())]), Ok(Nsh::Registry));
    let caret = format!("nsh-core = \"{this}\"\nserde = \"1\"\n");
    assert_eq!(of(&[("a", caret)]), Ok(Nsh::Registry));
    // Another version: still crates.io, retargeted to this one.
    let other = of(&[("a", "nsh-base = \"=0.0.1\"\n".into())]);
    assert_eq!(other, Ok(Nsh::Registry));
    // By path: the checkout the crates are in.
    let source = Ok(Nsh::Source(checkout.clone()));
    assert_eq!(of(&[("a", by_path("nsh-core"))]), source);
    assert_eq!(
        of(&[(
            "a",
            format!("{}{}", by_path("nsh-base"), by_path("nsh-engine"))
        )]),
        source
    );
    // One place only.
    let error = of(&[("a", by_path("nsh-core")), ("b", exact)]).unwrap_err();
    assert!(error.contains("from one place"), "{error}");
    // No nsh at all: crates.io (the build then asks for the entry).
    assert_eq!(of(&[("a", "serde = \"1\"\n".into())]), Ok(Nsh::Registry));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A checkout reached through a symlink keeps the app crate's spelling in
/// the generated hosts: Cargo takes the linked path and the real one for two
/// packages, and would build a second copy of nsh's crates.
#[cfg(unix)]
#[test]
fn generated_hosts_spell_a_symlinked_checkout_as_the_app_does() {
    let dir = std::env::temp_dir().join(format!("nsh-symlink-checkout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dunce::canonicalize(&dir).unwrap();
    let checkout =
        dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let linked = dir.join("nsh-checkout");
    std::os::unix::fs::symlink(&checkout, &linked).unwrap();
    let native = dir.join("native");
    write_crate(
        &native,
        "app-native",
        "",
        &format!(
            "nsh-core = {{ path = {:?} }}\n",
            linked.join("crates/nsh-core").to_string_lossy()
        ),
    );
    let krate = AppCrate::new("app-native".into(), native.clone());
    let nsh = Nsh::of(std::slice::from_ref(&krate)).unwrap();
    assert_eq!(nsh, Nsh::Source(linked.clone()));
    let mut app = app(&dir, &[("app-native", native)], None);
    app.nsh = nsh;
    app.write_workspace().unwrap();
    let host = std::fs::read_to_string(app.workspace.join("macos-host/Cargo.toml")).unwrap();
    assert!(
        host.contains(&format!(
            "nsh-core = {{ path = {:?} }}",
            linked.join("crates/nsh-core").to_string_lossy()
        )),
        "{host}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dev_dependency_on_nsh_does_not_choose_the_generated_workspace_s_nsh() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-dev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"dev-app\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nnsh-testing = { git = \"https://example.com/nsh.git\", rev = \"0123456789abcdef0123456789abcdef01234567\" }\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    let nsh = Nsh::resolve(&[AppCrate::new("dev-app".into(), dir.clone())]).unwrap();
    assert_eq!(nsh, Nsh::Registry);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retargeted_manifest_asks_for_this_version_and_keeps_the_rest() {
    let dir = std::env::temp_dir().join(format!("nsh-retarget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = dir.join("app");
    write_crate(
        &app,
        "app-native",
        "",
        "nsh-core = \"=0.0.1\"\nnsh-base = { git = \"https://example.com/nsh.git\", tag = \"v0.0.1\", default-features = false }\nserde = { version = \"1\", features = [\"rc\"] }\n",
    );
    let crates = [AppCrate::new("app-native".into(), app.clone())];
    assert!(super::retargeted(&crates, &Nsh::Registry).unwrap());
    let out = super::write_retargeted(&dir.join("ws"), &app, &Nsh::Registry).unwrap();
    let text = std::fs::read_to_string(out.join("Cargo.toml")).unwrap();
    let this = super::VERSION;
    assert!(
        text.contains(&format!("\"nsh-core\" = {{ version = \"={this}\"")),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "\"nsh-base\" = {{ version = \"={this}\", default-features = false"
        )),
        "{text}"
    );
    assert!(text.contains("features = [\"rc\"]"), "{text}");
    assert!(!text.contains("example.com"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A retargeted crate's build script finds its own folder through the
/// `nsh-source-dir` file next to the generated manifest (the documented
/// route: `website/docs/nshm.md`, "Build scripts"): Cargo gives it the
/// generated folder as `CARGO_MANIFEST_DIR`, where the crate's files
/// are not.
#[test]
fn a_retargeted_build_script_finds_its_crate_folder() {
    let dir = std::env::temp_dir().join(format!("nsh-retarget-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = dir.join("app");
    write_crate(
        &app,
        "app-native",
        "pub const DATA: &str = env!(\"APP_DATA\");\n",
        "",
    );
    std::fs::write(app.join("data.txt"), "next to Cargo.toml").unwrap();
    std::fs::write(
        app.join("build.rs"),
        r#"use std::path::PathBuf;

fn crate_dir() -> PathBuf {
let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
match std::fs::read_to_string(format!("{manifest}/nsh-source-dir")) {
    Ok(dir) => {
        println!("cargo:rerun-if-changed=nsh-source-dir");
        PathBuf::from(dir.trim())
    }
    Err(_) => PathBuf::from(manifest),
}
}

fn main() {
let data = crate_dir().join("data.txt");
println!("cargo:rerun-if-changed={}", data.display());
let data = std::fs::read_to_string(&data).expect("data.txt");
println!("cargo:rustc-env=APP_DATA={data}");
}
"#,
    )
    .unwrap();
    let out = super::write_retargeted(&dir.join("ws"), &app, &Nsh::Registry).unwrap();
    assert!(
        !out.join("data.txt").exists(),
        "the generated folder holds no files of the crate"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("nsh-source-dir")).unwrap(),
        app.to_string_lossy()
    );
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = std::process::Command::new(cargo)
        .args(["build", "--offline", "--quiet", "--manifest-path"])
        .arg(out.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two installed nshm built for another nsh, one depending on the
/// other by version (nsh-icon-lucide on nsh-icon): both are retargeted,
/// and the workspace patches the depended-on one to its retargeted
/// manifest, the one the hosts link, so Cargo sees one package of that
/// name, not that and the installed copy.
#[test]
fn an_nshm_depending_on_a_retargeted_nshm_links_one_copy() {
    let dir = std::env::temp_dir().join(format!("nsh-retarget-nshm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let icon = dir.join("installed/acme-icon");
    let set = dir.join("installed/acme-icon-set");
    write_crate(&icon, "acme-icon", "", "nsh-core = \"=0.0.1\"\n");
    write_crate(
        &set,
        "acme-icon-set",
        "",
        "nsh-core = \"=0.0.1\"\nacme-icon = \"0.1.0\"\n",
    );
    let mut app = app(
        &dir,
        &[("acme-icon", icon.clone()), ("acme-icon-set", set.clone())],
        None,
    );
    app.nsh = Nsh::Registry;
    app.retargeted = super::retargeted(&app.crates, &app.nsh).unwrap();
    assert!(app.retargeted);
    app.modules = vec![
        ("acme-icon".into(), "acme-icon".into(), icon.clone()),
        ("acme-icon-set".into(), "acme-icon-set".into(), set.clone()),
    ];
    app.write_workspace().unwrap();
    let retargeted = |package: &str| {
        app.workspace
            .join("app-crates")
            .join(package)
            .to_string_lossy()
            .into_owned()
    };
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    for package in ["acme-icon", "acme-icon-set"] {
        let patch = format!("{package} = {{ path = {:?} }}", retargeted(package));
        assert!(manifest.contains(&patch), "{manifest}");
    }
    assert!(!manifest.contains(&*icon.to_string_lossy()), "{manifest}");
    let host = std::fs::read_to_string(app.workspace.join("macos-host/Cargo.toml")).unwrap();
    assert!(
        host.contains(&format!(
            "app_acme_icon = {{ package = \"acme-icon\", path = {:?}",
            retargeted("acme-icon")
        )),
        "{host}"
    );
    // The dependent's retargeted manifest still asks for it by version:
    // the patch above is what sends it to the same copy.
    let set_manifest =
        std::fs::read_to_string(app.workspace.join("app-crates/acme-icon-set/Cargo.toml")).unwrap();
    assert!(
        set_manifest.contains("version = \"^0.1.0\""),
        "{set_manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An nshm asking for another version of nsh than the checkout or the
/// nightly the workspace builds against is retargeted too: the
/// `[patch.crates-io]` to them only replaces a requirement their
/// version meets, else Cargo builds a second `nsh-core` from crates.io.
#[test]
fn another_version_is_retargeted_to_a_checkout_or_a_nightly() {
    let dir = std::env::temp_dir().join(format!("nsh-retarget-source-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let checkout =
        dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let version = super::checkout_version(&checkout).unwrap();
    let source = Nsh::Source(checkout.clone());
    let nightly = Nsh::Nightly("0123456789abcdef0123456789abcdef01234567");
    let nshm = dir.join("nshm");
    write_crate(&nshm, "old-nshm", "", "nsh-core = \"^0.0.1\"\n");
    let current = dir.join("current");
    write_crate(
        &current,
        "current-nshm",
        "",
        &format!("nsh-core = \"{version}\"\n"),
    );
    let old = [AppCrate::new("old-nshm".into(), nshm.clone())];
    let new = [AppCrate::new("current-nshm".into(), current)];
    assert!(super::retargeted(&old, &source).unwrap());
    assert!(super::retargeted(&old, &nightly).unwrap());
    assert!(!super::retargeted(&new, &source).unwrap());
    assert!(!super::retargeted(&new, &nightly).unwrap());
    let out = super::write_retargeted(&dir.join("ws"), &nshm, &source).unwrap();
    let text = std::fs::read_to_string(out.join("Cargo.toml")).unwrap();
    let core = checkout.join("crates").join("nsh-core");
    assert!(
        text.contains(&format!(
            "\"nsh-core\" = {{ path = {:?}",
            core.to_string_lossy()
        )),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// nsh's own nshm installed from nsh's repository (`nsh-extra` from a
/// nightly) is only its crate and the workspace's manifest: Cargo
/// cannot read it alone, and it is never retargeted (longbridge/nsh#4142).
#[test]
fn nshs_own_nshm_copy_is_not_read_for_retargeting() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-own-nshm-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let krate = dir.join("crates/nsh-extra");
    std::fs::create_dir_all(krate.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\nversion = \"0.8.0\"\n\n[workspace.dependencies]\nnsh-core = { version = \"0.8.0\", path = \"crates/nsh-core\" }\n",
    )
    .unwrap();
    std::fs::write(
        krate.join("Cargo.toml"),
        "[package]\nname = \"nsh-extra\"\nversion.workspace = true\nedition = \"2021\"\n\n[dependencies]\nnsh-core.workspace = true\n",
    )
    .unwrap();
    std::fs::write(krate.join("src/lib.rs"), "").unwrap();
    let extra = AppCrate::new("nsh-extra".into(), krate.clone());
    assert!(super::package_metadata(&krate).is_err());
    assert!(!super::retargeted(&[extra], &Nsh::Registry).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unresolved_git_pin_is_not_retargeted_by_itself() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-optional-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_crate(
        &dir,
        "optional-app",
        "",
        "nsh-core = { git = \"https://example.com/nsh.git\", rev = \"0123456789abcdef0123456789abcdef01234567\", optional = true }\nserde = \"1\"\n",
    );
    let crates = [AppCrate::new("optional-app".into(), dir.clone())];
    assert!(!super::retargeted(&crates, &Nsh::Registry).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn git_resolution_uses_patched_registry_dependencies_and_renamed_edges() {
    let mut dependencies = vec![serde_json::json!({
        "name": "nsh-core", "rename": "core_runtime", "req": "=0.1.1",
        "source": "registry+https://github.com/rust-lang/crates.io-index"
    })];
    let metadata = serde_json::json!({
        "packages": [
            {"name": "app-native", "id": "app"},
            {"name": "nsh-core", "id": "core",
             "source": "git+https://example.com/nsh.git?branch=main#0123456789abcdef0123456789abcdef01234567",
             "manifest_path": "/cargo/git/checkouts/nsh/locked/crates/nsh-core/Cargo.toml"}
        ],
        "resolve": {"nodes": [
            {"id": "app", "deps": [{"name": "core_runtime", "pkg": "core"}]}
        ]}
    });
    super::resolve_git_dependencies(&mut dependencies, &metadata, "app-native").unwrap();
    assert_eq!(dependencies[0]["git"], "https://example.com/nsh.git");
    assert_eq!(
        dependencies[0]["rev"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(
        dependencies[0]["path"],
        "/cargo/git/checkouts/nsh/locked/crates/nsh-core"
    );
}

/// A `[patch]` in the workspace's manifest, or one Cargo.lock shows
/// (a `.cargo/config.toml`'s), may send crates.io's nsh elsewhere.
#[test]
fn patches_of_nsh_are_found_in_the_manifest_or_the_lock() {
    assert!(super::has_patch_table(
        "[package]\nname = \"a\"\n\n[patch.crates-io]\nnsh-core = { git = \"x\" }\n"
    ));
    assert!(super::has_patch_table(
        "  [patch.\"https://example.com/x\"]\n"
    ));
    assert!(!super::has_patch_table(
        "[package]\nname = \"patch\"\n# [patch.crates-io]\n"
    ));
    let lock = |source: &str| {
        format!(
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [[package]]\nname = \"nsh-core\"\nversion = \"0.9.0\"\n{source}\n\
             [[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        )
    };
    assert!(super::locks_nsh_elsewhere(&lock(
        "source = \"git+https://github.com/longbridge/nsh?tag=nightly#4a2c6963e7cf00aa086faa58795e6becf2c2e2c8\"\n"
    )));
    // By path: no `source`.
    assert!(super::locks_nsh_elsewhere(&lock("")));
    assert!(!super::locks_nsh_elsewhere(&lock(
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
    )));
}

/// Crates that ask for nsh from crates.io build with this command
/// line's nsh when it is a nightly or a checkout: the bundle it compiles
/// calls that runtime. A release keeps crates.io; a pin stays a pin.
#[test]
fn crates_io_nsh_takes_a_nightly_or_checkout_command_lines_own() {
    let rev = "0123456789abcdef0123456789abcdef01234567";
    let checkout = PathBuf::from("checkout");
    assert_eq!(
        Nsh::Registry
            .or_installed(|| Ok(Nsh::Nightly(rev)))
            .unwrap(),
        Nsh::Nightly(rev)
    );
    assert_eq!(
        Nsh::Registry
            .or_installed(|| Ok(Nsh::Source(checkout.clone())))
            .unwrap(),
        Nsh::Source(checkout.clone())
    );
    assert_eq!(
        Nsh::Registry.or_installed(|| Ok(Nsh::Registry)).unwrap(),
        Nsh::Registry
    );
    let pinned = Nsh::Source(checkout);
    assert_eq!(
        pinned
            .clone()
            .or_installed(|| panic!("a pin is not replaced"))
            .unwrap(),
        pinned
    );
}

/// Built with a nightly, the app's own crates' crates.io requirement on
/// nsh is patched to the nightly's commit, as the hosts' dependencies
/// are: the runner links the runtime of the `nsh` that compiled the
/// bundle, never crates.io's beside it.
#[test]
fn a_nightly_patches_the_app_crates_crates_io_nsh() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-nightly-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rev = "0123456789abcdef0123456789abcdef01234567";
    let native = dir.join("native");
    write_crate(
        &native,
        "nightly-app",
        "",
        &format!("nsh-core = \"{}\"\n", super::VERSION),
    );
    let mut app = app(&dir, &[("nightly-app", native)], None);
    app.nsh = Nsh::Nightly(rev);
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("[patch.crates-io]\n"), "{manifest}");
    assert!(
        manifest.contains(&format!(
            "\nnsh-core = {{ git = \"https://github.com/longbridge/nsh\", rev = \"{rev}\" }}\n"
        )),
        "{manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Git dependency whose library is named apart from its package
/// (`nsh-platform-android`'s is `nsh`) is found by its package, not
/// taken for one from crates.io beside the others from Git.
#[test]
fn git_resolution_finds_dependencies_by_package_not_library_name() {
    let git = |name: &str| {
        serde_json::json!({
            "name": name, "req": "*",
            "source": "git+https://example.com/nsh.git?branch=main"
        })
    };
    let mut dependencies = vec![git("nsh-core"), git("nsh-platform-android")];
    let locked = "0123456789abcdef0123456789abcdef01234567";
    let resolved = |name: &str| {
        serde_json::json!({
            "name": name, "id": name,
            "source": format!("git+https://example.com/nsh.git?branch=main#{locked}"),
            "manifest_path": format!("/cargo/git/checkouts/nsh/locked/crates/{name}/Cargo.toml")
        })
    };
    let metadata = serde_json::json!({
        "packages": [
            {"name": "app-native", "id": "app"},
            resolved("nsh-core"),
            resolved("nsh-platform-android"),
            // Another package whose library is `nsh`.
            {"name": "other-nsh", "id": "other", "manifest_path": "/elsewhere/Cargo.toml"}
        ],
        "resolve": {"nodes": [
            {"id": "app", "deps": [
                {"name": "nsh", "pkg": "other"},
                {"name": "nsh_core", "pkg": "nsh-core"},
                {"name": "nsh", "pkg": "nsh-platform-android"}
            ]}
        ]}
    });
    super::resolve_git_dependencies(&mut dependencies, &metadata, "app-native").unwrap();
    for (dep, name) in dependencies
        .iter()
        .zip(["nsh-core", "nsh-platform-android"])
    {
        assert_eq!(dep["git"], "https://example.com/nsh.git", "{name}");
        assert_eq!(dep["rev"], locked, "{name}");
        assert_eq!(
            dep["path"],
            format!("/cargo/git/checkouts/nsh/locked/crates/{name}"),
            "{name}"
        );
    }
}

/// The app declares nsh from crates.io and its workspace's `[patch]`
/// sends it to Git (a nightly's tag): the crates build that checkout,
/// so the runner does too, whatever its locked revision (POBT 0.15.0
/// linked crates.io's runtime beside a nightly's bundle).
#[test]
fn a_patched_crates_io_dependency_uses_the_patched_checkout() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-patched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    write_crate(&repo.join("crates/nsh-core"), "nsh-core", "", "");
    std::fs::write(
        repo.join("crates/nsh-core/Cargo.toml"),
        format!(
            "[package]\nname = \"nsh-core\"\nversion = {:?}\n",
            super::VERSION
        ),
    )
    .unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n",
    )
    .unwrap();
    for args in [
        vec!["init"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=NSH test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "fixture",
        ],
        vec!["tag", "nightly"],
    ] {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let repo_path = dunce::canonicalize(&repo).unwrap();
    let url = format!(
        "{}{}",
        if cfg!(windows) { "file:///" } else { "file://" },
        repo_path.to_string_lossy().replace('\\', "/")
    );
    let native = dir.join("app/native");
    write_crate(
        &native,
        "patched-app",
        "",
        &format!(
            "nsh-core = \"{}\"\n\n[patch.crates-io]\nnsh-core = {{ git = {url:?}, tag = \"nightly\" }}\n",
            super::VERSION
        ),
    );
    let app_crate = AppCrate::new("patched-app".into(), native);
    let nsh = Nsh::resolve(std::slice::from_ref(&app_crate)).unwrap();
    let Nsh::Git {
        url: resolved_url,
        rev: Some(rev),
        ..
    } = &nsh
    else {
        panic!("a patched crates.io dependency is the patch's checkout: {nsh:?}");
    };
    assert_eq!(resolved_url, &url);
    assert_eq!(super::checkout_rev(&repo).as_deref(), Some(rev.as_str()));
    // Another nsh's revision builds with the patch's checkout (the warning
    // names it, `check_checkout`).
    assert_eq!(
        Nsh::of_with(std::slice::from_ref(&app_crate), &"0".repeat(40)).unwrap(),
        nsh
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unresolved_git_dependencies_do_not_count_as_crates_io() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-git-unresolved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    write_crate(&repo.join("crates/nsh-core"), "nsh-core", "", "");
    write_crate(&repo.join("crates/nsh-base"), "nsh-base", "", "");
    std::fs::write(repo.join("Cargo.toml"), format!(
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n[workspace.package]\nversion = {:?}\n", super::VERSION
    )).unwrap();
    for args in [
        vec!["init"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=NSH test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "fixture",
        ],
    ] {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let repo_path = dunce::canonicalize(&repo).unwrap();
    let url = format!(
        "{}{}",
        if cfg!(windows) { "file:///" } else { "file://" },
        repo_path.to_string_lossy().replace('\\', "/")
    );
    let native = dir.join("app/native");
    // nsh-base is optional with no feature enabling it, and gated to a
    // target that is never built: Cargo resolves neither.
    write_crate(
        &native,
        "gated-app",
        "",
        &format!(
            "nsh-core = {{ git = {url:?} }}\n\n[target.'cfg(target_os = \"none\")'.dependencies]\nnsh-base = {{ git = {url:?}, optional = true }}\n"
        ),
    );
    let app_crate = AppCrate::new("gated-app".into(), native);
    let nsh = Nsh::resolve(std::slice::from_ref(&app_crate))
        .expect("an unresolved Git dependency is not taken from crates.io");
    assert!(matches!(nsh, Nsh::Git { .. }), "{nsh:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn git_dependencies_use_the_locked_checkout_and_patch_both_sources() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    write_crate(&repo.join("crates/nsh-core"), "nsh-core", "", "");
    write_crate(&repo.join("crates/nsh-base"), "nsh-base", "", "");
    std::fs::write(repo.join("Cargo.toml"), format!(
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n[workspace.package]\nversion = {:?}\n", super::VERSION
    )).unwrap();
    for args in [
        vec!["init"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=NSH test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "fixture",
        ],
    ] {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let repo_path = dunce::canonicalize(&repo).unwrap();
    let url = format!(
        "{}{}",
        if cfg!(windows) { "file:///" } else { "file://" },
        repo_path.to_string_lossy().replace('\\', "/")
    );
    let native = dir.join("app/native");
    write_crate(
        &native,
        "git-app",
        "",
        &format!("nsh-core = {{ git = {url:?} }}\nnsh-base = {{ git = {url:?} }}\n"),
    );
    let app_crate = AppCrate::new("git-app".into(), native.clone());
    let nsh = Nsh::resolve(std::slice::from_ref(&app_crate)).unwrap();
    let Nsh::Git {
        checkout,
        url: resolved_url,
        rev: resolved_rev,
    } = &nsh
    else {
        panic!("Git dependencies must keep their resolved source: {nsh:?}");
    };
    assert_eq!(resolved_url, &url);
    assert_ne!(checkout, &repo);
    assert!(checkout.join("crates/nsh-core/Cargo.toml").is_file());
    let resolved_rev = resolved_rev
        .as_deref()
        .expect("Cargo locks the Git dependency's revision");
    assert_eq!(super::checkout_rev(checkout).as_deref(), Some(resolved_rev));
    // The production entry point builds a checkout of another revision as
    // it is (warning, naming both), and the revision this nsh was built
    // from alike.
    let built = "0".repeat(40);
    assert!(matches!(
        Nsh::of_with(std::slice::from_ref(&app_crate), &built),
        Ok(Nsh::Git { .. })
    ));
    let message = super::check_checkout(checkout, Some(resolved_rev), &built).unwrap();
    assert!(message.contains(&resolved_rev[..7]), "{message}");
    assert!(message.contains(&built), "{message}");
    assert!(matches!(
        Nsh::of_with(std::slice::from_ref(&app_crate), resolved_rev),
        Ok(Nsh::Git { .. })
    ));
    let mut app = app(&dir.join("app"), &[("git-app", native)], None);
    app.nsh = nsh;
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("[patch.crates-io]"), "{manifest}");
    assert!(manifest.contains(&format!("[patch.{url:?}]")), "{manifest}");
    // An immutable Cargo Git checkout keeps `[profile.dev.package."*"]`
    // (`opt-level = 3`) for `nsh-*` crates; only the app's own crates stay
    // unoptimized.
    assert!(
        manifest.contains("[profile.dev.package.\"git-app\"]\nopt-level = 0"),
        "{manifest}"
    );
    assert!(
        !manifest.contains("[profile.dev.package.\"nsh-platform-macos\"]"),
        "{manifest}"
    );
    // A local editable checkout (`Nsh::Source`) still overrides `nsh-*` to
    // `opt-level = 0` for fast incremental rebuilds.
    let source_dir = app.nsh.source().expect("checkout path").to_path_buf();
    app.nsh = Nsh::Source(source_dir);
    app.write_workspace().unwrap();
    let source_manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert!(
        source_manifest.contains("[profile.dev.package.\"nsh-platform-macos\"]\nopt-level = 0"),
        "{source_manifest}"
    );
    let host = std::fs::read_to_string(app.workspace.join("ios-host/Cargo.toml")).unwrap();
    assert!(host.contains("nsh-ios-host = { path ="), "{host}");
    assert!(!host.contains("version = \"="), "{host}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_git_pin_mismatch_names_both_versions_and_the_change_that_fixes_it() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-git-mismatch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pinned = "24aaed6cad66d4456cbaae5145694dd9c1aafae0";
    let built = "138a434c038b0d7604eb8eaf82719aeb882629b2";
    let version = super::VERSION;
    // The checkout has a version: both sides are named by theirs (#6516),
    // with the short revision, and the pin moves to this nsh's revision.
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.9.0\"\n",
    )
    .unwrap();
    let message = super::check_checkout_on(&dir, Some(pinned), built, false).unwrap();
    assert_eq!(
        message,
        format!(
            "this app pins nsh 0.9.0 (24aaed6) and this nsh is {version} (138a434); \
             building it with nsh 0.9.0 (24aaed6). If it fails to build or run, `nsh update` moves \
             the app to this nsh (or set its nsh Git dependencies in Cargo.toml to \
             `rev = \"{built}\"`)"
        )
    );
    // A nightly says so.
    let message = super::check_checkout_on(&dir, Some(pinned), built, true).unwrap();
    assert!(
        message.contains(&format!("this nsh is {version} nightly (138a434)")),
        "{message}"
    );
    // This nsh's revision unknown: versions alone are compared, and the
    // pin moves to its version's release tag.
    let message = super::check_checkout_on(&dir, Some(pinned), "unknown", false).unwrap();
    assert_eq!(
        message,
        format!(
            "this app pins nsh 0.9.0 (24aaed6) and this nsh is {version}; \
             building it with nsh 0.9.0 (24aaed6). If it fails to build or run, `nsh update` moves \
             the app to this nsh (or set its nsh Git dependencies in Cargo.toml to \
             `tag = \"v{version}\"`)"
        )
    );
    // A checkout with no version to read: the pinned side falls back to
    // its short revision.
    std::fs::remove_file(dir.join("Cargo.toml")).unwrap();
    let message = super::check_checkout_on(&dir, Some(pinned), built, false).unwrap();
    assert_eq!(
        message,
        format!(
            "this app pins nsh at revision 24aaed6 and this nsh is {version} (138a434); \
             building it with nsh at revision 24aaed6. If it fails to build or run, `nsh update` moves \
             the app to this nsh (or set its nsh Git dependencies in Cargo.toml to \
             `rev = \"{built}\"`)"
        )
    );
    // The same revision is no mismatch.
    assert!(super::check_checkout_on(&dir, Some(built), built, false).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_git_pin_is_checked_by_version_when_a_revision_is_unknown() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-git-version-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let rev = "1".repeat(40);
    // This nsh does not know its own revision: the checkout's version
    // is all that can be compared.
    let message = super::check_checkout(&dir, Some(&rev), "unknown").unwrap();
    assert!(message.contains("0.0.0"), "{message}");
    assert!(message.contains(super::VERSION), "{message}");
    // Nor can Git read the checkout (this directory is no repository):
    // the same version comparison applies.
    let message = super::check_checkout(&dir, None, &rev).unwrap();
    assert!(message.contains("0.0.0"), "{message}");
    std::fs::write(
        dir.join("Cargo.toml"),
        format!("[workspace.package]\nversion = \"{}\"\n", super::VERSION),
    )
    .unwrap();
    assert!(super::check_checkout(&dir, Some(&rev), "unknown").is_none());
    assert!(super::check_checkout(&dir, None, &rev).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_dev_profile_builds_the_development_runtime_incrementally() {
    use crate::runtime::WebKind;
    let dir = std::env::temp_dir().join(format!("nsh-rust-web-dev-{}", std::process::id()));
    let app = app(
        &dir,
        &[
            ("app-charts", dir.join("charts")),
            ("app-storage", dir.join("storage")),
        ],
        None,
    );
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert_eq!(super::web_profile(WebKind::Dev), "web-dev");
    let profile = |name: &str| -> Vec<String> {
        let header = format!("[{name}]");
        let mut lines = manifest.lines().skip_while(|l| *l != header).skip(1);
        let mut keys = Vec::new();
        for line in lines.by_ref() {
            if line.starts_with('[') || line.is_empty() {
                break;
            }
            keys.push(line.to_owned());
        }
        keys
    };
    let web_dev = profile("profile.web-dev");
    for key in [
        "inherits = \"dev\"",
        "opt-level = 1",
        "panic = \"abort\"",
        "debug-assertions = false",
    ] {
        assert!(web_dev.iter().any(|l| l == key), "{key}: {manifest}");
    }
    // Incremental: no LTO, and dev's codegen units.
    assert!(
        !web_dev
            .iter()
            .any(|l| l.starts_with("lto") || l.starts_with("codegen-units"))
    );
    assert_eq!(
        profile("profile.web-dev.package.\"*\""),
        ["opt-level = \"s\""]
    );
    assert!(profile("profile.web-dev.package.quickjs-jit-sys").is_empty());
    for package in ["app-charts", "app-storage"] {
        let name = format!("profile.web-dev.package.\"{package}\"");
        assert_eq!(profile(&name), ["opt-level = 1"], "{manifest}");
    }
    // As nsh's own manifest, for the debug builds of the hosts: each
    // table once, or Cargo rejects the manifest as a duplicate key.
    assert_eq!(
        profile("profile.dev.package.quickjs-jit-sys"),
        ["opt-level = 3"]
    );
    assert_eq!(profile("profile.dev.package.taffy"), ["opt-level = 3"]);
    for table in [
        "[profile.dev.package.quickjs-jit-sys]",
        "[profile.dev.package.taffy]",
        "[profile.web-dev]",
    ] {
        assert_eq!(manifest.matches(table).count(), 1, "{table}: {manifest}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_describing_program_built_alone_skips_optimization_and_debug_info() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-describe-{}", std::process::id()));
    let mut app = app(&dir, &[("app-charts", dir.join("charts"))], None);
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    let profile = |name: &str| -> Vec<String> {
        let header = format!("[{name}]");
        manifest
            .lines()
            .skip_while(|l| *l != header)
            .skip(1)
            .take_while(|l| !l.starts_with('[') && !l.is_empty())
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(
        profile(&format!("profile.{}", super::DESCRIBE_PROFILE)),
        [
            "inherits = \"release\"",
            "opt-level = 0",
            "debug = false",
            "strip = \"none\"",
            "debug-assertions = true",
            "overflow-checks = true",
            "lto = false",
            "codegen-units = 256",
            "incremental = false",
        ],
        "{manifest}"
    );
    // It inherits `release` because nothing here names a package for
    // it: `dev`'s package tables (optimized dependencies, the app's
    // crates with full debug info) would carry over to a profile
    // inheriting `dev`.
    assert!(!manifest.contains("[profile.release."), "{manifest}");
    assert!(
        !manifest.contains(&format!("[profile.{}.", super::DESCRIBE_PROFILE)),
        "{manifest}"
    );
    // Only a command that builds nothing else for this machine uses it.
    assert_eq!(app.describe_profile(), None);
    app.unify = false;
    assert_eq!(app.describe_profile(), Some(super::DESCRIBE_PROFILE));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_published_web_runtime_leaves_the_development_one_and_its_glue() {
    use crate::runtime::WebKind;
    let out = std::env::temp_dir().join(format!("nsh-rust-web-kinds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    for rust in [false, true] {
        let stem = |kind| {
            super::web_runtime_file(kind, rust)
                .strip_suffix(".wasm")
                .unwrap()
        };
        let (dev, browser) = (stem(WebKind::Dev), stem(WebKind::Browser));
        assert_ne!(dev, browser);
        // What `bindgen::install` leaves for the development runtime
        // when its crates call JS through wasm-bindgen.
        let dev_files = [
            out.join(format!("{dev}.wasm")),
            out.join(format!("{dev}-bindgen.js")),
            out.join(format!("{dev}-bindgen/snippets/a.js")),
        ];
        for file in &dev_files {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "dev").unwrap();
        }
        let built = out.join("built.wasm");
        std::fs::write(&built, "linkable").unwrap();
        crate::bindgen::install_linkable(&built, &out, browser).unwrap();
        for file in &dev_files {
            assert_eq!(
                std::fs::read_to_string(file).unwrap(),
                "dev",
                "{}",
                file.display()
            );
        }
        let published = out.join(format!("{browser}.wasm"));
        assert_eq!(std::fs::read_to_string(published).unwrap(), "linkable");
    }
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn web_dev_profile_leaves_the_release_runtime_s_profile_as_it_was() {
    use crate::runtime::WebKind;
    let dir = std::env::temp_dir().join(format!("nsh-rust-web-rel-{}", std::process::id()));
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert_eq!(super::web_profile(WebKind::Browser), "web");
    let web = "[profile.web]
inherits = \"release\"
opt-level = \"z\"
lto = \"fat\"
codegen-units = 1
strip = true
panic = \"abort\"
";
    assert!(manifest.contains(web), "{manifest}");
    // Its build scripts and proc-macros keep their symbols.
    assert!(
        manifest.contains("[profile.web.build-override]\nstrip = \"none\"\n"),
        "{manifest}"
    );
    assert_eq!(
        manifest.matches("[profile.web.package.").count(),
        0,
        "{manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn release_runners_build_with_fat_lto_and_no_symbols_in_a_profile_of_their_own() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-runner-prof-{}", std::process::id()));
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    let runner = format!(
        "[profile.{p}]\ninherits = \"release\"\nlto = \"fat\"\ncodegen-units = 1\nstrip = true\n\n[profile.{p}.build-override]\nstrip = \"none\"\n",
        p = super::RUNNER_PROFILE
    );
    assert!(manifest.contains(&runner), "{manifest}");
    // `nsh run --release`'s host keeps `release` as Cargo has it.
    assert!(!manifest.contains("[profile.release]"), "{manifest}");
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn a_development_session_links_the_android_library_without_the_runner_profile() {
    // `nsh run --target android`: rebuilt on every Rust change.
    assert_eq!(super::android_lib_profile(false, true), None);
    assert_eq!(super::android_lib_profile(true, true), None);
    // `nsh package`: the release runner, fat LTO over one codegen unit.
    assert_eq!(
        super::android_lib_profile(false, false),
        Some(super::RUNNER_PROFILE)
    );
    // A development host's library (`nsh test`, a TSX app's dev session).
    assert_eq!(super::android_lib_profile(true, false), None);
}

#[test]
fn a_development_session_writes_the_android_runtime_where_packaging_will_not() {
    assert_eq!(
        super::android_runtime_dir(true, false, true),
        "android-rust-run"
    );
    assert_eq!(
        super::android_runtime_dir(true, false, false),
        "android-rust-release"
    );
    assert_eq!(
        super::android_runtime_dir(true, true, true),
        "android-rust-dev"
    );
    assert_eq!(super::android_runtime_dir(false, true, true), "android-dev");
    assert_eq!(
        super::android_runtime_dir(false, false, false),
        "android-release"
    );
}
#[test]
fn writing_the_workspace_again_keeps_the_release_runners_main() {
    // `nsh package` writes a release runner's `main.rs` with the parts of
    // `nsh/base` it chose: the workspace written again on the next run,
    // before that choice, keeps it, so Cargo does not relink (#5362).
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-runner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    let runner = app.workspace.join("macos-app/main.rs");
    let host = app.workspace.join("macos-host/main.rs");
    assert!(
        std::fs::read_to_string(&runner)
            .unwrap()
            .contains("set_ui_sets")
    );
    std::fs::write(&runner, "// chosen parts\n").unwrap();
    let before = std::fs::metadata(&runner).unwrap().modified().unwrap();
    std::fs::write(&host, "// stale\n").unwrap();
    app.write_workspace().unwrap();
    assert_eq!(
        std::fs::read_to_string(&runner).unwrap(),
        "// chosen parts\n"
    );
    assert_eq!(
        std::fs::metadata(&runner).unwrap().modified().unwrap(),
        before
    );
    // A development host's is generated anew, and the runner's too when
    // it is written for its build.
    assert!(
        std::fs::read_to_string(&host)
            .unwrap()
            .contains("set_ui_sets")
    );
    app.write_release_runners().unwrap();
    assert!(
        std::fs::read_to_string(&runner)
            .unwrap()
            .contains("set_ui_sets")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn the_generated_code_calls_the_entry_of_the_crate() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-ws-{}", std::process::id()));
    let app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.write_workspace().unwrap();
    app.write_web_lib(&app.workspace, &[]).unwrap();
    let read = |file: &str| std::fs::read_to_string(app.workspace.join(file)).unwrap();
    // GPUI's hosts are written only for a GPUI build, in a workspace of
    // their own, so other builds never resolve GPUI's crates.
    let manifest = read("Cargo.toml");
    assert!(!manifest.contains("gpui-"), "{manifest}");
    assert!(manifest.contains("[patch.crates-io]"), "{manifest}");
    assert!(manifest.contains("nsh-core = { path ="), "{manifest}");
    assert!(
        manifest.contains("exclude = [\"gpui\", \"tui\"]"),
        "{manifest}"
    );
    // The terminal's host too: nsh's releases before the terminal
    // backend have no crates for it to resolve.
    assert!(!manifest.contains("\"tui-host\""), "{manifest}");
    // The web runtime is built as nsh builds its own.
    assert!(manifest.contains("\"web\"]"), "{manifest}");
    assert!(manifest.contains("[profile.web]"), "{manifest}");
    let web = read("web/Cargo.toml");
    assert!(web.contains("crate-type = [\"cdylib\"]"), "{web}");
    assert!(web.contains("name = \"nsh_app_app_native_web\""), "{web}");
    assert!(web.contains("dev = [\"nsh-platform-web/dev\"]"), "{web}");
    let build = read("web/build.rs");
    assert!(build.contains("-zstack-size=8388608"), "{build}");
    // The web runtime: linkable, with a gate per set (`nsh/base`'s are
    // the runtime's own parts), which `nsh package` keeps when imported.
    assert!(
        web.contains("linkable = [\"nsh-platform-web/linkable\"]"),
        "{web}"
    );
    let lib = read("web/lib.rs");
    assert!(
        lib.contains("#[cfg(target_arch = \"wasm32\")]\nnsh_platform_web::ui_set!(nsh_ui_set_app_app_native, set_app_app_native());"),
        "{lib}"
    );
    assert!(!lib.contains("nsh_base::registry()"), "{lib}");
    assert!(!app.workspace.join("gpui").exists());
    assert_eq!(app.gpui_workspace().unwrap(), app.workspace.join("gpui"));
    assert!(read("gpui/Cargo.toml").contains("members = [\"gpui-host\"]"));
    assert!(!app.workspace.join("tui").exists());
    assert_eq!(app.tui_workspace().unwrap(), app.workspace.join("tui"));
    let tui = read("tui/Cargo.toml");
    assert!(tui.contains("members = [\"tui-host\"]"), "{tui}");
    assert!(tui.contains("[patch.crates-io]"), "{tui}");
    assert!(
        read("tui/tui-host/main.rs").contains("vec![nsh_base::registry(), set_app_app_native()]")
    );
    for (file, cfg) in [
        ("test/main.rs", ""),
        ("ios-host/main.rs", "#[cfg(target_os = \"ios\")]\n"),
        ("ios-app/main.rs", "#[cfg(target_os = \"ios\")]\n"),
        ("linux-host/main.rs", "#[cfg(target_os = \"linux\")]\n"),
        ("linux-app/main.rs", "#[cfg(target_os = \"linux\")]\n"),
        ("macos-host/main.rs", "#[cfg(target_os = \"macos\")]\n"),
        ("macos-app/main.rs", "#[cfg(target_os = \"macos\")]\n"),
        ("windows-host/main.rs", "#[cfg(target_os = \"windows\")]\n"),
        ("windows-app/main.rs", "#[cfg(target_os = \"windows\")]\n"),
        (
            "gpui/gpui-host/main.rs",
            "#[cfg(any(target_os = \"linux\", target_os = \"macos\", windows))]\n",
        ),
        ("android/lib.rs", "#[cfg(target_os = \"android\")]\n"),
        ("web/lib.rs", "#[cfg(target_arch = \"wasm32\")]\n"),
    ] {
        let code = read(file);
        // The web runtime registers each set through its gate.
        let sets = if file == "web/lib.rs" {
            "set_app_app_native()".to_owned()
        } else {
            "vec![nsh_base::registry(), set_app_app_native()]".to_owned()
        };
        for line in [
            sets,
            format!(
                "{cfg}fn set_app_app_native() -> nsh_core::element::Registry {{\n    #[allow(unused_imports)]\n    use app_app_native::*;\n    __nsh_native_module() // the crate app-native (nsh.json \"rust\")\n}}"
            ),
            format!(
                "{cfg}#[allow(unused_imports)]\nuse nsh_core::element::__private::no_native_module as __nsh_native_module;"
            ),
        ] {
            assert!(code.contains(&line), "{file}: no {line:?} in\n{code}");
        }
    }
    for dir in [
        "describe",
        "test",
        "ios-host",
        "ios-app",
        "linux-host",
        "linux-app",
        "macos-host",
        "macos-app",
        "windows-host",
        "windows-app",
        "gpui/gpui-host",
        "tui/tui-host",
        "android",
        "web",
    ] {
        assert!(
            read(&format!("{dir}/Cargo.toml")).contains("\nnsh-core = "),
            "{dir}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_workspace_on_crates_io_names_no_terminal_crate_until_its_host_is_built() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-tui-{}", std::process::id()));
    let mut app = app(&dir, &[("app-native", dir.join("native"))], None);
    app.nsh = Nsh::Registry;
    // A host written by an earlier nsh into the main workspace.
    std::fs::create_dir_all(app.workspace.join("tui-host")).unwrap();
    app.write_workspace().unwrap();
    assert!(!app.workspace.join("tui-host").exists());
    // The main workspace's manifest and its members'.
    let mut main = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    for entry in std::fs::read_dir(&app.workspace).unwrap() {
        let member = entry.unwrap().path().join("Cargo.toml");
        if let Ok(manifest) = std::fs::read_to_string(member) {
            main.push_str(&manifest);
        }
    }
    assert!(
        main.contains(&format!(
            "nsh-core = {{ version = \"={}\" }}",
            super::VERSION
        )),
        "{main}"
    );
    assert!(!main.contains("nsh-platform-tui"), "{main}");
    assert!(!main.contains("nsh-tui-host"), "{main}");
    let tui =
        std::fs::read_to_string(app.tui_workspace().unwrap().join("tui-host/Cargo.toml")).unwrap();
    assert!(
        tui.contains(&format!(
            "nsh-platform-tui = {{ version = \"={}\" }}",
            super::VERSION
        )),
        "{tui}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_generated_registration_compiles_whatever_the_crates_export() {
    // `app_components()` as the hosts have it, built by `rustc` with
    // stand-ins for the platform's crate, nsh-core and two crates: one
    // exporting a function named as a parameter of the generated code
    // could be (`pub fn components`), one without native components.
    let dir = std::env::temp_dir().join(format!("nsh-rust-components-{}", std::process::id()));
    let app = app(
        &dir,
        &[
            ("charts", dir.join("native/charts")),
            ("app-storage", dir.join("native/storage")),
        ],
        None,
    );
    let generated = app.app_components("", "nsh_platform_windows", "windows");
    let source = format!(
        "mod nsh_platform_windows {{\n    pub struct Components(pub std::cell::Cell<u32>);\n}}\n\
         mod nsh_core {{\n    pub mod element {{\n        pub mod __private {{\n            \
         pub fn no_native_components<C>(_components: C) {{}}\n        }}\n    }}\n}}\n\
         mod app_charts {{\n    use crate::nsh_platform_windows::Components;\n    \
         pub fn components(components: &Components) {{\n        components.0.set(components.0.get() + 1);\n    }}\n    \
         pub fn __nsh_native_components_windows(registry: &Components) {{\n        components(registry)\n    }}\n}}\n\
         mod app_app_storage {{}}\n{generated}\n\
         fn main() {{\n    let components = nsh_platform_windows::Components(Default::default());\n    \
         app_components(&components);\n    assert_eq!(components.0.get(), 1, \"charts registers once, storage nothing\");\n}}\n"
    );
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("registration.rs");
    let exe = dir.join(format!("registration{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&file, &source).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let built = std::process::Command::new(rustc)
        .args(["--edition", "2024", "--crate-type", "bin", "-o"])
        .arg(&exe)
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}\n{source}",
        String::from_utf8_lossy(&built.stderr)
    );
    let ran = std::process::Command::new(&exe).output().unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_generated_code_calls_the_entry_of_each_crate() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-two-{}", std::process::id()));
    let app = app(
        &dir,
        &[
            ("charts", dir.join("native/charts")),
            ("app-storage", dir.join("native/storage")),
        ],
        Some(super::RootConfig {
            component: "shell::Home".into(),
            theme: None,
            appearance: None,
            app_id: None,
            status_bar: None,
            url_schemes: Vec::new(),
            links: None,
            window: None,
            application: None,
            capabilities: None,
            translations: None,
            app_info: "{}".into(),
        }),
    );
    app.write_workspace().unwrap();
    app.gpui_workspace().unwrap();
    app.write_web_lib(&app.workspace, &[]).unwrap();
    app.write_rust_web_lib(&app.workspace, &[]).unwrap();
    app.tui_workspace().unwrap();
    let read = |file: &str| std::fs::read_to_string(app.workspace.join(file)).unwrap();
    let sets = "vec![nsh_base::registry(), set_app_charts(), set_app_app_storage()]";
    for dir in [
        "test",
        "ios-host",
        "ios-app",
        "linux-host",
        "linux-app",
        "macos-host",
        "macos-app",
        "windows-host",
        "windows-app",
        "gpui/gpui-host",
        "tui/tui-host",
        "android",
        "web",
        "rust-linux",
        "rust-macos",
        "rust-windows",
        "rust-ios",
        "rust-android",
        "rust-web",
        "rust-app",
    ] {
        let mut cargo = read(&format!("{dir}/Cargo.toml"));
        // The terminal host's ends with its last dependency.
        if !cargo.ends_with('\n') {
            cargo.push('\n');
        }
        for (name, package, path) in [
            ("app_charts", "charts", "native/charts"),
            ("app_app_storage", "app-storage", "native/storage"),
        ] {
            let line = format!(
                "\n{name} = {{ package = \"{package}\", path = {:?} }}\n",
                dir_of(&app, path)
            );
            assert!(cargo.contains(&line), "{dir}: no {line:?} in\n{cargo}");
        }
        let file = if dir == "android"
            || dir.ends_with("web")
            || dir == "rust-android"
            || dir == "rust-app"
        {
            "lib.rs"
        } else {
            "main.rs"
        };
        let code = read(&format!("{dir}/{file}"));
        let sets = if dir == "rust-web" {
            "vec![nsh_base::registry_of([]), set_app_charts(), set_app_app_storage()]"
        } else if matches!(
            dir,
            "rust-android" | "rust-linux" | "rust-macos" | "rust-windows" | "rust-ios"
        ) {
            "vec![nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part]), set_app_charts(), set_app_app_storage()]"
        } else {
            sets
        };
        assert!(code.contains(sets), "{dir}: no {sets:?} in\n{code}");
        // Each crate's entry in its own function; one stand-in.
        for (name, package) in [("app_charts", "charts"), ("app_app_storage", "app-storage")] {
            let set = format!(
                "fn set_{name}() -> nsh_core::element::Registry {{\n    #[allow(unused_imports)]\n    use {name}::*;\n    __nsh_native_module() // the crate {package} (nsh.json \"rust\")\n}}"
            );
            assert!(code.contains(&set), "{dir}: no {set:?} in\n{code}");
        }
        assert_eq!(
            code.matches("no_native_module as __nsh_native_module;")
                .count(),
            1,
            "{dir}"
        );
        // The root is a component of the first crate listed.
        if dir.contains("rust-") {
            assert!(
                code.contains("nsh_core::element::Root::of::<app_charts::shell::Home>()"),
                "{dir}: {code}"
            );
        }
        // The desktops' standalone backends, iOS and the terminal
        // register each crate's native components, over one stand-in
        // that registers nothing.
        let key = match dir {
            "tui/tui-host" => Some("tui"),
            _ => super::components_platform(dir),
        };
        match key {
            Some(key) => {
                let platform = format!("nsh_platform_{key}");
                let set = format!("{platform}::set_components(app_components);");
                assert!(code.contains(&set), "{dir}: no {set:?} in\n{code}");
                let entry = format!("__nsh_native_components_{key}");
                assert!(
                    code.contains(&format!(
                        "fn app_components(__nsh_components: &{platform}::Components) {{\n"
                    )),
                    "{dir}: {code}"
                );
                for (name, package) in
                    [("app_charts", "charts"), ("app_app_storage", "app-storage")]
                {
                    let call = format!(
                        "    {{\n        #[allow(unused_imports)]\n        use {name}::*;\n        {entry}(__nsh_components); // the crate {package} (nsh.json \"rust\")\n    }}\n"
                    );
                    assert!(code.contains(&call), "{dir}: no {call:?} in\n{code}");
                }
                assert_eq!(
                    code.matches(&format!("no_native_components as {entry};"))
                        .count(),
                    1,
                    "{dir}"
                );
            }
            None if dir == "android" || dir == "rust-android" => {
                assert!(
                    code.contains("nsh::components!(app_components);"),
                    "{dir}: {code}"
                );
                assert!(
                    code.contains("fn app_components(__nsh_components: &nsh::Components) {\n"),
                    "{dir}: {code}"
                );
                for (name, package) in
                    [("app_charts", "charts"), ("app_app_storage", "app-storage")]
                {
                    let call = format!(
                        "    {{\n        #[allow(unused_imports)]\n        use {name}::*;\n        __nsh_native_components_android(__nsh_components); // the crate {package} (nsh.json \"rust\")\n    }}\n"
                    );
                    assert!(code.contains(&call), "{dir}: no {call:?} in\n{code}");
                }
                assert_eq!(
                    code.matches("no_native_components as __nsh_native_components_android;")
                        .count(),
                    1,
                    "{dir}"
                );
            }
            None => assert!(
                !code.contains("set_components") && !code.contains("components!("),
                "{dir}: {code}"
            ),
        }
    }
    for (dir, key) in [
        ("windows-host", Some("windows")),
        ("windows-app", Some("windows")),
        ("rust-windows", Some("windows")),
        ("macos-app", Some("macos")),
        ("rust-linux", Some("linux")),
        ("linux-host", Some("linux")),
        ("rust-ios", Some("ios")),
        ("ios-host", Some("ios")),
        ("ios-app", Some("ios")),
        ("gpui-host", None),
        ("android", None),
        ("web", None),
    ] {
        assert_eq!(super::components_platform(dir), key, "{dir}");
    }
    // The describe program: the app's sets only, and nsh-core.
    let describe = read("describe/main.rs");
    // Each set made whole and of its parts, which are kept when they
    // register the same.
    assert!(
        describe.contains("describe_split(&[set_app_charts, set_app_app_storage], &[split_app_charts, split_app_app_storage])"),
        "{describe}"
    );
    assert!(
        describe.contains(
            "fn split_app_charts() -> Option<nsh_core::element::description::Split> {\n    #[allow(unused_imports)]\n    use app_charts::*;\n    __nsh_native_module_split()\n}"
        ),
        "{describe}"
    );
    assert!(
        describe.contains(
            "use nsh_core::element::__private::native_module_unsplit as __nsh_native_module_split;"
        ),
        "{describe}"
    );
    let manifest = read("describe/Cargo.toml");
    let nsh: Vec<&str> = manifest
        .lines()
        .filter(|l| l.starts_with("nsh-"))
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(nsh, ["nsh-core"], "{manifest}");
    assert!(
        manifest.contains("features = [\"declarations\"]"),
        "{manifest}"
    );
    assert!(manifest.contains("name = \"nsh-app-charts-aebab085-describe\""));
    // Named after its first crate and a digest of all of them: another
    // app's crates build apart.
    assert!(read("test/Cargo.toml").contains("name = \"nsh-app-charts-aebab085-test\""));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The describing program compiles the app's crates, whose `assets!`
/// fail without nsh-core's `svg` when they ship an SVG: it turns `svg`
/// on then, and only then.
#[test]
fn the_describe_program_has_svg_when_a_crate_ships_an_svg_asset() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-svg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let crate_dir = dir.join("native/icons");
    let app = app(&dir, &[("icons", crate_dir.clone())], None);
    let describe = || {
        app.write_workspace().unwrap();
        std::fs::read_to_string(app.workspace.join("describe/Cargo.toml")).unwrap()
    };
    std::fs::create_dir_all(crate_dir.join("assets/icons")).unwrap();
    std::fs::write(crate_dir.join("assets/logo.png"), b"").unwrap();
    let manifest = describe();
    assert!(
        manifest.contains("features = [\"declarations\"]"),
        "{manifest}"
    );
    std::fs::write(crate_dir.join("assets/icons/close.SVG"), b"<svg/>").unwrap();
    let manifest = describe();
    assert!(
        manifest.contains("features = [\"declarations\", \"svg\"]"),
        "{manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The nshm in the Cargo graph of the app's crates are those it links,
/// transitively, that depend on nsh-core and have a `#[native_module]`
/// at their root, ordered by package; dev and build dependencies,
/// crates without the entry and nsh's own are not.
#[test]
fn the_nshm_of_the_app_s_cargo_dependencies_are_found() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-cargo-nshm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let entry = |specifier: &str| {
        format!("#[native_module(\"{specifier}\")]\nfn native(r: &mut Registry) {{}}\n")
    };
    let core = "nsh-core = { path = \"../nsh-core\" }\n";
    write_crate(&dir.join("nsh-core"), "nsh-core", "", "");
    write_crate(&dir.join("probe"), "probe", &entry("probe"), core);
    write_crate(&dir.join("zeta"), "zeta", &entry("zeta"), core);
    write_crate(&dir.join("dev-only"), "dev-only", &entry("dev-only"), core);
    write_crate(
        &dir.join("build-only"),
        "build-only",
        &entry("build-only"),
        core,
    );
    // Its entry would not build without nsh-core.
    write_crate(&dir.join("no-core"), "no-core", &entry("no-core"), "");
    write_crate(
        &dir.join("shared"),
        "shared",
        "pub fn helper() {}\n",
        &format!("{core}probe = {{ path = \"../probe\" }}\n"),
    );
    write_crate(
        &dir.join("app"),
        "app",
        &entry("app"),
        &format!(
            "{core}zeta = {{ path = \"../zeta\" }}\nshared = {{ path = \"../shared\" }}\n\
             no-core = {{ path = \"../no-core\" }}\n\n\
             [dev-dependencies]\ndev-only = {{ path = \"../dev-only\" }}\n\n\
             [build-dependencies]\nbuild-only = {{ path = \"../build-only\" }}\n"
        ),
    );
    let app = AppCrate::new("app".into(), dunce::canonicalize(dir.join("app")).unwrap());
    let found = super::cargo_nshm(std::slice::from_ref(&app)).unwrap();
    let canonical = |name: &str| dunce::canonicalize(dir.join(name)).unwrap();
    let mut probe = AppCrate::new("probe".into(), canonical("probe"));
    probe.link = Link::Cargo(None);
    let mut zeta = AppCrate::new("zeta".into(), canonical("zeta"));
    zeta.link = Link::Cargo(None);
    assert_eq!(
        found.modules,
        vec![
            ("probe 0.1.0 (a Cargo dependency of app)".to_owned(), probe),
            ("zeta 0.1.0 (a Cargo dependency of app)".to_owned(), zeta),
        ]
    );
    // A crate whose graph has no nshm links nothing more.
    let shared = AppCrate::new("probe".into(), canonical("probe"));
    assert!(super::cargo_nshm(&[shared]).unwrap().modules.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A found nshm is linked from where Cargo takes it for the app.
#[test]
fn a_found_nshm_is_linked_from_its_cargo_source() {
    let source = |source: Option<&str>| {
        super::cargo_source(&serde_json::json!({
            "name": "acme", "version": "0.6.1", "source": source,
        }))
    };
    assert_eq!(source(None).unwrap(), None);
    for crates_io in [
        "registry+https://github.com/rust-lang/crates.io-index",
        "sparse+https://index.crates.io/",
    ] {
        assert_eq!(
            source(Some(crates_io)).unwrap().as_deref(),
            Some("version = \"0.6.1\"")
        );
    }
    assert_eq!(
        source(Some("sparse+https://example.com/index/"))
            .unwrap()
            .as_deref(),
        Some("version = \"0.6.1\", registry-index = \"sparse+https://example.com/index/\"")
    );
    assert_eq!(
        source(Some("registry+https://example.com/index"))
            .unwrap()
            .as_deref(),
        Some("version = \"0.6.1\", registry-index = \"https://example.com/index\"")
    );
    let sha = "0123456789abcdef0123456789abcdef01234567";
    for (git, keys) in [
        (
            format!("git+https://example.com/acme#{sha}"),
            "git = \"https://example.com/acme\"",
        ),
        (
            format!("git+https://example.com/acme?branch=dev#{sha}"),
            "git = \"https://example.com/acme\", branch = \"dev\"",
        ),
        (
            format!("git+https://example.com/acme?rev=0123456#{sha}"),
            "git = \"https://example.com/acme\", rev = \"0123456\"",
        ),
    ] {
        assert_eq!(source(Some(&git)).unwrap().as_deref(), Some(keys));
    }
    assert!(source(Some("local-registry+file:///x")).is_err());
}

/// A found nshm `nsh.json` lists as well is linked once, as it lists
/// it; one that clashes with a listed crate fails as two listed would.
#[test]
fn a_found_nshm_is_linked_once() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-found-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let entry = |specifier: &str| {
        format!("#[native_module(\"{specifier}\")]\nfn native(r: &mut Registry) {{}}\n")
    };
    write_crate(&dir.join("native"), "app-native", &entry("app/native"), "");
    write_crate(&dir.join("installed"), "acme", &entry("acme"), "");
    write_crate(&dir.join("cargo/acme"), "acme", &entry("acme"), "");
    write_crate(&dir.join("cargo/local"), "app-native", &entry("local"), "");
    write_crate(&dir.join("cargo/same"), "same", &entry("app/native"), "");
    let krate = |package: &str, path: &str, link: Link| {
        let mut c = AppCrate::new(package.into(), dir.join(path));
        c.link = link;
        c
    };
    let native = krate("app-native", "native", Link::Listed);
    let installed = krate("acme", "installed", Link::Listed);
    let listed = || {
        vec![
            ("native".to_owned(), native.clone()),
            ("acme".to_owned(), installed.clone()),
        ]
    };
    let found = |c: AppCrate| (format!("{} (found)", c.package), c);
    let fetched = Link::Cargo(Some("version = \"0.6.1\"".into()));
    // The listed crate itself and the installed nshm's package.
    let crates = super::with_found(
        listed(),
        &[installed.name()],
        vec![
            found(krate("acme", "cargo/acme", fetched.clone())),
            found(krate("app-native", "native", Link::Cargo(None))),
        ],
    )
    .unwrap();
    assert_eq!(crates, vec![native.clone(), installed.clone()]);
    // Another crate of a listed one's package.
    let error = super::with_found(
        listed(),
        &[installed.name()],
        vec![found(krate("app-native", "cargo/local", Link::Cargo(None)))],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("are both the package `app-native`"),
        "{error}"
    );
    // Another crate of a listed one's specifier.
    let error = super::with_found(
        listed(),
        &[installed.name()],
        vec![found(krate("same", "cargo/same", fetched))],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("native and same (found) both have `#[native_module(\"app/native\")]`"),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The generated code links a found nshm from its source, with only the
/// features the app's crates turn on, and calls its entries after the
/// listed crates'; built optimized when Cargo fetches it.
#[test]
fn the_generated_code_calls_the_entries_of_found_nshm() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-found-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = app(&dir, &[("app-native", dir.join("native"))], None);
    let mut probe = AppCrate::new("probe".into(), dir.join("probe"));
    probe.link = Link::Cargo(None);
    let mut extra = AppCrate::new("acme-extra".into(), dir.join("registry/acme-extra"));
    extra.link = Link::Cargo(Some("version = \"0.6.1\"".into()));
    app.crates.extend([probe, extra]);
    app.write_workspace().unwrap();
    let read = |file: &str| std::fs::read_to_string(app.workspace.join(file)).unwrap();
    let cargo = read("macos-host/Cargo.toml");
    for line in [
        format!(
            "\napp_app_native = {{ package = \"app-native\", path = {:?} }}\n",
            dir_of(&app, "native")
        ),
        format!(
            "\napp_probe = {{ package = \"probe\", path = {:?}, default-features = false }}\n",
            dir_of(&app, "probe")
        ),
        "\napp_acme_extra = { package = \"acme-extra\", version = \"0.6.1\", default-features = false }\n"
            .to_owned(),
    ] {
        assert!(cargo.contains(&line), "no {line:?} in\n{cargo}");
    }
    let main = read("macos-host/main.rs");
    assert!(
        main.contains("vec![nsh_base::registry(), set_app_app_native(), set_app_probe(), set_app_acme_extra()]"),
        "{main}"
    );
    assert!(
        main.contains(
            "    use app_acme_extra::*;\n    __nsh_native_module() // the crate acme-extra (a Cargo dependency of the app's crates)\n"
        ),
        "{main}"
    );
    let manifest = read("Cargo.toml");
    assert!(
        manifest.contains("[profile.dev.package.\"probe\"]"),
        "{manifest}"
    );
    assert!(!manifest.contains("acme-extra"), "{manifest}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_cli_reads_the_description_of_the_app_s_crates() {
    use nsh_core::element::description::{Description, SetDescription};
    let crates = |packages: &[&str]| -> Vec<AppCrate> {
        packages
            .iter()
            .map(|p| AppCrate::new((*p).into(), PathBuf::from("/app").join(p)))
            .collect()
    };
    let set = |specifier: &'static str| -> SetDescription {
        nsh_core::element::Registry::ui_set(specifier).into()
    };
    let text = |sets: Vec<SetDescription>| {
        Description {
            nsh: super::VERSION.into(),
            sets,
        }
        .to_json()
    };
    let read = |text: &str, packages: &[&str]| {
        super::read_description(text, &crates(packages), "the Rust crates")
            .map_err(|e| e.to_string())
    };
    let two = text(vec![set("app/charts"), set("app/storage")]);
    let (sets, splits) = read(&two, &["charts", "storage"]).unwrap();
    assert_eq!(sets[1].specifier, "app/storage");
    assert!(splits.iter().all(|s| s.parts.is_empty()));
    // One set per crate.
    assert_eq!(
        read(&two, &["charts"]).unwrap_err(),
        "the description of the Rust crates has 2 UI sets for 1 crates"
    );
    // Another nsh's description.
    let mut other = Description::from_json(&two).unwrap();
    other.nsh = "0.0.1".into();
    let error = read(&other.to_json(), &["charts", "storage"]).unwrap_err();
    assert!(
        error.contains("described by nsh 0.0.1 and this nsh is"),
        "{error}"
    );
    assert!(
        read("{\"format\": 0}", &["charts"])
            .unwrap_err()
            .starts_with("the description of the Rust crates: the description is in format 0")
    );
    // A specifier of nsh's own or of another crate.
    for nsh in ["nsh/base", "nsh/base/plot", "nsh", "nsh/mobile"] {
        let error = read(&text(vec![set(nsh)]), &["charts"]).unwrap_err();
        assert!(
            error.contains(&format!(
                "the crate charts is imported as {nsh:?}, one of nsh's own modules"
            )),
            "{error}"
        );
    }
    let error = read(
        &text(vec![set("app/charts"), set("app/charts")]),
        &["charts", "storage"],
    )
    .unwrap_err();
    assert!(
        error.contains("the crates charts and storage are both imported as \"app/charts\""),
        "{error}"
    );
}

/// A crate whose set serves submodules (`Registry::submodule`) is
/// described with them, as the describe program writes them: they are the
/// crate's, nested ones too, and the specifier of a crate's set may still
/// be a path under another crate's.
#[test]
fn a_crate_with_a_submodule_is_described() {
    use nsh_core::element::{
        Registry,
        description::{Split, describe_split},
    };
    fn ui() -> Registry {
        let mut sub = Registry::ui_set("app/ui/sub");
        sub.submodule(Registry::ui_set("app/ui/sub/deep"));
        let mut set = Registry::ui_set("app/ui");
        set.submodule(sub);
        set
    }
    fn extra() -> Registry {
        Registry::ui_set("app/ui/extra")
    }
    fn whole() -> Option<Split> {
        None
    }
    let crates: Vec<AppCrate> = ["ui", "extra"]
        .iter()
        .map(|p| AppCrate::new((*p).into(), PathBuf::from("/app").join(p)))
        .collect();
    let text = describe_split(&[ui, extra], &[whole, whole]);
    let (sets, splits) = super::read_description(&text, &crates, "the Rust crates").unwrap();
    // Every set is served, each by its specifier.
    let specifiers: Vec<&str> = sets.iter().map(|s| s.specifier.as_str()).collect();
    assert_eq!(
        specifiers,
        ["app/ui", "app/ui/sub", "app/ui/sub/deep", "app/ui/extra"]
    );
    // One split per crate, with the submodules its set serves.
    let split: Vec<(&str, Vec<&str>)> = splits
        .iter()
        .map(|s| {
            let subs = s.submodules.iter().map(String::as_str).collect();
            (s.specifier.as_str(), subs)
        })
        .collect();
    assert_eq!(
        split,
        [
            ("app/ui", vec!["app/ui/sub", "app/ui/sub/deep"]),
            ("app/ui/extra", vec![])
        ]
    );
    // Still one set per crate.
    let error = super::read_description(&text, &crates[..1], "the Rust crates").unwrap_err();
    assert_eq!(
        error.to_string(),
        "the description of the Rust crates has 2 UI sets for 1 crates"
    );
    // A submodule that does not follow the set of the list serving it.
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["sets"][3]["submodule_of"] = "app/ui/sub".into();
    let error =
        super::read_description(&value.to_string(), &crates[..1], "the Rust crates").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("lists the submodule \"app/ui/extra\" of \"app/ui/sub\" out of place"),
        "{error}"
    );
}

/// A submodule is imported by its specifier too: one that is another
/// crate's set, or another submodule, is refused, naming both.
#[test]
fn a_submodule_imported_as_another_set_is_refused() {
    use nsh_core::element::{
        Registry,
        description::{Split, describe_split},
    };
    fn ui() -> Registry {
        let mut set = Registry::ui_set("app/ui");
        set.submodule(Registry::ui_set("app/ui/charts"));
        set
    }
    fn charts() -> Registry {
        Registry::ui_set("app/ui/charts")
    }
    fn twice() -> Registry {
        let mut set = Registry::ui_set("app/ui");
        set.submodule(Registry::ui_set("app/ui/charts"))
            .submodule(Registry::ui_set("app/ui/charts"));
        set
    }
    fn whole() -> Option<Split> {
        None
    }
    let crates: Vec<AppCrate> = ["ui", "charts"]
        .iter()
        .map(|p| AppCrate::new((*p).into(), PathBuf::from("/app").join(p)))
        .collect();
    let read = |text: &str, crates: &[AppCrate]| {
        super::read_description(text, crates, "the Rust crates")
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let error = read(&describe_split(&[ui, charts], &[whole, whole]), &crates).unwrap_err();
    assert!(
        error.contains("the submodule \"app/ui/charts\" of the crate ui and the crate charts are both imported as \"app/ui/charts\""),
        "{error}"
    );
    // The crate's set first: the submodule is named second.
    let error = read(&describe_split(&[charts, ui], &[whole, whole]), &crates).unwrap_err();
    assert!(
        error.contains("the crate ui and the submodule \"app/ui/charts\" of the crate charts are both imported as \"app/ui/charts\""),
        "{error}"
    );
    let error = read(&describe_split(&[twice], &[whole]), &crates[..1]).unwrap_err();
    assert!(
        error.contains("the submodule \"app/ui/charts\" of the crate ui and the submodule \"app/ui/charts\" of the crate ui are both imported"),
        "{error}"
    );
}

/// The web runtime names a gate after a set's specifier and a part's
/// name, writing some characters alike: two that come out the same are
/// refused, naming both.
#[test]
fn two_sets_or_parts_of_one_web_gate_are_refused() {
    use nsh_core::element::{Registry, description::Description};
    let crates: Vec<AppCrate> = ["ui", "other"]
        .iter()
        .map(|p| AppCrate::new((*p).into(), PathBuf::from("/app").join(p)))
        .collect();
    // As the describe program writes it: each set's parts under a key
    // of their own.
    let read = |sets: &[(&'static str, &[&str])]| {
        let registries: Vec<Registry> = sets.iter().map(|(s, _)| Registry::ui_set(s)).collect();
        let mut value: serde_json::Value =
            serde_json::from_str(&Description::of(&registries).to_json()).unwrap();
        for (i, (_, parts)) in sets.iter().enumerate() {
            let parts: Vec<serde_json::Value> = parts
                .iter()
                .map(|p| serde_json::json!({ "name": p, "exports": [] }))
                .collect();
            if !parts.is_empty() {
                value["sets"][i]["parts"] = parts.into();
            }
        }
        super::read_description(&value.to_string(), &crates, "the Rust crates")
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    // `nsh_ui_set_app_ui__button` twice: a part and a whole set.
    let error = read(&[("app/ui", &["button"]), ("app/ui--button", &[])]).unwrap_err();
    assert!(
        error.contains("the part \"button\" of the UI set \"app/ui\" of the crate ui and the UI set \"app/ui--button\" of the crate other have the same name in the web runtime, `nsh_ui_set_app_ui__button`"),
        "{error}"
    );
    // `nsh_ui_set_app_ui___x` twice: two parts.
    let error = read(&[("app/ui", &["_x"]), ("app/ui_", &["x"])]).unwrap_err();
    assert!(error.contains("`nsh_ui_set_app_ui___x`"), "{error}");
    // Two whole sets written alike.
    let error = read(&[("app/ui", &[]), ("app-ui", &[])]).unwrap_err();
    assert!(error.contains("`nsh_ui_set_app_ui`"), "{error}");
    assert_eq!(
        read(&[("app/ui", &["button", "dialog"]), ("app/other", &[])]),
        Ok(())
    );
}

/// The directory `path` of the app's crates, as the generated code
/// names it.
fn dir_of(app: &RustApp, path: &str) -> String {
    app.workspace
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join(path)
        .to_string_lossy()
        .into_owned()
}

/// The names of the generated crates and their binaries
/// ([`super::bin_name`]).
mod crate_names {
    use super::super::bin_name;

    /// The twelve bridges of the app that found the bug.
    const BRIDGES: [&str; 12] = [
        "shell-bridge",
        "feed-bridge",
        "media-bridge",
        "auth-bridge",
        "storage-bridge",
        "network-bridge",
        "camera-bridge",
        "location-bridge",
        "share-bridge",
        "payments-bridge",
        "analytics-bridge",
        "notifications-bridge",
    ];

    /// What the generated crates are for, the longest included.
    const WHATS: [&str; 4] = ["describe", "test", "rust-android", "tui-host"];

    #[test]
    fn one_crate_keeps_its_name() {
        assert_eq!(
            bin_name(&["gallery-native"], "describe"),
            "nsh-app-gallery-native-describe"
        );
    }

    #[test]
    fn several_crates_name_the_first_and_a_digest() {
        assert_eq!(
            bin_name(&["charts", "storage"], "describe"),
            "nsh-app-charts-ef5aa537-describe"
        );
        let name = bin_name(&BRIDGES, "describe");
        assert!(name.starts_with("nsh-app-shell-bridge-"), "{name}");
        assert!(name.ends_with("-describe"), "{name}");
    }

    #[test]
    fn names_stay_short_however_many_crates() {
        for count in [1, 2, 12] {
            for what in WHATS {
                let name = bin_name(&BRIDGES[..count], what);
                assert!(name.len() <= 42, "{count} crates: {name} ({})", name.len());
            }
        }
        // As short with twelve crates as with two.
        assert_eq!(
            bin_name(&BRIDGES[..2], "describe").len(),
            bin_name(&BRIDGES, "describe").len()
        );
    }

    #[test]
    fn names_are_stable() {
        assert_eq!(bin_name(&BRIDGES, "test"), bin_name(&BRIDGES, "test"));
        // The digest is of the packages, whatever their order.
        let mut reordered = BRIDGES;
        reordered[1..].reverse();
        assert_eq!(bin_name(&reordered, "test"), bin_name(&BRIDGES, "test"));
    }

    #[test]
    fn names_are_distinct() {
        let mut names = Vec::new();
        for count in 1..=BRIDGES.len() {
            for what in WHATS {
                names.push(bin_name(&BRIDGES[..count], what));
            }
        }
        // The same first crate with other crates beside it.
        names.push(bin_name(&["shell-bridge", "other-bridge"], "describe"));
        // The same crates, another first.
        names.push(bin_name(&["feed-bridge", "shell-bridge"], "describe"));
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count, "{names:#?}");
    }

    #[test]
    fn names_keep_the_prefix() {
        for count in [1, 2, 12] {
            let name = bin_name(&BRIDGES[..count], "describe");
            assert!(name.starts_with("nsh-app-"), "{name}");
        }
    }
}

#[test]
fn an_nshm_links_with_the_features_the_app_turns_on() {
    let extra = AppCrate::new("nsh-extra".into(), PathBuf::from("/cache/nsh-extra"));
    assert_eq!(
        extra.dependency(),
        r#"app_nsh_extra = { package = "nsh-extra", path = "/cache/nsh-extra" }"#
    );
    let extra = extra.with_features(vec!["camera".into(), "push".into()]);
    assert_eq!(
        extra.dependency(),
        r#"app_nsh_extra = { package = "nsh-extra", path = "/cache/nsh-extra", features = ["camera", "push"] }"#
    );
}

/// The nshm the app's crates link through Cargo alone are listed at the
/// version their sets record; listed crates (the app's own, `nsh.lock`'s)
/// and nsh's own are not, nor a set that records no crate.
#[test]
fn nshm_linked_through_cargo_are_listed_by_their_sets_crates() {
    let krate = |package: &str, link: Link| {
        let mut c = AppCrate::new(package.into(), PathBuf::from("/crates").join(package));
        c.link = link;
        c
    };
    let crates = [
        krate("app-native", Link::Listed),
        krate(
            "acme-charts",
            Link::Cargo(Some("version = \"2.0.0\"".into())),
        ),
        krate("acme-local", Link::Cargo(None)),
        krate("acme-bare", Link::Cargo(None)),
        krate("nsh-extra", Link::Nsh("version = \"0.10.0\"".into())),
    ];
    let set = |specifier: &str| crate::web::SetSplit {
        specifier: specifier.into(),
        ..crate::web::SetSplit::default()
    };
    let sets = [
        set("app/native"),
        set("acme/charts"),
        set("acme/local"),
        set("acme/bare"),
        set("nsh-extra"),
    ];
    let defined = |specifier: &str, name: &str, version: &str| {
        let mut c = nsh_core::element::description::SetCrateDescription::default();
        c.specifier = specifier.into();
        c.name = name.into();
        c.version = version.into();
        c
    };
    let defined = [
        defined("app/native", "app-native", "0.1.0"),
        defined("acme/charts", "acme-charts", "2.0.1"),
        defined("acme/local", "acme-local", "0.4.0"),
        defined("nsh-extra", "nsh-extra", "0.10.0"),
    ];
    let listed = super::linked_through_cargo(&crates, &sets, &defined);
    let found: Vec<(&str, &str, &str)> = listed
        .iter()
        .map(|n| (n.name.as_str(), n.version.as_str(), n.module.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("acme-charts", "2.0.1", "acme/charts"),
            ("acme-local", "0.4.0", "acme/local")
        ]
    );
    assert!(listed.iter().all(|n| n.source.is_none()));
}

/// The app's `[patch]` tables reach the generated root, the only manifest
/// Cargo reads them from (#6636); nsh's own patches win.
#[test]
fn workspace_carries_the_apps_patch_tables() {
    let dir = std::env::temp_dir().join(format!("nsh-rust-app-patch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let checkout = dir.join("nsh");
    std::fs::create_dir_all(checkout.join("crates/nsh-core")).unwrap();
    std::fs::write(checkout.join("crates/nsh-core/Cargo.toml"), "").unwrap();
    let mut app = app(&dir, &[], None);
    app.nsh = Nsh::Source(checkout.clone());
    std::fs::write(
        app.dir.join("Cargo.toml"),
        "[package]\nname = \"app\"\n\n[patch.crates-io]\nwgpu-hal = { path = \"forks/wgpu-hal\" }\nnsh-core = { path = \"mine\" }\n\n[patch.\"https://github.com/o/r\"]\ndep = { git = \"https://github.com/me/r\" }\n",
    )
    .unwrap();
    app.write_workspace().unwrap();
    let manifest = std::fs::read_to_string(app.workspace.join("Cargo.toml")).unwrap();
    assert_eq!(
        manifest.matches("[patch.crates-io]").count(),
        1,
        "{manifest}"
    );
    let hal = format!(
        "wgpu-hal = {{ path = {:?} }}",
        app.dir
            .join("forks/wgpu-hal")
            .to_string_lossy()
            .replace('\\', "/")
    );
    assert!(manifest.contains(&hal), "{manifest}");
    let core = format!(
        "nsh-core = {{ path = {:?} }}",
        checkout.join("crates").join("nsh-core").to_string_lossy()
    );
    assert!(manifest.contains(&core), "{manifest}");
    assert!(!manifest.contains("\"mine\""), "{manifest}");
    assert!(
        manifest.contains(
            "[patch.\"https://github.com/o/r\"]\ndep = { git = \"https://github.com/me/r\" }\n"
        ),
        "{manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
