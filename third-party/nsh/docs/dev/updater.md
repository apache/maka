# App updates

`nsh/updater` lets a packaged app replace itself. The rules are in `crates/nsh-updater` (no network, no UI), the JS face
in `crates/nsh-core/src/runtime/updater.rs`, the toolchain's side in `crates/nsh-cli/src/updater.rs`; the user guide is
`website/docs/app-updates.md`, the API reference `website/modules/nsh-updater.md`.

## Flow

1. `nsh.json`'s `"updater"` (`github` or `url`, `channels`, `publicKey`) is checked by `nsh package`, which adds it with the app's
   id and version to the package's assets as `nsh-updater.json`, and leaves `<name>-<version>-<platform>.<ext>`
   (`.tar.gz` / `.zip` on desktop; one `.apk` per included ABI — `android-aarch64`, `android-arm`, `android-x86_64` — for
   direct Android APK builds, so ARM-only APKs are never offered to `x86_64` and can coexist with `--link android=...`).
   For direct Android `.apk` builds with an app update source, `nsh package` also declares
   `android.permission.REQUEST_INSTALL_PACKAGES` and registers the dedicated read-only
   `com.longbridge.nsh.UpdateApkProvider` at `<package>.nsh-updater` (both omitted for `.aab` Play Store bundles,
   development hosts, and the embedded `nsh.aar` SDK; libraries and `nsh.json` are prevented from declaring it).
2. `nsh update-manifest` writes `latest.json` and `latest.json.sig` for one version's archives and APKs; with `--previous`,
   a zstd patch per desktop platform from the previous version (`Asset::deltas`, `nsh_updater::delta`).
3. `checkForUpdate` reads the asset, gets the manifest, checks the signature, the id and that the version is newer.
   On Android `nsh_updater::platform()` remains `"android"`, while `Config::check` tries `android-<arch>`
   (`android-aarch64`, `android-arm`, `android-x86_64`) before falling back to `"android"`.
   In `nsh-core`, `select_android_update` checks `AndroidUpdater::can_install` first and calls `Config::check_android`:
   direct-APK builds query `android-<arch>` (with `"android"` fallback), whereas Play Store / `.aab` / embedded builds
   query only `"android"` and accept only store links (`sha256.is_none()`), so a mixed feed with both direct APKs and a
   Play Store link keeps Play Store users on the Play Store.
   With `{ channel }` it reads that channel's manifest instead (`Config::channel`); a name the asset does not declare
   rejects before any request.
4. `downloadUpdate` streams the asset into `<data dir>/updates/download-<sha256>.part` (resuming an existing partial
   with HTTP `Range`), checks its size and SHA-256 (and ZIP/APK structure on Android via `nsh_updater::apk::validate_apk`),
   and renames it to `download-<sha256>`. When `Available::delta`
   offers a patch from the running version on desktop it goes first: the installed app written as the patch's reference
   (`delta::base`: entries sorted, no modes, owners or times, so publisher and app write the same bytes) must hash to
   `base`, the patch downloads resumably as `delta-<result>.patch`, and what it makes, a `.tar` of the new app, must
   hash to `result`; any failure logs and downloads the archive. `{ signal }` (`updater/abort.rs`) rejects at once with
   `AbortError` and lets the blocking transfer stop at its next chunk, retry wait or stall timeout, deleting its `.part`
   files; the next download waits for that transfer to end first.
