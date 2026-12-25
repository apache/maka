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
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import esbuild from 'esbuild';

const cleanupHandlers = [];
const globalKeyBindings = new Map();
let activeObserver = null;
let batchDepth = 0;
const pendingEffects = new Set();

function flushBatch() {
  while (pendingEffects.size > 0) {
    const queued = [...pendingEffects];
    pendingEffects.clear();
    for (const run of queued) run();
  }
}

function createReactiveNsh() {
  const signal = (initial) => {
    let value = initial;
    const subs = new Set();
    const read = () => {
      if (activeObserver) activeObserver.track(subs);
      return value;
    };
    read.set = (next) => {
      if (Object.is(value, next)) return;
      value = next;
      if (batchDepth > 0) {
        for (const run of subs) pendingEffects.add(run);
      } else {
        for (const run of [...subs]) run();
      }
    };
    read.update = (fn) => read.set(fn(value));
    return read;
  };
  const effect = (fn) => {
    let disposed = false;
    let teardown;
    const tracked = new Set();
    const clearTracked = () => {
      for (const subs of tracked) subs.delete(run);
      tracked.clear();
    };
    const run = () => {
      if (disposed) return;
      if (typeof teardown === 'function') {
        const prev = teardown;
        teardown = undefined;
        prev();
      }
      clearTracked();
      const prevObserver = activeObserver;
      activeObserver = {
        track(subs) {
          subs.add(run);
          tracked.add(subs);
        },
      };
      try {
        teardown = fn();
      } finally {
        activeObserver = prevObserver;
      }
    };
    run();
    cleanupHandlers.push(() => {
      disposed = true;
      clearTracked();
      if (typeof teardown === 'function') {
        const prev = teardown;
        teardown = undefined;
        prev();
      }
    });
  };
  const batch = (fn) => {
    batchDepth += 1;
    try {
      return fn();
    } finally {
      batchDepth -= 1;
      if (batchDepth === 0) flushBatch();
    }
  };
  return {
    signal,
    computed: (fn) => fn,
    batch,
    effect,
    cleanup(fn) {
      cleanupHandlers.push(fn);
    },
    inputAction: (fn, arg) => () => fn(arg),
    keymap: {
      label: (key) => key,
      bind(key, handler) {
        const list = globalKeyBindings.get(key) ?? [];
        list.push(handler);
        globalKeyBindings.set(key, list);
        return () => {
          const next = globalKeyBindings.get(key)?.filter((item) => item !== handler);
          if (next && next.length > 0) globalKeyBindings.set(key, next);
          else globalKeyBindings.delete(key);
        };
      },
    },
    platform: { os: 'macos', desktop: true, idiom: 'desktop' },
    windowSize: () => ({ width: 1200, height: 800 }),
    List: () => null,
    Overlay: () => null,
    Text: () => null,
    View: () => null,
    Input: () => null,
  };
}

globalThis.__makaCompletionTestNsh = createReactiveNsh();
globalThis.__makaCompletionTestHost = { rootId: 'root-local', systemLocale: 'en' };

