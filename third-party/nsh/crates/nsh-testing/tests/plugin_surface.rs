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

//! End-to-end headless tests for first-class `<PluginSurface>` sandboxing,
//! native rendering + `<Canvas>`, bidirectional JSON/binary `SpaceBridge`,
//! security isolation, CPU/memory interruption, and local compile caching.

#![cfg(feature = "bundle")]

use std::sync::Mutex;

use nsh_core::{
    Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_engine::{Bundle, EngineConfig, plugin_surface};
use nsh_testing::Headless;

static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

fn start_parent(source: &str) -> Headless {
    let mut config = EngineConfig::new(Bundle::source(source.to_owned()));
    config.viewport = Size::new(px(800.0), px(600.0));
    config.environment = Environment {
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        ..Environment::default()
    };
    let mut app = Headless::start(config).expect("start headless parent");
    app.first_render().expect("initial parent render");
    app
}

#[test]
fn plugin_surface_renders_native_tree_and_canvas() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_source = r#"
        import { Canvas, Text, View, mount } from 'nsh';

        mount(() =>
            View({
                testID: 'guest-root',
                style: { flex: 1, padding: 12, gap: 8 },
                children: [
                    Text({ testID: 'guest-title', children: 'Poker Table Ready' }),
                    Canvas({
                        testID: 'guest-canvas',
                        style: { width: 240, height: 120 },
                        draw(cx, size) {
                            cx.fillStyle = '#0f5132';
                            cx.fillRect(0, 0, size.width, size.height);
                            cx.fillStyle = '#ffffff';
                            cx.fillRect(10, 10, 40, 60);
                            SpaceBridge.postMessage({
                                kind: 'canvas-drawn',
                                width: Math.round(size.width),
                                height: Math.round(size.height),
                            });
                        },
                    }),
                ],
            })
        );
    "#;
    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin_json};

        mount(() => {{
            const ready = signal(false);
            const drawn = signal('pending');
            return View({{
                style: {{ flex: 1, width: 800, height: 600 }},
                children: [
                    Text({{ children: () => ready() ? 'parent:ready' : 'parent:loading' }}),
                    Text({{ children: () => 'canvas:' + drawn() }}),
                    PluginSurface({{
                        testID: 'space-surface',
                        source: PLUGIN,
                        style: {{ width: 400, height: 300 }},
                        onReady: () => ready.set(true),
                        onMessage: (msg) => {{
                            if (msg && msg.kind === 'canvas-drawn') {{
                                drawn.set(msg.width + 'x' + msg.height);
                            }}
                        }},
                    }}),
                ],
            }});
        }});
        "#,
        plugin_json = serde_json::to_string(plugin_source).unwrap()
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:parent:ready").unwrap();
    app.wait_for("text:canvas:240x120").unwrap();

    let surface_id = app.screen().id("id:space-surface").unwrap();
    let child_screen = app
        .plugin_surface_screen(surface_id)
        .expect("mounted child plugin surface screen");
    assert!(
        child_screen.id("text:Poker Table Ready").is_ok(),
        "child native Text node must render inside PluginSurface"
    );
    let canvas_layout = child_screen
        .layout("id:guest-canvas")
        .unwrap()
        .expect("child Canvas node must be laid out");
    assert!((canvas_layout.bounds.size.width.0 - 240.0).abs() < 1.0);
    assert!((canvas_layout.bounds.size.height.0 - 120.0).abs() < 1.0);
}

#[test]
fn plugin_surface_bidirectional_json_and_binary_fidelity() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_source = r#"
        import { Text, View, mount, signal } from 'nsh';

        const last = signal('waiting');
        SpaceBridge.onMessage((msg) => {
            if (msg && msg.type === 'ping') {
                last.set('msg:' + msg.seq);
                SpaceBridge.postMessage({
                    type: 'pong',
                    seq: msg.seq,
                    sum: msg.nums.reduce((a, b) => a + b, 0),
                    nestedOk: msg.nested.flag === true,
                });
            }
        });
        SpaceBridge.onBinary((bytes) => {
            if (!(bytes instanceof Uint8Array)) {
                SpaceBridge.postMessage({ type: 'bad-binary', kind: typeof bytes });
                return;
            }
            const out = new Uint8Array(bytes.length);
            for (let i = 0; i < bytes.length; i++) {
                out[i] = bytes[i] ^ 0x5a;
            }
            SpaceBridge.postBinary(out);
        });

        mount(() => View({ children: [Text({ children: () => last() })] }));
    "#;
    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin_json};

        mount(() => {{
            let ref = null;
            const jsonResult = signal('pending');
            const binaryResult = signal('pending');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'json:' + jsonResult() }}),
                    Text({{ children: () => 'bin:' + binaryResult() }}),
                    PluginSurface({{
                        testID: 'bridge-surface',
                        source: PLUGIN,
                        ref: (node) => {{ ref = node; }},
                        style: {{ width: 320, height: 200 }},
                        onReady: () => {{
                            ref.postMessage({{ type: 'ping', seq: 7, nums: [10, 20, 12], nested: {{ flag: true }} }});
                            const backing = new Uint8Array([99, 0, 1, 2, 127, 128, 254, 255, 88]);
                            // Send a sliced Uint8Array with non-zero byteOffset to prove offset/length fidelity.
                            ref.postBinary(backing.subarray(1, 8));
                        }},
                        onMessage: (msg) => {{
                            if (msg && msg.type === 'pong') {{
                                jsonResult.set(msg.seq + ':' + msg.sum + ':' + msg.nestedOk);
                            }}
                        }},
                        onBinary: (bytes) => {{
                            const expected = [0, 1, 2, 127, 128, 254, 255].map((b) => b ^ 0x5a);
                            const ok =
                                bytes instanceof Uint8Array &&
                                bytes.length === expected.length &&
                                expected.every((v, i) => bytes[i] === v);
                            binaryResult.set(ok ? 'exact-' + bytes.length : 'mismatch-' + bytes.length);
                        }},
                    }}),
                ],
            }});
        }});
        "#,
        plugin_json = serde_json::to_string(plugin_source).unwrap()
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:json:7:42:true").unwrap();
    app.wait_for("text:bin:exact-7").unwrap();
}

