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

import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import {
  GpuDevice,
  GpuScene,
  createBoxMesh,
  createCapsuleMesh,
  createSphereMesh,
  createTileGridMesh,
} from '../src/gpu.ts';
import { createSpaceClient, createSpaceModelShareClient, defineSpace } from '../src/space.ts';
import {
  SpaceAssetAssembler,
  buildSpaceWebUrl,
  buildWebViewSpaceBridgeScript,
  decodeBytesBase64,
  encodeBytesBase64,
  encodeHostToWebViewBinary,
  encodeHostToWebViewContext,
  encodeHostToWebViewMessage,
  parseWebViewToHostEnvelope,
} from '../src/space-webview-bridge.ts';

function webViewBridge(queueMicrotask = (fn) => fn()) {
  const sentToHost = [];
  const messageListeners = [];
  const hideListeners = [];

  const sandbox = {
    btoa: (str) => Buffer.from(str, 'binary').toString('base64'),
    atob: (b64) => Buffer.from(b64, 'base64').toString('binary'),
    queueMicrotask,
    document: { readyState: 'complete' },
    window: null,
  };
  sandbox.window = {
    nsh: {
      postMessage(raw) {
        sentToHost.push(raw);
      },
    },
    addEventListener(type, fn) {
      if (type === 'message') messageListeners.push(fn);
      if (type === 'pagehide') hideListeners.push(fn);
    },
  };

  const script = buildWebViewSpaceBridgeScript({
    locale: 'en',
    theme: 'dark',
    spaceId: 'three-arena',
    roomId: 'room-42',
    runtime: 'webview',
    isCommunity: true,
  });
  vm.runInNewContext(script, sandbox);

  const bridge = sandbox.window.SpaceBridge;
  const dispatchFromHost = (raw) => {
    for (const fn of messageListeners) fn({ data: raw });
  };
  return {
    bridge,
    sentToHost,
    dispatchFromHost,
    window: sandbox.window,
    hide: () => hideListeners.forEach((fn) => fn()),
  };
}

test('window.SpaceBridge WebView injection delivers FIFO messages, binary frames, and live hostContext', () => {
  const { bridge, sentToHost, dispatchFromHost } = webViewBridge();
  assert.ok(bridge, 'window.SpaceBridge must be installed');
  assert.equal(Object.isFrozen(bridge), true);
  assert.deepEqual(
    { ...bridge.hostContext },
    {
      locale: 'en',
      theme: 'dark',
      spaceId: 'three-arena',
      roomId: 'room-42',
      runtime: 'webview',
      isCommunity: true,
    },
  );

  // Ready notification fires automatically once DOM is ready.
  assert.equal(sentToHost.length, 1);
  assert.deepEqual(parseWebViewToHostEnvelope(sentToHost[0]), { kind: 'ready' });

  // Host sends messages and binary frames BEFORE plugin registers listeners -> FIFO buffered.
  dispatchFromHost(encodeHostToWebViewMessage({ type: 'snapshot', turn: '1' }));
  dispatchFromHost(encodeHostToWebViewMessage({ type: 'event', kind: 'tick', seq: 2 }));
  dispatchFromHost(encodeHostToWebViewBinary(new Uint8Array([0, 1, 127, 255])));
  dispatchFromHost(encodeHostToWebViewBinary(new Uint8Array([9, 8, 7])));
  dispatchFromHost(encodeHostToWebViewContext({ locale: 'zh-CN', theme: 'light' }));

  assert.equal(bridge.hostContext.locale, 'zh-CN');
  assert.equal(bridge.hostContext.theme, 'light');

  const receivedMsgs = [];
  const unsubMsg = bridge.onMessage((msg) => receivedMsgs.push({ ...msg }));
  assert.deepEqual(receivedMsgs, [
    { type: 'snapshot', turn: '1' },
    { type: 'event', kind: 'tick', seq: 2 },
  ]);

  const receivedBins = [];
  const unsubBin = bridge.onBinary((bytes) => receivedBins.push(Array.from(bytes)));
  assert.deepEqual(receivedBins, [
    [0, 1, 127, 255],
    [9, 8, 7],
  ]);

  // Bidirectional guest -> host messages and binary frames (both Uint8Array and ArrayBuffer).
  bridge.send({ type: 'action', action: 'move', params: { x: 3 } });
  bridge.sendBinary(new Uint8Array([42, 0, 254, 17]));
  const ab = new Uint8Array([10, 20, 30]).buffer;
  bridge.postBinary(ab);

  assert.deepEqual(parseWebViewToHostEnvelope(sentToHost[1]), {
    kind: 'message',
    payload: { type: 'action', action: 'move', params: { x: 3 } },
  });
  const binEv1 = parseWebViewToHostEnvelope(sentToHost[2]);
  assert.equal(binEv1.kind, 'binary');
  assert.deepEqual(Array.from(binEv1.bytes), [42, 0, 254, 17]);
  const binEv2 = parseWebViewToHostEnvelope(sentToHost[3]);
  assert.equal(binEv2.kind, 'binary');
  assert.deepEqual(Array.from(binEv2.bytes), [10, 20, 30]);

  unsubMsg();
  unsubBin();
  dispatchFromHost(encodeHostToWebViewMessage({ type: 'ignored_after_unsub' }));
  assert.equal(receivedMsgs.length, 2);
});

