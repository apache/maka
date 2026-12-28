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

# Maka 产品组装

[English](README.md)

`products/maka/` 将底层 [platform](../../platform/README.zh-CN.md) 与业务 [plugins](../../plugins/README.zh-CN.md) 组装为最终交付的 `maka` CLI、ACP 服务以及终端/桌面工作台。

| 目录 | Crate / 包名 | 职责 |
| --- | --- | --- |
| [`bundle/`](bundle/README.zh-CN.md) | `@maka-agent/product` | 选取内置插件包并生成默认 Host 与 UI 部署组合 |
| [`native/`](native/src/lib.rs) | `maka-product-native` | 汇总并注册编译进二进制的原生 Rust `HostService` 工厂 |
| [`client/`](client/src/lib.rs) | `maka-app-client` | 面向公开 Host 服务的强类型 Rust 客户端封装 |
| [`workbench/`](workbench/package.ts) | `maka-workbench` | 终端与桌面共用的 TSX/NSH 界面包（`app/App.tsx`）及原生绑定（`src/bindings.rs`） |
| [`terminal-shell/`](terminal-shell/src/lib.rs) | `maka-terminal-shell` | 在终端内渲染并驱动 NSH 工作台（支持字符网格与终端像素协议） |
| [`desktop-shell/`](desktop-shell/src/main.rs) | `maka-desktop-shell` | 在独立原生窗口运行同一套 NSH 工作台（macOS AppKit、Windows Direct2D、Linux GTK） |
| [`acp/`](acp/src/lib.rs) | `maka-acp` | 通过 Agent Client Protocol 向外部编辑器与客户端暴露会话服务 |
| [`cli/`](cli/src/main.rs) | `maka-cli` | 构建 `maka` 主程序：默认终端入口、`host serve`、`desktop` 启动器、`acp`、`sandbox`、`browser` 及 `application` 管理命令 |

## 更新独立部署的 Maka Server

打开桌面端的“远程访问”或 Web 控制台的“机群管理”。已加入的设备可以检查更新，只有 Admin 和 Control 用户能安装。内置 Server 随桌面端更新。旧版 Server 如果不支持远程更新接口，就无法从此面板更新。

使用可写的专用安装目录，只存放发行包文件。工作目录、`--state-dir`、TLS 密钥和证书都要放在安装目录之外。更新可能替换整个安装目录。如果里面有 Server 数据，**不要原地更新**。请先备份数据，再将数据与安装文件分开存放。

确认前，请确保能在本机或通过 SSH 登录服务器。重启会断开所有电脑和设备的连接，**失败时不会自动回滚**。面板会在重启后核对运行版本。连续两分钟未收到状态响应才会停止重连，每次收到更新进度都会重置计时。超时只表示结果尚未确认。请在本机或通过 SSH 检查 Server 进程和启动日志。若启动失败，排除故障后用原来的参数和状态目录重新启动。“重试”只查询状态，不会再次安装。

## Windows 剪贴板历史

启用快捷启动器和「剪贴板历史」后，输入 `cb` 可以搜索最近复制的文本、图片、PDF 和文件列表。选中一项即可将它复制回剪贴板。历史只保存在内存中，跳过来源应用标记为私密的内容。插件设置可调整条数或清空历史。

## 主动发现

在 Baka 顶部打开**主动发现**。留空调查方向进行广域探索，填写主题后做专题调查。新建的间隔计划默认在每轮运行结束后等待 30 分钟。编辑器也支持固定间隔、立即检查、暂停和恢复。也可以让 Baka 用脚本条件监视来源来创建事件触发计划；审批表单会显示脚本，并沿用已批准的发现工具。

选择**只读工具**或**普通会话工具**，在下方直接勾选调查可以调用的工具组。如果新调查需要安装、替换或配置插件，请单独勾选**安装与管理插件**。调查模型也可以在同一表单内更换。**查看具体工具**会列出实际清单。已批准的终端、桌面和扩展工具按已有的工作区和联网权限运行。

通过**查看调查过程**打开原调查会话。选中并引用 Baka 回复里的文字，可以把反馈关联到这轮调查。

## Cloud Session 单轮激活

[单轮激活协议](cli/activation.md) 在明确执行授权下接收一次输入，可在新 worker 中继续精确 checkpoint、发布后继存档并确认资源关闭。Unix CLI 参考实现使用独立的状态、Workspace、配置与 Repository 目录。

## 运行与定向测试

在仓库根目录执行：

```sh
just setup
just run                      # 启动终端工作台（默认连接 ~/.maka/application/host）
just build --release          # 编译 maka 与 maka-desktop-shell（macOS 同步打包 Maka.app）
target/release/maka desktop   # 打开原生桌面端窗口
```

无论 Debug 还是 Release，`maka-cli` 编译时都会自动打包并内嵌当前插件集与 NSH 工作台；NSH 源码位于 [`third-party/nsh`](../../third-party/nsh/SOURCE.md)，随 Cargo 一并编译。

常用定向测试命令：

```sh
# 工作台前端逻辑与原生绑定单测
node --test products/maka/workbench/tests/*.test.mjs
cargo nextest run -p maka-workbench

# 终端 CLI 入口参数与边界检查
cargo nextest run -p maka-cli --no-default-features --test integration -E 'test(terminal_shell::)'

# 桌面端离屏原生渲染集成测试（macOS / Windows，或直接执行 `just test-desktop`）
cargo nextest run --locked -p maka-cli --no-default-features --features desktop-tests --test native-desktop -E 'test(terminal::desktop_new_session::)'
```

## Computer Stage

会话中的实时卡片显示已授权的 Computer 目标。可将前卡拖到四角、选择后卡将其置前，或使用 Pin/Follow 固定和跟随目标。前卡呈现原先绑定的原生窗口或浏览器窗口，由 OS 处理交互；点击裸露的 Maka 内容会将 Maka 置前，小卡保留在所选角落。Hide/Show 只控制 viewer，不停止 producer。

预览保持只读、有界、临时。呈现使用独立 client mutation；UI 不转发截图坐标、不合成键盘输入，也不能自选 PID/window/tab。
