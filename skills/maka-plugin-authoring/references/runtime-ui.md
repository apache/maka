# Manage a Live Deployment

The connected Host owns a single versioned deployment containing Host, UI, and composition instances. Both terminal and desktop shells watch committed deployment changes, load enabled UI instances, and mount the active root reported by `PluginReadUiCatalog().ui` (`{ instance, id }`).

For `application` packages, installing only stores immutable bytes in the Host — nothing runs until you insert and enable an instance in the deployment. Two manifest exceptions apply:

- **Pure `roomSpaces` packages** are discovered as soon as the package is installed and do not require inserting an `application` instance.
- **`skills`-only manifests** (with neither `application` nor `roomSpaces`) fail package validation; plugin-bundled skills are only discovered while the package has an active instance.

## Management Tools

The default product exposes 14 `Plugin*` tools for inspecting and editing the connected deployment:

- **Inspect**: `PluginReadDeployment`, `PluginReadUiCatalog`, `PluginInstances`, `PluginReadDeploymentDocument`, `PluginReadPackage`
- **Install packages**: `PluginInstallSource`, `PluginInstallUrl`
- **Edit composition & enablement**: `PluginEditComposition`, `PluginSetEnabled`, `PluginReplaceDeployment`
- **Configure & bind services**: `PluginReadSettings`, `PluginConfigure`, `PluginBindingCandidates`, `PluginPackageSettings`

## Standard Update Flow

1. **Read current state first**: Call `PluginReadDeployment` (and `PluginInstances` / `PluginReadDeploymentDocument` if needed) to read `source.reference.revision` (used as `expectedRevision` on writes) and existing instance UUIDs.
2. **Build and install immutable bytes**: For UI plugins, compile TSX with `maka application build-ui --entry ENTRY --output DIRECTORY`, stage the module and assets from `manifest.json` into your package folder, then install with `PluginInstallSource` or `PluginInstallUrl`.
3. **Re-read the revision**: Package installation advances the deployment revision — read the latest revision before editing composition.
4. **Insert, bind, and configure**: Use `PluginEditComposition` with the observed `expectedRevision`.
   - Select `usePackage: "host"`, `{ hostEntry: "<name>" }`, `"ui"`, or `"composition"`.
   - Newly inserted instances default to enabled (`disabled: false`). For consecutive separate write calls (for example, `PluginEditComposition` followed by `PluginConfigure` or `PluginSetEnabled`), pass the revision returned by the previous write (or re-read `source.reference.revision`) as the next `expectedRevision`. Note that `PluginConfigure` edits config/bindings only and does not enable a disabled instance.
   - Bind any declared `imports` to Host providers in the same deployment (use `PluginBindingCandidates` to discover valid targets).
   - **Always preserve existing instance UUIDs** (`key`) for updated or unrelated instances so their saved state stays intact.
5. **Verify live behavior**: A committed edit only establishes desired state. Verify the actual root app, Stage tab, embedded view, command, settings page, or tool output in the running client.

## Replacing an Embedded View vs. Replacing the Whole Root

- **Replace one embedded view (recommended for extensions)**: Keep the current root intact. Install and enable your UI instance exporting `{ kind: "view", contract: "<shared-contract>" }`, then update the consumer instance's configured `{ path, id }` target (for example, the conversation UI's `composer` target as demonstrated in `assets/composer-ui/`).
- **Replace the entire application**: Export a `root` contribution and explicitly override the deployment composition's `ui` selector to `{ path: ["<instance-alias>"], id: "<root-id>" }` (active selection is then observed via `PluginReadUiCatalog().ui` as `{ instance, id }`). Both terminal and desktop shells will mount your root as the full UI.

## Disconnects and Receipts

These tools mutate the same deployment the client uses. Keep the original mutation receipt; if a connection drops mid-edit, recover that receipt or re-read the deployment before retrying instead of issuing duplicate edits. See [State, authority & settlement](state-and-authority.md).
