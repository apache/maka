package com.longbridge.nsh;

import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Base64;
import android.webkit.CookieManager;
import android.webkit.DownloadListener;
import android.webkit.URLUtil;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.net.URLDecoder;
import java.nio.file.Files;
import java.nio.file.StandardOpenOption;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicLong;

/**
 * A web view's downloads ({@code onDownload}, Rust's {@code on_download_pending}), the Android transport of
 * {@code nsh_core::webview::downloads}. The core decides the destination, the staging, the publication and the
 * outcome; this class offers each download, writes the staging file the core names and says when it stopped.
 *
 * <p>Android's WebView hands a download to its {@link DownloadListener} as a URL, a user agent, a
 * {@code Content-Disposition} and a MIME type, the response itself already released: no held transfer can be
 * continued, as WebKit's and WebView2's are. So a download of a web page is offered as a request NSH makes itself
 * ({@code WebDownloadSource::Request}): on the core's {@code StartDownload} one GET of that URL with the page's
 * cookies, its user agent and a referrer as Chrome would send it, its redirects followed only within what the web
 * view may show ({@link Mounter#allowsWebview}), its body written as received ({@code Accept-Encoding: identity}).
 * The method of the page's own request is not known (the listener does not say, and a URL cannot tell a POST
 * apart), so the offer gives none, and a form's POST download is fetched with a GET. The offer declares no size:
 * the listener's length is the WebView's response's, maybe compressed, and the core holds the file to a declared
 * size. A {@code data:} URL is decoded here, and a {@code blob:} URL, whose bytes only the page holds, is offered
 * with none ({@code WebDownloadSource::None}): it can only be cancelled.
 *
 * <p>Everything but the transfer runs on the UI thread; the transfer runs on a thread of its own and posts back.
 * {@code StartDownload} is answered once the staging file exists (or with why it could not be made), a running
 * download's {@code CancelDownload} once its writer stopped, and one that ran to its end with its
 * {@code DownloadEnd}.
 */
final class WebDownloads implements DownloadListener {
    private static final ExecutorService TRANSFERS = Executors.newCachedThreadPool(run -> {
        Thread thread = new Thread(run, "nsh-download");
        thread.setDaemon(true);
        return thread;
    });
    private static final AtomicLong NEXT = new AtomicLong();
    /** As Chrome's network stack: a redirect chain longer than this fails. */
    private static final int REDIRECTS = 20;
    /** How often progress is told, at most. */
    private static final long PROGRESS_MS = 100;

    private final Mounter mounter;
    private final int node;
    private final Delegate box;
    private final Handler ui = new Handler(Looper.getMainLooper());
    /** By id, on the UI thread: offered, then running, until they end. */
    private final Map<String, Download> downloads = new HashMap<>();
    private boolean disposed;

    /** What the web view tells its downloads. */
    interface Delegate {
        /** Whether the app hears downloads: a listener, or Rust's {@code defer_downloads}. */
        boolean offersDownloads();

        /** The page's URL, for the referrer; null without one. */
        String pageUrl();

        /** Whether the web view may show {@code url} (its app's grant and its own narrowing). */
        boolean allows(String url);
    }

    private static final class Download {
        final String id, url, userAgent, referrer;
        /** How the bytes come: 0 a request, 1 a {@code data:} URL, 2 none (a {@code blob:}). */
        final int kind;
        /** The core's requests waiting for this download's writer. */
        String starting, cancelling;
        boolean running;
        volatile boolean cancelled;
        volatile HttpURLConnection connection;

        Download(String id, String url, String userAgent, String referrer, int kind) {
            this.id = id;
            this.url = url;
            this.userAgent = userAgent;
            this.referrer = referrer;
            this.kind = kind;
        }
    }

    WebDownloads(Mounter mounter, int node, Delegate box) {
        this.mounter = mounter;
        this.node = node;
        this.box = box;
    }

    @Override
    public void onDownloadStart(String url, String userAgent, String contentDisposition, String mimeType,
            long contentLength) {
        long handle = mounter.handle();
        if (disposed || handle == 0 || !box.offersDownloads()) return;
        String scheme = Uri.parse(url).getScheme();
        int kind = "data".equalsIgnoreCase(scheme) ? 1
                : "http".equalsIgnoreCase(scheme) || "https".equalsIgnoreCase(scheme) ? 0 : 2;
        String id = "android-" + NEXT.incrementAndGet();
        downloads.put(id, new Download(id, url, userAgent, referrer(box.pageUrl(), url), kind));
        String type = mimeType == null || mimeType.isEmpty() ? null : mimeType;
        Native.downloadOffer(handle, node, id, url, filename(url, kind, contentDisposition, type), type,
                kind == 2 ? "none" : "request");
    }

