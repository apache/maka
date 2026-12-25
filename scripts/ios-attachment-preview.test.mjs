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
import {
  localFile,
  releaseLocal,
  takeExport,
  uploadSource,
} from '../products/maka/ios-shell/app/state/attachmentFiles.ts';
import { openSync, readSync, closeSync, writeFileSync, truncateSync } from 'node:fs';
import * as intake from '../products/maka/ios-shell/app/state/attachmentIntake.ts';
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

const MiB = 1024 ** 2;

function uploaded(entry, id) {
  const attachment = { ...entry.info, sessionId: 'chat', id };
  return intake.settleUpload(
    { ...entry, kind: 'uploading', attempt: id, phase: 'confirming' },
    { kind: 'uploaded', attachment },
    'chat',
    entry.local?.picker,
  );
}

test('paste and drop review whole batches; picks preserve order across batches and completions', async () => {
  const drafts = new Map();
  const text = { text: 'hello', files: [], tooLarge: [], uris: [] };
  const image = new File(['png'], 'image.png', { type: 'image/png' });
  const pdf = new File(['document'], 'report.pdf', { type: 'application/pdf' });
  const paste = (files, tooLarge = []) =>
    intake.reviewBatch(intake.pasteBatch({ ...text, files, tooLarge }), drafts);
  assert.equal(intake.pasteBatch(text), undefined);
  assert.deepEqual(paste([image], [{ name: 'large.pdf' }]), {
    kind: 'too_large',
    name: 'large.pdf',
  });
  assert.equal(paste(Array(101).fill(image)).kind, 'limit');
  const files = Array.from(
    { length: 6 },
    (_, i) => new File([String(i)], i + '.jpg', { type: 'image/jpeg' }),
  );
  const drop = intake.reviewBatch(
    files.map((file) => ({ file, name: file.name, status: 'read' })),
    drafts,
  );
  const expected = [image, pdf, ...files, ...files, ...files, ...files];
  let items = [];
  for (const batch of [
    paste([image, pdf]).accepted,
    paste(files).accepted,
    drop.accepted,
    ...['files', 'photos'].map((picker) => files.slice(0, intake.selectionLimit(picker))),
  ]) {
    const start = items.length;
    for (const blob of batch) {
      const key = items.length;
      const entry = policy.imageEntry({ blob, name: blob.name }, key);
      items = policy.putAttachment(items, {
        ...entry,
        kind: 'uploading',
        attempt: String(key),
        phase: 'waiting',
      });
    }
    assert.equal(policy.snapshot(items), null);
    for (let key = items.length - 1; key >= start; key--) {
      const item = items[key];
      const bytes = await (await fetch(item.local.url)).text();
      assert.equal(bytes, await expected[key].text());
      items = policy.putAttachment(items, uploaded(item, String(key)), key);
    }
    drafts.set('chat', items);
  }
  assert.deepEqual(
    policy.snapshot(items),
    expected.map((file, i) => ({
      id: String(i),
      name: file.name,
      mimeType: file.type,
      bytes: file.size,
    })),
  );
  assert.equal(intake.selectionLimit('files'), 100);
  assert.equal(intake.selectionLimit('photos', 0), 1);
  const large = new File([new Uint8Array(16 * MiB)], 'large.pdf');
  assert.equal(paste(Array(4).fill(large)).kind, 'memory');
  assert.equal(policy.snapshot(items).length, 26);
  for (const item of items) URL.revokeObjectURL(item.local.url);
});

