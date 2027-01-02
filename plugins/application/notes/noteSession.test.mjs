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
import { splitFrontmatter } from './ui/markdownCodec.ts';
import {
  createDraftVault,
  createNotesDocSession,
  docKeyOf,
  renamedNoteId,
} from './ui/noteSession.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeFakeEditor(options = {}) {
  let body = '';
  let highlights = null;
  return {
    get body() {
      return body;
    },
    get highlights() {
      return highlights;
    },
    setBody(next) {
      body = next;
    },
    async loadMarkdown(fullMarkdown, isValid) {
      if (options.beforeLoad) await options.beforeLoad(fullMarkdown);
      if (!isValid()) return { applied: false, frontmatter: '', docJson: '' };
      const { frontmatter, body: nextBody } = splitFrontmatter(fullMarkdown);
      body = nextBody;
      return { applied: true, frontmatter, docJson: JSON.stringify({ body }) };
    },
    clear() {
      body = '';
      highlights = null;
    },
    getDocNode() {
      return {
        type: 'doc',
        content: body ? [{ type: 'paragraph', content: [{ type: 'text', text: body }] }] : [],
      };
    },
    getDocJson() {
      return JSON.stringify({ body });
    },
    serializeBody() {
      return body;
    },
    paintHighlights(diff) {
      highlights = diff;
    },
  };
}