test('buildSpaceWebUrl and base64 helpers round-trip cleanly', () => {
  assert.equal(
    buildSpaceWebUrl('chess-1', 'web/index.html'),
    'maka-space://chess-1/web/index.html',
  );
  assert.equal(buildSpaceWebUrl('chess-1', '/index.html'), 'maka-space://chess-1/index.html');
  const raw = new Uint8Array([0, 1, 2, 128, 254, 255]);
  assert.deepEqual(Array.from(decodeBytesBase64(encodeBytesBase64(raw))), Array.from(raw));
});

test('GpuDevice emits raw WGSL render and compute command batches with monotonic sequence numbers', () => {
  const dev = new GpuDevice();
  const shader = dev.createShaderModule('@compute @workgroup_size(1) fn main() {}');
  const buf = dev.createBuffer({
    usage: ['storage', 'copyDst'],
    data: new Uint32Array([1, 2, 3, 4]),
  });
  const cpipe = dev.createComputePipeline(shader, 'main');
  const bg = dev.createBindGroup({
    pipeline: cpipe,
    pipelineKind: 'compute',
    groupIndex: 0,
    entries: [{ binding: 0, buffer: buf }],
  });
  dev.submitFrame({
    clearColor: [0, 0, 0, 1],
    passes: [
      {
        kind: 'compute',
        ops: [
          { op: 'setPipeline', id: cpipe },
          { op: 'setBindGroup', index: 0, id: bg },
          { op: 'dispatch', x: 1 },
        ],
      },
    ],
  });

  const batch1 = dev.flush();
  assert.equal(batch1.seq, 1);
  assert.equal(batch1.ops.length, 5);
  assert.equal(batch1.ops[0].op, 'createShaderModule');
  assert.equal(batch1.ops[4].op, 'submitFrame');

  dev.writeBuffer(buf, new Uint32Array([9, 8, 7, 6]));
  const batch2 = dev.flush();
  assert.equal(batch2.seq, 2);
  assert.equal(batch2.ops.length, 1);
  assert.equal(batch2.ops[0].op, 'writeBuffer');
});

