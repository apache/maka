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

import android.annotation.SuppressLint;
import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import java.util.Objects;

/** Native host for one isolated {@code <PluginSurface>} sub-surface on Android. */
@SuppressLint("ViewConstructor")
final class PluginSurfaceBox extends Box {
    private NshView child;
    private String source;
    private String contentHash;
    private int heapMb = -1;
    private int stackKb = -1;
    private int cpuBudgetMs = -1;
    private boolean running;
    private boolean propsDirty;
    private boolean destroyed;
    private float widthDp;
    private float heightDp;

    PluginSurfaceBox(Context context, Mounter mounter, int id) {
        super(context, mounter, id);
        setClipChildren(true);
        setClipToPadding(true);
    }

    private NshView createChild() {
        NshView next = new NshView(getContext());
        next.setClipChildren(true);
        addView(next, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT));
        int w = getWidth();
        int h = getHeight();
        if (w > 0 && h > 0) {
            next.measure(
                    MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY));
            next.layout(0, 0, w, h);
        } else {
            requestLayout();
        }
        return next;
    }

    private void teardownChild() {
        NshView old = child;
        child = null;
        if (old != null) {
            if (old.handle != 0) {
                Native.pluginStop(mounter.handle(), id, old.handle);
            }
            removeView(old);
            old.destroy();
        }
    }

    void setProps(String source, String contentHash, int heapMb, int stackKb, int cpuBudgetMs) {
        if (!Objects.equals(this.source, source)
                || !Objects.equals(this.contentHash, contentHash)
                || this.heapMb != heapMb
                || this.stackKb != stackKb
                || this.cpuBudgetMs != cpuBudgetMs) {
            this.source = source;
            this.contentHash = contentHash;
            this.heapMb = heapMb;
            this.stackKb = stackKb;
            this.cpuBudgetMs = cpuBudgetMs;
            this.propsDirty = true;
        }
    }

    void detach() {
        running = false;
        teardownChild();
    }

    void reconcile(boolean attached, float wDp, float hDp) {
        if (destroyed) {
            return;
        }
        if (!attached) {
            if (running || child != null) detach();
            return;
        }
        boolean validSize = wDp > 0f && hDp > 0f;
        boolean sizeChanged = validSize && (wDp != widthDp || hDp != heightDp);
        if (validSize) {
            widthDp = wDp;
            heightDp = hDp;
        }
        if (source == null) {
            if (running || child != null) detach();
            propsDirty = false;
            return;
        }
        if (!running || propsDirty || child == null || child.handle == 0) {
            propsDirty = false;
            teardownChild();
            child = createChild();
            if (child.handle == 0) {
                running = false;
                teardownChild();
                return;
            }
            running = true;
            Native.pluginStart(
                    mounter.handle(),
                    id,
                    child.handle,
                    source,
                    contentHash,
                    heapMb,
                    stackKb,
                    cpuBudgetMs,
                    widthDp,
                    heightDp);
            return;
        }
        if (sizeChanged) {
            Native.pluginResize(mounter.handle(), child.handle, widthDp, heightDp);
        }
    }

    void resized(float wDp, float hDp) {
        if (wDp <= 0f || hDp <= 0f) return;
        widthDp = wDp;
        heightDp = hDp;
        if (running && child != null && child.handle != 0) {
            Native.pluginResize(mounter.handle(), child.handle, wDp, hDp);
        }
    }

    void sendMessage(String json) {
        if (destroyed || child == null || child.handle == 0 || json == null) return;
        Native.pluginSendMessage(child.handle, json);
    }

    void sendBinary(byte[] data) {
        if (destroyed || child == null || child.handle == 0 || data == null) return;
        Native.pluginSendBinary(child.handle, data);
    }

    void destroy() {
        if (destroyed) return;
        destroyed = true;
        running = false;
        teardownChild();
    }

    @Override
    protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
        int w = MeasureSpec.getSize(widthMeasureSpec);
        int h = MeasureSpec.getSize(heightMeasureSpec);
        setMeasuredDimension(w, h);
        if (child != null) {
            child.measure(
                    MeasureSpec.makeMeasureSpec(Math.max(0, w), MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(Math.max(0, h), MeasureSpec.EXACTLY));
        }
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        if (child != null) {
            int w = Math.max(0, r - l);
            int h = Math.max(0, b - t);
            child.measure(
                    MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY));
            child.layout(0, 0, w, h);
        }
    }
}