registerHooks({
  resolve(specifier, ctx, nextResolve) {
    if (specifier === 'nsh') return { url: 'maka-cc-test:///nsh', shortCircuit: true };
    if (specifier === 'nsh/base') return { url: 'maka-cc-test:///nsh-base', shortCircuit: true };
    if (specifier === 'maka/host') return { url: 'maka-cc-test:///maka-host', shortCircuit: true };
    if (specifier.endsWith('/app/ui')) return { url: 'maka-cc-test:///ui', shortCircuit: true };
    if (specifier.endsWith('/app/Icon')) return { url: 'maka-cc-test:///icon', shortCircuit: true };
    if (specifier.endsWith('/app/composerPaste'))
      return { url: 'maka-cc-test:///composer-paste', shortCircuit: true };
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && ctx.parentURL) {
      try {
        return nextResolve(specifier, ctx);
      } catch {
        const base = new URL(specifier, ctx.parentURL);
        const raw = fileURLToPath(base);
        for (const candidate of [raw.replace(/\.js$/, '.ts'), `${raw}.ts`, `${raw}.tsx`]) {
          if (existsSync(candidate))
            return { url: pathToFileURL(candidate).href, shortCircuit: true };
        }
      }
    }
    return nextResolve(specifier, ctx);
  },
  load(url, ctx, nextLoad) {
    if (url === 'maka-cc-test:///nsh') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaCompletionTestNsh; export const { signal, computed, batch, cleanup, effect, inputAction, keymap, platform, windowSize, List, Overlay, Text, View } = api;',
      };
    }
    if (url === 'maka-cc-test:///nsh-base') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const { Input } = globalThis.__makaCompletionTestNsh;',
      };
    }
    if (url === 'maka-cc-test:///maka-host') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = globalThis.__makaCompletionTestHost;',
      };
    }
    if (url === 'maka-cc-test:///ui') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'export const AnimatedOverlay = () => null; export const Button = () => null; export const C = {}; export const captionTextStyle = {}; export const controlDisabledStyle = {}; export const floatingStyle = {}; export const fontSizes = {}; export const lineWidth = () => 1; export const menuDetailTextStyle = {}; export const menuLabelStyle = {}; export const menuRowHoverStyle = {}; export const menuRowStyle = {}; export const menuSeparatorStyle = {}; export const radius = (value) => value; export const singleLineText = {}; export const stateLayer = () => ({});',
      };
    }
    if (url === 'maka-cc-test:///icon') {
      return { format: 'module', shortCircuit: true, source: 'export const Icon = () => null;' };
    }
    if (url === 'maka-cc-test:///composer-paste') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'export const createComposerPaste = () => ({ bindClipboard() {}, pasteFiles() {} });',
      };
    }
    if (url.endsWith('.tsx')) {
      const filename = fileURLToPath(url);
      const transformed = esbuild.transformSync(readFileSync(filename, 'utf8'), {
        loader: 'tsx',
        format: 'esm',
        jsx: 'transform',
        jsxFactory: 'globalThis.__jsx',
        jsxFragment: 'globalThis.__jsxFrag',
        sourcefile: filename,
      });
      return { format: 'module', shortCircuit: true, source: transformed.code };
    }
    return nextLoad(url, ctx);
  },
});

const { batch, signal } = globalThis.__makaCompletionTestNsh;
const { createComposerCompletion } = await import(
  '../../../../plugins/agent/composer/ui/ComposerCompletion.tsx'
);
const { sameBackend } = await import('../app/modelSelection.ts');

function drainCleanups() {
  while (cleanupHandlers.length > 0) cleanupHandlers.pop()();
  globalKeyBindings.clear();
}

function pressGlobal(key) {
  const handlers = globalKeyBindings.get(key) ?? [];
  const handler = handlers.at(-1);
  if (handler) handler();
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) await Promise.resolve();
}

function makeModelBackend(overrides = {}) {
  return {
    kind: 'model',
    connectionId: 'conn-1',
    modelId: 'gpt-5',
    thinkingLevel: 'high',
    serviceTier: null,
    ...overrides,
  };
}

function makeReadyDetails(selection) {
  return {
    kind: 'ready',
    choice: {
      selection,
      sourceName: 'OpenAI',
      label: selection.kind === 'model' ? selection.modelId : selection.selection.executor,
      thinkingLevels: ['low', 'high'],
    },
  };
}

function createEditorHarness(draft) {
  const keyBindings = new Map();
  const composing = signal(false);
  const focused = signal(true);
  const editor = {
    value: draft,
    composing,
    focused,
    focus() {
      focused.set(true);
    },
    blur() {
      focused.set(false);
    },
    bindKey(key, handler) {
      const list = keyBindings.get(key) ?? [];
      list.push(handler);
      keyBindings.set(key, list);
      return () => {
        const next = keyBindings.get(key)?.filter((item) => item !== handler);
        if (next && next.length > 0) keyBindings.set(key, next);
        else keyBindings.delete(key);
      };
    },
    replaceRange({ start, end, text }) {
      const current = draft();
      draft.set(current.slice(0, start) + text + current.slice(end));
      return true;
    },
  };
  return {
    editor,
    press(key) {
      const handlers = keyBindings.get(key) ?? [];
      const handler = handlers.at(-1);
      if (handler) handler();
    },
  };
}

