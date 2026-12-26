---
title: Packaging
description: Build installable TSX and Rust apps with nsh package for iOS devices, the iOS simulator, Android, macOS, Windows, Linux and the web, with app metadata, icons, signing and distribution outside the stores.
order: 10
group: publishing
---

# Packaging

`nsh package` turns an app into something you can install: a `.app` for the iOS simulator, a signed `.ipa` for iOS
devices, a signed `.apk` or `.aab` (Android App Bundle, for Google Play) for Android, a `.app` for macOS (signed
with `--sign`, unsigned without it), a directory and `.tar.gz` for Linux, a directory, `.zip` and installer (`<Name>-setup.exe`, with Inno Setup) for Windows, or a static site for the web. It needs no Xcode project and no Gradle.

The Android, Linux, Windows and web file and directory names are the same whatever machine packages them: the
app's name without what Windows forbids in file names (trailing dots and spaces dropped, a device name such as `NUL`
prefixed with `_`); the name as written stays the app's display name.

- **A Rust app** (`nsh.json` names its `"root"`) is packaged from its directory. `nsh` builds the target's runner in
  release mode with your crate compiled in and the root mounted, with no QuickJS: Cargo, the Rust target of the
  platform (`rustup target add …`), and for Android the NDK.
- **A TSX app** names its entry. Its release build (minified, compiled to QuickJS bytecode, exactly as
  `nsh build --release` builds it) goes next to the **prebuilt runtime** that ships with NSH, so it needs no Rust
  toolchain. An app with a crate of its own (`"rust"` without `"root"`) gets runners built with its crate.

```sh
# A Rust app, from its directory
nsh package --target ios-simulator --run     # build, install and launch in the simulator
nsh package --target android --run           # build, install and launch on a device or emulator
nsh package --target macos --run             # build and launch on this Mac
nsh package --target linux --run             # build and launch on this machine
nsh package --target windows --run           # build and launch on this machine
nsh package --target web --run               # build, serve on this machine and open in the browser
nsh package --target ios --sign "Apple Development: Jane Doe (ABCDE12345)" --profile Dev.mobileprovision

# A TSX app: the same with its entry
nsh package App.tsx --target ios-simulator --run
```

Output goes to `.nsh/out/` unless you pass `--out`. The sections below give each target's command for a Rust app; a
TSX app adds its entry (`nsh package App.tsx --target …`).