#[test]
fn plugin_surface_blocks_host_escape_hatches_and_recovers_from_cpu_and_oom_bombs() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let audit_plugin = r#"
        import { Text, View, mount } from 'nsh';

        let fnBlocked = false;
        try {
            new Function('return 1')();
        } catch {
            fnBlocked = true;
        }
        const report = {
            noEval: typeof eval === 'undefined',
            noProcess: typeof process === 'undefined',
            noFetch: typeof fetch === 'undefined',
            noWebSocket: typeof WebSocket === 'undefined',
            fnBlocked,
            bridgeFrozen: Object.isFrozen(SpaceBridge),
            protoFrozen: Object.isFrozen(Object.prototype),
        };
        SpaceBridge.postMessage({ type: 'audit', report });
        mount(() => View({ children: [Text({ children: 'audit-ok' })] }));
    "#;
    let blocked_host_import = r#"
        import { host } from 'maka/host';
        SpaceBridge.postMessage({ leaked: Boolean(host) });
    "#;
    let blocked_nsh_host = r#"
        import { Host } from 'nsh';
        SpaceBridge.postMessage({ leaked: Boolean(Host) });
    "#;
    let blocked_fs = r#"
        import * as fs from 'fs/promises';
        SpaceBridge.postMessage({ leaked: Boolean(fs) });
    "#;
    let infinite_loop = r#"
        while (true) {}
    "#;
    let oom_bomb = r#"
        const chunks = [];
        while (true) {
            chunks.push(new Uint8Array(2 * 1024 * 1024));
        }
    "#;
    let healthy_recovery = r#"
        import { Text, View, mount } from 'nsh';
        SpaceBridge.postMessage({ type: 'recovered', ok: true });
        mount(() => View({ children: [Text({ children: 'recovered-ui' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGINS = {{
            audit: {audit},
            makaHost: {maka_host},
            nshHost: {nsh_host},
            fs: {fs},
            loop: {inf_loop},
            oom: {oom},
            healthy: {healthy},
        }};

        mount(() => {{
            const mode = signal('audit');
            const mounted = signal(true);
            const status = signal('init');
            const lastErr = signal('');

            const select = (next) => () => {{
                lastErr.set('');
                status.set('loading:' + next);
                mode.set(next);
                mounted.set(true);
            }};

            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'status:' + status() }}),
                    Text({{ children: () => 'err:' + (lastErr() ? 'yes:' + lastErr() : 'none') }}),
                    View({{ onPress: select('makaHost'), children: [Text({{ children: 'run:makaHost' }})] }}),
                    View({{ onPress: select('nshHost'), children: [Text({{ children: 'run:nshHost' }})] }}),
                    View({{ onPress: select('fs'), children: [Text({{ children: 'run:fs' }})] }}),
                    View({{ onPress: select('loop'), children: [Text({{ children: 'run:loop' }})] }}),
                    View({{ onPress: select('oom'), children: [Text({{ children: 'run:oom' }})] }}),
                    View({{ onPress: () => mounted.set(false), children: [Text({{ children: 'unmount' }})] }}),
                    View({{ onPress: select('healthy'), children: [Text({{ children: 'run:healthy' }})] }}),
                    () => mounted() ? PluginSurface({{
                        testID: 'sandbox-surface',
                        source: PLUGINS[mode()],
                        limits: {{ heapMb: 8, stackKb: 256, cpuBudgetMs: 40 }},
                        style: {{ width: 320, height: 200 }},
                        onMessage: (msg) => {{
                            if (msg && msg.type === 'audit') {{
                                const r = msg.report;
                                const allSafe =
                                    r.noEval &&
                                    r.noProcess &&
                                    r.noFetch &&
                                    r.noWebSocket &&
                                    r.fnBlocked &&
                                    r.bridgeFrozen &&
                                    r.protoFrozen;
                                status.set(allSafe ? 'audit:safe' : 'audit:leaked:' + JSON.stringify(r));
                            }} else if (msg && msg.type === 'recovered') {{
                                status.set('recovered:ok');
                            }}
                        }},
                        onError: (e) => {{
                            lastErr.set(e.message);
                            status.set('fault:' + mode());
                        }},
                    }}) : null,
                ],
            }});
        }});
        "#,
        audit = serde_json::to_string(audit_plugin).unwrap(),
        maka_host = serde_json::to_string(blocked_host_import).unwrap(),
        nsh_host = serde_json::to_string(blocked_nsh_host).unwrap(),
        fs = serde_json::to_string(blocked_fs).unwrap(),
        inf_loop = serde_json::to_string(infinite_loop).unwrap(),
        oom = serde_json::to_string(oom_bomb).unwrap(),
        healthy = serde_json::to_string(healthy_recovery).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:status:audit:safe").unwrap();

    // 1. Forbidden host / system imports all fail cleanly with onError.
    for (btn, fault) in [
        ("text:run:makaHost", "text:status:fault:makaHost"),
        ("text:run:nshHost", "text:status:fault:nshHost"),
        ("text:run:fs", "text:status:fault:fs"),
    ] {
        app.press(btn).unwrap();
        app.wait_for(fault).unwrap();
    }

    // 2. Infinite loop is cut off by sandbox CPU interrupt handler without hanging parent.
    app.press("text:run:loop").unwrap();
    app.wait_for("text:status:fault:loop").unwrap();
    let loop_err = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("err:"))
        .unwrap_or_default();
    assert!(
        loop_err.to_ascii_lowercase().contains("budget")
            || loop_err.to_ascii_lowercase().contains("interrupted"),
        "CPU loop error should cite the sandbox CPU budget/interrupt, got: {loop_err}"
    );

    // 3. OOM bomb is cut off by HeapAllocator without crashing parent.
    app.press("text:run:oom").unwrap();
    app.wait_for("text:status:fault:oom").unwrap();
    let oom_err = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("err:"))
        .unwrap_or_default();
    let oom_lower = oom_err.to_ascii_lowercase();
    assert!(
        oom_lower.contains("memory") || oom_lower.contains("allocation"),
        "OOM bomb error should cite memory/allocation exhaustion (not CPU timeout), got: {oom_err}"
    );
    assert!(
        !oom_lower.contains("budget"),
        "OOM bomb must trip HeapAllocator rather than CPU budget, got: {oom_err}"
    );

    // 4. Clean unmount destroys child VM, and remounting a healthy plugin works seamlessly.
    app.press("text:unmount").unwrap();
    app.settle();
    assert!(
        app.plugin_surface_ids().is_empty(),
        "unmounting PluginSurface must release its child engine"
    );

    app.press("text:run:healthy").unwrap();
    app.wait_for("text:status:recovered:ok").unwrap();
}