function createSessionHarness(initial = {}) {
  const draft = signal(initial.draft ?? '');
  const editable = signal(true);
  const workspace = signal(initial.workspace ?? '/repo');
  const backend = signal(initial.backend ?? makeModelBackend());
  const modelDetails = signal(initial.modelDetails ?? makeReadyDetails(backend()));
  const promptHistory = signal(initial.promptHistory ?? ['initial prompt']);
  const restoring = signal(false);
  const run = signal('running');

  const counts = {
    files: 0,
    fileCloses: 0,
    sessions: 0,
    roles: 0,
    notes: 0,
    skills: 0,
  };

  let fileEntries = initial.fileEntries ?? [
    { kind: 'file', path: { bytesBase64: Buffer.from('src/app.ts').toString('base64') } },
    { kind: 'file', path: { bytesBase64: Buffer.from('src/api.ts').toString('base64') } },
  ];
  let deferredSecondChunk = null;

  const session = {
    sessionId: initial.sessionId ?? 'session-1',
    draft,
    changeDraft: (text) => draft.set(text),
    editable,
    workspace,
    backend,
    modelDetails,
    promptHistory,
    run,
    attachments: {
      restoring,
      open() {},
    },
    submit() {},
    sendRendered() {},
    completion: {
      files: async (_query, _dir) => {
        counts.files += 1;
        let step = 0;
        return {
          async next() {
            if (step === 0) {
              step = 1;
              return { entries: fileEntries };
            }
            if (step === 1 && deferredSecondChunk) {
              step = 2;
              const wait = deferredSecondChunk;
              deferredSecondChunk = null;
              return await wait.promise;
            }
            return null;
          },
          async close() {
            counts.fileCloses += 1;
          },
        };
      },
      pathLabel: (path) => Buffer.from(path.bytesBase64, 'base64').toString('utf8'),
      sessions: async () => {
        counts.sessions += 1;
        return [
          {
            id: 'session-2',
            kind: 'agent',
            title: 'Other session',
            workspace: { path: '/repo' },
          },
        ];
      },
      roles: async () => {
        counts.roles += 1;
        return [];
      },
      notes: async () => {
        counts.notes += 1;
        return [];
      },
      skills: async ({ backend: usedBackend, query }) => {
        counts.skills += 1;
        const suffix = usedBackend.kind === 'model' ? usedBackend.modelId : 'exec';
        return {
          skills: [
            {
              reference: `skill:${suffix}:alpha:${query}`,
              invocation: '$alpha ',
              name: `alpha-${suffix}`,
              description: 'First skill',
            },
            {
              reference: `skill:${suffix}:beta:${query}`,
              invocation: '$beta ',
              name: `beta-${suffix}`,
              description: 'Second skill',
            },
          ],
        };
      },
    },
  };

  return {
    session,
    draft,
    editable,
    workspace,
    backend,
    modelDetails,
    promptHistory,
    restoring,
    counts,
    holdSecondFileChunk() {
      let resolve;
      const promise = new Promise((res) => {
        resolve = res;
      });
      deferredSecondChunk = { promise, resolve };
      return resolve;
    },
    setFileEntries(next) {
      fileEntries = next;
    },
  };
}