test('GpuScene builds 3D meshes, perspective/orthographic cameras, lights, and 2D sprite batch', () => {
  const box = createBoxMesh(1, 1, 1);
  const sphere = createSphereMesh(0.5, 8, 6);
  const capsule = createCapsuleMesh(0.3, 1.2, 8, 4);
  const tiles = createTileGridMesh(4, 4, 1);

  assert.equal(box.indices.length, 36);
  assert.ok(sphere.indices.length > 0 && sphere.vertices.length % 9 === 0);
  assert.ok(capsule.indices.length > 0 && capsule.vertices.length % 9 === 0);
  assert.equal(tiles.indices.length, 4 * 4 * 6);

  const scene = new GpuScene()
    .setClearColor([0.05, 0.08, 0.12, 1])
    .setCamera({
      kind: 'perspective',
      position: [0, 4, 8],
      target: [0, 0, 0],
      fovYRad: Math.PI / 3,
      aspect: 16 / 9,
      near: 0.1,
      far: 100,
    })
    .setDirectionalLight({ direction: [-0.4, -1, -0.3], color: [1, 0.95, 0.9], intensity: 1.0 })
    .setAmbientLight({ color: [0.3, 0.35, 0.4], intensity: 0.5 });

  scene.registerMesh('box', box);
  scene.registerMesh('tiles', tiles);
  scene.addMeshInstance('tiles', { position: [0, 0, 0] });
  scene.addMeshInstance('box', { position: [0, 0.5, 0], rotation: [0, 0.5, 0] });
  scene.drawSprite({ x: 0, y: 0.8, width: 0.2, height: 0.08, color: [0.2, 0.9, 0.4, 1] });

  const batch = scene.render();
  const submit = batch.ops.find((op) => op.op === 'submitFrame');
  assert.ok(submit && submit.op === 'submitFrame');
  assert.equal(submit.passes.length, 2);
  assert.equal(submit.passes[0].kind, 'render');
  assert.equal(submit.passes[0].useDepth, true);
  assert.equal(submit.passes[1].kind, 'render');
  assert.equal(submit.passes[1].useDepth, false);

  // Switch camera to orthographic and verify viewProjection stays finite.
  scene.setCamera({
    kind: 'orthographic',
    position: [0, 10, 0.001],
    target: [0, 0, 0],
    left: -5,
    right: 5,
    bottom: -5,
    top: 5,
    near: 0.1,
    far: 50,
  });
  const vp = scene.computeViewProjection();
  assert.equal(vp.length, 16);
  assert.ok(Array.from(vp).every((n) => Number.isFinite(n)));
});

function assertAllTrianglesOutwardFacing(mesh, label) {
  let checked = 0;
  for (let i = 0; i < mesh.indices.length; i += 3) {
    const i0 = mesh.indices[i] * 9;
    const i1 = mesh.indices[i + 1] * 9;
    const i2 = mesh.indices[i + 2] * 9;
    const e1x = mesh.vertices[i1] - mesh.vertices[i0];
    const e1y = mesh.vertices[i1 + 1] - mesh.vertices[i0 + 1];
    const e1z = mesh.vertices[i1 + 2] - mesh.vertices[i0 + 2];
    const e2x = mesh.vertices[i2] - mesh.vertices[i0];
    const e2y = mesh.vertices[i2 + 1] - mesh.vertices[i0 + 1];
    const e2z = mesh.vertices[i2 + 2] - mesh.vertices[i0 + 2];
    const cx = e1y * e2z - e1z * e2y;
    const cy = e1z * e2x - e1x * e2z;
    const cz = e1x * e2y - e1y * e2x;
    const area2 = Math.hypot(cx, cy, cz);
    if (area2 < 1e-7) continue;
    const nx = mesh.vertices[i0 + 3] + mesh.vertices[i1 + 3] + mesh.vertices[i2 + 3];
    const ny = mesh.vertices[i0 + 4] + mesh.vertices[i1 + 4] + mesh.vertices[i2 + 4];
    const nz = mesh.vertices[i0 + 5] + mesh.vertices[i1 + 5] + mesh.vertices[i2 + 5];
    const dot = cx * nx + cy * ny + cz * nz;
    assert.ok(dot > 0, `${label} triangle ${i / 3} has inward winding (dot=${dot})`);
    checked += 1;
  }
  assert.ok(checked > 0, `${label} must have non-degenerate triangles`);
}

test('createBoxMesh, createSphereMesh, and createCapsuleMesh wind all non-degenerate triangles outward', () => {
  assertAllTrianglesOutwardFacing(createBoxMesh(1, 1, 1), 'box');
  assertAllTrianglesOutwardFacing(createSphereMesh(0.5, 16, 12), 'sphere');
  assertAllTrianglesOutwardFacing(createCapsuleMesh(0.35, 1.2, 16, 6), 'capsule');
});