    /**
     * The file name a download suggests. A {@code data:} or {@code blob:} URL names nothing: its response's
     * {@code Content-Disposition} when it has one, else {@code download} with its type's extension (the link's
     * {@code download} attribute does not reach the listener).
     */
    static String filename(String url, int kind, String contentDisposition, String mimeType) {
        if (kind == 0 || contentDisposition != null && !contentDisposition.isEmpty()) {
            return URLUtil.guessFileName(kind == 0 ? url : "", contentDisposition, mimeType);
        }
        String extension = mimeType == null ? null
                : android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(mimeType);
        return extension == null ? "download" : "download." + extension;
    }

    /** The core's {@code StartDownload}: request {@code request} writes download {@code id} into {@code staging}. */
    void start(String request, String id, String staging) {
        Download d = downloads.get(id);
        if (d == null) {
            reply(request, "there is no download " + id);
        } else if (d.kind == 2) {
            reply(request, "the page holds this download's bytes: it can only be cancelled");
        } else if (d.running || d.starting != null) {
            reply(request, "the download " + id + " already started");
        } else {
            d.starting = request;
            d.running = true;
            TRANSFERS.execute(() -> transfer(d, new File(staging)));
        }
    }

    /** The core's {@code CancelDownload}: answered once download {@code id} writes no more. */
    void cancel(String request, String id) {
        Download d = downloads.get(id);
        if (d == null || !d.running) {
            // Offered only, or already over: nothing writes.
            downloads.remove(id);
            reply(request, null);
            return;
        }
        d.cancelling = request;
        stop(d);
    }

    /**
     * The web view goes: nothing new is offered and every transfer stops. Each still reports its writer stopping
     * when it does (its cancel's answer, else its end as a teardown), which the core, or what outlives it, waits for
     * before it removes the staging file.
     */
    void dispose() {
        disposed = true;
        for (Download d : downloads.values()) stop(d);
    }

    private static void stop(Download d) {
        d.cancelled = true;
        HttpURLConnection connection = d.connection;
        if (connection != null) {
            // Unblocks a read waiting for the network.
            TRANSFERS.execute(connection::disconnect);
        }
    }

    /** On a transfer thread: writes {@code d} into {@code staging}, then posts how it ended. */
    private void transfer(Download d, File staging) {
        OutputStream out;
        try {
            // A new file: the core's staging path names none yet.
            out = Files.newOutputStream(staging.toPath(), StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE);
        } catch (IOException | RuntimeException e) {
            String why = "the download cannot be written: " + e.getMessage();
            ui.post(() -> ended(d, false, 0, null, why, true));
            return;
        }
        ui.post(() -> started(d));
        long written = 0;
        String code = null, failure = null;
        try (OutputStream file = out; InputStream in = d.kind == 1 ? data(d.url) : open(d)) {
            byte[] buffer = new byte[64 * 1024];
            long told = 0;
            for (int n; !d.cancelled && (n = in.read(buffer)) != -1; ) {
                file.write(buffer, 0, n);
                written += n;
                long now = SystemClock.uptimeMillis();
                if (now - told >= PROGRESS_MS) {
                    told = now;
                    long received = written;
                    ui.post(() -> progressed(d, received));
                }
            }
        } catch (Refused e) {
            code = "ERR_ACCESS_DENIED";
            failure = e.getMessage();
        } catch (IOException | RuntimeException e) {
            failure = e.getMessage() != null ? e.getMessage() : e.toString();
        } finally {
            HttpURLConnection connection = d.connection;
            if (connection != null) connection.disconnect();
        }
        boolean finished = failure == null && !d.cancelled;
        long bytes = written;
        if (!finished && mounter.handle() == 0) {
            // No engine left to clean the staging: what this writer wrote goes with it.
            if (!staging.delete() && staging.exists()) android.util.Log.w("nsh", "a stopped download's file stays: " + staging);
        }
        String why = d.cancelled ? "the download was cancelled" : failure, reason = code;
        ui.post(() -> ended(d, finished, bytes, reason, why, false));
    }

    /** A redirect out of what the web view may show. */
    private static final class Refused extends IOException {
        Refused(String message) {
            super(message);
        }
    }

