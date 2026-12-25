---
title: Android
description: 在 Android 上用 Android 视图运行 TSX 和 Rust 编写的 NSH 应用（模拟器或真机），打包成 .apk，并通过 nsh.aar 和 NshView 嵌入现有 Android 应用。
order: 40
group: platforms
---

# Android

NSH 应用在 Android 上用普通的 Android 视图和 `StaticLayout` 文本运行，要求 Android 8（API 26）及以上，支持 `arm64-v8a`、
`armeabi-v7a` 和 `x86_64`。用 TSX 和 Rust 编写的完整应用，运行和打包方式与其他平台相同；现有应用也可以在 `NshView` 中嵌入模块，加载它下载的签名包，并按自己设定的限制和能力运行它们。在
Android 上，`os()` 是 `Os::Android`（TSX 中 `platform.os` 是 `"android"`），TSX 的 `android={{…}}` 属性生效。

## 环境要求

- **Android SDK**（包括 `platforms;android-36`、build tools 和 `platform-tools`）和 **JDK**，可在 macOS、Windows 或 Linux
  上使用。见[安装](./installation.md#android)。
- 一个模拟器，或通过 `adb` 连接的设备。

## 运行应用

Rust 应用在自己的目录里运行，TSX 应用写明入口：

```sh
nsh run --target android               # Rust 应用
nsh run App.tsx --target android       # TSX 应用
```

先启动模拟器或连接设备（`adb devices` 会列出它们）。应用的视图只在亮着且已解锁的屏幕上绘制，所以 `nsh run`、`nsh test` 和
`nsh package --run` 会点亮熄灭的屏幕，并关掉不需要凭据的锁屏；设了 PIN、图案或密码的锁屏需要你自己解锁（`nsh test` 会立即停下并说明，
`nsh run` 给出警告）。NSH 使用 `--device <serial>` 或 `ANDROID_SERIAL` 指定的那台，否则使用第一台；
连着多台时会提示用的是哪一台。对 Rust 应用，`nsh` 用你的 crate 构建应用的 `libnsh.so`，
安装 APK 并启动它；修改 crate 的 Rust 代码会重新构建并安装。对 TSX 应用，`nsh` 会安装一个开发宿主 APK（只在运行时变化时重新构建），并通过
`adb reverse` 转发开发服务器的端口，因此通过 USB 即可工作，无需共享网络。像 `apksim`（`droidsim`，通过 `adbd` 连接）这样的宿主进程运行时直接共用 `127.0.0.1`，不需要转发。
你保存时应用会更新，日志显示在终端中。宿主以应用的包名
（`nsh.json` 的 `id`）安装，启动器里显示应用的 `name` 和 Android `icon`；名称或图标变了会重新构建宿主
（[开发宿主](./dev-server-and-debugging.md#nsh-run)）。

这些开发构建中的 `libnsh.so` 不带调试信息，APK 因此小到能在模拟器上更新；完整的库在它旁边的 `symbols/<abi>/` 中，供 `ndk-stack`
和调试器使用。设备没有空间更新共用的开发宿主（应用没有 `id` 时）时，NSH 会先卸载它再重新安装：它只保存所运行应用写下的数据。应用自己的 APK 从不会被自动卸载：
错误信息会说明如何腾出空间。

## 打包

```sh
nsh package --target android --run             # Rust 应用：.nsh/out/<Name>.apk，安装并启动
nsh package App.tsx --target android --run     # TSX 应用
```

Rust 应用的 APK 带有它自己的 `libnsh.so`，用你的 crate 构建，其中的 activity 挂载根组件。

APK 用 SDK 的 build tools 构建，不需要 Gradle；除非传入发布用的 keystore，否则用调试密钥签名。发布签名和图标见[打包](./packaging.md#android)。

NSH 以 16 KB ELF 对齐构建 `libnsh.so`。发布版 APK 中的原生库经过压缩，由 Android 在安装应用时解出；开发版 APK 和 App Bundle
中的原生库不压缩，按 16 KB ZIP 边界存放。
release APK 中的 `libnsh.so` 不带符号表和调试信息。完整的库位于运行时旁的 `symbols/<abi>/libnsh.so`（Rust 应用的在
`.nsh/rust/android-rust-release/symbols/<abi>/`）：把它交给 `ndk-stack`，或作为原生调试符号上传到 Play Console，即可还原原生崩溃堆栈。

## 上传到 Google Play

`nsh publish android` 把 Android App Bundle（`.aab`）上传到 Google Play 的某个轨道，未用 `--track` 指定时为内部测试（[CLI](./cli.md#nsh-publish-android)）：

```sh
export NSH_PLAY_CREDENTIALS=~/keys/play-service-account.json
nsh publish doctor android
nsh publish android .nsh/out/App.aab
nsh publish android --from internal --track production --rollout 0.1
nsh publish status android --json
```

Play Console 与服务账号的准备、上传密钥、轨道、分阶段发布、商店文案和常见错误见[发布到 Google Play](./publish.md#publish-to-google-play)。

## 嵌入 Android 应用

现有的 Android 应用可以在自己的界面中显示 NSH 应用。运行时以 Android 库 `nsh.aar` 的形式提供：创建一个
`com.longbridge.nsh.NshView`（一个 `FrameLayout`），把它加到任意布局中，再往里加载一个 TSX 应用或签名包即可。用 Rust 编写的应用在
Android 上以 `nsh package --target android` 构建的 APK 发布。NSH 应用用普通的 Android
视图渲染，与你自己的视图并列。

每个 `NshView` 都是一个独立的引擎，拥有自己的 JS VM；没有全局单例，所以可以同时运行多个。

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/host-app-light.svg" alt="一个宿主应用里有两个 nsh 视图（iOS 上是 NshAppView，Android 上是 NshView）：每个都是独立的引擎，有自己的线程、虚拟机、限制和能力；宿主授予能力、设置限制，并注册地图这样的原生组件。">
<img class="diagram diagram-dark" src="/diagrams/host-app-dark.svg" alt="一个宿主应用里有两个 nsh 视图（iOS 上是 NshAppView，Android 上是 NshView）：每个都是独立的引擎，有自己的线程、虚拟机、限制和能力；宿主授予能力、设置限制，并注册地图这样的原生组件。">
</div>

## 获取库

发行包中包含两个版本：

```text
dist/nsh/embed/android/nsh.aar       release: bundles and signed packages
dist/nsh/embed/android/nsh-dev.aar   also connects to a `nsh dev` server
```

如果你有 NSH 的源码，可以只构建这两个库：

```sh
cargo xtask android-embed    # writes dist/nsh/embed/android/{nsh,nsh-dev}.aar
```

`--no-dev` 不构建 `nsh-dev.aar`。默认包含 `arm64-v8a`、`armeabi-v7a` 和 `x86_64`；重复 `--abi` 可以少构建几个。

AAR 包含 Java 运行时以及适用于 `arm64-v8a`、`armeabi-v7a` 和 `x86_64` 的 `libnsh.so`，库中带有符号：应用的 Gradle
构建在打包时去除符号，并保留它们用于崩溃报告。它声明了 `INTERNET` 和
`ACCESS_NETWORK_STATE` 权限，以及在 Android 13 之前让运行时注册的接收器只对应用自己开放的签名级权限
`${applicationId}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION`（与 androidx 同名，二者会合并），要求 **API 26**（Android 8）或更高版本。它自带 R8 规则（`proguard.txt`），开启混淆的构建会自动应用：原生库按名字
查找运行时的类，因此 `com.longbridge.nsh` 保持原样。

把它加入应用模块，例如从 `libs` 文件夹引入：

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation(files("libs/nsh-dev.aar"))
    releaseImplementation(files("libs/nsh.aar"))
}
```

## 随应用附带 bundle

把 TSX 应用构建到应用的 assets 中：

```sh
nsh build App.tsx --release --out app/src/main/assets/nsh
```

这会写出 `bundle.nshc`（字节码）、`bundle.js`（源码）、`bundle.js.map`、`capabilities.json`（当 `nsh.json`
声明了[能力](./sandbox-and-capabilities.md)时）以及 `assets/`（应用导入的图片和字体）。

## 显示应用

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

Kotlin 写法：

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

`NshView` 也可以放在任意布局中，例如放在你自己的工具栏下方：

```java
LinearLayout column = new LinearLayout(this);
column.setOrientation(LinearLayout.VERTICAL);
column.addView(toolbar);
column.addView(nsh, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
setContentView(column);
```

视图的尺寸就是应用的窗口：NSH 按视图的尺寸布局应用，尺寸变化时重新布局。再次加载会替换正在运行的应用。完整示例见
`examples/embed-android/src/com/longbridge/nsh/embeddemo/MainActivity.java`。

### 宿主应用中的安全区域

`NshView` 的安全区域来自它收到的 window insets：系统栏和刘海区域，减去视图没有压在下面的部分。应用用
`safeAreaInsets()` 读取结果，再加上宿主用 `setAdditionalSafeAreaInsets` 额外设置的部分。

- **窗口要画到系统栏下面。** 目标 Android 15（API 35）的应用默认就是 edge-to-edge。更早的版本要由宿主自己打开，
  例如用 androidx 的 `EdgeToEdge.enable(activity)`，或 `WindowCompat.setDecorFitsSystemWindows(getWindow(), false)`。
  否则系统栏在窗口外面，安全区域为 0。
- **让 insets 传到视图。** 父视图上的监听器如果消费了 insets（返回 `WindowInsetsCompat.CONSUMED`，或给父视图加
  padding 后往下传更小的 insets），`NshView` 的安全区域就是 0。请原样返回 insets。
- **宿主自己的视图用同样的 insets 对齐。** 和应用并排的宿主视图（例如显示同一页面的 `WebView`）用
  `ViewCompat.setOnApplyWindowInsetsListener` 读取，并原样返回 insets。insets 的单位是像素；除以
  `getResources().getDisplayMetrics().density` 得到 dp，也就是默认缩放下 `WebView` 的 CSS 像素：

```java
ViewCompat.setOnApplyWindowInsetsListener(webView, (v, insets) -> {
    Insets bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout());
    float density = v.getResources().getDisplayMetrics().density;
    // 把 bars.top / density 和 bars.bottom / density 作为 CSS 变量交给页面。
    return insets;
});
```

## `NshView`

| 方法 | 说明 |
|---|---|
| `NshView(Context context)`、`NshView(Context context, boolean trace)` | 创建一个空视图。`trace` 会记录每次提交的耗时。 |
| `setErrorListener(ErrorListener listener)` | 在 UI 线程上以文本接收应用的错误（加载失败、未捕获的 JS 异常、VM 因触及限制而停止）。错误总会写入日志。 |
| `setAppErrorListener(AppErrorListener listener)` | 以 `NshAppError` 接收同样的错误，各部分分开给出：`kind`（`LOAD`、`UNCAUGHT`、`STOPPED`、`HOT_UPDATE`、`ASSET`）、`message`、`stack`（没有调用栈时为 `null`）和 `isFatal()`；应用没有启动或已被停止时 `isFatal()` 为 true。抛出未捕获异常的应用会继续运行。可以在监听器里加载另一个构建：`nsh.setAppErrorListener(error -> { if (error.isFatal()) showFallback(); })`。同时设置了 `setErrorListener` 时，两个都会被调用。 |
| `setLimits(int memoryMb, int stackKb, int loadMs, int callMs, int maxNodes)` | 接下来加载的应用的 VM 限制；传 0 表示使用默认值。 |
| `setGrantedCapabilities(String json)` | 接下来加载的应用最多能做什么，JSON 格式与 `nsh.json` 的 `capabilities` 相同；`null` 表示授予每个应用所声明的能力。授权无效时返回 `false`（并被忽略）。 |
| `setLocale(Locale locale)` | 代替用户设置的语言和地区：`Intl`、`locale()` 和组件立即跟随，此后加载的应用也从它开始。`null` 跟随系统。 |
| `setFontScale(float scale)` | 代替系统字体大小的文字大小（1 为默认）：文字和输入框按它重新排版，`fontScale()` 读到它，立即生效，此后加载的应用也一样；长度保持原样。`0` 跟随系统。 |
| `setUiScale(float scale)` | 界面缩放（1 为默认，范围 0.5 到 3）：文字、间距、尺寸、边框和图片一起放大，应用在相应缩小的视图中布局，立即生效，此后加载的应用也一样（[界面缩放](./device-and-environment.md#界面缩放)）。 |
| `setAdditionalSafeAreaInsets(int left, int top, int right, int bottom)` | 宿主为自己悬浮在视图上方的界面（如盖在内容上的底部标签栏）额外加到安全区的像素，类似 UIKit 的 `additionalSafeAreaInsets`：`safeAreaInsets()` 读到的是系统栏覆盖部分加上它，内容可以滚到这些界面下方、末尾仍不被遮挡；修改后已显示的页面也会跟着更新。全部传 `0` 即移除。须在 UI 线程调用。 |
| `setThemeOverrides(String json)` | 把宿主的品牌加在应用的[主题](./tailwind.md#主题-token)之上：格式与 `nsh.json` 的 `"theme"` 相同的主题文件。其中的 token 在浅色和深色模式下都覆盖应用的同名 token，应用的其他 token 保持不变。立即生效，并作用于之后加载的应用；`null` 恢复应用自己的主题。文件无法解析时抛出 `IllegalArgumentException`。 |
| `registerFont(byte[] data)` | 注册宿主自带的字体文件（TrueType、OpenType、WOFF 或 WOFF2）。应用在 `fontFamily` 里写它的字体族名，不必把文件打进 bundle。加载前注册的字体在该应用的第一帧就可用；应用运行中注册的，从下一次排版开始使用。`data` 不是字体时抛出 `IllegalArgumentException`。同一文件再注册一次不会重复加入。 |
| `setStorageDirectory(File dir)` | 接下来加载的应用保存其[存储](../modules/nsh.md#storage)的目录；`null`：应用私有目录内的 `files/nsh/<app id>`，按应用自己的 id。 |
| `setCacheOptions(NshCacheOptions options)` | 接下来加载的应用保存缓存（[下载的图片](./images-and-assets.md#磁盘缓存)）的位置和每种缓存的大小。用 `NshCacheOptions.builder()` 构建：`location(File)`、`systemLocation()`（默认：缓存目录中的 `nsh`，每个应用在 `<app id>`）或 `noDiskCache()`；`imagesMaxMegabytes(int)`（默认 256）或 `imagesOff()`。 |
| `loadAssetBundle(String dir)` | 运行 APK assets 中的 `dir/bundle.nshc`；应用资源取自 `dir/assets/`。无法读取时返回 `false`（也会报告给错误监听器）。若有 `dir/assets/nsh-updater.json`，则改为运行应用已下载的更新的[签名包](ota-updates.md)，先试运行；失败的包会报给错误监听器，之后不再运行。 |
| `loadBundleFile(File file)` | 运行一个 `bundle.js` 文件；资源取自同目录下的 `assets/`。拒绝 `.nshc` 文件。 |
| `runPackage(NshPackage pkg)` | 运行一个已验证的签名包，替换正在运行的应用。一个包只能运行一次。 |
| `registerComponent(String name, NshComponent.Factory factory)` | 注册一个[原生组件](./native-components.md)。 |
| `watchScroll(String nativeId, ScrollWatcher watcher)` | 在 UI 线程、滚动的同一帧跟随并驱动应用中带该 `nativeID` 的 `<Scroll>`（[跟随滚动视图](#跟随滚动视图)）；传 `null` 停止。 |
| `setContentCulling(boolean enabled)` | 滚动视图是只创建视口附近内容的视图（`true`，默认），还是创建全部内容。关闭后，尚未创建的内容在之后几帧里创建，宿主即可绘制整个滚动视图（如从 `NshScrollHandle.getContentView()` 截整页长图）；重新开启后，远处的内容会被释放。立即生效，也作用于之后加载的应用。 |
| `setParams(Object params)` | 之后加载的应用的启动参数（`Map` 或 `JSONObject`）：应用在启动时以 `host.params` 读取（[`host`](../modules/nsh.md#host)）。不是 JSON 对象时返回 `false`。 |
| `send(String name, Object data)` | 向应用发送一个事件（`host.on(name, …)`）；应用开始监听前会一直保留，没有应用运行时留给下一个应用。可在任意线程调用；`destroy()` 后返回 `false`。 |
| `handle(String name, HostHandler handler)` | 在 UI 线程处理应用对 `name` 的调用（`host.call`）和投递（`host.post`）；传 `null` 移除处理函数。处理函数通过它的 `NshHostReply` 在任意线程回答一次。 |
| `connectDevServer(String url)` | 开发用：从 `nsh dev` 服务器加载，每次修改后重新加载。使用 release 版 AAR 时返回 `false`。 |
| `handleBack()` | 让应用处理返回键（关闭对话框、弹出页面、执行 `BackHandler` 监听器）；返回它是否处理了。 |
| `destroy()` | 停止应用，并对它的每个原生组件调用 `destroy()`。此后该视图不能再使用。 |

> [!IMPORTANT]
> 编译字节码（`.nshc`）只能从 APK 自身的 assets 或签名包中加载。存储上的文件可能被替换，而 QuickJS 不校验字节码，所以
> `loadBundleFile` 只接受 JS 源码。应用下载的代码应以[签名包](./signed-packages.md)的形式提供。

`setLimits`、`setGrantedCapabilities`、`setStorageDirectory` 和 `setCacheOptions` 从下一次加载开始生效：请在 `loadAssetBundle` 等方法之前调用。

每个应用无需任何设置就按自己的 id 保存存储：签名包使用其发布密钥证书担保的 id，bundle 使用其 `nsh.json` 中的 `id`（`nsh package` 写入 APK assets 的 `nsh/app.json`）。如果宿主想把应用的数据放到自己选择的位置，调用 `setStorageDirectory`：

```java
nsh.setStorageDirectory(new File(getFilesDir(), "nsh/com.example.orders"));
nsh.loadAssetBundle("orders");
```

## 与应用通信

视图与它运行的应用通过一条专属通道通信（[`host`](../modules/nsh.md#host)）：应用在启动时读取的启动参数、宿主应用发来的事件，以及应用发出的调用和投递，数据都是 JSON（在这一侧是 map、list、字符串、数字和布尔值）。应用里不需要任何视图，也不需要原生组件。

```java
// 加载之前：应用首先打开的内容（TSX 中的 `host.params`）。
nsh.setParams(Map.of("conversation", intent.getStringExtra("conversation")));
nsh.loadAssetBundle("nsh");

// 应用的 `await host.call("user.profile", { id })`，在 UI 线程处理。
nsh.handle("user.profile", (data, reply) -> {
    Object id = ((Map<?, ?>) data).get("id");
    api.profile(id, profile -> reply.resolve(Map.of("id", id, "name", profile.name)),
            error -> reply.reject(error.getMessage()));
});

// 应用的 `host.post("analytics", …)`：没有回答。
nsh.handle("analytics", (data, reply) -> analytics.log(data));

// 之后：应用通过 `host.on("conversation.open", …)` 收到它。
nsh.send("conversation.open", Map.of("id", tappedConversation));
```

Kotlin 写法：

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

处理函数在 UI 线程运行；调用在应用中等待回答，不会阻塞任何一方。始终没有给出的 reply 在被回收时让调用失败，没有处理函数的名称的调用会立即失败。应用尚未监听的名称的事件会保留到它开始监听，没有应用运行时（`loadAssetBundle` 之前、重新加载期间）发送的事件交给下一个应用。
## 跟随滚动视图

宿主的原生界面有时要逐帧跟着应用的内容移动：页面下方一个由内容末尾拉起的面板，或随内容收起的页头。把 `onScroll` 经 JS
转给宿主会晚一帧，所以宿主按 `nativeID` 监听应用的 `<Scroll>`，拿到它的 `NshScrollHandle`。一切都在 UI 线程、滚动的同一帧里进行，
不经过 JS。iOS 上的 API 与此相同，单位按各平台习惯。

给 `<Scroll>` 设置 `nativeID`（供原生代码识别视图；`testID` 仍只用于测试）：

```tsx
<Scroll nativeID="page">…</Scroll>
```

```java
nsh.watchScroll("page", new NshView.ScrollWatcher() {
    @Override
    public void onAttached(NshScrollHandle handle) {   // 已存在时立即回调；重新加载后再次回调
        handle.addScrollListener(new NshScrollListener() {
            @Override
            public void onScroll(int scrollX, int scrollY, int dx, int dy) { sheet.follow(handle); }

            @Override
            public void onContentSizeChange(int contentWidth, int contentHeight) { sheet.follow(handle); }
        });
    }

    @Override
    public void onDetached() { sheet.reset(); }        // 被删除、nativeID 改变或应用停止
});
```

| `NshScrollHandle` | |
|---|---|
| `getScrollX()`、`getScrollY()` | 从内容起点算起的偏移，单位 px。 |
| `getContentWidth()`、`getContentHeight()` | 内容尺寸（至少为视口尺寸），单位 px。 |
| `getViewportWidth()`、`getViewportHeight()` | 可见尺寸，单位 px。 |
| `getContentView()` | 承载内容的视图：应用中视图的位置都相对于它。 |
| `scrollBy(int dx, int dy, boolean animated)` | 立即或以平台动画滚动，按内容范围夹取，与用户滚动一样：应用的 `onScroll` 会收到。 |
| `stopScrolling()` | 让惯性滚动或动画滚动停在当前位置；静止时什么也不做。 |
| `addScrollListener(NshScrollListener l)`、`removeScrollListener(…)` | 每次偏移变化调用 `onScroll(scrollX, scrollY, dx, dy)`；内容未经滚动变大或变小时调用 `onContentSizeChange(contentWidth, contentHeight)`。 |
| `isAlive()` | 滚动视图是否仍在且仍是该 `nativeID`；不在之后，读取返回 0，其余操作不起作用。 |

同一 `nativeID` 有多个滚动视图时，监听最新的那个。桌面和 Web 应用不做嵌入，没有这套 API。

## 主题覆盖

嵌入在多个品牌宿主应用中的同一个应用会采用各个宿主的品牌：宿主给出其品牌要改的 token，格式与 `nsh.json` 的 `"theme"` 相同的主题文件（shadcn/ui 的 `cssVars`，值按 CSS 的写法）。它们覆盖应用的同名 token，应用的其他 token 保持不变。应用主题中由被覆盖的 token 派生的颜色和数值（`"ring": "var(--primary)"`、`"radius-sm": "calc(var(--radius) - 4px)"`）会随覆盖变化，覆盖中的 `var()` 也可以引用应用自己的 token。在 `dark` 下给出 token 的深色模式值（只在 `light` 或 `theme` 下设置的 token 在两种模式下都是这个颜色；只在 `dark` 下设置的 token 保留应用的浅色模式值）：

```java
nsh.setThemeOverrides("{ \"cssVars\": {"
        + " \"theme\": { \"radius\": \"0.75rem\" },"
        + " \"light\": { \"primary\": \"#e11d48\", \"primary-foreground\": \"#ffffff\" },"
        + " \"dark\": { \"primary\": \"#fb7185\", \"primary-foreground\": \"#1c1917\" } } }");
nsh.loadAssetBundle("orders");
```

在加载之前或之后调用都可以：`bg-primary`、`rounded-(--radius)` 等类名立即更新样式，之后加载的每个应用在第一帧就带有这些覆盖。`setThemeOverrides(null)` 恢复应用自己的主题。

## 应用打开的链接

应用打开的 URL（[`openUrl`](../modules/nsh.md#openurl)，以及 `links="open"` 的 `TextView` 中的链接）先交给视图的 `OpenUrlHandler`，在 UI 线程调用：宿主应用自己处理了这个 URL（例如交给自己的路由）时返回 `true`，返回 `false` 则由系统用 `ACTION_VIEW` Intent 打开。没有设置处理函数时，所有 URL 都由系统打开。到达这里的 URL 都已通过应用的 `openUrl` 能力检查。

```java
nsh.setOpenUrlHandler(url -> {
    Uri uri = Uri.parse(url);
    // 宿主应用自己的链接在宿主应用里打开。
    if ("lb".equals(uri.getScheme()) || "longbridge.com".equals(uri.getHost())) {
        router.open(uri);
        return true;
    }
    return false;
});
```

## 在 Rust 中申请运行时权限

Android 用系统提示框申请危险权限（相机、麦克风、位置、附近设备、通讯录等），并且只把结果交给发起申请的 activity：打包的应用里是
`AppActivity`，嵌入 `NshView` 时是你自己的 activity。使用这类 API 的 Rust 代码（应用自己的 crate、扩展）通过
`nsh-platform-android` crate（其库名为 `nsh`）的 `permissions` 申请：它通过前台的 activity 申请，一次一个，并能跨越配置变更：

```rust
use nsh::permissions::{self, Permission};

let answers = permissions::request(&["android.permission.RECORD_AUDIO"]).await?;
if answers[0] == Permission::Granted {
    // 录音。
}
```

`state(name)` 和 `states(names)` 不申请，只返回当前状态。权限的状态是 `Default`（申请时会显示提示框）、`Granted`、`Denied`
（用户拒绝过，Android 不再询问：只有系统设置能改变它）或 `Undeclared`。Android 只授予 manifest 声明的权限：未声明的权限返回
`Undeclared`，不显示提示框。前台没有 activity（应用在后台），或 activity 在用户回答前结束时，申请以 `PermissionError::NoActivity`
失败。NSH 自己的提示框（通知、网页的相机和麦克风）也这样申请，所以一个申请会等前面正在显示的提示框结束。

## 在 Rust 中获取 JavaVM 和 Context

Android 上的 Rust crate 通过 [`ndk-context`](https://docs.rs/ndk-context)（`ndk_context::android_context()`）获取进程的
`JavaVM` 和一个 `android.content.Context`：音频和传感器 crate、密钥库、`robius-*`，以及你自己的 JNI 代码。NSH 在创建第一个
`NshView` 时设置一次，早于应用或扩展的 Rust 代码运行，设置为 VM 和应用的 `Context`（它比任何 activity 都活得久）：

```rust
let context = ndk_context::android_context();
// SAFETY: VM 与进程同寿。
let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast()) }?;
let mut env = vm.attach_current_thread()?;
// SAFETY: NSH 在进程的整个生命周期内保留的全局引用。
let application = unsafe { jni::objects::JObject::from_raw(context.context().cast()) };
```

`ndk-context` 每个进程只保存一个 context，再次设置会 panic，所以在 NSH 应用中不要自己调用
`ndk_context::initialize_android_context`。要从前台的 activity 显示系统界面，通过下面的 `activity` 启动并取回结果，或通过上面的
`permissions` 申请权限。

## 在 Rust 中启动 activity

需要启动另一个应用并取回结果（相机应用、文档选择器）的 Rust 代码，使用同一个 crate 的 `activity`。`start_for_result(env, &intent)`
从前台的 activity 启动它，并返回它的 `ActivityResult`（结果码和对方返回的 intent），能跨越配置变更；`can_start(env, &intent)`
判断是否有已安装的应用响应这个 intent。Android 11+ 只让应用看到 manifest 里查询过的应用：crate 在自己的 `Cargo.toml` 里声明这些查询
（[打包的应用需要什么](./nshm.md#打包的应用需要什么)）。`output_file(env, name)` 在应用缓存里新建一个文件，并给出对方通过应用的
file provider 写入的 `content://` URI（`MediaStore.EXTRA_OUTPUT`）；`content_uri(env, path)` 是另一个应用读取应用自己存储中一个已有文件所用的
`content://` URI 和 MIME 类型（用于分享或"用其他应用打开"intent 的 `EXTRA_STREAM`），文件不在应用存储中时为 `None`；`picker::prepare_image(path, name, &request)` 像
`Picker.pickImages` 一样处理一个图片文件。`with_env(f)` 用当前线程的 JNI 环境运行 `f`（供应用和它的 nshm 的代码使用；其他 crate 通过上面的 `ndk-context` 获取 VM），返回它的结果或 JNI 错误（Java 异常会记录到日志并清除）。应用在后台时发起的请求以
`ActivityError::NoActivity` 失败。`nsh-extra` 的相机
（`crates/nsh-extra/src/camera/android.rs`）用到了它们全部。

## 在 Rust 中显示系统界面

需要显示系统界面（弹出菜单、对话框、分享面板）的 Rust 代码，从发起调用的那个 surface 显示它。在 UI 线程任务（`run_on_main_thread`）里，
`nsh::presenting_activity(env)` 是这个 surface 的视图所在的 activity，没有元素作为锚点时在它之上显示（视图不在任何能显示界面的 activity
里时为 `None`）；`nsh::native_view(env, node)` 是这个 surface 中某个元素的 `View`（元素 `ref` 的节点，即模块函数的 `NodeRef` 参数；
`ROOT_ID` 是 surface 的根视图），无论它在 surface 里还是在某个 modal 里：属于这个元素的弹出窗口以它为锚点。两者都返回全局引用，
不在这样的任务里时为 `None`，JNI 出错时返回该错误。两者都要在任务运行时取得。它们只用于锚定和显示系统界面：模块绝不修改、重新挂载、改变样式或移除 NSH 拥有的视图。

## 用 Rust 实现 Java 监听器

通过接口回调的 Android API（投递到 UI 线程的 `Runnable`、框架的各种 `...Listener`）可以接收
`proxy::implement(env, &["android.speech.RecognitionListener"], handler)` 创建的对象：一个实现这些接口的 Java 对象，它的调用会在
Java 发起调用的线程上交给 `handler`（方法名和参数），所以 crate 不需要自带 Java 代码。Java 可能调用它期间要一直持有返回的 `Proxy`；
丢弃之后，它的调用什么都不做。`nsh-extra` 的语音识别（`crates/nsh-extra/src/speech/android.rs`）就是这样监听 `SpeechRecognizer` 的。
这种方式只能实现接口：接收抽象类的 API（`UtteranceProgressListener`）需要一个 Java 子类，由 crate 作为库自带（[Java 代码](./packaging.md#java-代码)）。
返回基本类型的方法必须得到装箱成对应类型的值（`boolean` 对应 `java.lang.Boolean`）：在这里返回 `None`，或在 `Proxy` 丢弃后被调用，都会在 Java 中抛出
`NullPointerException`。

## 在 Rust 中接收广播

以广播作答的 Android API（选择器的 `IntentSender` 报告用户选中的应用、闹钟或通知发回的 `PendingIntent`、下载完成）由
`receiver::register(env, action, handler)` 接收：一个注册在 application 上、接收这个 action 的接收器，它收到的广播在 UI 线程上交给
`handler`（广播的 `Intent`），所以 crate 不需要自带 `BroadcastReceiver` 子类。它不导出：只接收应用自己的广播（让 `PendingIntent`
的 intent 指向应用自己的包名）和系统的广播，不接收其他应用的。Android 12 及以下靠运行时 manifest 声明的签名级权限做到这一点，所以
另一个系统应用以自己身份发出的广播（如下载服务发出的 `DOWNLOAD_COMPLETE`）在那些版本上可能收不到。
广播可能到来期间要一直持有返回的 `Receiver`；丢弃即注销。

## 来自其他代码的通知

[`Notifications`](../modules/nsh.md#notifications) 报告应用自己显示的通知的点击。推送 SDK 等其他代码显示的通知，点击时打开应用的启动
activity（或 SDK 自己的 activity，再由它打开），把内容放在 intent 的 extras 里。这些点击交给 Rust 代码用
`nsh::notifications::set_foreign_handler` 设置的唯一处理者，不会触发 `press`。请在应用 crate 的 `#[native_module]` 入口里、
在 UI 线程上设置：启动应用的那次点击会等到它设置后送达。

```rust
use nsh::notifications::{ForeignNotification, ForeignNotificationHandler, set_foreign_handler};

struct Chats;

impl ForeignNotificationHandler for Chats {
    // 用户点击了它，应用可能因此启动。
    fn pressed(&self, notification: &ForeignNotification) {
        open_chat(&notification.extras["chat"]);
    }
}

set_foreign_handler(Chats);
```

`ForeignNotification` 带有转成 JSON 的 intent `extras`、它的 `action` 和 `data` URI。Android 不告诉 activity 是哪条通知打开了它，
所以 NSH 把带 extras、又没有别的含义的 intent 当作这样的点击：链接（`ACTION_VIEW`，交给 `onLink`）、分享和系统的其他 action
都不算，从最近任务重新打开任务也不算。每个 intent 只交一次，用它重建的 activity 不会再报一次。处理者在 UI 线程运行，在其他线程调用
`set_foreign_handler` 会 panic。处理者只有一个，所以由应用 crate 持有，再转给它使用的模块；之后的调用会替换它。嵌入 `NshView` 的应用
在 `onCreate`（仅当 `savedInstanceState` 为 `null`）和 `onNewIntent` 里把 activity 的 intent 传给 `NshView.handleNotificationIntent`，这些点击也由它交出。

## 限制

```java
// 128 MB heap, default stack, 10 s to load, 1 s per call, 50 000 nodes
nsh.setLimits(128, 0, 10_000, 1_000, 50_000);
```

默认值为：256 MB 堆、4096 KB 栈、加载 10 s、每次调用 2 s、200 000 个节点。各项限制触发时会发生什么，见[沙箱与能力](./sandbox-and-capabilities.md)。

## 能力

```java
nsh.setGrantedCapabilities(
    "{\"network\": {\"hosts\": [\"api.example.com\"]}, \"webview\": {\"hosts\": [\"help.example.com\"]}}");
nsh.loadAssetBundle("nsh");
```

一个请求必须既被应用在 `nsh.json` 中的声明允许，也被这里的授权允许。参见[沙箱与能力](./sandbox-and-capabilities.md)。

## 签名包

在 UI 线程之外验证下载的包，再回到 UI 线程上运行：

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

| API | 说明 |
|---|---|
| `new NshTrust(File stateDir)` | 打开或创建信任库。它的状态（最新的吊销列表、每个应用已接受的最高构建号）持久化在该目录中，包的资源也解压到其下。在调用 `addRoot` 之前不信任任何密钥。可在任意线程使用；用完后调用 `close()`。 |
| `boolean addRoot(String publicKey)` | 信任一个根公钥（base64，即 `.pub` 文件的内容）。密钥无效时返回 `false`。 |
| `boolean updateRevocations(String json)` | 应用 `nsh revoke` 生成的吊销列表；该列表须由受信任的根签名，且比信任库现有的更新。 |
| `NshPackage openPackage(File file) throws NshPackage.RefusedException` | 验证包、解压资源并接受该包（此后该应用更旧的构建都会被拒绝）。大包耗时较长：请在 UI 线程之外调用。 |
| `static String getHostProfile()` | 这个构建能为包提供什么，以 JSON 表示：运行时版本、链接的 Rust nshm 和运行时部件，即 `openPackage` 检查时依据的[宿主描述](./signed-packages.md#包需要的原生代码)。把它发给提供包的服务，服务就只给出这个构建能运行的包。可在任意线程调用。 |
| `NshPackage` | `appId`、`appName`、`version`、`build`；如果不运行它，调用 `close()`。 |

密钥、证书和吊销机制的工作方式见[签名包](./signed-packages.md)。

## 开发

使用 `nsh-dev.aar` 时：

```java
if (BuildConfig.DEBUG) {
    nsh.connectDevServer("ws://127.0.0.1:8790/ws");
} else {
    nsh.loadAssetBundle("nsh");
}
```

在电脑上运行 `nsh dev App.tsx`。对于模拟器或 USB 连接的设备，转发端口，让设备自己的 `127.0.0.1` 能访问到服务器：

```sh
adb reverse tcp:8790 tcp:8790
```

否则使用 `nsh dev` 打印的局域网地址。资源通过明文 HTTP 从开发服务器获取，因此 `nsh-dev.aar` 声明了
`android:usesCleartextTraffic="true"`，manifest 合并时会把它应用到你的应用上（应用自己的网络安全配置可以覆盖它）。release 版
`nsh.aar` 没有这项声明。

## Activity 配置

- **返回键。** 当应用需要处理返回键时（有打开的对话框、有被推入的页面、有 `BackHandler` 监听器），`NshView`
  会自己接收返回键，否则交给 Activity。在 Android 13 及更高版本上设置了 `android:enableOnBackInvokedCallback="true"`
  时，它注册一个 `OnBackInvokedCallback`；其他情况下（Android 9 到 12，或未开启该属性），它在 Activity 的
  `onBackPressed` 之前接收返回键事件，因此也先于 AndroidX 的 `OnBackPressedDispatcher` 和 Fragment 的回调。这些版本上
  无论在 Activity 还是 Fragment 中都无需手动转发。在 Android 8 上，由 Activity 把返回键交给视图：在 `onBackPressed` 中
  写 `if (!nshView.handleBack()) super.onBackPressed();`。在所有版本上都把返回键转发给 `handleBack()` 的宿主照常工作：
  一次按键只交给应用一次。

  如需在 Android 13+ 上支持预测性返回，请像打包出的 NSH 应用那样，在 `<application>` 上设置
  `android:enableOnBackInvokedCallback="true"`。
- **键盘。** `NshView` 会自行滚动，让获得焦点的输入框不被键盘遮挡。请不要设置 `android:windowSoftInputMode`，或使用
  `adjustResize`；若使用 `adjustPan`，系统会改为平移整个窗口。
- **安全区域。** 视图只把与它重叠的系统栏和键盘部分作为 insets 上报，所以位于工具栏下方的 `NshView` 不会有顶部
  inset。如需全面屏（edge-to-edge）内容，请在系统栏后方绘制，并让应用使用 `env(safe-area-inset-*)` 内边距 / `safeAreaInsets()`（Rust 中是 `safe_area()`）。
- **隐藏的系统栏。** 应用的弹窗或提示框打开时，宿主隐藏的状态栏和导航栏仍然隐藏。应用自己设置了
  [`statusBar`](../modules/nsh-base.md#status-bar) 时，状态栏由应用决定。
- **配置变更。** 旋转屏幕或切换主题时，Activity 被重建会销毁该视图，应用随之从头启动。若要让它保持运行，请声明由
  Activity 自行处理的配置变更；打包出的 NSH 应用使用的是：

  ```xml
  <activity android:name=".MainActivity"
      android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|uiMode|density|fontScale|fontWeightAdjustment|locale|layoutDirection"
      android:windowSoftInputMode="adjustResize" />
  ```

  `NshView` 会自行适应新的尺寸、配色方案、字体缩放、粗体文字设置、显示密度和布局方向，应用状态保持不变。`fontWeightAdjustment`（粗体文字设置）需要 `compileSdk` 31 或更高，低于 31 时请去掉它。滚动位置会按逻辑坐标恢复，并限制在新的内容范围内；吸顶视图和已打开的模态窗口也会适应新的密度。
- **截屏。** 视图所在的窗口设了 `FLAG_SECURE` 时，应用在它上面打开的弹窗和提示框也不会出现在截屏、录屏和最近任务里。
  它们在打开时读取这个标志，请在此之前设置。
- **生命周期。** 宿主 Activity 或 Fragment 销毁时调用 `destroy()`。

## 另请参阅

- [发布到 Google Play](./publish.md#publish-to-google-play)
- [用 Rust 开发](./rust.md)
- [嵌入 iOS 应用](./ios.md)
- [原生组件](./native-components.md)
- [签名包](./signed-packages.md)
- [打包](./packaging.md)：无需编写任何 Java 代码即可生成独立 APK