test('picker, camera and staged drop recheck capacity across drafts', () => {
  const drafts = new Map();
  const file = new File([new Uint8Array(intake.maxBytes)], 'full.jpg', { type: 'image/jpeg' });
  const entries = Array.from({ length: 4 }, (_, key) =>
    uploaded(policy.imageEntry({ blob: file, name: file.name }, key), String(key)),
  );
  try {
    drafts.set('chat', entries.slice(0, 3));
    assert.equal(intake.canOpenPicker('camera', drafts), true);
    const review = intake.reviewBatch([{ file, name: file.name, status: 'read' }], drafts);
    assert.equal(review.kind, 'review');
    drafts.set('other', entries.slice(3));
    assert.equal(review.fits(drafts), false);
    assert.equal(intake.canOpenPicker('camera', drafts), false);
    assert.equal(intake.classifyPick(file.size, file, drafts), 'memory');
    assert.equal(intake.classifyPick(file.size, null, drafts), 'memory');
    assert.equal(intake.classifyPick(file.size + 1, null, drafts), 'too_large');
    assert.equal(intake.prepareFailure('memory', false, true), 'memory');
    assert.equal(intake.prepareFailure('memory', true, true), 'encodeFailed');
    drafts.delete('other');
    assert.equal(review.fits(drafts), true);
    assert.equal(intake.classifyPick(file.size, file, drafts), file);
  } finally {
    for (const entry of entries) URL.revokeObjectURL(entry.local.url);
  }
});

