/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

package com.longbridge.nsh;

import android.app.Activity;
import android.content.Intent;
import android.content.MutableContextWrapper;
import android.net.Uri;
import android.os.Build;
import android.view.MotionEvent;
import android.view.RoundedCorner;
import android.view.WindowInsets;

/**
 * Package-private bridge inside {@code com.longbridge.nsh} that lets
 * {@code org.apache.maka.android.MakaActivity} reuse NSH's edge-to-edge,
 * system bar, share receiver, stylus, and activity-move helpers cleanly.
 */
public final class MakaHostBridge {
    static {
        System.loadLibrary("nsh");
    }

    private final long handle;
    private final NshView view;
    private final ShareReceiver shares;
    private final SamsungPen samsungPen = new SamsungPen();

    private MakaHostBridge(long handle, NshView view, ShareReceiver shares) {
        this.handle = handle;
        this.view = view;
        this.shares = shares;
        if (Build.VERSION.SDK_INT >= 31) {
            view.setOnApplyWindowInsetsListener((v, insets) -> {
                updateCornerInsets(insets);
                return v.onApplyWindowInsets(insets);
            });
            view.addOnLayoutChangeListener((v, l, t, r, b, oldL, oldT, oldR, oldB) -> {
                if (r - l != oldR - oldL || b - t != oldB - oldT) {
                    updateCornerInsets(v.getRootWindowInsets());
                }
            });
        }
    }

    private int cornerTop;
    private int cornerBottom;

    @android.annotation.TargetApi(31)
    private void updateCornerInsets(WindowInsets insets) {
        if (insets == null || view.getWidth() == 0 || view.getHeight() == 0) return;
        int[] bars = SafeInsets.from(view, insets);
        int gutter = Math.round(16 * view.getResources().getDisplayMetrics().density);
        int left = Math.max(gutter, bars[3]);
        int right = view.getWidth() - Math.max(gutter, bars[1]);
        int top = Math.max(0, Math.max(
                clearance(insets.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT), left, 0),
                clearance(insets.getRoundedCorner(RoundedCorner.POSITION_TOP_RIGHT), right, 0)) - bars[0]);
        int bottom = Math.max(0, Math.max(
                clearance(insets.getRoundedCorner(RoundedCorner.POSITION_BOTTOM_LEFT), left, view.getHeight()),
                clearance(insets.getRoundedCorner(RoundedCorner.POSITION_BOTTOM_RIGHT), right, view.getHeight())) - bars[2]);
        if (cornerTop != top || cornerBottom != bottom) {
            cornerTop = top;
            cornerBottom = bottom;
            view.setAdditionalSafeAreaInsets(0, top, 0, bottom);
        }
    }

    @android.annotation.TargetApi(31)
    private static int clearance(RoundedCorner corner, int x, int edge) {
        if (corner == null) return 0;
        android.graphics.Point center = corner.getCenter();
        int dx = x - center.x;
        boolean left = corner.getPosition() == RoundedCorner.POSITION_TOP_LEFT ||
                corner.getPosition() == RoundedCorner.POSITION_BOTTOM_LEFT;
        if (left ? dx >= 0 : dx <= 0) return 0;
        double radius = corner.getRadius();
        // At the content gutter the safe edge follows the screen corner arc.
        double dy = Math.sqrt(Math.max(0, radius * radius - (double) dx * dx));
        return Math.max(0, (int) Math.ceil(Math.abs(edge - center.y) - dy));
    }

    public static void edgeToEdge(Activity activity) {
        DevActivity.edgeToEdge(activity);
    }

    public static MakaHostBridge create(Activity activity, String pairUri) {
        MutableContextWrapper wrapped = new MutableContextWrapper(activity);
        String filesDir = activity.getFilesDir().getAbsolutePath();
        String cacheDir = activity.getCacheDir().getAbsolutePath();
        long handle = nativeCreate(wrapped, filesDir, cacheDir, pairUri);
        if (handle == 0) {
            throw new IllegalStateException("Failed to initialize Maka native runtime");
        }
        NshView view = nativeView(handle);
        if (view == null) {
            nativeDestroy(handle);
            throw new IllegalStateException("Failed to retrieve NshView from Maka native runtime");
        }
        view.useStandaloneLimits();
        view.ownSystemBars();
        view.setMediaSessionEnabled(true);
        return new MakaHostBridge(handle, view, new ShareReceiver());
    }

    public NshView view() {
        return view;
    }

    public void enterActivity(Activity activity) {
        view.enterActivity(activity);
    }

    public void leaveActivity() {
        view.leaveActivity();
    }

    public boolean canMove() {
        return view.canMove();
    }

    public void applySystemBars(Activity activity) {
        DevActivity.systemBars(activity);
        view.mounter().applySystemBars();
    }

    public boolean handleBack() {
        return view.handleBack();
    }

    public boolean dispatchTouch(MotionEvent event, java.util.function.Predicate<MotionEvent> superDispatch) {
        return samsungPen.dispatch(event, superDispatch);
    }

    public void handleIntent(Activity activity, Intent intent, boolean firstDelivery) {
        if (intent == null) return;
        if (ShareReceiver.isShare(intent) || ShareReceiver.opensFile(activity, intent)) {
            if (firstDelivery) shares.handle(activity, intent, view::openUrl, view::openText);
            return;
        }
        if (!firstDelivery) return;
        view.handleNotificationIntent(intent);
        Uri data = intent.getData();
        if (data == null || !"file".equalsIgnoreCase(data.getScheme())) {
            view.handleUrlSchemeIntent(intent);
        }
    }

    static String queryDisplayName(android.content.ContentResolver resolver, Uri uri) {
        if (resolver == null || uri == null) return null;
        try (android.database.Cursor cursor = resolver.query(
                uri,
                new String[] { android.provider.OpenableColumns.DISPLAY_NAME },
                null,
                null,
                null)) {
            if (cursor != null && cursor.moveToFirst()) {
                String name = cursor.getString(0);
                if (name != null && !name.isEmpty()) return name;
            }
        } catch (RuntimeException ignored) {
            return null;
        }
        return null;
    }

    public void destroy() {
        shares.destroy();
        nativeDestroy(handle);
    }

    private static native long nativeCreate(
            android.content.Context context, String filesDir, String cacheDir, String pairUri);

    private static native NshView nativeView(long handle);

    private static native void nativeDestroy(long handle);
}