test('GpuScene.setCustomShader destroys old pipeline/shader and rebuilds existing draw bind groups', () => {
  const scene = new GpuScene();
  scene.registerMesh('box', createBoxMesh(1, 1, 1));
  scene.addMeshInstance('box', { position: [0, 0, 0] });
  const initialBatch = scene.render();
  const initialShader = initialBatch.ops.find((op) => op.op === 'createShaderModule');
  const initialPipe = initialBatch.ops.find((op) => op.op === 'createRenderPipeline');
  const initialBg = initialBatch.ops.find((op) => op.op === 'createBindGroup');
  assert.ok(initialShader && initialPipe && initialBg);

  scene.setCustomShader(
    '@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }',
  );
  const swapBatch = scene.render();
  assert.ok(
    swapBatch.ops.some((op) => op.op === 'destroyRenderPipeline' && op.id === initialPipe.id),
    'old render pipeline must be destroyed',
  );
  assert.ok(
    swapBatch.ops.some((op) => op.op === 'destroyShaderModule' && op.id === initialShader.id),
    'old shader module must be destroyed',
  );
  assert.ok(
    swapBatch.ops.some((op) => op.op === 'destroyBindGroup' && op.id === initialBg.id),
    'old bind group must be destroyed',
  );
  const newPipe = swapBatch.ops.find((op) => op.op === 'createRenderPipeline');
  const newBg = swapBatch.ops.find((op) => op.op === 'createBindGroup');
  assert.ok(newPipe && newBg);
  assert.notEqual(newPipe.id, initialPipe.id);
  assert.equal(newBg.pipeline, newPipe.id);
});

test('SpaceAssetAssembler directly joins 3-byte aligned chunks and falls back for unaligned chunks', () => {
  const assembler = new SpaceAssetAssembler();
  assembler.push({
    path: 'index.html',
    data: encodeBytesBase64(new TextEncoder().encode('<html/>')),
  });
  const big = new Uint8Array(10000);
  for (let i = 0; i < big.length; i++) big[i] = (i * 17 + 3) & 0xff;
  // 3-byte aligned non-final chunks (3000 + 3000 + 4000) concatenate directly without decode/re-encode.
  assembler.push({
    path: 'assets/aligned.wasm',
    data: encodeBytesBase64(big.subarray(6000)),
    chunkIndex: 2,
    chunkCount: 3,
  });
  assembler.push({
    path: 'assets/aligned.wasm',
    data: encodeBytesBase64(big.subarray(0, 3000)),
    chunkIndex: 0,
    chunkCount: 3,
  });
  assembler.push({
    path: 'assets/aligned.wasm',
    data: encodeBytesBase64(big.subarray(3000, 6000)),
    chunkIndex: 1,
    chunkCount: 3,
  });
  // Unaligned non-final chunks (3500 % 3 !== 0) still reassemble accurately via byte fallback.
  assembler.push({
    path: 'assets/unaligned.wasm',
    data: encodeBytesBase64(big.subarray(0, 3500)),
    chunkIndex: 0,
    chunkCount: 3,
  });
  assembler.push({
    path: 'assets/unaligned.wasm',
    data: encodeBytesBase64(big.subarray(3500, 7000)),
    chunkIndex: 1,
    chunkCount: 3,
  });
  assembler.push({
    path: 'assets/unaligned.wasm',
    data: encodeBytesBase64(big.subarray(7000)),
    chunkIndex: 2,
    chunkCount: 3,
  });

  const files = assembler.finalize();
  assembler.clear();
  assert.deepEqual(assembler.finalize(), {});
  assert.equal(new TextDecoder().decode(decodeBytesBase64(files['index.html'])), '<html/>');
  assert.deepEqual(Array.from(decodeBytesBase64(files['assets/aligned.wasm'])), Array.from(big));
  assert.deepEqual(Array.from(decodeBytesBase64(files['assets/unaligned.wasm'])), Array.from(big));

  const incomplete = new SpaceAssetAssembler();
  incomplete.push({
    path: 'broken.glb',
    data: encodeBytesBase64(new Uint8Array([1, 2, 3])),
    chunkIndex: 0,
    chunkCount: 2,
  });
  assert.throws(() => incomplete.finalize(), /Incomplete chunked asset/);
});

