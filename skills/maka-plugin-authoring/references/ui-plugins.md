# UI Plugins (Shared NSH Client VM)

Both the terminal and desktop shells mount the root UI selected by the connected deployment. Maka's default workbench (`maka.workbench`) is an ordinary UI package selected the same way as any custom application.

Installed UI modules run as trusted code inside the shared NSH client VM alongside `nsh`, `nsh/base`, and client capabilities. Import bindings route business calls cleanly; they are not a separate UI sandbox.

## Declaring a UI Entry

Declare `application.ui` in `maka.extension.json`:

```json
{
  "application": {
    "ui": {
      "module": "ui.js",
      "configuration": {
        "type": "object",
        "properties": {},
        "required": [],
        "additionalProperties": false
      },
      "imports": {},
      "desktopCapabilities": [],
      "contributions": {
        "counter": {
          "kind": "stage",
          "title": { "fallback": "Counter" },
          "icon": "sparkles",
          "shortcut": "shift+mod+k",
          "order": 20,
          "singleton": true,
          "launchpad": true,
          "schemes": ["counter"],
          "extensions": [".cnt"]
        },
        "openCounter": {
          "kind": "command",
          "title": { "fallback": "Open counter" }
        }
      }
    }
  }
}
```

## Contribution Kinds

The UI module exports synchronous `activate(context: UiContext): UiActivation`. Every key in `exports` must match a declared contribution ID and `kind`.

| Kind | Declaration fields | Implementation & props |
| --- | --- | --- |
| `stage` | `title`, optional `icon`, `shortcut`, `order`, `singleton`, `launchpad`, `schemes`, `extensions` | `{ kind: 'stage', render(props: StageViewProps), search?(query, ctx) }` |
| `view` | `contract` (shared string ID) | `{ kind: 'view', contract, render(props: UiEmbeddedViewProps<Input>) }` |
| `command` | `title`, optional `description`, `shortcut`, `order`, `trigger`, `takesArgument`, `hint` | `{ kind: 'command', enabled?(ctx), run(ctx: UiCommandContext) }` |
| `settings` | `title`, optional `section: 'channels'` | `{ kind: 'settings', search?(), render(props: UiViewProps) }` |
| `tool_renderer` | `presentation` (e.g. `maka.notes.Notes@1/read`), optional `title`, `icon` | `{ kind: 'tool_renderer', render(props: UiToolProps) }` |
| `root` | none | `{ kind: 'root', render(props: UiRootProps) }` |

See `references/sdk/stage.ts` and `references/sdk/workbench.ts` for full TypeScript definitions.

## Stages: `StageViewProps` and `StageHandle`

Stages are workbench tabs (opened from Launchpad, commands, `schemes` URIs, or claimed workspace file `extensions`). A Stage's `render(props)` receives `StageViewProps`:

- `context`, `runtime`, `sessionId`, `tabKey`
- Reactive getters: `workspaceDirectory()`, `workspaceAvailable?()`, `params()`, `active()`, `docked()`, `fullscreen()`
- `stage: StageHandle`:
  - `setTabMeta({ title, workspaceFile?, icon?, dirty?, badge? })`
  - `open(target: StageRoute | string)` and `openRawFile?(fileTarget)`
  - `close()`
  - `prompt({ text?, quotes?, files?, mode: 'insert' | 'send' })` to insert into or send from the active chat composer
  - `openOverlay(render: (close) => Element)`
  - `publishActiveContext(ctx: StageActiveContext | null)` so the Agent knows what is open in the active tab without dumping full content

Opening and handling stages:

- From inside the same UI instance: `context.openStage('counter', { tabKey?, params?, sessionId? })`
- Across instances: `context.runtime.openStage({ path: ['my-ui'], id: 'counter' }, options)`
- By URI scheme: `context.runtime.openStageUri('note://...', sessionId)`
- Custom root apps register how stages open with `const dispose = runtime.handleStages((contribution, options) => { ... })` and render them via `runtime.renderStage(contribution, stageProps)`.

## Minimal Stage & Command Example

