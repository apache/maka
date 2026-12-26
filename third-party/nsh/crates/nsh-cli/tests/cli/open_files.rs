//! `nsh` raises its soft limit on open files to the hard one before it does
//! anything else: a bundle opens many modules at once, and a shell's soft
//! limit can be as low as 256. Processes it starts inherit the raised limit.

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn soft_open_file_limit_is_raised_at_startup() {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir =
        Directory(std::env::temp_dir().join(format!("nsh-cli-open-files-{}", std::process::id())));
    let root = &dir.0;
    fs::create_dir_all(root).unwrap();
    // A platform outside NSH (`nsh run --target <name>`) is a process `nsh`
    // starts: it reports the soft limit it got.
    let platform = root.join("nsh-platform-openfiles");
    fs::write(&platform, "#!/bin/sh\nulimit -S -n\n").unwrap();
    fs::set_permissions(&platform, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        root.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("/bin/sh")
        .args([
            "-c",
            r#"ulimit -S -n 256 && exec "$0" run --target openfiles"#,
            env!("CARGO_BIN_EXE_nsh"),
        ])
        .env("PATH", path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let soft = stdout.trim();
    assert!(
        soft == "unlimited" || soft.parse::<u64>().unwrap() > 256,
        "soft limit {soft}"
    );
}