test('sameBackend treats newly deserialized equivalent model and executor objects as equal', () => {
  assert.equal(
    sameBackend(
      {
        kind: 'model',
        connectionId: 'c1',
        modelId: 'm1',
        thinkingLevel: 'high',
        serviceTier: null,
      },
      { kind: 'model', connectionId: 'c1', modelId: 'm1', thinkingLevel: 'high' },
    ),
    true,
  );
  assert.equal(
    sameBackend(
      { kind: 'model', connectionId: 'c1', modelId: 'm1', thinkingLevel: 'high' },
      { kind: 'model', connectionId: 'c1', modelId: 'm2', thinkingLevel: 'high' },
    ),
    false,
  );
  assert.equal(
    sameBackend(
      {
        kind: 'executor',
        selection: {
          executor: 'codex',
          settings: { model: 'o3', thinkingLevel: 'high', runtime: null },
        },
      },
      {
        kind: 'executor',
        selection: {
          executor: 'codex',
          settings: { model: 'o3', thinkingLevel: 'high' },
        },
      },
    ),
    true,
  );
  assert.equal(
    sameBackend(
      {
        kind: 'executor',
        selection: { executor: 'codex', settings: { model: 'o3', thinkingLevel: 'high' } },
      },
      {
        kind: 'executor',
        selection: { executor: 'codex', settings: { model: 'o3', thinkingLevel: 'low' } },
      },
    ),
    false,
  );
});

test('@ reference picker keeps selection and live stream open during active session refreshes', async () => {
  try {
    const harness = createSessionHarness({ draft: '@src/a' });
    const releaseSecondChunk = harness.holdSecondFileChunk();
    const sessionSig = signal(harness.session);
    const commands = signal([]);
    const active = signal(true);
    const { editor, press } = createEditorHarness(harness.draft);
    const scrollCalls = [];

    const completion = createComposerCompletion({
      session: sessionSig,
      pending: () => null,
      commands,
      active,
    });
    completion.list({
      scrollToIndex(arg) {
        scrollCalls.push(arg);
      },
    });
    completion.attach(harness.session.sessionId, editor);
    completion.selection(harness.session, { start: 6, end: 6 });

    await flushMicrotasks();

    assert.equal(completion.opened()?.source, 'references');
    assert.equal(harness.counts.files, 1);
    assert.equal(harness.counts.fileCloses, 0);
    assert.equal(harness.counts.sessions, 1);
    assert.equal(harness.counts.roles, 1);
    assert.equal(harness.counts.notes, 1);
    assert.ok(completion.rows().length >= 3);

    press('down');
    assert.equal(completion.index(), 1);
    const serialBefore = completion.opened()?.serial;
    const scrollCountBefore = scrollCalls.length;
    const rowsBefore = completion.rows().map((row) => row.id);

    // Simulate active-session background churn: fresh backend objects, model state flicker,
    // streaming promptHistory array churn, and recomputed commands.
    harness.backend.set(makeModelBackend());
    harness.backend.set(makeModelBackend({ modelId: 'claude-sonnet' }));
    harness.modelDetails.set({ kind: 'loading' });
    harness.modelDetails.set(makeReadyDetails(makeModelBackend({ modelId: 'claude-sonnet' })));
    harness.promptHistory.set(['initial prompt', 'new streamed prompt']);
    commands.set([
      {
        id: 'cmd:stop',
        title: 'Stop',
        trigger: 'stop',
        run() {},
      },
    ]);

    await flushMicrotasks();

    assert.equal(completion.opened()?.serial, serialBefore);
    assert.equal(completion.index(), 1);
    assert.equal(harness.counts.fileCloses, 0);
    assert.deepEqual(
      completion.rows().map((row) => row.id),
      rowsBefore,
    );
    assert.equal(harness.counts.files, 1);
    assert.equal(harness.counts.sessions, 1);
    assert.equal(scrollCalls.length, scrollCountBefore);

    // The in-flight file stream completes cleanly and appends without resetting selection.
    releaseSecondChunk({
      entries: [
        { kind: 'file', path: { bytesBase64: Buffer.from('src/extra.ts').toString('base64') } },
      ],
    });
    await flushMicrotasks();

    assert.equal(completion.index(), 1);
    assert.equal(completion.rows().length, rowsBefore.length + 1);
    assert.equal(harness.counts.fileCloses, 1);

    // Real query change still re-queries and resets selection to 0.
    batch(() => {
      harness.draft.set('@src/ap');
      completion.selection(harness.session, { start: 7, end: 7 });
    });
    await flushMicrotasks();

    assert.equal(harness.counts.files, 2);
    assert.equal(completion.index(), 0);
    assert.notEqual(completion.opened()?.serial, serialBefore);

    // Workspace change also re-queries file/reference completions.
    const serialAfterQuery = completion.opened()?.serial;
    harness.workspace.set('/repo-other');
    await flushMicrotasks();

    assert.equal(harness.counts.files, 3);
    assert.notEqual(completion.opened()?.serial, serialAfterQuery);
  } finally {
    drainCleanups();
  }
});