function makeHarness(overrides = {}) {
  const vault = overrides.vault ?? createDraftVault();
  const personal = new Map(
    overrides.personal ?? [
      ['a', { id: 'a', content: '# Note A', revision: 'rA1' }],
      ['c', { id: 'c', content: '# Note C', revision: 'rC1' }],
      ['b', { id: 'b', content: '# Note B', revision: 'rB1' }],
    ],
  );
  const workspace = new Map(overrides.workspace ?? []);
  const wsWatchers = new Map();
  const savedCalls = [];
  const snapshots = [];

  const editor = overrides.editor ?? makeFakeEditor();

  const backend = {
    vault: () => vault,
    async readPersonal(id) {
      if (overrides.readPersonal) return overrides.readPersonal(id, personal);
      return personal.get(id) ?? null;
    },
    async createPersonal(title, content) {
      if (overrides.createPersonal) return overrides.createPersonal(title, content);
      const id = `created-${personal.size + 1}`;
      const doc = { id, content, revision: `r-${id}-1` };
      personal.set(id, doc);
      return doc;
    },
    async savePersonal(id, content, expectedRevision) {
      savedCalls.push({ kind: 'personal', id, content, expectedRevision });
      if (overrides.savePersonal) return overrides.savePersonal(id, content, expectedRevision);
      const cur = personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
    async deletePersonal(id) {
      if (overrides.deletePersonal) return overrides.deletePersonal(id, personal);
      personal.delete(id);
    },
    firstPersonalId() {
      return [...personal.keys()][0];
    },
    async readWorkspace(target) {
      if (overrides.readWorkspace) return overrides.readWorkspace(target, workspace);
      const entry = workspace.get(target.title);
      if (!entry) return { kind: 'absent' };
      return { kind: 'text', text: entry.text, version: entry.version };
    },
    async saveWorkspace(target, content, expectedVersion) {
      savedCalls.push({ kind: 'workspace', title: target.title, content, expectedVersion });
      if (overrides.saveWorkspace) return overrides.saveWorkspace(target, content, expectedVersion);
      const entry = workspace.get(target.title);
      if (!entry) return { kind: 'not_found' };
      if (entry.version !== expectedVersion) {
        return { kind: 'conflict', externalText: entry.text, externalVersion: entry.version };
      }
      const nextVersion = `${entry.version}+1`;
      workspace.set(target.title, { text: content, version: nextVersion });
      return { kind: 'saved', version: nextVersion, diskText: content };
    },
    watchWorkspace(target, isActive, onExternal) {
      const listeners = wsWatchers.get(target.title) ?? new Set();
      const fn = (text, version) => {
        if (isActive()) onExternal(text, version);
      };
      listeners.add(fn);
      wsWatchers.set(target.title, listeners);
      return () => listeners.delete(fn);
    },
  };

  const session = createNotesDocSession({
    backend,
    editor,
    onChange: (snap) => snapshots.push(snap),
    autosaveDelayMs: 60_000,
  });

  return {
    vault,
    personal,
    workspace,
    wsWatchers,
    savedCalls,
    snapshots,
    editor,
    session,
    emitWorkspaceExternal(title, text, version) {
      workspace.set(title, { text, version });
      for (const fn of wsWatchers.get(title) ?? []) fn(text, version);
    },
  };
}

test('unresolved conflict blocks switching docs and late save conflict cannot resurrect discarded draft', async () => {
  const saveGate = deferred();
  const h = makeHarness({
    savePersonal: async () => saveGate.promise,
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# Local A');
  h.session.markEditorUpdated(h.editor.getDocJson());

  const inflightSave = h.session.flushSave();
  h.personal.set('a', { id: 'a', content: '# External A', revision: 'rA2' });
  h.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(h.session.current?.save.kind, 'conflict');

  const switched = await h.session.openPersonal('b');
  assert.equal(switched, false);
  assert.equal(h.session.current?.target.kind, 'personal');
  assert.equal(h.session.current?.target.id, 'a');

  h.session.resolveConflict(true);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(await h.session.openPersonal('b'), true);

  saveGate.resolve({ kind: 'conflict', externalText: '# External A', externalVersion: 'rA2' });
  await inflightSave;
  assert.equal(h.vault.get('personal:a'), undefined);
});

test('tab unmount preserves draft across remount, mid-load unmount never clobbers it, and newer save supersedes it', async () => {
  const vault = createDraftVault();
  const personal = new Map([['daily', { id: 'daily', content: '# Disk', revision: 'r1' }]]);

  const h1 = makeHarness({
    vault,
    personal,
    savePersonal: async () => ({
      kind: 'conflict',
      externalText: '# Agent Edit',
      externalVersion: 'r2',
    }),
  });
  await h1.session.openPersonal('daily');
  h1.editor.setBody('# Local Draft');
  h1.session.markEditorUpdated(h1.editor.getDocJson());
  await h1.session.flushSave();
  assert.equal(h1.session.current?.save.kind, 'conflict');
  h1.session.dispose('notes-tab-1', undefined);

  assert.equal(vault.get('personal:daily')?.markdown, '# Local Draft');
  assert.equal(vault.getTab('notes-tab-1')?.target.kind, 'personal');

  const hydrateGate = deferred();
  const slowEditor = makeFakeEditor({
    beforeLoad: async () => hydrateGate.promise,
  });
  const h2 = makeHarness({ vault, personal, editor: slowEditor });
  const openPromise = h2.session.openPersonal('daily');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h2.session.loading, true);
  h2.session.dispose('notes-tab-1', undefined);
  hydrateGate.resolve();
  await openPromise;

  assert.equal(vault.get('personal:daily')?.markdown, '# Local Draft');
  assert.equal(vault.get('personal:daily')?.hasConflict, true);

  personal.set('daily', { id: 'daily', content: '# Agent Edit', revision: 'r2' });
  const h3 = makeHarness({ vault, personal });
  await h3.session.openPersonal('daily');
  assert.equal(h3.editor.body, '# Local Draft');
  assert.equal(h3.session.current?.save.kind, 'conflict');

  h3.editor.setBody('# Local Draft v2');
  h3.session.markEditorUpdated(h3.editor.getDocJson());
  h3.session.resolveConflict(false);
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(h3.session.current?.save.kind, 'clean');
  assert.equal(vault.get('personal:daily'), undefined);
  assert.equal(h3.personal.get('daily')?.content, '# Local Draft v2');
});

test('stale save conflict reply A cannot overwrite newer draft B in vault', async () => {
  const saveAGate = deferred();
  const vault = createDraftVault();
  const h = makeHarness({
    vault,
    savePersonal: async () => saveAGate.promise,
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# Edit A');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const saveA = h.session.flushSave();

  h.editor.setBody('# Edit B');
  h.session.markEditorUpdated(h.editor.getDocJson());
  h.session.dispose('tab-1', undefined);

  saveAGate.resolve({ kind: 'conflict', externalText: '# Disk', externalVersion: 'rA2' });
  await saveA;

  assert.equal(vault.get('personal:a')?.markdown, '# Edit B');
});

test('failed open of B keeps workspace A identity, revision, and watch intact; slow A watch cannot overwrite committed B', async () => {
  const targetA = {
    sessionId: 's1',
    path: { bytesBase64: 'YS5tZA==' },
    parent: null,
    title: 'a.md',
  };
  let failReadB = true;
  let blockHydrateA = null;

  const editor = makeFakeEditor({
    beforeLoad: async (md) => {
      if (md.includes('Watch A Slow') && blockHydrateA) {
        await blockHydrateA.promise;
      }
    },
  });

  const h = makeHarness({
    editor,
    workspace: [['a.md', { text: '# Workspace A', version: 'vA1' }]],
    readPersonal: async (id, map) => {
      if (id === 'b' && failReadB) throw new Error('network_failed');
      return map.get(id) ?? null;
    },
  });

  await h.session.openWorkspace(targetA);
  assert.equal(h.session.current?.target.kind, 'workspace');

  assert.equal(await h.session.openPersonal('b'), false);
  assert.equal(h.session.current?.target.kind, 'workspace');
  assert.equal(h.session.openError, 'network_failed');

  h.emitWorkspaceExternal('a.md', '# Workspace A Updated', 'vA2');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# Workspace A Updated');
  assert.equal(h.session.current?.version, 'vA2');

  failReadB = false;
  blockHydrateA = deferred();
  h.emitWorkspaceExternal('a.md', '# Watch A Slow', 'vA3');
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(await h.session.openPersonal('b'), true);
  assert.equal(h.session.current?.target.kind, 'personal');
  assert.equal(h.session.current?.target.id, 'b');
  assert.equal(h.editor.body, '# Note B');

  blockHydrateA.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# Note B');
  assert.equal(h.session.current?.target.id, 'b');
});

test('delete A while B is opening does not cancel B; delete A after B failed opens fallback C cleanly', async () => {
  const deleteGate1 = deferred();
  const readBGate = deferred();
  const h1 = makeHarness({
    deletePersonal: async (id, map) => {
      await deleteGate1.promise;
      map.delete(id);
    },
    readPersonal: async (id, map) => {
      if (id === 'b') await readBGate.promise;
      return map.get(id) ?? null;
    },
  });
  await h1.session.openPersonal('a');
  const del1 = h1.session.deleteCurrentPersonal();
  const openB1 = h1.session.openPersonal('b');
  deleteGate1.resolve();
  await del1;
  assert.equal(h1.session.current, null);
  assert.equal(h1.editor.body, '');
  assert.equal(h1.session.loading, true);

  readBGate.resolve();
  assert.equal(await openB1, true);
  assert.equal(h1.session.current?.target.id, 'b');
  assert.equal(h1.editor.body, '# Note B');

  const deleteGate2 = deferred();
  const h2 = makeHarness({
    deletePersonal: async (id, map) => {
      await deleteGate2.promise;
      map.delete(id);
    },
    readPersonal: async (id, map) => {
      if (id === 'b') throw new Error('b_missing');
      return map.get(id) ?? null;
    },
  });
  await h2.session.openPersonal('a');
  const del2 = h2.session.deleteCurrentPersonal();
  assert.equal(await h2.session.openPersonal('b'), false);
  deleteGate2.resolve();
  await del2;
  assert.equal(h2.session.current?.target.id, 'c');
  assert.equal(h2.editor.body, '# Note C');
});

test('separate draft vaults strictly isolate identical note ids across Roots', async () => {
  const vaultRootA = createDraftVault();
  const vaultRootB = createDraftVault();

  // Root A has an unsaved edit whose unmount save fails (e.g. offline/conflict) before switching to Root B.
  const hA = makeHarness({
    vault: vaultRootA,
    personal: [['daily', { id: 'daily', content: '# Root A Disk', revision: 'rA1' }]],
    savePersonal: async () => {
      throw new Error('root_a_offline');
    },
  });
  await hA.session.openPersonal('daily');
  hA.editor.setBody('# Root A Draft');
  hA.session.markEditorUpdated(hA.editor.getDocJson());
  hA.session.dispose('tab-1', undefined);
  await new Promise((r) => setTimeout(r, 0));

  const hB = makeHarness({
    vault: vaultRootB,
    personal: [['daily', { id: 'daily', content: '# Root B Disk', revision: 'rB1' }]],
  });
  await hB.session.openPersonal('daily');
  assert.equal(hB.editor.body, '# Root B Disk');
  assert.equal(hB.session.current?.save.kind, 'clean');

  const hAReturn = makeHarness({
    vault: vaultRootA,
    personal: [['daily', { id: 'daily', content: '# Root A Disk', revision: 'rA1' }]],
  });
  await hAReturn.session.openPersonal('daily');
  assert.equal(hAReturn.editor.body, '# Root A Draft');
  assert.equal(hAReturn.session.current?.save.kind, 'dirty');
});

test('opening an explicit deleted note id fails honestly without creating an Untitled note', async () => {
  const vault = createDraftVault();
  vault.save('personal:gone', {
    editVersion: vault.nextVersion(),
    markdown: '# Stale draft',
    baseVersion: 'r1',
    hasConflict: false,
    error: null,
  });
  const h = makeHarness({ vault });
  const beforeCount = h.personal.size;

  const ok = await h.session.openPersonal('gone');
  assert.equal(ok, false);
  assert.equal(h.session.current, null);
  assert.equal(h.session.openError, 'This note no longer exists.');
  assert.equal(h.personal.size, beforeCount);
  assert.equal(vault.get('personal:gone'), undefined);
});

test('watch Deleted event detaches the open note cleanly, clears its draft, and reports deletion', async () => {
  const vault = createDraftVault();
  const h = makeHarness({ vault });
  await h.session.openPersonal('a');
  h.editor.setBody('# Local edits on A');
  h.session.markEditorUpdated(h.editor.getDocJson());
  vault.save('personal:a', {
    editVersion: vault.nextVersion(),
    markdown: '# Local edits on A',
    baseVersion: 'rA1',
    hasConflict: false,
    error: null,
  });

  h.session.handlePersonalWatchDeleted('a');
  assert.equal(h.session.current, null);
  assert.equal(h.editor.body, '');
  assert.equal(h.session.openError, 'This note was deleted.');
  assert.equal(vault.get('personal:a'), undefined);
});

test('external update keeps old revision until hydrated so concurrent typing conflicts instead of overwriting', async () => {
  const hydrateGate = deferred();
  const editor = makeFakeEditor({
    beforeLoad: async (md) => {
      if (md === '# External r2') await hydrateGate.promise;
    },
  });
  const h = makeHarness({ editor });
  await h.session.openPersonal('a');

  // External r2 arrives and starts hydrating slowly.
  h.personal.set('a', { id: 'a', content: '# External r2', revision: 'rA2' });
  h.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));

  // Before r2 renders, user types on r1 and triggers save — must send rA1 (conflict), NOT rA2!
  h.editor.setBody('# Local on r1');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const saved = await h.session.flushSave();
  assert.equal(saved, false);
  assert.equal(h.savedCalls.at(-1)?.expectedRevision, 'rA1');
  assert.equal(h.personal.get('a')?.content, '# External r2');
  assert.equal(h.session.current?.save.kind, 'conflict');

  hydrateGate.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# Local on r1');
  assert.equal(h.session.current?.save.kind, 'conflict');
});

test('watch Deleted cancels an in-flight open of that note; watch echo before save RPC still allows switching', async () => {
  // Part 1: B deleted while B is hydrating -> opening B is cancelled, A stays active.
  const hydrateB = deferred();
  const editor1 = makeFakeEditor({
    beforeLoad: async (md) => {
      if (md === '# Note B') await hydrateB.promise;
    },
  });
  const h1 = makeHarness({ editor: editor1 });
  await h1.session.openPersonal('a');
  const openB = h1.session.openPersonal('b');
  await new Promise((r) => setTimeout(r, 0));
  h1.personal.delete('b');
  h1.session.handlePersonalWatchDeleted('b');
  hydrateB.resolve();
  assert.equal(await openB, false);
  assert.equal(h1.session.current?.target.id, 'a');
  assert.equal(h1.session.openError, 'This note was deleted.');

  // Part 2: Watch Changed echoes before editNote RPC resolves -> openPersonal('b') still succeeds!
  const rpcGate = deferred();
  const h2 = makeHarness({
    savePersonal: async (id, content) => {
      h2.personal.set(id, { id, content, revision: 'rA2' });
      // Host broadcasts watch event BEFORE returning RPC reply.
      h2.session.handlePersonalWatchChanged(id, 'rA2');
      await rpcGate.promise;
      return { kind: 'saved', version: 'rA2', diskText: content };
    },
  });
  await h2.session.openPersonal('a');
  h2.editor.setBody('# Edited A');
  h2.session.markEditorUpdated(h2.editor.getDocJson());
  const switchToB = h2.session.openPersonal('b');
  await new Promise((r) => setTimeout(r, 0));
  rpcGate.resolve();
  assert.equal(await switchToB, true);
  assert.equal(h2.session.current?.target.id, 'b');
});

test('undoing back to pre-save text while save RPC + watch echo are in flight preserves the undo', async () => {
  const saveGate = deferred();
  const h = makeHarness({
    savePersonal: async (id, content) => {
      h.personal.set(id, { id, content, revision: 'rA2' });
      await saveGate.promise;
      return { kind: 'saved', version: 'rA2', diskText: content };
    },
  });
  await h.session.openPersonal('a');
  h.editor.setBody('# Edited A');
  h.session.markEditorUpdated(h.editor.getDocJson());

  const switchToB = h.session.openPersonal('b');
  // User undoes back to '# Note A' while save of '# Edited A' is in flight.
  h.editor.setBody('# Note A');
  h.session.markEditorUpdated(h.editor.getDocJson());
  assert.equal(h.session.current?.save.kind, 'dirty');

  // Watch echo for '# Edited A' arrives BEFORE RPC resolves: must NOT overwrite the user's undo!
  h.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# Note A');

  saveGate.resolve();
  assert.equal(await switchToB, false);
  assert.equal(h.session.current?.target.id, 'a');
  assert.equal(h.session.current?.save.kind, 'dirty');
  assert.equal(h.editor.body, '# Note A');
  h.session.dispose();
});

test('out-of-order external updates (slow r2 then fast r3 or revert back to r1) drop stale r2', async () => {
  const gateR2 = deferred();
  const editor = makeFakeEditor({
    beforeLoad: async (md) => {
      if (md === '# External r2') await gateR2.promise;
    },
  });
  const h = makeHarness({ editor });
  await h.session.openPersonal('a');

  // Case 1: r2 slow, then Host reverts back to r1 (same SHA-256 revision rA1) -> cancels r2!
  h.personal.set('a', { id: 'a', content: '# External r2', revision: 'rA2' });
  h.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));

  h.personal.set('a', { id: 'a', content: '# Note A', revision: 'rA1' });
  h.session.handlePersonalWatchChanged('a', 'rA1');
  gateR2.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# Note A');
  assert.equal(h.session.current?.version, 'rA1');

  // Case 2: slow r2 then fast r3 -> r3 wins and stale r2 is dropped!
  const gateR2b = deferred();
  const editor2 = makeFakeEditor({
    beforeLoad: async (md) => {
      if (md === '# External r2') await gateR2b.promise;
    },
  });
  const h2 = makeHarness({ editor: editor2 });
  await h2.session.openPersonal('a');
  h2.personal.set('a', { id: 'a', content: '# External r2', revision: 'rA2' });
  h2.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));
  h2.personal.set('a', { id: 'a', content: '# External r3', revision: 'rA3' });
  h2.session.handlePersonalWatchChanged('a', 'rA3');
  await new Promise((r) => setTimeout(r, 0));
  gateR2b.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h2.editor.body, '# External r3');
  assert.equal(h2.session.current?.version, 'rA3');
});

