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
import crypto from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { compileFunction } from 'node:vm';
import { transformSync } from 'esbuild';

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

function quickLookPreview(t, markup) {
  const modal = new URL('../screens/chats/AttachmentPreviewModal.tsx', file);
  const { code } = transformSync(readFileSync(modal, 'utf8'), { loader: 'tsx', format: 'cjs' });
  const pending = Promise.withResolvers();
  const dispose = t.mock.fn();
  const warn = t.mock.fn();
  let unmount;
  const modules = {
    nsh: {
      signal,
      effect: (fn) => fn(),
      cleanup: (fn) => {
        unmount = fn;
      },
    },
  };
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require', 'console'])(mod, (name) => modules[name], { warn });
  const { action, quickLook } = mod.exports.createPreviewActions(
    () => 'blob:report',
    () => ({ present: () => pending.promise, dispose }),
    markup,
  );
  return { pending, action, quickLook, unmount, dispose, warn };
}

test('Quick Look ignores a rejection after unmount', async (t) => {
  const { pending, action, quickLook, unmount, dispose, warn } = quickLookPreview(
    t,
    () => undefined,
  );
  const presenting = quickLook('blob:report');
  assert.equal(action(), 'preview');
  unmount();
  assert.equal(dispose.mock.callCount(), 1);
  const changes = t.mock.method(action, 'set');
  pending.reject(new Error('Could not present Quick Look'));
  await presenting;
  assert.equal(warn.mock.callCount(), 0);
  assert.equal(changes.mock.callCount(), 0);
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
    './chat': {},
    './attachments': { isPreviewableImage: (mime) => mime === 'image/png' },
    '../bridge': {
      attachmentRange,
      async hostQuery(endpoint, method, { source, offset }, rootId, generation) {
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
        await intercept?.(page);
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
    const image = preview.inlineImage(() => id);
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
  return { preview, mount, reads, data, transition };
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
    nsh: {
      signal,
      computed: (fn) => fn,
      batch: (fn) => fn(),
      host: { on() {} },
      lifecycle: () => 'active',
      cleanup() {},
      effect: (fn) => fn(),
      reduceMotion: () => true,
    },
    'maka/host': {
      iosAttachments: {
        scanAvailable: async () => false,
        pickMedia,
        pickFiles,
        upload,
      },
    },
    '../locale': { tr: (s) => s },
    './hostPool': { showToast },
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
  const files = Array.from({ length: 5 }, (_, i) => new File(['text'], i + '.txt'));
  target.paste({ ...text, files });
  assert.equal(target.review().entries.length, files.length);
  target.review().confirm();
  target.enter({ mimeTypes: files.map((file) => file.type) });
  assert.equal(target.hovering(), true);
  target.receive({ files: files.map((file) => ({ file, name: file.name, status: 'read' })) });
  target.review().confirm();
  await Promise.all(upload.mock.calls.map((call) => call.result));
  assert.deepEqual(
    snapshot().map(({ name }) => name),
    [image, pdf, ...files, ...files].map((file) => file.name),
  );
  assert.equal(composer.canPick(), true);
  assert.equal(showToast.mock.callCount(), 1);
  const large = new File([new Uint8Array(16 * 1024 ** 2)], 'large.pdf');
  target.paste({ ...text, files: [large, large, large, large] });
  assert.equal(target.review(), null);
  assert.match(showToast.mock.calls[1].arguments[0], /memory/);
  assert.equal(snapshot().length, 12);
  for (const item of composer.items()) composer.remove(item.key);
});

test('file and photo picks append every item beyond four in selection order', async () => {
  const files = Array.from(
    { length: 6 },
    (_, i) => new File(['img'], i + '.jpg', { type: 'image/jpeg' }),
  );
  const { composer, snapshot } = attachmentDraft({
    pickFiles: async (limit) => files.slice(0, limit),
    pickMedia: async (_, limit) =>
      files.slice(0, limit).map((file) => ({
        video: false,
        name: file.name,
        load: async () => ({ name: file.name }),
        photo: () => file,
        dispose() {},
      })),
    upload: async (_, __, sessionId, id, name) => ({
      kind: 'uploaded',
      attachment: { sessionId, id, name, mimeType: 'image/jpeg', bytes: 3 },
    }),
  });
  await composer.pick('files');
  await composer.pick('photos');
  await setImmediate();
  assert.deepEqual(
    snapshot().map(({ name }) => name),
    [...files, ...files].map((file) => file.name),
  );
  for (const item of composer.items()) composer.remove(item.key);
});

test('Markup adds a separate copy to the opening draft only after save', async (t) => {
  const upload = t.mock.fn(async (root, generation, sessionId, _, name, url) => {
    const blob = await (await fetch(url)).blob();
    return {
      kind: 'uploaded',
      attachment: { sessionId, name, id: await blob.text(), mimeType: blob.type, bytes: blob.size },
    };
  });
  const { composer } = attachmentDraft({ upload });
  const owner = { rootId: 'host', sessionId: 'chat', generation: 1 };
  const add = (blob, target = owner) =>
    composer.addDraftImage({ ...target, name: blob.name, blob });
  const original = new File(['original'], 'Screenshot.png', { type: 'image/png' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  assert.equal(add(original), true);
  assert.equal(add(copy, { ...owner, sessionId: 'other' }), false);
  assert.equal(add(copy, { ...owner, generation: 2 }), false);
  for (const outcome of ['cancel', 'failed', 'disposed', 'saved']) {
    let target = add;
    const preview = quickLookPreview(t, () => target);
    const editing = preview.quickLook('blob:report');
    target = () => assert.fail('must not use the newly selected draft');
    if (outcome === 'disposed') preview.unmount();
    assert.equal(upload.mock.callCount(), 1);
    if (outcome === 'failed') preview.pending.reject(new Error('Invalid Markup image'));
    else preview.pending.resolve(outcome === 'cancel' ? null : copy);
    await editing;
    if (outcome === 'failed') assert.equal(preview.action(), 'previewFailed');
  }
  assert.equal(upload.mock.callCount(), 2);
  assert.deepEqual(upload.mock.calls[1].arguments.slice(0, 3), ['host', 1, 'chat']);
  await Promise.all(upload.mock.calls.map((call) => call.result));
  assert.deepEqual(
    composer.items().map((item) => [item.info.id, item.info.mimeType]),
    [
      ['original', 'image/png'],
      ['edited', 'image/jpeg'],
    ],
  );
  for (const item of composer.items()) composer.remove(item.key);
});

test('Markup checks resident bytes at save and frees space when an image is removed', async (t) => {
  const upload = t.mock.fn(async (_, __, sessionId, id, name) => ({
    kind: 'uploaded',
    attachment: { sessionId, id, name, mimeType: 'image/jpeg', bytes: sizes.get(name) },
  }));
  const { composer, snapshot } = attachmentDraft({ upload });
  const owner = { rootId: 'host', sessionId: 'chat', generation: 1 };
  const sizes = new Map();
  const add = (blob) => {
    sizes.set(blob.name, blob.size);
    return composer.addDraftImage({ ...owner, blob, name: blob.name });
  };
  const full = new File([new Uint8Array(16 * 1024 ** 2)], 'original.jpg', { type: 'image/jpeg' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  for (let i = 0; i < 3; i++) assert.equal(add(full), true);
  const preview = quickLookPreview(t, () => add);
  const editing = preview.quickLook('blob:report');
  assert.equal(add(full), true);
  preview.pending.resolve(copy);
  await editing;
  assert.equal(preview.action(), 'previewFailed');
  assert.equal(upload.mock.callCount(), 4);
  assert.equal(snapshot().length, 4);
  composer.remove(composer.items()[0].key);
  assert.equal(add(copy), true);
  assert.equal(add(copy), true);
  await Promise.all(upload.mock.calls.map((call) => call.result));
  assert.deepEqual(
    snapshot().map((item) => item.name),
    [full.name, full.name, full.name, copy.name, copy.name],
  );
  for (const item of composer.items()) composer.remove(item.key);
});

test('large Files uploads retry the same snapshot and release it on removal', async (t) => {
  const file = {
    name: 'large.bin',
    mime: 'application/octet-stream',
    size: 80 * 1024 ** 2,
    dispose: t.mock.fn(),
  };
  const record = { id: 'large', name: file.name, mimeType: file.mime, bytes: file.size };
  const upload = t.mock.fn(async (_root, _generation, sessionId, _attempt, name, source) => {
    assert.equal(source, file);
    assert.equal(name, file.name);
    return { kind: 'uploaded', attachment: { ...record, sessionId } };
  });
  upload.mock.mockImplementationOnce(async () => ({ kind: 'not_submitted' }));
  const { composer, snapshot } = attachmentDraft({ upload, pickFiles: async () => [file] });
  await composer.pick('files');
  await upload.mock.calls[0].result;
  assert.equal(upload.mock.calls[0].arguments[5], file);
  assert.equal(snapshot(), null);
  const [item] = composer.items();
  assert.equal(item.action, 'retry');
  assert.equal(file.dispose.mock.callCount(), 0);
  composer.recover(item.key);
  await upload.mock.calls[1].result;
  assert.deepEqual(snapshot(), [record]);
  composer.remove(item.key);
  assert.equal(file.dispose.mock.callCount(), 1);
});

test('staged uploads do not consume the draft Blob budget and late exports are released', async (t) => {
  const image = new File(['img'], 'small.jpg', { type: 'image/jpeg' });
  const movie = { mime: 'video/mp4', size: 80 * 1024 ** 2, dispose: t.mock.fn() };
  const pending = Promise.withResolvers();
  const pickFiles = t.mock.fn(async () => []);
  const media = () => ({
    video: true,
    name: 'clip.mp4',
    load: async () => ({ duration: 1, thumbnail: null }),
    encode: () => pending.promise,
    dispose: t.mock.fn(),
  });
  const upload = t.mock.fn(async (_, __, sessionId, id, name, source) => ({
    kind: 'uploaded',
    attachment: {
      sessionId,
      id,
      name,
      mimeType: typeof source === 'string' ? image.type : source.mime,
      bytes: typeof source === 'string' ? image.size : source.size,
    },
  }));
  pickFiles.mock.mockImplementationOnce(async () => [{ ...movie, name: 'first.mp4' }]);
  const { composer } = attachmentDraft({ upload, pickFiles, pickMedia: async () => [media()] });
  await composer.pick('files');
  assert.equal(
    composer.addDraftImage({
      rootId: 'host',
      sessionId: 'chat',
      generation: 1,
      name: image.name,
      blob: image,
    }),
    true,
  );
  await composer.pick('files');
  assert.equal(pickFiles.mock.calls[1].arguments[1], 64 * 1024 ** 2 - image.size);
  await composer.pick('photos');
  await setImmediate();
  const removed = composer.items().at(-1);
  assert.equal(removed.kind, 'preparing');
  composer.remove(removed.key);
  const late = { ...movie, dispose: t.mock.fn() };
  pending.resolve(late);
  await setImmediate();
  assert.equal(late.dispose.mock.callCount(), 1);
  assert.equal(upload.mock.callCount(), 2);
  for (const item of composer.items()) composer.remove(item.key);
  assert.equal(movie.dispose.mock.callCount(), 1);
});

test('a rejected movie blocks the draft until replaced by an uploaded video', async (t) => {
  const clip = { mime: 'video/mp4', size: 80 * 1024 ** 2, dispose: t.mock.fn() };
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
  const uploaded = { id: 'movie-id', name: media.name, mimeType: clip.mime, bytes: clip.size };
  const image = new File(['png'], '3.png', { type: 'image/png' });
  const photo = { id: 'photo-id', name: image.name, mimeType: image.type, bytes: image.size };
  const upload = t.mock.fn(async (_root, _generation, sessionId, _attempt, name, url) => {
    const record = name === image.name ? photo : uploaded;
    assert.equal(name, record.name);
    if (record === photo) assert.equal(await (await fetch(url)).text(), 'png');
    else assert.equal(url, clip);
    return { kind: 'uploaded', attachment: { ...record, sessionId } };
  });
  const { composer, snapshot } = attachmentDraft({
    upload,
    pickMedia: async () => [picks.shift()],
    pickFiles: async () => [image],
  });
  await composer.pick('files');
  await upload.mock.calls[0].result;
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
  assert.equal(clip.dispose.mock.callCount(), 1);
  composer.remove(composer.items()[0].key);
});
