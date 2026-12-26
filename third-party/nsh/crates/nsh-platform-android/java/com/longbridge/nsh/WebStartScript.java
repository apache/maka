package com.longbridge.nsh;

import android.os.Build;
import android.webkit.WebView;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;

/**
 * A script that runs as each document of a web view starts, before the document's own. The framework's
 * {@code WebView} has none; the WebView package offers it to androidx.webkit
 * ({@code WebViewCompat.addDocumentStartJavaScript}) through interfaces it keeps for every released androidx. This
 * calls the same ones, without the dependency.
 */
final class WebStartScript {
    private static final String BOUNDARY = "org.chromium.support_lib_boundary.";
    /** The WebView package's androidx entry; null when it has none or cannot run such scripts. */
    private static InvocationHandler factory;
    private static Method createWebView, addScript, removeScript;
    private static boolean looked;

    private final InvocationHandler handle;

    private WebStartScript(InvocationHandler handle) {
        this.handle = handle;
    }

    /**
     * Runs {@code script} as each page of {@code web} loaded from now on starts, not in the page's frames (as the
     * other platforms do). Null where the WebView cannot: before Android 9, or an old WebView package.
     */
    static WebStartScript add(WebView web, String script) {
        if (Build.VERSION.SDK_INT < 28 || !available()) return null;
        try {
            InvocationHandler provider = (InvocationHandler) call(factory, createWebView, web);
            return new WebStartScript((InvocationHandler) call(provider, addScript,
                    "if (window === window.top) {\n" + script + "\n}", new String[] {"*"}));
        } catch (Throwable e) {
            android.util.Log.w("nsh", "web view: no script at the document's start: " + e);
            return null;
        }
    }

    /** The pages loaded from now on do not run it. */
    void remove() {
        try {
            call(handle, removeScript);
        } catch (Throwable e) {
            android.util.Log.w("nsh", "web view: a script at the document's start stays: " + e);
        }
    }

    @android.annotation.TargetApi(28)
    private static boolean available() {
        if (looked) return factory != null;
        looked = true;
        try {
            ClassLoader loader = WebView.getWebViewClassLoader();
            InvocationHandler found = (InvocationHandler) Class
                    .forName("org.chromium.support_lib_glue.SupportLibReflectionUtil", false, loader)
                    .getDeclaredMethod("createWebViewProviderFactory").invoke(null);
            Class<?> factories = Class.forName(BOUNDARY + "WebViewProviderFactoryBoundaryInterface", false, loader);
            String[] features = (String[]) call(found, factories.getMethod("getSupportedFeatures"));
            if (!java.util.Arrays.asList(features).contains("DOCUMENT_START_SCRIPT:1")) return false;
            createWebView = factories.getMethod("createWebView", WebView.class);
            addScript = Class.forName(BOUNDARY + "WebViewProviderBoundaryInterface", false, loader)
                    .getMethod("addDocumentStartJavaScript", String.class, String[].class);
            removeScript = Class.forName(BOUNDARY + "ScriptHandlerBoundaryInterface", false, loader).getMethod("remove");
            factory = found;
        } catch (Throwable e) {
            android.util.Log.w("nsh", "web view: no scripts at the document's start: " + e);
        }
        return factory != null;
    }

    /** The handlers look the method up by its name on the object behind them and take no proxy. */
    private static Object call(InvocationHandler target, Method method, Object... args) throws Throwable {
        return target.invoke(null, method, args);
    }
}