test('DraftVault migration forwards exact pre-move save clear without affecting reused note IDs', () => {
  const vault = createDraftVault();
  const keyA = docKeyOf({ kind: 'personal', id: 'a' });
  const keyArchA = docKeyOf({ kind: 'personal', id: 'archive/a' });

  // 1. Late save reply for the exact pre-move editVersion clears the migrated draft at archive/a.
  const v1 = vault.nextVersion();
  vault.save(keyA, {
    target: { kind: 'personal', id: 'a' },
    text: '# Saved before move',
    baseVersion: 'r1',
    editVersion: v1,
    saveKind: 'dirty',
    error: null,
  });
  vault.migratePersonalId('a', 'archive/a');
  assert.equal(vault.get(keyArchA)?.text, '# Saved before move');
  vault.clear(keyA, v1);
  assert.equal(vault.get(keyArchA), undefined);

  // 2. Reusing old ID "a" for a new note with a newer editVersion must NOT clear archive/a's draft.
  const v2 = vault.nextVersion();
  vault.save(keyA, {
    target: { kind: 'personal', id: 'a' },
    text: '# Conflicted draft on A',
    baseVersion: 'r2',
    editVersion: v2,
    saveKind: 'conflict',
    error: null,
  });
  vault.migratePersonalId('a', 'archive/a');
  assert.equal(vault.get(keyArchA)?.text, '# Conflicted draft on A');

  const vNewA = vault.nextVersion();
  vault.clear(keyA, vNewA);
  assert.equal(vault.get(keyArchA)?.text, '# Conflicted draft on A');
});

test('applyFrontmatterMarkdown cancels in-flight exitRawMarkdown handoff and conflict blocks exitRawMarkdown', async () => {
  const exitGate = deferred();
  let gateArmed = false;
  const editor = makeFakeEditor({
    beforeLoad: async () => {
      if (gateArmed) await exitGate.promise;
    },
  });
  const h = makeHarness({ editor });
  await h.session.openPersonal('a');

  // 1. Entering raw mode, starting exitRawMarkdown, and updating frontmatter mid-handoff
  // must cancel the stale loadMarkdown result so new frontmatter is never overwritten.
  h.session.enterRawMarkdown();
  gateArmed = true;
  const exitPromise = h.session.exitRawMarkdown();
  await new Promise((r) => setTimeout(r, 0));

  h.session.applyFrontmatterMarkdown('---\nstatus: done\n---\n# Note A');
  await new Promise((r) => setTimeout(r, 0));
  exitGate.resolve();
  assert.equal(await exitPromise, false);
  assert.ok(h.session.current?.frontmatter.includes('status: done'));
  assert.ok(h.session.current?.rawDraft?.includes('status: done'));
  gateArmed = false;
  assert.equal(await h.session.exitRawMarkdown(), true);

  // 2. While in conflict during source mode, exitRawMarkdown must return false and preserve rawDraft.
  h.session.enterRawMarkdown();
  h.session.setRawMarkdown('---\nstatus: done\n---\n# Raw local edit');
  h.personal.set('a', { id: 'a', content: '# External change', revision: 'rConflict' });
  h.session.handlePersonalWatchChanged('a', 'rConflict');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.save.kind, 'conflict');
  assert.equal(await h.session.exitRawMarkdown(), false);
  assert.equal(h.session.current?.rawDraft, '---\nstatus: done\n---\n# Raw local edit');
  h.session.dispose();
});

