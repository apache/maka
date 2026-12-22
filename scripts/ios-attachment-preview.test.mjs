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
import { resolveObjectURL } from 'node:buffer';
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

function documentPreview(t, mimeType = 'application/pdf', kind = 'ready') {
  const modal = new URL('../screens/chats/AttachmentPreviewModal.tsx', file);
  const { code } = transformSync(readFileSync(modal, 'utf8'), { loader: 'tsx', format: 'cjs' });
  const pending = Promise.withResolvers();
  const dispose = t.mock.fn();
  const present = t.mock.fn(() => pending.promise);
  const open = t.mock.fn((mime) => (mime === 'application/pdf' ? { present, dispose } : null));
  const close = t.mock.fn();
  const warn = t.mock.fn();
  const request = { info: { mimeType, name: 'Report.pdf' } };
  const state = signal({ request, kind, url: kind === 'ready' ? 'blob:report' : undefined });
  let refresh;
  let unmount;
  const modules = {
    'maka/host': { iosAttachments: { documentPreview: open } },
    '../../state/attachments': {
      isPreviewableImage: (mime) => mime === 'image/png',
      isVideo: (mime) => mime === 'video/mp4',
    },
    nsh: {
      signal,
      effect: (fn) => {
        refresh = fn;
        fn();
      },
      cleanup: (fn) => {
        unmount = fn;
      },
    },
  };
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require', 'console'])(mod, (name) => modules[name], { warn });
  const actions = mod.exports.createPreviewActions({ state, close });
  const ready = () => {
    unmount();
    state.set({ request, kind: 'ready', url: 'blob:verified' });
    refresh();
  };
  return { ...actions, pending, present, dispose, open, close, warn, unmount, ready };
}

test('Quick Look opens once on a ready blob and dismissal closes the preview', async (t) => {
  const preview = documentPreview(t);
  assert.equal(preview.route(), 'native');
  assert.deepEqual(
    preview.present.mock.calls.map((call) => call.arguments),
    [['blob:report']],
  );
  assert.equal(preview.close.mock.callCount(), 0);
  preview.pending.resolve();
  await setImmediate();
  assert.equal(preview.close.mock.callCount(), 1);
});

test('Quick Look waits for the verified remote blob and exposes presentation failure', async (t) => {
  const preview = documentPreview(t, 'application/pdf', 'loading');
  assert.equal(preview.route(), 'download');
  assert.equal(preview.present.mock.callCount(), 0);
  preview.ready();
  assert.deepEqual(
    preview.present.mock.calls.map((call) => call.arguments),
    [['blob:verified']],
  );
  preview.pending.reject(new Error('Could not present Quick Look'));
  await setImmediate();
  assert.equal(preview.route(), 'viewer');
  assert.equal(preview.action(), 'previewFailed');
  assert.equal(preview.sharing(), false);
  assert.equal(preview.close.mock.callCount(), 0);
});

test('unsupported documents and media keep the attachment viewer', (t) => {
  for (const mime of ['text/html', 'video/mp4', 'image/png']) {
    const preview = documentPreview(t, mime);
    assert.equal(preview.route(), 'viewer');
    assert.equal(preview.open.mock.callCount(), mime === 'text/html' ? 1 : 0);
    assert.equal(preview.present.mock.callCount(), 0);
  }
});

