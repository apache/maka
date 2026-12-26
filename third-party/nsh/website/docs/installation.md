---
title: Installation
description: Install the nsh CLI, set up platform SDKs for iOS, Android, macOS, Windows and Linux, and manage optional runtime components.
order: 20
group: start
---

# Installation

Everything in Native Shell runs through one command: `nsh`. TSX apps need `nsh` alone. Apps that include Rust crates also install a Rust toolchain ([below](#for-apps-written-in-rust)).

## Installing a release

Every [GitHub release](https://github.com/longbridge/nsh/releases) ships prebuilt binaries for macOS, Linux and Windows (`arm64` and `x86_64`). Pick an installer to put `nsh` on your `PATH`:

```sh tabs tab="macOS / Linux"
curl -fsSL https://nsh.dev/install.sh | sh
```

```powershell tabs tab="Windows"
irm https://nsh.dev/install.ps1 | iex
```

```sh tabs tab="Homebrew"
brew install longbridge/tap/nsh
```

```powershell tabs tab="Scoop"
scoop install nsh
```

```sh tabs tab="mise"
mise use nsh
```

```yaml tabs tab="GitHub Actions"
- uses: native-shell/setup-nsh@v1
```

Verify the install in a terminal:

```sh
nsh --version
```

The install script places files in `~/.nsh` and symlinks `~/.local/bin/nsh` (`%LOCALAPPDATA%\nsh\bin` on Windows — open a new terminal afterwards). Set `NSH_VERSION=v0.10.0` to pin a release or `NSH_INSTALL_DIR` to pick another directory.

`cargo install nsh-cli` builds the command alone, without the runtimes apps run on. Use one of the installs above instead, after `cargo uninstall nsh-cli`, so your terminal finds the new `nsh`.

For manual installs or scripts, each release publishes versionless archives (`nsh-macos-arm64.tar.gz`, `nsh-macos-x86_64.tar.gz`, `nsh-linux-x86_64.tar.gz`, `nsh-linux-arm64.tar.gz`, `nsh-windows-x86_64.zip`, `nsh-windows-arm64.zip`, each with a `.sha256`) at `https://github.com/longbridge/nsh/releases/latest/download/<archive>`. Standalone embedding SDKs ship separately as `nsh-embed-ios.zip` and `nsh-embed-android.zip` ([Embedding](./embedding.md)).

> [!NOTE]
> The Linux runtime requires glibc 2.39 and GTK 4.14+ (Ubuntu 24.04 or newer). Homebrew provides Apple silicon macOS and x86_64 Linux builds; use the install script on other architectures. If you download a macOS archive in a browser, clear quarantine with `xattr -dr com.apple.quarantine <dir>` (the install script, Homebrew and mise avoid quarantine).

## Platform tools

Your desktop OS runs NSH apps out of the box once `nsh` is installed. Add the platform SDK for each extra target you want to run or package:

| Platform | Develop and package on | Needs |
|---|---|---|
| iOS | macOS | Xcode and an iOS simulator runtime |
| Android | macOS, Windows, Linux | Android SDK, JDK, and an emulator or device |
| macOS | macOS 14+ | Xcode Command Line Tools |
| Windows | Windows 10 1809+ | WebView2 Runtime (for `<WebView>`) |
| Linux | Linux | GTK 4.14+ |
| [GPUI](./gpui.md) | macOS, Windows, Linux | Metal, DirectX or Vulkan GPU |

### iOS and Mac Catalyst

- Install **Xcode** with its command line tools (`xcrun simctl`, `actool`, `codesign`).
- Install an iOS simulator runtime with `xcodebuild -downloadPlatform iOS`. Apps target iOS 15.0+.

### Android

- Install the **Android SDK** (`ANDROID_HOME` or `ANDROID_SDK_ROOT`) and a **JDK** (for `keytool` and `apksigner`):

```sh
sdkmanager "platforms;android-36" "build-tools;35.0.1" "platform-tools"
```

- Connect a device or start an emulator (`adb devices`). Apps target Android 8 (API 26)+.

### macOS

- Install Xcode Command Line Tools (`xcode-select --install`). Apps require macOS 14+. See [macOS](./macos.md).

### Linux

- Runtime libraries: **GTK 4.14+**, **WebKitGTK 6.0** (for `<WebView>`), and **GStreamer 1.14+** (for audio/video).
- Building native Rust code on Linux also requires `libgtk-4-dev clang` (Debian/Ubuntu), `gtk4 clang` (Arch), or `gtk4-devel clang` (Fedora). See [Linux](./linux.md).

### Windows

- Apps require **Windows 10 1809+** and the WebView2 Runtime (preinstalled on Windows 11) for `<WebView>`.
- Building native Rust code on Windows also requires Visual Studio Build Tools (C++ workload + Windows SDK) and LLVM (`LIBCLANG_PATH` if outside `C:\Program Files\LLVM`). See [Windows](./windows.md).

## Editor setup

- **TSX:** `nsh init` writes `tsconfig.json` and generated declarations in `.nsh/types/`, so VS Code, Zed, Neovim and WebStorm type-check your app automatically ([Project structure](./project-structure.md#tsconfigjson-and-nshtypes)).
- **Rust:** Rust apps are standard Cargo projects checked by rust-analyzer.

## Components

Runtimes for platforms other than your host OS download automatically the first time a command needs them (such as `nsh run --target android` or `nsh package --target web`). Manage them ahead of time with `nsh component`:

```sh
nsh component list
nsh component add android web
nsh component remove gpui
```

| Component | Provides | Platforms |
|---|---|---|
| `android`, `android-symbols` | Android runtime (`--target android`) and crash symbols | All |
| `ios` | iOS and Mac Catalyst runtimes (Intel Macs: simulator and Catalyst only via Xcode 16.4 / iOS 18 SDK; `nsh package --target ios` requires Apple silicon) | macOS |
| `web` | Web runtime (`--target web`) | All |
| `gpui`, `tui` | [GPUI](./gpui.md) and terminal (`--target tui`) dev hosts | All |
| `macos-linker`, `linux-linker`, `windows-linker` | Tree-shaking linkers for packaged TSX apps | Matching host OS |

## For apps written in Rust

Install [rustup](https://rustup.rs) when your app includes Rust crates (`ext/`, a Rust `nshm`, or a full Rust app), then add the targets you build for:

```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios aarch64-apple-ios-macabi   # iOS / Catalyst
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android # Android (needs NDK)
rustup target add wasm32-unknown-unknown                                             # Web
```

To share Rust build artifacts across projects and keep disk usage bounded, we recommend [huacnlee/cargo](https://github.com/huacnlee/cargo) as a drop-in `~/.cargo/bin/cargo` replacement:

```sh tabs tab="macOS / Linux"
curl -fsSL https://huacnlee.github.io/cargo/install.sh | sh
```

```powershell tabs tab="Windows"
irm https://huacnlee.github.io/cargo/install.ps1 | iex
```

## Updating

Upgrade `nsh` and its installed components with:

```sh
nsh upgrade
```

Switch channels with `nsh upgrade nightly` or `nsh upgrade stable`. Homebrew, Scoop and mise update through their own package managers (`brew upgrade nsh`, `scoop update nsh`, `mise upgrade`). Check the [upgrade guide](https://nsh.dev/releases/upgrade) for breaking changes across stable releases.

<details>
<summary>Updating from 0.7.1 or 0.7.2 on macOS (#4002)</summary>

In 0.7.1 and 0.7.2 on macOS, `nsh update` placed the new release in `~/nsh` instead of `~/.nsh`, leaving `~/.local/bin/nsh` broken. Move it back and rerun `nsh update` once to restore installed components:

```sh
[ ! -e ~/.nsh ] && [ -x ~/nsh/bin/nsh ] && ~/nsh/bin/nsh --version && mv ~/nsh ~/.nsh
nsh --version
nsh update
```

</details>

## Installing the nightly build

Every night that `main` changes, a [nightly release](https://github.com/longbridge/nsh/releases/tag/nightly) is published:

```sh tabs tab="macOS / Linux"
curl -fsSL https://nsh.dev/install.sh | sh -s -- --nightly
```

```powershell tabs tab="Windows"
$env:NSH_VERSION = 'nightly'; irm https://nsh.dev/install.ps1 | iex
```

Rust apps build against crates.io releases matching the CLI version; use a stable release or a source checkout for Rust apps.

## GitHub Actions

Use [native-shell/setup-nsh](https://github.com/native-shell/setup-nsh) to install and cache `nsh` and components in CI:

```yaml
- uses: native-shell/setup-nsh@v1
  with:
    version: "0.10"
    components: android, web
```

| Input | Default | Description |
|---|---|---|
| `version` | `stable` | `stable`, `nightly`, partial (`0.10`), or exact tag (`v0.10.0`); `native-shell/setup-nsh@nightly` selects `nightly` without setting `version` |
| `components` | empty | Comma- or space-separated [components](#components) to preinstall |
| `cache` | `true` | Cache the distribution and components via `RUNNER_TOOL_CACHE` and `actions/cache` |
| `token` | `github.token` | Token used to resolve partial versions |

Outputs: `version`, `nsh-version`, `tag`, `channel`, `cachekey`, and `cache-hit`.

## Building from source

Install from `main` with Git, Rust and the [platform tools](#platform-tools):

```sh
curl -fsSL https://nsh.dev/install.sh | sh -s -- --source
```

It keeps the checkout in `~/.nsh/source`, builds the CLI and links it into `~/.local/bin`. Run it again to update. Contributors working on NSH itself can build `./target/debug/nsh` with `cargo build -p nsh-cli`, and see [docs/dev/commands.md](https://github.com/longbridge/nsh/blob/main/docs/dev/commands.md) for building native runtimes and `cargo xtask dist`.

## What works where

| Command | macOS | Linux | Windows |
|---|---|---|---|
| `nsh init`, `build`, `test`, `dev`, `check`, `publish`, `verify` | Yes | Yes | Yes |
| `nsh run` / `package --target macos` | Yes | No | No |
| `nsh run` / `package --target linux` | No | Yes | No |
| `nsh run` / `package --target windows` | No | No | Yes |
| `nsh run` / `package --target ios` (`ios-simulator`, `catalyst`) | Yes (Xcode) | No | No |
| `nsh run` / `package --target android` | Yes | Yes | Yes |
| `nsh run --target web` / `gpui` / `tui` | Yes | Yes | Yes |

## Next steps

Continue to [Getting started](./getting-started.md) to create and run your first app.