5. `installAndRestart`:
   - On desktop, unpacks next to the app, checks the new app, swaps it in (or, on Windows when Restart Manager confirms
     that only this process holds an open-file lock blocking the swap, finishes the rolled-back stage at `run_at_exit`
     once the app's windows and media engines have closed; locks held by another process or of unknown ownership reject
     immediately with the holding process names when known), then restarts the app as
     `Application.restart()` does (`DesktopCommand::Restart`): this run quits, and the new version starts once it has
     exited (`nsh_core::restart`). Or `installOnQuit` unpacks and checks it now (`Installation::stage`) and leaves the
     swap (`Staged::finish`) for when the app quits: the desktop runners call `nsh_core::restart::run_at_exit` once
     their run has ended, before a restart, and the user's next start opens the new version. On macOS a system quit
     the app approved ends the process inside AppKit, so `applicationWillTerminate:` calls it too.
   - On Android, `nsh-platform-android` installs an `AndroidUpdater` hook (`Updater.java`, `nsh_core::runtime::set_android_updater`)
     in `JNI_OnLoad`. `canInstall` requires `REQUEST_INSTALL_PACKAGES` declared in the manifest, NSH's narrow
     `com.longbridge.nsh.UpdateApkProvider` registered at `<package>.nsh-updater` (`!exported`, `grantUriPermissions`,
     verified by class name and package so a merged dependency permission cannot enable direct installs on Play builds),
     and the shipped APK's `nsh/assets/nsh-updater.json` matching the bytes read by the updater. `installAndRestart`
     always hands off through `nsh_updater::apk::stage_apk`: rejecting symlinks, streaming into a unique
     `O_CREAT|O_EXCL` temp file under `<cacheDir>/nsh-updater-apks/`, re-verifying SHA-256, expected size, and ZIP/EOCD
     structure on the open descriptor, marking it read-only (`0444`), atomically replacing `update-<sha256>.apk`, and
     pruning stale `update-*.apk` / `update-*.apk.part` files. `Updater.java` then checks `getPackageArchiveInfo` to
     ensure the APK's package name matches `context.getPackageName()`, serves it exclusively via `UpdateApkProvider`
     (read-only, single digest filename segment, non-symlink check), prompts the user in
     `Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES` (with `ACTION_APPLICATION_DETAILS_SETTINGS` fallback) via
     `Activities.start` when `canRequestPackageInstalls()` is false, and launches `Intent.ACTION_VIEW` with MIME
     `application/vnd.android.package-archive`, `ClipData` and `FLAG_GRANT_READ_URI_PERMISSION`. It resolves once the
     system installer opens (or rejects with `ERR_NSH_UPDATE_PERMISSION_REQUIRED` if the user did not grant install
     permission, preserving the downloaded APK for retry). Up-to-date checks prune stale APK downloads and staged files.
     `installOnQuit` rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Android.
   Both install paths use `downloaded_app`. No installable update still gives `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`.
   A selected update without a downloaded archive gives `ERR_NSH_UPDATE_NOT_DOWNLOADED`. A new check can
   select a different archive for the same version, clearing the previous download.

HTTP is the platform's `Network`, as `fetch`'s, through `UpdaterHost`, which the engine gives `System`: no second HTTP
or TLS stack, and it works on iOS and Android, where `ureq` is not linked. These requests are not subject to the app's
`capabilities.network`: the app's code cannot choose where they go.

## OTA updates

OTA (over-the-air) updates: a release that only changes the app's TSX reaches installed apps, iOS and Android
included, as a signed package (`docs/dev/signed-packages.md`) instead of a new app; only a change to the runtime
needs a new app build. The user guide is `website/docs/ota-updates.md`. "OTA" is the docs' name for this; "hot
update" means the dev server's reload on save (`nsh run`) and is not used for it.

1. `nsh.json` `"updater": { "packages": { "roots": [<root.pub>] } }`: `nsh package` writes the roots and the shipped
   bundle's `build` into `nsh-updater.json` (`Config::packages`, `Config::build`).
2. `nsh update-manifest --package <file.nshpkg>` checks the package (its signature, the app's id, the roots) and
   writes `latest.json`'s `"package"`: `version`, `build`, `url`, `sha256` (of the file as downloaded, which may be
   compressed: not the package's identity, which `TrustStore` revokes by), `size`, `minRuntime`, and the
   header's `requires` / `parts` when the package has any (`PackageAsset`, the same shape as
   `nsh_package::Requirements`; absent means none, so older manifests read as before). `platforms` may be empty: a
   release can be a package alone. `--previous-package <old.nshpkg>` (repeatable) adds `deltas`: zstd patches from
   earlier packages (`nsh_updater::Delta`), whose `base` and `result` are the two packages' identities.