```tsx
import { effect, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import type { StageViewProps, UiContext } from '@maka-agent/plugin-sdk';

export function activate(context: UiContext) {
  const restored = context.restored;
  if (restored !== null && typeof restored !== 'number') {
    throw Error('Invalid counter state');
  }
  const count = signal(restored ?? 0);

  function CounterStage(props: StageViewProps) {
    effect(() => {
      props.stage.setTabMeta({ title: `Count: ${count()}` });
    });
    return (
      <View style={{ padding: 16, gap: 12 }}>
        <Text>Count {count()}</Text>
        <Button onPress={() => count.set(count() + 1)}>
          <Text>Increment</Text>
        </Button>
      </View>
    );
  }

  return {
    exports: {
      counter: { kind: 'stage', render: CounterStage },
      openCounter: {
        kind: 'command',
        run() {
          context.openStage('counter');
        },
      },
    },
    async prepareReload() {
      return count();
    },
  };
}
```

## Embedded Views (`kind: "view"`)

Share a typed contract ID between consumer and provider using `defineUiViewContract`:

```ts
import { defineUiViewContract } from '@maka-agent/plugin-sdk';

export interface CounterViewInput {
  value(): number;
  increment(): void;
}

export const counterView = defineUiViewContract<CounterViewInput>('example.counter');
```

The provider declares `{ "kind": "view", "contract": "example.counter" }` and renders from `props.input`. The consumer renders it via `runtime.renderView(target, counterView, input, { loading? })`, where `target` is a configured `{ path, id }` `UiTarget`. Keep controllers and reload state in the owning instance's `UiActivation`; embedded views receive presentation inputs and actions from their consumer.

## Selecting a Custom Application Root

A deployment chooses its single root entrypoint in its `ui` field:

```json
{
  "ui": { "path": ["example"], "id": "root" }
}
```

The default product selects `{ "path": ["workbench-ui"], "id": "root" }` (`maka.workbench`). Changing `ui` replaces the entire application with your root — Maka does not silently fall back if a custom root fails to activate. Only change `ui` when you intend to replace the whole shell.

## `UiContext`: Theme, Desktop Capabilities, Services, and Assets

`UiContext` gives every UI instance:

- **Theme, icons, and toasts (`context.ui`)**: When running inside the workbench, `context.ui` provides `theme` (`isDark()`, reactive semantic `colors`, `radius(n)`, `lineWidth()`), `icon(name, props?)`, and `toast({ tone?, title?, message, durationMs? })`.
- **Desktop capabilities (`context.desktop`)**: On desktop hosts, `context.desktop` exposes optional `statusItems` (menu-bar items), `systemMetrics`, `leases`, and `keyMapping`. Privileged cross-app features require declaring `application.ui.desktopCapabilities` (`"menuBarItems"` and/or `"keyMapping"`) in `maka.extension.json` and acquiring a lease via `context.desktop.leases.request(...)`.
- **Assets & localization**: `context.asset(path)` resolves files relative to `application.ui.module` (with `module: "ui/index.js"`, `asset("logo.png")` reads `ui/logo.png`). Use `UiText` (`{ fallback, translations }`) for manifest labels and `context.locale()` for rendered copy.
- **Calling Host services**: Declare required or optional service contracts in `application.ui.imports` and bind them on the UI instance in the deployment (every import maps to an array of targets, even for `cardinality: { kind: "one" }`):

```ts
const echo = context.services.echo[0];
const message = await echo.query('echo', 'Hello');
```

Each `UiService` supports `query`, `subscribe`, `mutation`, and `beginMutation`. `context.application` exposes the `UiHost` client scoped to this instance's bindings, and `context.host` provides the full trusted client.

## Mutation Recovery, Lifecycle, and Cleanup

- `mutation(...)` returns `{ operationId, reply }`; use `beginMutation(...)` when you need progress events or cancellation, consuming `next()` until `null` and handling `{ kind: 'progress', value }`, `{ kind: 'not_dispatched' }`, and `{ kind: 'finished', reply, cleanupError }` (inspect `cleanupError` independently of `reply`).
- After a disconnect, inspect `context.operations.pending()` and call `context.operations.recover(id)` instead of re-sending the mutation. `abandon(id)` only fences an attempt that never prepared — it never undoes a confirmed effect. See [State, authority & settlement](state-and-authority.md).
- Register subscriptions and timers with `nsh.cleanup`.
- The client loads the root immediately and lazily activates other UI instances when their contributions are used. Updating a non-root instance's package, config, or bindings performs an **in-place hot swap** (calling `prepareReload()` only on the affected instance and passing its JSON back via `context.restored`, without resetting the whole VM). A **full shared-VM reload** runs when the selected `root` changes or retired modules reach the VM reload threshold, calling `prepareReload()` on every active instance. Unrelated deployment revisions keep existing activations alive.
- Keep I/O asynchronous; never reread or reparse full conversation history during render.
