# Extension packages

An extension package carries part of an app's code: an add-on built once
against the API its host app declares, which runs on top of the installed app in the app's own engine, for as long as
the host keeps that API. It is the counterpart of an OTA package (`docs/dev/updater.md`), which replaces the whole
app's code.

## Why

An app with a separately delivered add-on (a paid tier, an optional tool set) can ship it today only as an OTA package:
the add-on's sources laid over the app's, built and signed as the whole app, its build just above the app's. That
package *is* the app at one version. So every app release needs a new add-on package even when the add-on did not
change, and an add-on package of an older app version cannot run on a newer app: the build check refuses it, and if
it ran, it would bring back the older app's whole UI. An add-on built against a stable API of its host, loaded beside
the host's own code, removes both problems.

## What exists to build on

- **Signed packages** (`docs/dev/signed-packages.md`, `nsh-package`): the `.nshpkg` format with a JSON header
  (`critical` names fields an older runtime must refuse), certificates scoped to app id patterns, revocation lists,
  the trust store with a rollback floor per id, `VerifiedPackage` as the only way to bytecode from a file.
- **OTA launch** (`nsh_engine::updates`): `next` / `trying` / `current` files, the trial (`Trial`, `TRIAL_PERIOD`),
  `as_shipped` capping a package's capabilities at the shipped app's.
- **Chunks** (`nsh-js/src/chunks.rs`): several ES modules in one VM, imported through QuickJS's own module loader,
  sharing module instances; `Host::add_chunk_bytecode` puts verified code in the table.
- **Native modules** (`ModuleTable`): `nsh`, `nsh/base`, `nsh/desktop`, the app's Rust modules are one instance per VM,
  so code from another bundle that imports them shares the app's reactive graph, contexts and components.

What is missing: a package kind that is not the app, a way for such code to reach the app's own JS without linking
against the app's bundle (whose export names are the bundler's), per-extension trial and rollback, and a
compatibility check against the host rather than the runtime alone.

## Design

### The host declares an API

`nsh.json`:

```json
"extensions": {
  "api": "1.4",
  "roots": ["<contents of keys/extensions-root.pub>"]
}
```

- `api`: the extension API the app offers, `MAJOR.MINOR`. A minor adds to the API; a major changes or removes. An app
  release that keeps the API keeps every extension built for it running.
- `roots`: the root keys trusted for extensions (base64, as `updater.packages.roots`), so an app can trust its
  add-ons' signer without trusting it for OTA packages of the app itself.
- `source`: `"runtime"` lets the app's code name each extension's feed at each check, as `packages.source` does.

`nsh package` writes it into `nsh-updater.json` (`nsh_updater::Config::extensions`, `Extensions`), read by the
launcher, never from a package; an app with `"extensions"` and no `"updater"` gets the file all the same
(`updater.rs`, `runtime_config`). The CLI reads the key leniently, as the rest of `nsh.json`: an unknown key inside it
is warned of and ignored.

### The extension package

A `.nshpkg` whose header has a new critical field:

```json
"extension": { "host": "com.example.app", "api": "1.2" }
```

- `app.id` is the extension's own id (one path segment, as `check_app_id` wants), so certificates, revocations and the
  rollback floor work unchanged by id; a certificate for `com.example.app.*` can cover an app's extensions.
- `host`: the app id it runs in; a launcher refuses an extension of another host.
- `api`: the host API it was built for: it loads when the host's major is the same and its minor at least this.
- `capabilities`: what it uses, at most the host's grant (below).
- `min_runtime`, `bytecode_version`: as packages.

An older runtime refuses it (the critical field), so an extension never runs as an app.

### Linking: `activate(host)`, not imports of the app

The extension's entry exports one function:

```tsx
import { signal } from "nsh";
import type { HostApi } from "example-app-api"; // types the app publishes for its API, erased at build

export default function activate(host: HostApi) {
  host.registerTool({ id: "report", label: "Report", page: () => <Report /> });
}
```

