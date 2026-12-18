---
title: Installation
description: Get the NSH command, from a prebuilt distribution or a source checkout, and the tools each platform needs - iOS, Android, macOS, Windows and Linux.
order: 3
group: start
---

# Installation

Everything NSH does goes through one command, `nsh`. It builds apps written in TSX or Rust, runs them on every platform, serves TSX to development hosts with hot updates, and packages installable apps. You can use it from a prebuilt distribution or build it from a checkout of the repository.

TSX apps need `nsh` alone. Apps with Rust in them (their own crates in `ext/`, a Rust nshm, or an app written in Rust) also need a Rust toolchain ([below](#for-apps-written-in-rust)). On top of that, each platform needs its own tools:

| Platform | Develop and package on | Needs |
|---|---|---|
| iOS | macOS | Xcode and an iOS simulator runtime |
| Android | macOS, Windows or Linux | The Android SDK and a JDK; an emulator or a device |
| macOS | macOS | Xcode's command line tools; apps run on macOS 14+ |
| Windows | Windows | Windows 10 1809+; the WebView2 Runtime for web views |
| Linux | Linux | GTK 4.14+ (and its development packages to build the runtime) |
| [GPUI](./gpui.md) (embedding in GPUI apps) | macOS, Windows or Linux | A GPU (Metal, DirectX or Vulkan); on Linux, Wayland or X11 |

The AppKit host is the default on macOS. Mac Catalyst (`--target catalyst`), a development tool for Catalyst-specific work, needs Xcode like iOS. Details are under [Platform tools](#platform-tools).

## Installing a release

Each [GitHub release](https://github.com/longbridge/nsh/releases) carries the prebuilt distribution (below) for macOS (Apple silicon and Intel), Linux (x86_64 and arm64) and Windows (x86_64 and arm64). Every way of installing it puts the same `nsh` command on your `PATH`.

**macOS and Linux**, with the install script:

```sh
curl -fsSL https://nsh.dev/install.sh | sh
```

It installs the distribution to `~/.nsh` and links `~/.local/bin/nsh` to it; running it again updates it. `NSH_VERSION=v0.1.0` pins a release, `NSH_INSTALL_DIR` picks another directory.

**Windows**, in PowerShell:

```powershell
irm https://nsh.dev/install.ps1 | iex
```

It installs to `%LOCALAPPDATA%\nsh` and adds its `bin` to your user `PATH` (open a new terminal afterwards). `$env:NSH_VERSION` and `$env:NSH_INSTALL_DIR` work as above.

**Homebrew** (Apple silicon Macs and x86_64 Linux):

```sh
brew install longbridge/tap/nsh
```

**Scoop** (x86_64 Windows):

```powershell
scoop install https://github.com/longbridge/nsh/releases/latest/download/nsh.json
```

**mise** (all three):

```sh
mise use -g github:longbridge/nsh
```

**GitHub Actions** (Linux, macOS and Windows, with caching; [native-shell/setup-nsh](https://github.com/native-shell/setup-nsh), [below](#github-actions)):

```yaml
- uses: native-shell/setup-nsh@v1
```

The archives (`nsh-macos-arm64.tar.gz`, `nsh-macos-x86_64.tar.gz`, `nsh-linux-x86_64.tar.gz`, `nsh-linux-arm64.tar.gz`, `nsh-windows-x86_64.zip`, `nsh-windows-arm64.zip`, each with a `.sha256`) carry no version in their names, so `https://github.com/longbridge/nsh/releases/latest/download/<archive>` always fetches the latest. Each holds the CLI and the runtime of its own platform; the runtimes of the other platforms are [components](#components), added when they are first needed. The embedding SDKs are released alone, for native apps that embed NSH: `nsh-embed-ios.zip` and `nsh-embed-android.zip`.

> [!NOTE]
> The binaries are not signed yet. macOS quarantines files downloaded by a browser; the install script, Homebrew and mise download with `curl` and are not affected, otherwise run `xattr -dr com.apple.quarantine <dir>`. The Linux runtime needs glibc 2.39 and GTK 4.14 or newer (Ubuntu 24.04 and later). Homebrew and Scoop install the Apple silicon, x86_64 Linux and x86_64 Windows builds; use the install script on the others.

## Components

The runtimes for platforms other than the one you develop on are components of the release, as `rustup component add` installs a toolchain's parts. The first command that needs one, such as `nsh run --target android` or `nsh package --target web`, downloads it from the release of your `nsh`, checks its SHA-256 and installs it next to the CLI. `nsh component` manages them ahead of time:

`nsh component list` shows the components for this machine, installed or not; `nsh component add` installs them ahead of time, e.g. before going offline; `nsh component remove` frees the space again:

```sh
nsh component list
nsh component add android web
nsh component remove gpui
```

| Component | Holds | Published for |
|---|---|---|
| `android` | The Android runtime (`--target android`) | Every platform |
| `android-symbols` | The Android runtime's symbols, for crash reports and `ndk-stack` | Every platform |
| `ios` | The iOS and Mac Catalyst runtimes (`--target ios`, `catalyst`, `nsh package --target ios`). On Intel Macs only the simulator and Mac Catalyst ones (`--target ios`, `catalyst`, `nsh package --target ios-simulator`), built with the iOS 18 SDK of Xcode 16.4, the last Xcode that runs on Intel; there is no device runner, so no `nsh package --target ios` | macOS (Apple silicon and Intel) |
| `web` | The web runtimes (`--target web`) | Every platform |
| `gpui` | The [GPUI](./gpui.md) development host (`--target gpui`) | Every platform, built for it |
| `tui` | The terminal development host (`--target tui`) | Every platform, built for it |
| `windows-linker` | The linker that gives a TSX app's executable only the parts of `nsh/base` it imports (`nsh package --target windows`) | Windows x86_64 |
| `macos-linker` | The same for macOS (`nsh package --target macos`) | macOS arm64 |
| `linux-linker` | The linker that gives a TSX app's executable only the parts of `nsh/base` it imports (`nsh package --target linux`) | Linux x86_64 |

A component always comes from the same build as the CLI. `nsh upgrade` adds the installed components again from the release it updates to. A nightly build's components are replaced every night, so a nightly `nsh` from an earlier night asks you to run `nsh upgrade` first.

## GitHub Actions

The [native-shell/setup-nsh](https://github.com/native-shell/setup-nsh) action installs `nsh` on Linux, macOS and Windows runners and adds it to `PATH`. With no inputs, `native-shell/setup-nsh@v1` installs the latest `stable` release:

```yaml
- uses: native-shell/setup-nsh@v1
  with:
    version: "0.9"
    components: android, web
```

| Input | Default | Description |
|---|---|---|
| `version` | `stable` | `stable` (latest release), `nightly` ([nightly build](#installing-the-nightly-build)), a partial version (`0.8`), or an exact release (`v0.9.0` or `0.9.0`). Using `@nightly` selects `nightly` without setting `version`. |
| `components` | empty | Comma- or space-separated [components](#components) to install via `nsh component add` (e.g. `android, web`, `ios`), cached together with the distribution. |
| `cache` | `true` | Cache the distribution and requested components via `RUNNER_TOOL_CACHE` and `actions/cache`. |
| `token` | `github.token` | GitHub token used to resolve partial versions through the GitHub API. |

Outputs: `version` (installed version, e.g. `0.9.0`), `nsh-version` (full `nsh --version` string), `tag` (resolved release tag, e.g. `v0.9.0` or `nightly`), `channel` (`stable` or `nightly`), `cachekey` (short build identifier for custom cache keys) and `cache-hit` (`true` or `false`).

## For apps written in Rust

Install Rust through [rustup](https://rustup.rs) when the app has Rust in it: a crate of its own in `ext/`, a Rust nshm, or a whole app in Rust. `nsh` builds the app's runner for each target with Cargo, from those crates and NSH's crates on crates.io at the CLI's version, so add the Rust targets of the platforms you run on. For the iOS simulator, iOS devices and Mac Catalyst:

```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios aarch64-apple-ios-macabi
```

For Android (with the SDK's NDK):

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
```

For the web:

```sh
rustup target add wasm32-unknown-unknown
```

We recommend building with [huacnlee/cargo](https://github.com/huacnlee/cargo), a fork of Cargo optimized by [huacnlee](https://github.com/huacnlee) so Rust build artifacts never fill the disk: every project and Git worktree shares one build directory that stays under a size limit on its own. With 50 worktrees it takes about 90% less disk space than stock Cargo, and a 512 GB disk is plenty. It is a drop-in replacement for `~/.cargo/bin/cargo` with nothing to configure:

On macOS and Linux:

```sh
curl -fsSL https://huacnlee.github.io/cargo/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://huacnlee.github.io/cargo/install.ps1 | iex
```

The desktops build for the machine you are on. `cargo run` in a Rust app's directory starts it on the desktop backend directly, which builds with the backend's development libraries ([Platform tools](#platform-tools)). Android builds also use an **NDK** from the SDK, as [building the Android runtime](#building-the-android-runtime) does.

## The prebuilt distribution

The distribution is a directory, `dist/nsh`, with the CLI and the prebuilt native runtimes it packages apps with:

```sh
dist/nsh/bin/nsh                                             # the CLI
dist/nsh/runtime/ios/iphoneos/nsh-ios-app                    # runs packaged apps on iOS devices
dist/nsh/runtime/ios/iphonesimulator/{nsh-ios-app,nsh-ios-host}
dist/nsh/runtime/ios/maccatalyst/nsh-ios-host                # the Mac Catalyst development host
dist/nsh/runtime/android/{release,dev}/                      # classes.dex, lib/<abi>/libnsh.so, symbols/<abi>/libnsh.so
dist/nsh/runtime/macos/{nsh-macos-host,nsh-macos-app}        # the macOS (AppKit) development host and release runner
dist/nsh/runtime/linux/{nsh-linux-host,nsh-linux-app}        # the Linux development host and release runner
dist/nsh/runtime/windows/{nsh-windows-host,nsh-windows-app}.exe  # the Windows development host and release runner
dist/nsh/runtime/gpui/nsh-gpui-host[.exe]                    # the GPUI development host, for this OS
dist/nsh/runtime/tui/nsh-tui-host[.exe]                      # the terminal development host (nsh run --target tui)
dist/nsh/runtime/web/{nsh.wasm,nsh-dev.wasm,nsh.js}          # the web runtimes (nsh package / run --target web)
dist/nsh/embed/ios/{NativeShell,NativeShellDev}.xcframework  # embedding in iOS apps
dist/nsh/embed/android/{nsh,nsh-dev}.aar                     # embedding in Android apps
```

Put `dist/nsh/bin` on your `PATH` (or call `dist/nsh/bin/nsh` directly) and keep the directory together: `nsh` finds the runtimes next to itself, in `bin/../runtime` (through a symlink to it, as the installers make, too). The release archives are made from it: each platform's archive keeps `bin` and its own runtime, the other runtimes become [components](#components) and `embed` the SDK archives.

```sh
export PATH="$PWD/dist/nsh/bin:$PATH"
nsh --version
```

The distribution is made with `cargo xtask dist` in a checkout (below). The `nsh` binary it contains is built for that machine. On a Mac with Xcode it includes the iOS and macOS runtimes (the simulator and Mac Catalyst of its processor; the device runner on Apple silicon only); on Linux it includes the Linux runtime instead, built for that machine; on Windows the Windows runtime, with `bin\nsh.exe`. Each also includes the [GPUI](./gpui.md) and terminal development hosts, built for that machine. All include the Android runtime (on Windows only when the Android SDK is found).

## Installing the nightly build

Every night that `main` changes, it is built and published as the [nightly release](https://github.com/longbridge/nsh/releases/tag/nightly), with the same archives as a release.

**macOS and Linux**:

```sh
curl -fsSL https://nsh.dev/install.sh | sh -s -- --nightly
```

**Windows**, in PowerShell (`NSH_VERSION` names the release to install, here `nightly`):

```powershell
$env:NSH_VERSION = 'nightly'; irm https://nsh.dev/install.ps1 | iex
```

`nsh -V` then shows the commit and the channel, such as `nsh 0.4.0 (abcdef0 nightly)`.

Apps written in Rust build their runner with NSH's crates on crates.io at the CLI's version, the last release's; for those apps, use a release or the source.

## Updating

`nsh upgrade` updates an installed `nsh` to the latest build of its channel: the latest release, or the latest nightly for a nightly build. Naming a channel switches to it, as `rustup update nightly` does: `nsh upgrade nightly` moves to the nightly build of `main`, `nsh upgrade stable` goes back to the latest release.

```sh
nsh upgrade
```

It downloads the same archive as the install scripts, checks its SHA-256, replaces the whole distribution directory and adds the components that were installed again. What NSH keeps in its home (`~/.nsh` by default, the same directory) stays: installed nshm (`nshms`), their shared builds (`builds`) and a `--source` checkout (`source`). Running the install script again keeps them too. Homebrew, Scoop and mise update the `nsh` they installed themselves (`brew upgrade nsh`, `scoop update nsh`, `mise upgrade`).

An app written for an older version may need changes. The [upgrade guide](https://nsh.dev/releases/upgrade) lists the Breaking Changes of every stable release, with their replacements: read each version after the one the app was on.

### Updating from 0.7.x on macOS

On macOS, `nsh update` in 0.7.1 and 0.7.2 puts the new release in `~/nsh` instead of `~/.nsh` ([#4002](https://github.com/longbridge/nsh/issues/4002)): `nsh` is then not found, because `~/.local/bin/nsh` still points into `~/.nsh`. The update runs the old `nsh`'s updater, so the new release cannot prevent it. Move the distribution back; the command does nothing when `~/.nsh` exists or `~/nsh` holds no `nsh`:

```sh
[ ! -e ~/.nsh ] && [ -x ~/nsh/bin/nsh ] && ~/nsh/bin/nsh --version && mv ~/nsh ~/.nsh
nsh --version
```

Then run `nsh update` once more (in 0.8 it updates `nsh` itself, as `nsh upgrade` does now): it adds back the components the update could not. nshm installed in `~/.nsh/nshms` are installed again, at the versions `nsh.lock` pins, the next time each app builds (`nsh run`, `nsh package`).

## Building from source

With Git, Rust and the [platform tools](#platform-tools), on macOS and Linux:

```sh
curl -fsSL https://nsh.dev/install.sh | sh -s -- --source
```

It keeps the checkout in `~/.nsh/source`, builds the CLI and links it into `~/.local/bin`; run it again to update. To work on NSH itself, clone the repository and build the CLI there; it builds the desktop and web runtimes it runs on when they are missing:

The CLI is then `./target/debug/nsh`:

```sh
git clone https://github.com/longbridge/nsh.git && cd nsh
cargo build -p nsh-cli
```

A CLI built into a target directory outside the checkout (`CARGO_TARGET_DIR`) uses NSH's released crates and runtimes, and says so.

The commands for the iOS and Android runtimes and the release runners are in the repository's [AGENTS.md](https://github.com/longbridge/nsh/blob/main/AGENTS.md#commands).

## Platform tools

### iOS and Mac Catalyst

- **Xcode** (with its command line tools). `nsh run` uses `xcrun simctl` to boot simulators and install the development host; `nsh package` uses `actool` for app icons and `codesign` for signing.
- An iOS simulator runtime. If none is installed, install one with `xcodebuild -downloadPlatform iOS`.
- Apps target iOS 15.0 and later.

### Android

- **The Android SDK**, found through `ANDROID_HOME`, `ANDROID_SDK_ROOT` or Android Studio's default place (`~/Library/Android/sdk`, `%LOCALAPPDATA%\Android\Sdk` on Windows), with:
  - `platforms;android-35` and a recent `build-tools` (NSH uses `aapt2`, `zipalign` and `apksigner` from it, no Gradle);
  - `platform-tools` (`adb`).
- **A JDK** (`keytool` creates the debug keystore in `~/.android/debug.keystore` the first time you package, `apksigner` needs Java).
- A running emulator or a device connected over `adb`. Apps need Android 8 (API 26) or later.

```sh
sdkmanager "platforms;android-35" "build-tools;35.0.1" "platform-tools"
```

### macOS

- **Xcode's command line tools** (`xcode-select --install`): the SDK and clang to build the runtime, `codesign` and `sips` to package apps.
- Apps need macOS 14 or later.

See [macOS](./macos.md).

### Linux

- **GTK 4.14** or later, with their development packages and clang to build the runtime: `libgtk-4-dev clang` (Debian, Ubuntu 24.04 or later), `gtk4 clang` (Arch), `gtk4-devel clang` (Fedora).
- **WebKitGTK 6.0** (2.42 or later) for web views and download decisions: `libwebkitgtk-6.0-dev` (Debian, Ubuntu), `webkitgtk-6.0` (Arch), `webkitgtk6.0-devel` (Fedora) to build the runtime; apps then need it where they run. Without it, `cargo xtask dist` builds the runtime with placeholders for web views.
- **GStreamer** 1.14 or later, for video and sound, where apps run: its base plug-ins and the plug-ins for the video and audio formats apps play. Building needs nothing of it; without it an app still starts, and loading a sound fails naming the missing library.

See [Linux](./linux.md).

### Windows

- **Windows 10 1809** or later, or Windows 11. The WebView2 Runtime (part of Windows 11, installed with Edge on Windows 10) for web views.
- To build the runtime: **Visual Studio Build Tools** with the "Desktop development with C++" workload and the Windows SDK, and **LLVM** (libclang, for QuickJS' bindings; found in `C:\Program Files\LLVM`, else set `LIBCLANG_PATH`).

See [Windows](./windows.md).

### Building the Android runtime

Building the Android runtime from a checkout (`cargo xtask android`) additionally needs an **NDK** from the SDK (`ndk;<version>`; set `ANDROID_NDK_HOME` if the newest one installed is incomplete) and `javac`. The embedding libraries alone: `cargo xtask android-embed` (`dist/nsh/embed/android/{nsh,nsh-dev}.aar`).

## What works where

| Command | macOS | Linux | Windows |
|---|---|---|---|
| `nsh init`, `nsh build`, `nsh test`, `nsh dev`, `nsh check` | Yes | Yes | Yes |
| `nsh run --target macos`, `nsh package --target macos` | Yes | No | No |
| `nsh run --target linux` (the default on Linux), `nsh package --target linux` | No | Yes | No |
| `nsh run --target windows` (the default on Windows), `nsh package --target windows` | No | No | Yes |
| `nsh run --target gpui` (the backend GPUI apps embed) | Yes | Yes | Yes |
| `nsh run --target ios`, `nsh package --target ios` / `ios-simulator` | Yes, with Xcode | No | No |
| `nsh run --target android`, `nsh package --target android` | Yes | Yes, from a checkout | Yes, with the Android runtime |
| `nsh keygen`, `certify`, `publish`, `verify`, `revoke` | Yes | Yes | Yes |
| `nsh run --target catalyst` (Mac Catalyst) | Yes | No | No |

On Linux, build the CLI and the Android runtime from a checkout (`cargo build -p nsh-cli` and `cargo xtask android --dev`); the NDK's Linux toolchain is used automatically. On Windows the NDK's Windows toolchain is used the same way, and `cargo xtask dist` includes the Android runtime when it finds the Android SDK.

## Editor setup

A Rust app is a Cargo project: rust-analyzer (VS Code, Zed, Neovim, RustRover) checks it and completes NSH's API, with its doc comments, as for any crate.

For TSX, NSH needs no NPM. `nsh init` writes a `tsconfig.json` and the type declarations of everything NSH provides into `.nsh/types`, and every command that builds the app keeps them up to date. Any editor that uses the TypeScript language server (VS Code, Zed, Neovim, WebStorm) type-checks the app with them. See [Project structure](./project-structure.md#tsconfigjson-and-nshtypes).

## Next steps

Continue with [Getting started](./getting-started.md) to create an app and run it.
