package com.longbridge.nsh;

import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.net.ProxySelector;
import java.net.ServerSocket;
import java.net.SocketAddress;
import java.net.URI;
import java.net.URL;
import java.util.Arrays;
import java.util.List;

/**
 * Dev server reads while a system HTTP proxy is set. Plain JDK, no Android APIs:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/Net.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/DevServerReadTest.java
 * java -cp target/java-tests com.longbridge.nsh.DevServerReadTest
 * </pre>
 */
public final class DevServerReadTest {
    public static void main(String[] args) throws Exception {
        byte[] font = new byte[160 * 1024];
        for (int i = 0; i < font.length; i++) font[i] = (byte) i;
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/assets/", exchange -> {
            exchange.sendResponseHeaders(200, font.length);
            exchange.getResponseBody().write(font);
            exchange.close();
        });
        server.start();
        // A proxy that never reaches the dev server.
        int dead;
        try (ServerSocket s = new ServerSocket(0)) {
            dead = s.getLocalPort();
        }
        Proxy proxy = new Proxy(Proxy.Type.HTTP, new InetSocketAddress("127.0.0.1", dead));
        ProxySelector.setDefault(new ProxySelector() {
            @Override
            public List<Proxy> select(URI uri) {
                return List.of(proxy);
            }

            @Override
            public void connectFailed(URI uri, SocketAddress sa, IOException e) {}
        });
        String url = "http://127.0.0.1:" + server.getAddress().getPort() + "/assets/src/fonts/Font.ttf";
        try {
            boolean proxied;
            try {
                Net.readAll(new URL(url).openConnection().getInputStream());
                proxied = false;
            } catch (IOException expected) {
                proxied = true;
            }
            check("a plain connection goes through the system proxy and fails", proxied);
            check("the dev server's file arrives whole despite the proxy",
                    Arrays.equals(Net.readDevServer(url), font));
        } finally {
            server.stop(0);
        }
        System.out.println("DevServerReadTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