3. `checkForPackage` offers it when its build is newer than the running one (the running package's, else
   `Config::build`) and the host meets the entry's needs (`Config::check_package` with
   `UpdaterHost::host_profile`, the profile the engine's download verification uses; one `HostProfile::check` for
   the client, the launcher and any distribution service). A host always states what it offers: one that knows only
   its runtime passes `HostProfile::new(runtime)` (no nshm, no parts, the trait's default), so it is never offered an
   entry it would refuse to download. An unmet entry is not offered and the reason is logged; a manifest has one package
   entry, so there is no older one to fall back to. A `minRuntime` the runtime cannot read as a version is not met.
   `checkForExtension` filters the same way (`Config::check_extension`).
4. `downloadPackage` writes `<data dir>/<app id>/updates/next-<sha256>.nshpkg.part` (resuming an existing partial with
   HTTP `Range`), checks size and SHA-256, verifies it with the roots as the launcher will (`UpdaterHost::verify_package`,
   the engine's `updates::verify_download`: signature, certificate, revocations, app id, build, runtime, and the
   nshm and parts it needs against the engine's host profile; nothing accepted), then renames it to `next.nshpkg`. Transport and HTTP failures keep the part for the next call; a refused
   package (hash, size or verification failure) removes it. When the entry offers a patch from a package the device
   has, the patch downloads instead, is checked against the manifest and verified as a whole download; any failure
   downloads the whole package. `downloadExtension` does the same. Packages above a size bound, and a device on the
   shipped bundle, download whole.
5. The launchers (`nsh-{macos,linux,windows,ios}-app`, Android's `AppActivity` through `Native.load`) call
   `nsh_engine::updates::launch` / `package_to_run` with the platform's host profile (`host_profile()`, from the UI
   sets it serves). A `trying.nshpkg` left by the last launch crashed: it is
   deleted. A `next.nshpkg` that verifies, is the app's and newer than the shipped build is installed as
   `trying.nshpkg` (the bytes verified, in their raw encoding, so launches never decompress; on disk in full before
   they replace anything) and runs on trial ([`Bundle::trial`]); else `current.nshpkg` runs if it still verifies and is
   newer than the shipped build (a newer app removes it); else the shipped bundle. Every failure there is logged and
   runs the shipped bundle. A package whose nshm or parts this build does not offer is skipped but kept (a later
   app build may run it), as an incompatible extension is. Such a kept `next.nshpkg` is verified again, and its
   refusal logged, at every launch until a download replaces it or an app build meets it: a full hash on the startup
   path, accepted as `current.nshpkg` is hashed at every launch already.
   Only a refused package is deleted: one that cannot be read, or its assets written (a full disk), stays for the
   next launch. A launch that runs `current.nshpkg` accepts its build if the trust store does not have it.
   Extracted assets count only once `.complete` is in their directory: it is written last and deleted first
   (`remove_unpacked`). Unpacking that fails deletes nothing, as another process may be writing the same package.
   On desktops the app may run already, which the platform finds out only later (single instance, links, files). The
   first process holds `updates/lock` until it exits. A launch that does not get it and will hand over and exit
   (`hands_over`, from `app.json`) changes nothing and picks `current.nshpkg`; another instance of an app that runs
   several leaves a package on trial alone and otherwise chooses as above. A process that put a package on trial and
   then hands over without starting its engine puts it back as `next.nshpkg` (`Unstarted`). On Windows a restarted
   app waits for the process it replaces before it takes the lock.
6. The engine reports the trial: a fatal error (`AppError::is_fatal`) deletes `trying.nshpkg` (the next launch goes
   back), and so does a package whose requirements the engine's own UI sets do not meet, which runs no code (the
   launcher checked it against the profile of the same sets, so only an embedder running other sets gets there, and
   the engine's updater does not download it again); `TRIAL_PERIOD` (10 s) after the first frame, or the engine stopping before (the user quit), it is healthy:
   it becomes `current.nshpkg` and then its build is accepted in the trust store (`updates/trust`). Past the period the
   engine thread, on its own clock, hands the platform a main-thread task (`MountSink::run_on_main_thread`) whose
   answer (`Message::TrialHealthy`) tells the trial on the engine thread, so both threads must still run work. A
   process crash tells nothing, nor does an engine or a main thread that hangs (the task never runs), so the file
   stays and the next launch goes back.
7. With the updater enabled, `restartToPackage` rejects with `ERR_NSH_UPDATE_NOT_DOWNLOADED` if there is no
   `next.nshpkg`. With a package ready, it restarts as `Application.restart()` on the desktop. iOS and Android
   reject with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` and the package runs at the next cold start.

A package runs as the installed app: the shipped app's id (a package of another id is refused), URL schemes,
trusted paths and update configuration (`Bundle::updater_config`: `nsh/updater` reads the shipped
`nsh-updater.json`, never the package's), and its own declared capabilities granted at most what the shipped app
declares (`Policy::granted`). Its assets are its own (extracted to `updates/packages/<id>/<identity>/assets`, by the
package's identity, so a package compressed or not shares them; the other
packages' are removed at launch). `runningPackage()` is `Bundle::package`. `shellInfo()` is the installed app
(its shell): the shipped `nsh-updater.json`'s `version` and `build` (what `nsh package` also wrote as the iOS
`CFBundleShortVersionString` / `CFBundleVersion`), the runtime's crate version, and `UpdaterHost::runs_packages`.

## Decisions

- **The source comes from the package, not the caller.** Otherwise app code, or a plugin, could point the update at
  anything.
- **Channels are names, not URLs.** An app with a beta (or any opt-in) release needs its code to pick a second
  manifest at run time, which the user chooses in its settings. `"channels"` keeps the choice of *where* in the
  package: the code passes a name, `Config::channel` looks it up, and every channel needs HTTPS and `publicKey` as
  `url` does. Only the source changes, so the id, the signature and the newer-version check hold on every channel,
  and leaving one never downgrades. `checkForPackage` reads only the default source, unless the app opts in to
  runtime feeds (below).
- **Runtime feeds are an opt-in exception** (#3298). A build serving several self-hosted servers learns the feed
  at run time. `updater.source: "runtime"` lets `checkForUpdate({ url })` and `checkForPackage({ url })` name the
  manifest. `updater.packages.source` keeps its OTA-only scope. The packaged configuration supplies `publicKey`
  and any package roots. `Config::app_feed` and `Config::package_feed` share URL validation. Each check uses
  the manifest it selected and continues to compare the installed version or package build, respectively.
  With `allowHttp`, plain-HTTP assets stay on the manifest's origin. The built-in transport accepts redirects to
  HTTPS or loopback, and redirects between plain-HTTP URLs on the same origin (`updater_redirect_allowed` in
  `nsh-engine`). URLs with user info are refused
  when selecting a runtime feed. Packaged `github`, `url`, and `channels` retain their existing rules.
- **Extensions update by the packages' rules** (`extensions.md`). `checkForExtension(id, { url })` takes a feed only
  under `"extensions": { "source": "runtime" }` (`Config::extension_feed`); `Config::check_extension` wants the
  manifest's `id` to be the extension's and its package newer than the installed build
  (`UpdaterHost::installed_extensions`, the launcher's list). `downloadExtension` writes
  `updates/extensions/<id>/next.nshpkg` through the same part, retry and verify path as `downloadPackage`, verifying
  with `UpdaterHost::verify_extension` (the extension roots, the host and its API). The id is one path segment
  (`nsh_core::js::extension_of_chunk`), so it cannot name another directory.
- **A plugin cannot replace its host.** `Installation::current` needs the executable beside an `app.json` of the id and
  a `nsh-updater.json` with the same bytes the module read. A plugin's own configuration does not identify the host's
  installation. The host's packaged settings still decide which sources are allowed and which key verifies them.
- **Signing.** `SHA-256` in the manifest does not help if the host is compromised, since the manifest comes from the
  same place. A custom host therefore needs `publicKey`; GitHub may have one. The signature has its own context, so a
  signature over a manifest is not valid as anything else signed by a `nsh keygen` key, or the other way around.
- **`releases/latest/download/`, not the GitHub API.** No 60 requests per hour limit, and it skips drafts and
  prereleases. The archives' relative URLs resolve next to it, so they follow the newest release too: one published
  between a check and its download moves them to a release without those files. GitHub releases therefore write
  absolute URLs under the release's own `releases/download/<tag>/` (`nsh update-manifest --base-url`, which warns
  without it). The runtime does not chase redirects to find that base itself: it would need the host to report them,
  a second transport contract next to `UpdaterHost::get` and `set_updater_transport`.
- **Swapping.** Linux renames the whole directory, which keeps a user's own name for it. macOS keeps the `.app`
  directory and swaps its `Contents` (`swap_entries` at the bundle's top level), so the bundle stays the same file: a
  new directory at the same path left a pinned Dock tile bound to the old one, and the restarted app showed as a second
  Dock icon until it was quit. Only a bundle the update renames moves as a whole. Windows cannot rename a directory
  holding the running executable or an open file (such as a file-backed font), but can rename the files themselves:
  `swap_entries` swaps entry by entry (descending into in-use directories and evacuating removed ones), undoes on
  failure, and records any nested directories that kept leftovers in `.nsh-updater-leftovers` so the next
  `remove_leftovers` cleans only them without walking the whole installation. When a file opened without
  `FILE_SHARE_DELETE` (such as a local media file played by Media Foundation) refuses renaming while the app runs,
  `swap_entries` rolls back and queries Windows Restart Manager (`rstrtmgr`); `Staged::finish(&self)` returns
  `io::ErrorKind::ResourceBusy` and keeps the unpacked stage only when rollback succeeded and this process alone holds
  the lock, letting `installAndRestart` finish the stage in `run_at_exit` (retrying briefly for async handle release)
  after the windows and views have been dropped. Locks held by other processes or of unknown ownership fail immediately
  (keeping the app open and the downloaded archive on disk) and include the other process names in the error when
  Restart Manager reports them.
- **Restarting** is `Application.restart()`'s path, the one way an NSH app starts again: the app quits as the user's
  quit does (storage written, windows closed), and the new version starts only after this process has exited, so the
  two never run side by side. Everything that can refuse the new app (its id, its executable, its signature) is
  checked before the swap; after it the app is the new one, whether or not it starts.
- **Installing on quit** stages now and swaps at exit, rather than doing the whole install at exit: everything that can
  refuse the update (the archive, the id, the executable, `codesign`) refuses while the app can still say so, and
  quitting only renames, so it adds no visible delay. The swap runs in the runner after its run loop returns, not in a
  quit listener, which gets 200 ms while the main thread waits. It runs in the process still holding the old
  executable, as `installAndRestart`'s swap does: on Windows the entries in use are renamed aside and removed by the
  next run. A swap that fails at exit (the app moved meanwhile) leaves the app as it was, is logged, and does not keep
  the app from exiting; nothing is recorded for the next start, whose check offers the update again. Only a quit
  installs: a crash or a kill leaves the stage beside the app (`.nsh-updater-staged-<pid>.<seq>-<name>`), which
  `remove_leftovers` removes only once the owning process has exited (legacy `<pid>-<name>` stages are cleaned the
  same way). In Rust, a process may hold multiple `Staged` handles concurrently; `installOnQuit` keeps one exit hook,
  replacing the earlier staged update only after the newer stage succeeds (and keeping the earlier one if staging
  fails), while `installAndRestart` drops any staged exit hook before installing. A view embedded in another app never quits
  as an app, but has no installation either, so it cannot stage one.
- **macOS** checks the new app with `codesign --verify --deep --strict` and starts it with `open -n`. Whether Gatekeeper
  accepts it is the developer's signing and notarization.
- **No Cargo feature.** `zip`, `tar`, `semver` and `nsh-updater` add about 125 KB to a 51 MB Linux runner (`nm -S`), and
  `sha2`, `ed25519-dalek` and `flate2` are linked already. `nsh-updater` is not a dependency in WebAssembly, where
  `checkForUpdate` resolves `null`.
- **Rust apps** (`nsh.json` `"root"`) have no JS modules: they use `nsh-updater` directly and bring their own HTTP.
  After verifying the archive, they call `Installation::install`, then `nsh_core::element::desktop::restart()` as
  `installAndRestart` does, or `Installation::stage` and, when their app quits, `Staged::finish`.
- **Concurrent calls** are refused while a check, download or install is in progress. Downloads stream into a `.part`
  file keyed to the asset's manifest SHA-256 (`download-<sha256>.part`, `next-<sha256>.nshpkg.part`), guarded by a
  `<part>.lock` file lock across processes, and rename it into place only after verification, so an interrupted or
  failing retry cannot truncate a previously verified archive or package. `UpdaterHost::get(url, from, sink)` sends
  `Accept-Encoding: identity` (so byte offsets match the raw asset on every platform HTTP stack) and
  `Range: bytes=<offset>-` when resuming, following redirects hop-by-hop in `UpdaterOverNetwork` so `Range` survives
  cross-origin asset redirects (such as GitHub Releases). HTTPS can redirect to plain HTTP on loopback for local
  testing. If the server
  ignores `Range` (`200 OK`), returns `416` or a mismatched `Content-Range`, or the assembled file fails its hash after
  resuming, the updater discards the partial and falls back once to a fresh full download; stale `.part` files for
  earlier hashes are removed when a newer asset starts.
- **Packages run on trial, by file name.** Renaming `next.nshpkg` to `trying.nshpkg` marks the trial in one step, and
  a download during a trial writes `next.nshpkg` without touching the package that runs. Accepting only once healthy
  keeps the rollback floor (`TrustStore::accept_receipt`) at a build that ran.
- **Installed first, accepted second.** Between two writes the process can die or the disk fill up. Accepted first, the
  next launch would delete `trying.nshpkg` as never proven and refuse the older `current.nshpkg` as rolled back.
  Installed first, the worst left behind is a missing record, which the next launch writes.
- **A package is never wider than the app.** Its capabilities are granted at most the shipped app's, its id must be the
  shipped app's, and the update source and roots come from the shipped app, so a package cannot redirect later
  updates.
- **Public records** (`Config`, `Manifest`, `Asset`, `Available`, `Packages`, `PackageAsset`, `AvailablePackage`) are non-exhaustive and implement `Default`, so later
  fields do not require applications to change exhaustive struct literals.

## Limits

- iOS and Android Google Play (`.aab`) builds only check and report a link (`--link`): stores do not allow replacing
  the binary, and neither `.aab` bundles nor the embedded `nsh.aar` SDK declare `REQUEST_INSTALL_PACKAGES` or
  `UpdateApkProvider`. Direct Android `.apk` builds self-update via the system package installer; OTA packages of the
  app's code update on every native platform.
- Android does not support `installOnQuit` (the system package installer requires interactive confirmation) or zstd
  delta patches for signed APKs.
- No in-process reload into a downloaded package: it runs from the next start (`restartToPackage` on the desktop).
- Downgrades are refused by the version check; a signed manifest of an older version is therefore harmless.
