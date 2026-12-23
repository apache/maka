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

import * as policy from '../products/maka/ios-shell/app/state/attachmentPolicy.ts';
import { PreviewSession } from '../products/maka/ios-shell/app/state/previewSession.ts';
import { mkdtempDisposableSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert/strict';
import { resolveObjectURL } from 'node:buffer';
import crypto from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { compileFunction } from 'node:vm';
import { transformSync } from 'esbuild';
import * as documents from '../products/maka/ios-shell/app/state/documentPreview.ts';

const file = new URL('../products/maka/ios-shell/app/state/attachmentPreview.ts', import.meta.url);
const { code } = transformSync(readFileSync(file, 'utf8'), { loader: 'ts', format: 'cjs' });
const run = compileFunction(code, ['module', 'require', 'crypto']);
const request = (id) => ({ location: { kind: 'remote', source: { kind: 'artifact', id } } });

function signal(value) {
  const read = () => value;
  read.set = (next) => {
    value = next;
  };
  read.update = (fn) => read.set(fn(value));
  return read;
}

test('only a saved, live preview can append a copy to its opening draft', async () => {
  const owner = { rootId: 'host', sessionId: 'chat', generation: 1 };
  const original = new File(['original'], 'Screenshot.png', { type: 'image/png' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  let items = [];
  const append = (blob, target = owner) => {
    const image = { ...target, name: blob.name, blob };
    if (!policy.belongsToDraft(image, 'host', 'chat', 1)) return false;
    items = policy.putAttachment(items, policy.imageEntry(image, items.length));
    return true;
  };
  assert.equal(append(original), true);
  for (const change of [{ rootId: 'other' }, { sessionId: 'other' }, { generation: 2 }])
    assert.equal(append(copy, { ...owner, ...change }), false);
  const source = items[0].local.url;
  for (const outcome of ['cancel', 'failed', 'disposed', 'late rejection', 'changed', 'saved']) {
    const dir = mkdtempDisposableSync(join(tmpdir(), 'preview-'));
    const session = new PreviewSession({ dispose: dir.remove });
    const pending = Promise.withResolvers();
    let current = source;
    const target = { add: append };
    const editing = session.present(source, () => current, pending.promise, target.add);
    target.add = () => assert.fail('must not use the newly selected draft');
    if (outcome === 'disposed' || outcome === 'late rejection') session.dispose();
    if (outcome === 'changed') current = null;
    assert.equal(items.length, 1);
    if (outcome === 'failed' || outcome === 'late rejection')
      pending.reject(new Error('Invalid Markup image'));
    else pending.resolve(outcome === 'cancel' ? null : copy);
    if (outcome === 'failed') await assert.rejects(editing, /Invalid Markup/);
    else assert.equal(await editing, ['cancel', 'saved'].includes(outcome) ? null : undefined);
    if (existsSync(dir.path)) {
      assert.ok(!['disposed', 'late rejection'].includes(outcome));
      session.dispose();
    }
    assert.equal(existsSync(dir.path), false);
  }
  assert.deepEqual(
    await Promise.all(
      items.map(async ({ info, local }) => {
        const blob = await (await fetch(local.url)).blob();
        URL.revokeObjectURL(local.url);
        return [info.name, await blob.text(), blob.type];
      }),
    ),
    [
      ['Screenshot.png', 'original', 'image/png'],
      ['Markup.jpg', 'edited', 'image/jpeg'],
    ],
  );
});

function chat(t, bytes, intercept, attachmentRange) {
  const cleanups = [];
  const effects = [];
  let epoch = 1;
  let active = true;
  const data = Buffer.alloc(bytes, 7);
  const digest = 'sha256:' + crypto.createHash('sha256').update(data).digest('hex');
  const reads = [];
  const modules = {
    nsh: {
      signal,
      effect: (fn) => {
        effects.push(fn);
        fn();
      },
      untracked: (fn) => fn(),
      cleanup: (fn) => cleanups.push(fn),
      Image: { getSize: async () => ({ width: 100, height: 80 }) },
    },
    './chat': { historyAddressKey: JSON.stringify },
    'maka/host': { iosAttachments: { supportsDocument: (mime) => mime === 'application/pdf' } },
    './attachments': {
      isPreviewableImage: (mime) => mime === 'image/png',
      isVideo: (mime) => mime.startsWith('video/'),
    },
    '../bridge': {
      attachmentRange,
      async hostQuery(endpoint, method, { sessionId, source, offset }, rootId, generation) {
        assert.equal(generation, epoch);
        assert.equal(endpoint, 'agent');
        assert.equal(method, 'attachmentImage');
        reads.push([source.id, offset]);
        const page = {
          kind: 'ready',
          source,
          offset,
          digest,
          mimeType: 'image/png',
          totalBytes: bytes,
          data: data.subarray(offset, offset + 32768).toString('base64'),
        };
        await intercept?.(page, sessionId);
        return page;
      },
    },
  };
  const mod = { exports: {} };
  run(mod, (name) => modules[name], crypto);
  const preview = mod.exports.createAttachmentPreview(
    'root',
    'chat',
    () => active,
    () => epoch,
  );
  const refresh = effects.pop();
  t.after(cleanups.pop());
  function transition(row, rowFirst, shown) {
    if (shown === undefined) epoch++;
    else active = shown;
    if (rowFirst) row.refresh();
    refresh();
    if (!rowFirst) row.refresh();
  }
  function mount(id) {
    const image = preview.inlineImage(() =>
      typeof id === 'string' ? { kind: 'artifact', id } : id,
    );
    const render = effects.pop();
    let release = cleanups.pop();
    return {
      image,
      unmount: () => release?.(),
      refresh() {
        release?.();
        render();
        release = cleanups.pop();
      },
    };
  }
  return { preview, mount, reads, data, transition, replyGallery: mod.exports.replyGallery };
}

test('chat links keep workspace files in the source session and web links in the browser', async (t) => {
  const pool = new URL('./hostPool.ts', file);
  const { code } = transformSync(readFileSync(pool, 'utf8'), { loader: 'ts', format: 'cjs' });
  const web = [];
  const mod = { exports: {} };
  const modules = {
    nsh: { signal, computed: (fn) => fn, openUrl: (url) => web.push(url) },
    './usageHosts': await import(new URL('./usageHosts.ts', file)),
    '../bridge': { hostQuery: () => assert.fail('opening a link must not query a host') },
    '../locale': { tr: (key) => key },
  };
  compileFunction(code, ['module', 'require'])(mod, (name) => modules[name]);
  const { openChatLink, currentDeepLink, dismissToast } = mod.exports;
  t.after(dismissToast);
  const files = [];
  const open = (url) => openChatLink(url, 'root', (path) => files.push(path));
  open('ios-send-motion-v2-light.mp4');
  open('./clips/%E6%B5%85%20v2.mp4?download=1#t=4');
  open('Cargo.toml:15');
  open('Makefile:9:2');
  open('./src/index.ts:42:8?raw=1');
  open('logs/run%3A15');
  open('tel:12345');
  open('https://example.org/movie.mp4');
  open('maka://session/other');
  for (const bad of [
    '%2e%2e/secret',
    '/absolute',
    'file:///tmp/video',
    'C:/bad.mp4',
    '%FF',
    '#section',
  ])
    open(bad);
  assert.deepEqual(files, [
    'ios-send-motion-v2-light.mp4',
    'clips/浅 v2.mp4',
    'Cargo.toml',
    'Makefile',
    'src/index.ts',
    'logs/run:15',
  ]);
  assert.deepEqual(web, ['tel:12345', 'https://example.org/movie.mp4']);
  assert.equal(currentDeepLink().rootId, 'root');
  assert.equal(currentDeepLink().sessionId, 'other');
  const uri = 'maka://room-invite/example';
  open(uri);
  assert.deepEqual(currentDeepLink(), { target: 'roomInvite', uri });
  openChatLink('maka://session/private');
  assert.deepEqual(currentDeepLink(), { target: 'roomInvite', uri });
  openChatLink('maka://room-invite/joined');
  assert.equal(currentDeepLink().uri, 'maka://room-invite/joined');
});

test('opening an unsupported or oversized workspace file reads metadata without starting a download', async (t) => {
  for (const [path, mimeType, totalBytes] of [
    ['dist/app.ipa', 'application/octet-stream', 12345],
    ['huge.pdf', 'application/pdf', 500 * 1024 * 1024],
  ]) {
    const read = t.mock.fn(async () => ({
      version: 'v1',
      mimeType,
      totalBytes,
      dataBase64: 'QQ==',
    }));
    const { preview } = chat(t, 0, undefined, read);
    await preview.open({ location: { kind: 'remote', source: { kind: 'workspace', path } } });
    assert.equal(preview.state().kind, 'file');
    assert.equal(preview.state().request.info.bytes, totalBytes);
    assert.equal(preview.state().version, 'v1');
    assert.equal(read.mock.callCount(), 1);
    assert.equal(read.mock.calls[0].arguments[2].limit, 1);
    preview.close();
    assert.equal(preview.state(), null);
  }
});

test('workspace movies pin range versions and revalidate the path when reopened', async (t) => {
  const path = 'clips/浅 v2.mp4';
  const movie = Buffer.alloc(256 * 1024 + 31, 9);
  const calls = [];
  const { preview } = chat(t, 0, undefined, async (root, generation, input) => {
    const { offset, limit } = input;
    calls.push({ root, generation, ...input });
    return {
      version: 'sha256:' + String(movie[0]).repeat(64),
      mimeType: 'video/quicktime',
      totalBytes: movie.length,
      dataBase64: movie.subarray(offset, offset + limit).toString('base64'),
    };
  });
  const open = () =>
    preview.open({ location: { kind: 'remote', source: { kind: 'workspace', path } } });
  for (const value of [9, 3]) {
    movie[0] = value;
    calls.length = 0;
    await open();
    const state = preview.state();
    assert.equal(state.kind, 'ready');
    assert.deepEqual(state.request.info, {
      name: '浅 v2.mp4',
      mimeType: 'video/quicktime',
      bytes: movie.length,
    });
    assert.deepEqual(Buffer.from(await (await fetch(state.url)).arrayBuffer()), movie);
    for (const call of calls) {
      assert.equal(call.root, 'root');
      assert.equal(call.sessionId, 'chat');
      assert.equal(call.generation, 1);
      assert.deepEqual(call.path, { bytesBase64: Buffer.from(path).toString('base64') });
      assert.equal(
        call.expectedVersion,
        call.offset ? 'sha256:' + String(value).repeat(64) : undefined,
      );
    }
    preview.close();
  }
});

test('retry publishes the current workspace file metadata after replacement', async (t) => {
  let mimeType = 'image/png';
  let bytes = 79;
  const { preview, transition } = chat(t, 0, undefined, async () => ({
    version: 'sha256:' + crypto.createHash('sha256').update(Buffer.alloc(bytes)).digest('hex'),
    mimeType,
    totalBytes: bytes,
    dataBase64: Buffer.alloc(bytes).toString('base64'),
  }));
  await preview.open({
    location: { kind: 'remote', source: { kind: 'workspace', path: 'reports/latest' } },
  });
  assert.equal(preview.state().kind, 'ready');
  const reconnect = () => transition({ refresh() {} }, false);
  const displayError = () => preview.displayFailed(preview.state().url, 'decode failed');
  for (const [fail, type, size] of [
    [reconnect, 'application/pdf', 6644],
    [reconnect, 'image/png', 79],
    [displayError, 'image/png', 178],
    [displayError, 'application/pdf', 6644],
  ]) {
    fail();
    mimeType = type;
    bytes = size;
    preview.retry();
    await setImmediate();
    const state = preview.state();
    assert.equal(state.kind, 'ready');
    assert.deepEqual(state.request.info, { name: 'latest', mimeType, bytes });
  }
});

test('reply gallery selects the exact session and only requests worker pages on navigation', async (t) => {
  const owners = [];
  const { preview, replyGallery } = chat(t, 5, (_, owner) => owners.push(owner));
  const local = { kind: 'artifact', id: 'shot' };
  const worker = { ...local, sessionId: 'worker' };
  const other = { ...local, sessionId: 'other' };
  const sources = [worker, local, other];
  assert.equal(replyGallery([local], local).gallery, undefined);
  assert.equal(replyGallery(sources, { ...other }).gallery.index, 2);
  await preview.open(replyGallery(sources, { ...local }));
  const parent = preview.state().url;
  assert.equal(preview.state().request.gallery.index, 1);
  assert.equal(preview.cachedImage(0), undefined);
  assert.equal(preview.cachedImage(2), undefined);
  assert.deepEqual(owners, ['chat']);
  preview.goTo(2);
  await setImmediate();
  assert.equal(preview.cachedImage(1), parent);
  assert.notEqual(preview.state().url, parent);
  assert.equal(preview.replyImage(), undefined);
  preview.goTo(1);
  assert.equal(preview.state().url, parent);
  assert.equal(preview.replyImage().artifactId, 'shot');
  assert.deepEqual(owners, ['chat', 'other']);
});

test('workspace thumbnails share a pinned read with a tap and revalidate on remount', async (t) => {
  const source = { kind: 'workspace', path: 'images/screen.png' };
  const calls = [];
  let version = 'sha256:' + 'a'.repeat(64);
  const { preview, mount, replyGallery } = chat(t, 1, undefined, async (root, epoch, input) => {
    calls.push([input.offset, input.expectedVersion]);
    assert.equal(input.sessionId, 'chat');
    assert.equal(Buffer.from(input.path.bytesBase64, 'base64').toString(), source.path);
    return { version, mimeType: 'image/png', totalBytes: 2, dataBase64: 'QQ==' };
  });
  const row = mount(source);
  const single = replyGallery([source], source);
  await preview.open(single);
  await setImmediate();
  const original = preview.state().url;
  assert.equal(row.image().url, original);
  assert.deepEqual(calls, [
    [0, undefined],
    [1, version],
  ]);
  row.unmount();
  version = 'sha256:' + 'b'.repeat(64);
  const again = mount(source);
  await setImmediate();
  assert.ok(resolveObjectURL(original));
  preview.close();
  await setImmediate();
  assert.notEqual(again.image().url, original);
  assert.equal(resolveObjectURL(original), undefined);
  const replacement = again.image().url;
  await preview.open(single);
  assert.equal(preview.state().url, replacement);
  assert.deepEqual(calls.slice(2), [
    [0, undefined],
    [1, version],
    [0, undefined],
  ]);
  again.unmount();
});

test('invalid workspace thumbnails cannot replace a preview or trap a gallery on a failed page', async (t) => {
  const local = { kind: 'artifact', id: 'shot' };
  const file = { kind: 'workspace', path: 'shot' };
  let mimeType = 'application/pdf';
  let totalBytes = 100;
  const calls = [];
  const { preview, mount, replyGallery } = chat(t, 5, undefined, async (_, __, input) => {
    calls.push(input.limit);
    return { version: 'sha256:' + 'f'.repeat(64), mimeType, totalBytes, dataBase64: 'QQ==' };
  });
  await preview.open(replyGallery([local, file], local));
  const original = preview.state();
  const row = mount(file);
  await setImmediate();
  assert.equal(row.image(), undefined);
  assert.equal(preview.state(), original);
  mimeType = 'image/png';
  totalBytes = 100 * 1024 * 1024;
  preview.goTo(1);
  await setImmediate();
  assert.equal(preview.state().kind, 'failed');
  assert.equal(preview.cachedImage(0), original.url);
  preview.goTo(0);
  assert.equal(preview.state().url, original.url);
  preview.goTo(1);
  await setImmediate();
  assert.deepEqual(calls, [1, 1, 1]);
  totalBytes = 1;
  preview.retry();
  await setImmediate();
  assert.equal(preview.state().kind, 'ready');
  assert.equal(row.image().url, preview.state().url);
  assert.equal(preview.replyImage(), undefined);
  row.unmount();
});

test('worker images wait for a tap and page and cache separately from local images', async (t) => {
  const owners = [];
  const { preview } = chat(t, 32769, (page, sessionId) => {
    assert.deepEqual(page.source, { kind: 'artifact', id: 'shot' });
    owners.push(sessionId);
  });
  const source = { kind: 'artifact', id: 'shot', sessionId: 'worker' };
  preview.inlineImage(() => source);
  assert.deepEqual(owners, []);
  await preview.open({ location: { kind: 'remote', source } });
  assert.equal(preview.state().kind, 'ready');
  assert.equal(preview.replyImage(), undefined);
  const worker = preview.state().url;
  await preview.open(request('shot'));
  assert.equal(preview.state().kind, 'ready');
  assert.notEqual(preview.state().url, worker);
  await preview.open({ location: { kind: 'remote', source } });
  assert.equal(preview.state().url, worker);
  assert.deepEqual(owners, ['worker', 'worker', 'chat', 'chat']);
});

test('rows and a tap share one verified paged read across recycling', async (t) => {
  const gate = Promise.withResolvers();
  const { preview, mount, reads, data } = chat(t, 65537, () => gate.promise);
  const first = mount('shot');
  const second = mount('shot');
  const opened = preview.open(request('shot'));
  first.unmount();
  gate.resolve();
  await opened;
  assert.equal(first.image(), undefined);
  const url = second.image().url;
  assert.equal(preview.state().url, url);
  second.unmount();
  assert.deepEqual(Buffer.from(await preview.replyImage().blob.arrayBuffer()), data);
  preview.close();
  const again = mount('shot');
  await setImmediate();
  assert.equal(again.image().url, url);
  assert.deepEqual(reads, [
    ['shot', 0],
    ['shot', 32768],
    ['shot', 65536],
  ]);
});

test('a full cache defers a mounted row until the last owner releases the bytes', async (t) => {
  const { preview, mount, reads } = chat(t, 25 * 1024 * 1024);
  const first = mount('first');
  const waiting = mount('waiting');
  await preview.open(request('first'));
  await setImmediate();
  const url = first.image().url;
  assert.equal(waiting.image(), undefined);
  first.unmount();
  await setImmediate();
  assert.equal(preview.state().url, url);
  assert.equal(waiting.image(), undefined);
  assert.ok(reads.every(([id, offset]) => id === 'first' || offset === 0));
  preview.close();
  await setImmediate();
  assert.ok(waiting.image());
  await assert.rejects(fetch(url));
});

test('a corrupt final page cannot populate either the row or preview cache', async (t) => {
  const warn = t.mock.method(console, 'warn', () => {});
  const { preview, mount, reads } = chat(t, 32769, (page) => {
    if (page.offset) page.data = 'AA==';
  });
  const row = mount('bad');
  await preview.open(request('bad'));
  assert.match(warn.mock.calls[0].arguments[1].message, /digest mismatch/);
  assert.equal(preview.state().kind, 'failed');
  assert.equal(preview.replyImage(), undefined);
  assert.equal(row.image(), undefined);
  assert.deepEqual(reads, [
    ['bad', 0],
    ['bad', 32768],
  ]);
});

for (const rowFirst of [true, false]) {
  const order = rowFirst ? 'row first' : 'chat first';
  test(`reconnecting discards late pages without replacing the new preview (${order})`, async (t) => {
    const gate = Promise.withResolvers();
    let count = 0;
    const { preview, mount, transition, reads } = chat(t, 32769, () => {
      if (++count === 1) return gate.promise;
    });
    const row = mount('shot');
    const stale = preview.open(request('shot'));
    transition(row, rowFirst);
    await setImmediate();
    const url = row.image().url;
    await preview.open(request('shot'));
    gate.resolve();
    await stale;
    assert.equal(row.image().url, url);
    assert.equal(preview.state().url, url);
    assert.equal(preview.replyImage().generation, 2);
    assert.equal(reads.length, 3);
  });

  test(`a cached row reloads on reconnect and reactivation (${order})`, async (t) => {
    const { preview, mount, transition, reads } = chat(t, 1);
    const row = mount('shot');
    await setImmediate();
    const original = row.image().url;
    transition(row, rowFirst);
    await setImmediate();
    const fresh = row.image().url;
    assert.notEqual(fresh, original);
    await assert.rejects(fetch(original));
    await preview.open(request('shot'));
    assert.equal(preview.state().url, fresh);
    transition(row, rowFirst, false);
    await setImmediate();
    assert.equal(row.image(), undefined);
    assert.equal(preview.state(), null);
    await assert.rejects(fetch(fresh));
    assert.equal(reads.length, 2);
    transition(row, rowFirst, true);
    await setImmediate();
    assert.notEqual(row.image().url, fresh);
    assert.equal(reads.length, 3);
  });
}

test('a tap can displace a mounted thumbnail and unmount wakes it again', async (t) => {
  const { preview, mount } = chat(t, 25 * 1024 * 1024);
  const first = mount('first');
  await setImmediate();
  assert.ok(first.image());
  const other = mount('other');
  await preview.open(request('other'));
  assert.equal(first.image(), undefined);
  assert.equal(other.image().url, preview.state().url);
  preview.close();
  other.unmount();
  await setImmediate();
  assert.ok(first.image());
});

test('recycling during a suspended Host call drops obsolete rows instead of queuing more reads', async (t) => {
  const gate = Promise.withResolvers();
  const { mount, reads } = chat(t, 32769, () => gate.promise);
  mount('old').unmount();
  mount('skipped').unmount();
  const visible = mount('visible');
  assert.deepEqual(reads, [['old', 0]]);
  gate.resolve();
  await setImmediate();
  assert.ok(visible.image());
  assert.deepEqual(reads, [
    ['old', 0],
    ['visible', 0],
    ['visible', 32768],
  ]);
});

function attachmentDraft({ upload, pickMedia, pickFiles, showToast }) {
  const source = new URL('./attachments.ts', file);
  const { code } = transformSync(readFileSync(source, 'utf8'), { loader: 'ts', format: 'cjs' });
  const modules = {
    './attachmentPolicy': policy,
    nsh: {
      signal,
      computed: (fn) => fn,
      batch: (fn) => fn(),
      host: { on() {} },
      lifecycle: () => 'active',
      cleanup() {},
      effect: (fn) => fn(),
      reduceMotion: () => true,
      Picker: { pickFiles },
    },
    'maka/host': {
      iosAttachments: {
        scanAvailable: async () => false,
        pickMedia,
        upload,
      },
    },
    '../locale': { tr: (s) => s },
    './hostPool': { showToast },
    './documentPreview': documents,
  };
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require'])(mod, (name) => modules[name]);
  const { createAttachmentComposer, takeAttachmentSnapshot, conversationKey } = mod.exports;
  const composer = createAttachmentComposer(
    'host',
    'chat',
    () => true,
    () => 1,
    () => false,
    () => undefined,
  );
  const snapshot = () => takeAttachmentSnapshot(conversationKey('host', 'chat'));
  return { composer, snapshot };
}

test('pasted files share attachment review, batch limits and upload', async (t) => {
  const showToast = t.mock.fn();
  const upload = t.mock.fn(async (_root, _generation, sessionId, _attempt, name, url) => {
    const blob = await (await fetch(url)).blob();
    return {
      kind: 'uploaded',
      attachment: { id: name, name, mimeType: blob.type, bytes: blob.size, sessionId },
    };
  });
  const { composer, snapshot } = attachmentDraft({ upload, showToast });
  const target = composer.dropTarget(() => true);
  const image = new File(['png'], 'image.png', { type: 'image/png' });
  const pdf = new File(['document'], 'report.pdf', { type: 'application/pdf' });
  const text = { text: 'hello', files: [], tooLarge: [], uris: [] };
  target.paste(text);
  assert.equal(target.review(), null);
  assert.equal(showToast.mock.callCount(), 0);
  target.paste({ ...text, files: [image], tooLarge: [{ name: 'large.pdf' }] });
  assert.equal(showToast.mock.calls[0].arguments[0], '{name} exceeds 16 MiB');
  assert.equal(target.review(), null);
  target.paste({ ...text, files: [image, pdf] });
  assert.equal(upload.mock.callCount(), 0);
  target.review().confirm();
  await Promise.all(upload.mock.calls.map((call) => call.result));
  assert.deepEqual(snapshot(), [
    { id: image.name, name: image.name, mimeType: image.type, bytes: image.size },
    { id: pdf.name, name: pdf.name, mimeType: pdf.type, bytes: pdf.size },
  ]);
  target.paste({ ...text, files: [image, pdf, image] });
  assert.equal(showToast.mock.calls[1].arguments[0], 'Remaining attachment slots: {count}');
  assert.equal(target.review(), null);
  for (const item of composer.items()) composer.remove(item.key);
});

test('a rejected movie blocks the draft until replaced by an uploaded video', async (t) => {
  const clip = new Blob(['encoded movie'], { type: 'video/mp4' });
  const encoded = Promise.withResolvers();
  const media = {
    name: 'ScreenRecording_01-02-2026 12-34-56_1.mp4',
    video: true,
    load: async () => ({ duration: 3, thumbnail: null }),
    encode: async () => {
      throw Object.assign(new Error('too large'), { code: 'too_large' });
    },
    dispose: t.mock.fn(),
  };
  const picks = [media, { ...media, encode: () => encoded.promise }];
  const uploaded = { id: 'movie-id', name: media.name, mimeType: clip.type, bytes: clip.size };
  const image = new File(['png'], '3.png', { type: 'image/png' });
  const photo = { id: 'photo-id', name: image.name, mimeType: image.type, bytes: image.size };
  const upload = t.mock.fn(async (_root, _generation, sessionId, _attempt, name, url) => {
    const record = name === image.name ? photo : uploaded;
    assert.equal(name, record.name);
    assert.equal(await (await fetch(url)).text(), record === photo ? 'png' : 'encoded movie');
    return { kind: 'uploaded', attachment: { ...record, sessionId } };
  });
  const { composer, snapshot } = attachmentDraft({
    upload,
    pickMedia: async () => [picks.shift()],
    pickFiles: async () => [
      {
        file: null,
        name: 'clip.mov',
        type: 'video/quicktime',
        size: 17 * 1024 ** 2,
        status: 'tooLarge',
      },
      { name: image.name, type: image.type, size: image.size, file: image, status: 'read' },
    ],
  });
  await composer.pick('files');
  await upload.mock.calls[0].result;
  assert.equal(snapshot(), null);
  assert.equal(composer.items()[0].reason, 'too_large');
  composer.remove(composer.items()[0].key);
  assert.deepEqual(snapshot(), [photo]);

  await composer.pick('photos');
  await setImmediate();
  assert.equal(snapshot(), null);
  assert.equal(composer.items()[1].reason, 'too_large');
  assert.equal(media.dispose.mock.callCount(), 1);
  assert.equal(upload.mock.callCount(), 1);
  const key = composer.items()[1].key;
  composer.recover(key);
  await setImmediate();
  assert.equal(snapshot(), null);
  encoded.resolve(clip);
  await setImmediate();
  await upload.mock.calls[1].result;
  assert.deepEqual(snapshot(), [photo, uploaded]);
  composer.remove(key);
  composer.remove(composer.items()[0].key);
});
