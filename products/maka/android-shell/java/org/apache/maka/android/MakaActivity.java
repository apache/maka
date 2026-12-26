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

package org.apache.maka.android;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.res.Configuration;
import android.os.Bundle;
import android.view.MotionEvent;
import com.longbridge.nsh.MakaHostBridge;

/**
 * Main entry point for Maka on Android.
 *
 * Hosts a single {@code NshView} driven by {@code maka-mobile-core} over JNI,
 * preserving the running engine across configuration changes and forwarding
 * system back navigation, deep links, and shared content.
 */
public final class MakaActivity extends Activity {
    private MakaHostBridge host;

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        if (host != null) {
            return host.dispatchTouch(event, super::dispatchTouchEvent);
        }
        return super.dispatchTouchEvent(event);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Intent intent = getIntent();
        MakaHostBridge.edgeToEdge(this);

        Object retained = getLastNonConfigurationInstance();
        if (retained instanceof MakaHostBridge) {
            host = (MakaHostBridge) retained;
            host.enterActivity(this);
            return;
        }

        String pairUri = null;
        boolean debuggable = (getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        if (debuggable && intent != null) {
            pairUri = intent.getStringExtra("MAKA_PAIR_URI");
        }

        host = MakaHostBridge.create(this, pairUri);
        setContentView(host.view());
        host.handleIntent(this, intent, savedInstanceState == null);
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (host != null) {
            host.applySystemBars(this);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (host != null) {
            host.handleIntent(this, intent, true);
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (host == null || !host.handleBack()) {
            super.onBackPressed();
        }
    }

    @Override
    public Object onRetainNonConfigurationInstance() {
        return (host != null && host.canMove()) ? host : null;
    }

    @Override
    protected void onDestroy() {
        if (host != null) {
            if (isChangingConfigurations() && host.canMove()) {
                host.leaveActivity();
            } else {
                host.destroy();
            }
            host = null;
        }
        super.onDestroy();
    }
}