#[test]
fn plugin_surface_hits_local_compile_cache_and_rejects_mismatched_content_hash() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    plugin_surface::clear_compile_cache();

    let plugin_source = r#"
        import { Text, View, mount } from 'nsh';
        SpaceBridge.postMessage({ cachedMount: true });
        mount(() => View({ children: [Text({ children: 'cache-test-ok' })] }));
    "#;
    let valid_hash = plugin_surface::sha256_hex(plugin_source.as_bytes());
    let wrong_hash = "0".repeat(64);

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin_json};
        const VALID_HASH = {valid_hash_json};
        const WRONG_HASH = {wrong_hash_json};

        mount(() => {{
            const mounted = signal(true);
            const hash = signal(VALID_HASH);
            const readyCount = signal(0);
            const errMsg = signal('');

            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'ready:' + readyCount() }}),
                    Text({{ children: () => 'err:' + errMsg() }}),
                    View({{ onPress: () => mounted.set(false), children: [Text({{ children: 'unmount' }})] }}),
                    View({{
                        onPress: () => {{
                            hash.set(VALID_HASH);
                            mounted.set(true);
                        }},
                        children: [Text({{ children: 'remount-valid' }})],
                    }}),
                    View({{
                        onPress: () => {{
                            hash.set(WRONG_HASH);
                            mounted.set(true);
                        }},
                        children: [Text({{ children: 'remount-bad-hash' }})],
                    }}),
                    View({{
                        onPress: () => {{
                            errMsg.set('');
                            hash.set('not-a-valid-sha256');
                            mounted.set(true);
                        }},
                        children: [Text({{ children: 'remount-malformed-hash' }})],
                    }}),
                    () => mounted() ? PluginSurface({{
                        source: PLUGIN,
                        contentHash: hash(),
                        style: {{ width: 240, height: 120 }},
                        onReady: () => readyCount.update((n) => n + 1),
                        onError: (e) => errMsg.set(e.message),
                    }}) : null,
                ],
            }});
        }});
        "#,
        plugin_json = serde_json::to_string(plugin_source).unwrap(),
        valid_hash_json = serde_json::to_string(&valid_hash).unwrap(),
        wrong_hash_json = serde_json::to_string(&wrong_hash).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:ready:1").unwrap();
    let after_first = plugin_surface::compile_cache_stats();
    assert_eq!(after_first.misses, 1, "first mount should compile once");
    assert_eq!(after_first.hits, 0, "first mount should not hit cache");

    // Unmount and remount with the exact same contentHash -> must hit local compile cache!
    app.press("text:unmount").unwrap();
    app.settle();
    app.press("text:remount-valid").unwrap();
    app.wait_for("text:ready:2").unwrap();
    let after_second = plugin_surface::compile_cache_stats();
    assert_eq!(
        after_second.misses, 1,
        "second mount with identical contentHash must not recompile"
    );
    assert_eq!(
        after_second.hits, 1,
        "second mount with identical contentHash must hit local compile cache"
    );

    // Remount with a mismatched SHA-256 contentHash -> integrity verification rejects before execution!
    app.press("text:unmount").unwrap();
    app.settle();
    app.press("text:remount-bad-hash").unwrap();
    app.wait_until(
        "contentHash mismatch error",
        std::time::Duration::from_secs(2),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|t| t.contains("contentHash mismatch"))
        },
    )
    .unwrap();

    // Remount with a malformed non-SHA-256 contentHash -> must also be rejected explicitly!
    app.press("text:unmount").unwrap();
    app.settle();
    app.press("text:remount-malformed-hash").unwrap();
    app.wait_until(
        "invalid contentHash error",
        std::time::Duration::from_secs(2),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|t| t.contains("invalid plugin surface contentHash"))
        },
    )
    .unwrap();
}

