//! `nsh check --format json`: the diagnostics agents and CI read from the
//! CLI.

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

use serde_json::{Value, json};

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An app in a directory of its own, with `App.tsx` `app`, and a `tsc`
/// that reports one type error.
fn app(name: &str, app: &str) -> Directory {
    let dir = Directory(std::env::temp_dir().join(format!(
        "nsh-cli-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    let root = &dir.0;
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("nsh.json"), "{ \"name\": \"Agent\" }\n").unwrap();
    fs::write(
        root.join("tsconfig.json"),
        "{ \"extends\": \"./.nsh/tsconfig.json\", \"include\": [\"**/*.tsx\"] }\n",
    )
    .unwrap();
    fs::write(root.join("App.tsx"), app).unwrap();
    let tsc = root.join("tsc");
    fs::write(
        &tsc,
        "#!/bin/sh\necho \"App.tsx(3,7): error TS2322: Type 'number' is not assignable to type 'string'.\"\nexit 2\n",
    )
    .unwrap();
    fs::set_permissions(&tsc, fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

fn nsh() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nsh"));
    cmd.env("NO_COLOR", "1");
    cmd
}

/// The JSON document a command printed on stdout.
fn report(output: &std::process::Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "{e}: stdout {stdout:?}, stderr {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

const FLAWED: &str = r#"import { mount, View, Text } from "nsh";

mount(() => (
  <View style={{ flex: 1, padding: 16 }}>
    <Text>Welcome</Text>
    <View style={{ height: 20, overflow: "hidden" }}>
      <Text testID="cut">This text is in a box far too short for it, so a view around it cuts it</Text>
    </View>
    <View testID="wide" style={{ width: 2000, height: 10 }} />
    <View testID="icon" role="button" onPress={() => {}} style={{ width: 44, height: 44 }} />
    <View testID="save" role="button" onPress={() => {}}><Text>Save</Text></View>
    <View class="not-a-class" />
  </View>
));
"#;

const CLEAN: &str = r#"import { mount, View, Text } from "nsh";

mount(() => (
  <View style={{ flex: 1, padding: 16, gap: 8 }}>
    <Text role="header">Settings</Text>
    <View role="button" onPress={() => {}} style={{ padding: 8 }}><Text>Save</Text></View>
    <View role="button" accessibilityLabel="Close" onPress={() => {}} style={{ width: 44, height: 44 }} />
  </View>
));
"#;

#[test]
fn check_reports_json_with_codes_and_positions() {
    let dir = app("check-json", FLAWED);
    let output = nsh()
        .args(["check", "--format", "json", "--tsc"])
        .arg(dir.0.join("tsc"))
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report = report(&output);
    assert_eq!(report["ok"], false, "{report}");
    let diagnostics = report["diagnostics"].as_array().unwrap();
    let ts = diagnostics
        .iter()
        .find(|d| d["code"] == "TS2322")
        .expect("the type error");
    assert_eq!(
        (&ts["file"], &ts["line"], &ts["column"], &ts["severity"]),
        (&json!("App.tsx"), &json!(3), &json!(7), &json!("error"))
    );
    let class = diagnostics
        .iter()
        .find(|d| d["code"] == "nsh-unknown-class")
        .expect("the unknown class");
    assert_eq!(
        (&class["file"], &class["line"], &class["severity"]),
        (&json!("App.tsx"), &json!(12), &json!("warning"))
    );
    // Nothing but the document on stdout.
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .lines()
            .count(),
        1
    );
}

#[test]
fn check_reports_codes_and_paths_for_ignored_manifest_fields() {
    let dir = app("check-manifest", CLEAN);
    fs::write(dir.0.join("tsc"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(
        dir.0.join("nsh.json"),
        r#"{
            "web": { "a`b:c": true, "connect": ["example.com", 1] },
            "icon": { "future": "icon.png" }
        }"#,
    )
    .unwrap();
    let check = |format: &str| {
        nsh()
            .args(["check", "--format", format, "--tsc"])
            .arg(dir.0.join("tsc"))
            .arg(&dir.0)
            .output()
            .unwrap()
    };
    let output = check("json");
    let report = report(&output);
    assert!(output.status.success(), "{report}");
    assert_eq!(report["warnings"], 3, "{report}");
    assert_eq!(report["errors"], 0, "{report}");
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 3, "{report}");
    let human = check("human");
    assert!(human.status.success());
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    for (diagnostic, (what, code, path)) in diagnostics.iter().zip([
        (
            "web.connect[1]: invalid type: number, expected a string",
            "nsh-invalid-value",
            Some("web.connect[1]"),
        ),
        (
            "unknown key `web.a`b:c`",
            "nsh-unknown-key",
            Some("web.a`b:c"),
        ),
        // The icon validator reports text, not a field from the parser.
        ("unknown key `icon.future`", "nsh-warning", None),
    ]) {
        let message = format!("nsh.json: {what}, ignored (one of a newer NSH, or a typo)");
        assert_eq!(diagnostic["code"], code);
        assert!(diagnostic.get("kind").is_none(), "{diagnostic}");
        assert_eq!(diagnostic["source"], "nsh");
        assert_eq!(diagnostic["severity"], "warning");
        assert_eq!(diagnostic["message"], message);
        if let Some(path) = path {
            assert_eq!(diagnostic["file"], "nsh.json");
            assert_eq!(diagnostic["path"], path);
        } else {
            assert!(diagnostic.get("file").is_none(), "{diagnostic}");
            assert!(diagnostic.get("path").is_none(), "{diagnostic}");
        }
        assert_eq!(
            stderr.matches(&format!("warn {message}")).count(),
            1,
            "{stderr}"
        );
    }
}

#[test]
fn check_reports_json_when_it_cannot_run() {
    let dir = app("check-json-missing", CLEAN);
    fs::remove_file(dir.0.join("tsconfig.json")).unwrap();
    let output = nsh()
        .args(["check", "--format", "json", "--tsc"])
        .arg(dir.0.join("tsc"))
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report = report(&output);
    let last = report["diagnostics"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["code"], "nsh-error", "{report}");
    assert!(
        last["message"].as_str().unwrap().contains("tsconfig.json"),
        "{report}"
    );
}

#[test]
fn check_validates_static_shader_sources_with_the_runtime_compiler() {
    let dir = app(
        "check-shaders",
        r#"import { Shader as Fx, ShaderEffect } from "nsh";
import { Shader } from "./other";
const HEAD = `fn shade(uv: vec2f) -> vec4f {`;
const TAIL = "return vec4f(uv, 0., 1.); }";
const BAD = `${HEAD}\nreturn mystery; }` as const;
const LIGHTS = { bad: "invalid" } as const;
const LOOP = LOOP;
let mutable = "not WGSL";
const ui = <>
  <Fx source={HEAD + TAIL} />
  <Fx source={BAD} />
  <Fx source={BAD} />
  <Fx source={LIGHTS[props.effect]} />
  <ShaderEffect source="invalid" />
  <Fx source={`partial ${body()}`} />
  <Fx source={LOOP} />
  <Fx source={mutable} />
  <Fx source="ignored" {...props} />
  <Shader source="not NSH" />
</>;
function local(Fx) { return <Fx source="shadowed" />; }
function parameter(BAD) { return <Fx source={BAD} />; }
"#,
    );
    fs::write(dir.0.join("tsc"), "#!/bin/sh\nexit 0\n").unwrap();
    let output = nsh()
        .args(["check", "--format", "json", "--tsc"])
        .arg(dir.0.join("tsc"))
        .arg(&dir.0)
        .output()
        .unwrap();
    let report = report(&output);
    assert!(output.status.success(), "{report}");
    let shaders: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "nsh-invalid-shader")
        .collect();
    assert_eq!(shaders.len(), 2, "{report}");
    for (shader, line) in shaders.iter().zip([5, 14]) {
        assert_eq!(shader["severity"], "warning");
        assert_eq!(shader["file"], "App.tsx");
        assert_eq!(shader["line"], line);
        assert!(shader["column"].as_u64().unwrap() > 1);
    }
    assert!(
        shaders[0]["message"].as_str().unwrap().contains("2:"),
        "{report}"
    );
}
