---
title: Extension Packages
description: "Let separately delivered add-ons run on top of your installed app: declare an extension API, write an extension's activate, publish, ship and update it."
order: 50
group: delivery
---

# Extension Packages

An extension package is a signed package (`.nshpkg`) that adds to your app instead of replacing it. Someone builds
it once against an API your app declares. Your app loads it beside its own code, in the same engine, and it keeps
working across your app's releases for as long as you keep that API.

Use an extension for code that ships on its own schedule: a paid tier, an optional tool set, an add-on from another
team. An [OTA package](./ota-updates.md) is the wrong tool for that. An OTA package is the whole app at one version,
so every app release would need a new add-on package. An add-on package built for an older app version would also
bring back that version's UI.

| | OTA package | Extension package |
| --- | --- | --- |
| What it holds | The whole app's TSX | One add-on module and its files |
| Built against | One app version | The app's extension API (`MAJOR.MINOR`) |
| Runs | In place of the app's code | Beside the app's code, called by the app |
| Trusted by | `updater.packages.roots` | `extensions.roots` |

## The smallest example

The host app declares its API in `nsh.json`:

```json
{
  "id": "com.example.notes",
  "extensions": {
    "api": "1.0",
    "roots": ["<contents of keys/extensions-root.pub>"]
  }
}
```

The app hands its API to the extensions when its own registries exist:

```tsx
import { Extensions } from "nsh/extensions";

const api: NotesApi = { addTool, currentNote };
const results = await Extensions.activate(api);
for (const r of results) if (!r.ok) console.warn(`${r.id}: ${r.error}`);
```

An extension is a module whose default export takes that API:

```tsx
import type { NotesApi } from "notes-api"; // types the host app publishes
import { View, Text } from "nsh";

export default function activate(notes: NotesApi) {
  notes.addTool({ id: "word-count", label: "Words", page: () => <WordCount notes={notes} /> });
}
```

Build and sign it:

```sh
nsh publish Tools.tsx --extension --host com.example.notes --api 1.0 \
  --key keys/tools.secret --cert keys/tools.cert
```

## Declare the API

`"extensions"` in the host app's `nsh.json` has three keys:

| Key | What it says |
| --- | --- |
| `api` | The API the app offers, `MAJOR.MINOR`. Add to the API with a new minor. Change or remove something with a new major. |
| `roots` | The root public keys (the contents of `nsh keygen`'s `.pub`) whose certified release keys may sign extensions. At least one. They need not be the roots of your OTA packages. |
| `source` | Optional. `"runtime"`: your code names each extension's update feed at each check, as [`packages.source`](./ota-updates.md#a-feed-chosen-at-run-time) does. It needs `updater.publicKey`. |

An extension built for API `1.2` runs in an app offering `1.2`, `1.3` or `1.9`. It does not run in an app offering
`1.1` or `2.0`. NSH checks the declared versions only. Keeping the API's shape stable is your job: an API object
that drops a function at `1.5` breaks the extensions built for `1.2`.

`nsh package` writes `"extensions"` into the app, beside `"updater"`. An app reads it from what it was built with,
never from a package.

### Publish the API's types

An extension never imports your app's JS. Your app's bundle has no stable export names, and bytecode links imports
by name when it is compiled. So your app passes its API as one object to each extension's `activate`. Publish a
TypeScript declaration of that object (an npm package or a `.d.ts` file) so extension authors can check their code
against it with `import type`. Type imports are erased at build time.

## Write an extension

An extension is a directory with its own `nsh.json` and an entry module:

```json
{
  "id": "com.example.notes.tools",
  "name": "Notes Tools",
  "version": "1.0.0",
  "build": 1,
  "entry": "Tools.tsx"
}
```

- `id` is the extension's own id. Certificates, revocations and rollback protection work by it, so a certificate
  for `com.example.notes.*` can cover your app's extensions.
- The entry's default export is `activate`. The app calls it with its API. A build without a default export fails.
  `activate` may optionally return a cleanup function (`() => void | Promise<void>`) that NSH calls before activating an
  in-place upgrade or uninstalling the extension at run time.
- `capabilities` declares what the extension uses. It must be within the app's grant, or the app refuses it.
- It may not have Rust code of its own (`"rust"`, `"root"`). It runs in the app's binary, which has only the app's
  native code.

An extension imports three kinds of module:

| Import | What happens |
| --- | --- |
| NSH's modules (`nsh`, `nsh/base`, `nsh/desktop`, ...) | They stay imports. The extension shares the app's instance, its reactive graph, contexts and components. |
| The host app's Rust modules | They stay imports too. Pass the host app's directory with `--app` so the build knows them. |
| Anything else | It is bundled into the extension. An import that resolves to nothing fails the build. |

The extension's files (images, fonts, `?url` imports) ship in its package. Their URLs start with
`asset:/ext/<id>/`, so they never clash with the app's.

An extension does not set up themes, translations or `appInfo()`. Those are the app's.

## Publish

```sh
nsh publish --extension --host com.example.notes --api 1.0 \
  --key keys/tools.secret --cert keys/tools.cert
```

| Flag | Meaning |
| --- | --- |
| `--extension` | Build an extension package instead of an app's package. |
| `--host <app id>` | The app it runs in. An app refuses another app's extension. |
| `--api <MAJOR.MINOR>` | The app API it is built for. |
| `--app <dir>` | The host app's directory. Its Rust crates' modules stay imports, and its `nsh.json` gives `--host` and `--api` when you leave them out. `nsh publish` refuses an `--api` that app does not run. |

`--id`, `--app-version`, `--build`, `--source-map`, `--strip-debug` and `--min-runtime` work as they do for an app's
package ([`nsh publish`](./cli.md#nsh-publish)); the Rust nshm the extension requires are those the host app
links (`--app`: its `nsh.lock`'s and those its crates depend on in their `Cargo.toml`) whose modules it imports
(without `--app`, none are listed, and `nsh publish` warns when the extension imports modules other than NSH's). The
release key's certificate must cover the extension's id:

```sh
nsh keygen keys/extensions-root     # the host app trusts it
nsh keygen keys/tools               # signs the extension, in CI
nsh certify --root keys/extensions-root.secret --key keys/tools.pub \
  --apps 'com.example.notes.*' -o keys/tools.cert
```

`nsh verify` shows the extension's host and API:

```text
$ nsh verify .nsh/out/com.example.notes.tools-1.nshpkg --root keys/extensions-root.pub
valid: com.example.notes.tools (an extension of com.example.notes, API 1.0) 1.0.0 (build 1), ...
```

## Ship it with the app

Put extension packages in `extensions/` beside the app's `nsh.json`. `nsh package` checks each one as the app will:
signed under `extensions.roots`, an extension of this app, built for an API it offers. Then it ships them with the
app, which installs them at its first start. An app release can carry an add-on this way, without a download.

## Update it

An extension has an update feed of its own: an `nsh update-manifest` manifest written in the extension's directory.

```sh
nsh update-manifest --package .nsh/out/com.example.notes.tools-2.nshpkg --key keys/update.secret
```

The manifest offers the package by the extension's id. To have the command check the signature too, list the host's
extension roots as `updater.packages.roots` in the extension's `nsh.json`.

In the app, [`nsh/updater`](../modules/nsh-updater.md) checks and downloads it, and `nsh/extensions` can activate it
immediately without restarting:

```tsx
import { Extensions } from "nsh/extensions";
import { checkForExtension, downloadExtension, installedExtensions } from "nsh/updater";

const available = await checkForExtension("com.example.notes.tools", { url });
if (available) {
  await downloadExtension(available);
  const result = await Extensions.install("com.example.notes.tools");
  if (!result.ok) console.warn(result.error);
}
```

`installedExtensions()` lists each installed extension with its version, build and state.

## Install, upgrade and uninstall at run time

Apps with an in-app extension catalog or on-demand add-ons can install, upgrade and remove signed `.nshpkg` extension
packages without restarting:

```tsx
import { Extensions } from "nsh/extensions";

// Install or upgrade directly from signed .nshpkg bytes (uses the api passed to Extensions.activate)
const bytes = new Uint8Array(await response.arrayBuffer());
const result = await Extensions.install(bytes);
if (!result.ok) console.warn(result.error);

// Deactivate (runs the extension's returned cleanup function) and remove from disk
await Extensions.uninstall("com.example.notes.tools");
```

To download and verify an update without activating it until the next launch, use `downloadExtension()` from
[`nsh/updater`](../modules/nsh-updater.md). Every runtime install enforces the same cryptographic and policy checks as
launch before touching disk or the VM: trusted `extensions.roots`, revocation lists, rollback floor, host id, API
version, host profile (`minRuntime` and required nshm), and capability ceiling. An extension whose `activate(api)`
returns a cleanup function detaches cleanly on upgrade and uninstall; if activation throws, the trial rolls back and
any previously running build stays active without affecting the app. Uninstalling removes the extension's files while
keeping its rollback floor in the trust store.

## Trial and rollback

Each extension has its own trial, as an OTA package does. An extension whose `activate` throws fails its trial,
and so does one that stops the app with an error in its own module. A failed extension goes back to the version it
ran before. Its failure never fails the app's own trial. `Extensions.list()` reports each one's state: `running`,
`trial`, `incompatible` or `failed`.

## Develop an extension

Run the host app with the extension on top:

```sh
nsh run ../notes --extension .
```

`nsh run` builds the extension with the app and serves both. A change to the app's code updates it in place. A
change to the extension reloads the app, because a module cannot be unloaded and its `activate` has already run.
A host that asks before it applies a new build, such as the Windows host, waits for you to accept the reload.
The app must declare `"extensions"` in its `nsh.json`. `--extension` may be given more than once.

## Limits

- An extension is as trusted as your app's code. It runs in the same VM, with the same access. For code you must
  isolate from the app, embed a mini app ([Embedding](./embedding.md)) instead.
- QuickJS retains evaluated ES module records in memory until the app restarts. Return a cleanup function from
  `activate(api)` so runtime upgrades and `Extensions.uninstall()` cleanly release UI registrations, timers and
  listeners.
- An extension shares the app's storage. Prefix its keys with its id.