#[test]
fn plugin_surface_sibling_stays_healthy_when_peer_hits_cpu_or_oom_fault() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let healthy_peer = r#"
        import { Text, View, mount, signal } from 'nsh';
        const pings = signal(0);
        SpaceBridge.onMessage((msg) => {
            if (msg && msg.ping) {
                pings.update((n) => n + 1);
                SpaceBridge.postMessage({ pong: msg.ping, count: pings() });
            }
        });
        SpaceBridge.onBinary((bytes) => {
            SpaceBridge.postBinary(new Uint8Array([bytes[0] ^ 0x55, bytes.length]));
        });
        mount(() => View({ children: [Text({ children: () => 'peer-pings:' + pings() })] }));
    "#;
    let bad_loop = r#"while (true) {}"#;
    let bad_oom = r#"const a = []; while (true) { a.push(new Uint8Array(2 * 1024 * 1024)); }"#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PEER = {peer};
        const LOOP = {bad_loop};
        const OOM = {bad_oom};

        mount(() => {{
            let peerRef = null;
            const badSrc = signal(LOOP);
            const sawLoop = signal(false);
            const sawOom = signal(false);
            const peerPong = signal('none');
            const peerBin = signal('none');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'sawLoop:' + sawLoop() }}),
                    Text({{ children: () => 'sawOom:' + sawOom() }}),
                    Text({{ children: () => 'peerPong:' + peerPong() }}),
                    Text({{ children: () => 'peerBin:' + peerBin() }}),
                    View({{ onPress: () => badSrc.set(OOM), children: [Text({{ children: 'switch-oom' }})] }}),
                    View({{
                        onPress: () => {{
                            peerRef.postMessage({{ ping: 'alive' }});
                            peerRef.postBinary(new Uint8Array([0x0f, 0xaa, 0xbb]));
                        }},
                        children: [Text({{ children: 'ping-peer' }})],
                    }}),
                    PluginSurface({{
                        testID: 'faulty-surface',
                        get source() {{ return badSrc(); }},
                        limits: {{ heapMb: 8, stackKb: 256, cpuBudgetMs: 40 }},
                        style: {{ width: 200, height: 100 }},
                        onError: (e) => {{
                            const msg = String(e && e.message || '').toLowerCase();
                            if (msg.includes('budget') || msg.includes('interrupted')) sawLoop.set(true);
                            if (msg.includes('memory') || msg.includes('allocation')) sawOom.set(true);
                        }},
                    }}),
                    PluginSurface({{
                        testID: 'healthy-peer',
                        ref: (el) => {{ peerRef = el; }},
                        source: PEER,
                        style: {{ width: 200, height: 100 }},
                        onMessage: (msg) => peerPong.set(msg.pong + ':' + msg.count),
                        onBinary: (b) => peerBin.set(b[0] + ',' + b[1]),
                    }}),
                ],
            }});
        }});
        "#,
        peer = serde_json::to_string(healthy_peer).unwrap(),
        bad_loop = serde_json::to_string(bad_loop).unwrap(),
        bad_oom = serde_json::to_string(bad_oom).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:sawLoop:true").unwrap();
    app.press("text:switch-oom").unwrap();
    app.wait_for("text:sawOom:true").unwrap();
    app.press("text:ping-peer").unwrap();
    app.wait_for("text:peerPong:alive:1").unwrap();
    app.wait_for("text:peerBin:90,3").unwrap();
    let peer_id = app.screen().id("id:healthy-peer").unwrap();
    let peer_screen = app
        .plugin_surface_screen(peer_id)
        .expect("healthy peer screen");
    assert!(peer_screen.id("text:peer-pings:1").is_ok());
}

