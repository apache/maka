package com.longbridge.nsh;

import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Coverage for a test session's data directory: emptied when the app is
 * launched, kept when Android restores the activity. Plain JDK, no Android
 * APIs, so it runs on a developer machine or in CI without a device:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/TestData.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/TestDataTest.java
 * java -cp target/java-tests com.longbridge.nsh.TestDataTest
 * </pre>
 */
public final class TestDataTest {
    public static void main(String[] args) throws Exception {
        File root = Files.createTempDirectory("nsh-test-data-").toFile();

        File dir = TestData.open(root, "app-0", false);
        check("a launch names the app's directory", dir.equals(new File(root, "app-0")));
        check("a first launch has nothing to empty", !dir.exists());

        Path stored = write(dir, "storage/draft.json");
        Path cached = write(dir, "cache/image.png");
        Path other = write(new File(root, "app-1"), "storage/draft.json");

        TestData.open(root, "app-0", true);
        check("a restored activity keeps the app's storage", Files.exists(stored));
        check("a restored activity keeps the app's caches", Files.exists(cached));

        TestData.open(root, "app-0", false);
        check("a launch empties the app's directory", !new File(root, "app-0").exists());
        check("a launch leaves other apps' directories", Files.exists(other));

        System.out.println("TestDataTest: PASS");
    }

    private static Path write(File dir, String path) throws Exception {
        Path file = dir.toPath().resolve(path);
        Files.createDirectories(file.getParent());
        return Files.write(file, new byte[] {1});
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
