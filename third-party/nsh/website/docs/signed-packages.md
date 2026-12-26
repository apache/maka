---
title: Signed Packages
description: "Ship app code that host apps download and verify: keys, certificates, nsh publish, signing again, verification, revocation and rollback protection."
order: 20
group: delivery
---

# Signed Packages

A signed package (`.nshpkg`) is how a host app runs NSH code it did not ship with: an update to its own NSH screens,
or a third-party mini app. `nsh publish` builds the app and signs it; the host app verifies the signature, the
certificate chain, revocations and the build number before anything runs.

A package holds TSX. The host app's Rust code (an app written in Rust, its crates' components, modules and classes)
is part of the host app itself and is delivered with it, and the TSX of a package imports it by its specifiers, as
any TSX does ([Building with Rust](./rust.md#extending-a-rust-app-with-tsx)). So a Rust app keeps its core in Rust and
delivers the screens that change often as signed packages.

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/signed-packages-light.svg" alt="Signed packages: an offline root key certifies a release key for app ids; nsh publish signs the package with it; on the device, NshTrust trusts only the root and the newest revocation list, checks the certificate, revocations, signature, app id, file hashes and build number, then runs the module or refuses it.">
<img class="diagram diagram-dark" src="/diagrams/signed-packages-dark.svg" alt="Signed packages: an offline root key certifies a release key for app ids; nsh publish signs the package with it; on the device, NshTrust trusts only the root and the newest revocation list, checks the certificate, revocations, signature, app id, file hashes and build number, then runs the module or refuses it.">
</div>

> [!NOTE]
> NSH verifies and runs packages; it does not deliver them. Where packages come from (your update server, a CDN, a
> store of mini apps) and when the app downloads them is up to the host app. A packaged NSH app updating its own TSX
> is the exception: [OTA updates](./ota-updates.md) fetch, verify, run and roll back its packages for it.

## Why packages are signed

The JS a host app runs can reach everything the app [grants](./sandbox-and-capabilities.md), so it must come from
someone the app trusts. There is a second reason: NSH ships apps as QuickJS bytecode, which loads faster than source,
but QuickJS does not validate bytecode, and crafted bytecode can corrupt memory. So NSH loads bytecode only from the
app's own (system-signed) resources, from the dev server the developer connected to, and from verified packages.
Anything else must be JS source.

## Keys: two levels

- A **root key** stays offline. Host apps trust its public key; they can trust several roots, which is how a root is
  rotated.
- A root **certifies release keys**: a certificate names the release key, the app ids it may sign for and a time
  window.
- **Packages are signed by a release key** and carry its certificate. Release keys can therefore be rotated (or
  revoked) without updating the host apps, which only know the root.

Every key has an id derived from its public key (the first 8 bytes of its SHA-256, in hex), printed by every command.

### Create the keys

```sh
nsh keygen keys/root
nsh keygen keys/release
```

```text
key 4e0b637f5e10f6a6: keys/root.secret (keep it secret), keys/root.pub
key 3428d7136788c9ee: keys/release.secret (keep it secret), keys/release.pub
```

Each key is two files: `<name>.secret` (readable by its owner only) and `<name>.pub`, both one line of base64. `nsh
keygen` never overwrites an existing key.

> [!CAUTION]
> Keep `root.secret` offline, for example on an encrypted drive in a safe. Whoever has it can certify keys that every
> host app trusting the root accepts. Release keys belong on the build machine or in CI secrets.

### Certify a release key

```sh
nsh certify --root keys/root.secret --key keys/release.pub --apps 'com.example.*' -o keys/release.cert
```

```text
keys/release.cert: key 3428d7136788c9ee certified by root 4e0b637f5e10f6a6 for com.example.* until 365 days from now
```

| Flag | Description |
|---|---|
| `--root <file>` | The root's secret key. |
| `--key <file>` | The release key's public key. |
| `--apps <pattern>` | App ids it may sign for: `*` (any), `com.example.*` (ids under `com.example.`) or an exact id. Repeatable. |
| `--days <n>` | How long it may sign, from now. Default 365. |
| `-o, --out <file>` | The certificate to write. |

The certificate is a small JSON file; it is not secret.

## Publish a package

```sh
nsh publish App.tsx --key keys/release.secret --cert keys/release.cert
```

```text
.nsh/out/com.example.counter-2.nshpkg: com.example.counter 1.0.0 (build 2), 0 assets, 12 KB, signed by 3428d7136788c9ee, for runtime 0.1.1 or newer
```

`nsh publish` builds the app in release mode and signs it. The app id, name, version and build come from `nsh.json`
next to the entry, overridden by the flags:

| Flag | Description |
|---|---|
| `--key <file>` | The release key's secret key. |
| `--cert <file>` | Its certificate. |
| `-o, --out <file>` | The package to write. Default `.nsh/out/<id>-<build>.nshpkg`. |
| `--id <id>` | App id, such as `com.example.app`. |
| `--app-version <version>` | Version, such as `1.2.0`. |
| `--build <n>` | Build number. Required (here or in `nsh.json`); it must grow with every release. |
| `--source-map <where>` | `package` (the default): in the package. `file`: in `<package>.map` next to it, not in the package. `none`: left out. See [Errors from published packages](#errors-from-published-packages). |
| `--strip-debug` | Leave the line and column tables out of the bytecode: a smaller package whose error stacks have no positions. |
| `--min-runtime <version>` | The lowest runtime that runs the package, such as `0.2.0` (`nsh.json` `minRuntime`). Default: this CLI's version. See [Which runtimes run a package](#which-runtimes-run-a-package). |

`nsh publish` refuses to sign what a device would refuse: the app id must be one path segment, and the certificate must cover it and the current time.

```text
error the release key's certificate does not cover this package: it does not cover app `com.example.counter` (only com.other.app)
```

### Which runtimes run a package

A package names the lowest NSH runtime that runs it, and host apps with an older runtime refuse it before anything
runs:

```text
error the package needs runtime 0.2.0 or newer; this runtime is 0.1.1
```

By default this is the version of the CLI that built the package: the bundle is compiled against that CLI's modules,
so that runtime is the one known to run it. When host apps in the field have an older runtime and the app uses only
what that runtime has, publish for it with `--min-runtime` (or `minRuntime` in `nsh.json`):

```sh
nsh publish App.tsx --key keys/release.secret --cert keys/release.cert --min-runtime 0.1.0
```

The version is `MAJOR.MINOR.PATCH`; a pre-release suffix (`0.2.0-beta.1`) counts as its version without it. It cannot
be newer than the CLI. Try the package on a host app with that runtime before you upload it: an import or a function
the older runtime lacks fails when the module loads.

### Native code a package needs

Besides the runtime, a package can name the native code it calls into, so a host can tell whether it has it before
running anything:

- **nshm** (`requires` in the header): the Rust nshm it uses, by crate name, each with the lowest version that has
  what the package uses. A host meets one when it links that crate at a compatible version that is not lower: `0.3.0`
  is met by `0.3.x` from `0.3.0` on but not by `0.4.0`, `1.2.0` by any `1.x` from `1.2.0` on. Pre-release suffixes
  are ignored, as for the minimum runtime. An entry marked optional is also met by a host that does not
  link the crate, but not by one that links an incompatible version. nshm written in TypeScript are compiled into the
  bundle and are not listed, nor is the app's own crate.
- **Runtime parts** (`parts`): the optional parts of the runtime, such as `plot` or `rich-editor`, without which
  the package does not load. Parts whose absence only degrades it are not listed.

Both are left out when a package needs none. A runtime that does not know them runs the package as before (the
minimum runtime still applies).

`nsh publish` fills both from what the bundle imports, in every chunk:

- `requires` lists each Rust nshm the app links whose modules the bundle imports, at the version the bundle was
  compiled against: the one `nsh.lock` pins, or for an nshm the app's crate depends on in its `Cargo.toml` alone, the
  one Cargo resolved. An nshm the prebuilt runtime serves, such as `nsh-icon`, is listed at most at
  the version that runtime links, so the app's builds from it run the package. An nshm the bundle loads only with
  `import()` is marked optional: on a host without it, the `import()` rejects and the package
  [handles that](./nshm.md#using-an-nshm). One it imports statically (`import … from`) is required. NSH's own nshm, such as `nsh-extra`, are not: they are released with the runtime at its
  version, which the minimum runtime already covers.
  When an nshm ships an [API record](./nshm.md#recording-its-api), `nsh publish` also checks the version against what
  the package uses of it: the components and their props, the members of its modules, its classes and the types of what
  it passes and gets back. It refuses to sign a package that requires a version older than the one that first offered
  all of them, naming what it uses, and notes when an older version would do. The default stays the version the bundle
  was compiled against. An nshm without a record is listed as before, with a note.
- `parts` lists the parts whose modules the bundle imports: `editor` for an `Editor`, `diff` for a `DiffView`,
  `rich-editor`, `plot`, `term`, `emoji-picker`, the `zlib` and `crypto` modules, and `extra-<module>` for each module
  of `nsh-extra` (`extra-camera` for `Camera`, `extra-speech` for `Speech`).

Both come from the imports the bundle names: a module loaded by a computed name (`import(name)`), or `nsh/base` or
`nsh-extra` taken whole (`import * as`), adds nothing, and `nsh publish` warns that the package's needs do not cover it. A host that
lacks what such a module needs refuses the package with an error when it loads it.

It prints them after the package:

```text
.nsh/out/com.example.notes-12.nshpkg: com.example.notes 1.4.0 (build 12), 3 assets, 412 KB, signed by …, for runtime 0.9.0 or newer
  needs runtime >= 0.9.0, nshm acme-maps ^1.2.0 (optional), acme-ui ^0.3.4, parts editor, extra-camera
```

A host describes what it offers as a host profile: its runtime version, the nshm it links and the runtime parts it
has. Rust hosts and distribution services compare a profile with a package's
requirements through `nsh_package::HostProfile::check`, which names every requirement the host does not meet.
A host app that fetches its packages itself can send its profile, as JSON, to the service it fetches them from, so
the service offers only packages that build runs: Rust hosts serialize `host_profile()`, iOS apps read
`NshTrust.hostProfile` and Android apps `NshTrust.getHostProfile()`.

A host app refuses a package whose native code it does not have, before any of its code runs, and says what is
missing:

```text
this host cannot run the package: it needs `acme-ui` 0.4.0 or a compatible newer version; the host links 0.3.1, which is not compatible
```

| Message (after `this host cannot run the package:`) | What to do |
| --- | --- |
| ``it needs `…` 0.3.0 or a compatible newer version, which the host does not link`` | The host app's build does not have that nshm: ship a host build with it, or load it with `import()` if the package runs without it |
| ``it needs `…` 0.3.4 or a compatible newer version; the host links 0.3.1`` | The host's nshm is older: ship a host build with a newer one, or build the package with the host's version locked in `nsh.lock` |
| ``it needs `…` 0.4.0 or a compatible newer version; the host links 0.3.1, which is not compatible`` | The host links another compatibility range of the nshm: build the package against the host's |
| ``it needs the runtime part `…`, which the host was built without`` | The host app was built without that part of the runtime (`plot`, `rich-editor`…): ship a host build with it |

Where the package is refused depends on how it arrives: verifying it with the host's profile
(`load_package` / `verify_package` on GPUI, `openPackage` on iOS and Android) refuses it before anything is
accepted; an engine whose UI sets do not meet it runs none of its code and reports a load error; an
[OTA update](./ota-updates.md#at-each-start) is not started, and the app runs what it ran before. A package that
imports a module no UI set of the host registers fails to load with an error naming the module, whether it declares
what it needs or not.

### What a package holds

A package is one file: a JSON header (app id, name, version, build, the declared capabilities, the bytecode version,
the minimum runtime, the [native code it needs](#native-code-a-package-needs), the signing time, the release key's
certificate and a table of files with their SHA-256), then
the files, usually compressed, then the release key's Ed25519 signature. The files are:

- the app's JS source (always),
- its bytecode, used only when the device's runtime has the same bytecode version (otherwise the source runs, so a
  package keeps working on newer runtimes),
- its source map (unless it was published with `--source-map file` or `none`),
- the assets it imports (images, fonts).

The signature covers the package's content, not how it is stored, and so does its identity, used for revocation:
the SHA-256 of the package with its files uncompressed. `nsh verify` prints it. A package that is not compressed (one
built for older runtimes with a lower [minimum runtime](#which-runtimes-run-a-package), or too small to gain from it) has the SHA-256 of its file as identity; a
compressed one does not, so revoke packages by what `nsh verify` prints, not by a checksum of the file.

### Packages from newer versions of NSH

A host app runs packages that a newer `nsh publish` signed, as long as its runtime is at least the package's [minimum
runtime](#which-runtimes-run-a-package). What a newer version adds and the host's runtime does not know is left out, and never widens what the
package may do:

- header fields and files it does not know are ignored (they are still covered by the signature and their hashes),
  unless the package marks a field as one its runtime must understand: then older runtimes refuse it;
- [capabilities](./sandbox-and-capabilities.md) it does not know are not granted, and a capability or `http` grant
  with a key it does not know is dropped as a whole, since that key may restrict it.

What was left out is logged when the package loads.

## Sign a package again

A platform that distributes the packages of several apps can sign them all with one key of its own: CI builds each
package and signs it with a key its test apps trust, and the platform signs it again with the key the production apps
trust.

```sh
nsh publish ci/com.example.counter-2.nshpkg --key keys/platform.secret --cert keys/platform.cert -o com.example.counter-2.nshpkg
```

```text
com.example.counter-2.nshpkg: com.example.counter 1.0.0 (build 2), signed again by d0eb0d3cb453b71b, for runtime 0.3.0 or newer
```

| Flag | Description |
|---|---|
| `--key <file>` | The release key's secret key. |
| `--cert <file>` | Its certificate. |
| `-o, --out <file>` | The package to write. It may be the package read. Default: `.nsh/out/<id>-<build>.nshpkg`. |

The package keeps everything CI put in it: the files, the app id, version and build, the declared capabilities, the
[minimum runtime](#which-runtimes-run-a-package), the [native code it needs](#native-code-a-package-needs) and what a
[newer version of NSH](#packages-from-newer-versions-of-nsh) wrote. The certificate, the signing time and the signature become the new key's, so the package has a SHA-256 of its
own, the one to [revoke](#revoke-keys-and-packages) it by.

Before it signs, `nsh publish` checks that the package is intact (signed by the key its certificate names, its file
table covering the data, every file matching its hash) and that the new certificate covers the app id and the current
time. From then on the new signature vouches for the package, its bytecode included, so a platform signs again the
packages its own builds made. Rust tools sign again with `nsh_package::resign(&bytes, &key, &certificate)`.

## Verify a package

`nsh verify` checks a package exactly as a host app trusting the given roots would:

```sh
nsh verify .nsh/out/com.example.counter-2.nshpkg --root keys/root.pub
```

```text
valid: com.example.counter 1.0.0 (build 2), release key 3428d7136788c9ee, sha256 f40565358c13fafce369792e41125fea7f93fe87dd1bc24fd575dabc09b34fd4, 0 assets, bytecode for this runtime
```

| Flag | Description |
|---|---|
| `--root <file>` | A trusted root's public key. Repeatable. Without any, only the package's own signature is checked. |
| `--revocations <file>` | A revocation list to apply first. |

A device checks, in order:

1. the certificate's signature by a trusted root;
2. that the release key is not revoked;
3. the package's signature by the release key;
4. that the app id is one path segment (no `/`, `\`, `:` or NUL, and not `.` or `..`: it names the package's
   directories on the device), and that the certificate covers it and the signing time;
5. the minimum runtime the package needs;
6. that the file table covers the data exactly and each file matches its hash;
7. that the package itself is not revoked;
8. that its build is not older than the highest build of that app accepted before (rollback protection).

A refused package raises an error that says which check failed; the app that was running keeps running.

## Revoke keys and packages

A root signs **revocation lists**: release keys and packages that must not load any more.

```sh
# The first list.
nsh revoke --root keys/root.secret --sequence 1 \
  --package f40565358c13fafce369792e41125fea7f93fe87dd1bc24fd575dabc09b34fd4 -o revocations.json

# Later: keep everything in the last list and add a release key (sequence becomes 2).
nsh revoke --root keys/root.secret --extend revocations.json --key 3428d7136788c9ee -o revocations-2.json
```

| Flag | Description |
|---|---|
| `--root <file>` | The root's secret key. |
| `--extend <file>` | Keep the entries of this list (the last one published). |
| `--sequence <n>` | The list's number, higher than any published before. With `--extend`, defaults to that list's plus one. |
| `--key <id>` | A release key id to revoke. Repeatable. |
| `--package <sha256>` | A package's SHA-256 (as `nsh verify` prints it) to revoke. Repeatable. |
| `-o, --out <file>` | The list to write. |

A trust store only accepts a list with a higher sequence number than the one it has, so an old list cannot be
replayed to un-revoke something. Publish the newest list where your apps fetch it, and apply it with
`updateRevocations` before opening packages.

## Rollback protection

When a host app accepts a package, its trust store records the build number for that app id and from then on refuses
older builds. An attacker who obtained an older, signed package with a known vulnerability cannot make the app run it.
The record persists in the store's state directory (`nsh-trust.json`), so it survives restarts. On GPUI a host app may
record it later, once the new package proved healthy (`verify_package`, then `accept_package`; see below).

## Loading packages in a host app

Verification hashes the whole package and extracts its assets (once per package, under the trust store's directory),
so it runs off the UI thread; running the result happens on it.

**GPUI (Rust)**, where the host app can also accept a package only once it proved healthy:

```rust
use nsh_platform_gpui::{accept_package, host_profile, package::{PublicKey, TrustStore}, verify_package};

let mut trust = TrustStore::open(state_dir)?;
trust.add_root(PublicKey::from_base64(ROOT_PUB)?);

// Off the main thread: verified as strictly as ever, but the build is not recorded yet.
// `host_profile()`: the nshm and runtime parts this app's build offers packages.
let package = verify_package(&trust, &bytes, &packages_dir, &host_profile())?;
view.read(cx).run_package(&package);
// Later, once its first frame showed and no fatal error came for a while:
accept_package(&mut trust, &package)?;
```

**iOS (Swift)**:

```swift
let trust = try NshTrust(stateDirectory: applicationSupport.appendingPathComponent("nsh"))
try trust.addRoot(rootPublicKey)                // the contents of root.pub
try trust.updateRevocations(latestListJSON)     // when you have one

let info = try await app.loadPackage(at: downloaded, trust: trust)   // verify off the main thread, then run
```

**Android (Java)**:

```java
NshTrust trust = new NshTrust(new File(getFilesDir(), "nsh"));
trust.addRoot(rootPublicKey);
trust.updateRevocations(latestListJson);

NshPackage pkg = trust.openPackage(downloaded);   // off the UI thread; throws NshPackage.RefusedException
runOnUiThread(() -> nsh.runPackage(pkg));
```

Until a package is accepted, the build accepted before still verifies, so a host app whose new package fails can go
back to the one it ran (`AppView::on_error`'s fatal errors, or a crash before accepting, are the signals). Builds
older than the accepted one stay refused, and a package revoked in between is not accepted. `load_package` verifies and
accepts at once, as `openPackage` does on iOS and Android. Both take the host profile, so a package whose
[native code](#native-code-a-package-needs) the host lacks is refused before anything is accepted.

The package's declared [capabilities](./sandbox-and-capabilities.md) travel with it: a package can do only what it
declares, and only what the host app grants on top.

Full API: [GPUI](./gpui.md#embedding-in-a-gpui-app), [Embedding in iOS apps](./ios.md#signed-packages),
[Embedding in Android apps](./android.md#signed-packages).

## Errors from published packages

The bytecode of a package keeps its line and column tables, so its errors have positions, and the runtime maps them
to your sources with the package's source map before it hands them to the host app's error handler:

```text
Error: boom
    at n (App.tsx:5:3)
```

The source map holds your app's original sources and is often the largest file in a package: about half of the
gallery example's 2.6 MB. To keep it to yourself, publish it next to the package instead:

```sh
nsh publish App.tsx --key keys/release.secret --cert keys/release.cert --source-map file
```

```text
✓ Wrote the source map to .nsh/out/com.example.counter-2.nshpkg.map (6.1 KB)
```

Devices then report the bundle's positions (`at n (bundle.js:1:80)`). Keep the map with the package it belongs to,
and map what the host app reported with `nsh symbolicate`:

```sh
nsh symbolicate .nsh/out/com.example.counter-2.nshpkg.map report.txt
```

```text
Error: boom
    at n (App.tsx:5:3)
```

`nsh symbolicate` reads the error text from a file or standard input and takes a map file or a package that holds
one. The line tables add about a fifth to the bytecode (3–5% of a package with its map); `--strip-debug` leaves them
out, and stacks then read `at n (<null>:0:1)`, with nothing to map.

## Trying a package in development

The development hosts that `nsh run` installs can run a package the way an embedding app would. They are installed
under the app's `nsh.json` `id` (here `com.example.counter`; `com.longbridge.nsh.host` for an app without one).

On iOS, the host executable takes `--package <file>` and one or more `--root <root.pub>`. After `nsh run` has
installed the host in the simulator (`--target ios`):

```sh
xcrun simctl launch booted com.example.counter \
  --package "$PWD/.nsh/out/com.example.counter-2.nshpkg" --root "$PWD/keys/root.pub"
```

On Android, the development host (`DevActivity`, installed by `nsh run --target android`) takes the extras `package`
(a path on the device) and `root` (base64 public keys, comma-separated):

```sh
adb push .nsh/out/com.example.counter-2.nshpkg /sdcard/Android/data/com.example.counter/files/app.nshpkg
adb shell am start -S -n com.example.counter/com.longbridge.nsh.DevActivity \
  --es package /sdcard/Android/data/com.example.counter/files/app.nshpkg \
  --es root "$(cat keys/root.pub)"
```

Their trust state lives in the temporary (iOS) or cache (Android) directory, so builds older than one they accepted are
refused there too.

## A release checklist

1. Keep the root key offline; certify a release key per team or per app family, for a year or less.
2. Raise `build` in `nsh.json` for every release; `nsh publish` refuses a package without one.
3. Run `nsh verify --root root.pub` on the package before uploading it.
4. Ship `root.pub` inside the host app; ship revocation lists separately, so you can revoke without an app update.
5. If a release key leaks, revoke it (`nsh revoke --extend … --key <id>`), certify a new one and publish again.
6. With a platform that signs for its apps, give CI a root of its own that only the test apps trust, and ship the
   platform's root in the production apps; the platform signs CI's packages again (`nsh publish <package>`).

## See also

- [Sandbox and capabilities](./sandbox-and-capabilities.md)
- [Embedding in iOS apps](./ios.md), [Embedding in Android apps](./android.md)
- [OTA Updates](./ota-updates.md): a packaged app's own TSX, delivered as signed packages
- [CLI](./cli.md)