#[test]
fn plugin_surface_stops_immediately_on_remove_with_held_ref_and_restarts_on_reinsert() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let noisy_plugin = r#"
        import { Text, View, mount } from 'nsh';
        let tick = 0;
        setInterval(() => {
            tick += 1;
            SpaceBridge.postMessage({ kind: 'tick', tick });
            SpaceBridge.postBinary(new Uint8Array([tick & 0xff]));
        }, 5);
        mount(() => View({ children: [Text({ children: 'noisy-live' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const NOISY = {noisy};

        mount(() => {{
            const attached = signal(true);
            const unmountOn = signal('message');
            const readyCount = signal(0);
            const msgAfterRemove = signal(0);
            const binAfterRemove = signal(0);
            // Strongly retain both the ref and the host node across Remove -> Insert!
            let heldRef = null;
            const keptNode = PluginSurface({{
                testID: 'reusable-surface',
                ref: (el) => {{ heldRef = el; }},
                source: NOISY,
                style: {{ width: 240, height: 120 }},
                onReady: () => readyCount.update((n) => n + 1),
                onMessage: () => {{
                    if (!attached()) {{
                        msgAfterRemove.update((n) => n + 1);
                        return;
                    }}
                    if (unmountOn() === 'message') {{
                        attached.set(false);
                    }}
                }},
                onBinary: () => {{
                    if (!attached()) {{
                        binAfterRemove.update((n) => n + 1);
                        return;
                    }}
                    if (unmountOn() === 'binary') {{
                        attached.set(false);
                    }}
                }},
            }});

            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'attached:' + attached() }}),
                    Text({{ children: () => 'ready:' + readyCount() }}),
                    Text({{ children: () => 'hasRef:' + Boolean(heldRef) }}),
                    Text({{ children: () => 'leaked:' + msgAfterRemove() + ':' + binAfterRemove() }}),
                    View({{
                        onPress: () => {{
                            unmountOn.set('binary');
                            attached.set(true);
                        }},
                        children: [Text({{ children: 'reinsert-for-binary' }})],
                    }}),
                    () => attached() ? keptNode : null,
                ],
            }});
        }});
        "#,
        noisy = serde_json::to_string(noisy_plugin).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    // 1. Plugin ticks via onMessage -> parent unmounts inside onMessage while STILL holding ref & node.
    app.wait_for("text:attached:false").unwrap();
    app.wait_for("text:hasRef:true").unwrap();
    assert!(
        app.plugin_surface_ids().is_empty(),
        "child VM must stop immediately on Remove even while JS still holds a strong ref"
    );

    // 2. Re-inserting the exact same kept node restarts the child VM from retained props.
    app.press("text:reinsert-for-binary").unwrap();
    app.wait_for("text:ready:2").unwrap();
    // Child ticks via onBinary -> parent unmounts inside onBinary while holding ref.
    app.wait_for("text:attached:false").unwrap();
    assert!(
        app.plugin_surface_ids().is_empty(),
        "child VM must stop immediately when unmounted inside onBinary"
    );
    // Give any leaked timer a chance to fire if VM were still alive.
    std::thread::sleep(std::time::Duration::from_millis(40));
    app.settle();
    assert!(
        app.plugin_surface_ids().is_empty(),
        "no child VM may remain running after detach"
    );
    assert!(
        app.screen().id("text:leaked:0:0").is_ok(),
        "no message or binary frame may leak into callbacks after Remove; texts: {:?}",
        app.screen().texts()
    );
}

#[test]
fn plugin_surface_restarts_fresh_vm_on_same_batch_remove_and_reinsert() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let stateful_plugin = r#"
        import { Text, View, mount } from 'nsh';
        let instanceCounter = 0;
        SpaceBridge.onMessage((msg) => {
            if (msg && msg.bump) {
                instanceCounter += 1;
                SpaceBridge.postMessage({ bumpId: msg.bump, count: instanceCounter });
            }
        });
        mount(() => View({ children: [Text({ children: 'stateful-ok' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const STATEFUL = {stateful};

        mount(() => {{
            const directSlot = signal('a');
            const wrapperSlot = signal('a');
            const readyCount = signal(0);
            const lastReply = signal('none');
            let surfaceRef = null;
            const keptSurface = PluginSurface({{
                testID: 'moved-surface',
                ref: (el) => {{ surfaceRef = el; }},
                source: STATEFUL,
                style: {{ width: 220, height: 100 }},
                onReady: () => readyCount.update((n) => n + 1),
                onMessage: (msg) => lastReply.set(msg.bumpId + ':' + msg.count),
            }});
            const keptWrapper = View({{
                testID: 'moved-wrapper',
                children: [
                    View({{ children: [() => directSlot() === 'a' ? keptSurface : null] }}),
                    View({{ children: [() => directSlot() === 'b' ? keptSurface : null] }}),
                ],
            }});

            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'ready:' + readyCount() }}),
                    Text({{ children: () => 'reply:' + lastReply() }}),
                    View({{
                        onPress: () => surfaceRef.postMessage({{ bump: 'b1' }}),
                        children: [Text({{ children: 'bump-1' }})],
                    }}),
                    View({{
                        onPress: () => surfaceRef.postMessage({{ bump: 'b2' }}),
                        children: [Text({{ children: 'bump-2' }})],
                    }}),
                    View({{
                        onPress: () => surfaceRef.postMessage({{ bump: 'b3' }}),
                        children: [Text({{ children: 'bump-3' }})],
                    }}),
                    View({{
                        onPress: () => directSlot.set('b'),
                        children: [Text({{ children: 'move-direct-same-batch' }})],
                    }}),
                    View({{
                        onPress: () => wrapperSlot.set('b'),
                        children: [Text({{ children: 'move-wrapper-same-batch' }})],
                    }}),
                    View({{ children: [() => wrapperSlot() === 'a' ? keptWrapper : null] }}),
                    View({{ children: [() => wrapperSlot() === 'b' ? keptWrapper : null] }}),
                ],
            }});
        }});
        "#,
        stateful = serde_json::to_string(stateful_plugin).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:ready:1").unwrap();
    app.press("text:bump-1").unwrap();
    app.wait_for("text:reply:b1:1").unwrap();

    // 1. Direct same-batch Remove -> Insert on the PluginSurface node must start a fresh VM.
    app.press("text:move-direct-same-batch").unwrap();
    app.wait_for("text:ready:2").unwrap();
    app.press("text:bump-2").unwrap();
    app.wait_for("text:reply:b2:1").unwrap();

    // 2. Ancestor wrapper same-batch Remove -> Insert must also stop the old VM and start fresh.
    app.press("text:move-wrapper-same-batch").unwrap();
    app.wait_for("text:ready:3").unwrap();
    app.press("text:bump-3").unwrap();
    app.wait_for("text:reply:b3:1").unwrap();
}

