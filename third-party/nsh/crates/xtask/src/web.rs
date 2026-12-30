//! The web runtime and the website's demos: `nsh.wasm` (`nsh-platform-web`
//! with feature `browser`, the runtime `nsh package --target web` ships as
//! `nsh-browser.wasm`) plus its JS runtime and player page, each demo of
//! `website/demos/*.tsx` compiled by `nsh build` to an ES module the
//! browser's JavaScript engine runs, the effects of the website's Effects pages
//! (`effects/<id>/App.tsx` of `longbridge/nsh-effects`, checked out at
//! `EFFECTS_DIR` or next to this repository) as the demos `fx-<id>`, and the
//! gallery (`examples/gallery`)
//! published with `nsh package --target web`, the website's showcase.
//!
//! ```text
//! <out>/index.html    the player: runs demos/<name>.js for `#<name>`
//! <out>/nsh.js        the DOM runtime, with the browser host it imports:
//! <out>/browser/      the browser host's modules (`web/browser/*.js`)
//! <out>/nsh.wasm      the engine and core
//! <out>/nsh-playground.wasm   the same plus the TSX compiler (the playground)
//! <out>/demos/<name>.js       a demo as an ES module
//! <out>/gallery/      the gallery as `nsh package --target web` writes it:
//! <out>/gallery/nsh.<digest>.js     the DOM runtime (minified)
//! <out>/gallery/nsh.<digest>.wasm   the engine and core
//! ```
//!
//! `astro dev` serves the player from its sources instead.

use std::{fs, path::Path};

use anyhow::Context as _;

use crate::{
    android,
    dist::{cargo, copy, remove},
    term::{self, run},
};

const WASM: &str = "wasm32-unknown-unknown";

pub(crate) fn build(out: &Path) -> anyhow::Result<()> {
    let root = android::root();
    // Relative to the workspace, wherever `cargo xtask` runs from.
    let out = root.join(out);
    let target = crate::cargo::target_dir()?;
    // The playground: the browser runtime plus the TSX compiler, in its own
    // target directory, the checkout's `target/web-playground` wherever the
    // other builds go: switching the feature would rebuild the other one
    // every time. huacnlee/cargo ignores `--target-dir` (its builds are kept
    // apart by their features anyway) and puts the file in the workspace's
    // target directory, where the embedded runtime below lands too: the file
    // is taken from whichever of the two the build wrote, before that build
    // replaces it.
    let playground = [root.join("target/web-playground"), target.to_owned()]
        .map(|dir| dir.join(WASM).join("web/nsh_platform_web.wasm"));
    for file in &playground {
        remove(file)?;
    }
    cargo(
        &[
            "build",
            "--profile",
            "web",
            "-p",
            "nsh-platform-web",
            "--no-default-features",
            "--features",
            "compiler",
            "--target",
            WASM,
            "--target-dir",
            "target/web-playground",
        ],
        "nsh-playground.wasm",
    )?;
    let built = playground
        .iter()
        .find(|file| file.exists())
        .context("the playground's build wrote no nsh_platform_web.wasm")?;
    copy(built, &out.join("nsh-playground.wasm"))?;
    cargo(&["build", "--release", "-p", "nsh-cli"], "nsh")?;
    fs::create_dir_all(out.join("demos"))?;
    let web = root.join("crates/nsh-platform-web/web");
    // The runtime `nsh package --target web` ships (`WebKind::Browser`), in
    // the same target directory and profile: packaging the gallery below
    // reuses it.
    cargo(
        &[
            "build",
            "--profile",
            "web",
            "-p",
            "nsh-platform-web",
            "--no-default-features",
            "--features",
            "browser",
            "--target",
            WASM,
        ],
        "the embedded web runtime",
    )?;
    let embedded = target.join(WASM).join("web");
    copy(
        &embedded.join("nsh_platform_web.wasm"),
        &embedded.join("nsh.wasm"),
    )?;
    copy(&embedded.join("nsh.wasm"), &out.join("nsh.wasm"))?;
    copy(&web.join("nsh.js"), &out.join("nsh.js"))?;
    // `nsh.js` imports the browser host from `./browser/`; its tests and
    // checks stay in the source tree.
    for entry in fs::read_dir(web.join("browser")).context("web/browser")? {
        let path = entry?.path();
        let name = path.file_name().context("name")?;
        if path.extension().is_some_and(|e| e == "js" || e == "txt") {
            copy(&path, &out.join("browser").join(name))?;
        }
    }

    let nsh = target
        .join("release")
        .join(format!("nsh{}", std::env::consts::EXE_SUFFIX));
    let demos = root.join("website/demos");
    // The demos' `nsh build` output, not a cargo build's: in the checkout.
    let tmp = root.join("target/web-demos");
    let step = term::Step::start("bundling the website's demos");
    let mut demos_built = 0;
    for entry in fs::read_dir(&demos).context("website/demos")? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "tsx") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("demo name")?
            .to_owned();
        let dir = tmp.join(&name);
        run(std::process::Command::new(&nsh)
            .args(["build", "--release", "-o"])
            .arg(&dir)
            .arg(&path))
        .with_context(|| format!("bundling {name}"))?;
        copy(
            &dir.join("bundle.js"),
            &out.join("demos").join(format!("{name}.js")),
        )?;
        // Bytecode an earlier player ran.
        let _ = fs::remove_file(out.join("demos").join(format!("{name}.nshc")));
        demos_built += 1;
    }
    if demos.join("assets").is_dir() {
        for entry in fs::read_dir(demos.join("assets"))? {
            let path = entry?.path();
            if path.is_file() {
                copy(
                    &path,
                    &out.join("assets").join(path.file_name().context("name")?),
                )?;
            }
        }
    }
    step.done(format!("bundled {demos_built} demos"));
    build_effects(&root, &nsh, &tmp, &out.join("demos"))?;

    // The gallery, as apps are published: its own page and content-addressed
    // files, all relative, so it works under any base path of the site.
    let step = term::Step::start("packaging the gallery for the web");
    let packaged = tmp.join("gallery");
    if packaged.exists() {
        fs::remove_dir_all(&packaged)?;
    }
    run(std::process::Command::new(&nsh)
        .args(["package", "--target", "web", "-o"])
        .arg(&packaged)
        .arg(root.join("examples/gallery")))
    .context("packaging the gallery")?;
    let gallery = out.join("gallery");
    if gallery.exists() {
        fs::remove_dir_all(&gallery)?;
    }
    // `<packaged>/<the app's name>/`, the one directory there.
    let site = fs::read_dir(&packaged)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .context("nsh package wrote no site")?;
    fs::rename(&site, &gallery).or_else(|_| copy_dir(&site, &gallery))?;
    step.done("packaged the gallery");

    copy(&web.join("index.html"), &out.join("index.html"))?;
    // The embedded player and playground share the gallery's syntax data
    // and `EmojiPicker`'s emoji.
    for (data, what) in [("syntaxes", "syntax data"), ("emoji", "emoji")] {
        let prefix = format!("nsh-{data}.");
        let file = fs::read_dir(&gallery)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
            })
            .with_context(|| format!("the gallery has no {what}"))?;
        copy(&file, &out.join(format!("nsh-{data}.bin")))?;
    }
    term::note(out.strip_prefix(&root).unwrap_or(&out).display());
    Ok(())
}

