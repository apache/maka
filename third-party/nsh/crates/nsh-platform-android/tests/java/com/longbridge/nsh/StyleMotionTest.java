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

import java.nio.ByteBuffer;

public final class StyleMotionTest {
    private static Effects.Track track(int group, float duration, float delay) {
        ByteBuffer b = ByteBuffer.allocate(32);
        b.putInt(group).putFloat(duration).putFloat(delay).putInt(1);
        b.putFloat(100).putFloat(20).putFloat(1).putFloat(0);
        return new Effects.Track(b.flip());
    }

    private static Mounter.Snapshot style(float opacity, float x) {
        Mounter.Dynamic d = new Mounter.Dynamic();
        d.opacity = opacity;
        d.tx = x;
        return new Mounter.Snapshot(null, d);
    }

    private static void expect(float actual, float expected) {
        if (Math.abs(actual - expected) > 0.0001f || !Float.isFinite(actual))
            throw new AssertionError(actual + " != " + expected);
    }

    public static void main(String[] args) {
        Effects fx = new Effects();
        fx.tracks = new Effects.Track[] {track(2, 100, 0), track(4, 250, 20)};
        Mounter.StyleMotion fade = new Mounter.StyleMotion();
        expect(fade.retarget(style(1, 0), style(0, 0), fx, 0), 100);
        Mounter.StyleMotion motion = new Mounter.StyleMotion();
        Mounter.Dynamic now = new Mounter.Dynamic();
        expect(motion.retarget(style(1, 0), style(1, 100), fx, 0), 270);
        motion.sample(now, 70);
        float mid = now.tx;
        expect(motion.retarget(new Mounter.Snapshot(null, now), style(0, 100), fx, 70), 270);
        motion.sample(now, 70);
        expect(now.tx, mid);
        motion.sample(now, 170);
        expect(now.opacity, 0);
        expect(now.tx, (float) (100 * (1 - 2.5 * Math.exp(-1.5))));
        expect(motion.retarget(new Mounter.Snapshot(null, now), style(1, 100), fx, 170), 270);
        motion.sample(now, 270);
        expect(now.tx, 100);
        expect(now.opacity, 1);
        expect(motion.retarget(new Mounter.Snapshot(null, now), style(1, 100), fx, 270), 0);
    }
}
