//! Embeds `windows.manifest` in the development host: the Common-Controls
//! 6.0 dependency (the themed system dialogs) and per-monitor v2 DPI
//! awareness, which `nsh-platform-windows` asks for again in code. The
//! release runner gets the same manifest from `nsh package`, which edits
//! the prebuilt (and linked again) executable's resources.
//!
//! The manifest goes in as a `.res` the linker is given, not as
//! `/MANIFESTINPUT`: `lld-link` built without libxml2 (the stock LLVM
//! `cargo xwin` uses) merges input manifests by running `mt.exe`
//! (`createManifestXmlWithExternalMt`, lld/COFF/DriverUtils.cpp), which a
//! cross-build does not have. `link.exe` and `lld-link` both take a `.res`
//! and neither needs a tool for it.

use std::{env, fs, path::PathBuf};

/// `RT_MANIFEST`, and `CREATEPROCESS_MANIFEST_RESOURCE_ID`, the one the
/// loader reads for the process.
const RT_MANIFEST: u16 = 24;
const MANIFEST_ID: u16 = 1;

/// A `.res` file: the empty 32-byte entry every file starts with, then one
/// entry for the manifest (a header of the data size, the header size, the
/// type and name as ordinals, the data version, the memory flags
/// (`MOVEABLE | PURE`), the language (neutral), the version and the
/// characteristics, and the data padded to a DWORD).
fn manifest_res(manifest: &[u8]) -> Vec<u8> {
    fn entry(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(32u32.to_le_bytes());
        for ordinal in [RT_MANIFEST, MANIFEST_ID] {
            out.extend(0xffffu16.to_le_bytes());
            out.extend(ordinal.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend(0x0030u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }
    let mut res = Vec::new();
    // The empty entry: type 0 and name 0.
    res.extend(0u32.to_le_bytes());
    res.extend(32u32.to_le_bytes());
    for _ in 0..2 {
        res.extend(0xffffu16.to_le_bytes());
        res.extend(0u16.to_le_bytes());
    }
    res.extend([0; 16]);
    res.extend(entry(manifest));
    res
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=windows.manifest");
    if env::var("CARGO_CFG_WINDOWS").is_err()
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let manifest = fs::read(
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("windows.manifest"),
    )
    .expect("read windows.manifest");
    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("windows-manifest.res");
    fs::write(&res, manifest_res(&manifest)).expect("write windows-manifest.res");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
