---
name: maka-plugin-authoring
description: Create, extend or debug Maka plugins, including Host services, complete NSH applications, UI contributions, and deployment bindings.
license: Apache-2.0
---

# Maka Plugin Authoring

## Core Concepts

Four terms govern everything in Maka's plugin system:

- **Package**: An immutable directory or `.maka-plugin` archive containing `maka.extension.json` plus its code and assets, pinned by `{ id, revision }` (a SHA-256 content digest).
- **Deployment**: The Host's active composition graph — a versioned set of named instances, their service bindings, and the root `ui` selector.
- **Instance**: A single named node in a deployment with a stable UUID (`key`). That UUID owns persisted state and configuration across package upgrades — always preserve it when updating an existing plugin.
- **Entry**: One runnable unit declared inside a package: `application.host` (or named `application.hosts.<name>` entries), `application.ui`, or `application.composition`, alongside top-level `skills` and `roomSpaces`.

Authorization follows one rule: **within the same deployment, service-to-service calls are authorized by committed composition `bindings`; external Client and Peer entrypoints are authorized by each endpoint's `grant` (`{ methods, recovery }`).**

## Where to Start

| What you want to build | Plugin shape | Read next |
| --- | --- | --- |
| Add tools the Agent can call | JS Host exporting `sdk.contracts.toolProvider` (`maka.agent.ToolProvider@1`) | [Quickstart](references/quickstart.md), [Host services & Agent tools](references/tools-and-input.md) |
| Add a Stage tab, command, settings page, or tool renderer | UI plugin (`application.ui.contributions`) | [Quickstart](references/quickstart.md), [UI plugins](references/ui-plugins.md) |
| Replace an embedded workbench view (e.g., composer) | UI plugin exporting `kind: "view"` for a shared `UiViewContract` | [UI plugins](references/ui-plugins.md), `assets/composer-ui/README.md` |
| Replace the entire terminal/desktop UI | UI plugin exporting `kind: "root"` + deployment `ui` selector | [UI plugins](references/ui-plugins.md), [Manage a live deployment](references/runtime-ui.md) |
| Add desktop menu-bar items or global key remapping | UI plugin declaring `application.ui.desktopCapabilities` + `context.desktop` | [UI plugins](references/ui-plugins.md), `references/sdk/workbench.ts` |
| Bundle Agent skills or multiplayer Room Spaces | Top-level `skills` directories or `roomSpaces` in `maka.extension.json` | [Quickstart](references/quickstart.md), [API map](references/api-map.md) |
| Build a compiled Rust Host service or NSH element | Rust crate registering `NativeDefinition` via `NativeRegistry` | [Native Rust](references/native-rust.md) |
| Install, enable, configure, or hot-swap in a running Maka | Connected Host `Plugin*` management tools | [Manage a live deployment](references/runtime-ui.md), [Testing & shipping](references/testing-and-shipping.md) |

## First-Class Capabilities

- **Manifest (`maka.extension.json`, `schemaVersion: 1`)**: Supports `id`, optional `version`, `displayName`, `description`, `icon`, `localizations`, `skills` (paths containing `SKILL.md`), `roomSpaces` (NSH or WebView collaborative spaces), and `application` (`host`, multi-entry `hosts`, `ui`, `composition`).
- **JavaScript Host entries**: Run in a `shared` or `dedicated` JS realm with `activate(configuration, host)` and optional `close()`. Use `host.invoke` / `context.invoke` for Host-managed state (`stateRead`/`stateScan`/`stateWrite`/`completeState`), HTTP `fetch`, WebSockets, subprocesses, and bound service calls. Multi-host packages select an entry with `usePackage: { hostEntry: "<name>" }`.
- **UI plugins (shared NSH client VM)**: Contribute `stage`, `view`, `command`, `settings`, `tool_renderer`, or `root`. `UiContext` provides bound `application` and `services`, operation recovery (`operations`), workbench `ui` helpers (`theme`, `icon`, `toast`), optional `desktop` capabilities (`statusItems`, `systemMetrics`, `leases`, `keyMapping`), `asset(path)`, `locale()`, `openStage(id, options?)`, and `restored` reload state.
- **Native Rust plugins**: Compiled into the Host executable via `NativeDefinition` and `provide(&mut NativeRegistry)`, selected in `products/maka/native`. In a checkout, plugins live under `plugins/<family>/<plugin>/package.ts` and default product wiring lives in `products/maka/bundle`.

## Reference Guides

- [Quickstart](references/quickstart.md): minimal complete plugin layout, starter CLI, and composer example.
- [UI plugins](references/ui-plugins.md): Stage tabs, embedded views, commands, settings, tool renderers, roots, `context.ui`, and `desktopCapabilities`.
- [Host services & Agent tools](references/tools-and-input.md): JS Host lifecycle, `host` vs `context`, `ToolProvider`, static `agent.tools`, and skills.
- [Manage a live deployment](references/runtime-ui.md): installing, enabling, configuring, and replacing plugins with the 14 `Plugin*` tools.
- [State, authority & settlement](references/state-and-authority.md): `stateWrite` vs atomic `completeState`, `OperationReply`, receipts, and recovery.
- [Native Rust](references/native-rust.md): `NativeDefinition`, `NativeRegistry`, transactional `DataWriter`, `ProviderJournal`, and NSH elements.
- [Models & Agent execution](references/models-and-execution.md): Agent/Settings ownership and native provider integration boundaries.
- [Testing & shipping](references/testing-and-shipping.md): local package checks, `verify-host.py`, isolated Roots, and live hot-install verification.
- [Product source examples](references/product-sources.md): curated in-tree `package.ts` and `composition.ts` references bundled with this build.
- [API map](references/api-map.md): complete index of `@maka-agent/plugin-sdk` source files for this build.

## Reading Bundled Resources

When loaded through Maka's `Skill` tool, pass the skill reference and catalog revision returned by discovery, read files with `resource: { path: "references/quickstart.md" }`, and pass any returned `next` cursor back unchanged. Packaged SDK sources live under `references/sdk/` (in a checkout: `packages/plugin-sdk/src/`), and curated product examples live under `references/source/` (see `references/source-index.md`).

Never hand-edit generated SDK files (`generated/runtime.ts`, `generated/methods.ts`, `contracts.ts`). Always verify changed behavior in its actual runtime — a package check validates schemas and bindings, not handler or UI behavior.
