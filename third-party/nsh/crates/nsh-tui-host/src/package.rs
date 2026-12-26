//! A packaged app (`nsh package --target tui`): the executable with its `nsh` directory beside
//! it, holding the bundle (`bundle.nshc`), its assets and `app.json`.

use std::{
    io,
    path::{Path, PathBuf},
};

use nsh_platform_tui::{App, Bundle, Root};

use crate::Args;

/// The package's `nsh` directory next to this executable (a symlink to it, say in
/// `~/.local/bin`, still finds it); `None` for a development host, which has none.
pub(crate) fn next_to_executable() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?.join("nsh");
    dir.join("app.json").is_file().then_some(dir)
}

/// The host's options for the package in `dir`: those `app.json` gives (`"dataDir"`,
/// `"tui"` `"pointsPerCell"`), the rest the defaults.
pub(crate) fn args(dir: PathBuf) -> Args {
    let mut args = Args::default();
    let info = read_info(&dir);
    let field = |key: &str| info.as_ref()?.get(key)?.as_str();
    args.data_dir = field("dataDir").and_then(nsh_engine::resolve_data_dir);
    if let Some(cells) = info
        .as_ref()
        .and_then(|info| info.get("tui")?.get("pointsPerCell")?.as_str())
    {
        match cells.parse() {
            Ok(cells) => args.points_per_cell = cells,
            Err(error) => eprintln!("app.json tui.pointsPerCell: {error}"),
        }
    }
    args.package = Some(dir);
    args
}

/// The app the package in `dir` runs: its bundle, or the Rust app's `root` (a Rust app's
/// package has no bundle).
pub(crate) fn app(dir: &Path, root: Option<Root>) -> io::Result<App> {
    let bundle = dir.join("bundle.nshc");
    if bundle.is_file() {
        // SAFETY: the bytecode is a resource of this app's own package, which `nsh package`
        // compiled for this runtime.
        let mut bundle = unsafe { Bundle::read_trusted(&bundle) }?;
        // The app runs the programs its package ships.
        bundle.system_paths.installed_assets = Some(dir.join("assets"));
        return Ok(App::from(bundle));
    }
    root.map(App::Rust).ok_or_else(|| {
        io::Error::other(format!(
            "no app bundle in {} and the host has no Rust root",
            dir.display()
        ))
    })
}

fn read_info(dir: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_app_json() {
        let dir = std::env::temp_dir().join(format!("nsh-tui-package-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = dir.join("data");
        std::fs::write(
            dir.join("app.json"),
            serde_json::json!({
                "id": "com.example.app",
                "dataDir": data.to_str().unwrap(),
                "tui": { "pointsPerCell": "10x20" },
            })
            .to_string(),
        )
        .unwrap();
        let args = args(dir.clone());
        assert_eq!(args.package.as_deref(), Some(dir.as_path()));
        assert_eq!(args.data_dir, Some(data));
        assert_eq!(args.points_per_cell, "10x20".parse().unwrap());
        assert!(args.bundle.is_none() && args.dev_server.is_none());
        let error = app(&dir, None).err().unwrap().to_string();
        assert!(error.contains("no app bundle"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
