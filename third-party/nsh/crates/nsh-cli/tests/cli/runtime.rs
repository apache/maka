use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A scratch directory, removed when dropped.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nsh-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // The CLI reports the checkout's resolved path (macOS' temporary
        // directory is behind `/var` -> `/private/var`).
        Self(fs::canonicalize(&dir).unwrap())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn coverage_merges_test_and_app_engines_across_jobs() {
    let directory = Directory::new("coverage");
    let root = &directory.0;
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(
        root.join("App.tsx"),
        r#"import { mount, Text } from "nsh";
function unused() {
  return "unused";
}
function App() {
  if (true) {
    return <Text>{1 + 2}</Text>;
  } else {
    return <Text>{unused()}</Text>;
  }
}
mount(App);
"#,
    )
    .unwrap();
    fs::write(
        root.join("helper.ts"),
        "export function value(): number {\n  return 7;\n}\n",
    )
    .unwrap();
    let test = r#"import { expect, open, test } from "nsh/test";
import { value } from "./helper";
const result = value();
test("opens two app engines", async () => {
  expect(result).toBe(7);
  const first = await open("./App.tsx", { clock: {} });
  expect(first.shows("3")).toBe(true);
  const second = await open("./App.tsx", { clock: {} });
  expect(second.shows("3")).toBe(true);
});
"#;
    fs::write(root.join("First.test.tsx"), test).unwrap();
    let report = root.join(".nsh/coverage/lcov.info");
    let run = |jobs: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
            .current_dir(root)
            .args(["test", "--coverage", "--jobs", jobs])
            .output()
            .unwrap();
        let terminal = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{terminal}");
        assert!(
            terminal
                .lines()
                .any(|line| { line.contains('%') && line.contains(".nsh/coverage/lcov.info") }),
            "{terminal}"
        );
        fs::read_to_string(&report).unwrap()
    };

    let one = run("1");
    assert_eq!(
        one.lines()
            .filter(|line| line.starts_with("SF:"))
            .collect::<Vec<_>>(),
        ["SF:App.tsx", "SF:helper.ts"],
    );
    let (app, helper) = one.split_once("end_of_record\n").unwrap();
    assert!(app.lines().any(|line| line == "DA:7,2"), "{app}");
    assert!(app.lines().any(|line| line == "DA:9,0"), "{app}");
    assert!(app.lines().any(|line| line == "FNDA:0,unused"), "{app}");
    assert!(app.lines().any(|line| line == "FNDA:2,App"), "{app}");
    assert!(helper.lines().any(|line| line == "DA:2,1"), "{helper}");

    fs::write(root.join("Second.test.tsx"), test).unwrap();
    let sequential = run("1");
    let (app, helper) = sequential.split_once("end_of_record\n").unwrap();
    assert!(app.lines().any(|line| line == "DA:7,4"), "{app}");
    assert!(helper.lines().any(|line| line == "DA:2,2"), "{helper}");
    assert_eq!(run("2"), sequential);
}

