---
title: 安装
description: 安装 nsh 命令行，配置 iOS、Android、macOS、Windows 与 Linux 的平台工具，以及管理可选运行时组件。
order: 20
group: start
---

# 安装

Native Shell 的所有操作都通过单个命令 `nsh` 完成。纯 TSX 应用只需安装 `nsh`；包含 Rust crate 的应用还需安装 Rust 工具链（[见下文](#用-rust-编写的应用)）。

## 安装发行版

每个 [GitHub Release](https://github.com/longbridge/nsh/releases) 都提供 macOS、Linux 与 Windows（`arm64` 和 `x86_64`）的预构建二进制。任选一种方式安装并加入 `PATH`：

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

在终端验证安装：

```sh
nsh --version
```

安装脚本会将文件放入 `~/.nsh` 并软链 `~/.local/bin/nsh`（Windows 安装到 `%LOCALAPPDATA%\nsh\bin`，请新开终端生效）。设置 `NSH_VERSION=v0.10.0` 可固定版本，设置 `NSH_INSTALL_DIR` 可指定目录。

`cargo install nsh-cli` 只编译命令本身，不包含应用运行所需的运行时。请先执行 `cargo uninstall nsh-cli`，再用上面任一方式安装，确保终端找到的是新安装的 `nsh`。

如需手动安装或编写脚本，每次发布均提供不含版本号的压缩包（`nsh-macos-arm64.tar.gz`、`nsh-macos-x86_64.tar.gz`、`nsh-linux-x86_64.tar.gz`、`nsh-linux-arm64.tar.gz`、`nsh-windows-x86_64.zip`、`nsh-windows-arm64.zip`，均附带 `.sha256` 校验文件），固定下载地址为 `https://github.com/longbridge/nsh/releases/latest/download/<archive>`。独立嵌入 SDK 单独提供：`nsh-embed-ios.zip` 与 `nsh-embed-android.zip`（[嵌入现有应用](./embedding.md)）。

> [!NOTE]
> Linux 运行时需要 glibc 2.39 与 GTK 4.14+（Ubuntu 24.04 及以上）。Homebrew 仅提供 Apple silicon macOS 与 x86_64 Linux 构建，其他架构请使用安装脚本。如果在 macOS 上通过浏览器直接下载压缩包，需执行 `xattr -dr com.apple.quarantine <dir>` 解除隔离（使用安装脚本、Homebrew 或 mise 无此问题）。

## 平台工具

安装 `nsh` 后即可直接运行当前桌面端应用。需要运行或打包其他目标平台时，按需准备对应工具：

| 平台 | 开发与打包环境 | 所需工具 |
|---|---|---|
| iOS | macOS | Xcode 与 iOS 模拟器运行时 |
| Android | macOS、Windows、Linux | Android SDK、JDK 与模拟器或真机 |
| macOS | macOS 14+ | Xcode Command Line Tools |
| Windows | Windows 10 1809+ | WebView2 Runtime（使用 `<WebView>` 时） |
| Linux | Linux | GTK 4.14+ |
| [GPUI](./gpui.md) | macOS、Windows、Linux | 支持 Metal、DirectX 或 Vulkan 的 GPU |

### iOS 与 Mac Catalyst

- 安装 **Xcode** 及命令行工具（提供 `xcrun simctl`、`actool`、`codesign`）。
- 通过 `xcodebuild -downloadPlatform iOS` 安装 iOS 模拟器运行时。应用最低支持 iOS 15.0+。

### Android

- 安装 **Android SDK**（配置 `ANDROID_HOME` 或 `ANDROID_SDK_ROOT`）与 **JDK**（供 `keytool` 和 `apksigner` 使用）：

```sh
sdkmanager "platforms;android-36" "build-tools;35.0.1" "platform-tools"
```

- 启动模拟器或通过 USB 连接真机（`adb devices` 可见）。应用最低支持 Android 8（API 26）+。

### macOS

- 安装 Xcode 命令行工具（`xcode-select --install`）。应用最低支持 macOS 14+。详见 [macOS](./macos.md)。

### Linux

- 运行依赖：**GTK 4.14+**、**WebKitGTK 6.0**（用于 `<WebView>`）与 **GStreamer 1.14+**（用于音视频）。
- 在 Linux 编译原生 Rust 代码还需安装 `libgtk-4-dev clang`（Debian/Ubuntu）、`gtk4 clang`（Arch）或 `gtk4-devel clang`（Fedora）。详见 [Linux](./linux.md)。

### Windows

- 应用最低支持 **Windows 10 1809+**，使用 `<WebView>` 时需要 WebView2 Runtime（Windows 11 已预装）。
- 在 Windows 编译原生 Rust 代码还需安装 Visual Studio Build Tools（C++ 桌面开发工作负载与 Windows SDK）以及 LLVM（若未安装在 `C:\Program Files\LLVM`，请设置 `LIBCLANG_PATH`）。详见 [Windows](./windows.md)。

## 编辑器配置

- **TSX**：`nsh init` 会生成 `tsconfig.json` 和 `.nsh/types/` 类型声明，VS Code、Zed、Neovim、WebStorm 开箱即支持类型检查与补全（[项目结构](./project-structure.md#tsconfigjson-and-nshtypes)）。
- **Rust**：Rust 应用是标准 Cargo 工程，直接由 rust-analyzer 提供补全和诊断。

## 组件

非本机平台的运行时会在首次需要时自动下载（如执行 `nsh run --target android` 或 `nsh package --target web`）。也可以用 `nsh component` 预先管理：

```sh
nsh component list
nsh component add android web
nsh component remove gpui
```

| 组件 | 内容 | 适用平台 |
|---|---|---|
| `android`、`android-symbols` | Android 运行时（`--target android`）与崩溃符号 | 全平台 |
| `ios` | iOS 与 Mac Catalyst 运行时（Intel Mac 仅含基于 Xcode 16.4 / iOS 18 SDK 的模拟器与 Catalyst，真机 `nsh package --target ios` 需 Apple silicon） | macOS |
| `web` | Web 运行时（`--target web`） | 全平台 |
| `gpui`、`tui` | [GPUI](./gpui.md) 与终端（`--target tui`）开发宿主 | 全平台 |
| `macos-linker`、`linux-linker`、`windows-linker` | 打包 TSX 应用时按需裁剪的链接器 | 对应桌面系统 |

## 用 Rust 编写的应用

当应用包含 Rust crate（`ext/`、Rust `nshm` 或纯 Rust 应用）时，通过 [rustup](https://rustup.rs) 安装 Rust，并添加目标平台 target：

```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios aarch64-apple-ios-macabi   # iOS / Catalyst
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android # Android（另需 NDK）
rustup target add wasm32-unknown-unknown                                             # Web
```

推荐使用可直接替换 `~/.cargo/bin/cargo` 的 [huacnlee/cargo](https://github.com/huacnlee/cargo)，可在多个项目与 worktree 间共享编译缓存并控制磁盘占用：

```sh tabs tab="macOS / Linux"
curl -fsSL https://huacnlee.github.io/cargo/install.sh | sh
```

```powershell tabs tab="Windows"
irm https://huacnlee.github.io/cargo/install.ps1 | iex
```

## 更新

更新 `nsh` 及已安装的组件：

```sh
nsh upgrade
```

使用 `nsh upgrade nightly` 或 `nsh upgrade stable` 切换发布通道。通过 Homebrew、Scoop 或 mise 安装的版本请使用各自包管理器更新（`brew upgrade nsh`、`scoop update nsh`、`mise upgrade`）。跨版本升级说明见[升级指南](https://nsh.dev/releases/upgrade)。

<details>
<summary>从 macOS 0.7.1 或 0.7.2 升级（#4002）</summary>

0.7.1 与 0.7.2 在 macOS 上执行 `nsh update` 时会将新版本放入 `~/nsh` 而非 `~/.nsh`，导致 `~/.local/bin/nsh` 失效。将目录移回后再执行一次 `nsh update` 即可恢复已安装组件：

```sh
[ ! -e ~/.nsh ] && [ -x ~/nsh/bin/nsh ] && ~/nsh/bin/nsh --version && mv ~/nsh ~/.nsh
nsh --version
nsh update
```

</details>

## 安装 nightly 版本

每当 `main` 有新提交，次日会发布 [nightly 构建](https://github.com/longbridge/nsh/releases/tag/nightly)：

```sh tabs tab="macOS / Linux"
curl -fsSL https://nsh.dev/install.sh | sh -s -- --nightly
```

```powershell tabs tab="Windows"
$env:NSH_VERSION = 'nightly'; irm https://nsh.dev/install.ps1 | iex
```

纯 Rust 应用依赖与 CLI 同版本的 crates.io 发行版；开发 Rust 应用请使用稳定版或源码构建。

## GitHub Actions

在 CI 中使用 [native-shell/setup-nsh](https://github.com/native-shell/setup-nsh) 安装并缓存 `nsh` 与所需组件：

```yaml
- uses: native-shell/setup-nsh@v1
  with:
    version: "0.10"
    components: android, web
```

| 输入参数 | 默认值 | 说明 |
|---|---|---|
| `version` | `stable` | `stable`、`nightly`、部分版本（`0.10`）或精确标签（`v0.10.0`）；使用 `native-shell/setup-nsh@nightly` 会直接选择 `nightly`，无需指定 `version` |
| `components` | 空 | 预安装的[组件](#组件)，用逗号或空格分隔 |
| `cache` | `true` | 通过 `RUNNER_TOOL_CACHE` 和 `actions/cache` 缓存发行版与已安装组件 |
| `token` | `github.token` | 解析部分版本号使用的 GitHub Token |

输出值：`version`、`nsh-version`、`tag`、`channel`、`cachekey`、`cache-hit`。

## 从源码构建

安装 Git、Rust 及[平台工具](#平台工具)后，可直接从 `main` 构建安装：

```sh
curl -fsSL https://nsh.dev/install.sh | sh -s -- --source
```

脚本会将源码保留在 `~/.nsh/source`，构建 CLI 并软链到 `~/.local/bin`，再次运行即可更新。参与 NSH 本身开发可在仓库根目录运行 `cargo build -p nsh-cli` 得到 `./target/debug/nsh`，各平台运行时及 `cargo xtask dist` 命令见 [docs/dev/commands.md](https://github.com/longbridge/nsh/blob/main/docs/dev/commands.md)。

## 各平台可用的命令

| 命令 | macOS | Linux | Windows |
|---|---|---|---|
| `nsh init`、`build`、`test`、`dev`、`check`、`publish`、`verify` | 支持 | 支持 | 支持 |
| `nsh run` / `package --target macos` | 支持 | 不支持 | 不支持 |
| `nsh run` / `package --target linux` | 不支持 | 支持 | 不支持 |
| `nsh run` / `package --target windows` | 不支持 | 不支持 | 支持 |
| `nsh run` / `package --target ios`（`ios-simulator`、`catalyst`） | 支持（需 Xcode） | 不支持 | 不支持 |
| `nsh run` / `package --target android` | 支持 | 支持 | 支持 |
| `nsh run --target web` / `gpui` / `tui` | 支持 | 支持 | 支持 |

## 下一步

继续阅读[快速开始](./getting-started.md)，创建并运行你的第一个应用。
