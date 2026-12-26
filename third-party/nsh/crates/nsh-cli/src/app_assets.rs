//! `nsh.json` `assets`: files and directories a desktop app ships besides
//! those its code imports, such as a helper program with its libraries.
//!
//! They join the app's other assets before anything is packaged, so they are
//! `asset:/<path>` like an imported file and in every package made from the
//! app's directory: the archive, the installer and the update archive. On
//! macOS every program and library among the assets, a crate's included, is
//! signed before the app is ([`sign_macos`]).

use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, bail};
use nsh_core::platform::Os;

use crate::{
    build::{Asset, Built},
    package::AppConfig,
};

/// Adds the files `config` lists for `os` to those `built` ships: `assets`,
/// then the platform's own (`macos.assets`), relative to `dir` (`nsh.json`'s
/// directory). A phone runs no helper program and a site would publish it,
/// so their packages leave them out.
pub(crate) fn add(
    config: &AppConfig,
    dir: &Path,
    os: Option<Os>,
    built: &mut Built,
) -> anyhow::Result<()> {
    let (platform, own) = match os {
        Some(Os::MacOs) => ("macos", &config.macos.assets),
        Some(Os::Windows) => ("windows", &config.windows.assets),
        Some(Os::Linux) => ("linux", &config.linux.assets),
        _ => return Ok(()),
    };
    let common = config.assets.iter().enumerate();
    let listed = common
        .map(|(index, path)| (format!("nsh.json assets[{index}]"), path))
        .chain(
            own.iter()
                .enumerate()
                .map(|(index, path)| (format!("nsh.json {platform}.assets[{index}]"), path)),
        );
    // A Windows package holds no links: it gets what they name.
    let links = platform != "windows";
    let mut names: HashSet<String> = built.assets.iter().map(|a| a.path.clone()).collect();
    for (at, path) in listed {
        let name = asset_name(path)
            .with_context(|| format!("{at}: `{}` is not a path inside the app", path.display()))?;
        let mut found = Vec::new();
        walk(&dir.join(&name), &name, links, &mut Vec::new(), &mut found)
            .with_context(|| format!("{at}: cannot ship `{}`", path.display()))?;
        // A file the code imports too is one file.
        built
            .assets
            .extend(found.into_iter().filter(|a| names.insert(a.path.clone())));
    }
    Ok(())
}

/// The asset path of `path`, `/`-separated: relative, inside the app's
/// directory and not that directory itself, which holds the packages too.
fn asset_name(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty() && !parts[0].starts_with('@')).then(|| parts.join("/"))
}

/// The files at `source`, named from `name`. `inside` holds the directories
/// being read, which a link may lead back to.
fn walk(
    source: &Path,
    name: &str,
    links: bool,
    inside: &mut Vec<PathBuf>,
    out: &mut Vec<Asset>,
) -> anyhow::Result<()> {
    let meta = fs::metadata(source).with_context(|| format!("read {}", source.display()))?;
    let is_link = fs::symlink_metadata(source)?.is_symlink();
    if meta.is_dir() && !(links && is_link && !inside.is_empty()) {
        let real = dunce::canonicalize(source)?;
        if inside.contains(&real) {
            bail!("{} links to a directory it is in", source.display());
        }
        inside.push(real);
        let mut entries: Vec<_> = fs::read_dir(source)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let file = entry.file_name();
            if file == ".DS_Store" {
                continue;
            }
            let file = file
                .to_str()
                .with_context(|| format!("{} is not UTF-8", entry.path().display()))?;
            walk(&entry.path(), &format!("{name}/{file}"), links, inside, out)?;
        }
        inside.pop();
        return Ok(());
    }
    out.push(Asset {
        path: name.to_owned(),
        source: source.to_owned(),
        targets: Vec::new(),
    });
    Ok(())
}