#[test]
fn coverage_write_failure_preserves_junit_and_test_summary() {
    let directory = Directory::new("coverage-write-failure");
    let root = &directory.0;
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(root.join("App.tsx"), "export {};").unwrap();
    fs::create_dir(root.join(".nsh")).unwrap();
    fs::write(root.join(".nsh/coverage"), "blocked").unwrap();

    for (expected, failures, counts) in [(1, 0, "1 passed, 0 failed"), (2, 1, "0 passed, 1 failed")]
    {
        fs::write(
            root.join("Check.test.ts"),
            format!(
                "import {{ expect, test }} from 'nsh/test';\n\
                 test('check', () => expect(1).toBe({expected}));\n"
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
            .current_dir(root)
            .args(["test", "--coverage", "--junit", "out.xml"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        let xml = fs::read_to_string(root.join("out.xml")).unwrap();
        assert!(
            xml.contains(&format!("tests=\"1\" failures=\"{failures}\" errors=\"0\"")),
            "{xml}"
        );
        fs::remove_file(root.join("out.xml")).unwrap();
        let (before_error, error) = stderr.split_once("create .nsh/coverage:").unwrap();
        assert!(
            before_error.contains(&format!("1 test: {counts}")),
            "{stderr}"
        );
        assert!(!before_error.contains("create .nsh/coverage"), "{stderr}");
        assert_eq!(error.lines().count(), 1, "{stderr}");
    }
}

fn run_coverage_runner(root: &Path, messages: &str, exit: i32) -> Output {
    use nsh_core::element::description::{Description, SetDescription};
    fs::write(root.join("nsh.json"), r#"{"rust":"native"}"#).unwrap();
    fs::write(root.join("App.tsx"), "export {};").unwrap();
    fs::write(root.join("Run.test.ts"), "export {};").unwrap();
    fs::create_dir(root.join("native")).unwrap();
    let manifest = root.join("native/Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("metadata.json"),
        serde_json::json!({
            "packages": [{"name": "fixture", "id": "fixture", "manifest_path": manifest, "dependencies": []}],
            "resolve": {"nodes": []}
        })
        .to_string(),
    )
    .unwrap();
    let description = Description {
        nsh: env!("CARGO_PKG_VERSION").to_owned(),
        sets: vec![SetDescription {
            specifier: "fixture/native".to_owned(),
            exports: vec![],
            declarations: String::new(),
            reexported_values: vec![],
            reexported_types: vec![],
            native_values: vec![],
            assets: vec![],
            undocumented: vec![],
        }],
    };
    executable(
        &root.join("nsh-app-fixture-describe"),
        &format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", description.to_json()),
    );
    executable(
        &root.join("nsh-app-fixture-test"),
        &format!(
            r#"#!/bin/sh
case "$1" in *'"coverage_root":'*) ;; *) exit 18;; esac
cat >&2 <<'MESSAGES'
{messages}
MESSAGES
exit {exit}
"#,
        ),
    );
    let cargo = root.join("cargo");
    executable(
        &cargo,
        r#"#!/bin/sh
set -eu
case "$1" in
metadata) cat "$FIXTURE/metadata.json" ;;
build)
    mkdir -p "$CARGO_TARGET_DIR/debug"
    cp "$FIXTURE/$5" "$CARGO_TARGET_DIR/debug/$5"
    ;;
*) exit 19 ;;
esac
"#,
    );
    Command::new(env!("CARGO_BIN_EXE_nsh"))
        .current_dir(root)
        .args(["test", "--coverage", "Run.test.ts"])
        .env("CARGO", cargo)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .env("FIXTURE", root)
        .output()
        .unwrap()
}

#[test]
fn coverage_writes_received_snapshots_after_runner_failure() {
    let directory = Directory::new("coverage-runner-failure");
    let root = &directory.0;
    let out = run_coverage_runner(
        root,
        r#"{"nsh_test":"coverage","snapshot":{"Ok":[{"path":"kept.ts","points":[[4,null]],"hits":[2]}]}}"#,
        17,
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("exited with exit status: 17"), "{stderr}");
    assert_eq!(
        fs::read_to_string(root.join(".nsh/coverage/lcov.info")).unwrap(),
        "SF:kept.ts\nFNF:0\nFNH:0\nDA:4,2\nLF:1\nLH:1\nend_of_record\n"
    );
}

#[test]
fn coverage_warns_once_and_drops_only_the_changed_module() {
    let directory = Directory::new("coverage-changed-map");
    let root = &directory.0;
    let out = run_coverage_runner(
        root,
        r#"{"nsh_test":"coverage","snapshot":{"Ok":[{"path":"changed.ts","points":[[1,null]],"hits":[1]}]}}
{"nsh_test":"coverage","snapshot":{"Ok":[{"path":"changed.ts","points":[[2,null]],"hits":[1]},{"path":"kept.ts","points":[[4,null]],"hits":[2]}]}}
{"nsh_test":"coverage","snapshot":{"Ok":[{"path":"changed.ts","points":[[1,null]],"hits":[1]},{"path":"kept.ts","points":[[4,null]],"hits":[3]}]}}"#,
        0,
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr
            .matches("coverage map changed during the run for changed.ts")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(root.join(".nsh/coverage/lcov.info")).unwrap(),
        "SF:kept.ts\nFNF:0\nFNH:0\nDA:4,5\nLF:1\nLH:1\nend_of_record\n"
    );
}

