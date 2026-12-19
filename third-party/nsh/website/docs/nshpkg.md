---
title: nshpkg
description: "An nshpkg is a JS/TSX module built into one file that an installed app can load: to replace the module it shipped with, or to add features beside it. It never carries Rust. What it can and cannot carry, and where it fits, with a closed-source Pro edition as an example."
order: 10
group: delivery
---

# nshpkg

An nshpkg (`.nshpkg`) is a JS/TSX module, built by `nsh publish` into a single file. It holds only the module's
JS code (the bundle and QuickJS bytecode, built from TSX or TS), its source map and the assets it imports. An
installed NSH app can load it in two ways:

- **Instead of the module it shipped with.** The app now runs the package's screens and logic. This is how an app gets
  a new version of its UI and logic without a new app build.
- **Next to it.** The package adds pages, tools or menu items to the app it runs in.

> [!IMPORTANT]
> nshpkg only distributes JS/TSX modules. Rust, whether the app's own crate in `ext/` or an [nshm](./nshm.md), is
> compiled into the host app and ships with an app build. It cannot be put in a package or updated through one. A
> package can only call the Rust the installed app already has.

The host app can be a TSX app, a Rust app that runs a TSX module, or a native iOS, Android or desktop app that embeds
NSH. In every case, what the package replaces or adds is the JS/TSX part, never the Rust part.

The package is signed, and the app checks the signature against keys it trusts before running it. Signing protects
the package; it is not what the package is for.

## What a package carries

A package holds what `nsh publish` builds from the JS/TSX module: its JS code, the images and fonts it imports, and the
capabilities it declares. Everything else belongs to the installed app.

| Change | Package | New app build |
| --- | --- | --- |
| Screens, logic, styles, imported images and fonts (TSX) | Yes | |
| The app's Rust code: its crate in `ext/` and the [nshm](./nshm.md) it uses | | Yes |
| A newer NSH runtime the TSX needs | | Yes |
| Name, icon, URL schemes, permissions, platform keys in `nsh.json` | | Yes |
| More [capabilities](./sandbox-and-capabilities.md) than the installed app declares | | Yes |

Plan Rust and runtime changes into app builds, then ship the TSX that uses them in packages.

## What you can do with it

- **Update the app's UI and logic.** Ship a fix or a new screen to installed copies, iOS and Android included, without a new
  app build. [OTA updates](./ota-updates.md) is the guide for building this on nshpkg.
- **Add features after release.** A screen or tool ships when it is ready, not with the next app build.
- **Beta and early access.** Users who opt in load a different package.
- **Customer editions.** Extra pages for one company, delivered as its own package.
- **Mini apps.** A host app runs other teams' packages, each limited by the
  [capabilities](./sandbox-and-capabilities.md) it declares and signed under its own app id.
- **A paid edition of an open-source app**, described below.

## Make a package

You write the app as usual, with `nsh dev` and hot reload. The same sources become an app build with `nsh package`
or a package with `nsh publish`:

```sh
nsh publish --key keys/release.secret --cert keys/release.cert -o dist/com.example.studio-13.nshpkg
```

Keys, certificates and verification are covered in [Signing and verification](./signed-packages.md). How an app finds,
downloads and switches to a package is covered in [OTA updates](./ota-updates.md).

## Example: a Pro edition of an open-source app

This is a real pattern, from a desktop tool with a free edition on GitHub and a paid Pro edition:

- The open-source app is complete and useful on its own. Anyone can read, build and change it.
- The Pro code lives in a private repository and ships only as an nshpkg.
- Users install one app. Pro pages appear as tabs, menu items and buttons inside the screens they already use.

Because the package replaces the app's module, Pro and the free screens are one program with one state, one theme and
one set of components. That is what lets Pro add a tab to an existing screen instead of opening a window of its own.

```text
public repository                         private repository
─────────────────                         ──────────────────
src/…            (the whole app)          the public repository, checked out at a release
src/pro/registry.ts  extension points     + src/pro/index.tsx   registers Pro's parts
src/pro/index.tsx    registerPro() {}     + src/pro/…           Pro's pages and tools
        │ nsh package                             │ nsh publish
        ▼                                         ▼
   the app (free edition)  ◄── downloads ──  pro-<version>.nshpkg (signed)
```

**Extension points.** The free app declares where Pro may add things, in a registry of signals that its screens
render. A tab with nothing registered is hidden, so the free edition has no empty Pro tabs:

```tsx
// src/pro/registry.ts (public)
import { type JSX, signal } from "nsh";

export type Tool = { id: string; label: () => string; order: number; render: () => JSX.Element };

const toolList = signal<Tool[]>([]);

export function registerTool(tool: Tool) {
  toolList.update((all) => [...all.filter((t) => t.id !== tool.id), tool].sort((a, b) => a.order - b.order));
}
export const tools = () => toolList();
```

The real app has about ten such points: pages in editor tabs, Tools menu entries, a slot in the editor header, the
search dialog, and hooks for app events. The free edition registers its own pages through the same functions, so
every point stays in use and there is no second path to maintain.

**One file differs.** The public `src/pro/index.tsx` is a stub, `export function registerPro(): void {}`, which
`App.tsx` calls once at start. The private repository replaces only that file, importing its own modules and
registering them. A Pro build is the public repository at a release tag with the private files copied over it.

**Gate by account, not by package.** Every installed copy can run the Pro package; the account decides what its pages
open. Without Pro they open on a demo, so people can try before paying:

```tsx
// src/pro/planner/PlannerTool.tsx (private)
export function PlannerTool() {
  return (
    <If when={isPro()} else={<Demo page="planner" />}>
      <Planner />
    </If>
  );
}
```

`isPro()` asks your server and caches the answer for a while so the app works offline. Payment happens on your
website; the app only signs in.

> [!NOTE]
> A package is signed, not encrypted. Someone determined can unpack it and read the bundled JS. Closed source here
> means your sources are not published and entitlements are decided on your server. Keep secrets and paid data
> behind the server.

## See also

- [OTA updates](./ota-updates.md): updating installed apps with nshpkg
- [Signing and verification](./signed-packages.md): keys, certificates, verification and revocation
- [Sandbox and capabilities](./sandbox-and-capabilities.md): what a package may do
- [nshm](./nshm.md): the Rust that ships with the app