#[test]
fn plugin_surface_window_size_matches_child_bounds_across_resize_and_same_size_reload() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_v1 = r#"
        import { Text, View, mount, effect, windowSize } from 'nsh';
        effect(() => {
            const s = windowSize();
            SpaceBridge.postMessage({
                ver: 'v1',
                w: Math.round(s.width),
                h: Math.round(s.height),
            });
        });
        mount(() => View({ children: [Text({ children: () => 'v1:' + Math.round(windowSize().width) + 'x' + Math.round(windowSize().height) })] }));
    "#;
    let plugin_v2 = r#"
        import { Text, View, mount, windowSize } from 'nsh';
        const s = windowSize();
        SpaceBridge.postMessage({
            ver: 'v2',
            w: Math.round(s.width),
            h: Math.round(s.height),
        });
        mount(() => View({ children: [Text({ children: 'v2:' + Math.round(s.width) + 'x' + Math.round(s.height) })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const V1 = {v1};
        const V2 = {v2};

        mount(() => {{
            const w = signal(320);
            const h = signal(180);
            const src = signal(V1);
            const reported = signal('pending');
            return View({{
                style: {{ flex: 1, width: 800, height: 600 }},
                children: [
                    Text({{ children: () => 'reported:' + reported() }}),
                    View({{
                        onPress: () => {{ w.set(440); h.set(220); }},
                        children: [Text({{ children: 'resize-child' }})],
                    }}),
                    View({{
                        onPress: () => src.set(V2),
                        children: [Text({{ children: 'reload-same-size' }})],
                    }}),
                    PluginSurface({{
                        testID: 'sized-surface',
                        get source() {{ return src(); }},
                        get style() {{ return {{ width: w(), height: h() }}; }},
                        onMessage: (msg) => reported.set(msg.ver + ':' + msg.w + 'x' + msg.h),
                    }}),
                ],
            }});
        }});
        "#,
        v1 = serde_json::to_string(plugin_v1).unwrap(),
        v2 = serde_json::to_string(plugin_v2).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    // Parent window is 800x600; child windowSize() must report its own 320x180 bounds.
    app.wait_for("text:reported:v1:320x180").unwrap();

    // Resize child surface -> child JS windowSize() must reactively update to 440x220.
    app.press("text:resize-child").unwrap();
    app.wait_for("text:reported:v1:440x220").unwrap();

    // Reload a different source at the exact same 440x220 bounds -> must start with 440x220, NOT 800x600!
    app.press("text:reload-same-size").unwrap();
    app.wait_for("text:reported:v2:440x220").unwrap();
}

#[test]
fn space_bridge_drains_microtasks_between_consecutive_messages_and_binary_frames() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_source = r#"
        import { Text, View, mount } from 'nsh';
        const msgLog = [];
        SpaceBridge.onMessage((msg) => {
            msgLog.push('sync:' + msg.id);
            Promise.resolve().then(() => {
                msgLog.push('micro:' + msg.id);
                if (msg.id === 'm2') {
                    SpaceBridge.postMessage({ kind: 'msg-order', log: msgLog.join(',') });
                }
            });
        });
        const binLog = [];
        SpaceBridge.onBinary((bytes) => {
            const id = 'b' + bytes[0];
            binLog.push('sync:' + id);
            Promise.resolve().then(() => {
                binLog.push('micro:' + id);
                if (bytes[0] === 2) {
                    SpaceBridge.postMessage({ kind: 'bin-order', log: binLog.join(',') });
                }
            });
        });
        mount(() => View({ children: [Text({ children: 'microtask-ready' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin};

        mount(() => {{
            let refEl = null;
            const msgOrder = signal('pending');
            const binOrder = signal('pending');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'msg:' + msgOrder() }}),
                    Text({{ children: () => 'bin:' + binOrder() }}),
                    PluginSurface({{
                        ref: (el) => {{ refEl = el; }},
                        source: PLUGIN,
                        style: {{ width: 200, height: 100 }},
                        onReady: () => {{
                            refEl.postMessage({{ id: 'm1' }});
                            refEl.postMessage({{ id: 'm2' }});
                            refEl.postBinary(new Uint8Array([1]));
                            refEl.postBinary(new Uint8Array([2]));
                        }},
                        onMessage: (msg) => {{
                            if (msg.kind === 'msg-order') msgOrder.set(msg.log);
                            if (msg.kind === 'bin-order') binOrder.set(msg.log);
                        }},
                    }}),
                ],
            }});
        }});
        "#,
        plugin = serde_json::to_string(plugin_source).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_for("text:msg:sync:m1,micro:m1,sync:m2,micro:m2")
        .unwrap();
    app.wait_for("text:bin:sync:b1,micro:b1,sync:b2,micro:b2")
        .unwrap();
}