test('same-doc overlapping saves serialize without self-conflict, coalesce latest edits, and never blind-retry failures', async () => {
  const firstAck = deferred();
  let callIndex = 0;
  let activeSaves = 0;
  let maxConcurrent = 0;
  const h = makeHarness({
    savePersonal: async (id, content, expectedRevision) => {
      callIndex += 1;
      activeSaves += 1;
      maxConcurrent = Math.max(maxConcurrent, activeSaves);
      try {
        if (callIndex === 1) await firstAck.promise;
        const cur = h.personal.get(id);
        if (!cur) return { kind: 'not_found' };
        if (cur.revision !== expectedRevision) {
          return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
        }
        const nextRev = `${cur.revision}+1`;
        h.personal.set(id, { id, content, revision: nextRev });
        return { kind: 'saved', version: nextRev, diskText: content };
      } finally {
        activeSaves -= 1;
      }
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# A');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1 = h.session.flushSave();

  // Edit twice and fire overlapping flushes (simulating autosave + doc switch) while save1 is in flight.
  h.editor.setBody('# AB');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save2 = h.session.flushSave();

  h.editor.setBody('# ABC');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const switchToB = h.session.openPersonal('b');

  assert.equal(h.savedCalls.length, 1);
  assert.equal(maxConcurrent, 1);

  firstAck.resolve();
  assert.equal(await save1, false);
  assert.equal(await save2, true);
  assert.equal(await switchToB, true);

  assert.equal(maxConcurrent, 1);
  assert.deepEqual(
    h.savedCalls.map((c) => ({ content: c.content, expectedRevision: c.expectedRevision })),
    [
      { content: '# A', expectedRevision: 'rA1' },
      { content: '# ABC', expectedRevision: 'rA1+1' },
    ],
  );
  assert.equal(h.personal.get('a')?.content, '# ABC');
  assert.equal(h.personal.get('a')?.revision, 'rA1+1+1');
  assert.equal(h.session.current?.target.kind, 'personal');
  assert.equal(h.session.current?.target.id, 'b');
  h.session.dispose();

  // Failed in-flight save must not cause a queued waiter to immediately fire another failing write.
  const failGate = deferred();
  const hFail = makeHarness({
    savePersonal: async () => {
      await failGate.promise;
      throw new Error('network_down');
    },
  });
  await hFail.session.openPersonal('a');
  hFail.editor.setBody('# Fail A');
  hFail.session.markEditorUpdated(hFail.editor.getDocJson());
  const fail1 = hFail.session.flushSave();
  hFail.editor.setBody('# Fail AB');
  hFail.session.markEditorUpdated(hFail.editor.getDocJson());
  const fail2 = hFail.session.flushSave();

  failGate.resolve();
  assert.equal(await fail1, false);
  assert.equal(await fail2, false);
  assert.equal(hFail.savedCalls.length, 1);
  assert.equal(hFail.session.current?.save.kind, 'dirty');
  assert.equal(hFail.session.current?.error, 'network_down');
  hFail.session.dispose();
});

test('dispose while a save is in flight flushes newer edits without touching the destroyed editor', async () => {
  const firstAck = deferred();
  const vault = createDraftVault();
  const personal = new Map([['a', { id: 'a', content: '# Note A', revision: 'rA1' }]]);
  let editorDestroyed = false;
  const baseEditor = makeFakeEditor();
  const guardedEditor = {
    ...baseEditor,
    setBody: (next) => baseEditor.setBody(next),
    getDocJson: () => {
      if (editorDestroyed) throw new Error('editor destroyed');
      return baseEditor.getDocJson();
    },
    serializeBody: () => {
      if (editorDestroyed) throw new Error('editor destroyed');
      return baseEditor.serializeBody();
    },
  };

  let callIndex = 0;
  const h = makeHarness({
    vault,
    personal,
    editor: guardedEditor,
    savePersonal: async (id, content, expectedRevision) => {
      callIndex += 1;
      if (callIndex === 1) await firstAck.promise;
      const cur = personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# A');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1 = h.session.flushSave();

  h.editor.setBody('# AB');
  h.session.markEditorUpdated(h.editor.getDocJson());
  h.session.dispose('tab-1', undefined);
  editorDestroyed = true;

  firstAck.resolve();
  await save1;
  await new Promise((r) => setTimeout(r, 0));

  assert.deepEqual(
    h.savedCalls.map((c) => ({ content: c.content, expectedRevision: c.expectedRevision })),
    [
      { content: '# A', expectedRevision: 'rA1' },
      { content: '# AB', expectedRevision: 'rA1+1' },
    ],
  );
  assert.equal(personal.get('a')?.content, '# AB');
  assert.equal(personal.get('a')?.revision, 'rA1+1+1');
  assert.equal(vault.get('personal:a'), undefined);

  const reopened = makeHarness({ vault, personal });
  await reopened.session.openPersonal('a');
  assert.equal(reopened.editor.body, '# AB');
  assert.equal(reopened.session.current?.save.kind, 'clean');
  reopened.session.dispose();
});

test('resolveConflict(false) ignores stale r1 conflict reply for r2 and commits on r2, while unseen r3 still conflicts', async () => {
  // 1. Watch arrives with r2 while r1 save is in flight; user chooses Keep Mine; stale r2 conflict
  // from the r1 save must not undo the choice and the follow-up save must commit on r2.
  const save1Gate = deferred();
  let calls = 0;
  const h = makeHarness({
    savePersonal: async (id, content, expectedRevision) => {
      calls += 1;
      if (calls === 1) await save1Gate.promise;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      h.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# Mine');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const inflight = h.session.flushSave();

  h.personal.set('a', { id: 'a', content: '# Theirs r2', revision: 'rA2' });
  h.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.save.kind, 'conflict');

  h.session.resolveConflict(false);
  save1Gate.resolve();
  await inflight;
  await new Promise((r) => setTimeout(r, 0));

  assert.deepEqual(
    h.savedCalls.map((c) => ({ content: c.content, expectedRevision: c.expectedRevision })),
    [
      { content: '# Mine', expectedRevision: 'rA1' },
      { content: '# Mine', expectedRevision: 'rA2' },
    ],
  );
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(h.personal.get('a')?.content, '# Mine');
  assert.equal(h.personal.get('a')?.revision, 'rA2+1');
  h.session.dispose();

  // 2. If Host advanced further to r3 before the r1 save returned, r3 was never seen by the user
  // and must still enter conflict without overwriting r3.
  const save1GateR3 = deferred();
  let callsR3 = 0;
  const hR3 = makeHarness({
    savePersonal: async (id, content, expectedRevision) => {
      callsR3 += 1;
      if (callsR3 === 1) await save1GateR3.promise;
      const cur = hR3.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      hR3.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await hR3.session.openPersonal('a');
  hR3.editor.setBody('# Mine');
  hR3.session.markEditorUpdated(hR3.editor.getDocJson());
  const inflightR3 = hR3.session.flushSave();

  hR3.personal.set('a', { id: 'a', content: '# Theirs r2', revision: 'rA2' });
  hR3.session.handlePersonalWatchChanged('a', 'rA2');
  await new Promise((r) => setTimeout(r, 0));
  hR3.session.resolveConflict(false);

  hR3.personal.set('a', { id: 'a', content: '# Theirs r3', revision: 'rA3' });
  save1GateR3.resolve();
  await inflightR3;
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(hR3.savedCalls.length, 1);
  assert.equal(hR3.session.current?.save.kind, 'conflict');
  assert.equal(hR3.session.current?.save.externalVersion, 'rA3');
  assert.equal(hR3.personal.get('a')?.content, '# Theirs r3');
  hR3.session.dispose();
});

test('reopening a note while a disposed session is finishing its follow-up save waits cleanly without blocking other notes', async () => {
  const save1Gate = deferred();
  const save2Gate = deferred();
  const vault = createDraftVault();
  const personal = new Map([
    ['a', { id: 'a', content: '# Note A', revision: 'rA1' }],
    ['b', { id: 'b', content: '# Note B', revision: 'rB1' }],
  ]);

  let saveIndex = 0;
  const savePersonal = async (id, content, expectedRevision) => {
    saveIndex += 1;
    if (saveIndex === 1) await save1Gate.promise;
    if (saveIndex === 2) await save2Gate.promise;
    const cur = personal.get(id);
    if (!cur) return { kind: 'not_found' };
    if (cur.revision !== expectedRevision) {
      return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
    }
    const nextRev = `${cur.revision}+1`;
    personal.set(id, { id, content, revision: nextRev });
    return { kind: 'saved', version: nextRev, diskText: content };
  };

  const readPersonal = async (id) => personal.get(id) ?? null;
  const s1 = makeHarness({ vault, personal, readPersonal, savePersonal });
  await s1.session.openPersonal('a');
  s1.editor.setBody('# A');
  s1.session.markEditorUpdated(s1.editor.getDocJson());
  const save1 = s1.session.flushSave();

  s1.editor.setBody('# AB');
  s1.session.markEditorUpdated(s1.editor.getDocJson());
  s1.session.dispose('tab-a', undefined);

  // First save commits A; dispose follow-up starts saving AB and pauses at save2Gate.
  save1Gate.resolve();
  await save1;
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(personal.get('a')?.content, '# A');

  // Opening a different note must not be blocked by note A's pending follow-up save.
  const sOther = makeHarness({ vault, personal, readPersonal, savePersonal });
  assert.equal(await sOther.session.openPersonal('b'), true);
  assert.equal(sOther.editor.body, '# Note B');
  sOther.session.dispose();

  // Switching back to note A while AB is still in flight waits for AB, then opens cleanly.
  const s2 = makeHarness({ vault, personal, readPersonal, savePersonal });
  const reopenPromise = s2.session.openPersonal('a');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(s2.session.loading, true);

  save2Gate.resolve();
  assert.equal(await reopenPromise, true);
  assert.equal(s2.editor.body, '# AB');
  assert.equal(s2.session.current?.save.kind, 'clean');
  assert.equal(s2.session.current?.version, 'rA1+1+1');

  s2.editor.setBody('# ABC');
  s2.session.markEditorUpdated(s2.editor.getDocJson());
  assert.equal(await s2.session.flushSave(), true);
  assert.equal(personal.get('a')?.content, '# ABC');
  assert.equal(s2.session.current?.save.kind, 'clean');
  s2.session.dispose();
});

test('unchanged tags skip clean saves but explicit saves still check the host revision', async () => {
  const content = '---\ntags: [work]\n---\n# A';
  const h = makeHarness({ personal: [['a', { id: 'a', content, revision: 'r1' }]] });
  await h.session.openPersonal('a');
  await h.session.applyTags(['work', 'work']);
  assert.equal(h.savedCalls.length, 0);
  assert.equal(h.session.current.version, 'r1');

  h.personal.set('a', { id: 'a', content: '# newer', revision: 'r2' });
  assert.equal(await h.session.applyFrontmatterMarkdown(content), 'conflict');
  await h.session.applyTags(['work']);
  assert.equal(h.session.current.save.kind, 'conflict');
  assert.equal(h.personal.get('a').content, '# newer');
  h.session.dispose();
});

test('unchanged workspace tags still flush a dirty body', async () => {
  const text = '---\ntags: [work]\n---\n# A';
  const h = makeHarness({ workspace: [['a.md', { text, version: 'v1' }]] });
  await h.session.openWorkspace({
    sessionId: 's1',
    path: { bytesBase64: 'YS5tZA==' },
    parent: null,
    title: 'a.md',
  });
  await h.session.applyTags(['work']);
  assert.equal(h.savedCalls.length, 0);
  h.editor.setBody('# B');
  h.session.markEditorUpdated(h.editor.getDocJson());
  await h.session.applyTags(['work']);
  assert.equal(h.workspace.get('a.md').text, text.replace('# A', '# B'));
  assert.equal(h.savedCalls.length, 1);
  h.session.dispose();
});

test('applyFrontmatterMarkdown preserves untouched body bytes verbatim and reports conflict or save error', async () => {
  const untouchedBody = '* custom bullet\r\n<!-- keep comment -->\r\n';
  const original = `---\r\n# header comment\r\nstatus: idea\r\n---\r\n${untouchedBody}`;
  const personal = new Map([['a', { id: 'a', content: original, revision: 'r1' }]]);

  // Simulate an editor whose serializeBody() would reformat "* " into "- " if mistakenly called.
  const editor = makeFakeEditor();
  editor.serializeBody = () => '- reformatted bullet\n';

  const h = makeHarness({ editor, personal });
  await h.session.openPersonal('a');

  const updated = `---\r\n# header comment\r\nstatus: active\r\n---\r\n${untouchedBody}`;
  const outcome = await h.session.applyFrontmatterMarkdown(updated);
  assert.equal(outcome, 'saved');
  assert.equal(h.personal.get('a')?.content, updated);
  assert.equal(h.session.current?.save.kind, 'clean');

  // Concurrent revision change on Host causes applyFrontmatterMarkdown to return 'conflict'.
  h.personal.set('a', {
    id: 'a',
    content: `---\r\n# header comment\r\nstatus: done\r\n---\r\n${untouchedBody}`,
    revision: 'rExternal',
  });
  const conflictRes = await h.session.applyFrontmatterMarkdown(
    `---\r\n# header comment\r\nstatus: archived\r\n---\r\n${untouchedBody}`,
  );
  assert.equal(conflictRes, 'conflict');
  assert.equal(h.session.current?.save.kind, 'conflict');
  assert.equal(h.session.current?.save.externalVersion, 'rExternal');
  h.session.dispose();
});

test('applyFrontmatterMarkdown returns queued (not failed) when user keeps editing while status save is in flight', async () => {
  const saveGate = deferred();
  let calls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '---\nstatus: idea\n---\n# Body', revision: 'r1' }]],
    savePersonal: async (id, content, expectedRevision) => {
      calls += 1;
      if (calls === 1) await saveGate.promise;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      h.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  const statusSave = h.session.applyFrontmatterMarkdown('---\nstatus: active\n---\n# Body');
  await new Promise((r) => setTimeout(r, 0));

  // User types new body content while the status save RPC is still in flight.
  h.editor.setBody('# Body updated while saving');
  h.session.markEditorUpdated(h.editor.getDocJson());

  saveGate.resolve();
  const res = await statusSave;
  assert.equal(res, 'queued');
  assert.equal(h.session.current?.error, null);
  assert.equal(h.session.current?.save.kind, 'dirty');

  // Follow-up flush persists both the updated status and the new body cleanly.
  assert.equal(await h.session.flushSave(), true);
  assert.equal(
    h.personal.get('a')?.content,
    '---\nstatus: active\n---\n# Body updated while saving',
  );
  h.session.dispose();
});

test('applyFrontmatterMarkdown preserves UTF-8 BOM and newly inserted frontmatter blank-line separator without doubling', async () => {
  const bomPlain = '\uFEFF# Heading\nBody line';
  const h = makeHarness({
    personal: [['a', { id: 'a', content: bomPlain, revision: 'r1' }]],
  });
  await h.session.openPersonal('a');

  // First frontmatter insertion adds blank-line separator and preserves UTF-8 BOM.
  const firstMd = '\uFEFF---\nstatus: idea\n---\n\n# Heading\nBody line';
  assert.equal(await h.session.applyFrontmatterMarkdown(firstMd), 'saved');
  assert.equal(h.personal.get('a')?.content, firstMd);

  // Subsequent status update preserves BOM and single blank line (never doubles gap).
  const secondMd = '\uFEFF---\nstatus: done\n---\n\n# Heading\nBody line';
  assert.equal(await h.session.applyFrontmatterMarkdown(secondMd), 'saved');
  assert.equal(h.personal.get('a')?.content, secondMd);
  h.session.dispose();
});

test('watch echo for in-flight save does not resurrect undone body via diskText fast path', async () => {
  const save1Gate = deferred();
  let calls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# Body A', revision: 'r1' }]],
    savePersonal: async (id, content, expectedRevision) => {
      calls += 1;
      if (calls === 1) await save1Gate.promise;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      h.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  // Edit Body A -> Body B and start saving Body B.
  h.editor.setBody('# Body B');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1 = h.session.flushSave();
  await new Promise((r) => setTimeout(r, 0));

  // User undoes back to Body A while Body B is still in flight.
  h.editor.setBody('# Body A');
  h.session.markEditorUpdated(h.editor.getDocJson());

  // Watch echo arrives early for Body B, advancing doc.diskText to Body B.
  h.personal.set('a', { id: 'a', content: '# Body B', revision: 'r2' });
  h.session.handlePersonalWatchChanged('a', 'r2');
  await new Promise((r) => setTimeout(r, 0));

  // Serialize must read editor body (Body A), never resurrecting undone Body B from diskText!
  assert.equal(h.session.serializeCurrentMarkdown(), '# Body A');

  save1Gate.resolve();
  await save1;
  assert.equal(await h.session.flushSave(), true);
  assert.equal(h.personal.get('a')?.content, '# Body A');
  h.session.dispose();
});

test('completing older in-flight save does not clear newer frontmatterGap, and resolveConflict(true) syncs BOM/gap', async () => {
  const save1Gate = deferred();
  let calls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# Plain', revision: 'r1' }]],
    savePersonal: async (id, content, expectedRevision) => {
      calls += 1;
      if (calls === 1) await save1Gate.promise;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      h.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# Plain edited');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1 = h.session.flushSave();
  await new Promise((r) => setTimeout(r, 0));

  // While save 1 (without frontmatter) is in flight, user sets status -> adds frontmatter + blank line.
  const statusSave = h.session.applyFrontmatterMarkdown('---\nstatus: idea\n---\n\n# Plain edited');
  save1Gate.resolve();
  await save1;
  assert.equal(await statusSave, 'saved');
  assert.equal(h.personal.get('a')?.content, '---\nstatus: idea\n---\n\n# Plain edited');

  // External BOM update enters conflict; accepting it via resolveConflict(true) syncs hasBom.
  h.editor.setBody('# Local edit');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const bomExternal = '\uFEFF---\nstatus: active\n---\n\n# External BOM';
  h.personal.set('a', { id: 'a', content: bomExternal, revision: 'rExtBom' });
  h.session.handlePersonalWatchChanged('a', 'rExtBom');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.save.kind, 'conflict');

  h.session.resolveConflict(true);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.hasBom, true);
  assert.equal(h.session.current?.frontmatterGap, '');
  const nextBom = '\uFEFF---\nstatus: done\n---\n\n# External BOM';
  assert.equal(await h.session.applyFrontmatterMarkdown(nextBom), 'saved');
  assert.equal(h.personal.get('a')?.content, nextBom);
  h.session.dispose();
});

test('applyFrontmatterMarkdown returns aborted (never saved) if document switches while save fails', async () => {
  const saveGate = deferred();
  const h = makeHarness({
    personal: [
      ['a', { id: 'a', content: '---\nstatus: idea\n---\n# A', revision: 'rA1' }],
      ['b', { id: 'b', content: '# B', revision: 'rB1' }],
    ],
    savePersonal: async () => {
      await saveGate.promise;
      return { kind: 'not_found' };
    },
  });

  await h.session.openPersonal('a');
  const statusPromise = h.session.applyFrontmatterMarkdown('---\nstatus: done\n---\n# A');
  await new Promise((r) => setTimeout(r, 0));
  h.session.dispose();
  saveGate.resolve();
  assert.equal(await statusPromise, 'aborted');
});

test('consecutive frontmatter edits on a plain note do not produce a double blank line', async () => {
  const save1Gate = deferred();
  let calls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# Heading\nBody', revision: 'r1' }]],
    savePersonal: async (id, content, expectedRevision) => {
      calls += 1;
      if (calls === 1) await save1Gate.promise;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `${cur.revision}+1`;
      h.personal.set(id, { id, content, revision: nextRev });
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  // 1st edit adds frontmatter + single blank-line separator; save #1 pauses in flight.
  const firstSave = h.session.applyFrontmatterMarkdown('---\nstatus: idea\n---\n\n# Heading\nBody');
  await new Promise((r) => setTimeout(r, 0));

  // 2nd edit updates frontmatter (adds priority) while save #1 is still in flight.
  const secondSave = h.session.applyFrontmatterMarkdown(
    '---\nstatus: idea\npriority: high\n---\n\n# Heading\nBody',
  );

  save1Gate.resolve();
  await firstSave;
  assert.equal(await secondSave, 'saved');
  // Must have EXACTLY ONE blank line between frontmatter and "# Heading", never "\n\n\n".
  assert.equal(
    h.personal.get('a')?.content,
    '---\nstatus: idea\npriority: high\n---\n\n# Heading\nBody',
  );
  h.session.dispose();
});

test('slow readPersonal(rev2) from save #1 watch echo resolving after save #2 (rev3, clean) does not roll back editor', async () => {
  const slowReadRev2 = deferred();
  let readCalls = 0;
  let externalAppliedCount = 0;
  const baseEditor = makeFakeEditor();
  const editor = {
    ...baseEditor,
    get body() {
      return baseEditor.body;
    },
    get highlights() {
      return baseEditor.highlights;
    },
    onExternalApplied() {
      externalAppliedCount += 1;
    },
  };
  const save1Gate = deferred();
  let saveCalls = 0;
  const h = makeHarness({
    editor,
    personal: [['a', { id: 'a', content: '# A', revision: 'r1' }]],
    readPersonal: async (id, personal) => {
      readCalls += 1;
      if (readCalls === 1) return personal.get(id) ?? null;
      // 2nd read is triggered by save #1's watch echo while disk is at r2; delay its RPC reply.
      const snapshot = { ...(personal.get(id) ?? { id, content: '', revision: '' }) };
      await slowReadRev2.promise;
      return snapshot;
    },
    savePersonal: async (id, content, expectedRevision) => {
      saveCalls += 1;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = saveCalls === 1 ? 'r2' : 'r3';
      h.personal.set(id, { id, content, revision: nextRev });
      if (saveCalls === 1) {
        // Host broadcasts WatchEvent::Changed(r2) BEFORE returning notes.edit RPC reply.
        h.session.handlePersonalWatchChanged(id, nextRev);
        await save1Gate.promise;
      }
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  assert.equal(h.session.current?.version, 'r1');

  // User types "B" -> save #1 starts, writes r2, emits Watch(r2) starting slowReadRev2.
  h.editor.setBody('# AB');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1Promise = h.session.flushSave();
  await new Promise((r) => setTimeout(r, 0));

  // User keeps typing "C" while save #1 is still in flight.
  h.editor.setBody('# ABC');
  h.session.markEditorUpdated(h.editor.getDocJson());

  // Save #1 finishes (r2) and save #2 commits "# ABC" (r3, clean).
  save1Gate.resolve();
  await save1Promise;
  assert.equal(await h.session.flushSave(), true);
  assert.equal(h.session.current?.version, 'r3');
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(h.editor.body, '# ABC');

  // Now the delayed readPersonal(r2) resolves: must be dropped with zero rollback or conflict!
  slowReadRev2.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.editor.body, '# ABC');
  assert.equal(h.session.current?.version, 'r3');
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(externalAppliedCount, 0);
  h.session.dispose();
});

test('slow readPersonal(rev2) arriving while user continues typing (dirty) does not trigger spurious conflict', async () => {
  const slowReadRev2 = deferred();
  const save1Gate = deferred();
  let readCalls = 0;
  let saveCalls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# A', revision: 'r1' }]],
    readPersonal: async (id, personal) => {
      readCalls += 1;
      if (readCalls === 1) return personal.get(id) ?? null;
      const snapshot = { ...(personal.get(id) ?? { id, content: '', revision: '' }) };
      await slowReadRev2.promise;
      return snapshot;
    },
    savePersonal: async (id, content, expectedRevision) => {
      saveCalls += 1;
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = `r${saveCalls + 1}`;
      h.personal.set(id, { id, content, revision: nextRev });
      if (saveCalls === 1) {
        h.session.handlePersonalWatchChanged(id, nextRev);
        await save1Gate.promise;
      }
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# AB');
  h.session.markEditorUpdated(h.editor.getDocJson());
  const save1Promise = h.session.flushSave();
  await new Promise((r) => setTimeout(r, 0));

  // User keeps typing while save #1 is in flight, then save #1 finishes and save #2 runs while user types more.
  h.editor.setBody('# ABC');
  h.session.markEditorUpdated(h.editor.getDocJson());
  save1Gate.resolve();
  await save1Promise;
  assert.equal(await h.session.flushSave(), true);

  // User starts typing "# ABCD" (dirty on top of r3) when stale readPersonal(r2) finally arrives.
  h.editor.setBody('# ABCD');
  h.session.markEditorUpdated(h.editor.getDocJson());
  assert.equal(h.session.current?.save.kind, 'dirty');

  slowReadRev2.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.current?.save.kind, 'dirty');
  assert.equal(h.session.current?.version, 'r3');
  assert.equal(h.editor.body, '# ABCD');

  // Next flush saves "# ABCD" cleanly with zero conflict.
  assert.equal(await h.session.flushSave(), true);
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(h.personal.get('a')?.content, '# ABCD');
  h.session.dispose();
});

test('Chinese IME composing during own save watch echo does not roll back or conflict on commit', async () => {
  const save1Gate = deferred();
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# 初始', revision: 'r1' }]],
    savePersonal: async (id, content, expectedRevision) => {
      const cur = h.personal.get(id);
      if (!cur) return { kind: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { kind: 'conflict', externalText: cur.content, externalVersion: cur.revision };
      }
      const nextRev = cur.revision === 'r1' ? 'r2' : 'r3';
      h.personal.set(id, { id, content, revision: nextRev });
      if (nextRev === 'r2') {
        // Watch echo arrives while user is composing the next Chinese word via IME.
        h.session.handlePersonalWatchChanged(id, nextRev);
        await save1Gate.promise;
      }
      return { kind: 'saved', version: nextRev, diskText: content };
    },
  });

  await h.session.openPersonal('a');
  h.editor.setBody('# 第一句');
  h.session.markEditorUpdated(h.editor.getDocJson());

  // User starts IME composition right as autosave #1 fires.
  h.session.setComposing(true);
  const save1Promise = h.session.flushSave();
  // Let readPersonal(r2) resolve into pendingExternal while composing === true.
  await new Promise((r) => setTimeout(r, 0));

  // Save #1 RPC resolves (doc.version becomes r2, save becomes clean).
  save1Gate.resolve();
  assert.equal(await save1Promise, true);
  assert.equal(h.session.current?.version, 'r2');

  // RichEditor commits IME text FIRST (editor.on('update') -> markEditorUpdated),
  // THEN emits CompositionChange(false) -> setComposing(false).
  h.editor.setBody('# 第一句第二句');
  h.session.markEditorUpdated(h.editor.getDocJson());
  h.session.setComposing(false);
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(h.editor.body, '# 第一句第二句');
  assert.equal(h.session.current?.save.kind, 'dirty');
  assert.equal(h.session.current?.version, 'r2');

  // Follow-up save persists the committed Chinese text cleanly.
  assert.equal(await h.session.flushSave(), true);
  assert.equal(h.session.current?.save.kind, 'clean');
  assert.equal(h.personal.get('a')?.content, '# 第一句第二句');
  h.session.dispose();
});

test('real external Agent edit during IME composition or after own save is still applied cleanly', async () => {
  // Part 1: Agent edits to r4 while user is composing; when IME ends without local edits, r4 applies.
  const h1 = makeHarness({
    personal: [['a', { id: 'a', content: '# Start', revision: 'r1' }]],
  });
  await h1.session.openPersonal('a');
  h1.session.setComposing(true);
  h1.personal.set('a', { id: 'a', content: '# Agent updated', revision: 'r4' });
  h1.session.handlePersonalWatchChanged('a', 'r4');
  await new Promise((r) => setTimeout(r, 0));
  // Deferred while composing.
  assert.equal(h1.editor.body, '# Start');

  // IME ends (cancelled / no local edit): Agent's r4 must apply.
  h1.session.setComposing(false);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h1.editor.body, '# Agent updated');
  assert.equal(h1.session.current?.version, 'r4');
  assert.equal(h1.session.current?.save.kind, 'clean');
  h1.session.dispose();

  // Part 2: Agent patches r2 -> r3 right after own save #1 writes r2 (before save #1 RPC returns).
  // Save #1 returning r2 must NOT cancel the newer watch read for Agent's r3!
  const save1Gate = deferred();
  const readR3Gate = deferred();
  let readCount = 0;
  const h2 = makeHarness({
    personal: [['a', { id: 'a', content: '# Start', revision: 'r1' }]],
    readPersonal: async (id, personal) => {
      readCount += 1;
      const snapshot = { ...(personal.get(id) ?? { id, content: '', revision: '' }) };
      if (readCount >= 2 && snapshot.revision === 'r3') {
        await readR3Gate.promise;
      }
      return snapshot;
    },
    savePersonal: async (id, content, expectedRevision) => {
      const cur = h2.personal.get(id);
      if (!cur || cur.revision !== expectedRevision) {
        return {
          kind: 'conflict',
          externalText: cur?.content ?? '',
          externalVersion: cur?.revision ?? '',
        };
      }
      h2.personal.set(id, { id, content, revision: 'r2' });
      h2.session.handlePersonalWatchChanged(id, 'r2');
      // Immediately after save #1 writes r2, Agent writes r3 and broadcasts Watch(r3).
      h2.personal.set(id, { id, content: '# Local + Agent', revision: 'r3' });
      h2.session.handlePersonalWatchChanged(id, 'r3');
      await save1Gate.promise;
      return { kind: 'saved', version: 'r2', diskText: content };
    },
  });
  await h2.session.openPersonal('a');
  h2.editor.setBody('# Local');
  h2.session.markEditorUpdated(h2.editor.getDocJson());
  const save1 = h2.session.flushSave();
  await new Promise((r) => setTimeout(r, 0));

  // Save #1 finishes returning r2 while Agent's readPersonal(r3) is still in flight.
  save1Gate.resolve();
  assert.equal(await save1, true);
  assert.equal(h2.session.current?.version, 'r2');

  // Agent's readPersonal(r3) resolves and applies cleanly.
  readR3Gate.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h2.editor.body, '# Local + Agent');
  assert.equal(h2.session.current?.version, 'r3');
  assert.equal(h2.session.current?.save.kind, 'clean');
  h2.session.dispose();
});

test('openPersonal(sameId) short-circuits when already open and preserves unsaved edits', async () => {
  let readCalls = 0;
  const h = makeHarness({
    personal: [['a', { id: 'a', content: '# Note A', revision: 'rA1' }]],
    readPersonal: async (id, personal) => {
      readCalls += 1;
      return personal.get(id) ?? null;
    },
  });

  await h.session.openPersonal('a');
  assert.equal(readCalls, 1);

  // User types unsaved edits into note A.
  h.editor.setBody('# Note A + unsaved typing');
  h.session.markEditorUpdated(h.editor.getDocJson());
  assert.equal(h.session.current?.save.kind, 'dirty');

  // Re-opening the exact same note ID (e.g. from stageProps.params / link / tool card)
  // must short-circuit without flushing, reloading, or dropping unsaved edits.
  const reopened = await h.session.openPersonal('a');
  assert.equal(reopened, true);
  assert.equal(readCalls, 1);
  assert.equal(h.savedCalls.length, 0);
  assert.equal(h.editor.body, '# Note A + unsaved typing');
  assert.equal(h.session.current?.save.kind, 'dirty');
  h.session.dispose();
});

test('openPersonal(sameId) cancels an in-flight navigation awaiting flushSave so editor stays on A', async () => {
  // Case 1: Click B while A is saving, then click back on A before flushSave resolves.
  const saveGate1 = deferred();
  const h1 = makeHarness({
    personal: [
      ['a', { id: 'a', content: '# Note A', revision: 'rA1' }],
      ['b', { id: 'b', content: '# Note B', revision: 'rB1' }],
    ],
    savePersonal: async (id, content) => {
      await saveGate1.promise;
      h1.personal.set(id, { id, content, revision: 'rA2' });
      return { kind: 'saved', version: 'rA2', diskText: content };
    },
  });
  await h1.session.openPersonal('a');
  h1.editor.setBody('# Note A edited');
  h1.session.markEditorUpdated(h1.editor.getDocJson());

  const navToB = h1.session.openPersonal('b');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(await h1.session.openPersonal('a'), true);

  saveGate1.resolve();
  assert.equal(await navToB, false);
  assert.equal(h1.session.current?.target.kind, 'personal');
  assert.equal(h1.session.current?.target.id, 'a');
  assert.equal(h1.editor.body, '# Note A edited');
  h1.session.dispose();

  // Case 2: Click a workspace file while A is saving, then click back on A before flushSave resolves.
  const saveGate2 = deferred();
  const wsTarget = {
    sessionId: 'sess-1',
    path: { utf8: 'README.md' },
    parent: null,
    title: 'README.md',
  };
  const h2 = makeHarness({
    personal: [['a', { id: 'a', content: '# Note A', revision: 'rA1' }]],
    workspace: [['README.md', { text: '# Readme', version: 'w1' }]],
    savePersonal: async (id, content) => {
      await saveGate2.promise;
      h2.personal.set(id, { id, content, revision: 'rA2' });
      return { kind: 'saved', version: 'rA2', diskText: content };
    },
  });
  await h2.session.openPersonal('a');
  h2.editor.setBody('# Note A edited 2');
  h2.session.markEditorUpdated(h2.editor.getDocJson());

  const navToWs = h2.session.openWorkspace(wsTarget);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(await h2.session.openPersonal('a'), true);

  saveGate2.resolve();
  assert.equal(await navToWs, false);
  assert.equal(h2.session.openError, null);
  assert.equal(h2.session.current?.target.kind, 'personal');
  assert.equal(h2.session.current?.target.id, 'a');
  assert.equal(h2.editor.body, '# Note A edited 2');
  h2.session.dispose();
});

test('failed createPersonal while note B is loading does not leak opening/loading state', async () => {
  const readBGate = deferred();
  const h = makeHarness({
    personal: [
      ['a', { id: 'a', content: '# Note A', revision: 'rA1' }],
      ['b', { id: 'b', content: '# Note B', revision: 'rB1' }],
    ],
    readPersonal: async (id, personal) => {
      if (id === 'b') await readBGate.promise;
      return personal.get(id) ?? null;
    },
    createPersonal: async () => {
      throw new Error('disk full');
    },
  });

  await h.session.openPersonal('a');
  const openB = h.session.openPersonal('b');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.session.loading, true);

  // createPersonal increments openSeq and fails while B is still loading.
  assert.equal(await h.session.createPersonal('New Note'), false);

  // Once readPersonal('b') resolves, B must finish loading and clear opening (loading === false).
  readBGate.resolve();
  assert.equal(await openB, true);
  assert.equal(h.session.loading, false);
  assert.equal(h.session.current?.target.id, 'b');

  // Subsequent edits and saves on B must not be blocked by a leaked opening handle.
  h.editor.setBody('# Note B edited');
  h.session.markEditorUpdated(h.editor.getDocJson());
  assert.equal(h.session.current?.save.kind, 'dirty');
  assert.equal(await h.session.flushSave(), true);
  assert.equal(h.personal.get('b')?.content, '# Note B edited');
  h.session.dispose();
});

test('renaming keeps the parent, fits UTF-8 path limits and preserves daily IDs', () => {
  assert.equal(renamedNoteId('work/ref', ' .. 计划/草稿:*?  .'), 'work/计划-草稿-');
  assert.equal(renamedNoteId('daily/2026-02-03', 'Trip'), 'daily/2026-02-03');
  assert.equal(renamedNoteId('work/2026-02-03', 'Trip'), 'work/Trip');
  assert.equal(renamedNoteId('abc', '...'), null);
  assert.equal(renamedNoteId('abc', '笔'.repeat(43)), '笔'.repeat(42));
});

test('deleting a subtree forgets moved drafts and tab targets but keeps siblings', () => {
  const vault = createDraftVault();
  for (const id of ['work/a', 'work/b']) {
    vault.save('personal:' + id, {
      editVersion: vault.nextVersion(),
      markdown: id,
      baseVersion: 'r1',
      hasConflict: false,
      error: null,
    });
    vault.setTab(id, { params: null, target: { kind: 'personal', id } });
  }
  vault.migratePersonalId('work/a', 'work/archive/a');
  assert.equal(vault.getTab('work/a').target.id, 'work/archive/a');
  vault.forgetPersonal(new Set(['work/archive/a']));
  assert.equal(vault.getTab('work/a'), undefined);
  assert.deepEqual(
    vault.allDrafts().map((draft) => draft.markdown),
    ['work/b'],
  );
  assert.equal(vault.getTab('work/b').target.id, 'work/b');
});