test('Quick Look ignores a rejection after unmount', async (t) => {
  const { action, unmount, dispose, pending, warn } = documentPreview(t);
  assert.equal(action(), 'preview');
  unmount();
  assert.equal(dispose.mock.callCount(), 1);
  const changes = t.mock.method(action, 'set');
  pending.reject(new Error('Could not present Quick Look'));
  await setImmediate();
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
    './chat': { historyAddressKey: JSON.stringify },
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

test('Quick Look requests only the selected same-message document and discards stale reads', async (t) => {
  const pending = Promise.withResolvers();
  const calls = [];
  const data = Buffer.from('pdf');
  const info = { mimeType: 'application/pdf', name: 'duplicate.pdf', bytes: data.length };
  const source = { kind: 'room', messageId: 'message', attachmentIndex: 2 };
  const { preview, transition, mount } = chat(t, 3, undefined, async (root, epoch, input) => {
    assert.deepEqual([root, epoch, input.sessionId], ['root', 1, 'chat']);
    calls.push(input.path.attachment);
    if (calls.length === 2) await pending.promise;
    return {
      dataBase64: data.toString('base64'),
      totalBytes: data.length,
      mimeType: info.mimeType,
      version: 'sha256:' + crypto.createHash('sha256').update(data).digest('hex'),
    };
  });
  await preview.open({
    info,
    location: { kind: 'remote', source },
    messageItems: [info, { ...info, mimeType: 'text/html' }, info, info],
  });
  const supplied = [];
  const gallery = preview.documentGallery(
    (mime) => mime === info.mimeType,
    async (index, url) => supplied.push([index, url]),
  );
  assert.deepEqual([gallery.index, gallery.count], [1, 3]);
  assert.deepEqual(calls, [source]);
  gallery.request(0);
  gallery.request(2);
  assert.equal(calls.length, 2);
  pending.resolve();
  await setImmediate();
  assert.deepEqual(calls, [
    source,
    { ...source, attachmentIndex: 0 },
    { ...source, attachmentIndex: 3 },
  ]);
  assert.deepEqual(
    supplied.map(([index]) => index),
    [2],
  );
  assert.equal(resolveObjectURL(supplied[0][1]), undefined);
  gallery.request(0);
  transition(mount('other'), false);
  await setImmediate();
  assert.equal(supplied.length, 1);
  gallery.dispose();
  gallery.request(2);
  assert.equal(calls.length, 4);
});

test('a failed sibling retries its original history address and fence', async (t) => {
  const data = Buffer.from('text');
  const info = { mimeType: 'text/plain', name: 'notes.txt', bytes: data.length };
  const source = {
    kind: 'history',
    position: { kind: 'live', sequence: 3, fact: 5, itemIndex: 1 },
    through: 12,
    attachmentIndex: 0,
  };
  const reads = [];
  const { preview } = chat(t, data.length, undefined, async (_, __, input) => {
    reads.push(input.path.attachment);
    return {
      dataBase64: data.toString('base64'),
      totalBytes: data.length,
      mimeType: info.mimeType,
      version:
        'sha256:' +
        crypto
          .createHash('sha256')
          .update(reads.length === 2 ? 'bad' : data)
          .digest('hex'),
    };
  });
  t.mock.method(console, 'warn', () => {});
  await preview.open({ info, location: { kind: 'remote', source }, messageItems: [info, info] });
  const supply = t.mock.fn();
  const gallery = preview.documentGallery(() => true, supply);
  gallery.request(1);
  await setImmediate();
  assert.equal(supply.mock.callCount(), 0);
  assert.equal(preview.state().kind, 'failed');
  gallery.dispose();
  preview.retry();
  await setImmediate();
  const sibling = { ...source, attachmentIndex: 1 };
  assert.deepEqual(reads, [source, sibling, sibling]);
  assert.equal(preview.documentGallery(() => true, supply).index, 1);
});

test('chat links keep workspace files in the source session and web links in the browser', async (t) => {
  const pool = new URL('./hostPool.ts', file);
  const { code } = transformSync(readFileSync(pool, 'utf8'), { loader: 'ts', format: 'cjs' });
  const web = [];
  const mod = { exports: {} };
  const modules = {
    nsh: { signal, computed: (fn) => fn, openUrl: (url) => web.push(url) },
    '../locale': { tr: (key) => key },
  };
  compileFunction(code, ['module', 'require'])(mod, (name) => modules[name]);
  const { openChatLink, currentDeepLink, dismissToast } = mod.exports;
  t.after(dismissToast);
  const files = [];
  const open = (url) => openChatLink(url, 'root', (path) => files.push(path));
  open('ios-send-motion-v2-light.mp4');
  open('./clips/%E6%B5%85%20v2.mp4?download=1#t=4');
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
  assert.deepEqual(files, ['ios-send-motion-v2-light.mp4', 'clips/浅 v2.mp4']);
  assert.deepEqual(web, ['https://example.org/movie.mp4']);
  assert.equal(currentDeepLink().rootId, 'root');
  assert.equal(currentDeepLink().sessionId, 'other');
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

test('menu reads only verified local bytes and drops stale actions on reconnect', async (t) => {
  const { preview, mount, reads, transition } = chat(t, 12);
  const source = { kind: 'uploaded', id: 'doc' };
  const info = { name: 'shot.png', bytes: 12, mimeType: 'image/png' };
  assert.equal(preview.cachedUrl(info, source), undefined);
  assert.deepEqual(reads, []);
  await preview.open({ location: { kind: 'remote', source }, info });
  const url = preview.state().url;
  preview.close();
  assert.equal(preview.cachedUrl(info, source), url);
  assert.equal(preview.cachedUrl({ ...info, bytes: 13 }, source), undefined);
  const row = mount('art');
  await setImmediate();
  const image = row.image().url;
  assert.equal(preview.cachedReplyImage('art', image).blob.size, 12);
  assert.equal(preview.cachedReplyImage('art', url), undefined);
  assert.equal(preview.state(), null);
  assert.equal(reads.length, 2);
  transition(row, false);
  assert.equal(preview.cachedReplyImage('art', image), undefined);
  assert.equal(preview.cachedUrl(info, source), undefined);
  row.unmount();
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

test('a rejected movie blocks the draft until replaced by an uploaded video', async (t) => {
  const source = new URL('./attachments.ts', file);
  const { code } = transformSync(readFileSync(source, 'utf8'), { loader: 'ts', format: 'cjs' });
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
  const modules = {
    nsh: {
      signal,
      host: { on() {} },
      lifecycle: () => 'active',
      cleanup() {},
      effect: (fn) => fn(),
      reduceMotion: () => true,
      Picker: {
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
      },
    },
    'maka/host': {
      iosAttachments: {
        scanAvailable: async () => false,
        pickMedia: async () => [picks.shift()],
        upload,
      },
    },
    '../locale': { tr: (s) => s },
    './hostPool': { showToast() {} },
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
