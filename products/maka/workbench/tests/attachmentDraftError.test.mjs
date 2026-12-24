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
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cleanupHandlers = [];
globalThis.__makaAttachmentTestNsh = {
  signal(initial) {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    read.update = (fn) => {
      value = fn(value);
    };
    return read;
  },
  context(defaultValue) {
    return {
      defaultValue,
      use: () => defaultValue,
    };
  },
  cleanup(fn) {
    cleanupHandlers.push(fn);
  },
  effect(fn) {
    fn();
  },
};

registerHooks({
  resolve(specifier, ctx, nextResolve) {
    if (specifier === 'nsh') return { url: 'maka-attachment-test:///nsh', shortCircuit: true };
    if (specifier === 'maka/host')
      return { url: 'maka-attachment-test:///maka-host', shortCircuit: true };
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && ctx.parentURL) {
      try {
        return nextResolve(specifier, ctx);
      } catch {
        const base = new URL(specifier, ctx.parentURL);
        const tsPath = specifier.endsWith('.js')
          ? fileURLToPath(base).replace(/\.js$/, '.ts')
          : `${fileURLToPath(base)}.ts`;
        if (existsSync(tsPath)) return { url: pathToFileURL(tsPath).href, shortCircuit: true };
      }
    }
    return nextResolve(specifier, ctx);
  },
  load(url, ctx, nextLoad) {
    if (url === 'maka-attachment-test:///nsh') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaAttachmentTestNsh; export const { signal, context, cleanup, effect } = api;',
      };
    }
    if (url === 'maka-attachment-test:///maka-host') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = { systemLocale: "en" };',
      };
    }
    return nextLoad(url, ctx);
  },
});

function drainCleanups() {
  while (cleanupHandlers.length > 0) cleanupHandlers.pop()();
}

const { createAttachmentDraft, projectUploadRow } = await import('../app/attachmentDraft.ts');
const { createFileAccessError } = await import('../app/fileAccessError.ts');
const { message, renderText } = await import('../app/text.ts');

function createDraftForTest(findUpload = async () => null) {
  const client = {
    findUpload,
    watchUploads() {
      return {
        async next() {
          return null;
        },
        close() {},
      };
    },
  };
  return createAttachmentDraft({
    sessionId: 'session-1',
    client,
    changed() {},
    focus() {},
  });
}

async function flushMicrotasks() {
  await Promise.resolve();
  await Promise.resolve();
}

test('attachmentDraft.status maps selected_file_permission_denied to localized guidance without exposing raw code', async () => {
  const draft = createDraftForTest();
  try {
    draft.status({
      operationId: 'op-perm',
      name: 'wechat-export.pdf',
      kind: 'failed',
      error: 'selected_file_permission_denied',
    });
    await flushMicrotasks();

    const row = draft.rows().find((item) => item.id === 'op-perm');
    assert.ok(row);
    assert.equal(row.kind, 'failed');
    const expected =
      'Maka does not have permission to read that file. Allow access in System Settings or save a copy to an accessible folder.';
    assert.deepEqual(row.error, message(expected));
    const rendered = renderText(row.error);
    assert.equal(rendered, expected);
    assert.equal(rendered.includes('selected_file_permission_denied'), false);
    assert.deepEqual(projectUploadRow(row), {
      id: 'op-perm',
      name: 'wechat-export.pdf',
      kind: 'failed',
      error: expected,
      permissionDenied: true,
    });
  } finally {
    drainCleanups();
  }
});

test('attachmentDraft.status formats unknown error codes with fallback copy and preserves undefined when absent', async () => {
  const draft = createDraftForTest();
  try {
    draft.status({
      operationId: 'op-reading',
      name: 'notes.txt',
      kind: 'reading',
    });
    const readingRow = draft.rows().find((item) => item.id === 'op-reading');
    assert.ok(readingRow);
    assert.equal(readingRow.kind, 'reading');
    assert.equal(readingRow.error, undefined);

    draft.status({
      operationId: 'op-unknown',
      name: 'broken.bin',
      kind: 'failed',
      error: 'unexpected_read_failure',
    });
    await flushMicrotasks();

    const failedRow = draft.rows().find((item) => item.id === 'op-unknown');
    assert.ok(failedRow);
    assert.equal(failedRow.kind, 'failed');
    assert.equal(renderText(failedRow.error), 'Could not attach the file. unexpected_read_failure');
    assert.equal('permissionDenied' in projectUploadRow(failedRow), false);
  } finally {
    drainCleanups();
  }
});

test('attachmentDraft.observeIntake formats failed file-status errors through errorText', async () => {
  const draft = createDraftForTest();
  try {
    const events = [
      { operationId: 'op-intake', name: 'paste.png', kind: 'reading' },
      {
        operationId: 'op-intake',
        name: 'paste.png',
        kind: 'failed',
        error: 'selected_file_permission_denied',
      },
      null,
    ];
    let index = 0;
    draft.observeIntake({
      async next() {
        return events[index++] ?? null;
      },
      close() {},
    });
    await flushMicrotasks();
    await flushMicrotasks();

    const row = draft.rows().find((item) => item.id === 'op-intake');
    assert.ok(row);
    assert.equal(row.kind, 'failed');
    assert.equal(
      renderText(row.error),
      'Maka does not have permission to read that file. Allow access in System Settings or save a copy to an accessible folder.',
    );
  } finally {
    drainCleanups();
  }
});

test('a failed upload lookup replaces the permission failure together with its settings action', async () => {
  const draft = createDraftForTest(async () => {
    throw new Error('lookup_failed');
  });
  try {
    draft.status({
      operationId: 'op-lookup',
      name: 'private.pdf',
      kind: 'failed',
      error: 'selected_file_permission_denied',
    });
    await flushMicrotasks();

    const row = projectUploadRow(draft.rows().find((item) => item.id === 'op-lookup'));
    assert.equal(row.kind, 'unknown');
    assert.equal(row.error, 'Could not attach the file. lookup_failed');
    assert.equal('permissionDenied' in row, false);
  } finally {
    drainCleanups();
  }
});

test('a denied file before the first message is recognized until its error is replaced', () => {
  const error = createFileAccessError();
  const deny = () =>
    error.fail(new Error('selected_file_permission_denied'), 'Could not attach the file.');

  deny();
  assert.equal(error.permissionDenied(), true);
  assert.equal(error().includes('selected_file_permission_denied'), false);

  error.set('Another failure');
  assert.equal(error.permissionDenied(), false);

  deny();
  error.fail(new Error('disk_full'), 'Could not attach the file.');
  assert.equal(error.permissionDenied(), false);

  deny();
  error.set('');
  assert.equal(error.permissionDenied(), false);
});

test('a new attempt drops a denied file error and leaves unrelated errors alone', () => {
  const error = createFileAccessError();
  error.fail(new Error('selected_file_permission_denied'), 'Could not attach the file.');
  error.clearDenied();
  assert.equal(error(), '');
  assert.equal(error.permissionDenied(), false);

  error.set('Another failure');
  error.clearDenied();
  assert.equal(error(), 'Another failure');
});