test('skill and slash completions ignore equivalent backend/command churn but re-query on real model changes', async () => {
  try {
    const initialBackend = makeModelBackend();
    const harness = createSessionHarness({
      draft: '$al',
      backend: initialBackend,
      modelDetails: makeReadyDetails(initialBackend),
    });
    const sessionSig = signal(harness.session);
    const makeStopCommand = () => ({
      id: 'cmd:stop',
      title: 'Stop',
      trigger: 'stop',
      run() {},
    });
    const commands = signal([makeStopCommand()]);
    const active = signal(true);
    const { editor, press } = createEditorHarness(harness.draft);

    const completion = createComposerCompletion({
      session: sessionSig,
      pending: () => null,
      commands,
      active,
    });
    completion.attach(harness.session.sessionId, editor);
    completion.selection(harness.session, { start: 3, end: 3 });

    await flushMicrotasks();
    assert.equal(completion.opened()?.source, 'skills');
    assert.equal(harness.counts.skills, 1);
    press('down');
    assert.equal(completion.index(), 1);

    // Equivalent fresh backend object (even with omitted optional fields) must not reset or re-query.
    const equivalentBackend = {
      kind: 'model',
      connectionId: 'conn-1',
      modelId: 'gpt-5',
      thinkingLevel: 'high',
    };
    harness.backend.set(equivalentBackend);
    harness.modelDetails.set(makeReadyDetails(equivalentBackend));
    await flushMicrotasks();

    assert.equal(harness.counts.skills, 1);
    assert.equal(completion.index(), 1);

    // Real model switch must re-query skills and update rows.
    const nextBackend = makeModelBackend({ modelId: 'gpt-6' });
    harness.backend.set(nextBackend);
    harness.modelDetails.set(makeReadyDetails(nextBackend));
    await flushMicrotasks();

    assert.equal(harness.counts.skills, 2);
    assert.equal(completion.index(), 0);
    assert.equal(completion.rows()[0]?.title, 'alpha-gpt-6');

    // Switch to leading slash completion: recomputed command wrappers with identical metadata
    // must not reset selection or re-query skills, whereas adding a new command updates rows.
    batch(() => {
      harness.draft.set('/st');
      completion.selection(harness.session, { start: 3, end: 3 });
    });
    await flushMicrotasks();

    assert.equal(completion.opened()?.source, 'slash');
    assert.equal(harness.counts.skills, 3);
    press('down');
    assert.equal(completion.index(), 1);

    commands.set([makeStopCommand()]);
    await flushMicrotasks();

    assert.equal(harness.counts.skills, 3);
    assert.equal(completion.index(), 1);

    commands.set([
      makeStopCommand(),
      { id: 'cmd:status', title: 'Status', trigger: 'status', run() {} },
    ]);
    await flushMicrotasks();

    assert.equal(harness.counts.skills, 4);
    assert.equal(completion.index(), 0);
    assert.ok(completion.rows().some((row) => row.id === 'command:cmd:status'));
  } finally {
    drainCleanups();
  }
});

