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
import {
  closeSync,
  existsSync,
  mkdtempDisposableSync,
  openSync,
  readSync,
  truncateSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { localFile, releaseLocal, takeExport, uploadSource } from '../app/state/attachmentFiles.ts';
import * as intake from '../app/state/attachmentIntake.ts';
import * as policy from '../app/state/attachmentPolicy.ts';
import { PreviewSession } from '../app/state/previewSession.ts';

const MiB = 1024 ** 2;

function uploaded(
  entry: Parameters<typeof intake.settleUpload>[0] extends infer E
    ? Omit<E, 'kind' | 'attempt' | 'phase'>
    : never,
  id: string,
) {
  const attachment = { ...entry.info, sessionId: 'chat', id };
  return intake.settleUpload(
    { ...entry, kind: 'uploading', attempt: id, phase: 'confirming' } as Parameters<
      typeof intake.settleUpload
    >[0],
    { kind: 'uploaded', attachment },
    'chat',
    entry.local?.picker,
  );
}

function staged(name: string, mime: string) {
  const dir = mkdtempDisposableSync(join(tmpdir(), 'staged-'));
  const path = join(dir.path, name);
  writeFileSync(path, 'encoded movie');
  truncateSync(path, 80 * MiB);
  return { path, file: { name, mime, size: 80 * MiB, dispose: dir.remove } };
}

test('only a saved, live preview can append a copy to its opening draft', async () => {
  const owner = { rootId: 'host', sessionId: 'chat', generation: 1 };
  const original = new File(['original'], 'Screenshot.png', { type: 'image/png' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  let items: policy.AttachmentEntry[] = [];
  const append = (blob: File, target = owner) => {
    const image = { ...target, name: blob.name, blob };
    if (!policy.belongsToDraft(image, 'host', 'chat', 1)) return false;
    items = policy.putAttachment(items, policy.imageEntry(image, items.length));
    return true;
  };
  assert.equal(append(original), true);
  for (const change of [{ rootId: 'other' }, { sessionId: 'other' }, { generation: 2 }])
    assert.equal(append(copy, { ...owner, ...change }), false);
  const source = items[0].local!.url;
  for (const outcome of ['cancel', 'failed', 'disposed', 'late rejection', 'changed', 'saved']) {
    const dir = mkdtempDisposableSync(join(tmpdir(), 'preview-'));
    const session = new PreviewSession({ dispose: dir.remove });
    const pending = Promise.withResolvers<File | null>();
    let current: string | null = source;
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
        const blob = await (await fetch(local!.url)).blob();
        URL.revokeObjectURL(local!.url);
        return [info.name, await blob.text(), blob.type];
      }),
    ),
    [
      ['Screenshot.png', 'original', 'image/png'],
      ['Markup.jpg', 'edited', 'image/jpeg'],
    ],
  );
});

