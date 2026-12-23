package com.longbridge.nsh;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.Arrays;

/**
 * Android APK self-update bridge for {@code nsh/updater}: checks whether this
 * packaged APK is allowed to install updates, exposes the private cache
 * staging directory, validates the staged APK's package name, and hands it to
 * Android's package installer via {@link UpdateApkProvider} (prompting for
 * "Install unknown apps" in system settings first when needed).
 */
final class Updater {
    private static final String CONFIG_ASSET = "nsh/assets/nsh-updater.json";
    private static final Handler main = new Handler(Looper.getMainLooper());

    private Updater() {}

    /**
     * Whether this running Android app can self-install APKs:
     * {@code REQUEST_INSTALL_PACKAGES} is declared in the manifest, NSH's
     * narrow {@link UpdateApkProvider} is registered for
     * {@code <package>.nsh-updater}, and the shipped APK's
     * {@code nsh-updater.json} matches {@code expectedConfig}. Callable from
     * any thread.
     */
    static boolean canInstall(byte[] expectedConfig) {
        Context context = Permissions.application();
        if (context == null || expectedConfig == null || expectedConfig.length == 0) {
            return false;
        }
        if (!Permissions.declared(context, Manifest.permission.REQUEST_INSTALL_PACKAGES)) {
            return false;
        }
        if (!UpdateApkProvider.isRegistered(context)) {
            return false;
        }
        try (InputStream in = context.getAssets().open(CONFIG_ASSET)) {
            byte[] shipped = Net.readAll(in);
            return Arrays.equals(shipped, expectedConfig);
        } catch (IOException e) {
            return false;
        }
    }

    /** Private directory under the app's cache for staging verified APKs; {@code null} before start. */
    static String stagingDir() {
        Context context = Permissions.application();
        File dir = UpdateApkProvider.stagingDir(context);
        return dir == null ? null : dir.getAbsolutePath();
    }

    /**
     * Launches Android's package installer for a verified staged APK at
     * {@code path}, asking the user to grant {@code REQUEST_INSTALL_PACKAGES}
     * in system settings first if needed. Answers Rust request {@code key} via
     * {@link #nativeInstallResult}. Callable from any thread.
     */
    static void installApk(String path, long key) {
        main.post(() -> {
            Context context = Permissions.application();
            if (context == null) {
                nativeInstallResult(key, "failed", "no NshView was made yet");
                return;
            }
            if (!Permissions.declared(context, Manifest.permission.REQUEST_INSTALL_PACKAGES)) {
                nativeInstallResult(key, "failed",
                        "manifest does not declare android.permission.REQUEST_INSTALL_PACKAGES");
                return;
            }
            if (!UpdateApkProvider.isRegistered(context)) {
                nativeInstallResult(key, "failed",
                        "manifest does not register com.longbridge.nsh.UpdateApkProvider");
                return;
            }
            File input = path == null || path.isEmpty() ? null : new File(path);
            File staged = UpdateApkRules.resolveStagedFile(context.getCacheDir(), input);
            if (staged == null) {
                nativeInstallResult(key, "failed", "staged APK file is missing or invalid");
                return;
            }
            PackageInfo archive = parsePackageArchive(context, staged.getAbsolutePath());
            if (archive == null
                    || !UpdateApkRules.matchesAppPackage(context.getPackageName(), archive.packageName)) {
                nativeInstallResult(key, "failed",
                        "downloaded APK package does not match this app");
                return;
            }
            Uri uri = UpdateApkProvider.uriForFile(context, staged);
            if (uri == null) {
                nativeInstallResult(key, "failed", "staged APK cannot be served by UpdateApkProvider");
                return;
            }
            if (context.getPackageManager().canRequestPackageInstalls()) {
                launchInstaller(context, uri, key);
                return;
            }
            requestInstallPermissionAndLaunch(context, uri, key);
        });
    }

    private static PackageInfo parsePackageArchive(Context context, String archivePath) {
        try {
            PackageManager pm = context.getPackageManager();
            if (Build.VERSION.SDK_INT >= 33) {
                return pm.getPackageArchiveInfo(archivePath, PackageManager.PackageInfoFlags.of(0));
            }
            @SuppressWarnings("deprecation")
            PackageInfo legacy = pm.getPackageArchiveInfo(archivePath, 0);
            return legacy;
        } catch (RuntimeException e) {
            return null;
        }
    }

    private static void requestInstallPermissionAndLaunch(Context context, Uri uri, long key) {
        Activity activity = Permissions.front();
        Intent settings = new Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.fromParts("package", context.getPackageName(), null));
        Activities.start(activity, settings, (code, data, reason, message) -> {
            if ("not-found".equals(reason)) {
                Intent fallback = new Intent(
                        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", context.getPackageName(), null));
                Activities.start(Permissions.front(), fallback,
                        (fbCode, fbData, fbReason, fbMessage) ->
                                finishAfterSettings(context, uri, key, fbReason, fbMessage));
                return;
            }
            finishAfterSettings(context, uri, key, reason, message);
        });
    }

    private static void finishAfterSettings(
            Context context, Uri uri, long key, String reason, String message) {
        if (reason != null) {
            nativeInstallResult(key, "failed",
                    message != null && !message.isEmpty() ? message : reason);
            return;
        }
        if (!context.getPackageManager().canRequestPackageInstalls()) {
            nativeInstallResult(key, "permission-required",
                    "install permission was not granted: allow installing apps from this source in Settings");
            return;
        }
        launchInstaller(context, uri, key);
    }

    private static void launchInstaller(Context context, Uri uri, long key) {
        Intent intent = new Intent(Intent.ACTION_VIEW);
        intent.setDataAndType(uri, UpdateApkRules.APK_MIME);
        intent.setClipData(ClipData.newRawUri(null, uri));
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        Activity activity = Permissions.front();
        Context starter;
        if (activity != null && !activity.isFinishing() && !activity.isDestroyed()) {
            starter = activity;
        } else {
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            starter = context;
        }
        try {
            starter.startActivity(intent);
            nativeInstallResult(key, "launched", null);
        } catch (ActivityNotFoundException e) {
            nativeInstallResult(key, "failed", "no Android package installer activity found");
        } catch (RuntimeException e) {
            String detail = e.getMessage();
            nativeInstallResult(key, "failed",
                    detail != null && !detail.isEmpty() ? detail : e.getClass().getSimpleName());
        }
    }

    /** Answers Rust's install request {@code key}: status ({@code launched}, {@code permission-required}, {@code failed}). */
    private static native void nativeInstallResult(long key, String status, String message);
}