test('add menu and prompt history stay stable during streaming churn yet refresh on real state changes', async () => {
  try {
    const harness = createSessionHarness({
      draft: '',
      promptHistory: [],
    });
    const sessionSig = signal(harness.session);
    const commands = signal([]);
    const active = signal(true);
    const { editor, press } = createEditorHarness(harness.draft);

    const completion = createComposerCompletion({
      session: sessionSig,
      pending: () => null,
      commands,
      active,
    });
    completion.attach(harness.session.sessionId, editor);
    completion.selection(harness.session, { start: 0, end: 0 });

    // Open + menu while promptHistory is empty.
    completion.toggleAdd({ owner: harness.session.sessionId });
    assert.equal(completion.opened()?.source, 'add');
    assert.equal(
      completion.rows().some((row) => row.id === 'add:history'),
      false,
    );

    // First prompt arrives -> + menu should reveal Prompt history.
    harness.promptHistory.set(['first prompt', 'second prompt']);
    assert.equal(
      completion.rows().some((row) => row.id === 'add:history'),
      true,
    );

    // Move selection down in + menu; subsequent streaming array churn with non-empty history
    // must not reset selection.
    press('down');
    assert.equal(completion.index(), 1);
    const addSerial = completion.opened()?.serial;

    harness.promptHistory.set(['first prompt', 'second prompt', 'third prompt']);
    assert.equal(completion.opened()?.serial, addSerial);
    assert.equal(completion.index(), 1);

    // Open prompt history snapshot and move selection via the focused query input.
    completion.openHistory(harness.session);
    assert.equal(completion.opened()?.source, 'history');
    assert.equal(completion.rows().length, 3);
    completion.queryInput({
      focus() {
        completion.queryFocused.set(true);
      },
      blur() {
        completion.queryFocused.set(false);
      },
      setSelection() {},
    });
    pressGlobal('down');
    assert.equal(completion.index(), 1);
    const historySerial = completion.opened()?.serial;

    // Background messages & backend updates while browsing history must not disturb selection.
    harness.promptHistory.set(['first prompt', 'second prompt', 'third prompt', 'fourth prompt']);
    harness.backend.set(makeModelBackend({ modelId: 'other-model' }));
    assert.equal(completion.opened()?.serial, historySerial);
    assert.equal(completion.index(), 1);
    assert.equal(completion.rows().length, 3);

    // Explicitly re-opening history takes a fresh snapshot with the newly arrived prompt.
    completion.openHistory(harness.session);
    assert.notEqual(completion.opened()?.serial, historySerial);
    assert.equal(completion.rows().length, 4);
    assert.equal(completion.index(), 0);
  } finally {
    drainCleanups();
  }
});

test('explicit files picker ignores model churn and re-queries on query or workspace changes', async () => {
  try {
    const harness = createSessionHarness({ draft: '' });
    const sessionSig = signal(harness.session);
    const commands = signal([]);
    const active = signal(true);
    const { editor } = createEditorHarness(harness.draft);

    const completion = createComposerCompletion({
      session: sessionSig,
      pending: () => null,
      commands,
      active,
    });
    completion.attach(harness.session.sessionId, editor);
    completion.selection(harness.session, { start: 0, end: 0 });
    completion.toggleAdd({ owner: harness.session.sessionId });
    const filesRow = completion.rows().find((row) => row.id === 'add:files');
    assert.ok(filesRow);
    completion.accept(filesRow.action);
    await flushMicrotasks();

    assert.equal(completion.opened()?.source, 'files');
    assert.equal(harness.counts.files, 1);
    completion.queryInput({
      focus() {
        completion.queryFocused.set(true);
      },
      blur() {
        completion.queryFocused.set(false);
      },
      setSelection() {},
    });
    pressGlobal('down');
    assert.equal(completion.index(), 1);
    const serialBefore = completion.opened()?.serial;

    harness.backend.set(makeModelBackend({ modelId: 'other-model' }));
    harness.modelDetails.set({ kind: 'loading' });
    await flushMicrotasks();

    assert.equal(completion.opened()?.serial, serialBefore);
    assert.equal(completion.index(), 1);
    assert.equal(harness.counts.files, 1);

    completion.query.set('src/a');
    await flushMicrotasks();
    assert.equal(harness.counts.files, 2);
    assert.equal(completion.index(), 0);
  } finally {
    drainCleanups();
  }
});
