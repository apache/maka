package com.longbridge.nsh;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;

/**
 * Path, filename, authority, and metadata validation rules for
 * {@link UpdateApkProvider} and {@link Updater}. Free of Android APIs so the
 * rules can be exercised with plain {@code javac} / {@code java}: see
 * {@code tests/java/com/longbridge/nsh/UpdateApkRulesTest.java}.
 */
final class UpdateApkRules {
    static final String STAGING_DIR = "nsh-updater-apks";
    static final String AUTHORITY_SUFFIX = ".nsh-updater";
    static final String APK_MIME = "application/vnd.android.package-archive";

    private static final String FILE_PREFIX = "update-";
    private static final String FILE_SUFFIX = ".apk";
    private static final int SHA256_HEX_LEN = 64;
    private static final int FILE_NAME_LEN =
            FILE_PREFIX.length() + SHA256_HEX_LEN + FILE_SUFFIX.length();

    private UpdateApkRules() {}

    /** Provider authority for {@code packageName}, or {@code null} when invalid. */
    static String authority(String packageName) {
        if (packageName == null || packageName.isEmpty()) return null;
        return packageName + AUTHORITY_SUFFIX;
    }

    /** Staging directory under {@code cacheDir}, or {@code null} when unavailable. */
    static File stagingRoot(File cacheDir) {
        return cacheDir == null ? null : new File(cacheDir, STAGING_DIR);
    }

    /**
     * Whether {@code name} is a digest-named staged APK produced by
     * {@code nsh_updater::apk::stage_apk}: {@code update-<64 lowercase hex>.apk}.
     */
    static boolean isValidFileName(String name) {
        if (name == null || name.length() != FILE_NAME_LEN) return false;
        if (!name.startsWith(FILE_PREFIX) || !name.endsWith(FILE_SUFFIX)) return false;
        int start = FILE_PREFIX.length();
        int end = start + SHA256_HEX_LEN;
        for (int i = start; i < end; i++) {
            char c = name.charAt(i);
            boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f');
            if (!hex) return false;
        }
        return true;
    }

    /**
     * Extracts and validates the single staged filename from a {@code content:}
     * URI's authority and path. Rejects wrong authorities, nested paths, path
     * traversal, and unexpected filenames.
     */
    static String extractFileName(String expectedAuthority, String authority, String rawPath) {
        if (expectedAuthority == null || expectedAuthority.isEmpty()) return null;
        if (!expectedAuthority.equals(authority)) return null;
        if (rawPath == null || rawPath.isEmpty() || rawPath.charAt(0) != '/') return null;
        String name = rawPath.substring(1);
        if (name.indexOf('/') >= 0 || name.indexOf('\\') >= 0) return null;
        return isValidFileName(name) ? name : null;
    }

    /**
     * Resolves {@code fileName} under {@code <cacheDir>/nsh-updater-apks},
     * rejecting missing files, non-regular files, symlinks at either the
     * staging directory or the APK itself, and any path escaping the staging
     * directory.
     */
    static File resolveStagedFile(File cacheDir, String fileName) {
        if (cacheDir == null || !isValidFileName(fileName)) return null;
        File root = stagingRoot(cacheDir);
        Path rootPath = root.toPath();
        if (Files.isSymbolicLink(rootPath)
                || !Files.isDirectory(rootPath, LinkOption.NOFOLLOW_LINKS)) {
            return null;
        }
        File candidate = new File(root, fileName);
        Path candidatePath = candidate.toPath();
        if (Files.isSymbolicLink(candidatePath)
                || !Files.isRegularFile(candidatePath, LinkOption.NOFOLLOW_LINKS)) {
            return null;
        }
        try {
            File canonicalRoot = root.getCanonicalFile();
            File canonicalFile = candidate.getCanonicalFile();
            File parent = canonicalFile.getParentFile();
            if (parent == null || !parent.equals(canonicalRoot)) return null;
            if (!fileName.equals(canonicalFile.getName())) return null;
            return canonicalFile;
        } catch (IOException e) {
            return null;
        }
    }

    /**
     * Resolves {@code file} as a staged APK under {@code <cacheDir>/nsh-updater-apks},
     * rejecting symlinks on {@code file} itself as well as paths outside the
     * private staging directory.
     */
    static File resolveStagedFile(File cacheDir, File file) {
        if (cacheDir == null || file == null) return null;
        Path inputPath = file.toPath();
        if (Files.isSymbolicLink(inputPath)
                || !Files.isRegularFile(inputPath, LinkOption.NOFOLLOW_LINKS)) {
            return null;
        }
        File resolved = resolveStagedFile(cacheDir, file.getName());
        if (resolved == null) return null;
        try {
            return resolved.equals(file.getCanonicalFile()) ? resolved : null;
        } catch (IOException e) {
            return null;
        }
    }

    /**
     * Verifies that the resolved provider metadata matches NSH's own private,
     * grantable {@link UpdateApkProvider} in this app's package.
     */
    static boolean isValidProvider(
            String appPackage,
            String providerPackage,
            String providerClassName,
            boolean exported,
            boolean grantUriPermissions,
            String expectedClassName) {
        if (appPackage == null || appPackage.isEmpty()) return false;
        if (expectedClassName == null || expectedClassName.isEmpty()) return false;
        return appPackage.equals(providerPackage)
                && expectedClassName.equals(providerClassName)
                && !exported
                && grantUriPermissions;
    }

    /** Whether a downloaded APK's manifest package matches this running app's package. */
    static boolean matchesAppPackage(String appPackage, String archivePackage) {
        return appPackage != null
                && !appPackage.isEmpty()
                && appPackage.equals(archivePackage);
    }
}