    /** The response body of {@code d}'s request, after its redirects. */
    private InputStream open(Download d) throws IOException {
        String url = d.url;
        CookieManager cookies = CookieManager.getInstance();
        for (int hop = 0; hop <= REDIRECTS && !d.cancelled; hop++) {
            HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
            d.connection = c;
            c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(30_000);
            c.setReadTimeout(60_000);
            c.setRequestProperty("Accept-Encoding", "identity");
            if (d.userAgent != null && !d.userAgent.isEmpty()) c.setRequestProperty("User-Agent", d.userAgent);
            String cookie = cookies.getCookie(url);
            if (cookie != null) c.setRequestProperty("Cookie", cookie);
            String referrer = hop == 0 ? d.referrer : referrer(d.referrer, url);
            if (referrer != null) c.setRequestProperty("Referer", referrer);
            int status = c.getResponseCode();
            // Any case: HTTP/2 sends header names in lower case.
            for (Map.Entry<String, List<String>> header : c.getHeaderFields().entrySet()) {
                if (header.getKey() == null || !header.getKey().equalsIgnoreCase("Set-Cookie")) continue;
                for (String value : header.getValue()) cookies.setCookie(url, value);
            }
            if (status >= 300 && status < 400 && c.getHeaderField("Location") != null) {
                String next = new URL(new URL(url), c.getHeaderField("Location")).toString();
                c.disconnect();
                if (!allowed(next)) throw new Refused("the download was redirected to " + next + ", which is not granted");
                url = next;
                continue;
            }
            if (status < 200 || status >= 300) {
                throw new IOException("the server answered " + status
                        + (c.getResponseMessage() != null ? " " + c.getResponseMessage() : ""));
            }
            return c.getInputStream();
        }
        throw new IOException(d.cancelled ? "the download was cancelled" : "too many redirects");
    }

    /** Whether the web view may show {@code url}, asked on the UI thread, where its rules live. */
    private boolean allowed(String url) throws IOException {
        boolean[] allowed = new boolean[1];
        java.util.concurrent.CountDownLatch asked = new java.util.concurrent.CountDownLatch(1);
        ui.post(() -> {
            allowed[0] = !disposed && box.allows(url);
            asked.countDown();
        });
        try {
            asked.await();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new IOException("the download was interrupted");
        }
        return allowed[0];
    }

    /** A {@code data:} URL's bytes. */
    static InputStream data(String url) throws IOException {
        int comma = url.indexOf(',');
        if (comma < 0) throw new IOException("a data: URL without data");
        String header = url.substring(5, comma), body = url.substring(comma + 1);
        if (header.toLowerCase(java.util.Locale.ROOT).endsWith(";base64")) {
            try {
                return new ByteArrayInputStream(Base64.decode(URLDecoder.decode(body, "UTF-8"), Base64.DEFAULT));
            } catch (IllegalArgumentException e) {
                throw new IOException("a data: URL whose base64 does not read");
            }
        }
        return new ByteArrayInputStream(DataUrls.percentDecoded(body));
    }

    /**
     * The {@code Referer} a request of {@code target} from page {@code page} carries, as Chrome's default policy
     * ({@code strict-origin-when-cross-origin}) has it: the page's URL to its own origin, its origin elsewhere,
     * nothing from {@code https} to {@code http} or from a page that is no web page.
     */
    static String referrer(String page, String target) {
        if (page == null) return null;
        Uri from = Uri.parse(page), to = Uri.parse(target);
        String scheme = from.getScheme();
        if (!"http".equalsIgnoreCase(scheme) && !"https".equalsIgnoreCase(scheme) || from.getHost() == null) {
            return null;
        }
        if ("https".equalsIgnoreCase(scheme) && "http".equalsIgnoreCase(to.getScheme())) return null;
        String origin = scheme.toLowerCase(java.util.Locale.ROOT) + "://" + from.getEncodedAuthority();
        boolean same = scheme.equalsIgnoreCase(to.getScheme())
                && from.getEncodedAuthority() != null && from.getEncodedAuthority().equalsIgnoreCase(to.getEncodedAuthority());
        if (!same) return origin + "/";
        int hash = page.indexOf('#');
        return hash < 0 ? page : page.substring(0, hash);
    }

    private void started(Download d) {
        if (d.starting == null) return;
        String request = d.starting;
        d.starting = null;
        reply(request, null);
    }

    private void progressed(Download d, long received) {
        long handle = mounter.handle();
        if (disposed || handle == 0 || d.cancelled) return;
        Native.downloadProgress(handle, node, d.id, received);
    }

    /**
     * {@code d}'s writer stopped: its cancel, or its start when the file could not be made ({@code notStarted}),
     * hears it, else the core hears the end.
     */
    private void ended(Download d, boolean finished, long bytes, String code, String failure, boolean notStarted) {
        downloads.remove(d.id);
        d.running = false;
        if (notStarted && d.starting != null) {
            String request = d.starting;
            d.starting = null;
            reply(request, failure);
            if (d.cancelling != null) reply(d.cancelling, null);
            return;
        }
        if (d.cancelling != null) {
            reply(d.cancelling, null);
            return;
        }
        long handle = mounter.handle();
        if (handle == 0) return;
        if (disposed && !finished) {
            // Stopped by the web view going, as Linux reports it.
            code = "ERR_NSH_DOWNLOAD_TEARDOWN";
            failure = "the web view was removed";
        }
        Native.downloadEnd(handle, node, d.id, finished, bytes, code, finished ? null : failure);
    }

    private void reply(String request, String error) {
        long handle = mounter.handle();
        if (handle == 0) return;
        Native.webViewReply(handle, node, request, error);
    }
}
