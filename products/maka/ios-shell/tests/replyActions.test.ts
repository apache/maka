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
import { Buffer } from 'node:buffer';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import type { AgentHistoryChunk } from '../app/bridge';
import type { HistoryRow } from '../app/state/chat';
import {
  canShowReplyActions,
  canShowSenderMenu,
  moreReplyMenuItems,
} from '../app/screens/chats/replyActions.ts';

function row(text: string, fields: Partial<AgentHistoryChunk> = {}): HistoryRow {
  const first: AgentHistoryChunk = {
    importedTurn: null,
    role: 'assistant',
    field: 'body',
    tool: null,
    finalOutput: true,
    turnId: 'turn-1',
    position: { kind: 'live', sequence: 1, itemIndex: 0, fact: 'fact-1' },
    order: { path: [], itemIndex: 0 },
    offset: 0,
    totalBytes: Buffer.byteLength(text, 'utf8'),
    text,
    ...fields,
  };
  return { key: text, first, last: first, text };
}

const completeRow = (value: HistoryRow) =>
  value.first.offset === 0 &&
  value.last.offset + Buffer.byteLength(value.last.text, 'utf8') === value.last.totalBytes;

test('sender menu and bottom reply actions stay decoupled for historical, live, and folded turns', () => {
  const completed = row('done');
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [completed] },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    true,
  );

  // Unterminated historical turns keep both the sender menu and bottom action row.
  const unterminated = row('historical', {
    runId: 'old-run',
    timing: { startedAt: 1, finished: null },
  });
  for (const activeRunId of [null, 'other-run']) {
    assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
    assert.equal(
      canShowReplyActions({
        selecting: false,
        hasReply: true,
        turn: { bodies: [unterminated] },
        activeRunId,
        isCompleteRow: completeRow,
      }),
      true,
    );
  }

  // Only the active run with unfinished timing hides the bottom action row while keeping the sender menu.
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [unterminated] },
      activeRunId: 'old-run',
      isCompleteRow: completeRow,
    }),
    false,
  );

  // Folded partial-chunk turns stay actionable so withReply can load full bytes on demand.
  const partial = row('partial', { offset: 1 });
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [partial], folded: partial.first },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    true,
  );

  // Non-folded incomplete chunks hide the bottom row while leaving the sender menu available.
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [partial] },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    false,
  );

  // Multi-selection and turns without reply content disable both surfaces.
  assert.equal(canShowSenderMenu({ selecting: true, hasReply: true }), false);
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: false }), false);
  assert.equal(
    canShowReplyActions({
      selecting: true,
      hasReply: true,
      turn: { bodies: [completed] },
      isCompleteRow: completeRow,
    }),
    false,
  );
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: false,
      turn: { bodies: [completed] },
      isCompleteRow: completeRow,
    }),
    false,
  );
});

test('More menu removes Copy reply and Share while keeping the other reply actions', () => {
  const menu = [
    { id: 'quote', label: 'Add to quotes' },
    { id: 'copy', label: 'Copy reply' },
    { id: 'details', label: 'Details' },
    { id: 'share:turn-1', label: 'Share or export full reply…' },
    { id: 'ask-side', label: 'Ask Side Question' },
    { id: 'fork', label: 'Fork from this turn' },
    { id: 'select-multiple', label: 'Select messages' },
  ];
  assert.deepEqual(
    moreReplyMenuItems(menu, 'share:turn-1').map((item) => item.id),
    ['quote', 'details', 'ask-side', 'fork', 'select-multiple'],
  );
});

type VNode = { type: unknown; props: Record<string, unknown>; children: unknown[] };

function h(type: unknown, props: Record<string, unknown> | null, ...children: unknown[]): VNode {
  return { type, props: props ?? {}, children };
}

function flatten(node: unknown, out: unknown[] = []): unknown[] {
  if (node == null || typeof node === 'boolean') return out;
  if (Array.isArray(node)) {
    for (const item of node) flatten(item, out);
    return out;
  }
  if (typeof node === 'object' && 'type' in (node as VNode)) {
    const vnode = node as VNode;
    if (vnode.type === 'Fragment') {
      flatten(vnode.children, out);
      return out;
    }
    if (typeof vnode.type === 'function') {
      const rendered = (vnode.type as (props: Record<string, unknown>) => unknown)({
        ...vnode.props,
        children: vnode.children.length <= 1 ? vnode.children[0] : vnode.children,
      });
      flatten(rendered, out);
      return out;
    }
    out.push(vnode);
    return out;
  }
  out.push(node);
  return out;
}

