# Testing and Shipping

## 1. Build and Validate the Package

For UI plugins, compile TSX first and stage `manifest.module` plus `manifest.assets` into the package directory:

```sh
maka application build-ui --entry ui.tsx --output ui-build
```

Inspect the immutable package reference, check a composition against it, and export a distributable archive:

```sh
maka application inspect-package --package ./my-plugin
maka application check --input ./composition.json --package ./my-plugin
maka application export-package --package ./my-plugin --output ./my-plugin.maka-plugin
```

`export-package` requires a new output path. Remember: `application check` verifies schemas, files, and bindings — it does **not** execute your Host handlers or UI components.

## 2. Fast Local Verification (Isolated Root — Never Touches Your Live App)

### Host smoke test with `verify-host.py`

On macOS and Linux, copy `assets/starter/verify-host.py` beside `create.mjs` and `host.mjs` and run:

```sh
python3 verify-host.py --maka /path/to/maka
```

It builds the Echo Host package, boots a real Maka Host in a temporary Root, verifies valid and invalid inputs end-to-end, and cleans up automatically. (Its raw IPC framing belongs to the test harness, not plugin code.)

### Manual isolated Host test (`application serve`)

To serve your own Host package in an isolated Root without touching `~/.maka`, include an explicit consumer instance in `composition.json` and declare an `endpoints.json` file granting external access (each entry specifies `{ consumer, import, grant: { methods, recovery } }`, matching `assets/starter/verify-host.py`):

```sh
maka host init --root /tmp/maka-test-root
maka application commit \
  --root /tmp/maka-test-root \
  --deployment <DEPLOYMENT_UUID> \
  --expected-revision 0 \
  --input ./composition.json \
  --package ./my-plugin \
  --package ./consumer-plugin
maka application serve \
  --root /tmp/maka-test-root \
  --deployment <DEPLOYMENT_UUID> \
  --endpoints ./endpoints.json
```

For subsequent updates on that Root, pass the latest observed `--expected-revision` and preserve existing instance UUIDs (`key`).

### Isolated UI smoke test

To test a UI plugin without touching `~/.maka`, start the default Maka product against a fresh Root:

```sh
maka --root /tmp/maka-ui-test-root
```

Then install, wire, and enable your UI package on that isolated Root using the `Plugin*` management tools described below.

## 3. Hot-Installing into a Running Maka

To test or ship a plugin inside your existing running Maka workbench without replacing unrelated business instances:

1. Install the immutable package with `PluginInstallSource` or `PluginInstallUrl`.
2. Re-read the deployment (`PluginReadDeployment`) to get the new `expectedRevision`.
3. Insert your instance with `PluginEditComposition` (new instances default to `disabled: false`), binding its `imports` and keeping existing instance UUIDs untouched. If you follow up with `PluginConfigure` or `PluginSetEnabled`, pass the revision returned by the prior write (or re-read `source.reference.revision`); `PluginConfigure` does not enable a disabled instance.
4. Only update the deployment's `ui` root selector if you are testing a full replacement application; for a Stage, command, settings page, tool renderer, or embedded view, leave the existing root in place.

See [Manage a live deployment](runtime-ui.md) for the complete `Plugin*` tool list.

## 4. Runtime Verification Checklist

- **Host services**: Exercise valid inputs, invalid inputs, error handling, and (for mutations) disconnect/recovery of the original receipt rather than replaying an unknown operation.
- **Stages & commands**: Open the Stage via Launchpad, command, URI scheme, or claimed file extension; verify lazy command activation, tab metadata, `publishActiveContext`, configuration changes, disable, and cleanup.
- **Embedded views**: Verify the configured `{ path, id }` target and contract, remounting with the same controller, and hot-updating the provider during an active edit.
- **VM reloads**: Test `prepareReload()` -> `context.restored` on every active instance, including handling a failed `prepareReload()` before VM swap.
- **Custom roots**: Verify full-app navigation and rendering of contributed Stages/settings/commands — Maka's workbench is not wrapped around a custom root.
- **In-repo checks**: Run focused behavior tests and SDK/product type checks. Measure streaming input and scrolling on release builds with matching feature flags, and give concurrent product builds separate `dist` output directories.