- It imports NSH's modules (and the app's Rust modules) by name, as any app code does: they are native modules, one
  instance per VM.
- It never imports the app's JS: the app hands its API to `activate` at run time. The app's bundle keeps no stable
  export names, and bytecode links imports by name at compile time, so a static import of the app would tie the
  extension to one build of it. An API object is plain JS, versioned by `extensions.api`, and type-checked against the
  `.d.ts` the app publishes for it.
- The bundler builds an extension (`BundleOptions::extension`, the extension's id) as one module with NSH's and the
  app's native modules external, bundling every other import and refusing one that resolves to nothing with a
  message that says what an extension may import. The entry must have a default export (rolldown's entry chunk
  `exports`). It sets up nothing of the app: no `virtual:nsh-app` (`setup`, `target`, `appInfo()`) or translations
  module, which are the host's. The `asset:/` URLs of its files are `asset:/ext/<id>/<path>`
  (`NshPlugin::asset_prefix`).
- The CLI compiles the module to bytecode under its module name, `ext/<id>.js` (`nsh_js::compile_chunk_bytecode`),
  as chunks are, so the name the engine adds it under is the one its stack frames carry.
- The app's native modules: the CLI cannot link an app's Rust UI sets, it describes them. `nsh publish --extension
  --app <host dir>` describes the host's crates (`rust_app::of` on the host's entry, the same describing program a
  build of the host runs) and bundles and compiles against them; `.nsh/types` of the extension then declare them too.
  Without `--app`, an extension imports only NSH's modules. An extension's own `nsh.json` may not have `"rust"` or
  `"root"`: its host's binary has only the host's native code (`extension.rs`, `check_config`).

### Loading

The launcher chooses extensions as it chooses an OTA package, then the app activates them:

```tsx
import { Extensions } from "nsh/extensions";

const api: HostApi = { registerTool, session, ... };
const results = await Extensions.activate(api); // [{ id, version, ok, error? }]
```

- At launch, for each installed extension (`updates/extensions/<id>/`), `choose()` picks `trying` / `current` as for
  packages, verifies it with the extension roots, checks `host`, `api` against the shipped (or running OTA) app's,
  `min_runtime`, capabilities; the chosen ones go to the engine as code entries `ext/<id>.js` (the chunk table, with a
  wider name rule) and their assets under `asset:/ext/<id>/…` (`AssetBase::Directories`).
  Android reads its resources from the APK, so its launcher does the steps itself (`package.rs`, `extensions`): the
  shipped `.nshpkg` files are copied to the cache directory once per install of the APK, and `NshView` looks
  `ext/<id>/…` up in the extensions' directories before the app's assets.
  Extensions installed at run time reach it through `MountSink::installed_extension_assets`, before the commit of the
  turn that installed them; their directories come first, and the images of
  extensions decoded so far are forgotten, as an upgraded one's have the same URIs.
- `Extensions.activate(api)` imports each and calls its `activate` in a fixed order (by id), each in its own try: one
  that throws is reported and failed, the others run. The app decides when (after its registries exist), or never. If
  `activate(api)` returns a cleanup function (`() => void | Promise<void>`), `nsh/extensions` keeps it for runtime
  upgrades and uninstallation.
