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
import android.view.MotionEvent;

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