#[test]
fn plugin_surface_rejects_oversized_binary_frames_before_copying() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_source = r#"
        import { Text, View, mount } from 'nsh';
        let childRejected = 'none';
        try {
            SpaceBridge.postBinary(new Uint8Array(16 * 1024 * 1024 + 1));
        } catch (e) {
            childRejected = String(e && e.message || e);
        }
        SpaceBridge.postMessage({ childRejected });
        mount(() => View({ children: [Text({ children: 'oversize-check' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin};

        mount(() => {{
            let refEl = null;
            const parentRejected = signal('pending');
            const childRejected = signal('pending');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'parent:' + parentRejected() }}),
                    Text({{ children: () => 'child:' + childRejected() }}),
                    PluginSurface({{
                        ref: (el) => {{ refEl = el; }},
                        source: PLUGIN,
                        limits: {{ heapMb: 48, stackKb: 512, cpuBudgetMs: 250 }},
                        style: {{ width: 200, height: 100 }},
                        onReady: () => {{
                            try {{
                                refEl.postBinary(new Uint8Array(16 * 1024 * 1024 + 1));
                                parentRejected.set('unexpected-ok');
                            }} catch (e) {{
                                parentRejected.set(String(e && e.message || e));
                            }}
                        }},
                        onMessage: (msg) => childRejected.set(msg.childRejected),
                    }}),
                ],
            }});
        }});
        "#,
        plugin = serde_json::to_string(plugin_source).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_until(
        "both parent and child oversized postBinary rejections",
        std::time::Duration::from_secs(3),
        |screen| {
            let texts = screen.texts();
            let p_ok = texts
                .iter()
                .any(|t| t.starts_with("parent:") && t.contains("exceeds limit"));
            let c_ok = texts
                .iter()
                .any(|t| t.starts_with("child:") && t.contains("exceeds limit"));
            p_ok && c_ok
        },
    )
    .unwrap();
}

#[test]
fn plugin_surface_source_swap_restarts_vm_and_preserves_binary_bridge() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_v1 = r#"
        import { Text, View, mount } from 'nsh';
        let counter = 0;
        SpaceBridge.onBinary((bytes) => {
            counter += 1;
            SpaceBridge.postBinary(new Uint8Array([1, counter, bytes[0] ^ 0x11]));
        });
        SpaceBridge.postMessage({ version: 'v1' });
        mount(() => View({ children: [Text({ children: 'plugin-v1' })] }));
    "#;
    let plugin_v2 = r#"
        import { Text, View, mount } from 'nsh';
        let counter = 0;
        SpaceBridge.onBinary((bytes) => {
            counter += 1;
            SpaceBridge.postBinary(new Uint8Array([2, counter, bytes[0] ^ 0x22]));
        });
        SpaceBridge.postMessage({ version: 'v2' });
        mount(() => View({ children: [Text({ children: 'plugin-v2' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const V1 = {v1};
        const V2 = {v2};

        mount(() => {{
            let refEl = null;
            const useV2 = signal(false);
            const seen = signal('init');
            const binReply = signal('none');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'seen:' + seen() }}),
                    Text({{ children: () => 'bin:' + binReply() }}),
                    View({{
                        testID: 'swap-source',
                        onPress: () => useV2.set(true),
                        children: [Text({{ children: 'Swap' }})],
                    }}),
                    PluginSurface({{
                        ref: (el) => {{ refEl = el; }},
                        get source() {{ return useV2() ? V2 : V1; }},
                        style: {{ width: 220, height: 120 }},
                        onMessage: (msg) => {{
                            seen.set(msg.version);
                            refEl?.postBinary(new Uint8Array([0x40]));
                        }},
                        onBinary: (bytes) => {{
                            binReply.set(Array.from(bytes).join(','));
                        }},
                    }}),
                ],
            }});
        }});
        "#,
        v1 = serde_json::to_string(plugin_v1).unwrap(),
        v2 = serde_json::to_string(plugin_v2).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_until(
        "v1 plugin ready and binary echoed",
        std::time::Duration::from_secs(3),
        |screen| screen.texts().iter().any(|t| *t == "bin:1,1,81"),
    )
    .unwrap();

    app.press("text:Swap").unwrap();
    app.wait_until(
        "v2 plugin started with fresh counter and binary echoed",
        std::time::Duration::from_secs(3),
        |screen| {
            let texts = screen.texts();
            texts.iter().any(|t| *t == "seen:v2") && texts.iter().any(|t| *t == "bin:2,1,98")
        },
    )
    .unwrap();
}

