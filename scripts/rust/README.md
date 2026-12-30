<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Native Build and CI Tooling

[简体中文](README.zh-CN.md)

Scripts under `scripts/rust/` and `scripts/ci/` manage native cross-platform packaging, V8 prebuilt caching, third-party license/notice verification, and CI suite execution. See [`packages/cli`](../../packages/cli/README.md) for end-to-end release commands.

## Toolchain and V8 prebuilts

- **macOS** — Xcode 26+ and `libclang` (required by SQLite preupdate-hook bindgen). Run `just setup-dev-signing` once to create a local `Maka Local Dev` code-signing certificate so rebuilds preserve macOS Screen Recording, Accessibility, and Microphone grants (or set `MAKA_CODESIGN_IDENTITY`).
- **Linux** — GLib, X11/XCB, `xkbcommon`, Wayland, Fontconfig, FreeType dev headers, `clang`, `libclang`, and `cargo-portable` (exact setup matches [`.github/actions/build-distribution-target/action.yml`](../../.github/actions/build-distribution-target/action.yml)).
- **Windows** — Visual Studio Build Tools (MSVC), Git for Windows (`sh` on `PATH`), and LLVM (`clang` with `wasm32` target support on `PATH` and `libclang`, e.g. `LIBCLANG_PATH=C:\Program Files\LLVM\bin`, required when `maka-server-web` builds the embedded NSH Web bundle and for `bindgen`).
- **V8 cache** — Release builds pull pinned V8 archives (with LGPL glibc math disabled) from [`v8-prebuilts.json`](v8-prebuilts.json) into `target/v8` (`$CARGO_TARGET_DIR/v8`) and verify SHA-256 digests. A missing pin falls back to a full V8 source build (requires Python, Git, Clang/libclang 19+, and significant disk/CPU).

## Faster local builds and disk use

Run `just setup-forge` once to install the pinned Forge backend under `~/.forge`. `just build-forge` and `just run-forge` set `MAKA_USE_FORGE=1`, which runs the same Cargo commands through Forge and reuses compiled units from the content-addressed store in `~/.forge/store`. Checkouts and worktrees on the same machine share that store via copy-on-write clones instead of duplicating full target trees; plain `cargo` and Forge must not share the same `target/` directory (set `FORGE_HOME` to use another store location, or omit `MAKA_USE_FORGE` to keep using plain Cargo).

Cap the store when disk is tight:

```sh
~/.forge/bin/forge store gc --max-size 2G
```

The embedded NSH Web build normally targets `third-party/nsh/target` (about 7 GB with debug info). To share it across worktrees, point it at one absolute directory before building:

```sh
export MAKA_NSH_TARGET_DIR="$HOME/.cache/maka-nsh-target"
```

`MAKA_NSH_TARGET_DIR` cannot be combined with `NSH_BIN`; leave it unset to keep the default per-checkout target directory.

## Dependency and notice inventories

After changing Cargo or bundled JavaScript dependencies, regenerate and verify the license inventories:

```sh
node scripts/rust/dependencies.mjs generate
node scripts/rust/notices.mjs generate
node scripts/rust/dependencies.mjs check
node scripts/rust/notices.mjs check
```

`notices.json` tracks reviewed Rust and bundled JS components across all distribution targets; [`notices-sources.json`](notices-sources.json) records reviewed upstream license URLs.

## CI

Suite definitions live in [`scripts/ci/suites.mjs`](../ci/suites.mjs) and run identically in local `just` recipes, [`.github/workflows/pr.yml`](../../.github/workflows/pr.yml), and [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) via [`scripts/ci.mjs`](../ci.mjs):

```sh
node scripts/ci.mjs check pr
node scripts/ci.mjs plan --base origin/main
node scripts/ci.mjs run bridge
```

Pull requests run the fast `test` gate (`node scripts/ci.mjs check pr`). Pushes to `main` trace reverse Cargo dependencies plus declared runtime assets (`skills/`, product bundles, helper binaries) with full root coverage, and a daily schedule runs the full suite matrix. The root build job produces a single `cargo nextest` archive (including embedded runtime assets) that downstream OS test runners partition and execute. CI publishes the shared Forge store (`~/.forge/store` and `native-cache`, trimmed to 2 GB before each save) and the nested NSH Web target directories instead of a full `target/` cache; only trusted pushes on producer workers publish them.

## Benchmarks

[`host-comparison/`](host-comparison/README.md) provides an offline Linux harness for comparing end-to-end Host throughput, RSS, and CPU usage against a local loopback SSE model fixture.

## Windows State Root ownership recovery

Maka creates State Root directories under `%LOCALAPPDATA%\Maka` owned by the current Windows user with a private ACL. If an older elevated process left `state-root-owners` or `runtime-hosts` owned by `Administrators` (`S-1-5-32-544`), Maka refuses to adopt it automatically and prints both SIDs. To recover your own directory after stopping all local Hosts, run in an elevated PowerShell:

```powershell
$path = 'C:\Users\YOUR_ACCOUNT\AppData\Local\Maka\state-root-owners'
$acl = Get-Acl -LiteralPath $path
if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne 'S-1-5-32-544') {
    throw 'Expected an Administrators-owned directory.'
}
$backup = [System.IO.Path]::GetTempFileName()
$acl.Sddl | Set-Content -LiteralPath $backup
$acl.SetOwner([System.Security.Principal.WindowsIdentity]::GetCurrent().User)
Set-Acl -LiteralPath $path -AclObject $acl
Write-Output "Backed up previous SDDL to: $backup"
```
