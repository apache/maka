package com.longbridge.nsh;

import android.app.Activity;
import android.content.Context;
import android.content.ContextWrapper;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.SpannableString;
import android.text.Spanned;
import android.text.style.ForegroundColorSpan;
import android.util.TypedValue;
import android.view.Choreographer;
import android.view.Gravity;
import android.view.View;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/**
 * A view running a nsh app. Add it anywhere in a view hierarchy, then load
 * a bundle ({@link #loadBundleFile}, {@link #loadAssetBundle}), a signed
 * package ({@link NshTrust#openPackage}, {@link #runPackage}) or, in
 * development builds, connect to a `nsh dev` server. Call {@link #destroy}
 * when done.
 */
public class NshView extends FrameLayout {
    /** Receives the app's errors as text on the UI thread. */
    public interface ErrorListener {
        /**
         * Called for each error, those the app outlives (an uncaught exception) included.
         *
         * @param message what went wrong: the message and the stack
         */
        void onError(String message);
    }

    /** Receives the app's errors with their parts on the UI thread. Register it with {@link #setAppErrorListener}. */
    public interface AppErrorListener {
        /**
         * Called for each error, those the app outlives (an uncaught exception) included.
         *
         * @param error what went wrong
         */
        void onAppError(NshAppError error);
    }

    /**
     * Handles the app's calls ({@code await host.call(name, data)}) and posts
     * ({@code host.post(name, data)}) of one name ({@code nsh/host}), on the
     * UI thread. Register it with {@link #handle}.
     */
    public interface HostHandler {
        /**
         * Called for each call or post.
         *
         * @param data its data: JSON as Java objects ({@code String},
         *     {@code Number}, {@code Boolean}, {@code java.util.List},
         *     {@code java.util.Map}), or null
         * @param reply answers a call, once, now or later, from any thread
         */
        void handle(Object data, NshHostReply reply);
    }

    /**
     * Takes the URLs the app opens ({@code openUrl} of {@code nsh/device}) before
     * the system does, on the UI thread. Register it with {@link #setOpenUrlHandler}.
     */
    public interface OpenUrlHandler {
        /**
         * Called for each URL the app opens, checked and granted (its
         * {@code openUrl} capability).
         *
         * @param url the URL
         * @return true when the embedding app handled it (routed it through
         *     its own router; the app's {@code openUrl} resolves {@code { opened: true }}), false
         *     for the system to open it ({@code Intent.ACTION_VIEW})
         */
        boolean openUrl(String url);
    }

    /** The embedding app's URL handler, or null. */
    private volatile OpenUrlHandler openUrlHandler;

    /** The handlers of the app's calls and posts, by name. */
    private final java.util.Map<String, HostHandler> hostHandlers = new java.util.concurrent.ConcurrentHashMap<>();

