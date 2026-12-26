package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.ContextThemeWrapper;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.webkit.JavascriptInterface;
import android.webkit.MimeTypeMap;
import android.webkit.PermissionRequest;
import android.webkit.WebChromeClient;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.ValueCallback;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.util.ArrayList;
import java.util.List;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Objects;
import org.json.JSONObject;
import org.json.JSONTokener;

/**
 * `<webview>`: an {@code android.webkit.WebView}. Pages reach the app through
 * {@code window.nsh.postMessage};
 * the app's messages arrive as {@code message} events on {@code window}.
 *
 * <p>{@code incognito}: Android's WebView keeps cookies and DOM storage in
 * one store per app, which every web view shares and which stays. An
 * incognito web view only changes what is its own: it loads without the
 * HTTP cache and saves no form data.
 *
 * <p>When the page's renderer process ends (it crashed, or the system
 * reclaimed its memory), the app stays: this WebView is dropped, the app
 * hears {@code onError} with {@code ERR_NSH_WEBVIEW_TERMINATED}, and the
 * next {@code reload()}, {@code load()} or new source makes a new one.
 *
 * <p>A page's own full-screen control ({@code element.requestFullscreen()},
 * a video's full-screen button) takes the screen: WebView hands over a view
 * showing the element ({@code onShowCustomView}), which covers the window
 * the web view is in, with the system bars hidden. Back leaves it before
 * anything else in the app ({@link Mounter#handleBack}), as the page's own
 * exit does.
 */
@SuppressLint({"ViewConstructor", "SetJavaScriptEnabled"})
final class WebBox extends WidgetBox {
    private Page web;
    /** Captures sharing this page's texture; ordinary WebViews need no extra layer. */
    private int captureLayers;
    /** Source kind (0 none, 1 uri, 2 html) and fields; null before the first load. */
    private Object[] source;
    private String injected, injectedBefore, userAgent;
    /**
     * {@code injectedBefore}, run by the WebView as each document starts. Null where it cannot, and the fields below
     * stand in.
     */
    private WebStartScript startScript;
    /**
     * The {@code html} source's document carries {@code injectedBefore} as its first script ({@link #withBefore}):
     * pending until its load starts, then the URL Android reports for it, whose loads (a reload, the history) run
     * the script themselves. {@code onPageStarted} runs it for every other document.
     */
    private boolean inlinePending;
    private String inlineUrl;
    /** {@code allowOrigin}: the one origin besides the app's hosts (null: none). */
    private String allowOrigin;
    /** {@code allowNavigation}: the hosts this view may show, one per line (null: not narrowed). */
    private String allowNavigation;
    private boolean scrollable = true;
    /**
     * {@code scrollable={false}}: the touch under way keeps enclosing scroll views out until the page leaves its
     * drag unused ({@link Page#overScrollBy}).
     */
    private boolean awaitingPage;
    // The last props, to set up a WebView made after a renderer ended.
    private boolean javaScriptEnabled, incognito, zoomable;
    private boolean disposed, processGone;
    /** Rust's {@code defer_downloads}: the app takes downloads without a listener of its own. */
    private boolean deferDownloads;
    /** The downloads of this view's pages ({@code onDownload}). */
    private final WebDownloads downloads;
    /** Deleted while its page still shows leaving ({@link #freeze}): the still shown in place of the web view. */
    private Frozen frozen;
    /** The page's full screen: what covers the window, and how the page hears it end. Null outside it. */
    private android.widget.FrameLayout fullScreen;
    private WebChromeClient.CustomViewCallback fullScreenExit;
    /** The system bars before the full screen hid them ({@link SystemUi#hideBars}). */
    private int[] barsBefore;
    private final Handler evaluationHandler = new Handler(Looper.getMainLooper());
    private final HashMap<Integer, Evaluation> evaluations = new HashMap<>();
    // The shared page wrapper enforces the result limit; leave room for its envelope.
    private static final int MAX_ENVELOPE_BYTES = 1048576 + 1024;

    private final class Evaluation {
        final int request;
        final String generation, pollScript, cleanupScript;
        final Runnable poll;

        Evaluation(int request, String generation, String pollScript, String cleanupScript) {
            this.request = request;
            this.generation = generation;
            this.pollScript = pollScript;
            this.cleanupScript = cleanupScript;
            poll = () -> runEvaluation(this, pollScript);
        }
    }

    private WebBox(Context context, Mounter mounter, int id, Page web) {
        super(context, mounter, id, web);
        this.web = web;
        downloads = new WebDownloads(mounter, id, new WebDownloads.Delegate() {
            @Override
            public boolean offersDownloads() {
                return deferDownloads || mounter.wants(id, Native.DOWNLOAD) || mounter.wants(id, Native.DOWNLOAD_PENDING);
            }

            @Override
            public String pageUrl() {
                return disposed || processGone ? null : WebBox.this.web.getUrl();
            }

            @Override
            public boolean allows(String url) {
                return mounter.allowsWebview(url, allowOrigin, allowNavigation);
            }
        });
        attach(web);
    }

