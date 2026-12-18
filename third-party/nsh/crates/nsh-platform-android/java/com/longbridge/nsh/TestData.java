package com.longbridge.nsh;

import java.io.File;

/**
 * The data directory of an app a test session runs in the development host
 * ({@code nsh test --target android}). Free of Android APIs so the rule can be
 * exercised with plain {@code javac} / {@code java}: see {@code
 * tests/java/TestDataTest.java}.
 */
final class TestData {
    private TestData() {}

    /**
     * The directory {@code name} under {@code root}. A launch starts the app
     * with it empty. An activity Android restores ({@code restored}: it was
     * destroyed with its process, or with "Don't keep activities") continues
     * that app, as a packaged app continues with its storage: the directory
     * keeps what the app wrote.
     */
    static File open(File root, String name, boolean restored) {
        File dir = new File(root, name);
        if (!restored) deleteTree(dir);
        return dir;
    }

    private static void deleteTree(File file) {
        File[] children = file.listFiles();
        if (children != null) for (File c : children) deleteTree(c);
        file.delete();
    }
}
