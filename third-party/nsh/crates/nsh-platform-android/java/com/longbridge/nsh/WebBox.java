package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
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
    private WebView web;
    /** Captures sharing this page's texture; ordinary WebViews need no extra layer. */
    private int captureLayers;
    /** Source kind (0 none, 1 uri, 2 html) and fields; null before the first load. */
    private Object[] source;
    private String injected, injectedBefore, userAgent;
    /** {@code allowOrigin}: the one origin besides the app's hosts (null: none). */
    private String allowOrigin;
    /** {@code allowNavigation}: the hosts this view may show, one per line (null: not narrowed). */
    private String allowNavigation;
    private boolean scrollable = true;
    /**
     * {@code scrollable={false}}: the drag under way waits for the page's word ({@link #KEPT_DRAGS}) before an
     * enclosing scroll view may take it.
     */
    private boolean awaitingPage;
    // The last props, to set up a WebView made after a renderer ended.
    private boolean javaScriptEnabled, incognito, zoomable;
    private boolean disposed, processGone;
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

    private WebBox(Context context, Mounter mounter, int id, WebView web) {
        super(context, mounter, id, web);
        this.web = web;
        attach(web);
    }

    private void attach(WebView web) {
        if (captureLayers > 0) web.setLayerType(View.LAYER_TYPE_HARDWARE, null);
        web.getSettings().setDomStorageEnabled(true);
        // Match WKWebView and desktop engines: media the page starts from a native message (WebRTC audio)
        // must play without a tap inside the page.
        web.getSettings().setMediaPlaybackRequiresUserGesture(false);
        web.addJavascriptInterface(new Bridge(), "nsh");
        web.addJavascriptInterface(new Drags(), "nshDrags");
        web.setWebViewClient(new Client());
        web.setWebChromeClient(new Chrome());
        web.setOnTouchListener((v, e) -> {
            int action = e.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                // The page handles its drags (scrolls, sliders, sortable lists): keep enclosing scroll views out.
                // A page that does not scroll keeps only the drags it claims, as WebKit's in a `UIScrollView`
                // with scrolling off on iOS: until it says ({@link #KEPT_DRAGS}). Without JavaScript it has
                // no handlers to claim one, so a drag along an enclosing scroll view's axis is that view's.
                awaitingPage = !scrollable && javaScriptEnabled;
                if (scrollable || awaitingPage) v.getParent().requestDisallowInterceptTouchEvent(true);
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                awaitingPage = false;
            }
            // Every touch reaches the page, also with `scrollable={false}`, which only stops its viewport
            // scrolling ({@link #NO_SCROLL}): its own drag handlers hear the moves until an enclosing scroll
            // view takes a drag the page left, and then a `touchcancel`.
            return false;
        });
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
                + " else document.addEventListener('readystatechange', apply, { once: true }); })();"
                + (scrollable ? "" : KEPT_DRAGS);
    }

    /**
     * {@code scrollable={false}}: tells {@link Drags} when the page leaves a drag to enclosing scroll views. The
     * page keeps it, as WebKit's on iOS, when its handlers cancel the {@code touchstart} or the first
     * {@code touchmove} ({@code preventDefault}) or the touch starts in an element with
     * {@code touch-action: none}. Passive listeners on the window, the last to hear a bubbling event, so the
     * page's own handlers have run; installed once per document.
     */
    private static final String KEPT_DRAGS = "(function () { if (window.__nshDrags) return; window.__nshDrags = true;"
            + " var told = false;"
            + " function kept(e) { if (e.defaultPrevented) return true;"
            + " for (var n = e.target; n && n.nodeType === 1; n = n.parentElement)"
            + " if (getComputedStyle(n).touchAction === 'none') return true; return false; }"
            + " addEventListener('touchstart', function (e) { told = kept(e); }, { passive: true });"
            + " addEventListener('touchmove', function (e) { if (told) return; told = true;"
            + " if (!e.defaultPrevented) nshDrags.left(); }, { passive: true }); })();";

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
        WebView web;
        try {
            web = new WebView(context);
        } catch (RuntimeException e) {
            android.util.Log.w("nsh", "WebView is not available: " + e);
            mounter.eventMap(id, Native.ERROR, new String[] {"message", "code"},
                    new Object[] {"WebView is not available: " + e.getMessage(),
                            "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"});
            return new Box(context, mounter, id);
        }
        return new WebBox(context, mounter, id, web);
    }

    /** {@link #KEPT_DRAGS}, from the page on a binder thread. */
    private final class Drags {
        /** The page left the drag under way: enclosing scroll views may take it. */
        @JavascriptInterface
        public void left() {
            post(() -> {
                if (!awaitingPage || disposed) return;
                awaitingPage = false;
                web.getParent().requestDisallowInterceptTouchEvent(false);
            });
        }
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
            if (mounter.allowsWebview(url, allowOrigin, allowNavigation)) return false;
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
            if (injectedBefore != null) view.evaluateJavascript(injectedBefore, null);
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
            String allowOrigin, String allowNavigation) {
        if (disposed) return;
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
        this.injectedBefore = injectedBefore;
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

    private void loadSource() {
        switch ((int) source[0]) {
            case 1: web.loadUrl((String) source[1]); break;
            case 2: web.loadDataWithBaseURL((String) source[2], (String) source[1], "text/html", "UTF-8", null); break;
            default: break;
        }
    }

    /**
     * A new WebView in place of the one whose renderer ended, set up with
     * the last props; false (the app hears why) when none can be made.
     */
    @SuppressWarnings("deprecation") // setSaveFormData, as in configure.
    private boolean revive() {
        WebView fresh;
        try {
            fresh = new WebView(getContext());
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

    void destroy() {
        if (disposed) return;
        leaveFullScreen();
        cancelEvaluations("ERR_NSH_WEBVIEW_ABORTED", "The web view was disposed");
        disposed = true;
        evaluationHandler.removeCallbacksAndMessages(null);
        if (!processGone) {
            web.stopLoading();
            removeView(web);
            web.destroy();
        }
    }
}