test('Markup rechecks the shared resident budget at save and removal restores capacity', async () => {
  const drafts = new Map();
  const full = new File([new Uint8Array(16 * MiB)], 'original.jpg', { type: 'image/jpeg' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  let key = 0;
  const add = (blob, owner = 'chat') => {
    if (blob.size > intake.availableBytes(drafts)) return false;
    const entry = policy.imageEntry({ blob, name: blob.name }, ++key);
    drafts.set(owner, policy.putAttachment(drafts.get(owner) ?? [], uploaded(entry, String(key))));
    return true;
  };
  assert.equal(add(full, 'other'), true);
  for (let i = 0; i < 2; i++) assert.equal(add(full), true);
  const dir = mkdtempDisposableSync(join(tmpdir(), 'preview-'));
  const session = new PreviewSession({ dispose: dir.remove });
  const pending = Promise.withResolvers();
  const editing = session.present('original', () => 'original', pending.promise, add);
  assert.equal(add(full), true);
  assert.equal(intake.availableBytes(drafts), 0);
  pending.resolve(copy);
  assert.equal(await editing, 'previewFailed');
  session.dispose();
  assert.equal(key, 4);
  const [removed] = drafts.get('other');
  drafts.delete('other');
  URL.revokeObjectURL(removed.local.url);
  assert.equal(intake.availableBytes(drafts), 16 * MiB);
  assert.equal(add(copy), true);
  assert.equal(add(copy), true);
  assert.deepEqual(
    policy.snapshot(drafts.get('chat')).map((item) => item.name),
    [full.name, full.name, full.name, copy.name, copy.name],
  );
  for (const item of drafts.get('chat')) URL.revokeObjectURL(item.local.url);
});

function staged(name, mime) {
  const dir = mkdtempDisposableSync(join(tmpdir(), 'staged-'));
  const path = join(dir.path, name);
  writeFileSync(path, 'encoded movie');
  truncateSync(path, 80 * MiB);
  return { path, file: { name, mime, size: 80 * MiB, dispose: dir.remove } };
}

test('retry retains the same staged snapshot without charging its bytes to resident images', async () => {
  const { file, path } = staged('large.bin', 'application/octet-stream');
  const local = localFile(file, 'files');
  const info = { name: file.name, mimeType: file.mime, bytes: file.size };
  const attempt = { key: 1, info, local, kind: 'uploading', phase: 'waiting', attempt: 'first' };
  assert.equal(uploadSource(local), file);
  const failed = intake.settleUpload(attempt, { kind: 'not_submitted' }, 'chat', 'files');
  assert.equal(policy.snapshot([failed]), null);
  assert.equal(failed.action, 'retry');
  assert.equal(uploadSource(failed.local), file);
  const fd = openSync(path, 'r');
  const prefix = Buffer.alloc(13);
  try {
    assert.equal(readSync(fd, prefix), 13);
  } finally {
    closeSync(fd);
  }
  assert.equal(prefix.toString(), 'encoded movie');
  const ready = uploaded(failed, 'large');
  assert.deepEqual(policy.snapshot([ready]), [{ ...info, id: 'large' }]);
  const image = new File(['img'], 'small.jpg', { type: 'image/jpeg' });
  const photo = uploaded(policy.imageEntry({ blob: image, name: image.name }, 2), 'photo');
  assert.equal(intake.availableBytes(new Map([['chat', [ready, photo]]])), 64 * MiB - image.size);
  assert.equal(uploadSource(ready.local), file);
  assert.equal(existsSync(path), true);
  releaseLocal(ready.local);
  releaseLocal(photo.local);
  assert.equal(existsSync(path), false);
  await assert.rejects(fetch(photo.local.url));
});

test('a rejected export blocks the draft until replacement; a late export cannot take its slot', async () => {
  const image = new File(['png'], '3.png', { type: 'image/png' });
  const photo = uploaded(policy.imageEntry({ blob: image, name: image.name }, 1), 'photo-id');
  assert.equal(await (await fetch(uploadSource(photo.local))).text(), 'png');
  const name = 'clip.mp4';
  const info = { name, mimeType: 'video/mp4', bytes: 0 };
  const capture = mkdtempDisposableSync(join(tmpdir(), 'capture-'));
  const preparing = {
    key: 2,
    kind: 'preparing',
    picker: 'photos',
    media: { video: true, dispose: capture.remove },
    info,
  };
  const rejected = intake.mediaFailure(
    preparing,
    info,
    { duration: 3, thumbnail: null },
    'too_large',
  );
  assert.equal(existsSync(capture.path), false);
  assert.equal(rejected.reason, 'too_large');
  assert.equal(rejected.action, 'pick');
  const blocked = [photo, rejected];
  assert.equal(policy.snapshot(blocked), null);
  const pending = policy.putAttachment(blocked, { ...preparing, media: { video: true } }, 2);
  assert.equal(policy.snapshot(pending), null);
  const late = staged(name, 'video/mp4');
  assert.equal(takeExport(late.file, false), false);
  assert.equal(existsSync(late.path), false);
  const { file, path } = staged(name, 'video/mp4');
  assert.equal(takeExport(file, true), true);
  const local = localFile(file, 'photos');
  assert.equal(uploadSource(local), file);
  const movie = uploaded({ key: 2, info: { ...info, bytes: file.size }, local }, 'movie-id');
  assert.deepEqual(policy.snapshot(policy.putAttachment(pending, movie, 2)), [
    photo.info,
    { ...info, bytes: 80 * MiB, id: 'movie-id' },
  ]);
  releaseLocal(movie.local);
  assert.equal(existsSync(path), false);
  releaseLocal(photo.local);
});

test('workspace previews keep 4-way range pipelining after the 1-byte metadata probe', async (t) => {
  const path = 'clips/pipelined.mov';
  const movie = Buffer.alloc(4 * 256 * 1024 + 17, 7);
  const version = 'sha256:' + crypto.createHash('sha256').update(movie).digest('hex');
  const calls = [];
  let inFlight = 0;
  let peakInFlight = 0;
  const { preview } = chat(t, 0, undefined, async (_root, _generation, input) => {
    calls.push({
      offset: input.offset,
      limit: input.limit,
      expectedVersion: input.expectedVersion,
    });
    inFlight++;
    peakInFlight = Math.max(peakInFlight, inFlight);
    await setImmediate();
    inFlight--;
    return {
      version,
      mimeType: 'video/quicktime',
      totalBytes: movie.length,
      dataBase64: movie.subarray(input.offset, input.offset + input.limit).toString('base64'),
    };
  });
  await preview.open({ location: { kind: 'remote', source: { kind: 'workspace', path } } });
  const state = preview.state();
  assert.equal(state.kind, 'ready');
  assert.deepEqual(Buffer.from(await (await fetch(state.url)).arrayBuffer()), movie);
  assert.deepEqual(calls[0], { offset: 0, limit: 1, expectedVersion: undefined });
  assert.equal(peakInFlight, 4);
  assert.deepEqual(
    calls.slice(1, 5).map((c) => [c.offset, c.limit, c.expectedVersion]),
    [
      [1, 256 * 1024, version],
      [1 + 256 * 1024, 256 * 1024, version],
      [1 + 2 * 256 * 1024, 256 * 1024, version],
      [1 + 3 * 256 * 1024, 256 * 1024, version],
    ],
  );
  preview.close();
});

test('workspace export sanitizes names, preserves the Host path, and reports 100% before sharing', async () => {
  const staged = [];
  const reads = [];
  let pageSize = 8;
  const events = [];
  const modules = {
    nsh: { signal, effect: () => {}, untracked: (fn) => fn(), cleanup: () => {}, Image: {} },
    './chat': { historyAddressKey: JSON.stringify },
    './attachments': {
      isPreviewableImage: (mime) => mime === 'image/png',
      isVideo: (mime) => mime.startsWith('video/'),
    },
    'maka/host': {
      iosAttachments: {
        supportsDocument: (mime) => mime === 'application/pdf',
        async workspaceExport(name) {
          const entry = { name, chunks: [], shared: 0, disposed: 0 };
          staged.push(entry);
          return {
            async append(dataBase64, length) {
              const bytes = Buffer.from(dataBase64, 'base64');
              assert.equal(bytes.length, length);
              entry.chunks.push(bytes);
            },
            async share() {
              events.push('share');
              entry.shared++;
            },
            dispose() {
              entry.disposed++;
            },
          };
        },
      },
    },
    '../bridge': {
      async attachmentRange(rootId, generation, input) {
        reads.push({ rootId, generation, input });
        const payload = Buffer.from('col1,col2\n1,2\n');
        const chunk = payload.subarray(input.offset, input.offset + pageSize);
        return {
          version: 'sha256:v1',
          totalBytes: payload.length,
          bytesRead: chunk.length,
          dataBase64: chunk.toString('base64'),
          eof: input.offset + chunk.length >= payload.length,
        };
      },
      hostQuery: () => assert.fail('unexpected hostQuery'),
    },
  };
  const mod = { exports: {} };
  run(mod, (name) => modules[name], crypto);
  const { workspaceExportName, exportWorkspaceFile } = mod.exports;

  assert.equal(workspaceExportName('clips/浅 v2.mp4'), '浅 v2.mp4');
  for (const raw of ['dir/', '', '.', '..', 'a/..']) {
    assert.equal(workspaceExportName(raw), 'file');
  }

  for (const [path, expectedName, limit, expectedProgress] of [
    ['reports/record-06:30.csv', 'record-06_30.csv', 8, [57, 100]],
    ['logs/a\\b:c\x07.txt', 'a_b_c_.txt', 256 * 1024, [100]],
  ]) {
    reads.length = 0;
    events.length = 0;
    pageSize = limit;
    await exportWorkspaceFile({
      rootId: 'root',
      sessionId: 'chat',
      generation: 3,
      path,
      current: () => true,
      onProgress: (percent) => events.push(percent),
    });
    const entry = staged.at(-1);
    assert.equal(entry.name, expectedName);
    assert.equal(Buffer.concat(entry.chunks).toString(), 'col1,col2\n1,2\n');
    assert.equal(entry.shared, 1);
    assert.equal(entry.disposed, 1);
    assert.deepEqual(events, [...expectedProgress, 'share']);
    assert.deepEqual(
      reads.map((r) => [r.input.path.bytesBase64, r.input.expectedVersion]),
      limit === 8
        ? [
            [Buffer.from(path).toString('base64'), undefined],
            [Buffer.from(path).toString('base64'), 'sha256:v1'],
          ]
        : [[Buffer.from(path).toString('base64'), undefined]],
    );
  }
});