/// Copies the assets into `to`, a desktop package's `nsh/assets`, with their
/// permissions. For non-Windows targets, a relative link to a file or
/// directory that ships too stays a link: a framework's `Versions/Current`
/// and a library's versioned names are links, and `codesign` refuses a
/// framework without them. Windows packages hold no links, even when built
/// on Unix.
pub(crate) fn copy<'a>(
    assets: impl IntoIterator<Item = &'a Asset>,
    to: &Path,
    os: Option<Os>,
) -> anyhow::Result<()> {
    let links = os != Some(Os::Windows);
    let assets: Vec<&Asset> = assets.into_iter().collect();
    let paths: HashSet<&str> = assets.iter().map(|a| a.path.as_str()).collect();
    // The path itself, a directory with files, or one behind a link that
    // ships (`Versions/Current/Kit`).
    let ships = |path: &str| {
        paths.iter().any(|shipped| {
            let (long, short) = if shipped.len() > path.len() {
                (*shipped, path)
            } else {
                (path, *shipped)
            };
            long.strip_prefix(short)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    for asset in &assets {
        let dest = to.join(&asset.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let copied = match links.then(|| link_target(asset)).flatten() {
            Some((target, name)) if ships(&name) => symlink(&target, &dest),
            _ if asset.source.is_dir() => {
                bail!(
                    "{} links to a directory the app does not ship",
                    asset.source.display()
                )
            }
            _ => copy_file(&asset.source, &dest),
        };
        copied.with_context(|| format!("copy {}", asset.path))?;
    }
    Ok(())
}

/// Copies a file with its permissions, writable by its owner: signing the
/// copy and clearing its attributes write to it, and libraries often come
/// read-only.
fn copy_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    fs::copy(source, dest)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dest)?.permissions().mode();
        if mode & 0o200 == 0 {
            fs::set_permissions(dest, fs::Permissions::from_mode(mode | 0o200))?;
        }
    }
    Ok(())
}

/// What `asset`'s source links to, as written and as an asset path; `None`
/// for a file, a link out of the assets and on Windows.
fn link_target(asset: &Asset) -> Option<(PathBuf, String)> {
    if !cfg!(unix) {
        return None;
    }
    let target = fs::read_link(&asset.source).ok()?;
    let mut parts: Vec<&str> = asset.path.split('/').collect();
    parts.pop();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    let name = parts.join("/");
    Some((target, name))
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_: &Path, _: &Path) -> std::io::Result<()> {
    unreachable!("link_target is None")
}

/// Signs the programs and libraries in `assets`, a macOS package's
/// `nsh/assets`, with `identity`: notarization takes an app only when all of
/// its code is signed. Each keeps the entitlements it came with, such as a
/// JavaScript runtime's for its JIT.
pub(crate) fn sign_macos(assets: &Path, identity: &str) -> anyhow::Result<()> {
    if !assets.is_dir() {
        return Ok(());
    }
    for code in nested_code(assets)? {
        crate::package::codesign_nested(&code, identity)?;
    }
    Ok(())
}

/// The code under `dir`, inside out: Mach-O files, then the bundles that
/// hold them, whose signature seals what is inside.
fn nested_code(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut code = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let mut inner = nested_code(&path)?;
            if let Some(main) = bundle_executable(&path) {
                // Signing it signs the bundle, whose other code may not be.
                inner.retain(|code| *code != main);
                inner.push(path);
            }
            code.append(&mut inner);
        } else if kind.is_file() && is_mach_o(&path)? {
            code.push(path);
        }
    }
    Ok(code)
}

/// The main executable of the directory `path` when `codesign` signs it as
/// one bundle: a framework, or an app, service or plug-in.
fn bundle_executable(path: &Path) -> Option<PathBuf> {
    match path.extension()?.to_str()? {
        "framework" => {
            let current = path.join("Versions/Current");
            let version = match fs::read_link(&current) {
                Ok(version) => path.join("Versions").join(version),
                Err(_) => path.to_owned(),
            };
            Some(version.join(path.file_stem()?))
        }
        "app" | "xpc" | "appex" | "bundle" | "plugin" => {
            let info = plist::Value::from_file(path.join("Contents/Info.plist")).ok()?;
            let name = info
                .as_dictionary()?
                .get("CFBundleExecutable")?
                .as_string()?;
            Some(path.join("Contents/MacOS").join(name))
        }
        _ => None,
    }
}