function findNodes(
  node: unknown,
  predicate: (vnode: VNode) => boolean,
  out: VNode[] = [],
): VNode[] {
  for (const item of flatten(node)) {
    if (item && typeof item === 'object' && 'type' in (item as VNode)) {
      const vnode = item as VNode;
      if (predicate(vnode)) out.push(vnode);
      findNodes(vnode.children, predicate, out);
      if (vnode.props.trigger) findNodes(vnode.props.trigger, predicate, out);
      if (vnode.props.preview) findNodes(vnode.props.preview, predicate, out);
    }
  }
  return out;
}

function vnodeHasLabel(node: unknown, label: string): boolean {
  if (!node || typeof node !== 'object' || !('type' in (node as VNode))) return false;
  const vnode = node as VNode;
  return (
    vnode.props.accessibilityLabel === label ||
    findNodes(vnode, (v) => v.props.accessibilityLabel === label).length > 0
  );
}

function textOf(node: unknown): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (node && typeof node === 'object' && 'type' in (node as VNode)) {
    const vnode = node as VNode;
    if (typeof vnode.type === 'function') {
      return textOf(
        (vnode.type as (props: Record<string, unknown>) => unknown)({
          ...vnode.props,
          children: vnode.children.length <= 1 ? vnode.children[0] : vnode.children,
        }),
      );
    }
    return textOf(vnode.children);
  }
  return '';
}

