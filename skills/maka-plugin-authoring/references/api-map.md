# API Map

In the bundled skill, `references/sdk/` contains the exact `@maka-agent/plugin-sdk` TypeScript sources from this build (zero dangling relative imports). In a repository checkout, read `packages/plugin-sdk/src/`.

| Need | SDK file |
| --- | --- |
| `RequestContext`, `HostService`, `HostFetchResponse`, WebSocket/process types, and root exports | `index.ts` |
| `UiContext`, `UiActivation`, `UiRuntime`, `UiToolkit` (`theme`/`icon`/`toast`), `UiDesktop`, and view/command/settings/tool props | `workbench.ts` |
| `StageViewProps`, `StageHandle`, `StageRoute`, `StageOpenOptions`, `StageTabMeta`, `StageActiveContext`, `StageSearchItem` | `stage.ts` |
| Workbench conversation, settings, and composer `UiViewContract` definitions | `workbench-views.ts` |
| Composer session, draft, attachment, and send presentation contract (`maka.composer`) | `composer-view.ts` |
| Workspace preview input contract, resource actions, and view handle | `workspace-view.ts` |
| Package, deployment, composition, UI contribution, management, and wire types | `generated/runtime.ts` |
| Typed `ServiceMethods` map for generated Host service contracts | `generated/methods.ts` |
| Public service contracts (one file per contract in bundled resources) | `contracts.ts`, `contracts/<name>.ts` |
| `pickContract` helper for declaring narrowed subsets of a service contract | `contract-subset.ts` |
| Decisions API import definitions and `probeDecisionModel` helper | `decisions.ts` |
| Native Host configuration JSON schemas | `configurations.ts` |
| Native Host implementation definitions (`nativeImplementations`) | `native.ts` |
| Locale negotiation, plural rules, and `DisplayText` / `createI18n` helpers | `i18n.ts` |
| Collaborative Room Space host/client types, actions, projections, and `createSpaceClient` | `space.ts` |
| WebView Room Space bridge protocol (`maka-space://`, chunked assets, host/guest envelopes) | `space-webview-bridge.ts` |
| Room Space real-time media and audio/video track helpers (`rtc`) | `rtc.ts` |
| WebGPU / NSH scene, buffer, texture, pipeline, and camera types | `gpu.ts` |

## Regenerating SDK Schemas

Rust declarations are the single source of truth for package, deployment, and management wire types:

- Run `maka application schema` to emit the executable's live schema catalog.
- In a checkout, run `npm --workspace @maka-agent/plugin-sdk run schema:generate` to regenerate `generated/` and `contracts.ts` through `tools/schema`, and `npm --workspace @maka-agent/plugin-sdk run schema:check` to detect drift.
- The NSH component API (`nsh`, `nsh/base`) is provided by the NSH runtime independently of Host service contracts.

In bundled resources, `contracts.ts` is split into `references/sdk/contracts/<name>.ts` so each contract fits within the skill resource page budget while keeping checkout `contracts.ts` as the source of truth.