/// Whether the file is a Mach-O or universal binary, by its magic number. A
/// Java class file has the universal one, followed by a version no binary's
/// count of architectures reaches.
fn is_mach_o(path: &Path) -> anyhow::Result<bool> {
    let mut head = Vec::new();
    fs::File::open(path)
        .with_context(|| format!("read {}", path.display()))?
        .take(8)
        .read_to_end(&mut head)?;
    let Ok(head) = <[u8; 8]>::try_from(head) else {
        return Ok(false);
    };
    Ok(match head[..4] {
        [0xcf | 0xce, 0xfa, 0xed, 0xfe] => true,
        [0xca, 0xfe, 0xba, 0xbe | 0xbf] => {
            u32::from_be_bytes([head[4], head[5], head[6], head[7]]) < 0x20
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nsh-app-assets-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(dir).unwrap()
    }

    fn write(path: PathBuf, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn added(json: serde_json::Value, dir: &Path, os: Os) -> anyhow::Result<Vec<Asset>> {
        let config: AppConfig = serde_json::from_value(json).unwrap();
        let mut built = crate::build::rust_root();
        built.assets.clear();
        add(&config, dir, Some(os), &mut built)?;
        Ok(built.assets)
    }

    fn paths(assets: &[Asset]) -> Vec<&str> {
        assets.iter().map(|a| a.path.as_str()).collect()
    }

    #[test]
    fn lists_files_and_directories_for_every_desktop_and_one() {
        let dir = temp("list");
        write(dir.join("worker/bin/worker"), b"x");
        write(dir.join("worker/locales/en.pak"), b"x");
        write(dir.join("worker/.DS_Store"), b"x");
        write(dir.join("notice.txt"), b"x");

        let all = serde_json::json!({ "assets": ["./worker", "notice.txt", "worker/bin"] });
        for os in [Os::Windows, Os::MacOs, Os::Linux] {
            assert_eq!(
                paths(&added(all.clone(), &dir, os).unwrap()),
                ["worker/bin/worker", "worker/locales/en.pak", "notice.txt"]
            );
        }
        for os in [Os::Web, Os::Ios, Os::Android] {
            assert!(added(all.clone(), &dir, os).unwrap().is_empty());
        }
        // A platform's own files join the common ones.
        let more = serde_json::json!({
            "assets": ["notice.txt"],
            "windows": { "assets": ["worker/bin", "notice.txt"] }
        });
        assert_eq!(
            paths(&added(more.clone(), &dir, Os::Windows).unwrap()),
            ["notice.txt", "worker/bin/worker"]
        );
        assert_eq!(
            paths(&added(more, &dir, Os::Linux).unwrap()),
            ["notice.txt"]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_paths_outside_the_app_and_missing_ones() {
        let dir = temp("refuse");
        for path in ["../x", "/etc", ".", "", "@pkg/x"] {
            let error =
                added(serde_json::json!({ "assets": [path] }), &dir, Os::Linux).unwrap_err();
            assert!(
                format!("{error:#}").contains("nsh.json assets[0]"),
                "{error:#}"
            );
        }
        let error = added(
            serde_json::json!({ "linux": { "assets": ["gone"] } }),
            &dir,
            Os::Linux,
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("nsh.json linux.assets[0]"),
            "{error:#}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copies_keep_permissions_and_the_links_between_shipped_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = temp("copy");
        let framework = dir.join("lib/Kit.framework");
        write(framework.join("Versions/A/Kit"), b"x");
        fs::set_permissions(
            framework.join("Versions/A/Kit"),
            fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        symlink("A", framework.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Kit", framework.join("Kit")).unwrap();
        write(dir.join("elsewhere.txt"), b"y");
        symlink("../elsewhere.txt", dir.join("lib/note.txt")).unwrap();

        let assets = added(serde_json::json!({ "assets": ["lib"] }), &dir, Os::MacOs).unwrap();
        let out = dir.join("out");
        copy(&assets, &out, Some(Os::MacOs)).unwrap();
        let kit = out.join("lib/Kit.framework");
        let link = |path: &str| fs::read_link(kit.join(path)).unwrap();
        assert_eq!(link("Versions/Current"), Path::new("A"));
        assert_eq!(link("Kit"), Path::new("Versions/Current/Kit"));
        assert_eq!(fs::read(kit.join("Kit")).unwrap(), b"x");
        assert_eq!(
            fs::metadata(kit.join("Kit")).unwrap().permissions().mode() & 0o111,
            0o111
        );
        // Its target does not ship, so the package has the file itself.
        let note = out.join("lib/note.txt");
        assert!(fs::symlink_metadata(&note).unwrap().is_file());
        assert_eq!(fs::read(note).unwrap(), b"y");

        // A package that holds no links gets the files they name.
        let windows = added(serde_json::json!({ "assets": ["lib"] }), &dir, Os::Windows).unwrap();
        assert_eq!(
            paths(&windows),
            [
                "lib/Kit.framework/Kit",
                "lib/Kit.framework/Versions/A/Kit",
                "lib/Kit.framework/Versions/Current/Kit",
                "lib/note.txt",
            ]
        );
        let win_out = dir.join("win-out");
        copy(&windows, &win_out, Some(Os::Windows)).unwrap();
        for path in paths(&windows) {
            assert!(
                fs::symlink_metadata(win_out.join(path)).unwrap().is_file(),
                "Windows packages must copy symlinked asset files, not create symlinks: {path}"
            );
        }
        assert_eq!(
            fs::read(win_out.join("lib/Kit.framework/Kit")).unwrap(),
            b"x"
        );
        symlink("..", dir.join("lib/up")).unwrap();
        let error = added(serde_json::json!({ "assets": ["lib"] }), &dir, Os::Windows).unwrap_err();
        assert!(
            format!("{error:#}").contains("directory it is in"),
            "{error:#}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nested_code_is_signed_inside_out() {
        const MACH_O: &[u8] = &[0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];
        let dir = temp("sign");
        write(dir.join("node"), MACH_O);
        write(
            dir.join("addon/a.node"),
            &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2],
        );
        write(
            dir.join("addon/A.class"),
            &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0x41],
        );
        write(dir.join("main.mjs"), b"import x from 'y';");
        let app = dir.join("Helper.app");
        write(app.join("Contents/MacOS/Helper"), MACH_O);
        write(app.join("Contents/MacOS/crash"), MACH_O);
        let mut info = plist::Dictionary::new();
        info.insert("CFBundleExecutable".into(), "Helper".into());
        plist::Value::Dictionary(info)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        let code = nested_code(&dir).unwrap();
        let code: Vec<_> = code
            .iter()
            .map(|path| {
                path.strip_prefix(&dir)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(
            code,
            [
                "Helper.app/Contents/MacOS/crash",
                "Helper.app",
                "addon/a.node",
                "node"
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