async function bundleWithBoundary(entry: string) {
  const result = await build({
    entryPoints: [entry],
    bundle: true,
    write: false,
    format: 'esm',
    platform: 'node',
    jsx: 'transform',
    jsxFactory: 'globalThis.__testH',
    jsxFragment: '"Fragment"',
    plugins: [
      {
        name: 'nsh-boundary',
        setup(b) {
          b.onResolve(
            { filter: /^(nsh|nsh\/base|nsh\/i18n|nsh\/mobile|nsh-extra|maka\/host|buffer)$/ },
            (args) => ({ path: args.path, namespace: 'stub' }),
          );
          b.onResolve({ filter: /\/state\/(chat|hostPool|preferences)$/ }, (args) => ({
            path: args.path,
            namespace: 'stub',
          }));
          b.onResolve({ filter: /\/locale$/ }, (args) => ({
            path: args.path,
            namespace: 'stub',
          }));
          b.onResolve({ filter: /CodeBlockModal$/ }, (args) => ({
            path: args.path,
            namespace: 'stub',
          }));
          b.onResolve({ filter: /\/ui$/ }, (args) => ({
            path: args.path,
            namespace: 'stub',
          }));
          b.onResolve({ filter: /theme\/tokens$/ }, (args) => ({
            path: args.path,
            namespace: 'stub',
          }));
          b.onLoad({ filter: /.*/, namespace: 'stub' }, (args) => {
            if (args.path === 'buffer') {
              return {
                contents: 'export { Buffer } from "node:buffer";',
                loader: 'js',
              };
            }
            if (args.path === 'nsh') {
              return {
                contents: `
                  export const signal = (initial) => {
                    let value = initial;
                    const read = () => value;
                    read.set = (next) => { value = next; };
                    read.update = (fn) => { value = fn(value); };
                    return read;
                  };
                  export const computed = (fn) => fn;
                  export const effect = () => {};
                  export const cleanup = () => {};
                  export const batch = (fn) => fn();
                  export const untracked = (fn) => fn();
                  export const fontScale = () => 1;
                  export const windowSize = () => ({ width: 390, height: 844 });
                  export const reduceMotion = () => false;
                  export const createAnimatedValue = (v) => ({ value: v });
                  export const token = (name) => name;
                  export const mount = (fn) => { globalThis.__mounted = fn; };
                  export const host = { on: () => () => {}, send: () => {}, query: async () => ({}), command: async () => ({}), subscribe: () => () => {} };
                  export const lifecycle = () => 'active';
                  export const network = () => ({ connected: true });
                  export const openUrl = async () => {};
                  export const UrlScheme = { onOpen: () => () => {} };
                  export const setColorScheme = () => {};
                  export const Storage = { get: async () => null, set: async () => {} };
                  export const LayoutAnimation = { configureNext: () => {} };
                  export const resource = () => [() => undefined, { refetch: () => {} }];
                  export const View = 'View';
                  export const Text = 'Text';
                  export const Image = 'Image';
                  export const Scroll = 'Scroll';
                  export const Clipboard = {
                    writeText: async (text) => {
                      globalThis.__clipboard.push(text);
                      return 'ok';
                    },
                  };
                `,
                loader: 'js',
              };
            }
            if (args.path === 'nsh/base') {
              return {
                contents: `
                  export const ContextMenu = 'ContextMenu';
                  export const MenuButton = 'MenuButton';
                  export const TextView = { parse: () => ({ blocks: [] }) };
                  export const AlertDialog = { show: async () => ({ action: 'cancel' }) };
                `,
                loader: 'js',
              };
            }
            if (args.path === 'nsh/i18n') {
              return { contents: 'export const setLocale = () => {};', loader: 'js' };
            }
            if (args.path === 'nsh/mobile') {
              return {
                contents:
                  'export const hasLiquidGlass = () => false; export const Haptics = { selection: () => {} }; export const AppSettings = {};',
                loader: 'js',
              };
            }
            if (args.path === 'nsh-extra') {
              return {
                contents: 'export const Share = { show: async () => ({ action: "dismissed" }) };',
                loader: 'js',
              };
            }
            if (args.path === 'maka/host') {
              return {
                contents: 'export const iosAttachments = { exportText: async () => false };',
                loader: 'js',
              };
            }
            if (args.path.endsWith('/state/chat')) {
              return {
                contents: `
                  export const isCompleteHistoryRow = (row) =>
                    row.first.offset === 0 &&
                    row.last.offset + Buffer.byteLength(row.last.text, 'utf8') === row.last.totalBytes;
                  export const historyAddressKey = (pos) =>
                    pos.kind === 'live' ? pos.sequence + ':' + pos.itemIndex + ':' + pos.fact : JSON.stringify(pos);
                `,
                loader: 'js',
              };
            }
            if (args.path.endsWith('/state/hostPool')) {
              return {
                contents: `
                  export const showToast = (msg) => { globalThis.__toasts.push(msg); };
                  export const currentToastMessage = () => globalThis.__toasts.at(-1);
                `,
                loader: 'js',
              };
            }
            if (args.path.endsWith('/state/preferences')) {
              return {
                contents: 'export const hapticSelection = () => {};',
                loader: 'js',
              };
            }
            if (args.path.endsWith('/locale')) {
              return {
                contents: 'export const formatCount = String; export const tr = (s) => s;',
                loader: 'js',
              };
            }
            if (args.path.endsWith('CodeBlockModal')) {
              return { contents: 'export const ChatMarkdown = "ChatMarkdown";', loader: 'js' };
            }
            if (args.path.endsWith('/ui')) {
              return {
                contents: `
                  export const Button = 'Button';
                  export const ActionButton = 'ActionButton';
                  export const Icon = 'Icon';
                  export const glassContentPressStyle = {};
                  export const glassSurfaceStyle = {};
                  export const useLiquidGlass = () => false;
                `,
                loader: 'js',
              };
            }
            if (args.path.endsWith('theme/tokens')) {
              return {
                contents:
                  'export const motion = {}; export const spacing = { rowMinHeight: 44 }; export const type = { caption: {}, body: {} };',
                loader: 'js',
              };
            }
            return { contents: '', loader: 'js' };
          });
        },
      },
    ],
    banner: {
      js: 'globalThis.If = (props) => (props.when ? (typeof props.children === "function" ? props.children(() => props.when) : props.children) : props.else ?? null);',
    },
  });
  return result.outputFiles[0].contents;
}

const g = globalThis as typeof globalThis & {
  __testH: typeof h;
  __mounted?: () => unknown;
  __clipboard: string[];
  __toasts: string[];
};