> [!NOTE]
> To put NSH *inside* an existing native app instead, see [Platforms](./platforms.md#embed-in-a-native-app), and for a
> GPUI or GPUI Kit app [GPUI](./gpui.md#embedding-in-a-gpui-app). To ship updates that apps download and verify, see
> [Signed packages](./signed-packages.md).

## App metadata: `nsh.json`

`nsh package` reads `nsh.json` in the app's directory (next to the entry file of a TSX app). `nsh init` writes one:

```json
{
  "name": "Gallery",
  "id": "com.example.gallery",
  "version": "1.0.0",
  "build": 1,
  "icon": "icon.png"
}
```

| Key | Type | Default | Used for |
|---|---|---|---|
| `name` | string | the entry's directory name | The display name under the icon (`CFBundleDisplayName`, Android `android:label`) and the output file name, so it is not empty, `.` or `..` and has no `/`, `\` or control character: `nsh.json` leaves out one that does and warns. |
| `localizedNames` | object | none | The display name in other languages, by language: `{ "zh-Hans": "示例", "zh-HK": "示例" }` ([below](#the-apps-name-in-other-languages)). `name` stays the name of every other language. |
| `id` | string | required | The bundle identifier / Android package name, in reverse-DNS form under a domain you own. It also names where the app keeps its [storage](../modules/nsh.md#storage), so each app has its own. `nsh package` and `nsh publish` warn about the `com.example.` placeholder. |
| `version` | string | `"1.0.0"` | The user-visible version (`CFBundleShortVersionString`, `versionName`). |
| `build` | number | `1` | The build number (`CFBundleVersion`, `versionCode`). Raise it for every release you upload. |
| `icon` | string \| object | none | An SVG, square PNG (ideally 1024×1024) or Apple `.icon`, relative to `nsh.json`, or one per platform ([Icons](#icons)). |

`nsh.json` also holds `rust` and `root` (the app's crates and its root component, [Building with Rust](./rust.md)),
`theme` and `appearance`, `tailwind` (see [Tailwind](./tailwind.md)), `capabilities` (see
[Sandbox and capabilities](./sandbox-and-capabilities.md)), `android` (`targetSdk`, `minSdk`, `screenOrientation`, `usesCleartextTraffic`, `allowBackup`, `extractNativeLibs`, `permissions`, `libraries`, `manifestPlaceholders`, `queries` and `application`, [below](#target-api-level)), `ios` and `macos` (the `Info.plist` keys and entitlements
of their packages, [below](#infoplist-keys-and-entitlements); `ios.extensions` and `macos.extensions`, [iOS app extensions](#app-extensions) and [macOS app extensions](#macos-app-extensions); `macos.activationPolicy`, a [menu bar app](./macos.md#menu-bar-apps)) and `updater`, which makes desktop packages update themselves
(see [App Updates](./app-updates.md)) and every native package take [OTA updates](./ota-updates.md); [Project structure](./project-structure.md#nshjson) lists
every key. A key or value NSH cannot read is reported as a warning and left out, so an app written for a newer NSH
still builds with an older one, and the warning catches a typo.

Every key above but `localizedNames` can be overridden on the command line, which is handy in CI:

```sh
nsh package --target android --app-version 1.4.0 --build 42
```

### The app's name in other languages

`localizedNames` gives the name under the app's icon in other languages, by language. The system shows the name of the
user's language, and `name` to users of every other language:

```json
{
  "name": "Example",
  "localizedNames": {
    "zh-Hans": "示例",
    "zh-Hant": "示例",
    "zh-HK": "示例（香港）"
  }
}
```

Languages are named as Xcode names them, as in [`infoPlistStrings`](#infoplist-text-in-other-languages): a language,
then a script or a region if needed, joined with `-` (`ja`, `zh-Hans`, `zh-Hant`, `zh-HK`, `pt-BR`). Each package
writes them in its platform's own form:

| Platform | Where the name goes | `zh-Hans` / `zh-Hant` / `zh-HK` / `pt-BR` |
|---|---|---|
| iOS, macOS | `<language>.lproj/InfoPlist.strings`: `CFBundleDisplayName` and `CFBundleName` | `zh-Hans.lproj` / `zh-Hant.lproj` / `zh-HK.lproj` / `pt-BR.lproj` |
| Android | `android:label="@string/nsh_app_name"`, the name in each language's `res/values-<qualifier>/` | `values-b+zh+Hans` / `values-b+zh+Hant` / `values-zh-rHK` / `values-pt-rBR` |
| Linux | the `.desktop` entry's `Name[<locale>]` and the AppStream metainfo's `<name xml:lang>` | `zh_CN` / `zh_TW` / `zh_HK` / `pt_BR` |

- **Scripts and regions** match as each system matches them: on Apple systems and Android 7+, a user of `zh-CN` gets
  the `zh-Hans` name and users of `zh-TW` and `zh-HK` the `zh-Hant` one, unless a name of their own region is given.
  Linux names a language by its locale (`lang_COUNTRY`): a Chinese script stands for the regions that write it
  (`zh-Hans` is `zh_CN` and `zh_SG`, `zh-Hant` `zh_TW`, `zh_HK` and `zh_MO`) unless one of them has a name of its own,
  Latin and Cyrillic are modifiers (`sr-Latn` is `sr@latin`), and a language with another script or a numeric region
  (`es-419`) keeps `name` there.
- **iOS and macOS** take the names as `infoPlistStrings`' `CFBundleDisplayName` and `CFBundleName`, so a language
  with a name is declared to the system (`CFBundleLocalizations`), as one with `infoPlistStrings` is. A translation of
  either key in `ios.infoPlistStrings` or `macos.infoPlistStrings` wins over the language's name.
- **Windows and the web** show `name`.
- **An entry NSH cannot use**, a language spelled another way (`zh_TW`, `zh-hans`) or an empty name or one of several
  lines, is reported as a warning and left out.
- **`--name`** replaces `name` only: the other languages keep their names from `nsh.json`. A white-label app that
  builds one package per brand writes each brand's `name` and `localizedNames` into `nsh.json` before packaging.

## Options

| Flag | Description |
|---|---|
| `--target <ios \| ios-simulator \| android \| macos \| linux \| windows \| web>` | What to build for (required). |
| `-o, --out <dir>` | Output directory. Default `.nsh/out`. |
| `--name <name>` | Display name. |
| `--id <id>` | Bundle identifier, such as `com.example.app`. |
| `--app-version <version>` | Version, such as `1.2.0`. |
| `--build <n>` | Build number. |
| `--icon <icon>` | App icon: an SVG, square PNG (ideally 1024×1024) or Apple `.icon`. |
| `--sign <identity>` | iOS and macOS: the code signing identity (for iOS devices, or macOS packages with Hardened Runtime and a secure timestamp). |
| `--profile <file>` | iOS: the provisioning profile for devices (`.mobileprovision`). Repeat it to give each [app extension](#app-extensions) its own. macOS: the app's profile (`.provisionprofile`), embedded and granting the entitlements only a profile can; a Mac App Store profile for `--format pkg`. |
| `--installer-sign <identity>` | macOS `--format pkg`: the identity that signs the installer package (`3rd Party Mac Developer Installer: …`), see [The Mac App Store](#the-mac-app-store). |
| `--keystore <file>` | Android: a release keystore (default: the debug key). |
| `--key-alias <alias>` | Android: the key alias in the keystore. |
| `--keystore-password <password>` | Android: the keystore password; also read from `NSH_KEYSTORE_PASSWORD`. |
| `--abi <abi>` | Android: the ABIs of the APK, repeated or separated by commas (default: `arm64-v8a` and `armeabi-v7a`). |
| `--format <apk \| aab>` | Android: an APK (default), installed directly, or an Android App Bundle for Google Play ([below](#google-play-app-bundles)). |
| `--arch <arm64 \| x86_64 \| universal>` | macOS: the processors the app runs on: Apple silicon, Intel, or both in one universal executable ([below](#macos)). Default: this Mac's. |
| `--run` | Install and launch afterwards: in the iOS simulator, or on the Android device or emulator `adb` sees; macOS, Linux and Windows apps are launched on this machine; a web site is served on this machine and opened in the browser. Not for `--target ios`. |
| `--asset-url <URL>` | Web: the http(s) URL the site's files are served from, a CDN, as the page names them; `index.html` and `manifest.webmanifest` stay at the page's address (named relatively, as without the flag), and the CDN answers with `Access-Control-Allow-Origin`. Default: next to the page, named relatively. `--run` serves the site from this machine as it is, so it goes without it. |

## iOS simulator

```sh
nsh package --target ios-simulator --run
```

Writes `.nsh/out/<Name>.app`, signed ad hoc (the simulator needs a signature but no identity). With `--run` it boots a
simulator if none is running, installs the app and launches it. Requires Xcode.

## iOS devices

```sh
nsh package --target ios \
  --sign "Apple Distribution: Example Inc (ABCDE12345)" \
  --profile AppStore.mobileprovision
```

Writes `.nsh/out/<Name>.ipa`, ready for TestFlight, App Store upload tools or direct installation (depending on the
profile). What happens:

- The executable is checked for an `arm64` slice. `UIRequiredDeviceCapabilities` defaults to `["arm64"]`;
  `ios.infoPlist` can replace this list. Xcode and SDK build metadata is read from the active Xcode toolchain
  and written into `Info.plist` before signing.
- The provisioning profile is copied into the app as `embedded.mobileprovision`.
- The entitlements come from the profile, with the app's own from `nsh.json` `ios.entitlements` checked against it
  ([below](#infoplist-keys-and-entitlements)). NSH checks that the profile's application identifier covers the app's `id`
  (wildcard profiles such as `TEAMID.*` or `TEAMID.com.example.*` work) and stops with an error otherwise.
- The app's extensions, if any, are signed first, each with its own profile ([App extensions](#app-extensions)).
- The app is signed with `codesign` using the identity, then zipped into an `.ipa` (`Payload/<Name>.app`).

Find your identities with:

```sh
security find-identity -v -p codesigning
```

Without `--sign` and `--profile`, NSH writes an unsigned `.nsh/out/<Name>.app` and tells you so; it cannot be installed on a
device as it is.

The app supports iPhone and iPad, portrait and landscape (portrait upside down on iPad only), and needs iOS 15.0 or
newer, or the later version it names ([Minimum system version](#minimum-system-version)).

### App extensions

Widgets, Live Activities, notification service extensions and other app extensions are bundles of their own
(`.appex`) that iOS finds in the app's `PlugIns/` folder. Build them with Xcode or `swiftc`, then list them under
`ios.extensions` in the app's `nsh.json`, relative to `nsh.json`, as `android.libraries` lists Java libraries:

```json
{
  "ios": {
    "extensions": [
      {
        "path": "ios/build/iphoneos/Widget.appex",
        "simulatorPath": "ios/build/iphonesimulator/Widget.appex",
        "entitlements": { "com.apple.security.application-groups": ["group.com.example.app"] }
      }
    ]
  }
}
```

| Key | Meaning |
|---|---|
| `path` | The extension built for devices. |
| `simulatorPath` | The extension built for the simulator. Without it, simulator packages carry `path` when it is built for the simulator and leave the extension out (with a warning) when it is not. |
| `entitlements` | The extension's entitlements, as `ios.entitlements` are the app's ([below](#infoplist-keys-and-entitlements)). |

Each package copies the extensions into `PlugIns/` and gives them the app's `version` and `build`: an extension's
version should match its app's (App Store Connect flags a mismatch). An extension's identifier must start with the app's (`com.example.app.Widget` for
`com.example.app`). The simulator package signs them ad hoc; the device package signs each one with the profile for its
identifier, which it carries as `embedded.mobileprovision`, before it signs the app. `nsh run --target ios` carries them
too, under their own identifiers: the simulator's development host runs as the app, under its `id`.  Pass one `--profile` for the app
and one for each extension; a profile that names a bundle's identifier is taken before a wildcard that covers it:

```sh
nsh package --target ios \
  --sign "Apple Distribution: Example Inc (ABCDE12345)" \
  --profile AppStore.mobileprovision \
  --profile AppStoreWidget.mobileprovision
```

Code the app and an extension share, such as a Live Activity's attributes, is built into each of them. They share
data through an app group, which both list in their entitlements. An app that starts Live Activities also declares
`NSSupportsLiveActivities` in its own `Info.plist`, through `ios.infoPlist`:

```json
{
  "ios": { "infoPlist": { "NSSupportsLiveActivities": true } }
}
```

## Android

```sh
nsh package --target android --run
```

Writes `.nsh/out/<Name>.apk`. The APK is assembled directly with the SDK's build tools (`aapt2`, `zipalign`, `apksigner`),
without Gradle. Requirements:

- The Android SDK, found through `ANDROID_HOME` (or `ANDROID_SDK_ROOT`, or `~/Library/Android/sdk`), with build tools
  and the `platforms;android-36` package (that of the level the app targets). NSH tells you the `sdkmanager` command when one is missing.
- A JDK, to create the debug keystore the first time and to build the [Java libraries](#java-code) an app lists.
- For a Rust app, the Android NDK (`sdkmanager "ndk;<version>"`, or `ANDROID_NDK_HOME`), which builds its
  `libnsh.so`.

The app targets API 36 (`targetSdkVersion`, what Google Play requires of new apps and updates) unless `nsh.json` names another level, and
needs API 26 (Android 8) or newer, or the later level it names ([Minimum API level](#minimum-api-level)). It contains
native code for the ABIs of phones,
`arm64-v8a` and `armeabi-v7a`; with `--run`, also the device's, such as an emulator's `x86_64`. `--abi` picks them
yourself, for example `--abi arm64-v8a` for 64-bit phones only, the smallest APK:

```sh
nsh package --target android --abi arm64-v8a
```

Each ABI carries its own copy of the native runtime, so an APK with two is about twice the size of one. The APK
compresses its native libraries, which Android extracts when it installs the app: a download about the size of a
desktop app's zipped package for each ABI. An app on Google Play goes up as an App Bundle (`--format aab`), which
keeps them uncompressed: Google Play compresses the download itself and builds each device an APK of its own ABI
alone. Set `android.extractNativeLibs` to override either default ([Native library extraction](#native-library-extraction)).

### Signing for release

Without `--keystore`, the APK is signed with the standard debug key (`~/.android/debug.keystore`, created if missing),
and NSH warns that it is not for store releases. For a release, create a keystore once and pass it:

```sh
keytool -genkeypair -v -keystore release.jks -alias upload -keyalg RSA -keysize 2048 -validity 10000

NSH_KEYSTORE_PASSWORD=… nsh package --target android \
  --keystore release.jks --key-alias upload
```

Prefer the environment variable over `--keystore-password` so the password does not end up in your shell history.

### Target API level

`android.targetSdk` in `nsh.json` sets the API level the app targets (default 36, at least 28). The app also compiles
against that level, so the SDK needs its platform (`sdkmanager "platforms;android-36"`). An app distributed outside
Google Play and not yet ready for Android 16's changes can keep an earlier level (Google Play takes no new app or update
that targets less than API 36):

```json
{
  "android": { "targetSdk": 35 }
}
```

What targeting API 36 changes for an NSH app: on screens at least 600 dp wide (tablets, foldables unfolded), Android
ignores `screenOrientation` and lets the app fill the window in any orientation ([Screen orientation](#screen-orientation)).
The back gesture and key already reach the app as Android 13's back callbacks, and the app already draws edge to edge,
as API 35 asked.

An app that targets less than API 33 gets the back gesture as a press of the back key, without the predictive back
animation.

### Minimum API level

Android packages run on API 26 (Android 8) or later, the level NSH's runtime runs on. An app whose
[Java libraries](#java-code) need a later Android raises its minimum with `android.minSdk` (`minSdkVersion`):

```json
{
  "android": { "minSdk": 28 }
}
```

The value is an API level from 26 up to the level the app targets (`android.targetSdk`); a lower or a higher one is an
error that names the bounds. The package declares it, so the app does not install on older devices, and its Java
libraries may need up to that level: their dex is built for it. `nsh run --target android` installs the development
host with the same minimum. The runtime and the app's Rust code are built for API 26, which runs on every later level.

### Screen orientation

Android lets the system choose the screen orientation by default. Set `android.screenOrientation` to declare
[`android:screenOrientation`](https://developer.android.com/guide/topics/manifest/activity-element#screen) on the app's
main `<activity>`:

```json
{
  "android": { "screenOrientation": "sensorLandscape" }
}
```

The value must be one of Android's `<activity android:screenOrientation>` names, such as `landscape`, `portrait`,
`sensorLandscape`, `sensorPortrait`, `reverseLandscape`, `reversePortrait`, `userLandscape`, `userPortrait`, `sensor`,
`fullSensor`, `nosensor`, `user`, `fullUser`, or `locked` (`unspecified` and `behind` are also accepted, though omitting
the key already gives Android's default behavior). Any other string is an error that lists the allowed values.

On screens at least 600 dp wide, Android 16 ignores it for apps that target API 36 (the default), so a tablet or an
unfolded foldable shows the app in any orientation: lay its pages out for both.

Leave the key out to omit the attribute and keep Android's default behavior. `nsh run --target android` applies the same
setting to the development host. A page's [`supportedOrientations`](../elements/nav-stack.md#navpage-props) still
overrides the activity's orientation while that page is shown and restores it on exit.

### Plain HTTP

Packaged apps make requests over HTTPS. For servers without TLS, such as one on the local network,
`android.usesCleartextTraffic` lets the app make plain `http://` requests as well
([`android:usesCleartextTraffic`](https://developer.android.com/guide/topics/manifest/application-element#usesCleartextTraffic)):

```json
{
  "android": { "usesCleartextTraffic": true }
}
```

`nsh run --target android` follows this setting too. By default, the development host allows plain HTTP only to
`127.0.0.1` for the dev server. Set `android.usesCleartextTraffic` to `true` to allow plain HTTP to other hosts in
development as well.

### Backups

Android puts an app's private data in cloud backups and moves it to a new device by default. An app that keeps
sensitive data, such as a sign-in, can set `android.allowBackup` to `false` to keep its data on the device:

```json
{
  "android": { "allowBackup": false }
}
```

The manifest then declares [`android:allowBackup="false"`](https://developer.android.com/guide/topics/manifest/application-element#allowbackup),
which keeps the data out of cloud backups and `adb backup`. On Android 12 and later some devices move an app's data to
a new device whatever that attribute says, so an app that targets Android 12 or later (`targetSdk` 31 and up) also gets
[data extraction rules](https://developer.android.com/identity/data/autobackup) that leave
all of its data out of both cloud backups and device-to-device transfers. The default, `true`, is Android's own
behavior.

### Native library extraction

By default, NSH compresses native libraries in release APKs (`android:extractNativeLibs="true"`). Android extracts them
to disk when it installs the app, which keeps the APK download small. Development APKs (`nsh run --target android`) and
App Bundles (`--format aab`) store native libraries uncompressed (`android:extractNativeLibs="false"`), so Android maps
them directly from the APK.

Some apps bundle native executables or helper binaries under `lib/<abi>/` and launch them from `nativeLibraryDir`. Those
files must exist on disk after installation, including in development builds and App Bundles. Set
`android.extractNativeLibs` to `true` in `nsh.json` to extract native libraries in every build format:

```json
{
  "android": { "extractNativeLibs": true }
}
```

When set to `true`, NSH writes [`android:extractNativeLibs="true"`](https://developer.android.com/guide/topics/manifest/application-element#extractNativeLibs)
and compresses `.so` files in development APKs, release APKs and App Bundles. In App Bundles, NSH also disables
`uncompress_native_libraries` in `BundleConfig.pb` so Google Play preserves extraction in generated split APKs. Because
Android keeps both the compressed APK and the extracted copy on disk and Google Play can no longer diff stored libraries
between releases, setting `true` increases installed size and Play update downloads for App Bundles — enable it only
when the app requires extracted files in `nativeLibraryDir`.

Set `android.extractNativeLibs` to `false` to keep `.so` files stored uncompressed with 16 KB alignment in release APKs
too. Leave the key unset to keep NSH's per-format defaults. `nsh test --target android` uses a shared test host and
ignores per-app `android.extractNativeLibs`.

### Permissions

The manifest declares the permissions NSH's own features need: `INTERNET`, `ACCESS_NETWORK_STATE` for
[`network()`](./device-and-environment.md#the-network), `POST_NOTIFICATIONS` for
[notifications](./sandbox-and-capabilities.md#notifications), `RECORD_AUDIO` and `CAMERA` for a web view's `media`,
and the signature permission `<package>.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION` (androidx's name) that keeps the
receivers registered at run time to the app before Android 13. `android.permissions` adds
others, for code of the app or an extension that calls Android itself: a bare name is one of Android's
(`android.permission.<NAME>`), a dotted one is written as it is.

```json
{
  "android": {
    "permissions": [
      "ACCESS_WIFI_STATE",
      "com.example.permission.READ_ORDERS",
      { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation" },
      { "name": "ACCESS_FINE_LOCATION", "maxSdkVersion": 30 }
    ]
  }
}
```

An entry may be a string or an object with `name` and optional `<uses-permission>` attributes: `maxSdkVersion`
(`android:maxSdkVersion`, a positive API level integer) and `usesPermissionFlags` (`android:usesPermissionFlags`, such as
`"neverForLocation"`; NSH checks the flag token syntax, and `aapt2` validates the flag names against the target Android
SDK when building). An entry in `nsh.json` takes precedence over crates and AAR libraries for that permission name
(settling any `usesPermissionFlags` clash between them), while NSH's own built-in permissions (`INTERNET`,
`ACCESS_NETWORK_STATE`, and when enabled `POST_NOTIFICATIONS`, `RECORD_AUDIO` and `CAMERA`) always stay unconditional.
A normal permission such as `ACCESS_WIFI_STATE` is granted when the app is installed. A runtime permission
(`ACCESS_FINE_LOCATION`, say) is only declared: the app's own code still asks the user for it. `nsh run --target android`
declares the same extra permissions as the packaged app.

### Hardware features

Google Play takes some permissions for a need of the hardware behind them: an app that declares `CAMERA` is offered only
to devices with a camera that focuses by itself, unless its manifest says both are optional. `android.features` declares what the app
uses (`<uses-feature>`), by its full name:

```json
{
  "android": {
    "permissions": ["CAMERA"],
    "features": [
      { "name": "android.hardware.camera", "required": false },
      { "name": "android.hardware.camera.autofocus", "required": false },
      "android.hardware.nfc"
    ]
  }
}
```

A string, or an object without `required`, is a feature the app requires: Google Play offers the app only to devices
that have it. With `"required": false` the app is offered to devices without it as well, and its code asks whether
the feature is there. Android's documentation lists the
[features each permission stands for](https://developer.android.com/guide/topics/manifest/uses-feature-element#permissions).
The app's crates and Java libraries declare theirs too: a feature is required when one of them requires it, and the
app's own entry in `nsh.json` settles it either way.

### Java code

Rust reaches most Android APIs through JNI, but some take a class the app defines (a listener, a callback, a
`PrintDocumentAdapter`), and some SDKs come as Java libraries. `android.libraries` in the app's `nsh.json` lists jar,
Android library (`.aar`) and dex files, relative to `nsh.json`. An nshm lists its own in its `Cargo.toml`
([What the packaged app needs](./nshm.md#what-the-packaged-app-needs)), so the apps that use it list nothing:

```json
{
  "android": { "libraries": ["android/libs/vendor-sdk.jar", "java/out/glue.jar"] }
}
```

The package turns the jars into dex with the SDK's `d8` and carries their classes after NSH's runtime, where the
app's class loader finds them. The files a jar carries besides its classes (`META-INF/services/...` for
`ServiceLoader`, for one) go to the root of the package; those under `assets/` are the package's assets, as Android's
Gradle plugin makes them. A dex file goes in as it is, without `d8`, so a class it defines again besides a jar is not found
when packaging. A file listed twice, or by two
crates, goes in once; a class that two different files define stops the build, naming both files. An app that lists
no libraries is packaged as before, without `d8`.

If a library uses Java records and `d8` needs to adapt them for your minimum Android version, use SDK Build Tools
whose `d8 --help` lists both `--globals-output` and `--globals`. NSH includes the shared class the records need.

The libraries are local files: NSH does not download them or resolve Maven dependencies, so list the libraries an SDK
depends on as well. The third-party tool [nsh-maven](https://github.com/SuperNSH/maven) resolves a library from Maven
repositories with what it depends on (`nsh-maven add com.google.firebase:firebase-messaging:26.0.1`), downloads the
files into the app and lists them here; with `--crate` it lists them in an nshm crate's `Cargo.toml`.

An Android library (`.aar`) brings more than its classes, which go the jars' way: its native libraries
(`jni/<abi>/*.so`) go in for the ABIs the package has, stored like NSH's own; its assets join the app's
own; its resources (`res/`) join the package's, and its code reads them through its `R` class as it was built to; and
its manifest's permissions, features, `<queries>` and components join the app's manifest, its relative class
names (`.PushService`) completed with its package and `${applicationId}` filled in with the app's. Components that
several libraries declare under one name (a startup provider each adds an initializer to) become one. Other
placeholders in its manifest, or in a crate's `android.application`, take their values from
`android.manifestPlaceholders`, which only the app's `nsh.json` sets: they are the app's, such as a service's key. The shared development host that
`nsh test --target android` installs reads no app's `nsh.json`, so it leaves them empty, with a warning.

```json
{
  "android": {
    "libraries": ["android/libs/push-sdk-5.2.0.aar"],
    "manifestPlaceholders": { "PUSH_APP_KEY": "…" }
  }
}
```

Each library goes in once, as its manifest's package names it: the same file from two crates goes in once, two
versions of one library stop the build naming both, and the version the app lists in its own `nsh.json` is the one the
package takes. The package also stops, naming the library, when it needs what an NSH app does not have: a minimum API
level above `android.minSdk` (26 unless the app raises it), a newer platform than `android.targetSdk`, an `Application` class of its own, a manifest merge rule
(`tools:node="remove"`, `tools:replace`), native libraries that leave out an ABI the package has, or resources
without the `R.txt` Android's build writes next to them.

Resources share one namespace, as in any Android app. When several define a resource of one name for one configuration
(density, night mode, language...), the package's own win (`android/res/`), then the libraries the app's `nsh.json`
lists, an earlier one over a later one, then its crates' libraries, the crate whose name sorts first over the others.
A style is taken whole from the one that wins, not item by item. What NSH makes for the package (its icon, launch
screen and notification sounds) is the package's in every configuration: a library's resources of those names are left
out, with a warning. A library's `R.txt` also lists the resources of the libraries it was built with; those no library
listed defines are left out of its `R` class, with one note. A library's code that reads such a resource stops the
build, naming the library, the class and the resource: list the library that has it.

Compile your own Java sources against the platform's `android.jar` into a jar:

```sh
javac --release 11 -classpath "$ANDROID_HOME/platforms/android-35/android.jar" -d java/classes java/src/*.java
jar cf java/out/glue.jar -C java/classes .
```

A thread Rust started finds only the system's classes through JNI's `FindClass`; load the app's classes from the
activity's class loader (`Context.getClassLoader()`) there.

An NSH app has no `Application` class of its own, so an SDK that must be initialized from one, or must be its
subclass, cannot be used. An SDK that starts with the app is initialized by a content provider, which its AAR declares
itself, or which an nshm declares in its `android.application`:

```toml
[package.metadata.nsh.features.push.android]
libraries = ["android/libs/push-sdk.jar", "android/libs/push-glue.jar"]
application = ['<provider android:name="com.example.push.Init" android:authorities="${applicationId}.push-init" android:exported="false"/>']
```

`nsh run --target android` carries the libraries too: a TSX app's in its development host, a Rust app's in the package
it builds. For a TSX app, the development host uses the Android package name derived from the app's `id`.

### Components and queries

A class the system starts (a `<service>`, a `<receiver>`, a `<provider>`) works only once the manifest declares it, and
an SDK may need `<meta-data>`, or `<queries>` entries to see other apps. `android.application` adds elements of the
manifest's `<application>`: `<service>`, `<receiver>`, `<provider>`, `<activity>` and `<meta-data>`. `android.queries`
adds `<intent>`, `<package>` and `<provider>` elements of its `<queries>`. Each entry is one element, written out whole;
`${applicationId}` in it becomes the app's package, another `${name}` the value `android.manifestPlaceholders` gives it.
An entry that is not one such element, carries `tools:` attributes (those are for libraries' manifests) or takes a name
NSH declares itself (its `com.longbridge.nsh.*` classes and meta-data, the `${applicationId}.files` authority of its
file provider) is left out with a warning:

```json
{
  "android": {
    "libraries": ["java/out/classes.dex"],
    "application": [
      "<receiver android:name=\"com.example.orders.SyncReceiver\" android:exported=\"false\"/>",
      "<provider android:name=\"com.example.orders.Files\" android:authorities=\"${applicationId}.orders\" android:exported=\"false\"/>"
    ],
    "queries": ["<package android:name=\"com.example.wallet\"/>"]
  }
}
```

The crates the app links add theirs the same way ([What the packaged app needs](./nshm.md#what-the-packaged-app-needs)),
after the app's. When the app has Android libraries (`.aar`), these entries are merged with what the libraries declare:
one of the same name as a library's (`<meta-data>` for a provider a library declares) joins it. `<application>`'s own
attributes stay NSH's. `nsh run --target android` includes the app's entries and its crates' entries.
The shared host for `nsh test --target android` takes only the crates' entries.

### Google Play: App Bundles

Google Play takes Android App Bundles, not APKs. `--format aab` writes `.nsh/out/<Name>.aab` instead of the APK, from
the same app, without Gradle or bundletool; Google Play builds from it the APKs each device installs (one per ABI). The
bundle is signed with `jarsigner` from the JDK, with the same `--keystore` options: that key is the upload key you
register in Play App Signing.

```sh
NSH_KEYSTORE_PASSWORD=… nsh package --target android --format aab \
  --keystore release.jks --key-alias upload
```

`--run` installs APKs, so it does not take `--format aab`; to try a bundle on a device, use
[bundletool](https://github.com/google/bundletool) (`build-apks`, then `install-apks`).

## macOS

```sh
nsh package --target macos --run
```

Writes `.nsh/out/<Name>.app`: the executable in `Contents/MacOS/`, and `nsh/assets/…`, `nsh/app.json` (the window
title, the app's appearance, its activation policy and nsh.json's window options) and a TSX app's `nsh/bundle.nshc` in
`Contents/Resources/`. Without `--sign`, the app is left unsigned, as an iOS package is, for a pipeline that signs it
elsewhere ([Unsigned packages](#unsigned-packages)); `--sign -` signs it ad hoc, enough to run it on this Mac. It needs
macOS 14 or later, or the later version it
names ([Minimum system version](#minimum-system-version)). See [macOS](./macos.md#packaging).

To sign the app for distribution, pass `--sign <identity>` (such as `"Developer ID Application: …"` or
`"Apple Development: …"`):

```sh
nsh package --target macos --sign "Developer ID Application: Example Inc (ABCDE12345)"
```

When signed with a certificate, NSH enables Hardened Runtime (`--options runtime`) and a secure timestamp
(`--timestamp`) as notarization requires, signs any embedded extensions and their nested frameworks/libraries inside-out
first, signs the `.app`, and verifies the result with `codesign --verify --deep --strict`.

### Unsigned packages

Without `--sign`, `nsh package --target macos` assembles the `.app` and stops there: no `codesign`, no signature check
and no update archive. It suits a build host without signing keys whose `.app` a signing host signs afterwards:

- The app's `macos.entitlements` are written next to it as `.nsh/out/<executable>.entitlements` (the name without
  spaces or punctuation), and each extension's as `<extension id>.entitlements`, for that signing.
- The executable keeps the linker's ad hoc signature, so the unsigned `.app` still opens on the Mac that built it.
- [App Updates](./app-updates.md) needs an archive of the signed app: an installed app would otherwise update itself to
  a bundle macOS does not trust. After signing, archive it as `nsh package` names it (`tar -czf
  <Name>-<version>-<platform>.tar.gz <Name>.app`, the names `nsh package` prints).

```sh
nsh package --target macos -o build          # build host: build/Notes.app, unsigned
codesign --force --options runtime --timestamp --sign "Developer ID Application: …" \
  --entitlements build/Notes.entitlements build/Notes.app
```

Sign any `Contents/PlugIns/` extensions, with their entitlements, before the app. `--sign -` signs ad hoc and makes the
update archive.

The app runs on this Mac's processor. `--arch` picks another: `x86_64` for Intel Macs, `arm64` for Apple silicon, or
`universal` for both in one executable. A runner for another processor needs its Rust target:

```sh
rustup target add x86_64-apple-darwin
nsh package --target macos --arch universal
```

### macOS app extensions

Prebuilt macOS app extensions (`.appex` bundles built with Xcode or `swiftc`) can be listed under `macos.extensions` in
the app's `nsh.json`, relative to `nsh.json`:

```json
{
  "macos": {
    "extensions": [
      {
        "path": "macos/build/Share.appex",
        "entitlements": {
          "com.apple.security.app-sandbox": true,
          "com.apple.security.application-groups": ["TEAM123456.com.example.app"]
        }
      }
    ]
  }
}
```

| Key | Meaning |
|---|---|
| `path` | The macOS `.appex` bundle directory, containing `Contents/Info.plist` and `Contents/MacOS/<executable>`. |
| `entitlements` | The extension's entitlements, as `macos.entitlements` are the app's ([below](#infoplist-keys-and-entitlements)). |

Each package copies the extensions into `Contents/PlugIns/` and syncs their `CFBundleShortVersionString` and
`CFBundleVersion` to match the app's `version` and `build`. Each extension's bundle identifier must start with the app's
(`<app_id>.`), and when `CFBundleSupportedPlatforms` is present it must include `MacOSX`. Before signing the `.app`,
NSH signs each extension inside-out — nested `.framework` and `.dylib` items in `Contents/Frameworks/` first (with no
entitlements), then the `.appex` with its own entitlements — using the package's signing identity (`--sign`; an unsigned package leaves them unsigned).

### Sign, notarize and distribute

A Mac app is distributed outside the Mac App Store as a signed and notarized `.app`, downloaded from your site or a
GitHub Release. `nsh package --target macos --sign …` builds the app and signs it with your Developer ID;
notarization, stapling and uploading are done with Apple's command line tools and your release host.
[App Updates](./app-updates.md) then keeps installed copies up to date.

For the Mac App Store, `nsh package --target macos --format pkg` builds a sandboxed app and its signed installer
package instead ([The Mac App Store](#the-mac-app-store)).

#### Before the first release

Once per developer account:

1. **Join the Apple Developer Program.**
2. **Create a Developer ID Application certificate** (Certificates, Identifiers & Profiles → Certificates; only the
   account holder can create one) and install it in the login keychain of the Mac (or CI runner) that packages the
   app. `security find-identity -v -p codesigning` lists it as
   `Developer ID Application: Example Inc (ABCDE12345)`.
3. **Set up notarization credentials** for `notarytool`, stored once in the keychain under a profile name. With an App
   Store Connect team API key (the same kind [iOS uploads](./publish.md#before-the-first-release) use):

   ```sh
   xcrun notarytool store-credentials notes-notary \
     --key /secure/AuthKey_ABC123DEFG.p8 --key-id ABC123DEFG --issuer 69a6de70-0000-0000-0000-000000000000
   ```

   or with an Apple ID and an app-specific password: `xcrun notarytool store-credentials notes-notary --apple-id
   you@example.com --team-id ABCDE12345`.

#### Configure the app

| Key | In the build | Notes |
|---|---|---|
| `id` | `CFBundleIdentifier` | Also the app's [storage](../modules/nsh.md#storage) location; keep it stable. |
| `name` | The `.app` name and `CFBundleName` | |
| `version`, `build` | `CFBundleShortVersionString`, `CFBundleVersion` | `version` must be semver and grow for [self-updates](./app-updates.md). |
| `icon` (or `icon.macos`) | `AppIcon.icns`, or `Assets.car` and an `.icns` for Icon Composer | macOS artwork sits inset on a transparent canvas ([Icons](./packaging.md#icons)). |
| `macos.infoPlist` | `Info.plist` keys | Usage descriptions and other keys ([Info.plist keys](./packaging.md#infoplist-keys-and-entitlements)). |
| `macos.entitlements` | The app's entitlements | Signed into the app with Hardened Runtime; add the exceptions it needs, such as camera access. |
| `LSMinimumSystemVersion` in `macos.infoPlist` | The lowest macOS that opens the app | Default macOS 14 ([Minimum system version](./packaging.md#minimum-system-version)). |
| `macos.extensions` | `Contents/PlugIns/` | Prebuilt `.appex` bundles, signed inside-out ([macOS app extensions](./packaging.md#macos-app-extensions)). |

#### Build and sign

```sh
nsh package --target macos --arch universal \
  --sign "Developer ID Application: Example Inc (ABCDE12345)"
```

This writes `.nsh/out/<Name>.app`. With a certificate, NSH signs nested frameworks and extensions first, then the app,
with Hardened Runtime (`--options runtime`) and a secure timestamp (`--timestamp`) as notarization requires, and
verifies the result with `codesign --verify --deep --strict`. `--arch universal` runs on both Apple silicon and Intel
Macs (it needs `rustup target add x86_64-apple-darwin` for a Rust app); leave it out for this Mac's processor only.
Without `--sign` the app is unsigned, and `--sign -` signs it ad hoc: either runs on the Mac that built it but is
stopped by Gatekeeper elsewhere.

#### Notarize and staple

Apple scans a notarized app for malicious content and records it, so Gatekeeper opens it without a warning. Submit a
zip of the app, wait for the result, then staple the ticket to the app so it opens offline too:

```sh
cd .nsh/out
ditto -c -k --keepParent Notes.app Notes-notarize.zip
xcrun notarytool submit Notes-notarize.zip --keychain-profile notes-notary --wait
xcrun stapler staple Notes.app
spctl --assess --type execute --verbose Notes.app   # "accepted, source=Notarized Developer ID"
```

If the submission is `Invalid`, `xcrun notarytool log <submission-id> --keychain-profile notes-notary` lists every
problem.

#### Distribute it

Archive the stapled app for download. A zip made with `ditto` keeps its signature and extended attributes:

```sh
ditto -c -k --keepParent Notes.app Notes-1.4.0-macos.zip
```

With [`"updater"`](./app-updates.md#set-the-source) in `nsh.json`, `nsh package` also writes
`<Name>-<version>-macos-<arch>.tar.gz` for self-updates. It holds the app as packaged, before notarization: archive the
stapled app again under the same name, then write the manifest, as [App Updates](./app-updates.md#publish-a-release)
describes:

```sh
tar -czf Notes-1.4.0-macos-aarch64.tar.gz Notes.app
nsh update-manifest *.tar.gz --notes CHANGES.md --key keys/update.secret
```

Upload the archives, `latest.json` and its signature to the GitHub Release or your host. Installed copies check the
manifest, download the archive, verify it and the app's code signature, and replace themselves.

#### Common errors

| Problem | What to do |
|---|---|
| `codesign` cannot find the identity | The certificate is not in the keychain the build uses, or its private key is missing: import the `.p12` exported with the key. |
| `errSecInternalComponent` while signing on CI | The keychain is locked: unlock it (`security unlock-keychain`) and allow `codesign` to use the key (`security set-key-partition-list`). |
| Notarization `Invalid`: not signed with a valid Developer ID certificate | The app was unsigned, signed ad hoc or signed with an Apple Development certificate: package with `--sign "Developer ID Application: …"`. |
| Notarization `Invalid`: the signature does not include a secure timestamp | Sign through `nsh package --sign`, which adds it; do not re-sign by hand without `--timestamp`. |
| "Notes is damaged and can't be opened" after download | The archive lost the signature (zipped with a tool that drops attributes, or modified after signing): archive with `ditto` or `tar` after stapling. |
| Gatekeeper warns although notarization succeeded | The ticket was not stapled and the Mac is offline, or the downloaded app is not the one notarized: staple, then archive again. |
| The app cannot use the camera, microphone or other protected resources | Add the usage description to `macos.infoPlist` and the Hardened Runtime exception to `macos.entitlements`. |

### The Mac App Store

`nsh package --target macos --format pkg` builds a Mac App Store package: the app is signed with your Apple
Distribution certificate under its Mac App Store provisioning profile, which it carries as
`Contents/embedded.provisionprofile`, and `productbuild` wraps it in a `.pkg` signed with your Mac Installer
certificate, ready to upload to App Store Connect.

#### Before the first release

Once per developer account, create an **Apple Distribution** and a **Mac Installer Distribution** certificate
(Certificates, Identifiers & Profiles → Certificates) and install both in the login keychain of the Mac that packages
the app. `security find-identity -v` lists them as `Apple Distribution: Example Inc (ABCDE12345)` and
`3rd Party Mac Developer Installer: Example Inc (ABCDE12345)`.

Once per app, register its bundle identifier (Identifiers, platform macOS), create a provisioning profile of the
**Mac App Store Connect** type for it with the Apple Distribution certificate, download the `.provisionprofile`, and
create the app's record in App Store Connect.

#### Configure the app

The Mac App Store takes only sandboxed apps, and needs the app's category and icon:

```json
{
  "id": "com.example.notes",
  "icon": "assets/icon.png",
  "macos": {
    "entitlements": {
      "com.apple.security.app-sandbox": true,
      "com.apple.security.network.client": true
    },
    "infoPlist": {
      "LSApplicationCategoryType": "public.app-category.productivity",
      "ITSAppUsesNonExemptEncryption": false
    }
  }
}
```

Add the sandbox entitlements the app uses, such as `com.apple.security.network.client` for outgoing connections or
`com.apple.security.network.server` for a local server. The app's identity (`com.apple.application-identifier` and
`com.apple.developer.team-identifier`) comes from the profile. Entitlements that only a profile grants
(`com.apple.developer.*`, such as Associated Domains) are checked against it, so a capability the profile lacks is
reported before signing.

#### Build the package

```sh
nsh package --target macos --arch universal --format pkg \
  --sign "Apple Distribution: Example Inc (ABCDE12345)" \
  --profile Notes_Mac_App_Store.provisionprofile \
  --installer-sign "3rd Party Mac Developer Installer: Example Inc (ABCDE12345)"
```

This writes `.nsh/out/<Name>.app` and `.nsh/out/<Name>.pkg`. The Mac App Store updates the app itself, so the package
leaves out [`"updater"`](./app-updates.md) when `nsh.json` has one, and the same configuration still builds the
Developer ID app for your own downloads. Check the package with App Store Connect before uploading it:

```sh
xcrun altool --validate-app -f .nsh/out/Notes.pkg -t macos --apiKey ABC123DEFG --apiIssuer 69a6de70-0000-0000-0000-000000000000
```

Then upload it, prepare its listing and submit it for review with [`nsh publish macos`](./publish.md#publish-to-the-mac-app-store)
(or upload it with `xcrun altool --upload-package` or Apple's Transporter app and submit it in App Store Connect).

#### Common errors

| Problem | What to do |
|---|---|
| `the Mac App Store only takes sandboxed apps` | Set `"com.apple.security.app-sandbox": true` in `macos.entitlements`. |
| `the provisioning profile … is not a Mac App Store profile` | The profile is a development or Developer ID one: create a profile of the Mac App Store Connect type. |
| `the provisioning profile does not grant the entitlement …` | Enable the capability for the app's identifier, then download the profile again. |
| App Store Connect: missing required icon (90236) | Set `icon` in `nsh.json`, a 1024×1024 PNG. |
| App Store Connect: no suitable application records were found | Create the app's record in App Store Connect with the same bundle identifier. |
| `productbuild` cannot find the identity | Install the Mac Installer Distribution certificate with its private key in the login keychain. |

## Linux

```sh
nsh package --target linux --run
```

Writes `.nsh/out/<Name>/` (the executable `<Name>`, `nsh/assets/…`, `nsh/app.json` with the window title, the
application id and nsh.json's window options, a TSX app's `nsh/bundle.nshc`, `<id>.desktop` and the icon
`<id>.png`) and the same as `.nsh/out/<Name>.tar.gz`. Package on
Linux: the runner is built for the machine it is built on. GTK 4 (4.14 or later), Pango and WebKitGTK 6.0 (for web
views) must be installed where the app runs. Installing it and the desktop entry: [Linux](./linux.md#packaging).


### AppImage and Flatpak

`--format appimage` or `--format flatpak` also writes the desktop entry, the 256×256 icon and AppStream metainfo
(`<id>.metainfo.xml`) from `nsh.json` and its `store` section ([Store listing](./publish.md#store-listing)).

#### AppImage

```sh
nsh package --target linux --format appimage
```

Writes `.nsh/out/<Name>.AppDir` and `.nsh/out/<Name>-<arch>.AppImage`, besides the directory and archive. The
AppImage carries the desktop entry, icon and metainfo, and runs on the system's GTK 4 and WebKitGTK like the archive,
so the target system needs them installed. Attach it to your release; users run:

```sh
chmod +x Counter-x86_64.AppImage
./Counter-x86_64.AppImage
```

#### Flatpak

```sh
nsh package --target linux --format flatpak
```

Writes `.nsh/out/flatpak/<id>.yml`, a manifest that installs the package's archive on the GNOME runtime, which
provides GTK 4 and WebKitGTK. When `flatpak-builder` is installed it also builds it and writes
`.nsh/out/<Name>.flatpak`, a single-file bundle to test or hand out:

```sh
flatpak install --user .nsh/out/Counter.flatpak
flatpak run io.github.example.Counter
```

Requirements: [appimagetool](https://github.com/AppImage/appimagetool/releases) on `PATH` or in `NSH_APPIMAGETOOL`
(without FUSE, set `APPIMAGE_EXTRACT_AND_RUN=1`); for a local Flatpak build, `flatpak`, `flatpak-builder` and the GNOME
runtime and SDK. AppImage bundles NSH but not GTK 4 or WebKitGTK; when an AppImage starts without a window, the system
lacks them, and the Flatpak brings them. Releasing on Flathub: [Publishing](./publish.md#publish-to-flathub).

### Debian and RPM packages

```sh
nsh package --target linux --format deb
nsh package --target linux --format rpm
```

Writes `.nsh/out/<name>_<version>_<arch>.deb` (Debian, Ubuntu) or `.nsh/out/<name>-<version>-1.<arch>.rpm` (Fedora,
openSUSE), besides the directory and archive, with no other tool installed. `<name>` is the app's name in lower case;
a pre-release version (`1.2.0-beta.1`) becomes `1.2.0~beta.1`, which both package managers sort before `1.2.0`. The
package installs the app in `/usr/lib/<id>`, links its executable from `/usr/bin`, and installs the desktop entry, the
256×256 icon and AppStream metainfo under `/usr/share`. It depends on GTK 4.14 or later (`libgtk-4-1`; `gtk4`), on the
glibc the runner needs (`libc6`; `glibc`), and on WebKitGTK 6.0 when the app may make a web view or its `nsh.json`
grants them ([`webview`](./sandbox-and-capabilities.md#webview)): `libwebkitgtk-6.0-4` in a `.deb`, and in an `.rpm` the
library `libwebkitgtk-6.0.so.4`, whose package Fedora and openSUSE name differently. The package manager installs them
with it. For a TSX app whose first web view may come later, in an [update over the air](./ota-updates.md), name
`"webview"` in
[`nsh.json`'s `features`](./project-structure.md#nshjson) if it declares no capabilities:

```sh
sudo apt install ./counter_1.0.0_amd64.deb
sudo dnf install ./counter-1.0.0-1.x86_64.rpm
```

The description, homepage, license and maintainer come from the `store` section, like the metainfo's. The packages are
not signed: sign the `.rpm` with `rpm --addsign` and publish both from a signed repository when users add your
repository rather than download the file.

### Distribute

`nsh package --target linux` writes the app as a directory and a `.tar.gz` of it, with a desktop entry and the icon.
You upload the archive to your site or a GitHub Release, and users unpack it and install the desktop entry;
[App Updates](./app-updates.md) keeps installed copies up to date.

`--format appimage` and `--format flatpak` also write an AppImage and a Flatpak ([above](#appimage-and-flatpak)),
`--format deb` and `--format rpm` a Debian and an RPM package ([above](#debian-and-rpm-packages)). Releasing on Flathub is
[Publishing](./publish.md#publish-to-flathub).

#### Before the first release

Package on Linux: the runner is built for the machine it is built on, so package on the processor you publish for
(`x86_64` or `aarch64`), on a distribution old enough for the users you support, as a newer glibc than theirs stops the
app from starting. Ubuntu 24.04 is a good base for current desktops. The build needs the development packages of
GTK 4 (4.14 or later), Pango and WebKitGTK 6.0 ([Linux: Requirements](./linux.md#requirements)).

#### Configure the app

| Key | In the package | Notes |
|---|---|---|
| `id` | `<id>.desktop`, `StartupWMClass`, the GTK application id, `<id>.png` | Desktops match the app's windows to its launcher by it; reverse-DNS, as `com.example.notes`. Keep it stable. |
| `name` | The executable `<Name>`, the directory, and the desktop entry's `Name` | |
| `version` | Self-update archives | Must be semver and grow for [self-updates](./app-updates.md). |
| `icon` (or `icon.linux`) | `<id>.png`, named by the desktop entry's `Icon` | A square PNG that fills its canvas ([Icons](./packaging.md#icons)). |

#### Build

```sh
nsh package --target linux
```

```text
.nsh/out/<Name>/
  <Name>          the executable
  nsh/            the app's code, assets and app.json
  <id>.desktop    the desktop entry
  <id>.png        the icon
.nsh/out/<Name>.tar.gz
```

[Packaging: Linux](./packaging.md#linux) has the details.

#### Distribute it

Upload `<Name>.tar.gz` to your site or a GitHub Release, and tell users which libraries to install. The runtime needs
GTK 4 and Pango, and WebKitGTK 6.0 to show a web view:

| Distribution | Install |
|---|---|
| Debian, Ubuntu | `sudo apt install libgtk-4-1 libwebkitgtk-6.0-4` |
| Fedora | `sudo dnf install gtk4 webkitgtk6.0` |
| openSUSE | `sudo zypper install gtk4 libwebkitgtk-6_0-4` |
| Arch | `sudo pacman -S gtk4 webkitgtk-6.0` |

Installing for one user takes four steps, which an install script can run: unpack the directory somewhere stable, link
the executable onto the `PATH`, and copy the desktop entry and the icon where desktops find them.

```sh
mkdir -p ~/.local/opt ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
tar -xzf Notes.tar.gz -C ~/.local/opt
ln -sf ~/.local/opt/Notes/Notes ~/.local/bin/Notes
cp ~/.local/opt/Notes/com.example.notes.desktop ~/.local/share/applications/
cp ~/.local/opt/Notes/com.example.notes.png ~/.local/share/icons/hicolor/256x256/apps/
```

The executable finds its `nsh/` directory through the link. Check the desktop entry with
`desktop-file-validate ~/.local/share/applications/com.example.notes.desktop` before you ship it.

With [`"updater"`](./app-updates.md#set-the-source) in `nsh.json`, `nsh package` also writes
`<Name>-<version>-linux-<arch>.tar.gz` for self-updates. Upload it with the manifest
([App Updates](./app-updates.md#publish-a-release)):

```sh
nsh update-manifest *.tar.gz *.zip --notes CHANGES.md --key keys/update.secret
```

#### Common errors

| Problem | What to do |
|---|---|
| `error while loading shared libraries: libgtk-4.so.1` (or `libwebkitgtk-6.0.so.4`) | Install the runtime libraries above. |
| `version 'GLIBC_2.41' not found` | The app was packaged on a newer distribution than the user's: package on an older one. |
| The app does not show in the launcher | The desktop entry is not in `~/.local/share/applications`, or its `Exec` does not find the executable: link it onto the `PATH`. |
| The launcher shows a generic icon, or a second icon while the app runs | The icon is not in an icon theme directory, or the desktop entry was renamed: keep the file name `<id>.desktop`, which `StartupWMClass` matches. |
| `exec format error` | The archive was built for another processor: package on `x86_64` and `aarch64` separately. |

## Windows

```sh
nsh package --target windows --run
```

Writes `.nsh\out\<Name>\` (the executable `<Name>.exe` with the app's icon, `nsh\assets\…`, `nsh\app.json` with the
window title, the app id, the version, the appearance and nsh.json's window options, and a TSX app's `nsh\bundle.nshc`)
and the same as `.nsh\out\<Name>.zip`. A TSX app needs no tools; a Rust app's runner is built with Visual Studio Build
Tools. Package on Windows: the runner is built for the machine it is built on, and only Windows can
embed the icon. The app runs from wherever its directory is copied. `nsh package` also writes the Inno Setup script
`.nsh\out\<Name>.iss` and, when Inno Setup 6 is installed, compiles it to `.nsh\out\<Name>-setup.exe`: a per-user
installer (no administrator rights) with a Start menu shortcut, an Installed apps entry, and in-place upgrades. See
[Windows](./windows.md#packaging).

### MSIX

```sh
nsh package --target windows --format msix                  # .nsh/out/<Name>.msix, for the Store
nsh package --target windows --format msix --sign cert.pfx  # signed, to install outside the Store
```

`--format msix` also writes `.nsh\out\<Name>.msix`: the packaged directory with `AppxManifest.xml` (a full-trust
desktop app), the logos made from the app's icon, and the block map. It needs no Windows SDK, so Linux and macOS CI
can make it (the icon is then not embedded in the `.exe`, but the Start menu and the Store use the logos). The
package's identity comes from `nsh.json`:

```json
{
  "windows": {
    "identityName": "12345Example.MyApp",
    "publisher": "CN=0A1B2C3D-1234-5678-9ABC-0123456789AB",
    "publisherDisplayName": "Example Inc."
  }
}
```

Copy `identityName` and `publisher` from Partner Center (the app → Product identity: Package/Identity/Name and
Package/Identity/Publisher); defaults are the app id and `CN=<name>`. The version is `version` with a fourth part 0,
which the Store reserves. The Store signs what it publishes, so submit the unsigned package with
`nsh publish windows` ([Publishing](./publish.md#publish-to-the-microsoft-store)). Outside the Store, Windows installs only signed
packages: `--sign <cert.pfx>` signs it with `signtool` on Windows or `osslsigncode` (2.6 or newer) elsewhere, its
password in `NSH_WINDOWS_CERT_PASSWORD`; the certificate's subject must equal `windows.publisher`.

The manifest declares the app's URL schemes (`"schemes"`, [UrlScheme](../modules/nsh.md#urlscheme)) and file types
(`"fileTypes"`, [Opening files](../modules/nsh-desktop.md#opening-files)), so links and files open the installed
package as they open the app installed from the `.zip` or the installer. A scheme in an MSIX has 2 to 39 characters.
A file type extension is declared once, by the first type that lists it, and only with one part (`tgz`, not
`tar.gz`); `nsh package` warns about the extensions it leaves out.

### Sign and distribute

`nsh package --target windows` writes everything a Windows release needs for direct download: the app's directory, a
`.zip` of it, and a per-user installer built with Inno Setup. You sign the executables with your code signing
certificate and upload them to your site or a GitHub Release; [App Updates](./app-updates.md) keeps installed copies
up to date.

For the Microsoft Store, package an [MSIX](#msix) and submit it with `nsh publish windows`
([Publishing](./publish.md#publish-to-the-microsoft-store)).

#### Before the first release

On the Windows machine (or CI runner) that packages the app:

1. **Install the tools.** A TSX app needs none; a Rust app's runner is built with Visual Studio Build Tools. For the
   installer, install Inno Setup 6: `winget install JRSoftware.InnoSetup`.
2. **Get a code signing certificate** from a certificate authority, or use a cloud signing service such as Azure
   Trusted Signing. Unsigned executables still run, but SmartScreen warns about an unknown publisher, and some
   antivirus products treat them with suspicion.
3. **Install the Windows SDK** for `signtool.exe` (it comes with the Visual Studio installer's Windows SDK component).

#### Configure the app

| Key | In the build | Notes |
|---|---|---|
| `id` | The installer's AppId, the Start menu shortcut's AppUserModelID | Groups the app's windows in the taskbar and identifies it for notifications; a newer installer with the same id upgrades the installed app. Keep it stable. |
| `name` | `<Name>.exe`, the install directory and the Start menu entry | |
| `version` | The installer's version and the Installed apps entry | Must be semver and grow for [self-updates](./app-updates.md). |
| `icon` (or `icon.windows`) | Embedded in `<Name>.exe`, written as `nsh\icon.ico` | Package on Windows: only Windows can embed the icon ([Icons](./packaging.md#icons)). |

#### Build

```powershell
nsh package --target windows
```

```text
.nsh\out\<Name>\           the app: <Name>.exe and nsh\
.nsh\out\<Name>.zip        the same, as an archive
.nsh\out\<Name>.iss        the Inno Setup script
.nsh\out\<Name>-setup.exe  the installer, when Inno Setup 6 is installed
```

The installer needs no administrator rights: it installs for the current user in `%LOCALAPPDATA%\Programs\<Name>`,
adds a Start menu shortcut and an Installed apps entry that uninstalls it, and upgrades an installed copy in place,
closing the app first. The app's data stays, through upgrades and uninstalling, except the paths in it that
`nsh.json` `windows.removeOnUninstall` names, which the uninstaller deletes.
[Packaging: Windows](./packaging.md#windows) has the details.

#### Sign

Sign the app's executable before the installer is built, so the installed app is signed too, then sign the installer.
With a certificate in the Windows certificate store:

```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n "Example Inc" .nsh\out\Notes\Notes.exe
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" .nsh\out\Notes.iss
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n "Example Inc" .nsh\out\Notes-setup.exe
signtool verify /pa .nsh\out\Notes-setup.exe
```

`ISCC.exe` compiles the installer again from the script `nsh package` wrote, now with the signed executable; its path
depends on where Inno Setup is installed (`C:\Program Files (x86)\Inno Setup 6\ISCC.exe` for a machine-wide install).
Make the `.zip` again from the signed directory too if you publish it. Always timestamp (`/tr`): the signature then
stays valid after the certificate expires.

#### Distribute it

Upload `Notes-setup.exe` (and the `.zip`, for people who prefer a portable copy) to your site or a GitHub Release.

With [`"updater"`](./app-updates.md#set-the-source) in `nsh.json`, `nsh package` also writes
`<Name>-<version>-windows-<arch>.zip` for self-updates. Put the signed app in it, then write the manifest with the other
platforms' archives ([App Updates](./app-updates.md#publish-a-release)):

```powershell
nsh update-manifest *.zip *.tar.gz --notes CHANGES.md --key keys\update.secret
```

#### SmartScreen

SmartScreen decides by reputation, which grows as people download and run files signed with the same certificate. A
new certificate, or a new kind of certificate, can show the "Windows protected your PC" warning for a while even when
the file is signed. Keep signing every release with the same certificate so the reputation carries over.

#### Common errors

| Problem | What to do |
|---|---|
| No `<Name>-setup.exe` in `.nsh\out` | Inno Setup 6 is not installed, or not where `nsh package` looks: install it with `winget install JRSoftware.InnoSetup`, or compile `.nsh\out\<Name>.iss` with `ISCC.exe`. |
| The executable shows the default icon | It was packaged on macOS or Linux: package on Windows to embed the icon. |
| `signtool` is not recognized | Run it from a Developer PowerShell, or add the Windows SDK's `bin\<version>\x64` directory to `PATH`. |
| `SignTool Error: No certificates were found that met all the given criteria` | The certificate is not in the store `signtool` searches, or `/n` does not match its subject: list them with `certutil -user -store My`. |
| "Windows protected your PC" on a signed installer | SmartScreen reputation is still building for the certificate (above). |
| The installer asks to close the app | It upgrades in place and closes the running copy first; this is expected. |

## Web

```sh
nsh package --target web --run
```

Writes `.nsh/out/<Name>/`, a static site: `index.html`, `manifest.webmanifest`, the page script (`nsh.<digest>.js`)
and `nsh.<digest>.wasm` (a Rust app's engine and crate; for a TSX app the runtime, next to the app's ES module
`app.<digest>.js`), its assets and icons, each named after its content
so hosts can cache them for good. Deploy the directory to any web server or CDN; `--run` serves it on
`http://127.0.0.1:4173/` for you to open. Cache headers and embedding: [Web](./web.md#publish-an-app).

### Host the site

On the web an app is a static site. `nsh package --target web` writes it; you copy the directory to any web server,
object store or static host. There is no store, no signing and no review, and a deploy updates every user on their next
load. `nsh publish` has nothing to do here.

#### Configure the app

| Key | In the site | Notes |
|---|---|---|
| `name` | The page title and the web app manifest's name | |
| `id` | The web app manifest's id | |
| `icon` (or `icon.web`) | The favicon, `apple-touch-icon` and manifest icons | Resized to 32, 180, 192 and 512 pixels ([Icons](./packaging.md#icons)). |
| `appearance` | The page's colors while it loads | |
| `web.base` | The path the site is served under | Needed when the app is opened at its own paths ([Links into the app](./web.md#links-into-the-app)). |
| `web.host` | The page's host script | [The host's functions](./web.md#the-hosts-functions). |

#### Build

```sh
nsh package --target web            # a Rust app, from its directory
nsh package App.tsx --target web    # a TSX app
nsh package --target web --run      # and serve it on http://127.0.0.1:4173/ to try it
```

This writes `.nsh/out/<Name>/` (`--out` for another directory): `index.html`, `manifest.webmanifest`, and every other
file named after its content (`nsh.<digest>.wasm`, `app.<digest>.js`, `assets/…`), with Brotli and gzip copies
beside them. A release changes only `index.html` and the files that really changed. The full list of files and the
runtime's size: [Web: Publish an app](./web.md#publish-an-app).

By default the site uses relative URLs, so it works from any directory of any host. To serve the files from a CDN while
the page stays at the app's own address, pass `--asset-url https://cdn.example.com/notes/`.

#### Deploy

Any static host works. Two rules make the app load fast and update at once:

| Files | `Cache-Control` |
|---|---|
| `index.html`, `manifest.webmanifest` | `no-cache` |
| everything else | `public, max-age=31536000, immutable` |

Serve `.wasm` as `application/wasm`, and send the precompressed `.br` and `.gz` copies to browsers that accept them
([Deploy it](./web.md#deploy-it) has nginx and Caddy settings). Upload the hashed files before `index.html`, so a
visitor never gets a page whose files are not there yet.

##### GitHub Pages

```yaml
on:
  push:
    tags: ["v*"]

permissions:
  pages: write
  id-token: write

jobs:
  deploy:
    runs-on: ubuntu-latest
    environment: github-pages
    steps:
      - uses: actions/checkout@v4
      # Install nsh (pin the version), then:
      - run: nsh package --target web --out site
      - uses: actions/upload-pages-artifact@v3
        with:
          path: site
      - uses: actions/deploy-pages@v4
```

A project site lives under `/<repo>/`; relative URLs handle that. An app opened at its own paths sets
`"web": { "base": "/<repo>/" }` and adds a copy of `index.html` as `404.html` (`cp site/index.html site/404.html`
before the upload), which GitHub Pages answers unknown paths with. GitHub Pages cannot set `Cache-Control` per file, so returning visitors revalidate
the hashed files too; a host that lets you set headers loads faster.

##### An object store and a CDN

```sh
nsh package --target web --out site
aws s3 sync site s3://example-notes --exclude index.html --exclude manifest.webmanifest \
  --cache-control "public, max-age=31536000, immutable"
aws s3 cp site/index.html s3://example-notes/ --cache-control no-cache
aws s3 cp site/manifest.webmanifest s3://example-notes/ --cache-control no-cache
```

Configure the CDN to serve `.wasm` as `application/wasm` and to compress with Brotli, or to serve the `.br` copies.

#### Supported browsers

Safari 16.4 (iOS and iPadOS 16.4), Chrome and Edge 97, and Firefox 108 or later. Earlier browsers show a blank page
([Supported browsers](./web.md#supported-browsers)).

#### Common errors

| Problem | What to do |
|---|---|
| A blank page and `Failed to load module script` in the console | The host serves `.js` or `.wasm` with the wrong content type, or the files were not uploaded: check the Network panel. |
| `WebAssembly.instantiateStreaming` fails with an incorrect response MIME type | Serve `.wasm` as `application/wasm`. |
| Opening a path of the app, or reloading on one, gives 404 | Answer every path under the app with `index.html` and set `web.base` ([Links into the app](./web.md#links-into-the-app)). |
| Users see the old version after a deploy | `index.html` is cached: serve it with `Cache-Control: no-cache`. |
| Files from the CDN are blocked by CORS | The CDN must answer with `Access-Control-Allow-Origin` for the page's origin when `--asset-url` names it. |
| A blank page on an older iPhone or Android WebView | The browser is older than the supported ones. |

## Info.plist keys and entitlements

NSH writes the `Info.plist` of iOS and macOS packages, and signs them. An app adds keys of its own, such as export
compliance, an App Store category or App Transport Security exceptions, and entitlements, such as associated domains,
under `ios` and `macos` in `nsh.json`. (The web links that open the app go in `links`, which adds their `applinks:`
entries to iOS packages: [Web links](../modules/nsh.md#web-links).)

```json
{
  "ios": {
    "infoPlist": {
      "ITSAppUsesNonExemptEncryption": false,
      "LSApplicationCategoryType": "public.app-category.finance",
      "NSAppTransportSecurity": {
        "NSExceptionDomains": { "example.com": { "NSIncludesSubdomains": true } }
      }
    },
    "entitlements": {
      "com.apple.developer.associated-domains": ["webcredentials:example.com"]
    }
  },
  "macos": {
    "infoPlist": { "LSApplicationCategoryType": "public.app-category.finance" },
    "entitlements": { "com.apple.security.network.client": true }
  }
}
```

Values are written as property list values: strings, numbers (integers or reals), booleans, arrays and objects
(dictionaries); `null` is an error. A key the app sets replaces NSH's default, so an app may also reword the usage
descriptions NSH adds, narrow the orientations or raise the minimum system version
([below](#minimum-system-version)).

NSH keeps the keys it sets from other `nsh.json` keys or that the packaged app depends on. Setting one is an error that
says what to set instead:

| Keys | Set from |
|---|---|
| `CFBundleIdentifier` | `id` |
| `CFBundleName`, `CFBundleDisplayName` | `name` |
| `CFBundleShortVersionString`, `CFBundleVersion` | `version`, `build` |
| `CFBundleURLTypes` | `schemes` |
| `CFBundleDocumentTypes` | `fileTypes` ([Opening files](../modules/nsh-desktop.md#opening-files)) |
| iOS: `CFBundleIcons`, `CFBundleIcons~ipad`, `CFBundleIconName`; macOS: `CFBundleIconFile` | `icon`; on iOS also `ios/Assets.xcassets` ([Alternate icons](#ios-assets-and-alternate-icons)) |
| iOS: `UIUserInterfaceStyle` | `appearance` |
| iOS: `UIStatusBarStyle`, `UIStatusBarHidden` | `statusBar` |
| iOS: `UILaunchScreen`, when `ios.launchScreen` is set | `ios.launchScreen` ([Launch screen](#launch-screen)) |
| macOS: `LSUIElement` | `macos.activationPolicy` ([Menu bar apps](./macos.md#menu-bar-apps)) |
| `CFBundleExecutable`, `CFBundlePackageType`, `CFBundleSupportedPlatforms`; iOS: `LSRequiresIPhoneOS`, `UIApplicationSceneManifest`, `UIApplicationSupportsMultipleScenes`; macOS: `NSPrincipalClass` | the package itself |
| Entitlements: `application-identifier`, `com.apple.application-identifier`, `com.apple.developer.team-identifier` | `id` and the provisioning profile |

Entitlements:

- **iOS devices** are signed with the entitlements the provisioning profile grants, each of the app's in place of the
  profile's value. Every entitlement the app names must be one the profile grants, with a value it covers (a profile
  grants associated domains as `*` and keychain groups as `TEAMID.*`); otherwise `nsh package` stops and names the
  entitlement, so enable its capability for the app's identifier and download the profile again.
- **The iOS simulator** is signed with the app's entitlements as they are.
- **macOS** packages are signed with the app's entitlements with `--sign <identity>` (Hardened Runtime; `-` signs ad
  hoc); without `--sign` they are unsigned and the entitlements are written next to the app. macOS launches an app with `com.apple.developer.*` entitlements or keychain access groups only under a
  provisioning profile that grants them: pass it with `--profile <file.provisionprofile>`, and `nsh package` embeds it
  as `Contents/embedded.provisionprofile`, checks those entitlements against it and signs the app with its identity
  (without one, it warns about them). A Mac App Store package always takes its profile ([The Mac App Store](#the-mac-app-store)).

### Info.plist text in other languages

The system shows the strings of `Info.plist`, such as the usage descriptions in a permission prompt or the app's name
under its icon, in the user's language when the app has a translation of them. `ios.infoPlistStrings` and
`macos.infoPlistStrings` give them, by language:

```json
{
  "ios": {
    "infoPlist": {
      "NSLocationWhenInUseUsageDescription": "Shows the stores near you."
    },
    "infoPlistStrings": {
      "zh-Hans": {
        "CFBundleDisplayName": "示例",
        "NSLocationWhenInUseUsageDescription": "显示你附近的门店。"
      },
      "ja": { "NSLocationWhenInUseUsageDescription": "近くの店舗を表示します。" }
    }
  }
}
```

Packages write each language's `<language>.lproj/InfoPlist.strings`, and `nsh run` gives the iOS simulator's and Mac
Catalyst's development host the same, so a prompt can be checked in each language before packaging. The system asks
once per app: reset the answer before checking a prompt again, `xcrun simctl privacy booted reset camera <id>` in the
iOS simulator, `tccutil reset Camera <id>` on macOS and Mac Catalyst, with the app's `id`, or under `nsh run` the
development host's.

- **Languages** are named as Xcode names them: a language, then a script or a region if needed, joined with `-` (`en`,
  `ja`, `zh-Hans`, `zh-Hant`, `pt-BR`). Other spellings (`zh-hans`, `zh_TW`, `Chinese`) are an error naming the key.
- **The `Info.plist` value** stays the text of every language without a translation, so each translated key needs one:
  set it in `infoPlist`, or have it from NSH (the app's name, the usage descriptions NSH adds) or from a
  [crate](./nshm.md#what-the-packaged-app-needs). A translation of a key the package's `Info.plist` does not have as a
  string stops `nsh package` with an error naming it: the system would never show it.
- **Translated keys** are the app's own and, of NSH's, only `CFBundleDisplayName` and `CFBundleName`; values are
  strings. A macOS package whose name is translated also says so to Finder (`LSHasLocalizedDisplayName`). The app's
  name in other languages is best given once for every platform, in [`localizedNames`](#the-apps-name-in-other-languages).
- **The languages are declared** to the system with the app's [`locales`](./i18n.md) (`CFBundleLocalizations`),
  English first: users of a language the app has no translation for see the `Info.plist` text, and the system's own UI
  in the app shows in the translated languages too. A language given as an empty `{}` has no file and is not declared;
  it takes the [crates'](./nshm.md#what-the-packaged-app-needs) translations, which apps take for their own languages
  only.

### Privacy manifest

App Store Connect checks an iOS app's privacy manifest, `PrivacyInfo.xcprivacy`, when it is uploaded: why the app
calls the APIs Apple requires a reason for, whether it tracks and with which domains, and the data it collects
([Privacy manifest files](https://developer.apple.com/documentation/bundleresources/privacy-manifest-files)).
Every iOS package carries one. NSH's runtime is part of the app's executable, so the APIs it calls count as the app's;
packages declare them for every app:

| Category | What in NSH calls it | Reason |
|---|---|---|
| `NSPrivacyAccessedAPICategoryFileTimestamp` | Rust's standard library reading file metadata; the image cache, which ages its files | `C617.1` |
| `NSPrivacyAccessedAPICategorySystemBootTime` | the renderer's timer | `35F9.1` |

`ios.privacyManifest` in `nsh.json` is what the app adds: the APIs its own code and the SDKs it links call, whether it
tracks, and the data it collects. Packages write it at the root of the app before signing it, with NSH's entries joined
to the app's by category: one entry per category, with the reasons of both, each once (an app extension carries its
own, in its `.appex`):

```json
{
  "ios": {
    "privacyManifest": {
      "NSPrivacyTracking": false,
      "NSPrivacyAccessedAPITypes": [
        {
          "NSPrivacyAccessedAPIType": "NSPrivacyAccessedAPICategoryFileTimestamp",
          "NSPrivacyAccessedAPITypeReasons": ["3B52.1"]
        }
      ]
    }
  }
}
```

Here the package's file timestamp entry gives `3B52.1`, for files people pick, and NSH's `C617.1`, and a system boot
time entry with `35F9.1` follows it.

It takes the four keys of Apple's format (`NSPrivacyTracking`, `NSPrivacyTrackingDomains`,
`NSPrivacyCollectedDataTypes`, `NSPrivacyAccessedAPITypes`) and their entries' keys. An unknown key, a value of the
wrong type or an entry without all its keys is left out with a warning. What App Store Connect would refuse as written
(an entry with no reason, tracking without its domains) is warned about too; App Store Connect still checks the
category and reason codes themselves.

NSH reads no user defaults on iOS (the temperature unit comes from the locale): declare
`NSPrivacyAccessedAPICategoryUserDefaults` only when the app's own code or an SDK it links calls `NSUserDefaults`.

### Minimum system version

Packages run on iOS 15.0 and macOS 14 or later, the systems NSH's runtime runs on. An app that uses the APIs of a
later system, through its own [Rust crate](./rust.md) for example, raises its minimum with the key the system reads:
`MinimumOSVersion` in `ios.infoPlist`, `LSMinimumSystemVersion` in `macos.infoPlist`.

```json
{
  "ios": { "infoPlist": { "MinimumOSVersion": "16.4" } },
  "macos": { "infoPlist": { "LSMinimumSystemVersion": "15.2" } }
}
```

The value is a string of one to three numbers joined by dots (`"15"`, `"15.2"`, `"15.2.1"`) from NSH's minimum up:
`"15.0"` on iOS, `"14.0"` on macOS. The package declares it as written, the app's Rust code (Rust and C alike) is
built for it, and the iOS app icon is compiled for it. A deployment target set in the environment
(`IPHONEOS_DEPLOYMENT_TARGET`, `MACOSX_DEPLOYMENT_TARGET`) is used as it is. A lower version, or a value of another
form, is an error that names NSH's minimum, reported as soon as `nsh.json` is read. Android apps raise theirs with
`android.minSdk` ([Minimum API level](#minimum-api-level)).

## Icons

Give one square PNG (ideally 1024×1024) or SVG in `nsh.json` (`"icon": "icon.png"`) or with `--icon`.
When packaging an SVG, NSH keeps its aspect ratio and centers it on a 1024×1024 PNG canvas before
generating the platform assets:

- **iOS:** compiled by Xcode's `actool` into the app's asset catalog (`Assets.car`), which derives every size iOS
  needs.
- **Android:** resized to 192×192 and used as the launcher icon (`mipmap-xxxhdpi`); see adaptive icons below.
- **macOS:** converted by `sips` to `AppIcon.icns`. `nsh run --target macos` and `nsh test --target macos` show the
  PNG in the Dock and the app switcher.
- **Linux:** copied as `<id>.png`, which the `.desktop` file names as its `Icon`.
- **Windows:** resized to 16 to 64 pixels and 256 pixels and embedded in the executable as its icon, which the window,
  Explorer and the taskbar show, and written beside the bundle as `nsh\icon.ico`, which notifications show. Packaged on
  macOS or Linux, the executable keeps the default icon in Explorer, and the window and the taskbar show `icon.ico`.
  `nsh run --target windows` and `nsh test --target windows` show it too.
- **Web:** resized to 32 pixels (the favicon), 180 (`apple-touch-icon`), 192 and 512 (the web app manifest).

Platforms draw icons differently: macOS artwork sits inset on a transparent canvas (824 of 1024 pixels), while
Windows, Linux and Android fill it. Give `icon` an object to use a different image per platform; its keys are `macos`, `windows`,
`linux`, `ios`, `android` and `web`, and a platform left out gets the system's default:

```json
{
  "icon": {
    "macos": "icon-macos.png",
    "windows": "icon.png",
    "linux": "icon.png"
  }
}
```

For iOS and macOS packages, give the path to an Icon Composer `.icon` directory to keep the layers and appearances.
With Xcode 26 or later, `nsh package` compiles it into `Assets.car` and includes the fallback icons for older systems.
On iOS it compiles the launch screen into the same catalog.

`nsh run` and `nsh test` also use the icon. On macOS the development host loads the `.icns` from Xcode.
Use `nsh test --target macos --foreground` to see it in the Dock: background hosts have no Dock icon.
On iOS the host includes the compiled catalog. The shared iOS test host uses the project's icon for the whole
suite. If compilation fails, the CLI warns and the host keeps its default icon.

```json
{ "icon": { "ios": "Notes.icon", "macos": "Notes.icon", "android": "icon.png" } }
```

### iOS assets and alternate icons

An app's own iOS asset catalog goes in an `ios/Assets.xcassets` folder next to `nsh.json`. Packages and the iOS
development host compile it into `Assets.car` together with the app's icon and launch screen.

Each icon set (`.appiconset`) in it is an alternate icon under its own name, for an app that lets the user pick its
icon:

```text
nsh.json
icon.png
ios/Assets.xcassets/
  Sunset.appiconset/
    Contents.json
    sunset.png
```

`Contents.json` names one 1024×1024 PNG, from which Xcode makes every size:

```json
{
  "images": [
    { "filename": "sunset.png", "idiom": "universal", "platform": "ios", "size": "1024x1024" }
  ],
  "info": { "author": "xcode", "version": 1 }
}
```

Rust code ([an nshm](./nshm.md) or the app's own) changes the icon with `UIApplication`'s `setAlternateIconName`,
here `"Sunset"`; `nil` gives the app's own back. The app's own icon still comes from `icon`, which alternates need.
The names `AppIcon` (or that of the `.icon` document), `LaunchBackground` and `LaunchImage` are for the sets NSH
writes from `icon` and `ios.launchScreen`.

### Android adaptive icons

`icon.android` also takes an adaptive icon, whose layers the launcher masks to its own shape (circle, squircle, ...).
Each layer is 108×108dp; the inner 72×72dp appears within the mask, and the outer 18dp on each side is left for the
launcher's visual effects. Keep the artwork within the central circle of 66dp: about 61% of the width, 264 pixels of a
432-pixel layer.

```json
{
  "icon": {
    "android": {
      "foreground": "icon-foreground.png",
      "background": "#ffffff",
      "monochrome": "icon-monochrome.png"
    }
  }
}
```

- `foreground`: a square PNG with a transparent background, ideally 432×432 or larger.
- `background`: a color (`"#rrggbb"`, `"#rrggbbaa"`) or a square PNG.
- `monochrome` (optional): the artwork in one color on transparent, which Android 13 and later tint for themed icons.

Only `icon.android` takes this form.

`--icon` replaces it for the target being packaged.

Without an icon, the system shows its default.

## Programs and other files

A desktop app that comes with a helper program, such as a language server or a local service, lists it in `nsh.json`
`assets`: the files and directories the app ships besides those it imports, relative to `nsh.json`. `macos`, `windows`
and `linux` add the files only their packages need:

```json
{
  "assets": ["worker/locales"],
  "macos": { "assets": ["worker/macos"] },
  "windows": { "assets": ["worker/windows"] },
  "linux": { "assets": ["worker/linux"] }
}
```

The app's code starts the program, by its `asset:/` URL:

```tsx
import process from "process";

const program = process.platform === "windows" ? "worker.exe" : "worker";
const worker = process.spawn(`asset:/worker/${process.platform}/${program}`);
```

What the app ships it may run: these programs need no [capability](./sandbox-and-capabilities.md).

Build the files before `nsh package`. It copies them with the app's other assets, keeping each directory's layout, so
the program finds its libraries and data relative to itself, and every package holds them: the archive, the installer
and the [update](./app-updates.md) archive. A path that leaves the app's directory or does not exist stops the package, and an empty directory is left out.
An [OTA update](./ota-updates.md) keeps the installed app's files; changing them takes a new app build.

An `asset:/` URL names the file wherever the package put it, in an argument too
([Processes](../modules/standard-modules.md#processes)). A Rust crate ships the files of its own `assets/` directory with [`registry.assets(assets!())`](./images-and-assets.md), under
`asset:/@<package>/`.

On macOS the files are in `Contents/Resources/nsh/assets/`. With `--sign`, `nsh package` signs every program, library,
framework and helper app among them, a crate's included, before the app, with Hardened Runtime as notarization requires.
Each keeps the entitlements it was signed with, so sign a program that needs some, such as a JavaScript runtime, with
them first. For an [unsigned package](#unsigned-packages), sign them before the app yourself.

## Launch screen

From the tap on the icon until the app's first frame, iOS shows the app's launch screen: the system's background
color in the app's appearance unless `nsh.json` gives one. `ios.launchScreen` sets its color and an image in the
middle of the screen, the same in both appearances or one for each:

```json
{
  "ios": {
    "launchScreen": {
      "background": { "light": "#ffffff", "dark": "#131312" },
      "image": { "light": "launch.png", "dark": "launch-dark.png" }
    }
  }
}
```

- `background` is `#rrggbb` or `#rrggbbaa`, or an object with `light` and `dark`.
- `image` is a PNG relative to `nsh.json`, or an object with `light` and `dark`. It is drawn for 3x screens: the
  system shows it at a third of its size in pixels, so a 288×288 PNG is 96×96 points, centered.

On iOS and Android, an object needs both `light` and `dark`. NSH warns about extra keys and ignores only those keys.
If either value is missing or invalid, NSH names it in the warning and skips that pair.

Both are compiled into the app's asset catalog with its icon and named in `UILaunchScreen`, which the app no longer
sets in `ios.infoPlist`. A launch screen that matches the app's first frame (its background, the same image in the
same place) makes the start look seamless. `appearance` picks which of the two the system shows.

On Android, `android.launchScreen` takes the same keys. The package gives the app a theme whose window background is
`background`, so the window matches the app's first frame from the tap on the icon on, and stays behind it. On Android
12 and later the system splash screen also uses `background` (behind the icon too), with `image` in the middle at the
same size as on iOS (a 288×288 PNG is 96×96 dp). Without `image` the splash screen shows the launcher icon. An app
that targets an API level below 31 has no splash screen to show `image` in, though the file is still checked. The dark
values apply in the system's dark mode, and `appearance` set to `light` or `dark` keeps that one.

```json
{
  "android": {
    "launchScreen": {
      "background": { "light": "#ffffff", "dark": "#131312" },
      "image": { "light": "launch.png", "dark": "launch-dark.png" }
    }
  }
}
```

## Camera, Bluetooth and other hardware

A packaged app declares the hardware NSH's own features use, from its `nsh.json`:

| Feature | iOS and macOS | Android |
|---|---|---|
| Web pages that capture media ([`capabilities.webview.media`](./sandbox-and-capabilities.md#webview)) | `NSMicrophoneUsageDescription`, `NSCameraUsageDescription`; on macOS the entitlements `com.apple.security.device.audio-input` and `com.apple.security.device.camera` | `RECORD_AUDIO`, `CAMERA` |
| [`Notifications`](../modules/nsh.md#notifications), when the app grants `notifications` or declares no capabilities | | `POST_NOTIFICATIONS` |

The [nshm](./nshm.md) an app installs add what their features need: `nsh-extra`'s `speech`, for example, the
microphone's and speech recognition's usage descriptions and `RECORD_AUDIO`. Every Android package also declares `INTERNET` and `ACCESS_NETWORK_STATE`. A usage description is what the system shows when the app first asks;
the app's `infoPlist` words it its own way ([above](#infoplist-keys-and-entitlements)).

On iOS and macOS, an app's own [Rust crate](./rust.md) reaches other hardware through the system's frameworks, with the
usage descriptions it needs in `infoPlist` and, on macOS, the entitlements in `entitlements`: the system ends an app
that reaches protected hardware without its usage description.

An Android app that uses other hardware embeds NSH in its own Gradle project
([Android](./android.md#embedding-in-an-android-app)), and an iOS app may do the same in its Xcode project
([iOS](./ios.md#embedding-in-an-ios-app)). That project owns `AndroidManifest.xml` and `Info.plist`, so it declares
what it uses there and writes the platform code itself: a camera preview is a [native component](./native-components.md),
and the app reaches everything else through [`host.call`](./ios.md#talking-to-the-app)
([on Android](./android.md#talking-to-the-app)).

## What is inside

A Rust app's package is its runner, built with your crate and its root mounted, and the assets its crates register
(`assets!()`). A TSX app's package holds its bytecode, its `capabilities.json` (when it declares capabilities) and the
assets it imports, next to the prebuilt runtime:

| Target | Runtime | A TSX app |
|---|---|---|
| iOS | the `nsh-ios-app` executable | `<Name>.app/nsh/bundle.nshc`, `nsh/assets/…` |
| Android | `classes.dex`, `lib/<abi>/libnsh.so` (without symbols; compressed in an APK, stored and 16 KB aligned in an App Bundle) | `assets/nsh/bundle.nshc`, `assets/nsh/assets/…` |
| macOS | the `nsh-macos-app` executable, renamed `<Name>` | `<Name>.app/Contents/Resources/nsh/bundle.nshc`, `nsh/assets/…` |
| Linux | the `nsh-linux-app` executable, renamed `<Name>` | `<Name>/nsh/bundle.nshc`, `nsh/assets/…` |
| Windows | the `nsh-windows-app.exe` executable, renamed `<Name>.exe` | `<Name>\nsh\bundle.nshc`, `nsh\assets\…` |
| Web | `nsh.<digest>.wasm`, `nsh.<digest>.js` | `<Name>/app.<digest>.js`, `assets/…`, `index.html` |

A packaged app registers no [native components](./native-components.md); for those, embed NSH in your own app.

## Logs

A packaged app logs its warnings, its errors and its `console.log` and `console.info` lines to the platform's log: the
unified log on macOS and iOS, under the app's id (Console, or `log stream --predicate 'subsystem == "com.example.notes"'`),
logcat on Android, the debugger's output on Windows, standard error on Linux and the browser console on the web. See
[A packaged app's logs](./dev-server-and-debugging.md#a-packaged-apps-logs).

Except on the web, errors in a TSX app's code are logged with positions in its bundle. `nsh package` writes the source
map that turns them into yours next to the package, as `<Name>-<target>.map`; keep it with each release
([Errors from a packaged app](./dev-server-and-debugging.md#errors-from-a-packaged-app)).

## Finding the runtime

A Rust app builds its own runners, and so does a TSX app's package when Cargo is on the machine: they build in the generated workspace's `runner` profile, `release` with fat LTO over one codegen unit and without the symbol table, so linking one again after a change takes minutes rather than seconds, for a smaller executable. Without symbols, a crash report or a `RUST_BACKTRACE` backtrace of a packaged app shows addresses instead of Rust function names (a panic's message and source location are still logged); set `CARGO_PROFILE_RUNNER_STRIP=false` when packaging to keep them. Android's `libnsh.so` is the exception: the APK's copy is stripped, and the whole library, symbol table included, stays in `symbols/<abi>/` for `ndk-stack` and Play Console ([Android](./android.md#packaging)). A Rust app's development session is the other exception: `nsh run --target android` rebuilds its library on every Rust change, so it links plain `release` — no LTO, many codegen units — into its own `android-rust-run/`; the `runner` profile stays what this section is about, the artifacts `nsh package` ships. For TSX apps, `nsh package` looks for the prebuilt runtime next to the CLI (`bin/../runtime` in the distribution). In a checkout of
NSH it uses `target/<triple>/<profile>` and `target/android/<profile>`, with the CLI's own profile (a debug CLI uses
debug runtimes): build them with `cargo build -p nsh-ios-app --target aarch64-apple-ios-sim` (or `aarch64-apple-ios`
for devices) and `cargo xtask android` (add `--release` for a release CLI); `nsh-macos-app` (on macOS), `nsh-linux-app` (on Linux) and `nsh-windows-app` (on Windows) are built for this
machine in `target/<profile>` (`cargo build -p nsh-macos-app`, `cargo build -p nsh-linux-app`, `cargo build -p nsh-windows-app`); the web runtime is built with the `web` profile whatever the CLI's, into `target/wasm32-unknown-unknown/web/`. The environment variable `NSH_RUNTIME`
points the CLI at another directory laid out like the distribution's `runtime/` (`ios/iphoneos`,
`ios/iphonesimulator`, `android/release`, `macos`, `linux`, `windows`, `gpui`, `web`, ...).

## Publish

`nsh package` stops at the installable file. Releasing it on a store is covered in [Publishing](./publish.md):
[App Store](./publish.md#publish-to-the-app-store), [Mac App Store](./publish.md#publish-to-the-mac-app-store),
[Google Play](./publish.md#publish-to-google-play), [Flathub](./publish.md#publish-to-flathub) and [Microsoft Store](./publish.md#publish-to-the-microsoft-store). Apps
outside a store are distributed as described above: [macOS](#sign-notarize-and-distribute),
[Windows](#sign-and-distribute), [Linux](#distribute) and [Web](#host-the-site).

## See also

- [Publishing](./publish.md): releasing on the App Store, the Mac App Store, Google Play, Flathub and the Microsoft Store
- [CLI](./cli.md): every command
- [App Updates](./app-updates.md): packaged apps that update themselves
- [OTA Updates](./ota-updates.md): new TSX for packaged apps, iOS and Android included, without a new build
- [Signed packages](./signed-packages.md): updates apps download
- [Project structure](./project-structure.md): `nsh.json` and the files of an app
- [Native components](./native-components.md): views of the host app inside an NSH app