    /** The core's request {@code request} for download {@code download}: 0 start into {@code staging}, 1 cancel. */
    void downloadRequest(String request, int operation, String download, String staging) {
        if (operation == 0) downloads.start(request, download, staging);
        else if (operation == 1) downloads.cancel(request, download);
        else Native.webViewReply(mounter.handle(), id, request, "unsupported web view operation");
    }

    private void attach(Page web) {
        web.box = this;
        if (captureLayers > 0) web.setLayerType(View.LAYER_TYPE_HARDWARE, null);
        web.getSettings().setDomStorageEnabled(true);
        // Match WKWebView and desktop engines: media the page starts from a native message (WebRTC audio)
        // must play without a tap inside the page.
        web.getSettings().setMediaPlaybackRequiresUserGesture(false);
        web.addJavascriptInterface(new Bridge(), "nsh");
        web.setWebViewClient(new Client());
        web.setWebChromeClient(new Chrome());
        web.setDownloadListener(downloads);
        web.setOnTouchListener((v, e) -> {
            int action = e.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                // The page handles its drags (scrolls, inner scroll areas, sliders, sortable lists): keep enclosing
                // scroll views out. A page that does not scroll keeps only the drags it uses, as WebKit's in a
                // `UIScrollView` with scrolling off on iOS: until its viewport gets the drag ({@link Page}).
                awaitingPage = !scrollable;
                v.getParent().requestDisallowInterceptTouchEvent(true);
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                awaitingPage = false;
            }
            // Every touch reaches the page, also with `scrollable={false}`, which only stops its viewport
            // scrolling ({@link #NO_SCROLL}): its own drag handlers hear the moves until an enclosing scroll
            // view takes a drag the page left, and then a `touchcancel`.
            return false;
        });
    }

    /**
     * The page's WebView. Chromium moves the page's viewport through {@link #overScrollBy}, and a drag reaches it
     * there only when nothing in the page used it: no inner scroll area scrolled along it, no handler cancelled the
     * touch ({@code preventDefault}), no {@code touch-action} kept it from panning.
     */
    static final class Page extends WebView {
        WebBox box;
        private final ContextThemeWrapper themed;
        private boolean night;

        Page(Context context, boolean night) {
            this(new ContextThemeWrapper(context, theme(night)), night);
        }

        private Page(ContextThemeWrapper themed, boolean night) {
            super(themed);
            this.themed = themed;
            this.night = night;
        }

        private static int theme(boolean night) {
            return night ? android.R.style.Theme_DeviceDefault : android.R.style.Theme_DeviceDefault_Light;
        }

        /**
         * The page's {@code prefers-color-scheme}, and the look of its selects' lists. WebView reads it from its
         * context's theme ({@code isLightTheme}), not from the configuration: the activity's, which stays the one the
         * app started with, says nothing of the appearance shown. It reads the theme again only as one of its settings
         * changes.
         */
        void setNight(boolean value) {
            if (value == night) return;
            night = value;
            themed.setTheme(theme(value));
            WebSettings settings = getSettings();
            boolean gesture = settings.getMediaPlaybackRequiresUserGesture();
            settings.setMediaPlaybackRequiresUserGesture(!gesture);
            settings.setMediaPlaybackRequiresUserGesture(gesture);
        }

        @Override
        protected boolean overScrollBy(int deltaX, int deltaY, int scrollX, int scrollY, int scrollRangeX,
                int scrollRangeY, int maxOverScrollX, int maxOverScrollY, boolean isTouchEvent) {
            WebBox b = box;
            if (b != null && b.awaitingPage && (deltaX != 0 || deltaY != 0)) {
                // The drag went to a viewport that does not scroll: enclosing scroll views may take it. The one
                // along the drag intercepts the next move and the page hears the touch cancelled.
                b.awaitingPage = false;
                if (getParent() != null) getParent().requestDisallowInterceptTouchEvent(false);
                return false;
            }
            return super.overScrollBy(deltaX, deltaY, scrollX, scrollY, scrollRangeX, scrollRangeY, maxOverScrollX,
                    maxOverScrollY, isTouchEvent);
        }
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        // A screen sliding as a layer can't show a web view ({@link StackBox#slideLayer}).
        for (android.view.ViewParent p = getParent(); p instanceof View; p = p.getParent()) {
            if (p instanceof StackBox.ScreenBox && ((View) p).getLayerType() == View.LAYER_TYPE_HARDWARE) {
                ((View) p).setLayerType(View.LAYER_TYPE_NONE, null);
            }
            // A box that clips to continuous corners draws differently over a web view
            // ({@link Box#drawChildren}): it records its drawing anew.
            if (p instanceof Box) ((View) p).invalidate();
        }
        // Out of the window (a covered page) it heard nothing of a change.
        appearanceChanged();
    }

    @Override
    protected void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        appearanceChanged();
    }

    /** The appearance shown changed (the system's, or the app's): the page's follows. */
    void appearanceChanged() {
        if (!disposed && !processGone) web.setNight(mounter.night());
    }

    /**
     * {@code scrollable={false}}: a style keeps the page's viewport from scrolling ({@code overflow: hidden} on
     * its root element) while its scripts still may and its inner scrollable elements still scroll, as on iOS
     * (a {@code UIScrollView} with scrolling off), Windows and Linux. Applied as each document starts and when
     * the prop changes; {@code scrollable} turned back on removes it.
     */
    private static String noScroll(boolean scrollable) {
        return "(function () { var on = " + scrollable + "; var id = 'nsh-no-scroll';"
                + " function apply() { var s = document.getElementById(id);"
                + " if (on) { if (s) s.remove(); return; }"
                + " if (!s && document.documentElement) { s = document.createElement('style'); s.id = id;"
                + " s.textContent = 'html { overflow: hidden !important; }';"
                + " document.documentElement.appendChild(s); } }"
                + " if (document.documentElement) apply();"
                + " else document.addEventListener('readystatechange', apply, { once: true }); })();";
    }

    private static final String NO_SCROLL = noScroll(false);

    /** Puts the {@link #NO_SCROLL} style in the current document when the page does not scroll. */
    private void applyNoScroll(WebView view) {
        if (!scrollable) view.evaluateJavascript(NO_SCROLL, null);
    }

    /** Lets captures sample the page without replaying its functor at another viewport size. */
    void retainCaptureLayer() {
        if (captureLayers++ == 0) web.setLayerType(View.LAYER_TYPE_HARDWARE, null);
    }

    void releaseCaptureLayer() {
        if (--captureLayers == 0) web.setLayerType(View.LAYER_TYPE_NONE, null);
    }

    /**
     * A web view, or an empty box when the system has no WebView (no
     * provider installed or enabled: {@code new WebView} throws). The app
     * then hears {@code onError} with {@code ERR_FEATURE_UNAVAILABLE_ON_PLATFORM}
     * and shows what it has instead.
     */
    static Box make(Context context, Mounter mounter, int id) {
        Page web;
        try {
            web = new Page(context, mounter.night());
        } catch (RuntimeException e) {
            android.util.Log.w("nsh", "WebView is not available: " + e);
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "code"},
                    new Object[] {"WebView is not available: " + e.getMessage(),
                            "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"});
            return new Box(context, mounter, id);
        }
        return new WebBox(context, mounter, id, web);
    }

    /** Called from the page on a binder thread. */
    private final class Bridge {
        @JavascriptInterface
        public void postMessage(String data) {
            post(() -> {
                if (!disposed && !processGone) {
                    mounter.eventMap(id, Native.MESSAGE, new String[] {"data"}, new Object[] {data});
                }
            });
        }
    }

    private final class Client extends WebViewClient {
        /**
         * Top-level navigations stay within the app's `webview` capability
         * and the web view's {@code allowOrigin}.
         */
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            if (disposed || processGone) return true;
            if (!request.isForMainFrame()) return false;
            String url = request.getUrl().toString();
            if (mounter.allowsWebview(url, allowOrigin, allowNavigation)) {
                // A link to the inline document's own URL (its base URL) loads a document of the network, not it.
                if (url.equals(inlineUrl)) inlineUrl = null;
                return false;
            }
            android.util.Log.w("nsh", "web view navigation to " + url + " is not granted");
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "code", "url"},
                    new Object[] {"navigation to " + url + " is not granted", "ERR_ACCESS_DENIED", url});
            return true;
        }

        @Override
        public void onPageStarted(WebView view, String url, Bitmap favicon) {
            if (disposed || processGone) return;
            cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The document navigated");
            applyNoScroll(view);
            boolean inline = inlinePending || (inlineUrl != null && inlineUrl.equals(url));
            if (inlinePending) {
                inlinePending = false;
                inlineUrl = url;
            }
            if (injectedBefore != null && startScript == null && !inline) view.evaluateJavascript(injectedBefore, null);
            state(Native.LOAD_START, url, true);
        }

        @Override
        public void onPageCommitVisible(WebView view, String url) {
            // onPageStarted can come before the new document replaces the old one: its first paint has the style.
            if (disposed || processGone) return;
            applyNoScroll(view);
        }

        @Override
        public void onPageFinished(WebView view, String url) {
            if (disposed || processGone) return;
            if (injected != null) view.evaluateJavascript(injected, null);
            state(Native.LOAD, url, false);
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
            if (disposed || processGone) return;
            if (!request.isForMainFrame()) return;
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "url"},
                    new Object[] {String.valueOf(error.getDescription()), request.getUrl().toString()});
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            // Returning true for every WebView keeps the app alive: unhandled,
            // Android ends the app's process along with the renderer.
            if (disposed || processGone || view != web) return true;
            processGone = true;
            endFullScreen();
            cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The web content process terminated");
            // A WebView with a lost renderer cannot be reused: drop it and
            // make a new one when the app asks for a page again.
            removeView(web);
            web.destroy();
            String message = detail.didCrash()
                    ? "The web content process crashed"
                    : "The system ended the web content process";
            android.util.Log.w("nsh", "web view: " + message);
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "code"},
                    new Object[] {message, "ERR_NSH_WEBVIEW_TERMINATED"});
            return true;
        }
    }

    /** Media capture ({@code getUserMedia}): what the app's {@code webview.media} grants. */
    private final class Chrome extends WebChromeClient {
        /** The page asks for the screen: {@code view} shows its full-screen element. */
        @Override
        public void onShowCustomView(View view, CustomViewCallback callback) {
            enterFullScreen(view, callback);
        }

        /** The page left full screen itself, or after {@link #leaveFullScreen}. */
        @Override
        public void onHideCustomView() {
            endFullScreen();
        }

        /**
         * {@code <input type="file">}: the system's document picker, offering the types the input accepts. The page
         * reads only the files the user picks, so no capability is checked (as on macOS). {@code callback} is answered
         * exactly once: {@code null} (cancelled, or no picker could show) is the page's {@code cancel}.
         */
        @Override
        public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
            if (disposed || processGone) return false;
            boolean multiple = params.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE;
            Intent intent = new Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple);
            String[] types = mimeTypes(params.getAcceptTypes());
            if (types.length > 0) intent.putExtra(Intent.EXTRA_MIME_TYPES, types);
            Activities.start(SystemUi.activity(getContext()), intent, (code, data, reason, message) -> {
                if (reason != null) android.util.Log.w("nsh", "web view file input: " + message);
                callback.onReceiveValue(code == Activity.RESULT_OK ? chosen(getContext(), data, multiple) : null);
            });
            return true;
        }

        @Override
        public void onPermissionRequest(PermissionRequest request) {
            List<String> granted = new ArrayList<>();
            List<String> system = new ArrayList<>();
            for (String resource : request.getResources()) {
                String kind, permission;
                if (PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(resource)) {
                    kind = "microphone";
                    permission = android.Manifest.permission.RECORD_AUDIO;
                } else if (PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(resource)) {
                    kind = "camera";
                    permission = android.Manifest.permission.CAMERA;
                } else {
                    continue;
                }
                if (!mounter.allowsWebMedia(kind)) {
                    android.util.Log.w("nsh", "web view " + kind + " capture is not granted: add it to capabilities.webview.media");
                    continue;
                }
                granted.add(resource);
                system.add(permission);
            }
            if (granted.isEmpty()) {
                request.deny();
                return;
            }
            String[] resources = granted.toArray(new String[0]);
            Context context = getContext();
            List<String> missing = new ArrayList<>();
            for (String p : system) {
                if (context.checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) missing.add(p);
            }
            if (missing.isEmpty()) {
                request.grant(resources);
            } else if (SystemUi.activity(context) != null) {
                boolean asked = Permissions.ask(SystemUi.activity(context), missing.toArray(new String[0]), results -> {
                    boolean allowed = results != null && results.length > 0;
                    if (results != null) {
                        for (int r : results) allowed &= r == PackageManager.PERMISSION_GRANTED;
                    }
                    if (allowed) request.grant(resources);
                    else request.deny();
                });
                if (!asked) request.deny();
            } else {
                request.deny();
            }
        }
    }

    /**
     * The MIME types of a file input's {@code accept} ({@code image/*}, {@code .pdf}). None, offering any file, when
     * one is unknown, as {@code Picker.pickFiles} does.
     */
    private static String[] mimeTypes(String[] accept) {
        List<String> types = new ArrayList<>();
        for (String entry : accept) {
            String type = entry.trim().toLowerCase(java.util.Locale.ROOT);
            if (type.isEmpty()) continue;
            if (type.startsWith(".")) type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(type.substring(1));
            if (type == null || type.indexOf('/') < 0) return new String[0];
            if (!types.contains(type)) types.add(type);
        }
        return types.toArray(new String[0]);
    }

    /**
     * The files a picker's result holds, at most one unless {@code multiple}; {@code null}: none. The picker is
     * whichever app took the intent, and the web view reads what it returns with this app's access, so a URI the
     * picker did not grant (a {@code file:} path, this app's own provider) is left out ({@link ShareReceiver#canRead}).
     */
    static Uri[] chosen(Context context, Intent data, boolean multiple) {
        if (data == null) return null;
        List<Uri> uris = new ArrayList<>();
        ClipData clip = data.getClipData();
        if (clip == null) {
            if (data.getData() != null) uris.add(data.getData());
        } else {
            int count = multiple ? clip.getItemCount() : Math.min(1, clip.getItemCount());
            for (int i = 0; i < count; i++) {
                Uri uri = clip.getItemAt(i).getUri();
                if (uri != null) uris.add(uri);
            }
        }
        java.util.Set<String> own = ShareReceiver.ownAuthorities(context);
        int picked = uris.size();
        uris.removeIf(uri -> own == null || !ShareReceiver.canRead(context, uri, own));
        if (uris.size() < picked) android.util.Log.w("nsh", "web view file input: left out " + (picked - uris.size())
                + " file(s) the picker did not grant");
        return uris.isEmpty() ? null : uris.toArray(new Uri[0]);
    }

    private void state(int kind, String url, boolean loading) {
        String[] keys = {"url", "title", "loading", "canGoBack", "canGoForward"};
        Object[] values = {url, Objects.toString(web.getTitle(), ""), loading, web.canGoBack(), web.canGoForward()};
        if (mounter.wants(id, kind)) mounter.eventMap(id, kind, keys, values);
        if (mounter.wants(id, Native.NAVIGATION_STATE_CHANGE)) {
            mounter.eventMap(id, Native.NAVIGATION_STATE_CHANGE, keys, values);
        }
    }

    /**
     * Puts the page's full-screen {@code view} over the whole window the web view is in (the activity's, or a modal's
     * dialog), above the app, and hides the system bars. Refused (the page hears its full screen end) while another web
     * view of the app has the screen, or when the web view is not in a window.
     */
    private void enterFullScreen(View view, WebChromeClient.CustomViewCallback callback) {
        View root = getRootView();
        if (disposed || processGone || mounter.hasFullScreenWeb() || !isAttachedToWindow()
                || !(root instanceof ViewGroup)) {
            callback.onCustomViewHidden();
            return;
        }
        android.widget.FrameLayout cover = new android.widget.FrameLayout(getContext());
        cover.setBackgroundColor(android.graphics.Color.BLACK);
        // Touches the page's view leaves stop here, not on the app under it.
        cover.setClickable(true);
        cover.addView(view, new android.widget.FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        ((ViewGroup) root).addView(cover, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        fullScreen = cover;
        fullScreenExit = callback;
        barsBefore = SystemUi.hideBars(root);
        view.requestFocus();
        mounter.webFullScreen(this, true);
    }

    /** Ends the page's full screen from the app's side (Back, the activity or the view going): the page hears it. */
    void leaveFullScreen() {
        WebChromeClient.CustomViewCallback exit = fullScreenExit;
        endFullScreen();
        // WebView then calls onHideCustomView, which finds nothing left to do.
        if (exit != null) exit.onCustomViewHidden();
    }

    /** Takes the full-screen view off the window and gives the system bars back. */
    private void endFullScreen() {
        android.widget.FrameLayout cover = fullScreen;
        if (cover == null) return;
        fullScreen = null;
        fullScreenExit = null;
        int[] bars = barsBefore;
        barsBefore = null;
        if (cover.getParent() instanceof ViewGroup) {
            ViewGroup root = (ViewGroup) cover.getParent();
            root.removeView(cover);
            SystemUi.restoreBars(root, bars);
        }
        mounter.webFullScreen(this, false);
    }

    @SuppressWarnings("deprecation") // setSaveFormData: still honored before Android 8.
    void configure(Object[] source, String injected, String injectedBefore, String userAgent,
            boolean scrollable, boolean javaScriptEnabled, boolean incognito, boolean zoomable,
            String allowOrigin, String allowNavigation, boolean deferDownloads) {
        if (disposed) return;
        this.deferDownloads = deferDownloads;
        boolean revived = processGone;
        if (processGone && !revive()) return;
        if (!javaScriptEnabled) cancelEvaluations("ERR_NSH_WEBVIEW_SCRIPT", "JavaScript is disabled");
        // Read with the first props: the core keeps it from changing.
        if (this.source == null && incognito) {
            WebSettings settings = web.getSettings();
            settings.setCacheMode(WebSettings.LOAD_NO_CACHE);
            settings.setSaveFormData(false);
        }
        if (this.source == null && zoomable) zoom(web.getSettings());
        // Before the source loads: a new origin applies to the next navigation.
        this.allowOrigin = allowOrigin;
        this.allowNavigation = allowNavigation;
        boolean scriptsChanged = !Objects.equals(injected, this.injected)
                || !Objects.equals(injectedBefore, this.injectedBefore);
        this.injected = injected;
        boolean beforeChanged = !Objects.equals(injectedBefore, this.injectedBefore);
        this.injectedBefore = injectedBefore;
        if (beforeChanged) setStartScript();
        // The page shown takes the change now; pages loaded later as they start.
        if (this.source != null && scrollable != this.scrollable) web.evaluateJavascript(noScroll(scrollable), null);
        this.scrollable = scrollable;
        this.javaScriptEnabled = javaScriptEnabled;
        if (this.source == null) {
            this.incognito = incognito;
            this.zoomable = zoomable;
        }
        web.setVerticalScrollBarEnabled(scrollable);
        web.setHorizontalScrollBarEnabled(scrollable);
        web.getSettings().setJavaScriptEnabled(javaScriptEnabled);
        if (!Objects.equals(userAgent, this.userAgent)) {
            this.userAgent = userAgent;
            web.getSettings().setUserAgentString(userAgent);
        }
        if (revived || this.source == null || !java.util.Arrays.equals(source, this.source) || scriptsChanged) {
            this.source = source;
            if ((int) source[0] != 0) {
                cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The document navigated");
            }
            loadSource();
        }
    }

    /**
     * {@code zoomable}: pinch zoom with no on-screen buttons. The page's
     * viewport keeps its say over the layout width (wide viewport and
     * overview mode stay as they are).
     */
    static void zoom(WebSettings settings) {
        settings.setSupportZoom(true);
        settings.setBuiltInZoomControls(true);
        settings.setDisplayZoomControls(false);
    }

    /** Before a page loads: the script counts from the next document on. */
    private void setStartScript() {
        if (startScript != null) startScript.remove();
        startScript = injectedBefore == null ? null : WebStartScript.add(web, injectedBefore);
    }

    private void loadSource() {
        switch ((int) source[0]) {
            case 1:
                inlinePending = false;
                inlineUrl = null;
                web.loadUrl((String) source[1]);
                break;
            case 2:
                String html = (String) source[1];
                inlinePending = injectedBefore != null && startScript == null;
                inlineUrl = null;
                if (inlinePending) html = withBefore(html, injectedBefore);
                web.loadDataWithBaseURL((String) source[2], html, "text/html", "UTF-8", null);
                break;
            default: break;
        }
    }

    /**
     * A doctype at the start of a document, after a byte order mark, spaces and comments, which nothing but those
     * may come before (quirks mode otherwise).
     */
    private static final java.util.regex.Pattern DOCTYPE = java.util.regex.Pattern.compile(
            "^\\uFEFF?(?:\\s|<!--.*?-->)*<!doctype[^>]*>",
            java.util.regex.Pattern.CASE_INSENSITIVE | java.util.regex.Pattern.DOTALL);
    private static final java.util.regex.Pattern SCRIPT_END =
            java.util.regex.Pattern.compile("</script", java.util.regex.Pattern.CASE_INSENSITIVE);

    /**
     * {@code html} with {@code script} as its first script, after its doctype, as the web backend writes it: for a
     * WebView without {@link WebStartScript}, where {@code evaluateJavascript} in {@code onPageStarted} runs
     * after the document's first scripts.
     */
    static String withBefore(String html, String script) {
        java.util.regex.Matcher doctype = DOCTYPE.matcher(html);
        int at = doctype.find() ? doctype.end() : 0;
        String tag = "<script>" + SCRIPT_END.matcher(script).replaceAll("<\\\\/script") + "</script>";
        return html.substring(0, at) + tag + html.substring(at);
    }

    /**
     * A new WebView in place of the one whose renderer ended, set up with
     * the last props; false (the app hears why) when none can be made.
     */
    @SuppressWarnings("deprecation") // setSaveFormData, as in configure.
    private boolean revive() {
        Page fresh;
        try {
            fresh = new Page(getContext(), mounter.night());
        } catch (RuntimeException e) {
            android.util.Log.w("nsh", "WebView is not available: " + e);
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "code"},
                    new Object[] {"WebView is not available: " + e.getMessage(),
                            "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"});
            return false;
        }
        web = fresh;
        attach(fresh);
        replaceWidget(fresh);
        processGone = false;
        WebSettings settings = fresh.getSettings();
        if (incognito) {
            settings.setCacheMode(WebSettings.LOAD_NO_CACHE);
            settings.setSaveFormData(false);
        }
        if (zoomable) zoom(settings);
        settings.setJavaScriptEnabled(javaScriptEnabled);
        if (userAgent != null) settings.setUserAgentString(userAgent);
        // The former one went with the WebView it was added to.
        startScript = null;
        setStartScript();
        fresh.setVerticalScrollBarEnabled(scrollable);
        fresh.setHorizontalScrollBarEnabled(scrollable);
        return true;
    }

    /** Commands 4–9 of `Mounter.command`. */
    void command(int kind, String text) {
        if (disposed) return;
        if (processGone) {
            // reload() shows the app's page again in a new WebView.
            if (kind == 4 && source != null && revive()) loadSource();
            return;
        }
        if (kind >= 4 && kind <= 6) {
            cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The document navigated");
        }
        switch (kind) {
            case 4: web.reload(); break;
            case 5: web.goBack(); break;
            case 6: web.goForward(); break;
            case 7: web.stopLoading(); break;
            case 8: web.evaluateJavascript(text, null); break;
            case 9:
                web.evaluateJavascript("window.dispatchEvent(new MessageEvent('message', { data: "
                        + JSONObject.quote(text) + " }));", null);
                break;
            default: break;
        }
    }

    /**
     * Command 46 of `Mounter.command` (`load()`): `url` with `headers` on its
     * own request; WebView sends them with no subresource or later navigation.
     */
    void load(String url, java.util.Map<String, String> headers) {
        if (disposed) return;
        if (processGone && !revive()) return;
        cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The document navigated");
        web.loadUrl(url, headers);
    }

    /**
     * Command 75 of `Mounter.command` ({@code sendInput}): input for the page as the user's own, so its events are
     * trusted. {@code what}: 0 a tap at ({@code x}, {@code y}) of the viewport, in CSS pixels, 1 {@code text} typed,
     * 2 Enter, 3 Tab, 4 Escape, 5 Backspace. It goes to the page's view, not through the window: the app's own
     * touch and key handling never sees it. The web view takes the focus, as it does when the user taps it.
     */
    void sendInput(int what, float x, float y, String text) {
        if (disposed || processGone) return;
        if (!web.hasFocus()) web.requestFocus();
        switch (what) {
            case 0: tap(x, y); break;
            case 1: type(text); break;
            case 2: key(KeyEvent.KEYCODE_ENTER, 0); break;
            case 3: key(KeyEvent.KEYCODE_TAB, 0); break;
            case 4: key(KeyEvent.KEYCODE_ESCAPE, 0); break;
            case 5: key(KeyEvent.KEYCODE_DEL, 0); break;
            default: break;
        }
    }

    /** A finger down and up at a point of the viewport. */
    @SuppressWarnings("deprecation") // getScale: onScaleChanged, its replacement, does not tell the first scale.
    private void tap(float x, float y) {
        // Pixels per CSS pixel: the display's density at the page's own scale.
        float scale = web.getScale();
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP}) {
            MotionEvent e = MotionEvent.obtain(now, now, action, x * scale, y * scale, 0);
            e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
            web.onTouchEvent(e);
            e.recycle();
        }
    }

    /**
     * Types {@code text} into what has the page's focus: each character on the US layout's key for it, and what no
     * US key types ({@code é}, CJK, emoji) on no key, as an input method commits it.
     */
    private void type(String text) {
        KeyCharacterMap layout = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
        for (int i = 0; i < text.length(); ) {
            int c = text.codePointAt(i);
            i += Character.charCount(c);
            KeyEvent key = c == '\r' ? null : WebKeys.typing(layout, c);
            if (c == '\r') {
                // A CR LF is one line break.
                if (i >= text.length() || text.charAt(i) != '\n') key(KeyEvent.KEYCODE_ENTER, 0);
            } else if (key != null) {
                key(key.getKeyCode(), key.getMetaState());
            } else {
                // The connection of the page's focused field (WebView keeps one); none: nothing takes text.
                InputConnection field = web.onCreateInputConnection(new EditorInfo());
                if (field != null) field.commitText(new String(Character.toChars(c)), 1);
            }
        }
    }

    /** A key's down and up, with its scan code: WebView names {@code KeyboardEvent.code} by it. */
    private void key(int code, int meta) {
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
            web.dispatchKeyEvent(new KeyEvent(now, now, action, code, 0, meta, KeyCharacterMap.VIRTUAL_KEYBOARD,
                    WebKeys.scanCode(code), 0, InputDevice.SOURCE_KEYBOARD));
        }
    }

    /** Starts a request without exposing a page-to-native bridge. */
    void evaluate(int request, String generation, String start, String poll, String cleanup) {
        if (disposed) return;
        if (processGone || !web.getSettings().getJavaScriptEnabled()) {
            evaluationError(request, generation, processGone ? "ERR_NSH_WEBVIEW_ABORTED" : "ERR_NSH_WEBVIEW_SCRIPT",
                    processGone ? "The web content process terminated" : "JavaScript is disabled");
            return;
        }
        cancelEvaluation(request);
        Evaluation evaluation = new Evaluation(request, generation, poll, cleanup);
        evaluations.put(request, evaluation);
        // The core keeps the deadline: it cancels the request when the
        // app's timeout passes.
        runEvaluation(evaluation, start);
    }

    private boolean active(Evaluation evaluation) {
        return !disposed && !processGone && evaluations.get(evaluation.request) == evaluation;
    }

    private void runEvaluation(Evaluation evaluation, String script) {
        if (!active(evaluation)) return;
        try {
            web.evaluateJavascript(script, encoded -> {
                if (!active(evaluation)) return;
                try {
                    // Android JSON-encodes the string returned by the shared
                    // wrapper. Decode that one extra layer, not the result value.
                    if (encoded == null) {
                        failEvaluation(evaluation, "ERR_NSH_WEBVIEW_SCRIPT", "WebView returned an invalid evaluation response");
                        return;
                    }
                    if (encoded.length() > MAX_ENVELOPE_BYTES * 6 + 2) {
                        failEvaluation(evaluation, "ERR_NSH_QUOTA_EXCEEDED", "The JavaScript result is too large");
                        return;
                    }
                    Object decoded = new JSONTokener(encoded).nextValue();
                    if (!(decoded instanceof String)) {
                        failEvaluation(evaluation, "ERR_NSH_WEBVIEW_SCRIPT", "WebView returned an invalid evaluation response");
                        return;
                    }
                    String envelope = (String) decoded;
                    if (envelope.getBytes(StandardCharsets.UTF_8).length > MAX_ENVELOPE_BYTES) {
                        failEvaluation(evaluation, "ERR_NSH_QUOTA_EXCEEDED", "The JavaScript result is too large");
                        return;
                    }
                    String status = new JSONObject(envelope).getString("status");
                    if (status.equals("pending")) {
                        evaluationHandler.postDelayed(evaluation.poll, 25);
                    } else if (status.equals("ok") || status.equals("error")) {
                        finishEvaluation(evaluation, envelope);
                    } else {
                        failEvaluation(evaluation, "ERR_NSH_WEBVIEW_SCRIPT", "WebView returned an invalid evaluation response");
                    }
                } catch (org.json.JSONException error) {
                    failEvaluation(evaluation, "ERR_NSH_WEBVIEW_SCRIPT", "WebView returned an invalid evaluation response");
                }
            });
        } catch (RuntimeException error) {
            failEvaluation(evaluation, "ERR_NSH_WEBVIEW_SCRIPT", "WebView could not evaluate JavaScript");
        }
    }

    private void evaluationReply(int request, String generation, String envelope) {
        // Internal completions do not depend on an app event listener.
        mounter.eventMap(id, Native.WEB_EVALUATION, new String[] {"id", "data", "generation"},
                new Object[] {Double.valueOf(Integer.toUnsignedLong(request)), envelope, generation});
    }

    private void evaluationError(int request, String generation, String code, String message) {
        evaluationReply(request, generation, "{\"status\":\"error\",\"code\":" + JSONObject.quote(code)
                + ",\"message\":" + JSONObject.quote(message) + "}");
    }

    private void finishEvaluation(Evaluation evaluation, String envelope) {
        if (!active(evaluation)) return;
        cancelEvaluation(evaluation.request);
        evaluationReply(evaluation.request, evaluation.generation, envelope);
    }

    private void failEvaluation(Evaluation evaluation, String code, String message) {
        if (!active(evaluation)) return;
        cancelEvaluation(evaluation.request);
        evaluationError(evaluation.request, evaluation.generation, code, message);
    }

    /** Core cancellation is silent and also removes the page's pending cell. */
    void cancelEvaluation(int request) {
        Evaluation evaluation = evaluations.remove(request);
        if (evaluation == null) return;
        evaluationHandler.removeCallbacks(evaluation.poll);
        if (!disposed && !processGone) {
            try {
                web.evaluateJavascript(evaluation.cleanupScript, null);
            } catch (RuntimeException ignored) {
                // A dead renderer has no remaining page cell to release.
            }
        }
    }

    private void cancelEvaluations(String code, String message) {
        for (Evaluation evaluation : evaluations.values().toArray(new Evaluation[0])) {
            cancelEvaluation(evaluation.request);
            evaluationError(evaluation.request, evaluation.generation, code, message);
        }
    }

    /** The web view a still of the box is taken of ({@link Mounter#freezeDeleted}), or null when it has none. */
    View stillOf() {
        return disposed || processGone ? null : web;
    }

    /**
     * Deleted while its page still shows leaving ({@link Mounter#delete}), as the batch ends: the web view stops and
     * goes at once, its media, scripts and frames included, and tells the app nothing more. {@code still}, a still of
     * what it showed, takes its place until the box is taken down; with none, the box shows only its own look
     * meanwhile.
     */
    void freeze(Frozen still) {
        if (disposed) return;
        leaveFullScreen();
        if (still != null) {
            frozen = still;
            web.onPause();
            replaceWidget(still);
        }
        dispose();
    }

    void destroy() {
        // Taken down after it froze: its still goes now, the web view went then.
        if (frozen != null) {
            frozen.release();
            frozen = null;
        }
        dispose();
    }

    /** Stops the web view and lets it go. */
    private void dispose() {
        if (disposed) return;
        leaveFullScreen();
        cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The web view was disposed");
        disposed = true;
        downloads.dispose();
        evaluationHandler.removeCallbacksAndMessages(null);
        if (!processGone) {
            web.stopLoading();
            removeView(web);
            web.destroy();
        }
    }
}