    long handle;
    /** Serializes background sends with releasing the native handle. */
    private final Object hostLock = new Object();
    private float density;
    private final Box root;
    /** The screen effect or transition drawing over the surface, if any. */
    Box screen;
    /** The page and dialog transitions through a shader running, by stack or dialog id. */
    final android.util.SparseArray<ShaderFrames> navFrames = new android.util.SparseArray<>();
    private final Mounter mounter;
    private final TouchTracker touches;
    /** This window's shortcuts, raw keys, capture rules and Tab traversal. */
    private final KeyDispatch keys;
    private final ViewTreeObserver.OnTouchModeChangeListener keyboardFocus = inTouchMode -> {
        if (!inTouchMode) focusForKeyboard();
    };

    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        if (mounter.contextClick(this, e)) return true;
        android.view.MotionEvent t = mounter.keyboardTap(e);
        boolean tracking = touches.onTouch(t);
        // A tracked finger went down, or one whose release does something
        // (`followsGesture`): hear the rest of the gesture even if no view takes it.
        boolean handled = super.dispatchTouchEvent(t) || tracking || mounter.followsGesture();
        if (t != e) t.recycle();
        return handled;
    }

    /** A mouse wheel goes to the {@code onWheel} listener that takes it, before any view scrolls. */
    @Override
    public boolean dispatchGenericMotionEvent(android.view.MotionEvent e) {
        if (mounter.wheel(this, e)) return true;
        boolean handled = super.dispatchGenericMotionEvent(e);
        mounter.wheelDispatched(e, handled);
        return handled;
    }

    /**
     * A hardware keyboard's keys go to the app's shortcuts ({@code nsh/keymap}) and the focused
     * view's {@code captureKeys} rules before it gets them: a key a binding or a capture takes is
     * consumed, with its release (the input never sees it). A system key (Back, Home, volume,
     * media, camera, call) is never captured, even by {@code all}, and its raw notification is
     * unaffected. A
     * view with no raw listener and no capture leaves the key to Android; Tab and Shift+Tab then
     * move the focus between managed stops and inputs, yielding to Android at the first and last
     * stop, and while this view itself holds the focus (at launch, on the first key after a tap)
     * an unmodified arrow key that Android has nowhere outside the app to take (an embedding host's
     * view in its direction, a host scroll view) moves it to the first stop on screen
     * ({@link ArrowEntry}).
     */
    @Override
    public boolean dispatchKeyEvent(android.view.KeyEvent e) {
        return keys.dispatchKeyEvent(e) || super.dispatchKeyEvent(e) || keys.scroll(e);
    }

    /**
     * Keys with Control come as shortcuts first (the window's input stage offers them before the key
     * event, and a text field selects all, copies or pastes there): the app's shortcuts take them first,
     * and a selection those the focused view leaves.
     */
    @Override
    public boolean dispatchKeyShortcutEvent(android.view.KeyEvent e) {
        return keys.dispatchKeyShortcutEvent(e) || super.dispatchKeyShortcutEvent(e) || mounter.selectionShortcut(e);
    }

    @Override
    public void onWindowFocusChanged(boolean hasWindowFocus) {
        super.onWindowFocusChanged(hasWindowFocus);
        if (hasWindowFocus) cancelUnfocusedReport();
        AppFocus.FOCUS.set(this, hasWindowFocus);
        if (!hasWindowFocus) {
            // The releases of the keys held may never come.
            keys.focusLost();
            backKeyDown = false;
            if (handle != 0) Native.keyReset(handle);
        } else {
            focusForKeyboard();
        }
    }

    /** Fill an empty keyboard focus path, never scroll a touch-only embedding host into view. */
    private void focusForKeyboard() {
        if (hasWindowFocus() && !isInTouchMode() && getRootView().findFocus() == null) {
            requestFocus();
        }
    }

    private final Handler main = new Handler(Looper.getMainLooper());

    /**
     * Runs {@code r} on the UI thread, as an asynchronous message: after a view invalidates, ViewRootImpl holds
     * ordinary messages behind a sync barrier until its next traversal, so a batch posted plainly would mount a frame
     * late. Everything the engine sends goes this way, in the order it was sent (`appStopped` after the old app's
     * batches, a host call after the batches before it).
     */
    private void toUi(Runnable r) {
        android.os.Message m = android.os.Message.obtain(main, r);
        m.setAsynchronous(true);
        main.sendMessage(m);
    }

    private ErrorListener errorListener;
    private AppErrorListener appErrorListener;
    /** Where `asset:/…` files come from: an http base, a directory, or APK assets. */
    private volatile String assetHttp;
    private volatile File[] assetDirs;
    private volatile String assetApk;
    /** Directories holding the files of the running app's extensions ({@code ext/<id>/…}), beside the app's; or null. */
    private volatile File[] extensionAssets;
    /** The same of the extensions the app installed while it runs, which come first; or null. */
    private volatile File[] installedExtensionAssets;
    private TextView status;
    private View errorView;

    /**
     * Creates an empty view; load an app into it.
     *
     * @param context the activity
     */
    public NshView(Context context) {
        this(context, false);
    }

    /**
     * Creates an empty view; load an app into it.
     *
     * @param context the activity
     * @param trace log per-commit timings
     */
    public NshView(Context context, boolean trace) {
        this(context, trace, 0);
    }

    /** The view of a Rust {@code AppView}, which is {@code making} it with options of its own (0: none). */
    NshView(Context context, long making) {
        this(context, false, making);
    }

    private NshView(Context context, boolean trace, long making) {
        this(context, trace, new File(context.getFilesDir(), "nsh"), new File(context.getCacheDir(), "nsh"), making);
    }

    /**
     * As {@link #NshView(Context, boolean)}, the apps keeping their data in {@code dataDir} and the images they
     * download in {@code cacheDir}.
     */
    NshView(Context context, boolean trace, File dataDir, File cacheDir) {
        this(context, trace, dataDir, cacheDir, 0);
    }

    private NshView(Context context, boolean trace, File dataDir, File cacheDir, long making) {
        super(context);
        density = getResources().getDisplayMetrics().density;
        TextLayouts.cacheDir = context.getCacheDir();
        boldText();
        // Rust code's permission requests ask through the activity in front.
        Permissions.track(context);
        // What is kept only to draw faster goes under memory pressure and in the background.
        Caches.watch(context);
        // The application's resolver: an activity's holds that activity, which this view outlives (`enterActivity`).
        mounter = new Mounter(this,
                new Images(this::readAsset, context.getApplicationContext().getContentResolver()));
        root = mounter.root;
        addView(root, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
        touches = new TouchTracker(mounter, this);
        mounter.touchTrackers.add(touches);
        // Files dragged in from other apps (`onFileDrop`).
        setOnDragListener(new FileDrops(mounter, this));
        keys = new KeyDispatch(mounter, root, 1);
        setClipChildren(false);
        // Holds focus when no input does (see InputBox.blur).
        setFocusable(true);
        setFocusableInTouchMode(true);
        // Not a visible focus target.
        setDefaultFocusHighlightEnabled(false);
        // Nor a screen reader's: focusable, it would be every text's actionable ancestor, which
        // TalkBack reads them as part of, so no text would be a stop of its own (#6959).
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setDescendantFocusability(FOCUS_BEFORE_DESCENDANTS);
        // Apps scroll inputs clear of the keyboard themselves: when the app
        // sets no soft input mode, this makes the system resize (and report
        // the keyboard as insets) instead of panning the window.
        setScrollContainer(true);
        // The keyboard's curve and duration, as it starts to move: what makes
        // room for it moves with it (`LayoutCurve::Keyboard`).
        if (Build.VERSION.SDK_INT >= 30) {
            KeyboardAnimation.install(this, mounter);
        }
        // The back key where the window has no OnBackInvokedCallback in
        // effect (below Android 13, or `enableOnBackInvokedCallback` off).
        // Android 8 has no such listener: there the activity's
        // `onBackPressed` hands the press to `handleBack`.
        // And a selection's shortcuts: after a touch no view has the focus, so
        // the window offers a key to nobody else (`dispatchKeyShortcutEvent`).
        if (Build.VERSION.SDK_INT >= 28) {
            addOnUnhandledKeyEventListener((v, e) -> onBackKey(e)
                    || (getRootView().findFocus() == null && mounter.selectionShortcut(e)));
        }
        // Apps keep their data in <dataDir>/<app id>: nsh in the files
        // directory unless the development host's test session says.
        // ... and the images they download in <cacheDir>/<app id>/images: nsh
        // in the cache directory.
        handle = Native.create(this, density, trace, dataDir.getPath(), cacheDir.getPath(), making);
        if (Native.perfMonitorAtLaunch()) setMeasuring(true);
        String[] rustComponents = Native.componentNames(handle);
        if (rustComponents != null) {
            for (String name : rustComponents) {
                mounter.components.put(name, c -> new RustComponent(this, handle, c, name));
            }
        }
        // The app starts as the view is first sized, before its first layout
        // reports the environment. In a window already open no insets come
        // sooner either, and what an app reads once as it starts (`platform`)
        // would keep the defaults: version 0, and a phone.
        publishEnvironment(null);
    }

    /**
     * Receives the app's errors as text (load failures, uncaught JS exceptions,
     * which the app outlives, an app stopped by a limit) on the UI thread.
     * They are always logged. {@link #setAppErrorListener} tells them apart.
     *
     * @param listener the listener, or null for none
     */
    public void setErrorListener(ErrorListener listener) {
        errorListener = listener;
    }

    /**
     * Receives the app's errors with their parts on the UI thread: what went
     * wrong, whether the app can go on ({@link NshAppError#isFatal}), the
     * message and the stack. A listener of {@link #setErrorListener} hears
     * them too, first. The listener may load another app in this view.
     *
     * @param listener the listener, or null for none
     */
    public void setAppErrorListener(AppErrorListener listener) {
        appErrorListener = listener;
    }

    /**
     * What the apps this view loads are granted at most, as JSON in the
     * form of {@code nsh.json}'s {@code capabilities} ({@code null}: what
     * each app declares). Applies from the next load.
     *
     * @param capabilities the grant, or null
     * @return false (and ignored) when the grant is invalid
     */
    public boolean setGrantedCapabilities(String capabilities) {
        return Native.setGranted(handle, capabilities);
    }

    /**
     * The VM limits of the apps this view loads next: heap (MB), stack (KB),
     * the time budget of loading and of every other call into JS (ms), and
     * the node quota. 0 keeps a default.
     *
     * @param memoryMb JS heap, in MB
     * @param stackKb interpreter stack, in KB
     * @param loadMs time to evaluate the bundle, in ms
     * @param callMs time of any other call into JS, in ms
     * @param maxNodes nodes the app may keep
     */
    public void setLimits(int memoryMb, int stackKb, int loadMs, int callMs, int maxNodes) {
        Native.setLimits(handle, memoryMb, stackKb, loadMs, callMs, maxNodes);
    }

    /**
     * Whether scroll views make the views of their content only near their
     * viewport (true, the default), or all of it (false). Turned off, what is
     * not made yet is made in the next frames, e.g. to draw a whole scroll
     * view into a bitmap (a long screenshot); turned on again, what is far
     * away is given up. Applies to the running app and the apps loaded next.
     *
     * @param enabled true to make content near the viewport only
     */
    public void setContentCulling(boolean enabled) {
        Native.setContentCulling(handle, enabled);
    }

    /** Runs the apps loaded from now on as apps on their own, without limits (nsh's own activities). */
    void useStandaloneLimits() {
        Native.setStandaloneLimits(handle);
    }

    /**
     * The activity's system bars are this app's (an app on its own): their default icons follow the app's
     * appearance, not only the system's. An embedding host keeps its bars unless the app asks for the status bar.
     */
    void ownSystemBars() {
        mounter.ownsSystemBars = true;
    }

    /**
     * Whether the apps this view loads may claim a system media session and its playback notification
     * ({@code MediaSession} of {@code nsh}, when granted {@code mediaSession} in {@code nsh.json}). Off by default so
     * an embedded view leaves its host app's media session alone; standalone activities turn it on. Applies at once
     * and to every app loaded later. UI thread.
     *
     * @param enabled true to let loaded apps publish a media session
     */
    void setMediaSessionEnabled(boolean enabled) {
        if (!enabled) mounter.clearMediaSession();
        Native.setMediaSession(handle, enabled);
    }

    /**
     * The directory the storage ({@code nsh/storage}) of the apps this view
     * loads from now on is kept in ({@code storage.json} in it). {@code null}
     * (the default): each app's own, {@code nsh/<app id>} in the Context's
     * files directory (the id of {@code nsh.json}, {@code nsh/default}
     * without one).
     *
     * @param dir the directory, or null
     */
    public void setStorageDirectory(File dir) {
        Native.setStorage(handle, dir == null ? null : dir.getPath());
    }

    /**
     * Where the apps this view loads from now on keep their caches (the
     * images they download, so they show again without a download and
     * offline) and how much each keeps. The default
     * ({@code NshCacheOptions.DEFAULT}): {@code nsh} in the Context's cache
     * directory, each app in {@code <dir>/<app id>}, 256 MiB of images.
     *
     * @param options the options
     */
    public void setCacheOptions(NshCacheOptions options) {
        Native.setCache(handle, options.location, options.directory == null ? null : options.directory.getPath(),
                options.images, options.imagesMaxMegabytes);
    }

    /**
     * Overrides the app's theme with the host's: a theme file of shadcn/ui's
     * ({@code { "cssVars": { "theme": {…}, "light": {…}, "dark": {…} } }},
     * values as CSS writes them, the format of {@code nsh.json}'s
     * {@code "theme"}). Its tokens win over the app's of the same names, in
     * light and dark mode; the app's others stay, so a branded host sets only
     * what its brand changes ({@code primary}, {@code radius}, ...). Call it
     * before or after loading: it applies at once (classes such as
     * {@code bg-primary} are resolved again) and to every app loaded later,
     * from its first frame. Main thread.
     *
     * @param json the theme file, or null to give the app its own theme back
     * @throws IllegalArgumentException when the file does not parse; the
     *     overrides then stay as they were
     */
    public void setThemeOverrides(String json) {
        String error = Native.setThemeOverrides(handle, json);
        if (error != null) {
            throw new IllegalArgumentException(error);
        }
    }

    /**
     * Registers a font file (TrueType, OpenType, WOFF or WOFF2) the host
     * ships, so every app this view loads can name its family in
     * {@code fontFamily} without bundling the file. Call it before or after
     * loading: a font registered before a load is in that app's first frame,
     * and one registered while an app runs is used from the next layout.
     * Registering the same file again does nothing.
     *
     * @param data the font file
     * @throws IllegalArgumentException when {@code data} is not a font
     */
    public void registerFont(byte[] data) {
        String error = Native.registerFont(handle, data);
        if (error != null) {
            throw new IllegalArgumentException(error);
        }
    }

    /** The contents of {@code file}, or null when it does not exist. */
    private static String readText(File file) throws java.io.IOException {
        return file.exists() ? new String(Net.readAll(new FileInputStream(file)), StandardCharsets.UTF_8) : null;
    }

    /** The contents of asset {@code path}, or null when the APK has none. */
    private String readAssetText(String path) {
        try {
            return new String(Net.readAll(getContext().getAssets().open(path)), StandardCharsets.UTF_8);
        } catch (java.io.IOException none) {
            return null;
        }
    }

    /**
     * The host app's locale, standing in for the user's: what {@code Intl}
     * formats for by default and what {@code locale()} ({@code nsh/device})
     * reads, at once and for every app loaded later.
     *
     * @param locale the locale, or null to follow the system's again
     */
    public void setLocale(java.util.Locale locale) {
        hostLocale = locale;
        publishEnvironment(getRootWindowInsets());
    }

    /**
     * The host app's text size relative to the default (1), standing in for
     * the system's font size: texts and inputs are laid out again at it and
     * {@code fontScale()} reads it, at once and for every app loaded later;
     * lengths stay as they are.
     *
     * @param scale the text size, or 0 to follow the system's again
     */
    public void setFontScale(float scale) {
        hostFontScale = scale;
        publishEnvironment(getRootWindowInsets());
    }

    /**
     * How many times as large as Android's density-independent pixels the
     * apps are drawn (1, the default), as an interface zoom does: text,
     * spacing, sizes, radii, borders, images and icons grow together, and the
     * app lays out in a view that many times smaller (its breakpoints
     * follow). With {@link #setFontScale} text grows by both. Views keep their
     * state, focus and scroll positions; it applies at once and to every app
     * loaded later.
     *
     * @param scale the scale, held to 0.5–3; one that is not finite and
     *     positive is 1
     */
    public void setUiScale(float scale) {
        hostUiScale = scale;
        publishEnvironment(getRootWindowInsets());
    }

    /**
     * Insets the host app adds to the safe area, like UIKit's
     * {@code additionalSafeAreaInsets}: for its own UI that floats over this
     * view, such as a tab bar drawn over the content. They add to the parts
     * of the system bars the view sits under, and {@code safeAreaInsets()}
     * reads the sum, so content can scroll under that UI and still end
     * clear of it. Pages already shown follow a change. Call it on the UI
     * thread.
     *
     * @param left   pixels added on the left
     * @param top    pixels added at the top
     * @param right  pixels added on the right
     * @param bottom pixels added at the bottom
     */
    public void setAdditionalSafeAreaInsets(int left, int top, int right, int bottom) {
        additional = new int[] {Math.max(0, top), Math.max(0, right), Math.max(0, bottom), Math.max(0, left)};
        publishEnvironment(getRootWindowInsets());
    }

    /**
     * Runs a JS bundle written by `nsh build` (`bundle.js`); assets come from
     * `assets/` next to it. Bytecode only loads from the APK's own assets
     * ({@link #loadAssetBundle}) or a signed package ({@link #runPackage}):
     * files can be replaced, and QuickJS does not validate bytecode.
     *
     * @param file the bundle
     * @return false (reported to the error listener) if it cannot be read
     */
    public boolean loadBundleFile(File file) {
        if (file.getName().endsWith(".nshc")) {
            reportLoadError("bytecode only loads from the APK's assets or a signed package (.nshpkg); load bundle.js");
            return false;
        }
        try {
            byte[] code = Net.readAll(new FileInputStream(file));
            String map = null;
            File mapFile = new File(file.getParentFile(), "bundle.js.map");
            if (mapFile.exists()) map = new String(Net.readAll(new FileInputStream(mapFile)), StandardCharsets.UTF_8);
            String capabilities = readText(new File(file.getParentFile(), "capabilities.json"));
            String app = readText(new File(file.getParentFile(), "app.json"));
            assetHttp = null;
            assetApk = null;
            extensionAssets = installedExtensionAssets = null;
            assetDirs = new File[] {new File(file.getParentFile(), "assets")};
            Native.load(handle, code, false, map, capabilities, app, null, null);
            return true;
        } catch (Exception e) {
            reportLoadError("cannot read bundle " + file + ": " + e);
            return false;
        }
    }

    /**
     * Runs {@code dir/bundle.nshc} from the APK's assets; app assets come
     * from {@code dir/assets/}. When the bundle ships an updater
     * configuration ({@code dir/assets/nsh-updater.json}, from
     * {@code nsh.json}'s {@code "updater"}), a newer signed package of the
     * app's code it downloaded ({@code nsh/updater}'s
     * {@code downloadPackage}) runs instead, as in a packaged app: a new
     * package runs on trial, and one that fails is reported to the error
     * listener and not run again.
     *
     * @param dir the directory in the APK's assets
     * @return false (reported to the error listener) if it cannot be read
     */
    public boolean loadAssetBundle(String dir) {
        try {
            byte[] code = Net.readAll(getContext().getAssets().open(dir + "/bundle.nshc"));
            // Null when the app declares no capabilities / has no id.
            String capabilities = readAssetText(dir + "/capabilities.json");
            String app = readAssetText(dir + "/app.json");
            // Null when the app takes no updates: the shipped bundle runs.
            String updater = readAssetText(dir + "/assets/nsh-updater.json");
            assetHttp = null;
            assetDirs = null;
            assetApk = dir + "/assets/";
            extensionAssets = installedExtensionAssets = null;
            String extensions = null;
            try {
                if (updater != null) extensions = shippedExtensions(dir);
            } catch (Exception e) {
                // Those already installed still run.
                android.util.Log.e("nsh", "cannot read the app's extensions: " + e);
            }
            Native.load(handle, code, true, null, capabilities, app, updater, extensions);
            return true;
        } catch (Exception e) {
            reportLoadError("cannot read the app bundle: " + e);
            return false;
        }
    }

    /**
     * Runs the Rust app compiled into {@code libnsh.so} (an app built with
     * {@code nsh package --rust}); its assets come from {@code dir/assets/}
     * in the APK.
     *
     * @param dir the directory in the APK's assets
     */
    public void runRustApp(String dir) {
        assetHttp = null;
        assetDirs = null;
        assetApk = dir + "/assets/";
        extensionAssets = installedExtensionAssets = null;
        Native.runRust(handle);
    }

    /**
     * Runs a verified package ({@link NshTrust#openPackage}), replacing the
     * running app. Takes the package: it cannot run again.
     *
     * @param pkg the package
     */
    public void runPackage(NshPackage pkg) {
        long taken = pkg.take();
        Native.runPackage(handle, taken);
    }

    /** Called by {@code Native.load} before an app with extensions starts: where their files are. */
    void useExtensionAssets(String[] dirs) {
        extensionAssets = files(dirs);
    }

    /**
     * {@link #useExtensionAssets} for all the extensions the app has installed while it runs
     * ({@code MountSink::installed_extension_assets}, the engine thread): an upgraded one's images are read again.
     */
    @SuppressWarnings("unused") // by native code
    void useInstalledExtensionAssets(String[] dirs) {
        installedExtensionAssets = files(dirs);
        // Ahead of the mounts of the turn that installed it, which are posted after.
        toUi(() -> {
            Images.clearCaches();
            Native.forgetExtensionImages();
        });
    }

    private static File[] files(String[] dirs) {
        File[] files = new File[dirs.length];
        for (int i = 0; i < dirs.length; i++) files[i] = new File(dirs[i]);
        return files;
    }

    /** The file of an extension at {@code path} of the assets, or null: the app's own. */
    private File extensionAsset(String path) {
        if (!path.startsWith("ext/")) return null;
        File installed = find(installedExtensionAssets, path);
        return installed != null ? installed : find(extensionAssets, path);
    }

    private static File find(File[] dirs, String path) {
        if (dirs == null) return null;
        for (File dir : dirs) {
            File file = new File(dir, path);
            if (file.isFile()) return file;
        }
        return null;
    }

    /**
     * The extensions the app in {@code dir} of the APK ships ({@code dir/assets/extensions}), as files the launcher
     * reads: copied once per install of the APK into the cache directory. Null when it ships none.
     */
    private String shippedExtensions(String dir) throws Exception {
        String from = dir + "/assets/extensions";
        String[] names = getContext().getAssets().list(from);
        if (names == null || names.length == 0) return null;
        long installed = getContext().getPackageManager().getPackageInfo(getContext().getPackageName(), 0).lastUpdateTime;
        File all = new File(getContext().getCacheDir(), "nsh-extensions");
        File copy = new File(all, installed + "/" + dir);
        if (copy.isDirectory()) return copy.getPath();
        File[] old = all.listFiles();
        if (old != null) for (File f : old) if (!f.getName().equals(Long.toString(installed))) deleteAll(f);
        // Whole or not at all: the launcher reads a directory with the final name.
        File part = new File(all, installed + "/" + dir + ".part");
        deleteAll(part);
        if (!part.mkdirs()) throw new java.io.IOException("cannot create " + part);
        for (String name : names) {
            if (!name.endsWith(".nshpkg")) continue;
            try (InputStream in = getContext().getAssets().open(from + "/" + name);
                    java.io.OutputStream out = new java.io.FileOutputStream(new File(part, name))) {
                byte[] buf = new byte[64 * 1024];
                for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
            }
        }
        if (!part.renameTo(copy)) throw new java.io.IOException("cannot rename " + part);
        return copy.getPath();
    }

    private static void deleteAll(File file) {
        File[] files = file.listFiles();
        if (files != null) for (File f : files) deleteAll(f);
        file.delete();
    }

    /** Where a Rust {@code AppView}'s apps have their assets: the dev server's {@code http}, or {@code dirs} in order. */
    void useAssets(String http, String[] dirs) {
        File[] files = dirs == null ? null : new File[dirs.length];
        for (int i = 0; files != null && i < files.length; i++) files[i] = new File(dirs[i]);
        assetHttp = http;
        assetApk = null;
        assetDirs = files;
        extensionAssets = installedExtensionAssets = null;
    }

    /** The asset directory that has {@code path}, the last one when none does; null without any. */
    private File assetDirectory(String path) {
        File[] dirs = assetDirs;
        if (dirs == null || dirs.length == 0) return null;
        for (File dir : dirs) if (new File(dir, path).exists()) return dir;
        return dirs[dirs.length - 1];
    }

    /** Called by {@code Native.runPackage} before the package starts. */
    void usePackageAssets(String dir) {
        assetHttp = null;
        assetApk = null;
        extensionAssets = installedExtensionAssets = null;
        assetDirs = new File[] {new File(dir)};
    }

    /**
     * Registers native component {@code name} ({@code nativeComponent(name, ...)}
     * in JS): {@code factory} makes one for every element created from now on.
     *
     * Names under {@code nsh/} are NSH's own: registering one logs a warning
     * and changes nothing.
     *
     * @param name the name JS uses
     * @param factory makes the components (UI thread)
     */
    public void registerComponent(String name, NshComponent.Factory factory) {
        if (name.startsWith("nsh/")) {
            android.util.Log.w("nsh", "native component `" + name + "` is not registered: names under `nsh/` are NSH's");
            return;
        }
        mounter.components.put(name, factory);
        if (handle != 0) Native.componentJavaRegistered(handle, name);
    }

    /** Hears a scroll view the host watches ({@link #watchScroll}) come and go, on the UI thread. */
    public interface ScrollWatcher {
        /**
         * The scroll view is there: at once when it already is, and again
         * with a new handle when the app replaces the element or reloads.
         *
         * @param handle follows and drives it
         */
        void onAttached(NshScrollHandle handle);

        /** The scroll view is gone (deleted, its {@code nativeID} changed or its app stopped): its handle is dead. */
        void onDetached();
    }

    /**
     * Watches the app's {@code <Scroll>} whose {@code nativeID} is
     * {@code nativeId}, for native UI of the host that follows or drives the
     * app's scrolling in the frame of the scroll, without JS (a sheet under
     * the content, say): {@code watcher} gets a {@link NshScrollHandle} when
     * the scroll view is there. With several of the same {@code nativeID},
     * the newest one is watched. One watcher per {@code nativeID}.
     *
     * @param nativeId the scroll view's {@code nativeID}
     * @param watcher the watcher (UI thread), or null to stop watching
     */
    public void watchScroll(String nativeId, ScrollWatcher watcher) {
        mounter.watchScroll(nativeId, watcher);
    }

    /**
     * The launch parameters of the apps loaded from now on: what the app
     * reads synchronously at start as {@code host.params} ({@code nsh/host}),
     * such as the conversation a notification opens. A running app keeps the
     * parameters it started with; later requests are events ({@link #send}).
     *
     * @param params JSON as Java objects (a {@code java.util.Map} or an
     *     {@code org.json.JSONObject}), or null for none
     * @return false (and ignored) when they are not a JSON object
     */
    public boolean setParams(Object params) {
        if (handle == 0) return false;
        return Native.setHostParams(handle, params == null ? null : Json.stringify(params));
    }

    /**
     * Sends event {@code name} with {@code data} to the running app: its
     * {@code host.on(name, listener)} listeners get it ({@code nsh/host}). An
     * app that does not listen to {@code name} yet keeps the event until it
     * does; while no app runs, it waits for the next one loaded. Any thread;
     * it never waits for the app.
     *
     * @param name the event
     * @param data JSON as Java objects (see {@link HostHandler#handle}), or null
     * @return false when the view was destroyed, or the name or data is invalid
     */
    public boolean send(String name, Object data) {
        if (name == null) return false;
        // Serialization may call the host's own code. Finish it before
        // taking the lock and reading the view's current handle.
        String json = data == null ? null : Json.stringify(data);
        synchronized (hostLock) {
            return handle != 0 && Native.sendHostEvent(handle, name, json);
        }
    }

    /** A component's event ({@link NshComponentContext#emit}): any thread, serialized with destroy as {@link #send}. */
    void componentEvent(int id, String event, String json) {
        synchronized (hostLock) {
            if (handle != 0) Native.componentEvent(handle, id, event, json);
        }
    }

    /** A component's own size ({@link NshComponentContext#setSize}): any thread, as {@link #componentEvent}. */
    void componentSize(int id, float width, float height) {
        synchronized (hostLock) {
            if (handle != 0) Native.componentSize(handle, id, width, height);
        }
    }

    /**
     * A component's {@link NshComponentContext#focusNext} / {@code focusPrevious}: any thread, as
     * {@link #componentEvent}; the focus moves on the UI thread.
     */
    void componentFocusMove(int id, boolean forward) {
        toUi(() -> {
            if (handle != 0) mounter.focusFrom(id, forward);
        });
    }

    /**
     * Handles the app's calls ({@code await host.call(name, data)}) and posts
     * ({@code host.post(name, data)}) of {@code name} on the UI thread,
     * replacing the handler it had; null removes it. The app's calls of a
     * name without a handler fail at once.
     *
     * @param name the call's name
     * @param handler the handler, or null
     */
    public void handle(String name, HostHandler handler) {
        if (handle == 0 || name == null) return;
        if (handler == null) hostHandlers.remove(name);
        else hostHandlers.put(name, handler);
        Native.setHostHandler(handle, name, handler != null);
    }

    /**
     * Takes the URLs the app opens ({@code openUrl} of {@code nsh/device}, a
     * {@code TextView}'s links when it opens them) before the system does,
     * replacing the handler it had; null (the default): the system opens
     * every URL.
     *
     * @param handler the handler, or null
     */
    public void setOpenUrlHandler(OpenUrlHandler handler) {
        if (handle == 0) return;
        openUrlHandler = handler;
        Native.setOpenUrlHandler(handle, handler != null);
    }

    /**
     * Reports the notification press {@code intent} carries to the app, if it does. The activity showing this view
     * calls it from {@code onCreate} (with the launch intent, when it is not being recreated) and {@code onNewIntent},
     * with {@code Notifications} of {@code nsh}: a press opens the app's launcher activity. An intent with extras that
     * a notification NSH did not show (a push service's SDK's) may have opened goes to the handler Rust code sets with
     * {@code nsh::notifications::set_foreign_handler} instead, once per intent. UI thread.
     *
     * @param intent the activity's intent
     */
    public void handleNotificationIntent(android.content.Intent intent) {
        Notifications.handleIntent(getContext(), intent);
    }

    /**
     * Hands the app a URL the system opened it with, as its {@code onLink} event (a scheme the app registered, nsh.json
     * {@code schemes}). URLs given before the app listens are kept until it does; given before an app loads, they are
     * the address of the next one loaded when its code first runs ({@code UrlScheme.url()}). UI thread.
     *
     * @param url the URL
     */
    public void openUrl(String url) {
        if (url == null || handle == 0) return;
        mounter.eventMap(1, Native.URL_SCHEME, new String[] {"url"}, new Object[] {url});
    }

    /**
     * Hands the app text another app shared to it, as its {@code openText} event ({@code Application.on("openText")}):
     * the text and the subject the sender gave it ({@code ""} for none). Text given before the app listens is kept
     * until it does. UI thread.
     *
     * @param text the shared text
     * @param subject the sender's subject, {@code ""} for none
     */
    public void openText(String text, String subject) {
        if (text == null || text.isEmpty() || handle == 0) return;
        mounter.eventMap(1, Native.SHARE_TEXT, new String[] {"text", "subject"},
                new Object[] {text, subject == null ? "" : subject});
    }

    /**
     * Hands the app the URL {@code intent} carries, if it is an {@code ACTION_VIEW} intent with one ({@link #openUrl}).
     * The activity showing this view calls it from {@code onCreate} (with the launch intent, when it is not being
     * recreated) and {@code onNewIntent}. Does nothing for a launch from the recent apps list, which repeats the
     * intent the task started with.
     *
     * @param intent the activity's intent
     */
    public void handleUrlSchemeIntent(android.content.Intent intent) {
        if (intent == null || !android.content.Intent.ACTION_VIEW.equals(intent.getAction())) return;
        if ((intent.getFlags() & android.content.Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return;
        android.net.Uri data = intent.getData();
        if (data != null) openUrl(data.toString());
    }

    /** A URL the app opens ({@code request}, answered once); called by libnsh on the engine thread. */
    void openUrlMessage(String url, long request) {
        toUi(() -> {
            OpenUrlHandler handler = openUrlHandler;
            boolean handled = false;
            try {
                handled = handler != null && handler.openUrl(url);
            } finally {
                Native.openUrlReply(request, handled);
            }
        });
    }

    /** A call ({@code call} != 0) or post of the app; called by libnsh on the engine thread. */
    void hostMessage(String name, String json, long call) {
        toUi(() -> {
            HostHandler handler = hostHandlers.get(name);
            NshHostReply reply = new NshHostReply(call);
            if (handler == null) {
                reply.reject("the embedding app handles no \"" + name + "\"");
                return;
            }
            handler.handle(Json.parse(json), reply);
        });
    }

    /**
     * Development: loads from a `nsh dev` server and reloads on every change.
     *
     * @param url the server, {@code ws://host:port/ws}
     * @return false without development support (the release AAR)
     */
    public boolean connectDevServer(String url) {
        // ws://host:port/ws -> assets at http://host:port/assets/
        if (url.startsWith("ws://")) {
            String rest = url.substring(5);
            int slash = rest.indexOf('/');
            assetHttp = "http://" + (slash >= 0 ? rest.substring(0, slash) : rest) + "/assets/";
        }
        assetDirs = null;
        assetApk = null;
        extensionAssets = installedExtensionAssets = null;
        return Native.connectDevServer(handle, url);
    }

    /**
     * Stops the app and calls {@link NshComponent#destroy} on each of its
     * native components. The view can no longer be used.
     */
    public void destroy() {
        long taken;
        synchronized (hostLock) {
            taken = handle;
            handle = 0;
        }
        if (measuring) {
            measuring = false;
            Choreographer.getInstance().removeFrameCallback(perfFrame);
        }
        // A send already in JNI finished before the handle was taken.
        // Joining the engine needs no Java lock.
        if (taken != 0) Native.destroy(taken);
        mounter.closeModals();
        mounter.destroyComponents();
        mounter.cancelAnimations();
        endShaders();
    }

    // --- Moving to the activity made again -----------------------------------------

    /**
     * Whether the view can move to another activity ({@link #leaveActivity}): it was made with a
     * {@link android.content.MutableContextWrapper} of its activity, which it and its views keep as their context.
     */
    boolean canMove() {
        return handle != 0 && getContext() instanceof android.content.MutableContextWrapper;
    }

    /**
     * Its activity goes, and the system makes it again at once, for a configuration change it does not hand to the
     * running one (an overlay changing its resources, such as the navigation mode or the wallpaper's colors). The app
     * keeps running: this takes the view and the windows it shows over the activity (its dialogs, alerts and menus)
     * off it, the views as they are, and {@link #enterActivity} shows them in the new one. Only where
     * {@link #canMove}.
     */
    void leaveActivity() {
        mounter.leaveWindows();
        android.view.ViewParent parent = getParent();
        if (parent instanceof android.view.ViewGroup) ((android.view.ViewGroup) parent).removeView(this);
    }

    /**
     * Shows the view, taken off the activity it was in ({@link #leaveActivity}), as the content of {@code activity},
     * the one made again, with the windows it showed; the views and their focus are as they were, and the app hears
     * the new activity's environment (its insets, appearance and density).
     */
    void enterActivity(Activity activity) {
        ((android.content.MutableContextWrapper) getContext()).setBaseContext(activity);
        activity.setContentView(this);
        // What changed reaches the views as Android hands a change to a running activity's: its own density here
        // (onConfigurationChanged), the rest of the environment with the new window's insets.
        dispatchConfigurationChanged(getResources().getConfiguration());
        mounter.enterWindows();
    }

    /**
     * Called by the native side when the running app stopped because another
     * one replaced it ({@code Host::load}). Batches the old app sent before
     * are already queued, so its components and shaders go after them and
     * before the new app's first batch.
     */
    void appStopped() {
        toUi(() -> {
            mounter.destroyComponents();
            mounter.cancelAnimations();
            endShaders();
            mounter.forgetViews();
        });
    }

    /**
     * The app stopped: libnsh forgot its shaders, so the frames they left go
     * too (its page and dialog transitions, its screen shader's, its
     * effects'), and none stays frozen over the next app.
     */
    private void endShaders() {
        for (int i = navFrames.size() - 1; i >= 0; i--) {
            ShaderFrames frames = navFrames.valueAt(i);
            if (frames instanceof NavTransition) ((NavTransition) frames).cancel();
        }
        navFrames.clear();
        mounter.dropShaders();
    }

    /**
     * A view in the surface draws anew (its own invalidation brings the
     * window frame): a screen shader pictures the surface again before it.
     * The screen shader's own frames invalidate this view, not a descendant.
     */
    @Override
    public void onDescendantInvalidated(View child, View target) {
        super.onDescendantInvalidated(child, target);
        if (screen != null) screen.surfaceChanged();
        // Backdrop needs API 31; checking first keeps older systems from loading it.
        BackdropWatch.changed(this, target, android.os.Build.VERSION.SDK_INT >= 31
                && target == Backdrop.inside && !Backdrop.any());
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        if (screen != null) {
            screen.shaderSize();
            screen.picturesChanged();
        }
        // The environment follows in onLayout.
        if (handle != 0 && w > 0 && h > 0) Native.resize(handle, w / density, h / density);
    }

    // --- Environment ---------------------------------------------------------

    private float keyboard;
    /**
     * The keyboard height a modal reported, in pixels, or 0 when none holds it. A dialog is its own window: from
     * Android 11 on the activity's insets never see the keyboard that window raised (before, the keyboard is in the
     * insets of every window it covers), so the modal reports it and this stands in for the activity's until the
     * dialog closes.
     */
    private float modalKeyboard;
    /**
     * Whether the app is in use (`lifecycle()`): 0 active, 1 inactive (visible without the focus), 2 background. Its
     * activity's state ({@link #activityLifecycle}), inactive too while none of the app's windows has the focus
     * ({@link WindowFocus}): the notification shade or a system dialog over a resumed activity.
     */
    private int lifecycle;
    /**
     * The activity's state: 0 resumed, 1 paused or started again, 2 stopped. Resumed until the activity says
     * otherwise.
     */
    private int activityLifecycle;
    /** The app's windows gained or lost the focus. */
    private final Runnable appFocusChanged = this::updateLifecycle;
    /** How long the keyboard's last move took (ms; `keyboardFrame().duration`). */
    long keyboardDuration = 250;
    /**
     * The host app's locale, text size and UI scale ({@link #setLocale},
     * {@link #setFontScale}, {@link #setUiScale}).
     */
    private java.util.Locale hostLocale;
    private float hostFontScale;
    private float hostUiScale = 1;

    @Override
    public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        publishEnvironment(insets);
        return super.onApplyWindowInsets(insets);
    }

    @Override
    protected void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        // `wm density` or a display change: the view keeps its pixel size, so
        // only its size in dp changes. The environment's new density makes the
        // engine send every view again; it goes first so that the new window
        // size reaches JS with it.
        float d = getResources().getDisplayMetrics().density;
        boolean rescaled = d > 0 && d != density;
        if (rescaled) {
            density = d;
            mounter.setDensity(d);
        }
        // Out of a window ({@link #enterActivity} before its window comes) the view has no insets: they and the rest
        // of the environment go out as the window applies them.
        if (isAttachedToWindow()) publishEnvironment(getRootWindowInsets());
        int w = getWidth(), h = getHeight();
        if (rescaled && handle != 0 && w > 0 && h > 0) Native.resize(handle, w / density, h / density);
    }

    private static Window windowOf(Context context) {
        while (context instanceof ContextWrapper) {
            if (context instanceof Activity) return ((Activity) context).getWindow();
            context = ((ContextWrapper) context).getBaseContext();
        }
        return null;
    }

    /** Whether the app asked the system to pan the window over the keyboard. */
    private boolean systemPans() {
        Window window = windowOf(getContext());
        return window != null
            && (window.getAttributes().softInputMode & WindowManager.LayoutParams.SOFT_INPUT_MASK_ADJUST) == WindowManager.LayoutParams.SOFT_INPUT_ADJUST_PAN;
    }

    /** Attached to a window and not laid out in it yet ({@link #onLayout}). */
    private boolean firstLayoutInWindow;

    /** An animated frame's report goes no further ({@link Mounter#animating}): the root box's. */
    @Override
    public void notifySubtreeAccessibilityStateChanged(View child, View source, int changeType) {
        if (mounter == null || !mounter.holdsReport(source)) super.notifySubtreeAccessibilityStateChanged(child, source, changeType);
    }

    @Override
    protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
        super.onLayout(changed, left, top, right, bottom);
        // Insets depend on where the view sits in the window: in a window it was attached to since, it may sit where
        // it sat in the one before, unchanged, while the insets came before the window's first layout.
        if (changed || firstLayoutInWindow) publishEnvironment(getRootWindowInsets());
        firstLayoutInWindow = false;
    }

    /** The {@link TextLayouts#weightAdjustment} this view's texts are laid out with. */
    private int weightAdjustment;

    /**
     * Follows the user's bold text: laid out texts and inputs are laid out again, canvases drawn again. Read from the
     * application's configuration, which every view of the process agrees on.
     */
    private void boldText() {
        int next = TextLayouts.weightAdjustment(getContext().getApplicationContext().getResources().getConfiguration());
        TextLayouts.weightAdjustment = next;
        if (next == weightAdjustment) return;
        weightAdjustment = next;
        if (handle == 0) return;
        Native.fontsChanged(handle);
        mounter.fontsChanged();
    }

    /**
     * Publishes the safe area and keyboard as the parts of the system bars
     * and the keyboard that overlap this view, like UIKit's safe area: an
     * app embedded below a toolbar gets no top inset.
     */
    private void publishEnvironment(WindowInsets insets) {
        if (handle == 0) return;
        boldText();
        float top = 0, right = 0, bottom = 0, left = 0, ime = 0;
        if (insets != null) {
            int[] bars = SafeInsets.from(this, insets);
            int keyboardBottom = mounter.keyboardHeight(this, insets);
            int[] gaps = gaps();
            int gapLeft = gaps[0], gapTop = gaps[1], gapRight = gaps[2], gapBottom = gaps[3];
            top = Math.max(0, bars[0] - gapTop);
            right = Math.max(0, bars[1] - gapRight);
            bottom = Math.max(0, bars[2] - gapBottom);
            left = Math.max(0, bars[3] - gapLeft);
            // How far the keyboard reaches into the view (like UIKit: the
            // bottom safe area under it included).
            ime = Math.min(getHeight(), Math.max(0, keyboardBottom - gapBottom));
        }
        // A modal holding the keyboard owns the inset: from Android 11 on this
        // window's own ime is zero while a dialog has the focus, and reporting
        // that would take the app's fields back under the keys.
        boolean settle = false;
        if (modalKeyboard == 0 && ime != keyboard) {
            keyboard = ime;
            // Nothing to do when the app asked the system to pan the window instead. The keyboard's top on the
            // screen comes from the view's top without the window's pan ({@link WindowGaps}): the pan moves the
            // views, not the keyboard.
            int[] at = new int[2], rootAt = new int[2];
            getLocationOnScreen(at);
            getRootView().getLocationInWindow(rootAt);
            settle = mounter.keyboard(ime > 0 && !systemPans()
                    ? at[1] - rootAt[1] + getHeight() - Math.round(ime) : Integer.MAX_VALUE);
        }
        // The host's own floating UI (setAdditionalSafeAreaInsets), on top of
        // the system bars'; the keyboard keeps measuring from the view's edge.
        top += additional[0];
        right += additional[1];
        bottom += additional[2];
        left += additional[3];
        Configuration c = getResources().getConfiguration();
        boolean dark = (c.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        float[] previous = safe;
        safe = new float[] {top / density, right / density, bottom / density, left / density};
        java.util.Locale locale = hostLocale != null ? hostLocale : java.util.Locale.getDefault();
        float fontScale = hostFontScale > 0 && !Float.isInfinite(hostFontScale) ? hostFontScale : c.fontScale;
        float reported = modalKeyboard > 0 ? modalKeyboard : ime;
        Native.environment(handle, new float[] {
            top / density, right / density, bottom / density, left / density, reported / density, (float) keyboardDuration, fontScale,
            android.text.TextUtils.getLayoutDirectionFromLocale(java.util.Locale.getDefault()) == LAYOUT_DIRECTION_RTL ? 1 : 0,
            // "Remove animations" sets the animator scale to 0.
            android.provider.Settings.Global.getFloat(getContext().getContentResolver(),
                    android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0 ? 1 : 0,
            density,
            accessibility().isTouchExplorationEnabled() ? 1 : 0,
            Build.VERSION.SDK_INT,
            (c.uiMode & Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION ? 3
                    : c.smallestScreenWidthDp >= 600 ? 1 : 0,
            lifecycle,
            // 24-hour time: the user's setting, else the locale's.
            android.text.format.DateFormat.is24HourFormat(getContext()) ? 1 : 0,
            // `network()`: the process's default network.
            network.kind, network.expensive ? 1 : 0, network.constrained ? 1 : 0,
            hostUiScale,
        }, dark, locale.toLanguageTag(), timeZone,
                // The user's list (an app's own language first, Android 13's
                // per-app language included), after the embedding app's own.
                (hostLocale != null ? hostLocale.toLanguageTag() + "," : "") + c.getLocales().toLanguageTags(),
                // The system's, whatever the embedding app's language: Android
                // 14 keeps the first day of the week and the temperature unit
                // in its extension.
                java.util.Locale.getDefault(java.util.Locale.Category.FORMAT).toLanguageTag(),
                shortDatePattern(),
                // `accentColor()`: the dynamic colors' primary in light and
                // in dark (Material 3's tones 40 and 80), Android 12 on.
                Build.VERSION.SDK_INT >= 31 ? new int[] {
                    getContext().getColor(android.R.color.system_accent1_600),
                    getContext().getColor(android.R.color.system_accent1_200),
                } : null);
        // What the keyboard covers is measured once the app answered its height.
        if (settle) Native.settleKeyboard(handle);
        // Screens report their own insets only when their options change, so
        // a page already shown would keep the old safe area.
        if (!java.util.Arrays.equals(previous, safe)) mounter.reportAllScreenInsets();
    }

    /**
     * A modal window's keyboard height, in pixels (0 when its keyboard went away).
     *
     * A dialog owns its own window and its own insets, so from Android 11 on the activity never learns about the
     * keyboard that window raised. The modal reports it here, and the environment carries it while the dialog is up;
     * {@link #keyboardFromModal}(0) hands the inset back to the activity.
     */
    void keyboardFromModal(int px) {
        if (modalKeyboard == px) return;
        modalKeyboard = px;
        publishEnvironment(getRootWindowInsets());
    }

    /** {@link #shortDatePattern}'s last answer, and the locales it was read for. */
    private String shortDate = "";
    private String shortDateLocales;

    /**
     * The user's short date format as a pattern (`localeSettings()`'s `shortDatePattern`):
     * {@code DateFormat.getDateFormat}'s, which follows the system's date format setting where the
     * system has one, else the locale's short date. Empty when it is no pattern. Read again only when
     * the locales change, as the environment is published on every inset change.
     */
    private String shortDatePattern() {
        String locales = java.util.Locale.getDefault(java.util.Locale.Category.FORMAT).toLanguageTag() + ";"
                + getResources().getConfiguration().getLocales().toLanguageTags();
        if (!locales.equals(shortDateLocales)) {
            java.text.DateFormat format = android.text.format.DateFormat.getDateFormat(getContext());
            shortDate = format instanceof java.text.SimpleDateFormat
                    ? ((java.text.SimpleDateFormat) format).toPattern() : "";
            shortDateLocales = locales;
        }
        return shortDate;
    }

    /** The system's time zone's ID (`localeSettings()`'s `timeZone`). */
    private String timeZone = java.util.TimeZone.getDefault().getID();

    /**
     * The system's time zone changed (the user's setting, or a new zone with
     * automatic time zones): the broadcast names it, before the process's
     * default zone may have caught up. Or the time changed, as when the user
     * switches 24-hour time (`localeSettings()`'s `hourCycle`).
     */
    private final android.content.BroadcastReceiver timeChanged = new android.content.BroadcastReceiver() {
        @Override
        public void onReceive(Context context, android.content.Intent intent) {
            if (android.content.Intent.ACTION_TIMEZONE_CHANGED.equals(intent.getAction())) {
                String zone = intent.getStringExtra(android.content.Intent.EXTRA_TIMEZONE);
                timeZone = zone != null ? zone : java.util.TimeZone.getDefault().getID();
            }
            publishEnvironment(getRootWindowInsets());
        }
    };

    /** The device's default network (`network()`), the process's. */
    private final NetworkState network = NetworkState.of(getContext());

    /** The default network changed (`network()`). */
    void networkChanged() {
        publishEnvironment(getRootWindowInsets());
    }

    /** The view's activity reported `state` (`lifecycle()`'s values). */
    private void activityState(Activity activity, int state) {
        if (activity != activity(getContext())) return;
        activityLifecycle = state;
        if (state != 2 && jsFrameHeld) {
            jsFrameHeld = false;
            Choreographer.getInstance().postFrameCallback(jsFrame);
        }
        updateLifecycle();
    }

    /** How long after its first draw a window that opens takes the focus, at most (ms). */
    private static final long FIRST_FOCUS_MS = 1000;

    /**
     * Attached to a window without the focus: a window that opens takes it as it first draws, so the view says it
     * has none only if it still has none a while after that (the notification shade was open as an embedding app
     * attached it).
     */
    private void reportUnfocusedAfterDraw() {
        cancelUnfocusedReport();
        firstDraw = () -> {
            cancelUnfocusedReport();
            postDelayed(unfocused, FIRST_FOCUS_MS);
            return true;
        };
        getViewTreeObserver().addOnPreDrawListener(firstDraw);
    }

    /** Waits for the first draw ({@link #reportUnfocusedAfterDraw}). */
    private android.view.ViewTreeObserver.OnPreDrawListener firstDraw;

    /** The window still has no focus a while after its first draw. */
    private final Runnable unfocused = () -> {
        if (isAttachedToWindow() && !hasWindowFocus()) AppFocus.FOCUS.set(this, false);
    };

    /** Forgets {@link #reportUnfocusedAfterDraw}: the focus came, or the view leaves its window. */
    private void cancelUnfocusedReport() {
        if (firstDraw != null) {
            android.view.ViewTreeObserver observer = getViewTreeObserver();
            if (observer.isAlive()) observer.removeOnPreDrawListener(firstDraw);
            firstDraw = null;
        }
        removeCallbacks(unfocused);
    }

    /** `lifecycle()` from the activity's state and the app's windows' focus. */
    private void updateLifecycle() {
        int next = WindowFocus.lifecycle(activityLifecycle, AppFocus.FOCUS.has());
        if (next == lifecycle) return;
        lifecycle = next;
        // Out of the background: the next stay there trims the caches again.
        if (next != 2) Caches.shown();
        publishEnvironment(getRootWindowInsets());
    }

    /**
     * The activities going through their lifecycle: `lifecycle()`. One callback per application, registered by the
     * first view attached and kept for the process, so it knows each activity's last state while views come and go: a
     * view attached again starts from its activity's state then, whatever the activity did while it was detached.
     */
    private static final class Lifecycles implements android.app.Application.ActivityLifecycleCallbacks {
        private static Lifecycles registered;
        private final java.util.WeakHashMap<Activity, Integer> states = new java.util.WeakHashMap<>();
        private final java.util.ArrayList<NshView> views = new java.util.ArrayList<>();

        static Lifecycles of(Activity activity) {
            if (registered == null) {
                registered = new Lifecycles();
                activity.getApplication().registerActivityLifecycleCallbacks(registered);
            }
            return registered;
        }

        /** The last state `activity` reported, or null before it reported one. */
        Integer state(Activity activity) {
            return states.get(activity);
        }

        private void state(Activity activity, int state) {
            states.put(activity, state);
            for (NshView view : new java.util.ArrayList<>(views)) view.activityState(activity, state);
        }

        @Override public void onActivityResumed(Activity a) { state(a, 0); }
        @Override public void onActivityPaused(Activity a) { state(a, 1); }
        @Override public void onActivityStarted(Activity a) { state(a, 1); }
        @Override public void onActivityStopped(Activity a) { state(a, 2); }
        @Override public void onActivityCreated(Activity a, android.os.Bundle b) {}
        @Override public void onActivitySaveInstanceState(Activity a, android.os.Bundle b) {}
        @Override public void onActivityDestroyed(Activity a) { states.remove(a); }
    }

    private android.view.accessibility.AccessibilityManager accessibilityManager;

    /** The accessibility manager, looked up once (`A11y.changed` asks it on every update). */
    android.view.accessibility.AccessibilityManager accessibility() {
        if (accessibilityManager == null) {
            accessibilityManager = (android.view.accessibility.AccessibilityManager)
                    getContext().getSystemService(Context.ACCESSIBILITY_SERVICE);
        }
        return accessibilityManager;
    }

    /** TalkBack turning on or off: `screenReaderEnabled()`. */
    private final android.view.accessibility.AccessibilityManager.TouchExplorationStateChangeListener screenReader =
            enabled -> publishEnvironment(getRootWindowInsets());

    /** The host's additional safe-area insets (px: top, right, bottom, left). */
    private int[] additional = new int[4];

    /** The safe-area insets last published (dp: top, right, bottom, left). */
    private float[] safe = new float[4];

    float safeTop() {
        return safe[0];
    }

    float safeRight() {
        return safe[1];
    }

    float safeBottom() {
        return safe[2];
    }

    float safeLeft() {
        return safe[3];
    }

    // --- Back button -------------------------------------------------------------

    private Object backCallback;
    /**
     * The window's dispatcher the callback is registered with, while it is: the view may move to another window
     * (an embedding host's, or the activity made again for a configuration change), whose dispatcher is another.
     */
    private Object backDispatcher;
    private boolean exiting;

    /** The mounter, for the test agent ({@link TestAgent}). */
    Mounter mounter() {
        return mounter;
    }

    /**
     * Handles the back button for the app: closes modals, pops screens, runs
     * JS `BackHandler` listeners. The view gets the button by itself: through
     * an {@code OnBackInvokedCallback} it registers while the app wants back
     * presses where the window dispatches back that way (Android 13+ with
     * {@code android:enableOnBackInvokedCallback="true"}), else as the back
     * key, which it takes before the activity's {@code onBackPressed} (and
     * so before AndroidX's {@code OnBackPressedDispatcher}). Hosts that see
     * the press first in another way may forward it here when it goes back
     * (on its release: {@code onBackPressed}, {@code onBackInvoked}), never
     * from a key-down handler, as this reports Back's release to the app's
     * raw keys first; they fall back to their own handling when it returns
     * false.
     *
     * @return whether the app handled the press
     */
    public boolean handleBack() {
        // With the callback in effect the window turns Back's key-up into
        // this call: the focused view hears the release here, before the
        // press goes back (`KeyDispatch` reports it once, whichever way it
        // comes; a press that did not come as a key reports nothing).
        releaseBack();
        if (exiting || handle == 0) return false;
        return mounter.handleBack();
    }

    /** Back's release, reported once to the focused view: before the press goes back, or alone when it goes nowhere. */
    void releaseBack() {
        keys.releaseBack(android.os.SystemClock.uptimeMillis());
    }

    /** {@code onBackCancelled}: a held Back's release is cancelled, without going back. */
    void backCancelled() {
        keys.cancelBack();
    }

    /** The back key's press went to the app (its release does too). */
    private boolean backKeyDown;
    /** The down time of the last press, and of the last one {@link #forgetBackKey} ended. */
    private long backKeyTime, forgottenBackKey;

    /**
     * The back key, as the window dispatches it without an
     * {@code OnBackInvokedCallback} in effect: no view on the focus path took
     * it, and the activity is next ({@code onBackPressed}). The app takes it
     * while it wants back presses; with the callback in effect the window
     * sends the release as the callback, and at most a cancelled key-up
     * after it (Android 15 QPR1 to 16), so a press is never handled twice.
     *
     * <p>Once this listener took the down, the window hands it the press's
     * repeats and release before any view ({@code ViewRootImpl}'s
     * {@code UnhandledKeyManager}): the focus path, and so the raw
     * {@code onKeyUp}, never sees them, and they go to {@code KeyDispatch}
     * from here, the release before the press goes back.
     */
    private boolean onBackKey(android.view.KeyEvent e) {
        if (e.getKeyCode() != android.view.KeyEvent.KEYCODE_BACK) return false;
        if (e.getAction() == android.view.KeyEvent.ACTION_DOWN) {
            if (e.getRepeatCount() == 0) {
                backKeyDown = !exiting && handle != 0 && isShown() && mounter.wantsBack();
                backKeyTime = e.getDownTime();
            } else if (backKeyDown) {
                keys.backKey(e);
            }
            return backKeyDown;
        }
        if (e.getAction() != android.view.KeyEvent.ACTION_UP) return false;
        // `forgetBackKey`'s own, whatever press is down by now.
        if (e.isCanceled() && e.getDownTime() == forgottenBackKey) return true;
        if (!backKeyDown) return false;
        backKeyDown = false;
        // First: going back may take this view off its window.
        forgetBackKey(e);
        keys.backKey(e);
        if (!e.isCanceled()) handleBack();
        return true;
    }

    /**
     * Ends a back gesture's press in the window, which would otherwise hand
     * the next one to this view alone, wanted or not. From Android 13 the
     * window makes the gesture's down and up itself, at once
     * ({@code ViewRootImpl.sendBackKeyEvent}): the up comes in, and clears
     * who took the down, while the down still waits for the input method, so
     * this view is noted after that. A second, cancelled up clears it.
     */
    private void forgetBackKey(android.view.KeyEvent up) {
        // Only the window's own up is a system key with a down time of its own.
        if (Build.VERSION.SDK_INT < 33 || up.getDeviceId() != android.view.KeyCharacterMap.VIRTUAL_KEYBOARD
                || (up.getFlags() & android.view.KeyEvent.FLAG_VIRTUAL_HARD_KEY) == 0
                || up.getDownTime() != up.getEventTime()) {
            return;
        }
        forgottenBackKey = backKeyTime;
        new android.view.inputmethod.BaseInputConnection(this, false).sendKeyEvent(new android.view.KeyEvent(
                backKeyTime, up.getEventTime(), android.view.KeyEvent.ACTION_UP, up.getKeyCode(), 0, up.getMetaState(),
                up.getDeviceId(), up.getScanCode(), up.getFlags() | android.view.KeyEvent.FLAG_CANCELED, up.getSource()));
    }

    /** Whether the app wants back presses (registers the callback). */
    void setBackHandling(boolean wanted) {
        if (Build.VERSION.SDK_INT < 33) return;
        if (!wanted) {
            releaseBackCallback();
            return;
        }
        if (backDispatcher != null) return;
        android.window.OnBackInvokedDispatcher dispatcher = findOnBackInvokedDispatcher();
        if (dispatcher == null) return;
        if (backCallback == null) backCallback = BackCallbacks.create(this, mounter);
        dispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                (android.window.OnBackInvokedCallback) backCallback);
        backDispatcher = dispatcher;
    }

    /** Takes the callback back from the dispatcher it is registered with, if it is. */
    private void releaseBackCallback() {
        if (Build.VERSION.SDK_INT < 33 || backDispatcher == null) return;
        ((android.window.OnBackInvokedDispatcher) backDispatcher)
                .unregisterOnBackInvokedCallback((android.window.OnBackInvokedCallback) backCallback);
        backDispatcher = null;
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        firstLayoutInWindow = true;
        getViewTreeObserver().addOnTouchModeChangeListener(keyboardFocus);
        accessibility().addTouchExplorationStateChangeListener(screenReader);
        Activity activity = activity(getContext());
        if (activity != null) {
            Lifecycles lifecycles = Lifecycles.of(activity);
            lifecycles.views.add(this);
            // What the activity did while the view was detached.
            Integer state = lifecycles.state(activity);
            if (state != null) activityState(activity, state);
        }
        AppFocus.FOCUS.listen(appFocusChanged);
        if (hasWindowFocus()) {
            AppFocus.FOCUS.set(this, true);
        } else {
            reportUnfocusedAfterDraw();
        }
        updateLifecycle();
        // The route's changes, while attached (`network()`); the insets
        // applied next report the route as it is now.
        network.views.add(this);
        // The zone may have changed while the view was detached. The
        // broadcasts are the system's alone: no export flag is needed.
        timeZone = java.util.TimeZone.getDefault().getID();
        android.content.IntentFilter time = new android.content.IntentFilter(android.content.Intent.ACTION_TIMEZONE_CHANGED);
        time.addAction(android.content.Intent.ACTION_TIME_CHANGED);
        getContext().registerReceiver(timeChanged, time);
        // The dispatcher exists once attached.
        if (handle != 0) mounter.updateBack();
        // The window may already be active when an embedder attaches us.
        // A real key leaving touch mode also enters through keyboardFocus.
        focusForKeyboard();
    }

    @Override
    protected void onDetachedFromWindow() {
        getViewTreeObserver().removeOnTouchModeChangeListener(keyboardFocus);
        // While the window's observer is still the view's.
        cancelUnfocusedReport();
        super.onDetachedFromWindow();
        keys.focusLost();
        backKeyDown = false;
        if (handle != 0) Native.keyReset(handle);
        // The window it goes back with, if any, has another dispatcher: attached again, the view registers there.
        releaseBackCallback();
        accessibility().removeTouchExplorationStateChangeListener(screenReader);
        if (Lifecycles.registered != null) Lifecycles.registered.views.remove(this);
        AppFocus.FOCUS.unlisten(appFocusChanged);
        AppFocus.FOCUS.set(this, false);
        network.views.remove(this);
        getContext().unregisterReceiver(timeChanged);
    }

    /** `BackHandler.exitApp()`: what the back button does without the app. */
    void exitApp() {
        android.app.Activity activity = activity(getContext());
        if (activity == null) return;
        exiting = true;
        if (Build.VERSION.SDK_INT >= 33) setBackHandling(false);
        activity.onBackPressed();
        exiting = false;
        if (handle != 0) mounter.updateBack();
    }

    private static android.app.Activity activity(Context context) {
        while (context instanceof android.content.ContextWrapper) {
            if (context instanceof android.app.Activity) return (android.app.Activity) context;
            context = ((android.content.ContextWrapper) context).getBaseContext();
        }
        return null;
    }

    // --- Animation frames ------------------------------------------------------

    private boolean ticking;
    private final Choreographer.FrameCallback frame = this::onFrame;

    /**
     * The window shows (not stopped in the background, not hidden). The
     * Choreographer keeps its display frames coming to a window that does
     * not, so while it does not, the frames asked for wait here
     * ({@link #framesParked}, {@link #jsFrameParked}) and come once it shows
     * again: nothing animates, renders a shader or runs a
     * `requestAnimationFrame` callback for a window no one sees. A view
     * detached from its window counts as not shown (it hears GONE) until it
     * is attached to a shown one again.
     */
    private boolean windowShown = true;
    private boolean framesParked;
    private boolean jsFrameParked;

    private void onFrame(long nanos) {
        ticking = false;
        if (!windowShown) {
            framesParked = true;
            return;
        }
        if (handle == 0) return;
        long start = measuring ? System.nanoTime() : 0;
        float[] out = Native.tick(handle, nanos);
        mounter.outputs(out);
        // Values moved: the bound values follow the flag (`Native.tick`).
        if (start != 0) Native.perfWork(handle, PERF_TICK, System.nanoTime() - start, out != null && out.length > 1);
    }

    // --- Performance monitor ---------------------------------------------------

    /** What {@link Native#perfWork} timed: native animations, a batch, a scroll view's move. */
    static final int PERF_TICK = 0, PERF_DRAIN = 1, PERF_SCROLL = 2;

    /**
     * The performance monitor runs ({@code fps.rs}): the UI thread's work on the surface is timed and every display
     * refresh closes a frame ({@link #perfFrame}). Nothing is timed while it is off.
     */
    boolean measuring;

    private final Choreographer.FrameCallback perfFrame = new Choreographer.FrameCallback() {
        @Override
        public void doFrame(long nanos) {
            if (!measuring || handle == 0) return;
            android.view.Display display = getDisplay();
            float rate = display != null ? display.getRefreshRate() : 0;
            Native.perfVsync(handle, rate > 0 ? (long) (1e9 / rate) : 0);
            Choreographer.getInstance().postFrameCallback(this);
        }
    };

    /** Starts or stops the performance monitor: at launch ({@code NSH_FPS}) or as the app asks (`setFpsEnabled`). */
    void setMeasuring(boolean on) {
        if (on == measuring || handle == 0) return;
        measuring = on;
        Native.perfMonitor(handle, on);
        if (on) Choreographer.getInstance().postFrameCallback(perfFrame);
        else Choreographer.getInstance().removeFrameCallback(perfFrame);
    }

    /** Keeps frames coming while animated values animate. */
    void requestFrames() {
        if (!windowShown) {
            framesParked = true;
            return;
        }
        if (!ticking) {
            ticking = true;
            Choreographer.getInstance().postFrameCallback(frame);
        }
    }

    /**
     * The view or one of its ancestors was hidden or shown again: whether the app wants Back depends on it (a
     * stack pops only while it shows). A stopped activity hides its decor view, so the callback a batch released
     * meanwhile is registered again as the activity starts, with no batch to ask (#6850).
     */
    @Override
    protected void onVisibilityChanged(View changedView, int visibility) {
        super.onVisibilityChanged(changedView, visibility);
        if (handle != 0 && mounter != null && isAttachedToWindow()) mounter.updateBack();
    }

    @Override
    protected void onWindowVisibilityChanged(int visibility) {
        super.onWindowVisibilityChanged(visibility);
        windowShown = visibility == VISIBLE;
        if (!windowShown) return;
        if (framesParked) {
            framesParked = false;
            requestFrames();
        }
        if (jsFrameParked) {
            jsFrameParked = false;
            Choreographer.getInstance().postFrameCallback(jsFrame);
        }
    }

    // --- Called by libnsh (any thread) ----------------------------------------------

    private final Choreographer.FrameCallback jsFrame = nanos -> {
        if (handle == 0) return;
        if (activityLifecycle == 2) {
            // Stopped since it was registered: held as well.
            jsFrameHeld = true;
            return;
        }
        if (!windowShown) {
            jsFrameParked = true;
            return;
        }
        Native.frame(handle);
    };

    /**
     * JS asked for a frame while the activity was stopped: it waits until the activity starts again, as
     * `requestAnimationFrame` waits on the other platforms while the app is out of sight (iOS and macOS fire no
     * display link then, a browser no animation frame). Choreographer keeps sending a stopped activity's process
     * vsyncs, so a loop on `next_frame()` would go on drawing what nobody sees.
     */
    private boolean jsFrameHeld;

    /** Where a shader's frames show. */
    interface ShaderFrames {
        /**
         * A new frame: {@code pixels} (null for an empty frame) are only valid
         * during the call; whether it {@code replaces} what it covers, how far
         * it reaches beyond the box ({@code overflow}, points).
         */
        void shaderFrame(java.nio.ByteBuffer pixels, int width, int height, boolean replaces, float overflow);
    }

    /**
     * A shader view's new frame, called by libnsh on the UI thread during
     * {@link Native#tick}.
     */
    void shaderFrame(int id, java.nio.ByteBuffer pixels, int width, int height, boolean replaces, float overflow) {
        ShaderFrames nav = navFrames.get(id);
        View v = nav == null ? mounter.view(id) : null;
        if (nav == null && v instanceof ShaderFrames) nav = (ShaderFrames) v;
        if (nav != null) nav.shaderFrame(pixels, width, height, replaces, overflow);
    }

    private final android.graphics.Rect sightRect = new android.graphics.Rect();

    /**
     * Which of the shader or GPU views {@code ids} can be seen: shown, and
     * not entirely clipped away by an ancestor (scrolled out of a scroll
     * view). Called by libnsh on the UI thread during {@link Native#tick}.
     */
    boolean[] shadersInSight(int[] ids) {
        boolean[] shown = new boolean[ids.length];
        for (int i = 0; i < ids.length; i++) {
            View v = mounter.view(ids[i]);
            shown[i] = v != null && v.isShown() && v.getGlobalVisibleRect(sightRect);
        }
        return shown;
    }

    /** A screen shader's frame where it replaces the surface. */
    @Override
    protected void dispatchDraw(android.graphics.Canvas canvas) {
        if (screen != null && screen.drawScreen(canvas)) return;
        super.dispatchDraw(canvas);
    }

    /** The surface as it is (a screen shader's picture). */
    void drawSurface(android.graphics.Canvas canvas) {
        super.dispatchDraw(canvas);
    }

    private final Runnable postJsFrame = () -> {
        if (activityLifecycle == 2) {
            jsFrameHeld = true;
        } else {
            Choreographer.getInstance().postFrameCallback(jsFrame);
        }
    };

    /**
     * JS waits for a display frame (`requestAnimationFrame`). The request is an
     * asynchronous message: after a view invalidates, ViewRootImpl holds
     * ordinary messages behind a sync barrier until the next traversal, so a
     * plain post would register the callback one vsync late and drop a frame.
     */
    void requestJsFrame() {
        toUi(postJsFrame);
    }

    private final Runnable gpuFrames = () -> {
        if (handle != 0) requestFrames();
    };

    /**
     * A GPU view's renderer has frames or events for the UI thread while no
     * frame is asked for (libnsh's render thread): the next display frame
     * takes them. Asynchronous, as {@link #requestJsFrame}; a window that
     * does not show parks it ({@link #requestFrames}).
     */
    void gpuReady() {
        toUi(gpuFrames);
    }

    void submit(byte[] ops, Object[] objects, long seq) {
        toUi(() -> {
            if (handle == 0) return;
            long start = measuring ? System.nanoTime() : 0;
            mounter.apply(ops, objects, seq);
            if (start != 0 && measuring && handle != 0) {
                Native.perfWork(handle, PERF_DRAIN, System.nanoTime() - start, true);
            }
        });
    }

    /** The engine handled the keyboard's move: the batches the app answered with are posted before this. */
    void keyboardSettled() {
        toUi(() -> {
            if (handle != 0) mounter.keyboardSettled();
        });
    }

    /** The app's functions for the UI thread wait in Rust: run them after the batches before. */
    void runMainThreadTasks() {
        toUi(() -> {
            if (handle != 0) Native.runMainThreadTasks(handle);
        });
    }

    /** {@code nsh::native_view}: the view of node {@code id}, or null. UI thread. */
    View nativeView(int id) {
        return mounter.view(id);
    }

    /**
     * {@code nsh::presenting_activity}: the activity the view shows in, or null when it is in none that can show
     * anything (finishing or destroyed). UI thread.
     */
    Activity presentingActivity() {
        Activity activity = activity(getContext());
        return activity == null || activity.isFinishing() || activity.isDestroyed() ? null : activity;
    }

    /** An error of the running app, from {@code Host::report}: {@code kind} is a {@link NshAppError} value. */
    void reportError(int kind, String message, String stack) {
        report(new NshAppError(NshAppError.kind(kind), message, stack));
    }

    /** The app could not be loaded. */
    void reportLoadError(String message) {
        report(new NshAppError(NshAppError.Kind.LOAD, message, null));
    }

    /**
     * The engine could not be made, from {@code Host::load}, which logged it. Only the listener that tells errors
     * apart hears it: {@link ErrorListener} never did.
     */
    void engineFailed(String message) {
        NshAppError error = new NshAppError(NshAppError.Kind.LOAD, message, null);
        toUi(() -> {
            if (appErrorListener != null) appErrorListener.onAppError(error);
        });
    }

    private void report(NshAppError error) {
        String text = error.text();
        android.util.Log.e("nsh", text);
        toUi(() -> {
            if (errorListener != null) errorListener.onError(text);
            if (appErrorListener != null) appErrorListener.onAppError(error);
        });
    }

    /** Bytes of an `asset:/…` URI, or null. Blocking: engine and image threads. */
    byte[] readAsset(String uri) {
        String path = uri.startsWith("asset:/") ? uri.substring(7) : uri;
        try {
            String http = assetHttp;
            File dir = assetDirectory(path);
            String apk = assetApk;
            if (http != null) return Net.readDevServer(http + path);
            File extension = extensionAsset(path);
            if (extension != null) {
                try (InputStream in = new FileInputStream(extension)) {
                    return Net.readAll(in);
                }
            }
            if (dir != null) {
                try (InputStream in = new FileInputStream(new File(dir, path))) {
                    return Net.readAll(in);
                }
            }
            if (apk != null) return Net.readAll(getContext().getAssets().open(apk + path));
        } catch (Exception e) {
            android.util.Log.w("nsh", "cannot read " + uri + ": " + e);
        }
        return null;
    }

    /**
     * Points a media player at a URL or an {@code asset:/…} URI (streamed from
     * the dev server, read from the asset directory or from the APK).
     */
    void setMediaSource(android.media.MediaPlayer player, String uri) throws java.io.IOException {
        if (!uri.startsWith("asset:/")) {
            player.setDataSource(getContext(), android.net.Uri.parse(uri));
            return;
        }
        String path = uri.substring(7);
        String http = assetHttp;
        File dir = assetDirectory(path);
        String apk = assetApk;
        File extension = extensionAsset(path);
        if (http != null) {
            player.setDataSource(getContext(), android.net.Uri.parse(http + path));
        } else if (extension != null) {
            player.setDataSource(extension.getPath());
        } else if (dir != null) {
            player.setDataSource(new File(dir, path).getPath());
        } else if (apk != null) {
            try (android.content.res.AssetFileDescriptor fd = getContext().getAssets().openFd(apk + path)) {
                player.setDataSource(fd);
            } catch (java.io.FileNotFoundException compressed) {
                // Compressed in the APK: players need a seekable file.
                File copy = new File(getContext().getCacheDir(), "nsh-media/" + path);
                if (!copy.exists()) {
                    copy.getParentFile().mkdirs();
                    File tmp = new File(copy.getPath() + ".tmp");
                    try (InputStream in = getContext().getAssets().open(apk + path);
                            java.io.OutputStream out = new java.io.FileOutputStream(tmp)) {
                        byte[] buf = new byte[64 * 1024];
                        for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
                    }
                    tmp.renameTo(copy);
                }
                player.setDataSource(copy.getPath());
            }
        }
    }

    /**
     * How far the system bars and the display cutout reach into this view
     * (px: top, right, bottom, left), as {@link #publishEnvironment} measures
     * them, without the host's additional insets.
     */
    private int[] barsInView(WindowInsets insets) {
        int[] bars = SafeInsets.from(this, insets);
        int[] gaps = gaps();
        return new int[] {
            Math.max(0, bars[0] - gaps[1]),
            Math.max(0, bars[1] - gaps[2]),
            Math.max(0, bars[2] - gaps[3]),
            Math.max(0, bars[3] - gaps[0]),
        };
    }

    /**
     * Between the view and its window's edges (px: left, top, right, bottom), without the window's pan ({@link
     * WindowGaps}). None before the window's first layout: the view's own frame is still the one it had in the window
     * it was in before, if any (the activity made again for a configuration change), and the layout publishes the
     * environment again ({@link #onLayout}).
     */
    private int[] gaps() {
        View window = getRootView();
        if (window == this || window.getWidth() == 0 && window.getHeight() == 0) return new int[4];
        int[] at = new int[2], rootAt = new int[2];
        getLocationInWindow(at);
        window.getLocationInWindow(rootAt);
        return WindowGaps.of(at, getWidth(), getHeight(), rootAt, window.getWidth(), window.getHeight());
    }

    /** How far the system bars reach into this view from the top (0 when embedded below them). */
    private int topInset() {
        WindowInsets insets = getRootWindowInsets();
        if (insets == null) return 0;
        return Math.max(0, insets.getSystemWindowInsetTop() - gaps()[1]);
    }

    /** Development: a status line over the app, or none. */
    void devStatus(String text) {
        toUi(() -> {
            if (text == null) {
                if (status != null) removeView(status);
                status = null;
                return;
            }
            if (status == null) {
                status = new TextView(getContext());
                status.setTextColor(Color.WHITE);
                status.setBackgroundColor(0xd91a1a1a);
                status.setGravity(Gravity.CENTER);
                status.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
                LayoutParams lp = new LayoutParams(LayoutParams.MATCH_PARENT, Math.round(32 * density));
                lp.gravity = Gravity.TOP;
                status.setTranslationY(topInset());
                addView(status, lp);
            }
            status.setText(text);
            status.bringToFront();
        });
    }

    /** Development: the error screen (tap to dismiss; its Copy button copies the error), or
     * none. With {@code prose} the message wraps to the screen; otherwise its lines are kept
     * (code frames, stack traces) and it scrolls sideways. */
    void devError(String title, String message, boolean prose) {
        toUi(() -> {
            if (errorView != null) removeView(errorView);
            errorView = null;
            if (title == null) return;
            TextView text = new TextView(getContext());
            text.setTextColor(Color.WHITE);
            text.setTypeface(Typeface.MONOSPACE);
            text.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
            // The title alone says it is an error, in a soft red.
            SpannableString all = new SpannableString(title + "\n\n" + message + "\n\n(tap to dismiss)");
            all.setSpan(new ForegroundColorSpan(0xffff6b6b), 0, title.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            text.setText(all);
            int pad = Math.round(16 * density);
            text.setPadding(pad, topInset() + pad, pad, pad);
            ScrollView scroll = new ScrollView(getContext());
            if (prose) {
                scroll.addView(text);
            } else {
                HorizontalScrollView sideways = new HorizontalScrollView(getContext());
                sideways.addView(text);
                scroll.addView(sideways);
            }
            TextView copy = new TextView(getContext());
            copy.setText("Copy");
            copy.setTextColor(Color.WHITE);
            copy.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
            copy.setTypeface(Typeface.DEFAULT_BOLD);
            copy.setGravity(Gravity.CENTER);
            GradientDrawable pill = new GradientDrawable();
            pill.setColor(0x2effffff);
            pill.setCornerRadius(6 * density);
            copy.setBackground(pill);
            String error = title + "\n\n" + message;
            copy.setOnClickListener(v -> {
                SystemUi.setClipboard(getContext(), error);
                copy.setText("Copied");
            });
            LayoutParams at = new LayoutParams(Math.round(76 * density), Math.round(30 * density));
            at.gravity = Gravity.TOP | Gravity.END;
            at.topMargin = topInset() + Math.round(12 * density);
            at.rightMargin = pad;
            FrameLayout view = new FrameLayout(getContext());
            view.setBackgroundColor(0xfa1e1f22);
            view.addView(scroll, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
            view.addView(copy, at);
            // Clear of the system bars and the display cutout on every side (a
            // landscape navigation bar or cutout is at a side), also when the
            // screen shows before the window has its insets. The sides pad the
            // scroll view, so lines scrolled sideways stay clear too.
            view.setOnApplyWindowInsetsListener((v, insets) -> {
                int[] bars = barsInView(insets);
                scroll.setPadding(bars[3], 0, bars[1], 0);
                text.setPadding(pad, bars[0] + pad, pad, bars[2] + pad);
                at.topMargin = bars[0] + Math.round(12 * density);
                at.rightMargin = bars[1] + pad;
                copy.setLayoutParams(at);
                return insets;
            });
            scroll.setOnClickListener(v -> devError(null, null, false));
            text.setOnClickListener(v -> devError(null, null, false));
            errorView = view;
            addView(view, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
            view.requestApplyInsets();
        });
    }
}
