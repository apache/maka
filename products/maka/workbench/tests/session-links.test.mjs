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
import { registerHooks } from 'node:module';
import { setImmediate } from 'node:timers/promises';

const reactive = `let observer;
export const signal = initial => {
  let value = initial;
  const observers = new Set();
  const read = () => { if (observer) observers.add(observer); return value; };
  read.set = next => {
    if (Object.is(value, next)) return;
    value = next;
    for (const run of [...observers]) run();
  };
  return read;
};
export const computed = read => read;
export const effect = fn => {
  let cleanup;
  const run = () => {
    cleanup?.();
    const previous = observer;
    observer = run;
    try { cleanup = fn(); } finally { observer = previous; }
  };
  run();
};`;
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'nsh')
      return { url: 'data:text/javascript,' + encodeURIComponent(reactive), shortCircuit: true };
    return next(specifier, context);
  },
});
const { signal } = await import('nsh');
const { accessibleLinkNames, documentTargets, recentLinks, inspectorAttachmentKinds } =
  await import('../app/sessionLinks.ts');
hooks.deregister();

test('collects links and image targets in document order, excluding code', () => {
  const link = (url) => ({ type: 'link', url, content: [{ type: 'text', text: 'Read more' }] });
  const document = {
    blocks: [
      { type: 'list', items: [{ children: [{ type: 'paragraph', content: [link('notes.md')] }] }] },
      { type: 'codeBlock', code: 'https://ignored.example', content: [link('ignored')] },
      { type: 'table', head: [], rows: [[{ content: [{ type: 'image', src: 'attachment:x' }] }]] },
    ],
    footnotes: [{ children: [{ type: 'paragraph', content: [link('https://example.org')] }] }],
  };
  assert.deepEqual(documentTargets(document), [
    { target: 'notes.md', label: 'Read more', kind: 'File' },
    { target: 'attachment:x', label: 'x', kind: 'Image' },
    { target: 'https://example.org', label: 'Read more', kind: 'Web page' },
  ]);
});

test('retains the newest mention of each target and distinguishes scoped file targets', () => {
  const web = { target: 'https://example.org', key: 'https://example.org', sessionId: 'a', at: 1 };
  const file = { target: 'notes.md', key: '["a","notes.md"]', sessionId: 'a', at: 2 };
  const other = { ...file, key: '["b","notes.md"]', sessionId: 'b' };
  const latest = { ...web, at: 3, sessionId: 'b' };
  assert.deepEqual(recentLinks([latest, file, web, other]), [latest, other, file]);
});

test('derives concise names and types while retaining the verbatim destination', () => {
  for (const [target, title, label, kind] of [
    [
      'https://user:pass@docs.example.org/guide?q=abc#section',
      undefined,
      'docs.example.org',
      'Web page',
    ],
    ['https://example.org/picture.PNG?size=3#preview', undefined, 'picture.PNG', 'Image'],
    ['https://example.org/download.pdf?q=doc', 'Design brief', 'Design brief', 'File'],
    ['src/app/', undefined, 'app', 'File'],
    ['file:///Users/me/project/', undefined, 'project', 'File'],
    ['/', undefined, '/', 'File'],
    ['attachment:abc', undefined, 'abc', 'File'],
    ['maka://runtime/attachments/abc', undefined, 'abc', 'File'],
    ['https://github.com/apache/maka/blob/main/README.md', undefined, 'github.com', 'Web page'],
    ['https://example.org/notes.txt', undefined, 'example.org', 'Web page'],
    ['review/Design notes.md#L12-L15', undefined, 'Design notes.md', 'File'],
  ]) {
    const link = { type: 'link', url: target, title, content: [{ type: 'text', text: target }] };
    assert.deepEqual(documentTargets({ blocks: [{ type: 'paragraph', content: [link] }] }), [
      { target, label, kind },
    ]);
  }
});

function bareLink(target) {
  return documentTargets({
    blocks: [
      {
        type: 'paragraph',
        content: [{ type: 'link', url: target, content: [{ type: 'text', text: target }] }],
      },
    ],
  })[0];
}

test('gives same-host destinations separate spoken names without reading query secrets', () => {
  const targets = [
    'https://example.org/guide?token=secret',
    'https://example.org/guide#section',
    'https://example.org/help',
  ];
  const names = accessibleLinkNames(
    targets.map((target) => ({ ...bareLink(target), key: target })),
  );
  assert.deepEqual(
    [...names.values()],
    ['example.org · guide · 1', 'example.org · guide · 2', 'example.org · help'],
  );
});

function mention(target, at, image = false, sessionId = 'sender') {
  const node = image ? { type: 'image', src: target } : { type: 'link', url: target, content: [] };
  const [link] = documentTargets({ blocks: [{ type: 'paragraph', content: [node] }] });
  return { ...link, at, sessionId, key: JSON.stringify([sessionId, target]) };
}

test('a mounted attachment row verifies a newer ordinary mention under the same key', async () => {
  const image = mention('attachment:abc', 1, true);
  const links = signal([image]);
  const calls = [];
  const read = async (ref) => {
    calls.push(ref);
    return true;
  };
  const mount = () => inspectorAttachmentKinds(links, read)(() => links()[0]);
  const kind = mount();
  assert.equal(kind(), 'Image');
  assert.deepEqual(calls, []);
  links.set(recentLinks([image, mention(image.target, 2)]));
  await setImmediate();
  assert.equal(kind(), 'Image');
  const reopened = mount();
  await setImmediate();
  assert.equal(reopened(), 'Image');
  assert.deepEqual(calls, [{ sessionId: 'sender', id: 'abc' }]);
});

test('bounds pending metadata reads, coalesces aliases and drops removed attachments', async () => {
  const rows = Array.from({ length: 12 }, (_, i) => mention('attachment:' + i, i));
  const alias = mention('maka://runtime/attachments/0', 13);
  const other = mention(alias.target, 14, false, 'other');
  const links = signal([...rows, alias, other]);
  const calls = [];
  const gate = Promise.withResolvers();
  const read = async (ref) => {
    calls.push(ref);
    await gate.promise;
    return ref.sessionId === 'other';
  };
  const mount = inspectorAttachmentKinds(links, read);
  const aliasKind = mount(() => alias);
  const otherKind = mount(() => other);
  assert.equal(calls.length, 4);
  links.set([alias, other]);
  gate.resolve();
  await setImmediate();
  assert.equal(calls.length, 5);
  assert.equal(aliasKind(), 'File');
  assert.equal(otherKind(), 'Image');
  links.set([rows[1], alias, other]);
  assert.deepEqual(calls.slice(4), [
    { sessionId: 'other', id: '0' },
    { sessionId: 'sender', id: '1' },
  ]);
});

test('classifies the filename before query, fragment or line anchor and retains the full target', () => {
  for (const target of [
    'screens/first capture.PNG?size=2',
    'screens/first capture.PNG#thumbnail',
    'screens/first capture.PNG#l12-l18',
  ]) {
    assert.deepEqual(bareLink(target), { target, label: 'first capture.PNG', kind: 'Image' });
  }
  assert.equal(bareLink('notes.txt?image=preview.png').kind, 'File');
});

test('only expands colliding names and avoids repeating the filename', () => {
  const links = [
    'src/README.md',
    'docs/README.md',
    'https://example.org/picture.PNG',
    'https://example.org/a/guide',
  ].map((target) => ({ ...bareLink(target), key: target }));
  links[3].label = 'User guide';
  assert.deepEqual(
    [...accessibleLinkNames(links).values()],
    ['README.md · src', 'README.md · docs', 'picture.PNG', 'User guide'],
  );
});