test('defineSpace supports uiRuntime webview alongside backwards-compatible nsh default', () => {
  const webSpace = defineSpace({
    id: 'three-world',
    uiRuntime: 'webview',
    uiEntry: 'web/index.html',
    initialState: () => ({ ticks: 0 }),
    projectForSeat: (state) => ({ view: state, legalActions: [], turn: String(state.ticks) }),
    actions: {},
  });
  assert.equal(webSpace.definition.uiRuntime, 'webview');
  assert.equal(webSpace.definition.uiEntry, 'web/index.html');
});

test('WebView model share resolves local replies out of order without draining the room inbox', async () => {
  const { bridge, sentToHost, dispatchFromHost } = webViewBridge();
  const send = (payload) => dispatchFromHost(encodeHostToWebViewMessage(payload));
  send({ type: 'snapshot', turn: '7' });
  const { modelShare } = bridge;
  const models = [{ connectionId: 'local', modelId: 'fast' }];
  const pending = [
    modelShare.listShareableModels(),
    modelShare.createInvite({ models, tokenLimit: 50_000_000 }),
    modelShare.updateShareLimit({ shareId: 'A', tokenLimit: 100_000_000 }),
    modelShare.acceptInvite({ inviteToken: 'maka://model/prize' }),
    modelShare.revokeShare({ shareId: 'B' }),
    modelShare.listShares(),
  ];
  const requests = sentToHost.slice(1).map((raw) => parseWebViewToHostEnvelope(raw).payload);
  assert.deepEqual(
    requests.map((r) => r.command),
    [
      { op: 'listShareableModels' },
      { op: 'createInvite', input: { models, tokenLimit: 50_000_000 } },
      { op: 'updateShareLimit', input: { shareId: 'A', tokenLimit: 100_000_000 } },
      { op: 'acceptInvite', input: { inviteToken: 'maka://model/prize' } },
      { op: 'revokeShare', input: { shareId: 'B' } },
      { op: 'listShares' },
    ],
  );
  const results = [
    { connections: [], externalAgents: [] },
    { inviteToken: 'maka://model/prize' },
    { tokenLimit: 100_000_000 },
    { sourceId: 'src' },
    { revoked: true },
    { shares: [], sources: [] },
  ];
  for (let i = requests.length - 1; i >= 0; i--) {
    assert.equal(requests[i].type, 'model_share_request');
    send({
      type: 'model_share_result',
      requestId: requests[i].requestId,
      ok: true,
      data: results[i],
    });
  }
  assert.deepEqual(structuredClone(await Promise.all(pending)), results);
  const failed = modelShare.acceptInvite({ inviteToken: 'expired' });
  const { requestId } = parseWebViewToHostEnvelope(sentToHost.at(-1)).payload;
  send({ type: 'model_share_result', requestId, ok: false, error: 'ticket expired' });
  await assert.rejects(failed, /ticket expired/);
  const inbox = [];
  bridge.onMessage((message) => inbox.push({ ...message }));
  assert.deepEqual(inbox, [{ type: 'snapshot', turn: '7' }]);
});

test('model share clients reject unsafe limits before the JSON bridge can turn them into null', async () => {
  const { bridge, sentToHost } = webViewBridge();
  const space = createSpaceClient(bridge);
  const standalone = createSpaceModelShareClient(bridge);
  for (const client of [space.modelShare, standalone, bridge.modelShare]) {
    for (const key of ['tokenLimit', 'expiresAtMs']) {
      for (const value of [NaN, Infinity, 0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, '123']) {
        const error = { message: `${key} must be positive` };
        await assert.rejects(
          client.createInvite({ scopes: { models: { mode: 'all' } }, [key]: value }),
          error,
        );
        await assert.rejects(client.updateShareLimit({ shareId: 'p', [key]: value }), error);
      }
    }
  }
  assert.throws(
    () =>
      bridge.send({
        type: 'model_share_request',
        requestId: 'raw',
        command: { op: 'createInvite', input: { tokenLimit: NaN } },
      }),
    /tokenLimit must be positive/,
  );
  assert.deepEqual(sentToHost.map(parseWebViewToHostEnvelope), [{ kind: 'ready' }]);
  space.dispose();
  standalone.dispose();
});