/// Bundles each effect of the catalog as the demo `fx-<id>`. The catalog is a
/// repository of its own, so an effect that does not build is named and left
/// out, as the pages leave it out, and never stops the site's build.
fn build_effects(root: &Path, nsh: &Path, tmp: &Path, demos: &Path) -> anyhow::Result<()> {
    // An earlier build's: the pages show the effects that have a bundle.
    for entry in fs::read_dir(demos)? {
        let path = entry?.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("fx-"))
        {
            remove(&path)?;
        }
    }
    let catalog = match std::env::var_os("EFFECTS_DIR") {
        Some(dir) => root.join(dir),
        None => root.join("../nsh-effects"),
    }
    .join("effects");
    if !catalog.is_dir() {
        return Ok(());
    }
    let step = term::Step::start("bundling the effects");
    let mut built = 0;
    let mut left_out = Vec::new();
    for entry in fs::read_dir(&catalog)? {
        let source = entry?.path().join("App.tsx");
        let Some(id) = source.parent().and_then(Path::file_name) else {
            continue;
        };
        if !source.is_file() {
            continue;
        }
        let name = format!("fx-{}", id.to_string_lossy());
        let dir = tmp.join(&name);
        let result = run(std::process::Command::new(nsh)
            .args(["build", "--release", "-o"])
            .arg(&dir)
            .arg(&source));
        match result {
            Ok(()) => {
                copy(&dir.join("bundle.js"), &demos.join(format!("{name}.js")))?;
                built += 1;
            }
            Err(error) => left_out.push(error.context(format!("left out {name}"))),
        }
    }
    step.done(format!("bundled {built} effects"));
    for error in &left_out {
        term::report(error);
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            copy(&entry.path(), &dest)?;
        }
    }
    Ok(())
}
