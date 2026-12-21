package com.longbridge.nsh;

import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Coverage for the narrow APK updater provider rules. Plain JDK, no Android
 * APIs, so it runs on a developer machine or in CI without a device:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/UpdateApkRules.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/UpdateApkRulesTest.java
 * java -cp target/java-tests com.longbridge.nsh.UpdateApkRulesTest
 * </pre>
 */
public final class UpdateApkRulesTest {
    private static final String HASH =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    private static final String VALID_NAME = "update-" + HASH + ".apk";

    public static void main(String[] args) throws Exception {
        Path base = Files.createTempDirectory("nsh-update-apk-rules-");
        Path cache = Files.createDirectory(base.resolve("cache"));
        Path staging = Files.createDirectory(cache.resolve(UpdateApkRules.STAGING_DIR));
        Path outside = Files.createDirectory(base.resolve("elsewhere"));

        File stagedApk = Files.createFile(staging.resolve(VALID_NAME)).toFile();
        File arbitraryApk = Files.createFile(staging.resolve("arbitrary.apk")).toFile();
        String upperName = "update-"
                + "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789"
                + ".apk";
        File uppercaseHashApk = Files.createFile(staging.resolve(upperName)).toFile();
        File outsideApk = Files.createFile(outside.resolve(VALID_NAME)).toFile();

        // Filename validation.
        check("digest-named staged APK filename is valid",
                UpdateApkRules.isValidFileName(VALID_NAME));
        check("arbitrary APK filename is rejected",
                !UpdateApkRules.isValidFileName("arbitrary.apk"));
        check("uppercase hex digest filename is rejected",
                !UpdateApkRules.isValidFileName("update-" + HASH.toUpperCase(java.util.Locale.ROOT) + ".apk"));
        check("part file is rejected",
                !UpdateApkRules.isValidFileName(VALID_NAME + ".part"));
        check("traversal filename is rejected",
                !UpdateApkRules.isValidFileName("../" + VALID_NAME));

        // URI authority and path extraction.
        String expectedAuth = UpdateApkRules.authority("com.example.app");
        check("authority matches <package>.nsh-updater",
                "com.example.app.nsh-updater".equals(expectedAuth));
        check("valid URI path extracts filename",
                VALID_NAME.equals(UpdateApkRules.extractFileName(
                        expectedAuth, expectedAuth, "/" + VALID_NAME)));
        check("wrong authority is rejected",
                UpdateApkRules.extractFileName(
                        expectedAuth, "com.example.app.files", "/" + VALID_NAME) == null);
        check("nested path is rejected",
                UpdateApkRules.extractFileName(
                        expectedAuth, expectedAuth, "/sub/" + VALID_NAME) == null);
        check("traversal path is rejected",
                UpdateApkRules.extractFileName(
                        expectedAuth, expectedAuth, "/../" + VALID_NAME) == null);

        // Staged file resolution.
        File resolvedByName = UpdateApkRules.resolveStagedFile(cache.toFile(), VALID_NAME);
        check("valid staged APK resolves by name",
                resolvedByName != null && resolvedByName.equals(stagedApk.getCanonicalFile()));
        File resolvedByFile = UpdateApkRules.resolveStagedFile(cache.toFile(), stagedApk);
        check("valid staged APK resolves by File",
                resolvedByFile != null && resolvedByFile.equals(stagedApk.getCanonicalFile()));
        check("arbitrary filename inside staging dir is refused",
                UpdateApkRules.resolveStagedFile(cache.toFile(), arbitraryApk) == null);
        check("uppercase digest filename inside staging dir is refused",
                UpdateApkRules.resolveStagedFile(cache.toFile(), uppercaseHashApk) == null);
        check("valid filename outside staging dir is refused",
                UpdateApkRules.resolveStagedFile(cache.toFile(), outsideApk) == null);

        // Symlink rejection (both file symlink and staging dir symlink).
        String hash2 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        String symlinkName = "update-" + hash2 + ".apk";
        Path symlinkApk = Files.createSymbolicLink(staging.resolve(symlinkName), outsideApk.toPath());
        check("symlinked APK in staging dir is refused by name",
                UpdateApkRules.resolveStagedFile(cache.toFile(), symlinkName) == null);
        check("symlinked APK in staging dir is refused by File",
                UpdateApkRules.resolveStagedFile(cache.toFile(), symlinkApk.toFile()) == null);

        Path symlinkCache = Files.createDirectory(base.resolve("symlink-cache"));
        Files.createSymbolicLink(symlinkCache.resolve(UpdateApkRules.STAGING_DIR), outside);
        check("symlinked staging directory is refused",
                UpdateApkRules.resolveStagedFile(symlinkCache.toFile(), VALID_NAME) == null);

        // Provider registration validation.
        String cls = "com.longbridge.nsh.UpdateApkProvider";
        check("valid private grantable UpdateApkProvider is accepted",
                UpdateApkRules.isValidProvider(
                        "com.example.app", "com.example.app", cls, false, true, cls));
        check("exported provider is rejected",
                !UpdateApkRules.isValidProvider(
                        "com.example.app", "com.example.app", cls, true, true, cls));
        check("provider without grantUriPermissions is rejected",
                !UpdateApkRules.isValidProvider(
                        "com.example.app", "com.example.app", cls, false, false, cls));
        check("wrong provider class (e.g. FilesProvider) is rejected",
                !UpdateApkRules.isValidProvider(
                        "com.example.app",
                        "com.example.app",
                        "com.longbridge.nsh.FilesProvider",
                        false,
                        true,
                        cls));
        check("provider from another package is rejected",
                !UpdateApkRules.isValidProvider(
                        "com.example.app", "com.other.app", cls, false, true, cls));

        // Archive package name validation.
        check("matching APK package name is accepted",
                UpdateApkRules.matchesAppPackage("com.example.app", "com.example.app"));
        check("mismatched APK package name is rejected",
                !UpdateApkRules.matchesAppPackage("com.example.app", "com.evil.other"));
        check("null archive package name is rejected",
                !UpdateApkRules.matchesAppPackage("com.example.app", null));

        System.out.println("UpdateApkRulesTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