#[test]
fn coverage_preserves_top_level_return_diagnostics() {
    let directory = Directory::new("coverage-top-level-return");
    let root = &directory.0;
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(root.join("App.tsx"), "export {};").unwrap();
    for (module, source) in [
        ("bad.tsx", "if (false) return;"),
        ("bad.jsx", "if (false) return;"),
        ("bad.ts", "void import.meta.url; if (false) return;"),
    ] {
        fs::write(root.join(module), source).unwrap();
        fs::write(
            root.join("Check.test.ts"),
            format!(
                "import './{module}'; import {{ test }} from 'nsh/test'; test('check', () => {{}});"
            ),
        )
        .unwrap();
        for flags in [&[][..], &["--coverage"][..]] {
            let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
                .current_dir(root)
                .args(["test", "Check.test.ts"])
                .args(flags)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{module} {flags:?}: {stderr}");
            assert!(
                stderr.contains("A 'return' statement can only be used within a function body."),
                "{module} {flags:?}: {stderr}"
            );
        }
    }
}

#[test]
fn coverage_keeps_top_level_return_in_bundled_scripts() {
    let directory = Directory::new("coverage-script-return");
    let root = &directory.0;
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(root.join("App.tsx"), "export {};").unwrap();
    fs::write(
        root.join("script.js"),
        "if (true) return; throw new Error('unreachable');",
    )
    .unwrap();
    fs::write(
        root.join("Check.test.ts"),
        "import './script.js'; import { test } from 'nsh/test'; test('check', () => {});",
    )
    .unwrap();
    for flags in [&[][..], &["--coverage"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
            .current_dir(root)
            .args(["test", "Check.test.ts"])
            .args(flags)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {stderr}");
    }
}

#[test]
fn coverage_reports_no_counted_sources_and_writes_empty_lcov() {
    let directory = Directory::new("coverage-no-sources");
    let root = &directory.0;
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(root.join("App.tsx"), "export {};").unwrap();
    fs::write(
        root.join("Check.test.ts"),
        "import { test } from 'nsh/test'; test('check', () => {});",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
        .current_dir(root)
        .args(["test", "--coverage", "Check.test.ts"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.contains(".nsh/coverage/lcov.info"))
            .collect::<Vec<_>>(),
        ["✓ Coverage: no source files counted (.nsh/coverage/lcov.info)"]
    );
    assert!(!stderr.contains("line coverage"), "{stderr}");
    assert_eq!(fs::read(root.join(".nsh/coverage/lcov.info")).unwrap(), b"");
}

#[test]
fn coverage_rejects_non_headless_and_release_flags_before_resolving_the_app() {
    let directory = Directory::new("coverage-flags");
    for (args, flag) in [
        (&["--release"][..], "--release"),
        (&["--target", "web"][..], "--target"),
        (&["--target=external-example"][..], "--target"),
        (&["--attach"][..], "--attach"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_nsh"))
            .current_dir(&directory.0)
            .args(["test", "--coverage"])
            .args(args)
            .arg("does-not-exist")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.contains(&format!("--coverage cannot be used with {flag}")),
            "{stderr}"
        );
    }
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Lays out a checkout of nsh at `root` that is also an app: its CLI is a
/// copy of this one in the profile directory `bin` (as Cargo lays one out)
/// beside a stale GPUI host, and a mock `cargo` builds a fresh host into
/// `$MOCK_TARGET`, which it reports as the GPUI workspace's target. Returns
/// that `cargo`.
fn gpui_checkout(root: &Path, bin: &Path) -> PathBuf {
    fs::write(root.join("nsh.json"), "{}").unwrap();
    fs::write(
        root.join("App.tsx"),
        "import { mount, Text } from 'nsh'; mount(() => <Text>Hello</Text>);",
    )
    .unwrap();
    let workspace = root.join("crates/gpui");
    fs::create_dir_all(bin).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(root.join("crates/nsh-ios-host")).unwrap();
    fs::write(root.join("crates/nsh-ios-host/Cargo.toml"), "").unwrap();
    fs::write(workspace.join("Cargo.toml"), "").unwrap();
    fs::write(bin.join(".cargo-lock"), "").unwrap();
    fs::copy(env!("CARGO_BIN_EXE_nsh"), bin.join("nsh")).unwrap();
    executable(&bin.join("nsh-gpui-host"), "#!/bin/sh\nexit 42\n");
    let cargo = root.join("cargo");
    executable(
        &cargo,
        r##"#!/bin/sh
set -eu
test "$PWD" = "$GPUI_WORKSPACE"
case " $* " in *' --target-dir '*) exit 43;; esac
case "$1" in
build)
    mkdir -p "$MOCK_TARGET/debug"
    printf '#!/bin/sh\ntouch "$MOCK_TARGET/launched"\n' > "$MOCK_TARGET/debug/nsh-gpui-host"
    chmod +x "$MOCK_TARGET/debug/nsh-gpui-host"
    ;;
metadata)
    printf '{"target_directory":"%s"}\n' "$MOCK_TARGET"
    ;;
*) exit 44;;
esac
"##,
    );
    cargo
}