#[test]
fn plugin_surface_propagates_environment_changes_preserving_child_window_size() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let plugin_source = r#"
        import { Text, View, colorScheme, locale, windowSize, effect, mount } from 'nsh';
        effect(() => {
            const win = windowSize();
            SpaceBridge.postMessage({
                scheme: colorScheme(),
                locale: locale(),
                w: Math.round(win.width),
                h: Math.round(win.height),
            });
        });
        mount(() => View({ children: [Text({ children: 'env-sync' })] }));
    "#;

    let parent_source = format!(
        r#"
        import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';
        const PLUGIN = {plugin};

        mount(() => {{
            const snapshot = signal('pending');
            return View({{
                style: {{ flex: 1 }},
                children: [
                    Text({{ children: () => 'env:' + snapshot() }}),
                    PluginSurface({{
                        source: PLUGIN,
                        style: {{ width: 240, height: 150 }},
                        onMessage: (m) => snapshot.set(`${{m.scheme}}|${{m.locale}}|${{m.w}}x${{m.h}}`),
                    }}),
                ],
            }});
        }});
        "#,
        plugin = serde_json::to_string(plugin_source).unwrap(),
    );

    let mut app = start_parent(&parent_source);
    app.wait_until(
        "initial plugin environment with child viewport size",
        std::time::Duration::from_secs(3),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|t| t.starts_with("env:") && t.ends_with("|240x150"))
        },
    )
    .unwrap();

    app.set_environment("dark mode", |env| {
        env.color_scheme = nsh_core::platform::ColorScheme::Dark;
    })
    .unwrap();
    app.wait_until(
        "dark color scheme propagated while preserving 240x150 viewport",
        std::time::Duration::from_secs(3),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|t| t.starts_with("env:dark|") && t.ends_with("|240x150"))
        },
    )
    .unwrap();
}

#[test]
fn space_bridge_reports_handler_errors_and_continues_delivery() {
    let _guard = CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for binary in [false, true] {
        for queued in [false, true] {
            let plugin_source = format!(
                r#"
                import {{ Text, mount }} from 'nsh';

                const subscribe = {binary} ? SpaceBridge.onBinary : SpaceBridge.onMessage;
                const seq = data => {binary} ? data[0] : data.seq;
                const ack = data => SpaceBridge.postMessage({{ ack: seq(data) }});
                if ({queued}) {{
                    const trigger = {binary} ? SpaceBridge.onMessage : SpaceBridge.onBinary;
                    trigger(() => {{
                        const unsubscribe = subscribe(data => {{
                            if (seq(data) === 1) throw new Error('boom-on-first');
                            ack(data);
                        }});
                        unsubscribe();
                        SpaceBridge.postMessage({{ ack: 'unsubscribed' }});
                    }});
                }} else {{
                    subscribe(() => {{ throw new Error('boom-always'); }});
                    subscribe(ack);
                }}
                mount(() => Text({{ children: 'bridge-ready' }}));
                "#,
            );
            let parent_source = format!(
                r#"
                import {{ PluginSurface, Text, View, mount, signal }} from 'nsh';

                mount(() => {{
                    let child;
                    const ack = signal('');
                    const error = signal('');
                    return View({{
                        style: {{ flex: 1 }},
                        children: [
                            Text({{ children: () => 'ack:' + ack() }}),
                            Text({{ children: () => 'error:' + error() }}),
                            PluginSurface({{
                                ref: el => {{ child = el; }},
                                source: {plugin},
                                style: {{ width: 200, height: 100 }},
                                onReady: () => {{
                                    for (const seq of [1, 2]) {{
                                        if ({binary}) child.postBinary(new Uint8Array([seq]));
                                        else child.postMessage({{ seq }});
                                    }}
                                    if ({queued}) {{
                                        if ({binary}) child.postMessage({{ start: true }});
                                        else child.postBinary(new Uint8Array([9]));
                                    }}
                                }},
                                onMessage: msg => ack.update(s => s + msg.ack + ','),
                                onError: e => error.set(e.message.match(/boom-[a-z-]+/)?.[0] ?? e.message),
                            }}),
                        ],
                    }});
                }});
                "#,
                plugin = serde_json::to_string(&plugin_source).unwrap(),
            );
            let mut app = start_parent(&parent_source);
            let (acks, error) = if queued {
                ("2,unsubscribed,", "boom-on-first")
            } else {
                ("1,2,", "boom-always")
            };
            app.wait_for(&format!("text:ack:{acks}")).unwrap();
            app.wait_for(&format!("text:error:{error}")).unwrap();
        }
    }
}
