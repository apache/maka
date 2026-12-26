---
title: Android
description: Run TSX and Rust NSH apps on Android with Android views, on an emulator or a device, package them as an .apk, and embed them in an existing Android app with nsh.aar and NshView.
order: 40
group: platforms
---

# Android

NSH apps run on Android with ordinary Android views and `StaticLayout` text, from Android 8 (API 26), on `arm64-v8a`,
`armeabi-v7a` and `x86_64`. Whole apps written in TSX and in Rust run and package as on the other platforms, and an existing app
can embed modules in an `NshView` and load signed packages it downloads, under limits and capabilities it sets. On Android, `os()` is `Os::Android` (`platform.os` is `"android"` in TSX) and TSX's
`android={{…}}` props apply.

## Requirements

- **The Android SDK** (with `platforms;android-36`, build tools and `platform-tools`) and **a JDK**, on macOS, Windows
  or Linux. See [Installation](./installation.md#android).
- An emulator, or a device connected over `adb`.

## Running an app

A Rust app runs from its directory, a TSX app names its entry:

```sh
nsh run --target android               # a Rust app
nsh run App.tsx --target android       # a TSX app
```

Start an emulator or connect a device first (`adb devices` lists them). NSH uses the one `--device <serial>` or
`ANDROID_SERIAL` names, else the first one, and names the one it uses when several are connected. The app's views draw
only on a screen that is on and unlocked, so `nsh run`, `nsh test` and `nsh package --run` turn a sleeping screen on and
dismiss a lock screen that takes no credential; one with a PIN, pattern or password you unlock yourself (`nsh test`
stops at once and says so, `nsh run` warns). For a Rust app, `nsh`
builds the app's `libnsh.so` with your crate, installs the APK and starts it; a change to the crate's Rust code builds
and installs it again. For a TSX app, it installs a development host APK (rebuilt only when the runtime changes) and
forwards the dev server's port with `adb reverse`, so it works over USB without a shared network. Host-process
runtimes such as `apksim` (`droidsim`, connected via `adbd`) share `127.0.0.1` directly, so they skip the forward.
The app updates as you save, with logs in the terminal. The host is installed under the app's package (its `nsh.json` `id`), with its
`name` and Android `icon` in the launcher; a new name or icon rebuilds it
([Development hosts](./dev-server-and-debugging.md#nsh-run)).

These development builds carry `libnsh.so` without its debug info, which keeps their APKs small enough to update on an
emulator; the complete library is in `symbols/<abi>/` next to it, for `ndk-stack` and debuggers. When the device has no
room to update the shared development host (an app without an `id`), NSH uninstalls it and installs it again: it holds
only what the apps it runs wrote. An app's own APK is never uninstalled for you: the error says how to make room.

## Packaging

```sh
nsh package --target android --run             # a Rust app: .nsh/out/<Name>.apk, installed and launched
nsh package App.tsx --target android --run     # a TSX app
```

A Rust app's APK holds its own `libnsh.so`, built with your crate, whose activity mounts the root.

The APK is built with the SDK's build tools, without Gradle, and signed with the debug key unless you pass a release
keystore. Signing for release and icons: [Packaging](./packaging.md#android).

NSH builds `libnsh.so` with 16 KB ELF alignment. A release APK compresses its native libraries, which Android extracts
when it installs the app; development APKs and App Bundles keep them uncompressed on 16 KB ZIP boundaries.
A release APK carries `libnsh.so` without its symbol tables and debug info. The complete library sits next to the
runtime in `symbols/<abi>/libnsh.so` (a Rust app's in `.nsh/rust/android-rust-release/symbols/<abi>/`): give it to
`ndk-stack` or upload it to Play Console as native debug symbols to read native crash stacks.

## Upload to Google Play

`nsh publish android` uploads an Android App Bundle (`.aab`) to a Google Play track, internal testing unless `--track`
names another ([CLI](./cli.md#nsh-publish-android)):

```sh
export NSH_PLAY_CREDENTIALS=~/keys/play-service-account.json
nsh publish doctor android
nsh publish android .nsh/out/App.aab
nsh publish android --from internal --track production --rollout 0.1
nsh publish status android --json
```

The Play Console and service account setup, the upload key, tracks, staged rollouts, the store listing and common errors:
[Publish to Google Play](./publish.md#publish-to-google-play).

## Embedding in an Android app

An existing Android app can show NSH apps inside its own UI. The runtime ships as an Android library, `nsh.aar`: you
create a `com.longbridge.nsh.NshView` (a `FrameLayout`), add it to any layout and load a TSX app or a signed package
into it. An app written in Rust ships on Android as the APK `nsh package --target android` builds. The NSH app
renders with ordinary Android views next to your own.

Each `NshView` is one independent engine with its own JS VM; there are no global singletons, so several can run at
once.

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/host-app-light.svg" alt="One host app with two nsh views (NshAppView on iOS, NshView on Android): each is its own engine with its own thread, VM, limits and capabilities; the host grants capabilities, sets limits and registers native components such as a map.">
<img class="diagram diagram-dark" src="/diagrams/host-app-dark.svg" alt="One host app with two nsh views (NshAppView on iOS, NshView on Android): each is its own engine with its own thread, VM, limits and capabilities; the host grants capabilities, sets limits and registers native components such as a map.">
</div>

## Get the library

The distribution contains both variants:

```text
dist/nsh/embed/android/nsh.aar       release: bundles and signed packages
dist/nsh/embed/android/nsh-dev.aar   also connects to a `nsh dev` server
```

From a checkout of NSH you can build just the libraries:

```sh
cargo xtask android-embed    # writes dist/nsh/embed/android/{nsh,nsh-dev}.aar
```

`--no-dev` leaves out `nsh-dev.aar`. The default build has `arm64-v8a`, `armeabi-v7a` and `x86_64`; repeat `--abi` to build fewer.

The AAR holds the Java runtime and `libnsh.so` for `arm64-v8a`, `armeabi-v7a` and `x86_64`, with their symbols: the
app's Gradle build strips them when it packages the app and keeps the symbols for its crash reports. It declares the
`INTERNET` and `ACCESS_NETWORK_STATE` permissions, and the signature permission
`${applicationId}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION` (androidx's name, so the two merge) that keeps the receivers
registered at run time to the app before Android 13, and needs **API 26** (Android 8) or newer. It carries its R8 rules (`proguard.txt`), which a
minified build applies on its own: the native library finds the runtime's classes by name, so `com.longbridge.nsh`
stays as it is.

Add it to the app module, for example from a `libs` folder:

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation(files("libs/nsh-dev.aar"))
    releaseImplementation(files("libs/nsh.aar"))
}
```

## Ship a bundle with the app

Build the TSX app into the app's assets:

```sh
nsh build App.tsx --release --out app/src/main/assets/nsh
```

This writes `bundle.nshc` (bytecode), `bundle.js` (source), `bundle.js.map`, `capabilities.json` (when `nsh.json`
declares [capabilities](./sandbox-and-capabilities.md)) and `assets/` (the images and fonts the app imports).

## Show the app

```java
import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import com.longbridge.nsh.NshView;

public final class MainActivity extends Activity {
    private NshView nsh;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        nsh = new NshView(this);
        nsh.setErrorListener(message -> Log.e("nsh", message));
        setContentView(nsh);
        nsh.loadAssetBundle("nsh");   // runs assets/nsh/bundle.nshc
    }

    @Override
    protected void onDestroy() {
        nsh.destroy();
        super.onDestroy();
    }
}
```

In Kotlin:

```kotlin
class MainActivity : Activity() {
    private lateinit var nsh: NshView

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        nsh = NshView(this)
        nsh.setErrorListener { message -> Log.e("nsh", message) }
        setContentView(nsh)
        nsh.loadAssetBundle("nsh")
    }

    override fun onDestroy() {
        nsh.destroy()
        super.onDestroy()
    }
}
```

`NshView` can also sit inside any layout, below your own toolbar for example:

```java
LinearLayout column = new LinearLayout(this);
column.setOrientation(LinearLayout.VERTICAL);
column.addView(toolbar);
column.addView(nsh, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
setContentView(column);
```

The view's size is the app's window: NSH lays the app out at the view's size and again whenever it changes. Loading
again replaces the running app. The complete sample is
`examples/embed-android/src/com/longbridge/nsh/embeddemo/MainActivity.java`.

### Safe area in a host app

`NshView` takes its safe area from the window insets it receives: the system bars and the display cutout, less
whatever part of them the view does not sit under. The app reads the result with `safeAreaInsets()`, plus what the
host adds with `setAdditionalSafeAreaInsets`.

- **The window must draw under the system bars.** Apps that target Android 15 (API 35) are edge-to-edge by default.
  Before that, the host turns it on itself, for example with `EdgeToEdge.enable(activity)` from androidx, or
  `WindowCompat.setDecorFitsSystemWindows(getWindow(), false)`. Otherwise the bars sit outside the window and the safe
  area is 0.
- **Let the insets reach the view.** A listener on a parent that consumes the insets (returns
  `WindowInsetsCompat.CONSUMED`, or pads the parent and passes on smaller insets) leaves `NshView` a safe area of 0.
  Return the insets unchanged.
- **Align the host's own views with the same insets.** A host view next to the app (a `WebView` showing the same
  page) reads them with `ViewCompat.setOnApplyWindowInsetsListener`, returning the insets unchanged. Insets are in
  pixels; divide by `getResources().getDisplayMetrics().density` for dp, which is also the CSS pixel of a `WebView` at
  its default zoom:

```java
ViewCompat.setOnApplyWindowInsetsListener(webView, (v, insets) -> {
    Insets bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout());
    float density = v.getResources().getDisplayMetrics().density;
    // Hand bars.top / density and bars.bottom / density to the page as CSS variables.
    return insets;
});
```

## `NshView`

| Method | Description |
|---|---|
| `NshView(Context context)`, `NshView(Context context, boolean trace)` | Creates an empty view. `trace` logs the time of every commit. |
| `setErrorListener(ErrorListener listener)` | Receives the app's errors as text (load failures, uncaught JS exceptions, a VM stopped by a limit) on the UI thread. They are always logged. |
| `setAppErrorListener(AppErrorListener listener)` | Receives the same errors with their parts, as an `NshAppError`: `kind` (`LOAD`, `UNCAUGHT`, `STOPPED`, `HOT_UPDATE`, `ASSET`), `message`, `stack` (`null` without one) and `isFatal()`, true when the app did not start or was stopped. An app that threw an uncaught exception keeps running. Load another build from it: `nsh.setAppErrorListener(error -> { if (error.isFatal()) showFallback(); })`. With `setErrorListener` set too, both are called. |
| `setLimits(int memoryMb, int stackKb, int loadMs, int callMs, int maxNodes)` | VM limits of the apps loaded next; 0 keeps a default. |
| `setGrantedCapabilities(String json)` | The most the apps loaded next may do, as JSON in the form of `nsh.json`'s `capabilities`; `null` grants what each app declares. Returns `false` (and is ignored) for an invalid grant. |
| `setLocale(Locale locale)` | The app's language and region in place of the user's: `Intl`, `locale()` and the components follow it at once, and the apps loaded later start in it. `null` follows the system's. |
| `setFontScale(float scale)` | The text size in place of the system's font size (1 is the default): texts and inputs are laid out again at it and `fontScale()` reads it, at once and for the apps loaded later; lengths keep their size. `0` follows the system's. |
| `setUiScale(float scale)` | The interface zoom (1 is the default, 0.5 to 3): text, spacing, sizes, borders and images grow together and the app lays out in a view that many times smaller, at once and for the apps loaded later ([Interface zoom](./device-and-environment.md#interface-zoom)). |
| `setAdditionalSafeAreaInsets(int left, int top, int right, int bottom)` | Pixels the host adds to the safe area for its own UI floating over the view (a tab bar drawn over the content), like UIKit's `additionalSafeAreaInsets`: `safeAreaInsets()` reads them on top of the system bars the view sits under, so content can scroll under that UI and still end clear of it, and pages already shown follow a change. All `0` removes them. Call it on the UI thread. |
| `setThemeOverrides(String json)` | The host's brand over the app's [theme](./tailwind.md#theme-tokens): a theme file in the format of `nsh.json`'s `"theme"`. Its tokens win over the app's of the same names, in light and dark mode, and the app's others stay. Applies at once and to the apps loaded later; `null` gives the app its own theme back. Throws `IllegalArgumentException` for a file that does not parse. |
| `registerFont(byte[] data)` | Registers a font file (TrueType, OpenType, WOFF or WOFF2) the host ships. Apps name its family in `fontFamily` and do not bundle the file. A font registered before a load is in that app's first frame; one registered while an app runs is used from the next layout. Throws `IllegalArgumentException` when `data` is not a font. Registering the same file again does nothing. |
| `setStorageDirectory(File dir)` | Where the apps loaded next keep their [storage](../modules/nsh.md#storage); `null`: `files/nsh/<app id>` in the app's private directory, by the app's own id. |
| `setCacheOptions(NshCacheOptions options)` | Where the apps loaded next keep their caches, the [images they download](./images-and-assets.md#kept-on-disk), and how much each keeps. Build one with `NshCacheOptions.builder()`: `location(File)`, `systemLocation()` (the default: `nsh` in the cache directory, each app in `<app id>`) or `noDiskCache()`; `imagesMaxMegabytes(int)` (256 by default) or `imagesOff()`. |
| `loadAssetBundle(String dir)` | Runs `dir/bundle.nshc` from the APK's assets; app assets come from `dir/assets/`. Returns `false` if it cannot be read (also reported to the error listener). When `dir/assets/nsh-updater.json` is there, a newer [signed package](ota-updates.md) the app downloaded runs instead, on trial; one that fails is reported to the error listener and not run again. |
| `loadBundleFile(File file)` | Runs a `bundle.js` file; assets come from `assets/` next to it. Refuses `.nshc` files. |
| `runPackage(NshPackage pkg)` | Runs a verified signed package, replacing the running app. A package runs once. |
| `registerComponent(String name, NshComponent.Factory factory)` | Registers a [native component](./native-components.md). |
| `watchScroll(String nativeId, ScrollWatcher watcher)` | Follows and drives the app's `<Scroll>` with that `nativeID` from the UI thread, in the frame of the scroll ([Following a scroll view](#following-a-scroll-view)); `null` stops watching. |
| `setContentCulling(boolean enabled)` | Whether scroll views make the views of their content only near their viewport (`true`, the default) or all of it. Turned off, what is not made yet is made in the next frames, so the host can draw a whole scroll view (a long screenshot of the page from `NshScrollHandle.getContentView()`); turned on again, what is far away is given up. Applies at once and to the apps loaded later. |
| `setParams(Object params)` | The launch parameters of the apps loaded next (a `Map` or `JSONObject`): the app reads them at start as `host.params` ([`host`](../modules/nsh.md#host)). Returns `false` when they are not a JSON object. |
| `send(String name, Object data)` | Sends an event to the app (`host.on(name, …)`); kept until it listens, or for the next app while none runs. Any thread; returns `false` after `destroy()`. |
| `handle(String name, HostHandler handler)` | Handles the app's calls (`host.call`) and posts (`host.post`) of `name` on the UI thread; `null` removes the handler. The handler answers through its `NshHostReply`, once, from any thread. |
| `connectDevServer(String url)` | Development: loads from a `nsh dev` server and reloads on every change. Returns `false` with the release AAR. |
| `handleBack()` | Lets the app handle a back press (closes dialogs, pops pages, runs `BackHandler` listeners); returns whether it did. |
| `destroy()` | Stops the app and calls `destroy()` on each of its native components. The view can no longer be used. |

> [!IMPORTANT]
> Compiled bytecode (`.nshc`) only loads from the APK's own assets or from a signed package. Files on storage can be replaced,
> and QuickJS does not validate bytecode, so `loadBundleFile` takes JS source only. Code the app downloads should come
> as a [signed package](./signed-packages.md).

`setLimits`, `setGrantedCapabilities`, `setStorageDirectory` and `setCacheOptions` apply from the next load: call them before `loadAssetBundle` and friends.

Each app keeps its storage under its own id with no setting: a signed package under the id its release key's certificate vouches for, a bundle under the `id` of its `nsh.json` (`nsh/app.json` among the APK's assets, written by `nsh package`). Call `setStorageDirectory` to keep an app's data somewhere of the host's choosing:

```java
nsh.setStorageDirectory(new File(getFilesDir(), "nsh/com.example.orders"));
nsh.loadAssetBundle("orders");
```

## Talking to the app

The view and the app it runs talk through a channel of their own ([`host`](../modules/nsh.md#host)): launch
parameters the app reads at start, events from the host app, and calls and posts from the app, with JSON data (maps,
lists, strings, numbers and booleans on this side). It needs no view in the app and no native component.

```java
// Before loading: what the app opens first (`host.params` in TSX).
nsh.setParams(Map.of("conversation", intent.getStringExtra("conversation")));
nsh.loadAssetBundle("nsh");

// The app's `await host.call("user.profile", { id })`, on the UI thread.
nsh.handle("user.profile", (data, reply) -> {
    Object id = ((Map<?, ?>) data).get("id");
    api.profile(id, profile -> reply.resolve(Map.of("id", id, "name", profile.name)),
            error -> reply.reject(error.getMessage()));
});

// The app's `host.post("analytics", …)`: no answer.
nsh.handle("analytics", (data, reply) -> analytics.log(data));

// Later: the app hears `host.on("conversation.open", …)`.
nsh.send("conversation.open", Map.of("id", tappedConversation));
```

In Kotlin:

```kotlin
nsh.handle("user.profile") { data, reply ->
    val id = (data as Map<*, *>)["id"]
    lifecycleScope.launch {
        runCatching { api.profile(id) }
            .onSuccess { reply.resolve(mapOf("id" to id, "name" to it.name)) }
            .onFailure { reply.reject(it.message ?: "failed") }
    }
}
```

Handlers run on the UI thread; a call waits for its answer in the app without blocking either side. A reply that is
never given fails the call once it is collected, and a call of a name with no handler fails at once. Events of names
the app does not listen to yet are kept until it does, and events sent while no app runs (before `loadAssetBundle`,
during a reload) go to the next one.
## Following a scroll view

Native UI of the host sometimes moves with the app's content in every frame: a sheet under the page that the end of
the content pulls up, a header that collapses with it. Forwarding `onScroll` through JS to the host is a frame late,
so the host watches the app's `<Scroll>` by its `nativeID` instead and gets a `NshScrollHandle` to it. Everything runs
on the UI thread, in the frame of the scroll, without JS. The API is the same on iOS, in each platform's units.

Give the `<Scroll>` a `nativeID` (it names the view for native code; `testID` stays for tests):

```tsx
<Scroll nativeID="page">…</Scroll>
```

```java
nsh.watchScroll("page", new NshView.ScrollWatcher() {
    @Override
    public void onAttached(NshScrollHandle handle) {   // at once when it is there; again after a reload
        handle.addScrollListener(new NshScrollListener() {
            @Override
            public void onScroll(int scrollX, int scrollY, int dx, int dy) { sheet.follow(handle); }

            @Override
            public void onContentSizeChange(int contentWidth, int contentHeight) { sheet.follow(handle); }
        });
    }

    @Override
    public void onDetached() { sheet.reset(); }        // deleted, nativeID changed or the app stopped
});
```

| `NshScrollHandle` | |
|---|---|
| `getScrollX()`, `getScrollY()` | The offset from the start of the content, in px. |
| `getContentWidth()`, `getContentHeight()` | The content's size (at least the viewport's), in px. |
| `getViewportWidth()`, `getViewportHeight()` | The visible size, in px. |
| `getContentView()` | The view holding the content: the positions of the app's views inside are relative to it. |
| `scrollBy(int dx, int dy, boolean animated)` | Scrolls at once or with the platform's animation, clamped to the content, as the user's scroll would: the app's `onScroll` hears it. |
| `stopScrolling()` | Ends a fling or an animated scroll where it is; nothing at rest. |
| `addScrollListener(NshScrollListener l)`, `removeScrollListener(…)` | `onScroll(scrollX, scrollY, dx, dy)` on every offset change; `onContentSizeChange(contentWidth, contentHeight)` when the content gets larger or smaller without a scroll. |
| `isAlive()` | Whether the scroll view is still there with that `nativeID`; once it is not, reads give 0 and the rest does nothing. |

With several scroll views of the same `nativeID`, the newest one is watched. Desktop and web apps are not embedded,
so they have no such API.

## Theme overrides

One app embedded in several branded host apps takes each host's brand: the host gives the tokens its brand changes,
as a theme file in the format of `nsh.json`'s `"theme"` (shadcn/ui's `cssVars`, values as CSS writes them). They win
over the app's tokens of the same names; the app's other tokens stay. Colors and numbers the app's theme derives
from the tokens you override (`"ring": "var(--primary)"`, `"radius-sm": "calc(var(--radius) - 4px)"`) follow them,
and a `var()` in your overrides may name the app's own tokens. Give a token its dark-mode value under `dark` (one set only under `light` or `theme` is that color in both
modes; one set only under `dark` keeps the app's light-mode value):

```java
nsh.setThemeOverrides("{ \"cssVars\": {"
        + " \"theme\": { \"radius\": \"0.75rem\" },"
        + " \"light\": { \"primary\": \"#e11d48\", \"primary-foreground\": \"#ffffff\" },"
        + " \"dark\": { \"primary\": \"#fb7185\", \"primary-foreground\": \"#1c1917\" } } }");
nsh.loadAssetBundle("orders");
```

Call it before or after loading: classes such as `bg-primary` and `rounded-(--radius)` restyle at once, and every app
loaded later starts with the overrides in its first frame. `setThemeOverrides(null)` gives the app its own theme back.

## Links the app opens

The URLs the app opens ([`openUrl`](../modules/nsh.md#openurl), a `TextView`'s links with `links="open"`)
reach the view's `OpenUrlHandler` first, on the UI thread: return `true` when the host app handled the URL, such as by
routing it through its own router, and `false` for the system to open it with an `ACTION_VIEW` intent. Without a
handler the system opens every URL. URLs reach it after the app's `openUrl` capability allowed them.

```java
nsh.setOpenUrlHandler(url -> {
    Uri uri = Uri.parse(url);
    // The host app's own links open in the host app.
    if ("lb".equals(uri.getScheme()) || "longbridge.com".equals(uri.getHost())) {
        router.open(uri);
        return true;
    }
    return false;
});
```

## Runtime permissions from Rust

Android asks for a dangerous permission (the camera, the microphone, the location, nearby devices, contacts, ...) with
the system's prompt, and gives the answer only to the activity that asked: `AppActivity` in a packaged app, your own
activity when you embed `NshView`. Rust code that uses such an API (your app's crate, an extension) asks through
`permissions` of the `nsh-platform-android` crate (whose library is `nsh`), which asks with the activity in front, one
request at a time and across configuration changes:

```rust
use nsh::permissions::{self, Permission};

let answers = permissions::request(&["android.permission.RECORD_AUDIO"]).await?;
if answers[0] == Permission::Granted {
    // Record.
}
```

`state(name)` and `states(names)` answer without asking. A permission is `Default` (asking shows the prompt),
`Granted`, `Denied` (the user refused and Android asks no more: only the system's settings change it) or `Undeclared`.
Android grants only what the manifest declares: a permission it does not list answers `Undeclared`, without a prompt.
A request with no activity in front (the app is in the background), or whose activity finishes before the user
answers, fails with `PermissionError::NoActivity`. NSH's own prompts (notifications, a web page's camera and
microphone) ask the same way, so a request waits for one already showing.

## The JavaVM and Context from Rust

Rust crates for Android find the process's `JavaVM` and an `android.content.Context` through
[`ndk-context`](https://docs.rs/ndk-context) (`ndk_context::android_context()`): audio and sensor crates, keystores,
`robius-*`, and your own JNI code. NSH sets it once, when the first `NshView` is made, before your app's or an
extension's Rust code runs, to the VM and the application's `Context` (which outlives every activity):

```rust
let context = ndk_context::android_context();
// SAFETY: the VM lives as long as the process.
let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast()) }?;
let mut env = vm.attach_current_thread()?;
// SAFETY: a global reference NSH keeps for the life of the process.
let application = unsafe { jni::objects::JObject::from_raw(context.context().cast()) };
```

`ndk-context` holds one context per process and panics when it is set again, so do not call
`ndk_context::initialize_android_context` yourself in an NSH app. To show a system UI from the activity in front,
start one for a result through `activity` below, or ask for permissions through `permissions` above.

## Activities from Rust

Rust code that starts another app for a result (the camera app, a document picker) uses `activity` of the same crate.
`start_for_result(env, &intent)` starts it from the activity in front and resolves with its `ActivityResult` (the
result code and the intent the other app returned), across configuration changes; `can_start(env, &intent)` says
whether an installed app answers the intent. Android 11+ shows an app only the apps its manifest queries: a crate
declares its queries in its `Cargo.toml` ([What the packaged app needs](./nshm.md#what-the-packaged-app-needs)).
`output_file(env, name)` makes a new file in the app's cache with a `content://` URI the other app writes through the
app's file provider (`MediaStore.EXTRA_OUTPUT`); `content_uri(env, path)` is the `content://` URI and MIME type another
app reads an existing file of the app's own storage through (`EXTRA_STREAM` of a share or an "open with" intent),
`None` for a file outside it. `picker::prepare_image(path, name, &request)` prepares an image
file as `Picker.pickImages` does. `with_env(f)` runs `f` with the thread's JNI environment (code of the app and its nshm; other crates reach the VM through `ndk-context` above) and returns its result, or the JNI error (a Java exception is
logged and cleared). A request made while the app is in the background fails with `ActivityError::NoActivity`. `nsh-extra`'s camera
(`crates/nsh-extra/src/camera/android.rs`) uses all of them.

## Presenting from Rust

Rust code that shows system UI (a popup menu, a dialog, a share sheet) shows it from the surface whose code asked. In
a UI-thread task (`run_on_main_thread`), `nsh::presenting_activity(env)` is the activity that surface's view is in, to
show UI over when no element anchors it (`None` when the view is in no activity that can show anything), and
`nsh::native_view(env, node)` is the `View` of an element of that surface (the node of its `ref`, a `NodeRef` argument
of a module function; `ROOT_ID` for the surface's root view), in the surface or one of its modals: the anchor of a
popup that belongs to the element. Both give a global reference, `None` outside such a task, or the JNI error. Take
them while the task runs. They are for anchoring and presenting system UI only: a module never changes, re-parents, restyles or removes a view NSH owns.

## Java listeners in Rust

An Android API that calls back through an interface (a `Runnable` posted to the UI thread, a framework's
`...Listener`) takes an object `proxy::implement(env, &["android.speech.RecognitionListener"], handler)` makes: a Java
object implementing those interfaces whose calls reach `handler` (the method's name and its arguments) on the thread
Java makes them on, so the crate ships no Java of its own. Keep the `Proxy` it returns as long as Java may call it;
once it is dropped, its calls do nothing. `nsh-extra`'s speech recognition (`crates/nsh-extra/src/speech/android.rs`)
listens to `SpeechRecognizer` this way. Only interfaces can be implemented so: an API that takes an abstract class
(`UtteranceProgressListener`) needs a Java subclass, which the crate ships as a library
([Java code](./packaging.md#java-code)). A method that returns a primitive must get a value boxed as its type
(`java.lang.Boolean` for `boolean`): returning `None` there, or a call after the `Proxy` is dropped, throws a
`NullPointerException` in Java.

## Broadcasts in Rust

An Android API that answers with a broadcast (the app a chooser's `IntentSender` reports the user chose, a
`PendingIntent` an alarm or a notification sends back, a finished download) is heard by
`receiver::register(env, action, handler)`: a receiver of that action, registered on the application, whose
broadcasts reach `handler` (the broadcast `Intent`) on the UI thread, so the crate ships no `BroadcastReceiver`
subclass. It is not exported: it hears the app's own broadcasts (aim the `PendingIntent`'s intent at the app's
package) and the system's, never other apps'. On Android 12 and below that takes a signature permission, which the
runtime's manifest declares, so a broadcast another system app sends as itself (`DOWNLOAD_COMPLETE`, from the download
provider) may not arrive there. Keep the `Receiver` it returns while the broadcast may come; dropping it unregisters
it.

## Notifications from other code

[`Notifications`](../modules/nsh.md#notifications) reports presses of the notifications the app showed. Notifications
other code shows, such as a push service's SDK, open the app's launch activity (or the SDK's own activity, which opens
it) with their payload as the intent's extras. Those presses go to one handler that Rust code sets with
`nsh::notifications::set_foreign_handler`, never to `press`. Set it in the `#[native_module]` entry of the app's
crate, on the UI thread: a press that started the app waits for it.

```rust
use nsh::notifications::{ForeignNotification, ForeignNotificationHandler, set_foreign_handler};

struct Chats;

impl ForeignNotificationHandler for Chats {
    // The user pressed it, possibly starting the app.
    fn pressed(&self, notification: &ForeignNotification) {
        open_chat(&notification.extras["chat"]);
    }
}

set_foreign_handler(Chats);
```

`ForeignNotification` carries the intent's `extras` as JSON, its `action` and its `data` URI. Android does not say
which notification opened an activity, so NSH takes an intent for such a press when it has extras and no other
meaning: links (`ACTION_VIEW`, which reach `onLink`), shares and the system's other actions are not presses, nor is the
task opened again from Recents. Each intent is handed over once, so an activity recreated with it does not report it
again. The handler runs on the UI thread, and `set_foreign_handler` panics elsewhere. There is one handler, so the
app's crate owns it and passes presses on to the modules it uses; a later call replaces it. An app that embeds
`NshView` passes its activity's intents to `NshView.handleNotificationIntent` in `onCreate`, when `savedInstanceState`
is `null`, and in `onNewIntent`, which hands these presses over too.

## Limits

```java
// 128 MB heap, default stack, 10 s to load, 1 s per call, 50 000 nodes
nsh.setLimits(128, 0, 10_000, 1_000, 50_000);
```

The defaults are a 256 MB heap, a 4096 KB stack, 10 s to load, 2 s per call and 200 000 nodes. What each limit does
when it is hit: [Sandbox and capabilities](./sandbox-and-capabilities.md).

## Capabilities

```java
nsh.setGrantedCapabilities(
    "{\"network\": {\"hosts\": [\"api.example.com\"]}, \"webview\": {\"hosts\": [\"help.example.com\"]}}");
nsh.loadAssetBundle("nsh");
```

A request must be allowed both by what the app declares in its `nsh.json` and by the grant. See
[Sandbox and capabilities](./sandbox-and-capabilities.md).

## Signed packages

Verify downloaded packages off the UI thread, then run them on it:

```java
NshTrust trust = new NshTrust(new File(getFilesDir(), "nsh"));
trust.addRoot(rootPublicKey);   // the contents of root.pub from `nsh keygen`

executor.execute(() -> {
    try {
        NshPackage pkg = trust.openPackage(downloadedFile);
        runOnUiThread(() -> nsh.runPackage(pkg));
    } catch (NshPackage.RefusedException e) {
        Log.w("nsh", "refused: " + e.getMessage());   // the running app stays
    }
});
```

| API | Description |
|---|---|
| `new NshTrust(File stateDir)` | Opens or creates the trust store. Its state (newest revocation list, highest build accepted per app) persists there and packages' assets are extracted under it. Trusts no key until `addRoot`. Usable from any thread; `close()` when done. |
| `boolean addRoot(String publicKey)` | Trusts a root public key (base64, the contents of a `.pub` file). `false` for an invalid key. |
| `boolean updateRevocations(String json)` | Applies a revocation list from `nsh revoke`, signed by a trusted root and newer than the store's. |
| `NshPackage openPackage(File file) throws NshPackage.RefusedException` | Verifies, extracts the assets and accepts the package (older builds of the app are refused from then on). Slow for large packages: call it off the UI thread. |
| `static String getHostProfile()` | What this build offers packages, as JSON: its runtime version, the Rust nshm it links and its runtime parts, the [host profile](./signed-packages.md#native-code-a-package-needs) `openPackage` checks against. Send it to the service you fetch packages from, so it offers only packages this build runs. Any thread. |
| `NshPackage` | `appId`, `appName`, `version`, `build`; `close()` if it will not run. |

How keys, certificates and revocation work: [Signed packages](./signed-packages.md).

## Development

With `nsh-dev.aar`:

```java
if (BuildConfig.DEBUG) {
    nsh.connectDevServer("ws://127.0.0.1:8790/ws");
} else {
    nsh.loadAssetBundle("nsh");
}
```

Run `nsh dev App.tsx` on your computer. For an emulator or a USB device, forward the port so the device's own
`127.0.0.1` reaches the server:

```sh
adb reverse tcp:8790 tcp:8790
```

Otherwise use the LAN address `nsh dev` prints. Assets come from the dev server over plain HTTP, so `nsh-dev.aar`
declares `android:usesCleartextTraffic="true"`, which the manifest merger applies to the app (a network security
config of the app may override it). The release `nsh.aar` does not.

## Activity setup

- **Back button.** `NshView` gets back presses by itself while the app wants them (an open dialog, a pushed page, a
  `BackHandler` listener), and leaves them to the activity otherwise. With `android:enableOnBackInvokedCallback="true"`
  on Android 13 and newer it registers an `OnBackInvokedCallback`; elsewhere (Android 9 to 12, or the attribute
  off) it takes the back key before the activity's `onBackPressed`, so before AndroidX's `OnBackPressedDispatcher`
  and the fragments' callbacks. No forwarding is needed there, in an activity or a fragment. On Android 8 the activity
  hands its back presses to the view: `if (!nshView.handleBack()) super.onBackPressed();` in `onBackPressed`. A host
  that forwards presses to `handleBack()` on every version keeps working: a press goes to the app once.

  For predictive back on Android 13+, set `android:enableOnBackInvokedCallback="true"` on the `<application>`, as
  packaged NSH apps do.
- **Keyboard.** `NshView` scrolls focused inputs clear of the keyboard itself. Leave `android:windowSoftInputMode` unset
  or use `adjustResize`; with `adjustPan` the system moves the whole window instead.
- **Safe area.** The view reports as insets only the parts of the system bars and the keyboard that overlap it, so an
  `NshView` below a toolbar gets no top inset. For edge-to-edge content, draw behind the system bars and let the app use
  `env(safe-area-inset-*)` padding / `safeAreaInsets()` (`safe_area()` in Rust).
- **Hidden system bars.** The status and navigation bars the host hid stay hidden while a dialog or an alert of the
  app's is open. An app that sets [`statusBar`](../modules/nsh-base.md#status-bar) decides on the status bar itself.
- **Configuration changes.** An activity recreated on rotation or a theme change destroys the view, and the app starts
  again from scratch. To keep it running, declare the changes the activity handles itself; packaged NSH apps use:

  ```xml
  <activity android:name=".MainActivity"
      android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|uiMode|density|fontScale|fontWeightAdjustment|locale|layoutDirection"
      android:windowSoftInputMode="adjustResize" />
  ```

  `NshView` follows the new size, color scheme, font scale, bold text setting, display density and layout direction
  itself; the app keeps its state. `fontWeightAdjustment` (the bold text setting) needs `compileSdk` 31 or later; leave
  it out with an earlier one. Scroll positions are restored in logical coordinates within the new content bounds.
  Sticky views and open modal windows follow the new density too.
- **Screenshots.** Where the window the view is in has `FLAG_SECURE`, the dialogs and alerts the app opens over it are
  kept out of screenshots, recordings and Recents too. They take the flag as they open: set it before.
- **Lifecycle.** Call `destroy()` when the hosting activity or fragment goes away.

## See also

- [Publish to Google Play](./publish.md#publish-to-google-play)
- [Building with Rust](./rust.md)
- [Embedding in iOS apps](./ios.md)
- [Native components](./native-components.md)
- [Signed packages](./signed-packages.md)
- [Packaging](./packaging.md): a standalone APK without writing any Java