test('shareReply fixture renders children between header and bottom row, copies reply, deduplicates More, and decouples toggling', async () => {
  g.__testH = h;
  g.__clipboard = [];
  g.__toasts = [];
  delete g.__mounted;
  const fixturePath = fileURLToPath(new URL('./shareReply.tsx', import.meta.url));
  const code = await bundleWithBoundary(fixturePath);
  await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
  assert.equal(typeof g.__mounted, 'function');
  const root = g.__mounted!;

  const evalGetters = (node: unknown): unknown => {
    if (Array.isArray(node)) return node.map(evalGetters);
    if (node && typeof node === 'object' && 'type' in (node as VNode)) {
      const vnode = node as VNode;
      if (vnode.type === 'Fragment') {
        return { ...vnode, children: vnode.children.map(evalGetters) };
      }
      if (typeof vnode.type === 'function') {
        const rendered = (vnode.type as (props: Record<string, unknown>) => unknown)({
          ...vnode.props,
          children: vnode.children.length <= 1 ? vnode.children[0] : vnode.children,
        });
        return evalGetters(rendered);
      }
      return {
        ...vnode,
        props: {
          ...vnode.props,
          trigger: vnode.props.trigger ? evalGetters(vnode.props.trigger) : undefined,
          preview: vnode.props.preview ? evalGetters(vnode.props.preview) : undefined,
        },
        children: vnode.children.map(evalGetters),
      };
    }
    return node;
  };
  const render = () => evalGetters(root());

  // Order: top ContextMenu header -> children ("Reply body") -> bottom Copy / Share / More row.
  const initialTree = render() as VNode;
  const topNodes = flatten(initialTree.children);
  const replyStart = topNodes.findIndex((node) => textOf(node) === 'Reply body');
  assert.ok(replyStart > 0, 'expected Reply body child between sender header and action row');
  const hasContextMenuBefore = topNodes
    .slice(0, replyStart)
    .some(
      (node) =>
        (node as VNode).type === 'ContextMenu' ||
        findNodes(node, (v) => v.type === 'ContextMenu').length > 0,
    );
  const bottomRow = topNodes
    .slice(replyStart + 1)
    .find((node) => vnodeHasLabel(node, 'Copy reply') && vnodeHasLabel(node, 'More'));
  assert.equal(hasContextMenuBefore, true);
  assert.ok(bottomRow, 'expected bottom action row after Reply body');

  // Top ContextMenu keeps full menu including Copy reply, Share, and Ask Side Question.
  const [contextMenu] = findNodes(initialTree, (v) => v.type === 'ContextMenu');
  assert.ok(contextMenu);
  const fullIds = (contextMenu.props.items as { id: string }[]).map((item) => item.id);
  assert.ok(fullIds.includes('copy'));
  assert.ok(fullIds.some((id) => id.startsWith('share:')));
  assert.ok(fullIds.includes('ask-side'));

  // Bottom More menu omits Copy reply and Share and includes Ask Side Question.
  const [moreButton] = findNodes(
    initialTree,
    (v) => v.type === 'MenuButton' && v.props.accessibilityLabel === 'More',
  );
  assert.ok(moreButton);
  const moreItems = moreButton.props.items as { id: string }[];
  assert.equal(
    moreItems.some((item) => item.id === 'copy'),
    false,
  );
  assert.equal(
    moreItems.some((item) => item.id.startsWith('share:')),
    false,
  );
  assert.equal(
    moreItems.some((item) => item.id === 'ask-side'),
    true,
  );

  // Selecting Ask Side Question from More invokes the fixture's onAskSide callback.
  (moreButton.props.onSelect as (item: { id: string }) => void)({ id: 'ask-side' });
  assert.equal(g.__toasts.length, 0);

  // Pressing bottom Copy reply writes the reply body text to Clipboard.
  const [copyButton] = findNodes(
    initialTree,
    (v) => v.type === 'Button' && v.props.accessibilityLabel === 'Copy reply',
  );
  assert.ok(copyButton);
  (copyButton.props.onPress as () => void)();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(g.__clipboard.length, 1);
  assert.match(g.__clipboard[0], /\*\*Hello\*\*/);
  assert.match(g.__clipboard[0], /完毕/);

  // Re-evaluate ReplyActions directly across enabled toggles (shareReply.tsx creates local signals on mount,
  // whereas NSH tracks reactive reads inside JSX expressions at runtime).
  const quotesPath = fileURLToPath(new URL('../app/screens/chats/ChatQuotes.tsx', import.meta.url));
  const quotesMod = await import(
    `data:text/javascript;base64,${Buffer.from(await bundleWithBoundary(quotesPath)).toString('base64')}`
  );
  const body = row('reply body');
  const replyActions = quotesMod.createReplyActions(
    () => ({ bodies: [body] }),
    async () => [body],
    () => false,
    () => true,
  );
  let askedSide = 0;
  const renderActions = (enabled: boolean, menuEnabled: boolean) =>
    evalGetters(
      quotesMod.ReplyActions({
        enabled,
        menuEnabled,
        drag: () => {},
        details: { label: 'Details', onSelect: () => {} },
        bodies: [body],
        actions: replyActions,
        onQuote: () => false,
        onAskSide: () => {
          askedSide++;
        },
        children: h('Text', null, 'Reply body'),
      }),
    );

  // Verify Ask Side Question callback via More menu on interactive ReplyActions.
  const shown = renderActions(true, true);
  const [shownMore] = findNodes(
    shown,
    (v) => v.type === 'MenuButton' && v.props.accessibilityLabel === 'More',
  );
  (shownMore.props.onSelect as (item: { id: string }) => void)({ id: 'ask-side' });
  assert.equal(askedSide, 1);

  // enabled=false hides the bottom action row while keeping children and top ContextMenu mounted.
  const hiddenTree = renderActions(false, true);
  assert.equal(findNodes(hiddenTree, (v) => v.props.accessibilityLabel === 'Copy reply').length, 0);
  assert.equal(findNodes(hiddenTree, (v) => v.props.accessibilityLabel === 'More').length, 0);
  assert.equal(
    findNodes(hiddenTree, (v) => v.type === 'Text' && textOf(v) === 'Reply body').length,
    1,
  );
  assert.equal(findNodes(hiddenTree, (v) => v.type === 'ContextMenu').length, 1);

  // enabled=true restores the bottom action row while keeping children mounted.
  const restoredTree = renderActions(true, true);
  assert.equal(
    findNodes(restoredTree, (v) => v.props.accessibilityLabel === 'Copy reply').length,
    1,
  );
  assert.equal(
    findNodes(restoredTree, (v) => v.type === 'Text' && textOf(v) === 'Reply body').length,
    1,
  );

  // menuEnabled=false hides the top ContextMenu while leaving bottom actions and children mounted.
  const noMenuTree = renderActions(true, false);
  assert.equal(findNodes(noMenuTree, (v) => v.type === 'ContextMenu').length, 0);
  assert.equal(findNodes(noMenuTree, (v) => v.props.accessibilityLabel === 'Copy reply').length, 1);
  assert.equal(
    findNodes(noMenuTree, (v) => v.type === 'Text' && textOf(v) === 'Reply body').length,
    1,
  );

  // Ensure shareReply.tsx toggle buttons are wired cleanly and never crash.
  const [toggleBottom] = findNodes(
    initialTree,
    (v) => v.type === 'Button' && v.props.accessibilityLabel === 'Toggle reply actions',
  );
  const [toggleMenu] = findNodes(
    initialTree,
    (v) => v.type === 'Button' && v.props.accessibilityLabel === 'Toggle sender menu',
  );
  assert.ok(toggleBottom);
  assert.ok(toggleMenu);
  (toggleBottom.props.onPress as () => void)();
  (toggleMenu.props.onPress as () => void)();
});