/// `nsh run --target gpui` of the app at `root`, run as `nsh`, with the
/// mock `cargo` building into `target`.
fn run_gpui(nsh: &Path, root: &Path, cargo: &Path, target: &Path) -> Output {
    Command::new(nsh)
        .args(["run", "--target", "gpui", "--port", "0"])
        .arg(root)
        .env_remove("NSH_RUNTIME")
        .env("CARGO", cargo)
        .env("GPUI_WORKSPACE", root.join("crates/gpui"))
        .env("MOCK_TARGET", target)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .unwrap()
}

/// The checkout's GPUI host was built and launched into `target`.
fn assert_built(output: &Output, target: &Path) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("Built"), "{stderr}");
    assert!(target.join("launched").exists(), "{stderr}");
}

#[test]
fn gpui_uses_its_workspaces_cargo_output_instead_of_a_stale_cli_sibling() {
    let dir = Directory::new("gpui");
    let root = &dir.0;
    let bin = root.join("target/debug");
    let cargo = gpui_checkout(root, &bin);
    // The fork keeps its workspace's target; standard Cargo can use a
    // configured directory. In either case a stale CLI sibling must lose.
    for target in [root.join("crates/gpui/target"), root.join("custom target")] {
        let output = run_gpui(&bin.join("nsh"), root, &cargo, &target);
        assert_built(&output, &target);
    }
}

/// A checkout whose `target/` links to a build cache: the CLI run from the
/// checkout's `target/debug` builds the checkout's host rather than running
/// the stale one beside its resolved path.
#[test]
fn a_checkout_build_through_a_linked_target_builds_its_runtimes() {
    let dir = Directory::new("linked-target");
    let root = dir.0.join("checkout");
    let cache = dir.0.join("cache");
    fs::create_dir_all(&root).unwrap();
    let cargo = gpui_checkout(&root, &cache.join("debug"));
    std::os::unix::fs::symlink(&cache, root.join("target")).unwrap();
    let target = root.join("crates/gpui/target");
    let output = run_gpui(&root.join("target/debug/nsh"), &root, &cargo, &target);
    assert_built(&output, &target);
}

/// `cargo install nsh-cli` puts the command alone in Cargo's `bin`: what it
/// cannot run says to install a release (nsh#7757).
#[test]
fn a_cli_without_runtimes_says_to_install_a_release() {
    let directory = Directory(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("alone-{}", std::process::id())),
    );
    let bin = directory.0.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        directory.0.join("App.tsx"),
        "import { mount, View } from \"nsh\";\nmount(() => <View />);\n",
    )
    .unwrap();
    fs::write(
        directory.0.join("nsh.json"),
        r#"{ "id": "dev.nsh.alone", "name": "Alone", "version": "1.0.0" }"#,
    )
    .unwrap();
    let nsh = bin.join("nsh");
    fs::hard_link(env!("CARGO_BIN_EXE_nsh"), &nsh).unwrap();
    // An Android SDK as far as the package looks at it before the runtime.
    let sdk = directory.0.join("sdk");
    fs::create_dir_all(sdk.join("build-tools/35.0.1")).unwrap();
    for target in ["web", "android"] {
        let output = Command::new(&nsh)
            .args(["package", "App.tsx", "--target", target])
            .current_dir(&directory.0)
            .env("ANDROID_HOME", &sdk)
            .env_remove("NSH_RUNTIME")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{target}: {stderr}");
        assert!(
            stderr.ends_with(
                "error nsh has no runtimes: `cargo install nsh-cli` builds the command only\n\
                 \n\
                 Install a release instead:\n\
                 \n\
                 \x20 cargo uninstall nsh-cli\n\
                 \x20 curl -fsSL https://nsh.dev/install.sh | sh\n\
                 \n\
                 Other ways to install: https://nsh.dev/docs/installation\n"
            ),
            "{target}: {stderr}"
        );
        assert!(!stderr.contains("warn"), "{target}: {stderr}");
    }
    // A release has runtimes, but not every desktop's.
    fs::create_dir(directory.0.join("runtime")).unwrap();
    let output = Command::new(&nsh)
        .args(["package", "App.tsx", "--target", "windows"])
        .current_dir(&directory.0)
        .env_remove("NSH_RUNTIME")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(!stderr.contains("cargo install"), "{stderr}");
}