- **Runtime hot-install and restart-free activation (`Extensions.install`, `Extensions.uninstall`)**:
  - `Extensions.install(source)` accepts either raw signed `.nshpkg` bytes (`Uint8Array` / `ArrayBuffer`, capped at 64
    MiB) or an extension `id` already staged by `nsh/updater`'s `downloadExtension`
    (`updates/extensions/<id>/next.nshpkg`), activates it immediately using the `api` passed to `Extensions.activate`,
    and resolves with an `ExtensionActivation` (`{ id, ok, error? }`).
  - Both `install` and `uninstall` bind exclusively to the immutable host-provided `updater_config` validated against
    `bundle.app_id` at engine startup (never falling back to replaceable package assets).
  - Off the engine thread, the engine runs the exact launch verification checks (Ed25519 signature and certificate chain
    against shipped `extensions.roots`, revocation list, trust-store rollback floor, single-segment extension id,
    symlink confinement and case-insensitive directory alias checks, host app id, API version compatibility,
    `HostProfile`, capability ceiling, and bounded extracted asset count/bytes) before touching disk or the VM. Any
    failure rejects without modifying running extensions or disk state.
  - The verified package's assets are extracted into a fresh staged directory (`assets/<identity>`), the verified raw
    package bytes are atomically written to an independent digest-scoped trial file `trying-<identity>.nshpkg` (leaving
    any prior trial or `current.nshpkg` intact), and `DynamicAssets` overlays the new asset root ahead of launch-time
    directories while clearing cached images so `asset:/ext/<id>/…` reads refresh immediately.
  - Before disposing an active extension during an upgrade, `nsh/extensions` pre-imports the candidate module and checks
    that `default` is a function. If candidate activation throws after the previous disposer ran, the candidate trial and
    its extracted assets roll back and the previous working generation is automatically restored (re-activated with its
    original `api`, assets, and working trial intact).
  - Because QuickJS cannot unload an already-evaluated ES module record under the same specifier, first loads use
    `ext/<id>.js` (running precompiled bytecode when `bytecode_version` matches) while subsequent runtime upgrades or
    reinstalls of `id` in the same VM use a generation-qualified specifier `ext/<id>#<gen>.js` compiled from the verified
    package's JS source. `nsh_core::js::extension_of_chunk` maps both forms back to `id`, preserving stack attribution,
    source maps, and per-extension trial isolation.
  - Each runtime-activated extension starts its own `TRIAL_PERIOD` (10s) timer on `Driver`: surviving the trial (or a
    clean shutdown) cryptographically re-verifies `trying-<identity>.nshpkg` against its exact `(id, build, sha256)`
    trial receipt before atomically promoting it to `current.nshpkg`, accepting the build in `updates/trust/`, cleaning
    previous asset hashes, and transitioning `state` to `"running"`. A thrown `activate`, an uncaught/fatal error from
    its module, a failed receipt re-check, or a crash during the trial deletes `trying-<identity>.nshpkg` and its failed
    extracted assets, leaving any previous `current.nshpkg` intact and never marking the failed trial `"running"`.
  - `Extensions.uninstall(id)` validates `id`, runs its disposer (catching disposer errors so a faulty extension cannot
    block removal), cancels active trials, removes `updates/extensions/<id>/` with symlink/case-alias confinement while
    preserving `updates/trust/` rollback floors, removes it from `Extensions.list()`, `installedExtensions()`, and
    `DynamicAssets` once disk removal succeeds, and resolves `void`.
  - Concurrent `activate`, `install`, and `uninstall` calls are serialized through a FIFO queue so on-disk state and
    disposers never race; re-entrant `install`/`uninstall` calls from inside an extension's `activate` or `dispose`
    callback reject immediately rather than deadlocking the queue.
  - QuickJS still retains evaluated module records until the VM restarts; disposers release all app-side hooks, UI
    registrations, and listeners.

### Trial and rollback, per extension

- Each extension has its own `next` / `trying` / `current` and its own floor in the trust store (keyed by its id): the
  newest build installed, a shipped one included once a launch ran it.
- It fails its trial when `activate` throws, or when a fatal error's stack is in its module (errors are attributed by
  module name, which the extension's code entry carries); a crash during its trial deletes `trying`, as for packages.
  Its failure never fails the app's own trial.
- An app update that changes `extensions.api` major leaves incompatible extensions installed but not loaded; a later
  extension version for the new API replaces them.

### Capabilities and storage

- An extension runs in the app's VM, so it has the app's access: there is one `Access` per VM. Its header's
  capabilities must be within the app's grant, or it is refused; it cannot widen the app.
- Trust is the signer's: an extension is code the app chose to trust by `extensions.roots`. For code that must be
  isolated from the app, a mini app (its own engine, `docs/dev/embedding.md`) is the tool, not an extension.