test('standalone share client leaves early snapshots, context and binary frames for their first listeners', async () => {
  const { bridge, sentToHost, dispatchFromHost } = webViewBridge();
  const snapshot = { type: 'snapshot', turn: 'first' };
  const context = { type: 'host_context', locale: 'zh-CN' };
  dispatchFromHost(encodeHostToWebViewMessage(snapshot));
  dispatchFromHost(encodeHostToWebViewMessage(context));
  dispatchFromHost(encodeHostToWebViewBinary(new Uint8Array([9, 8, 7])));
  const standalone = createSpaceModelShareClient(bridge);
  const messages = [];
  const binaries = [];
  bridge.onMessage((message) => messages.push({ ...message }));
  bridge.onBinary((bytes) => binaries.push([...bytes]));
  assert.deepEqual(messages, [snapshot, context]);
  assert.deepEqual(binaries, [[9, 8, 7]]);
  const pending = standalone.listShares();
  const { requestId } = parseWebViewToHostEnvelope(sentToHost.at(-1)).payload;
  dispatchFromHost(
    encodeHostToWebViewMessage({
      type: 'model_share_result',
      requestId,
      ok: true,
      data: { shares: [], sources: [] },
    }),
  );
  assert.deepEqual(structuredClone(await pending), { shares: [], sources: [] });
  standalone.dispose();
});

test('WebView rejects requests without a transport and cancels outstanding calls on pagehide', async () => {
  const { bridge, window, sentToHost, dispatchFromHost, hide } = webViewBridge();
  const nsh = window.nsh;
  delete window.nsh;
  await assert.rejects(bridge.modelShare.listShares(), /model_sharing_unavailable/);
  window.webkit = { messageHandlers: { nsh } };
  const sdk = createSpaceModelShareClient(bridge);
  const sdkRequest = sdk.listShares();
  const a = bridge.modelShare.listShares();
  const b = bridge.modelShare.updateShareLimit({ shareId: 'p', tokenLimit: null });
  const { requestId, command } = parseWebViewToHostEnvelope(sentToHost.at(-1)).payload;
  assert.deepEqual(command.input, { shareId: 'p', tokenLimit: null });
  hide();
  await Promise.all(
    [a, b, sdkRequest].map((promise) => assert.rejects(promise, /model_sharing_unavailable/)),
  );
  sdk.dispose();
  dispatchFromHost(
    encodeHostToWebViewMessage({
      type: 'model_share_result',
      requestId,
      ok: true,
      data: { inviteToken: 'late' },
    }),
  );
  const messages = [];
  bridge.onMessage((message) => messages.push(message.type));
  dispatchFromHost(encodeHostToWebViewMessage({ type: 'snapshot' }));
  assert.deepEqual(messages, ['snapshot']);
});

test('WebView reports listener errors and continues both inbox replay and live delivery', () => {
  for (const [register, encode, read] of [
    ['onMessage', (n) => encodeHostToWebViewMessage({ type: 'event', n }), (event) => event.n],
    ['onBinary', (n) => encodeHostToWebViewBinary(new Uint8Array([n])), (bytes) => bytes[0]],
  ]) {
    const tasks = [];
    const { bridge, dispatchFromHost } = webViewBridge((task) => tasks.push(task));
    for (const task of tasks.splice(0)) task();
    dispatchFromHost(encode(1));
    dispatchFromHost(encode(2));
    const seen = [];
    const stop = bridge[register]((value) => {
      if (read(value) !== 2) throw new Error(register);
      seen.push(2);
    });
    bridge[register]((value) => seen.push(read(value)));
    dispatchFromHost(encode(3));
    stop();
    dispatchFromHost(encode(4));
    assert.deepEqual(seen, [2, 3, 4]);
    assert.equal(tasks.length, 2);
    for (const task of tasks) assert.throws(task, new RegExp(register));
  }
});
