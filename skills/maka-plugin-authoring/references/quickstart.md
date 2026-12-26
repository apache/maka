# Quickstart

## Minimal Plugin Structure

A standalone Maka plugin is a directory containing `maka.extension.json` plus the built Host and/or UI module files it declares:

```text
my-plugin/
  maka.extension.json
  host.mjs          # optional: JavaScript Host entry
  ui.js             # optional: compiled from ui.tsx via `maka application build-ui`
```

A single package can provide a Host entry, a UI entry, both, or a composition template. Pure UI plugins do not need a dummy Host service.

### Minimal `maka.extension.json`

```json
{
  "schemaVersion": 1,
  "id": "example.plugin",
  "version": "0.1.0",
  "displayName": "Counter & Echo",
  "description": "Minimal Host query service plus NSH Stage and command.",
  "icon": "sparkles",
  "application": {
    "host": {
      "implementation": {
        "kind": "javascript",
        "module": "host.mjs",
        "realm": "dedicated"
      },
      "configuration": {
        "type": "object",
        "properties": {},
        "required": [],
        "additionalProperties": false
      },
      "imports": {},
      "exports": {
        "Echo": {
          "availability": "required",
          "contract": {
            "name": "example.Echo",
            "version": 1,
            "transport": "remote",
            "interface": {
              "kind": "service",
              "methods": {
                "echo": {
                  "mode": "query",
                  "input": { "type": "string" },
                  "output": { "type": "string" },
                  "resources": {}
                }
              }
            }
          }
        }
      }
    },
    "ui": {
      "module": "ui.js",
      "configuration": {
        "type": "object",
        "properties": {},
        "required": [],
        "additionalProperties": false
      },
      "imports": {},
      "contributions": {
        "root": { "kind": "root" },
        "counter": {
          "kind": "stage",
          "title": { "fallback": "Counter" },
          "singleton": true,
          "launchpad": true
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

Optional top-level manifest fields also include `localizations` (per-locale `displayName`/`description`), `skills` (array of directories containing `SKILL.md`), and `roomSpaces` (collaborative NSH or WebView Room Spaces). Packages with multiple Host entries can declare `application.hosts.<name>` and select each entry in a composition with `usePackage: { hostEntry: "<name>" }`.

### Minimal `host.mjs`

Matches `assets/starter/host.mjs`:

```js
const contract = {
  name: 'example.Echo',
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      echo: {
        mode: 'query',
        input: { type: 'string' },
        output: { type: 'string' },
        resources: {},
      },
    },
  },
};

export function activate() {
  return { Echo: { contract, service: ['echo'] } };
}

export const echo = {
  echo(input) {
    return input;
  },
};
```

### Minimal `ui.tsx`

Matches `assets/starter/ui.tsx`:

```tsx
import { signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import type { UiContext } from '@maka-agent/plugin-sdk';

export function activate(context: UiContext) {
  const restored = context.restored;
  if (restored !== null && typeof restored !== 'number') {
    throw Error('Invalid counter state');
  }
  const count = signal(restored ?? 0);

  function Counter() {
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
      root: { kind: 'root', render: Counter },
      counter: { kind: 'stage', render: Counter },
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

## Option 1: Generate with the Standalone Starter

Copy `create.mjs`, `host.mjs`, and `ui.tsx` from `assets/starter/` into a folder and run:

```sh
# UI starter (Counter with root, stage, and command contributions)
node create.mjs --output ./my-ui-plugin --target ui --maka /path/to/maka

# Host starter (Echo query service)
node create.mjs --output ./my-host-plugin --target host --maka /path/to/maka
```

The `--output` directory must not exist yet. For `--target ui`, the helper runs:

```sh
maka application build-ui --entry ui.tsx --output DIRECTORY
```

That command outputs a self-contained JS module, staged assets, and `manifest.json`. When building manually, copy `manifest.module` to the path declared in `application.ui.module` and copy each entry in `manifest.assets` (`asset.file` -> `asset.path` relative to the directory containing `application.ui.module`, e.g. `ui/<asset.path>` when `module` is `"ui/index.js"`) before running `maka application inspect-package`.

The starter also writes a sample `composition.json` outside the package directory and validates it with `maka application check`.

- Keep `composition.json` **outside** the package directory so the package digest cannot refer to itself.
- Use `composition.json` for isolated testing — do not overwrite an existing live deployment's instances with the starter's single-node graph.
- When updating an installed plugin in a live deployment, preserve each instance's UUID (`key`) so persisted state stays attached.

## Option 2: Build a Plugin Inside the Maka Repository

First-party plugins live under `plugins/<family>/<plugin>/package.ts`. Build and inspect a leaf plugin from the repo root:

```sh
node scripts/plugins/build.mjs --plugin plugins/workspace/workspace-web --output ./maka-web-bundle
maka application inspect-package --package ./maka-web-bundle/packages/workspace-web
```

`build.mjs` replaces its `--output` directory. To include a new first-party plugin in the default product bundle, register it in `products/maka/bundle/package-inputs.json` and wire its instances in `products/maka/bundle/src/composition.ts`.

## Option 3: Replace the Built-In Composer View

Copy the full `assets/composer-ui/` directory and build it with Node.js 24+ and a Maka binary:

```sh
node build.mjs --output ./my-composer --maka /path/to/maka
```

Install the built package into your running Maka deployment, insert an enabled `usePackage: "ui"` instance, and point the conversation UI instance's `composer` config target at `{ "path": ["<instance-alias>"], "id": "composer" }`. The workbench root and resident session controller stay in place. See [Manage a live deployment](runtime-ui.md).
