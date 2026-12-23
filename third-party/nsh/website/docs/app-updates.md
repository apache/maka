---
title: App Updates
description: "Let a packaged app update itself: from GitHub Releases or your own host, with signed manifests and verified downloads."
order: 40
group: delivery
---

# App Updates

`nsh/updater` lets a packaged app check for a newer version, download it and replace itself. The UI is yours: the module
gives you the state and the actions. It updates the whole app; to update only a packaged app's TSX, see
[OTA Updates](/docs/ota-updates), and to deliver only NSH screens to a host app, see
[Signed Packages](/docs/signed-packages).

| Platform | What it does |
| --- | --- |
| macOS, Windows, Linux | Checks, downloads, replaces the app and restarts it |
| Android (direct `.apk`) | Checks, downloads and verifies the APK, and launches Android's system package installer |
| iOS, Android (Play Store `.aab` / `--link`) | Checks, and gives you the link to send the user to |
| Web | Nothing to do: a deploy updates the app, `checkForUpdate` resolves `null` |
| Every native platform | Runs a newer TSX release as a signed package ([OTA updates](#ota-updates)) |

## Set the source

From GitHub Releases, in `nsh.json`:

```json
{ "version": "1.2.0", "updater": { "github": "owner/repo" } }
```

From your own host, which needs a signing key, because whoever controls the host would otherwise control what your app
runs (`nsh keygen keys/update`, keep the `.secret` out of your repository):

```json
{
  "version": "1.2.0",
  "updater": {
    "url": "https://dl.example.com/app/latest.json",
    "publicKey": "<contents of keys/update.pub>"
  }
}
```

`publicKey` also works with `github`: unsigned manifests are then refused.

To offer a beta to the users who opt in, add a channel: another manifest, by name. The app's code passes the user's
choice as a name (`checkForUpdate({ channel: "beta" })`), never an address, so the package still decides where updates
come from ([channels](../modules/nsh-updater.md#channels)).

```json
"updater": {
  "url": "https://dl.example.com/app/latest.json",
  "channels": { "beta": "https://dl.example.com/app/beta/latest.json" },
  "publicKey": "<contents of keys/update.pub>"
}
```

### A feed chosen at run time

An app that learns its server address at run time can ship a signing key and let its code choose the manifest.

```json
{
  "updater": {
    "source": "runtime",
    "publicKey": "<contents of keys/update.pub>"
  }
}
```

Pass the manifest URL to `checkForUpdate({ url })`. With `packages.roots` configured, `checkForPackage({ url })` uses
the same opt-in for OTA. You can pass the same manifest URL to both checks, or use separate signed manifests.
`github` and `url` in `nsh.json` are optional when the app supplies the URL at each check.

Add `"allowHttp": true` under `updater` for a plain-HTTP runtime feed. Its signature is fetched beside the manifest.
Archives, patches, notes and OTA packages served over plain HTTP must stay on the manifest's origin. NSH's built-in
transport follows redirects to HTTPS, same-origin HTTP from an HTTP hop, or loopback HTTP for local testing. The app
still verifies the manifest with its packaged key.

## Use it

```tsx
import { checkForUpdate, downloadUpdate, installAndRestart } from "nsh/updater";
import { openUrl } from "nsh";

const update = await checkForUpdate(); // null when up to date
if (update?.canInstall) {
  await downloadUpdate(({ received, total }) => setProgress(received / (total ?? 1)));
  await installAndRestart();
} else if (update) {
  await openUrl(update.url);
}
```

`update` has `version`, `notes`, `url` and `canInstall`. `canInstall` is true for packaged desktop apps installed where the
user can write and for direct Android `.apk` builds when the manifest offers a verified APK (`sha256`). It is false on
iOS, in Android Play Store `.aab` builds (which omit both `REQUEST_INSTALL_PACKAGES` and `UpdateApkProvider` and select
only a store `--link` under `"android"`), when the manifest entry is a store `--link`, and on the desktop under a directory
only the system writes (such as a system package). In a development run `checkForUpdate` resolves `null`.

On the desktop, `installAndRestart` restarts the app as `Application.restart()` does: this run quits as when the user
quits it, and the new version starts once it has exited. On Android, `installAndRestart` checks the "Install unknown
apps" permission (opening system settings to grant it if needed) and launches Android's package installer for the
verified APK. If installation fails or the user cancels, the app stays as it was. On the desktop, call `installOnQuit()`
to install without interrupting the user: the update is checked now and replaces the app when it quits, and the next
start opens the new version. The
[nsh/updater reference](../modules/nsh-updater.md) has every function, its errors and the `nsh.json` keys.

## Publish a release

`version` in `nsh.json` must be [semver](https://semver.org) and grow with each release. With `"updater"` set,
`nsh package` also writes an archive named for its platform. Package on each platform, then write the manifest:

```sh
nsh package --target linux   # My-App-1.3.0-linux-x86_64.tar.gz
nsh package --target macos --sign "Developer ID Application: …"  # My-App-1.3.0-macos-aarch64.tar.gz
nsh package --target windows # My-App-1.3.0-windows-x86_64.zip
nsh package --target android --keystore release.jks --key-alias upload  # My-App-1.3.0-android-aarch64.apk, My-App-1.3.0-android-arm.apk

nsh update-manifest My-App-1.3.0-*.tar.gz My-App-1.3.0-*.zip My-App-1.3.0-*.apk \
  --notes CHANGES.md \
  --key keys/update.secret \
  --base-url "https://github.com/<owner>/<repo>/releases/download/<tag>" \
  --link ios=https://apps.apple.com/app/id000000000 \
  --link android=https://play.google.com/store/apps/details?id=com.example.app
```

For Android direct APK releases, sign every release with the same `--keystore` and `--key-alias` so Android accepts the
upgrade over the installed app. `nsh package --target android` writes one versioned update APK per ABI included in the
build (`"android-aarch64"` for `arm64-v8a`, `"android-arm"` for `armeabi-v7a`, `"android-x86_64"` for `x86_64`), so an
ARM-only APK is never offered to `x86_64` devices and can coexist with `--link android=<Play Store URL>` in the same
manifest. Google Play `.aab` builds (`--format aab`) omit `REQUEST_INSTALL_PACKAGES` and `UpdateApkProvider`, so they
never attempt in-app APK installation and select only the `"android"` store link.

Upload the archives, `latest.json` and `latest.json.sig` (with `--key`) as assets of the GitHub Release, or to your host
next to each other. A release marked as a draft or prerelease on GitHub is not offered.

On GitHub, replace `<tag>` with the release's tag. Apps read the manifest at
`releases/latest/download/latest.json`, which follows the newest release. Relative archive URLs follow it too. An
update checked just before the next release is published is then looked for in that release and fails to download.
`nsh update-manifest` warns when `updater.github` is set without `--base-url`.

For notes in more than one language, add `--notes <tag>=<file>` for each, a BCP 47 tag such as
`--notes zh-TW=CHANGES.zh-TW.md`. Each is written as `notes.<tag>.md` beside `latest.json`, which records its SHA-256;
upload them with it. Check with `checkForUpdate({ locale })` and `update.notes` is the one in that language, downloaded
alone, or the untagged notes when there is none. Apps on older runtimes keep showing the untagged notes.

### Smaller downloads

Pass the previous release's archives with `--previous` and `nsh update-manifest` writes a zstd patch per platform,
from that version to this one, beside the manifest; upload them too. An app running the previous version downloads the
patch instead of the archive, rebuilds the new app from its installed files and installs it as usual. It falls back
to the whole archive when its files are not the released ones, the patch fails, or its result does not match the
SHA-256 in the signed manifest. Apps on older versions, or older runtimes, download the archive as before.

```sh
gh release download v1.2.0 -p 'My-App-1.2.0-*' -D previous
nsh update-manifest *.tar.gz *.zip --previous previous/* --notes CHANGES.md --key keys/update.secret \
  --base-url "https://github.com/<owner>/<repo>/releases/download/<tag>"
```

On NSH's own release packages a patch between adjacent versions is 24–37% of the archive. Making one takes about a
minute and up to 0.7 GB of memory per platform, so do it in the release CI; applying one takes well under a second.

## OTA updates

A release that changes only the app's TSX needs no new app: [OTA updates](/docs/ota-updates) deliver it as a signed
package that installed apps run from their next start, on every native platform, iOS and Android included. Use them
first, and a new app when the change needs a newer NSH runtime or native code. One manifest can carry both, and the
app checks for a package before a new app:

```tsx
import { checkForPackage, checkForUpdate, downloadPackage } from "nsh/updater";

if (await checkForPackage()) {
  await downloadPackage(); // runs from the next start
} else {
  const update = await checkForUpdate();
  // …as above
}
```

[OTA Updates](/docs/ota-updates) covers the keys, the `"packages"` setting, releases from CI and what happens on the
device.

## What is checked

- The manifest's signature, when there is a `publicKey`.
- The version: only a newer one is offered, so an old manifest cannot downgrade the app.
- URLs: HTTPS only (plain HTTP only to this machine, for local tests).
- The archive's size and SHA-256.
- The new app: one runnable app (its executable, and on macOS its code signature). Its id and executable name may
  differ from the installed app's, so an update can rename the app or move it to a new id: the manifest's signature is
  what binds an update to the app. Apps sharing a signing key install whatever their `"updater"` source serves.
- That this run is the package itself: an NSH module running inside another app cannot replace it.
- An OTA package: its signature against `packages.roots`, the app id, a build newer than the running one
  and than any the app ran before, the runtime and the native code it needs (nshm and runtime parts, from the
  manifest's entry before downloading and from the package after), its size and SHA-256.

On macOS, `nsh package` makes the update archive only of an app it signs (`--sign`): an unsigned app has none
([Unsigned packages](./packaging.md#unsigned-packages)). `--sign -` signs ad hoc, which is fine to test, but Gatekeeper
may stop it on other Macs. To distribute, sign the `.app` with your Developer ID, notarize it, and archive it again
under the same name (`tar -czf <archive> <Name>.app`) before `nsh update-manifest`.

## Rust apps

A native Rust app uses `nsh-updater` directly and supplies its own HTTP transport.
Use `Config::check` to verify the manifest and `Download` to verify the archive.
Then call `Installation::install` and, when it succeeds,
`nsh_core::element::desktop::restart()`: the app quits as `Application.restart()`
makes it, and the new version starts once this process has exited. If `install`
fails, the app stays as it was.

The `Config`, `Manifest`, `Asset` and `Available` records are non-exhaustive.
Construct them with `Default::default()` and assign the fields you need.