- Storage is the app's; an extension keys its own entries (documented convention, `Storage` prefixed by its id).

### Updates and delivery

`nsh/updater`, as for packages:

- `checkForExtension(id, { url? })`: a manifest (`latest.json`'s `"package"`) of a newer build of that extension for
  this host API; the feed comes from the extension's own installed manifest URL or, with
  `"extensions": { "source": "runtime" }`, from the app's code.
- `downloadExtension(available)`: verified, written as `next.nshpkg`, used from the next start.
- `installedExtensions()`: id, version, build, state (running, on trial, incompatible, failed).
- An app may ship extensions in its resources (`assets/extensions/*.nshpkg`), installed at its first start through the same
  checks, so an app release can carry an add-on without a download. `nsh package` ships each `.nshpkg` in the
  `extensions/` directory beside `nsh.json` as the asset `extensions/<file>` (beside `nsh-updater.json`), after
  checking it as the launcher will: signed under `extensions.roots`, `host` the app's id, `api` one the app offers
  (`updater.rs`, `shipped_extensions`).

### CLI

- `nsh publish --extension [--host <app id>] [--api <major.minor>] [--app <host dir>] [--id] [--app-version]
  [--build]` builds and signs an extension from its entry (externals as above). `--host` and `--api` default to
  `--app`'s id and `"extensions": { "api" }`; a given `--api` that the host's API does not accept is refused. The
  header's `extension` field (`nsh_package::Contents::extension`) makes it one.
- `nsh update-manifest --package <extension.nshpkg>`, run in the extension's directory: the manifest of the
  extension's own feed, by its own id. Its signature is checked against that directory's `updater.packages.roots`
  when it lists the hosts' extension roots there; otherwise the command warns.
- `nsh run <app> --extension <entry>` (repeatable): the dev server builds each extension (development, source) for
  the API the app declares, serves its files under `ext/<id>/`, and sends it with every bundle
  (`ServerMessage::Bundle::extensions`, `nsh_dev::protocol::DevExtension`; hosts receive it in
  `DevEvent::Bundle::extensions`). An app change is a hot update as usual; an extension change (its built source
  differs) reloads the app with a whole bundle, not a hot update: QuickJS cannot unload a module and its `activate`
  ran against the host's registries, so there is no in-place replacement of an extension's module. A host that
  asks before applying a build (`HostInfo::reload_prompt`, the desktop hosts) holds that reload for the developer.
  Hosts hand the extensions to the engine as `LaunchedExtension::development` (source, no trial, files from the
  dev server).
- `nsh verify` (and `nsh publish`) print the extension field: `<id> (an extension of <host>, API <api>)`.

## Alternatives considered

- **Static imports of an app module (`app:api`).** Natural to write, but bytecode links by name at compile time: the
  app would have to expose a JS-defined module with a fixed export list, compiled against by the extension and checked
  at load. More machinery (a JS-defined `ModuleTable` entry, an export list in the header) for what an API object
  already gives; can be added later over `activate`.
- **Overlay packages** (an extension replaces some of the app's modules). Needs the app's module structure to be
  stable across releases, which bundling does not give, and makes each extension depend on one app build.
- **Extensions in their own engine.** Real isolation and their own capabilities, but no shared reactive graph or
  components with the app; an add-on that adds pages to the app's own screens cannot work that way. That is what
  mini apps are.
- **Relaxing the OTA build check.** Running an older app package on a newer app runs the older app; it does not add
  an add-on.

## Limits

- No isolation from the app: an extension is as trusted as the app's code.
- QuickJS does not reclaim previously evaluated ES module records until the VM restarts; runtime upgrades and
  uninstallation rely on the extension's returned cleanup function to detach UI, listeners, and host registrations.
- The app's API compatibility is the app's discipline: NSH checks the declared versions, not the API's shape.

## Compatibility

New `nsh.json` fields (`extensions`), a new critical header field, new `nsh/extensions` and updater functions, new CLI
flags: all additions. Packages, certificates and trust stores of today keep working; an extension is refused by older
runtimes through `critical`.