test('paste and drop review whole batches; picks preserve order across batches and completions', async () => {
  const drafts = new Map<string, policy.AttachmentEntry[]>();
  const text = {
    text: 'hello',
    files: [] as File[],
    tooLarge: [] as { name: string }[],
    uris: [] as string[],
  };
  const image = new File(['png'], 'image.png', { type: 'image/png' });
  const pdf = new File(['document'], 'report.pdf', { type: 'application/pdf' });
  const paste = (files: File[], tooLarge: { name: string }[] = []) =>
    intake.reviewBatch(intake.pasteBatch({ ...text, files, tooLarge })!, drafts);
  assert.equal(intake.pasteBatch(text), undefined);
  assert.deepEqual(paste([image], [{ name: 'large.pdf' }]), {
    kind: 'too_large',
    name: 'large.pdf',
  });
  assert.equal(paste(Array(101).fill(image)).kind, 'limit');
  const files = Array.from(
    { length: 6 },
    (_, i) => new File([String(i)], String(i) + '.jpg', { type: 'image/jpeg' }),
  );
  const drop = intake.reviewBatch(
    files.map((file) => ({ file, name: file.name, status: 'read' as const })),
    drafts,
  );
  const expected = [image, pdf, ...files, ...files, ...files, ...files];
  let items: policy.AttachmentEntry[] = [];
  const p1 = paste([image, pdf]);
  const p2 = paste(files);
  assert.equal(p1.kind, 'review');
  assert.equal(p2.kind, 'review');
  assert.equal(drop.kind, 'review');
  for (const batch of [
    p1.accepted,
    p2.accepted,
    drop.accepted,
    ...(['files', 'photos'] as const).map((picker) =>
      files.slice(0, intake.selectionLimit(picker)),
    ),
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
      const bytes = await (await fetch(item.local!.url)).text();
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
  assert.equal(policy.snapshot(items)?.length, 26);
  for (const item of items) URL.revokeObjectURL(item.local!.url);
});

test('picker, camera and staged drop recheck capacity across drafts', () => {
  const drafts = new Map<string, policy.AttachmentEntry[]>();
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
    for (const entry of entries) URL.revokeObjectURL(entry.local!.url);
  }
});

test('Markup rechecks the shared resident budget at save and removal restores capacity', async () => {
  const drafts = new Map<string, policy.AttachmentEntry[]>();
  const full = new File([new Uint8Array(16 * MiB)], 'original.jpg', { type: 'image/jpeg' });
  const copy = new File(['edited'], 'Markup.jpg', { type: 'image/jpeg' });
  let key = 0;
  const add = (blob: File, owner = 'chat') => {
    if (blob.size > intake.availableBytes(drafts)) return false;
    const entry = policy.imageEntry({ blob, name: blob.name }, ++key);
    drafts.set(owner, policy.putAttachment(drafts.get(owner) ?? [], uploaded(entry, String(key))));
    return true;
  };
  assert.equal(add(full, 'other'), true);
  for (let i = 0; i < 2; i++) assert.equal(add(full), true);
  const dir = mkdtempDisposableSync(join(tmpdir(), 'preview-'));
  const session = new PreviewSession({ dispose: dir.remove });
  const pending = Promise.withResolvers<File | null>();
  const editing = session.present('original', () => 'original', pending.promise, add);
  assert.equal(add(full), true);
  assert.equal(intake.availableBytes(drafts), 0);
  pending.resolve(copy);
  assert.equal(await editing, 'previewFailed');
  session.dispose();
  assert.equal(key, 4);
  const [removed] = drafts.get('other')!;
  drafts.delete('other');
  URL.revokeObjectURL(removed.local!.url);
  assert.equal(intake.availableBytes(drafts), 16 * MiB);
  assert.equal(add(copy), true);
  assert.equal(add(copy), true);
  assert.deepEqual(
    policy.snapshot(drafts.get('chat')!)!.map((item) => item.name),
    [full.name, full.name, full.name, copy.name, copy.name],
  );
  for (const item of drafts.get('chat')!) URL.revokeObjectURL(item.local!.url);
});

test('retry retains the same staged snapshot without charging its bytes to resident images', async () => {
  const { file, path } = staged('large.bin', 'application/octet-stream');
  const local = localFile(file, 'files');
  const info = { name: file.name, mimeType: file.mime, bytes: file.size };
  const attempt = {
    key: 1,
    info,
    local,
    kind: 'uploading' as const,
    phase: 'waiting' as const,
    attempt: 'first',
  };
  assert.equal(uploadSource(local), file);
  const failed = intake.settleUpload(attempt, { kind: 'not_submitted' }, 'chat', 'files');
  assert.equal(policy.snapshot([failed]), null);
  assert.equal(failed.kind, 'failed');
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
  await assert.rejects(fetch(photo.local!.url));
});

test('a rejected export blocks the draft until replacement; a late export cannot take its slot', async () => {
  const image = new File(['png'], '3.png', { type: 'image/png' });
  const photo = uploaded(policy.imageEntry({ blob: image, name: image.name }, 1), 'photo-id');
  assert.equal(await (await fetch(uploadSource(photo.local) as string)).text(), 'png');
  const name = 'clip.mp4';
  const info = { name, mimeType: 'video/mp4', bytes: 0 };
  const capture = mkdtempDisposableSync(join(tmpdir(), 'capture-'));
  const preparing = {
    key: 2,
    kind: 'preparing' as const,
    picker: 'photos' as const,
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
