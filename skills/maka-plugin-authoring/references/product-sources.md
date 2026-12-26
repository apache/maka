# Product Source Examples

This skill bundles a small, curated set of TypeScript files from the same build as its SDK. Read `references/source-index.md` for exact resource paths and byte sizes, then load only the files you need. In a checkout, open the repo paths directly.

| What you want to see | Source file |
| --- | --- |
| Minimal package declaration helpers (`native`, `one`, `required`, `empty`) | `plugins/shared/package.ts` |
| JS Host exporting `toolProvider` + custom contract + Stage/Command/ToolRenderer UI | `plugins/application/stage-browser/package.ts`, `plugins/application/stage-browser/contract.ts` |
| Native Host + multi-tab Stage (`schemes`, `extensions`) + View + ToolRenderer UI | `plugins/application/notes/package.ts` |
| Native Host declaring required and optional service imports | `plugins/application/gateway/package.ts` |
| Full product deployment wiring, instance bindings, and external endpoint grants | `products/maka/bundle/src/composition.ts` |
| Standalone starter Host and UI modules | `assets/starter/host.mjs`, `assets/starter/ui.tsx` |
| Standalone replaceable composer view | `assets/composer-ui/README.md`, `assets/composer-ui/index.tsx` |

When reading through Maka's `Skill` tool, prepend `references/source/` to checkout paths (for example, `references/source/plugins/application/stage-browser/package.ts`). Relative imports into `packages/plugin-sdk/src/` correspond to `references/sdk/`.

These files are reference examples, not a standalone build tree — use `assets/starter/` or `assets/composer-ui/` for copy-and-build templates. Always inspect the running Host's actual deployment before editing it, because installed deployments may differ from the default product composition.
