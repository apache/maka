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

<h1 align="center"><img src="assets/logo.png" alt="Maka" width="72" align="absmiddle" /> Apache Maka (Incubating)</h1>

<p align="center">
  <a href="https://maka.apache.org/en/downloads/"><img src="https://img.shields.io/badge/Apache%20Release-0.2.2%20(incubating)-blue" alt="Apache Release 0.2.2 (incubating)" /></a>
  <a href="https://github.com/apache/maka/releases/tag/nightly"><img src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fgithub.com%2Fapache%2Fmaka%2Freleases%2Fdownload%2Fnightly%2Flatest.json&amp;query=%24.version&amp;label=nightly%20(test%20only)&amp;color=orange" alt="Nightly build (test only)" /></a>
</p>

[简体中文](README.zh-CN.md)

Apache Maka (Incubating) is a local-first agent workspace for the terminal and desktop. A background Rust Runtime Host owns model execution, sandboxing, permissions, and SQLite state, keeping an auditable record of every run, approval, and tool receipt.

## Quick start

Prerequisites: Rust stable, Node.js 24+ (CI uses 26), npm, and [just](https://github.com/casey/just). Native Computer Use also requires Xcode Command Line Tools on macOS or X11 development libraries on Linux.

```sh
git clone https://github.com/apache/maka.git
cd maka
just setup
just run
```

`just run` launches the terminal workbench and connects to (or starts) the local Host at `~/.maka/application/host`. Pass `--root <path>` to use a different State Root, `--session <id>` to open an existing conversation, or `--help` to inspect CLI subcommands.

To build release binaries for both the CLI and the native desktop window:

```sh
just build --release
target/release/maka desktop
```

On macOS, `just build` stages `Maka.app` alongside `maka`; on Windows, binaries carry `.exe`. Both the terminal and desktop shells run the same NSH workbench UI against the same Host process—closing the window detaches the UI while in-flight work finishes in the background.

### Linux

- **Supported distributions**: Ubuntu 24.04+, Debian 13+, Fedora 40+, and current rolling distributions (such as Arch Linux). Older enterprise distributions like Rocky Linux 9 / RHEL 9 ship older GLib/Pango/GTK4 headers and `bubblewrap` 0.6.3, which cannot build `maka-desktop-shell` or run the Linux sandbox.
- **Desktop build dependencies**: Building the full desktop shell (`maka-desktop-shell`) requires development packages for **GLib**, **Pango (≥ 1.50)**, and **GTK4 (≥ 4.14)** (e.g. `libgtk-4-dev` on Debian/Ubuntu or `gtk4-devel` on Fedora, which pull in GLib and Pango headers), alongside the X11/Wayland/Fontconfig/FreeType/`libclang` libraries listed in [`scripts/rust/README.md`](scripts/rust/README.md).
- **Sandbox runtime**: Managed command sandboxing ([`platform/sandbox/src/linux.rs`](platform/sandbox/src/linux.rs)) requires `bubblewrap` at `/usr/bin/bwrap` supporting `--disable-userns` (0.8.0+) and `--bind-fd` / `--ro-bind-fd` (upstream 0.10.0+, or distro backports such as Ubuntu 24.04's `0.9.0-1ubuntu0.1`+; 0.11+ recommended — check with `/usr/bin/bwrap --help`). Rocky Linux 9's 0.6.3 does not support `--disable-userns`.
- **CLI-only build**: To build the CLI and Python worker without `maka-desktop-shell` (no GLib/Pango/GTK4 required) after `just setup`:

```sh
cargo build --release --locked -p maka-cli -p maka-python-runtime
```

Add `--no-default-features` on headless hosts to also skip the Linux `native-desktop` Computer Use feature (X11 development libraries).

In WSL, `just run` skips the Linux `native-desktop` feature and bridges Computer Use to the Windows desktop by default. Point `MAKA_CUA_WINDOWS_EXECUTABLE` to a matching Windows `maka.exe` when running from source; see [Computer Use](platform/computer-use/README.md).

## Repository layout

| Directory | Role |
| --- | --- |
| [platform/](platform/README.md) | Plugin kernel, SQLite event log, Host runtime, V8/Python sandboxes, OS isolation, and Computer Use |
| [plugins/](plugins/README.md) | Agent runtime, workspace tools, skills, settings, interactions, and shared domain contracts |
| [products/maka/](products/maka/README.md) | Product composition, NSH workbench, CLI, ACP server, and terminal/desktop shells |
| [products/eval/](products/eval/README.md) | Containerized Harbor evaluation runner against the native Host |
| [packages/plugin-sdk/](packages/plugin-sdk/README.md) | Generated TypeScript contracts and helpers for Host and NSH UI plugins |
| [packages/cli/](packages/cli/README.md) | `@maka-agent/cli` npm launcher for platform-native binaries |
| [scripts/rust/](scripts/rust/README.md) | Native packaging, V8 prebuilt management, license checks, and CI suite runner |
| `website/` | Project website (independent package manifest and lockfile) |

Run `just --list` to see common development recipes. Further reading: [Architecture](ARCHITECTURE.md), [UI Design](DESIGN.md), [Contributing](CONTRIBUTING.md), and [Security](SECURITY.md).

## Distribution

**Apache Releases**: The latest approved release is Apache Maka `0.2.2` (incubating). The signed source archive is the official release; see the [downloads page](https://maka.apache.org/en/downloads/) and [`.github/ASF_SOURCE_RELEASE.md`](.github/ASF_SOURCE_RELEASE.md) for verification instructions.

**Convenience builds**: `@maka-agent/cli` is a thin npm wrapper that dispatches to a platform-specific native binary package built from a single verified source archive; see [packages/cli](packages/cli/README.md).

**Nightly builds**: Rolling pre-release binaries and install scripts are published at [GitHub Releases (`nightly`)](https://github.com/apache/maka/releases/tag/nightly). Nightly builds are unofficial developer previews for testing and are not official ASF releases.

Apache Maka is an effort undergoing incubation at The Apache Software Foundation (ASF). See [DISCLAIMER](DISCLAIMER), [LICENSE](LICENSE), and [NOTICE](NOTICE).