test('ReplyActions on a folded partial-chunk turn loads complete rows on Copy reply', async () => {
  g.__testH = h;
  g.__clipboard = [];
  g.__toasts = [];
  const quotesPath = fileURLToPath(new URL('../app/screens/chats/ChatQuotes.tsx', import.meta.url));
  const code = await bundleWithBoundary(quotesPath);
  const mod = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
  const partial = row('part', { offset: 1 });
  const loaded = row('full loaded reply');
  let loadCalls = 0;
  const actions = mod.createReplyActions(
    () => ({ bodies: [partial], folded: partial.first }),
    async () => {
      loadCalls++;
      return [loaded];
    },
    () => false,
    () => true,
  );
  const tree = mod.ReplyActions({
    enabled: true,
    menuEnabled: true,
    drag: () => {},
    details: { label: 'Details', onSelect: () => {} },
    bodies: [partial],
    actions,
    onQuote: () => false,
    children: h('Text', null, 'Folded body'),
  });
  const [copyButton] = findNodes(
    tree,
    (v) => v.type === 'Button' && v.props.accessibilityLabel === 'Copy reply',
  );
  assert.ok(copyButton);
  (copyButton.props.onPress as () => void)();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(loadCalls, 1);
  assert.deepEqual(g.__clipboard, ['full loaded reply']);
});
