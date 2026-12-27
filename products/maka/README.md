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

# Maka Product

[简体中文](README.zh-CN.md)

`products/maka/` wires [platform](../../platform/README.md) runtimes and [plugins](../../plugins/README.md) into the shipped `maka` CLI, ACP server, and terminal/desktop workbench executables.

| Directory | Crate / Package | Role |
| --- | --- | --- |
| [`bundle/`](bundle/README.md) | `@maka-agent/product` | Selects built-in plugin packages and authors the default Host + UI composition |
| [`native/`](native/src/lib.rs) | `maka-product-native` | Registers compiled Rust `HostService` factories available to deployments |
| [`client/`](client/src/lib.rs) | `maka-app-client` | Typed Rust client helpers over public Host services |
| [`workbench/`](workbench/package.ts) | `maka-workbench` | Shared TSX/NSH UI package (`app/App.tsx`) and native NSH host bindings (`src/bindings.rs`) |
| [`terminal-shell/`](terminal-shell/src/lib.rs) | `maka-terminal-shell` | Runs the NSH workbench inside the terminal (Unicode cell grid or terminal graphics) |
| [`desktop-shell/`](desktop-shell/src/main.rs) | `maka-desktop-shell` | Runs the same NSH workbench in a native OS window (AppKit on macOS, Direct2D on Windows, GTK on Linux) |
| [`acp/`](acp/src/lib.rs) | `maka-acp` | Exposes Maka sessions to external editors and clients over the Agent Client Protocol |
| [`cli/`](cli/src/main.rs) | `maka-cli` | Builds the `maka` binary: terminal entry, Host daemon (`host serve`), `desktop` launcher, `acp`, `sandbox`, `browser`, and `application` commands |

## Updating a standalone Maka Server

Open **Remote Access** in Desktop or **Fleet** in the Web console. Enrolled devices can check for updates. Only Admin and Control users can install them. A built-in Server updates with Desktop. Older Servers without the remote update endpoint cannot be updated from this panel.

Use a dedicated, writable installation directory containing only the release files. Keep the working directory, `--state-dir`, TLS keys and certificates outside it. Updates may replace the entire installation directory. If it contains Server data, **do not run an in-place update**. Back up the data and separate it from the installation first.

Before confirming, make sure you have local or SSH access. Restarting disconnects all computers and devices. **There is no automatic rollback.** The panel verifies the running version after restart. It stops retrying after two minutes without a status response; successful progress reports reset this timer. A timeout means the outcome is unknown. Check the Server process and startup logs locally or over SSH. If it failed to start, correct the startup error and restart it with the original arguments and state directory. **Retry** checks status without installing again.

## Windows clipboard history

With Clipboard History and the quick launcher enabled, type `cb` to search recent text, images, PDFs and file lists. Select a result to copy it again. History stays in memory and skips items marked private by their source. Use the tool settings to change the entry limit or clear the list.

## Proactive discovery

Open **Proactive discovery** in the Baka header. Leave the direction blank for broad exploration, or enter a topic for focused checks. New interval plans wait 30 minutes after each run finishes. The editor also offers a fixed interval, manual checks, and pause or resume controls. Ask the Baka to watch a source with a script condition to create an event-triggered plan; its approval form shows the script and uses the same approved discovery tools.

Choose **Read-only tools** or **Standard Session tools**, then select the tool groups shown below the preset. To let a new investigation install, replace or configure plugins, select **Install and manage plugins** separately. You can change the investigation model in the same form. **Show selected tools** lists their exact names. The terminal, desktop and extension tools you approve operate under the existing workspace and network permissions.

Use **View investigation** to open the original worker conversation. Select and quote text from a Baka reply to attach feedback to its investigation.

## Cloud Session activation

The [one-shot activation protocol](cli/activation.md) admits an explicit input under an execution grant, continues an exact checkpoint in a fresh worker, publishes its successor and confirms cleanup. The Unix CLI reference adapter uses independent state, Workspace, configuration and repository roots.

## Running and testing

From the repository root:

```sh
just setup
just run                      # Launch terminal workbench (~/.maka/application/host)
just build --release          # Build maka + maka-desktop-shell (stages Maka.app on macOS)
target/release/maka desktop   # Open native desktop window
```

Both debug and release `maka-cli` builds compile and embed the current plugin bundle and NSH workbench automatically. Vendored NSH crates live in [`third-party/nsh`](../../third-party/nsh/SOURCE.md) and build inline with Cargo.

Targeted verification commands:

```sh
# Workbench UI and Rust binding tests
node --test products/maka/workbench/tests/*.test.mjs
cargo nextest run -p maka-workbench

# Terminal CLI entrypoint checks
cargo nextest run -p maka-cli --no-default-features --test integration -E 'test(terminal_shell::)'

# Offscreen native desktop integration tests (macOS / Windows, or `just test-desktop`)
cargo nextest run --locked -p maka-cli --no-default-features --features desktop-tests --test native-desktop -E 'test(terminal::desktop_new_session::)'
```

## Computer Stage

The conversation shows live cards for the admitted Computer targets. Drag the front card to a corner, select a rear card to promote it, or Pin/Follow the target. The front card presents the original bound native window or browser window for OS interaction. Clicking exposed Maka content brings Maka forward while the card stays in its corner. Hide/Show controls the viewer without stopping the producer.

Preview remains read-only, bounded and temporary. Presentation is a separate client mutation; the UI does not forward screenshot coordinates, synthesize keyboard input or choose a PID/window/tab.
