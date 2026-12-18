# API sources

In the bundled skill, `references/sdk/` contains the SDK sources from the same build. In a checkout, read `packages/plugin-sdk/src/`.

| Need | File within the SDK |
| --- | --- |
| `HostService`, `RequestContext` and public exports | `index.ts` |
| `UiContext`, `UiActivation`, contribution props and typed view resolution | `workbench.ts` |
| Workbench conversation, settings and composer view contracts | `workbench-views.ts` |
| Composer session, draft, send and attachment presentation inputs | `composer-view.ts` |
| Workspace preview input contract, resource actions and view handle | `workspace-view.ts` |
| Package, composition, catalog and wire types | `generated/runtime.ts` |
| Public service contracts | `contracts.ts`, or `contracts/<name>.ts` in bundled resources |
| Native configuration schemas | `configurations.ts` |
| Native Host implementation definitions | `native.ts` |

`maka application schema` emits the executable's catalog. In a checkout, `npm --workspace @maka-agent/plugin-sdk run schema:generate` regenerates the SDK through `tools/schema`; `schema:check` checks for drift. Rust declarations are the source of package and management wire types. The NSH component API is supplied by NSH, independently of those Host service contracts.

The bundled contract map is split into one resource per contract. Its values come from the generated SDK; checkout `contracts.ts` remains the source of truth.
