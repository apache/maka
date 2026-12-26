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

export type SplitDirection = 'row' | 'col';
export type NavDirection = 'left' | 'right' | 'up' | 'down';

export type LayoutNode =
  | { readonly kind: 'pane'; readonly ref: string }
  | {
      readonly kind: 'split';
      readonly id: string;
      readonly direction: SplitDirection;
      readonly ratio: number;
      readonly first: LayoutNode;
      readonly second: LayoutNode;
    };

export type ShellTab = {
  readonly id: string;
  readonly root: LayoutNode;
  readonly activeRef: string;
  readonly zoomedRef: string | null;
};

export type PendingPlacement =
  | { readonly kind: 'split'; readonly targetRef: string; readonly direction: SplitDirection }
  | { readonly kind: 'replace'; readonly targetRef: string }
  | { readonly kind: 'tab' };

export const MIN_SPLIT_RATIO = 0.15;
export const MAX_SPLIT_RATIO = 0.85;

export function clampRatio(ratio: number): number {
  if (!Number.isFinite(ratio)) return 0.5;
  return Math.max(MIN_SPLIT_RATIO, Math.min(MAX_SPLIT_RATIO, ratio));
}

export function collectRefs(node: LayoutNode): string[] {
  if (node.kind === 'pane') return [node.ref];
  return [...collectRefs(node.first), ...collectRefs(node.second)];
}

export function paneCount(node: LayoutNode): number {
  if (node.kind === 'pane') return 1;
  return paneCount(node.first) + paneCount(node.second);
}

export function containsRef(node: LayoutNode, ref: string): boolean {
  if (node.kind === 'pane') return node.ref === ref;
  return containsRef(node.first, ref) || containsRef(node.second, ref);
}

export function splitPane(
  node: LayoutNode,
  targetRef: string,
  direction: SplitDirection,
  newRef: string,
  splitId: string,
): LayoutNode {
  if (node.kind === 'pane') {
    if (node.ref !== targetRef) return node;
    return {
      kind: 'split',
      id: splitId,
      direction,
      ratio: 0.5,
      first: node,
      second: { kind: 'pane', ref: newRef },
    };
  }
  const first = splitPane(node.first, targetRef, direction, newRef, splitId);
  if (first !== node.first) return { ...node, first };
  const second = splitPane(node.second, targetRef, direction, newRef, splitId);
  if (second !== node.second) return { ...node, second };
  return node;
}

export function removePane(node: LayoutNode, targetRef: string): LayoutNode | null {
  if (node.kind === 'pane') {
    return node.ref === targetRef ? null : node;
  }
  const first = removePane(node.first, targetRef);
  const second = removePane(node.second, targetRef);
  if (first === null && second === null) return null;
  if (first === null) return second;
  if (second === null) return first;
  if (first === node.first && second === node.second) return node;
  return { ...node, first, second };
}

export function replacePane(node: LayoutNode, oldRef: string, newRef: string): LayoutNode {
  if (node.kind === 'pane') {
    return node.ref === oldRef ? { kind: 'pane', ref: newRef } : node;
  }
  const first = replacePane(node.first, oldRef, newRef);
  if (first !== node.first) return { ...node, first };
  const second = replacePane(node.second, oldRef, newRef);
  if (second !== node.second) return { ...node, second };
  return node;
}

export function setSplitRatio(node: LayoutNode, splitId: string, ratio: number): LayoutNode {
  if (node.kind === 'pane') return node;
  if (node.id === splitId) {
    const next = clampRatio(ratio);
    return next === node.ratio ? node : { ...node, ratio: next };
  }
  const first = setSplitRatio(node.first, splitId, ratio);
  if (first !== node.first) return { ...node, first };
  const second = setSplitRatio(node.second, splitId, ratio);
  if (second !== node.second) return { ...node, second };
  return node;
}

type Rect = { x: number; y: number; w: number; h: number };

function layoutRects(node: LayoutNode, rect: Rect, out: Map<string, Rect>): void {
  if (node.kind === 'pane') {
    out.set(node.ref, rect);
    return;
  }
  if (node.direction === 'row') {
    const w1 = rect.w * node.ratio;
    layoutRects(node.first, { x: rect.x, y: rect.y, w: w1, h: rect.h }, out);
    layoutRects(node.second, { x: rect.x + w1, y: rect.y, w: rect.w - w1, h: rect.h }, out);
  } else {
    const h1 = rect.h * node.ratio;
    layoutRects(node.first, { x: rect.x, y: rect.y, w: rect.w, h: h1 }, out);
    layoutRects(node.second, { x: rect.x, y: rect.y + h1, w: rect.w, h: rect.h - h1 }, out);
  }
}

export function findNeighbor(
  root: LayoutNode,
  currentRef: string,
  dir: NavDirection,
): string | null {
  const rects = new Map<string, Rect>();
  layoutRects(root, { x: 0, y: 0, w: 1, h: 1 }, rects);
  const origin = rects.get(currentRef);
  if (!origin) return null;
  const cx = origin.x + origin.w * 0.5;
  const cy = origin.y + origin.h * 0.5;
  const eps = 1e-4;
  let bestRef: string | null = null;
  let bestScore = Number.POSITIVE_INFINITY;

  for (const [ref, r] of rects) {
    if (ref === currentRef) continue;
    let primaryGap = 0;
    let overlap = 0;
    if (dir === 'left') {
      if (r.x + r.w > origin.x + eps) continue;
      primaryGap = origin.x - (r.x + r.w);
      overlap = Math.min(origin.y + origin.h, r.y + r.h) - Math.max(origin.y, r.y);
    } else if (dir === 'right') {
      if (r.x < origin.x + origin.w - eps) continue;
      primaryGap = r.x - (origin.x + origin.w);
      overlap = Math.min(origin.y + origin.h, r.y + r.h) - Math.max(origin.y, r.y);
    } else if (dir === 'up') {
      if (r.y + r.h > origin.y + eps) continue;
      primaryGap = origin.y - (r.y + r.h);
      overlap = Math.min(origin.x + origin.w, r.x + r.w) - Math.max(origin.x, r.x);
    } else {
      if (r.y < origin.y + origin.h - eps) continue;
      primaryGap = r.y - (origin.y + origin.h);
      overlap = Math.min(origin.x + origin.w, r.x + r.w) - Math.max(origin.x, r.x);
    }
    if (overlap <= eps) continue;
    const rx = r.x + r.w * 0.5;
    const ry = r.y + r.h * 0.5;
    const crossDist = dir === 'left' || dir === 'right' ? Math.abs(ry - cy) : Math.abs(rx - cx);
    const score = primaryGap * 10 + crossDist;
    if (score < bestScore) {
      bestScore = score;
      bestRef = ref;
    }
  }
  return bestRef;
}

export function reconcileShellTabs(
  tabs: readonly ShellTab[],
  liveRefs: readonly string[],
  nextId: () => string,
  placement?: { ref: string; target: PendingPlacement } | null,
): ShellTab[] {
  const liveSet = new Set(liveRefs);
  const nextTabs: ShellTab[] = [];
  const placed = new Set<string>();

  for (const tab of tabs) {
    let root: LayoutNode | null = tab.root;
    // Apply an explicit in-place replacement before pruning removed panes.
    // Mark both the new ref and the replaced targetRef as placed so an old exited ref
    // still present in liveRefs is never spawned as a stray second tab.
    if (
      placement?.target.kind === 'replace' &&
      liveSet.has(placement.ref) &&
      containsRef(root, placement.target.targetRef)
    ) {
      root = replacePane(root, placement.target.targetRef, placement.ref);
      placed.add(placement.ref);
      placed.add(placement.target.targetRef);
    }
    // Prune refs that no longer exist in the live shell inventory.
    for (const existing of collectRefs(root)) {
      if (!liveSet.has(existing)) {
        root = root ? removePane(root, existing) : null;
      }
    }
    if (!root) continue;
    const remaining = collectRefs(root);
    for (const r of remaining) placed.add(r);
    const activeRef = remaining.includes(tab.activeRef)
      ? tab.activeRef
      : placement?.target.kind === 'replace' && remaining.includes(placement.ref)
        ? placement.ref
        : remaining[0]!;
    const zoomedRef =
      tab.zoomedRef && remaining.includes(tab.zoomedRef) && remaining.length > 1
        ? tab.zoomedRef
        : null;
    nextTabs.push({
      id: tab.id,
      root,
      activeRef,
      zoomedRef,
    });
  }

  // Place newly discovered refs.
  for (const ref of liveRefs) {
    if (placed.has(ref)) continue;
    if (placement && placement.ref === ref && placement.target.kind === 'split') {
      const { targetRef, direction } = placement.target;
      const tabIdx = nextTabs.findIndex((t) => containsRef(t.root, targetRef));
      if (tabIdx >= 0) {
        const cur = nextTabs[tabIdx]!;
        nextTabs[tabIdx] = {
          ...cur,
          root: splitPane(cur.root, targetRef, direction, ref, nextId()),
          activeRef: ref,
          zoomedRef: null,
        };
        placed.add(ref);
        continue;
      }
    }
    nextTabs.push({
      id: nextId(),
      root: { kind: 'pane', ref },
      activeRef: ref,
      zoomedRef: null,
    });
    placed.add(ref);
  }

  return nextTabs;
}

export type TerminalShortcutAction =
  | 'find'
  | 'clear'
  | 'selectAll'
  | 'copy'
  | 'paste'
  | 'prevPrompt'
  | 'nextPrompt'
  | 'splitRight'
  | 'splitDown'
  | 'newTab'
  | 'closePane'
  | 'toggleZoom';

/**
 * Platform-appropriate keybinding chord for a terminal action.
 * On macOS `mod` is Cmd, which never collides with Ctrl-based shell/TUI chords.
 * On Windows/Linux `mod` is Ctrl, so shortcuts that collide with readline/TUI
 * chords (Ctrl+A/D/F/K/T/W, Ctrl+Up/Down) move to Ctrl+Shift+...
 */
export function terminalShortcut(action: TerminalShortcutAction, isMac: boolean): string {
  if (isMac) {
    switch (action) {
      case 'find':
        return 'mod+f';
      case 'clear':
        return 'mod+k';
      case 'selectAll':
        return 'mod+a';
      case 'copy':
        return 'mod+c';
      case 'paste':
        return 'mod+v';
      case 'prevPrompt':
        return 'mod+up';
      case 'nextPrompt':
        return 'mod+down';
      case 'splitRight':
        return 'mod+d';
      case 'splitDown':
        return 'shift+mod+d';
      case 'newTab':
        return 'mod+t';
      case 'closePane':
        return 'mod+w';
      case 'toggleZoom':
        return 'shift+mod+enter';
    }
  }
  switch (action) {
    case 'find':
      return 'shift+mod+f';
    case 'clear':
      return 'shift+mod+k';
    case 'selectAll':
      return 'shift+mod+a';
    case 'copy':
      return 'shift+mod+c';
    case 'paste':
      return 'shift+mod+v';
    case 'prevPrompt':
      return 'shift+mod+up';
    case 'nextPrompt':
      return 'shift+mod+down';
    case 'splitRight':
      return 'shift+mod+d';
    case 'splitDown':
      return 'alt+shift+mod+d';
    case 'newTab':
      return 'shift+mod+t';
    case 'closePane':
      return 'shift+mod+w';
    case 'toggleZoom':
      return 'shift+mod+enter';
  }
}

function isWindowsDrivePath(path: string): boolean {
  return /^[A-Za-z]:(?:[\\/]|$)/.test(path);
}

function isWindowsUncPath(path: string): boolean {
  return /^\\\\[^\\]/.test(path);
}

function isWindowsStylePath(path: string | undefined | null): boolean {
  if (!path) return false;
  const trimmed = path.trim();
  return isWindowsDrivePath(trimmed) || isWindowsUncPath(trimmed);
}

export function shortDirName(rawPath: string | undefined | null): string {
  if (!rawPath) return '';
  const trimmedRaw = rawPath.trim();
  if (!trimmedRaw) return '';
  const isWinDrive = isWindowsDrivePath(trimmedRaw);
  const isUnc = isWindowsUncPath(trimmedRaw);
  if (isWinDrive || isUnc) {
    const trimmed = trimmedRaw.replace(/[\\/]+$/, '');
    if (/^[A-Za-z]:$/.test(trimmed)) return `${trimmed}\\`;
    const parts = trimmed.split(/[\\/]/).filter(Boolean);
    if (parts.length === 0) return trimmedRaw;
    // Detect Windows user home directory like C:\Users\alice.
    if (isWinDrive && parts.length === 3 && parts[1]!.toLowerCase() === 'users') {
      return '~';
    }
    return parts[parts.length - 1] ?? trimmed;
  }
  if (trimmedRaw.startsWith('/') || trimmedRaw.startsWith('~')) {
    const trimmed = trimmedRaw.replace(/\/+$/, '');
    if (!trimmed) return '/';
    const parts = trimmed.split('/').filter(Boolean);
    if (parts.length === 0) return '/';
    // Detect user home directory like /Users/alice or /home/alice.
    if (parts.length === 2 && (parts[0] === 'Users' || parts[0] === 'home')) {
      return '~';
    }
    return parts[parts.length - 1] ?? trimmed;
  }
  const trimmed = trimmedRaw.replace(/[\\/]+$/, '');
  if (!trimmed) return '/';
  const parts = trimmed.split(/[\\/]/).filter(Boolean);
  if (parts.length === 0) return '/';
  return parts[parts.length - 1] ?? trimmed;
}

function firstShellToken(command: string): string {
  const s = command.trim();
  if (!s) return '';
  const quote = s[0];
  if (quote === '"' || quote === "'") {
    const close = s.indexOf(quote, 1);
    return close > 0 ? s.slice(1, close) : s.slice(1);
  }
  const space = s.search(/\s/);
  return space >= 0 ? s.slice(0, space) : s;
}

function shellBaseName(command: string | undefined | null): string {
  if (!command) return 'shell';
  const cleaned = command
    .trim()
    .replace(/^exec\s+/i, '')
    .replace(/^&\s+/, '')
    .trim();
  const token = firstShellToken(cleaned);
  if (!token || /^\$\{?[A-Za-z_][A-Za-z0-9_]*\}?$/.test(token) || /^%[^%\s]+%$/.test(token)) {
    return 'shell';
  }
  const parts = token.split(/[\\/]/).filter(Boolean);
  const base = parts[parts.length - 1] || 'shell';
  return base.replace(/\.(exe|cmd|bat)$/i, '') || base;
}

function cleanOscTitle(rawTitle: string, dirName: string): string {
  const t = rawTitle.trim();
  if (!t) return '';
  // Strip common "user@host:/path" or "user@host: /path" prefixes emitted by default bash/zsh prompts.
  const promptMatch = /^[^@\s]+@[^:\s]+:\s*(.+)$/.exec(t);
  if (promptMatch) {
    const after = promptMatch[1]!.trim();
    const short = shortDirName(after);
    const isWinAfter = isWindowsStylePath(after);
    const sameDir = isWinAfter ? short.toLowerCase() === dirName.toLowerCase() : short === dirName;
    if (!after || after === '~' || sameDir) return '';
    if (after.startsWith('/') || after.startsWith('~') || isWinAfter) return '';
    return short || after;
  }
  // If title is just a filesystem path matching cwd, avoid duplicating dirName.
  if (isWindowsStylePath(t) && shortDirName(t).toLowerCase() === dirName.toLowerCase()) {
    return '';
  }
  if ((t.startsWith('/') || t.startsWith('~')) && shortDirName(t) === dirName) {
    return '';
  }
  return t;
}

export function formatShellLabel(input: {
  oscTitle?: string | null;
  cwd?: string | null;
  command?: string | null;
}): { label: string; tooltip: string } {
  const cwd = input.cwd?.trim() ?? '';
  const dir = shortDirName(cwd);
  const title = cleanOscTitle(input.oscTitle ?? '', dir);
  const proc = title || shellBaseName(input.command);
  const label = dir && proc && proc !== dir ? `${proc} · ${dir}` : proc || dir || 'shell';
  const tooltip = cwd ? (title ? `${title}\n${cwd}` : cwd) : label;
  return { label, tooltip };
}

export function usePowerShellQuoting(
  isWindows: boolean,
  command: string | undefined | null,
): boolean {
  return isWindows && shellBaseName(command).toLowerCase() !== 'bash';
}

export function escapeShellPath(path: string, powershell: boolean): string {
  if (!path) return "''";
  if (powershell) {
    if (/^[A-Za-z0-9\\/:._\-+]+$/.test(path)) return path;
    return `'${path.replace(/['\u2018-\u201b]/g, (quote) => quote + quote)}'`;
  }
  if (/^[A-Za-z0-9/._\-+,:@%]+$/.test(path)) return path;
  return `'${path.replace(/'/g, "'\\''")}'`;
}

/** Matches Rust TerminalView::send_paste control-character sanitization so smartPaste never trips Host refusal. */
export function sanitizeTerminalPaste(raw: string): string {
  let stripped = raw;
  while (stripped.includes('\x1b[200~') || stripped.includes('\x1b[201~')) {
    stripped = stripped.replaceAll('\x1b[200~', '').replaceAll('\x1b[201~', '');
  }
  const normalized = stripped.replaceAll('\r\n', '\r').replaceAll('\n', '\r');
  let out = '';
  for (const ch of normalized) {
    const code = ch.codePointAt(0) ?? 0;
    const isCtrl = (code >= 0x00 && code <= 0x1f) || (code >= 0x7f && code <= 0x9f);
    if (!isCtrl || ch === '\r' || ch === '\t') {
      out += ch;
    }
  }
  return out;
}

export function fileUriToLocalPath(uri: string, isWindows = false): string {
  if (!/^file:\/\//i.test(uri)) return uri;
  try {
    const url = new URL(uri);
    const decoded = decodeURIComponent(url.pathname);
    if (/^\/[A-Za-z]:/.test(decoded)) {
      return decoded.slice(1).replaceAll('/', '\\');
    }
    if (isWindows && url.hostname && url.hostname.toLowerCase() !== 'localhost') {
      return `\\\\${decodeURIComponent(url.hostname)}${decoded.replaceAll('/', '\\')}`;
    }
    return decoded;
  } catch {
    return uri;
  }
}

function msysDriveToWindows(path: string): string {
  const m = /^\/([A-Za-z])(?:\/(.*))?$/.exec(path);
  if (!m) return path;
  const drive = m[1]!.toUpperCase();
  const rest = m[2] ?? '';
  return rest ? `${drive}:/${rest}` : `${drive}:/`;
}

function normalizePath(path: string, windowsStyle: boolean): string {
  const slashPath = windowsStyle ? path.replace(/\\/g, '/') : path;
  let root = '';
  let rest = slashPath;

  if (windowsStyle && /^[A-Za-z]:(?:\/|$)/.test(slashPath)) {
    root = `${slashPath[0]!.toUpperCase()}:/`;
    rest = slashPath.slice(2);
  } else if (windowsStyle && /^\/\/[^/]+\/[^/]+(?:\/|$)/.test(slashPath)) {
    const parts = slashPath.slice(2).split('/');
    root = `//${parts[0]}/${parts[1]}/`;
    rest = parts.slice(2).join('/');
  } else if (slashPath.startsWith('/')) {
    root = '/';
    rest = slashPath.slice(1);
  }

  const abs = root.length > 0;
  const segments = rest.split('/');
  const stack: string[] = [];
  for (const seg of segments) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (stack.length > 0 && stack[stack.length - 1] !== '..') stack.pop();
      else if (!abs) stack.push('..');
    } else {
      stack.push(seg);
    }
  }
  return root + stack.join('/');
}

export function resolveTerminalFileTarget(
  target: string,
  cwd: string | undefined | null,
  workspaceRoot: string | undefined | null,
): { kind: 'workspace'; relativePath: string } | { kind: 'external'; absolutePath: string } | null {
  const raw = target.trim();
  if (!raw) return null;

  const isWinWorkspace = isWindowsStylePath(workspaceRoot) || isWindowsStylePath(cwd);
  const rootNorm = workspaceRoot
    ? normalizePath(workspaceRoot.trim(), isWinWorkspace || isWindowsStylePath(workspaceRoot))
    : null;
  const rawCwd = cwd?.trim() ?? '';
  const cwdInput = isWinWorkspace ? msysDriveToWindows(rawCwd) : rawCwd;
  const cwdNorm = cwdInput
    ? normalizePath(cwdInput, isWinWorkspace || isWindowsStylePath(cwdInput))
    : rootNorm;

  const targetInput = isWinWorkspace ? msysDriveToWindows(raw) : raw;
  const isWinAbs = isWindowsDrivePath(targetInput) || isWindowsUncPath(targetInput);
  const isWinDriveRooted = isWinWorkspace && /^\\[^\\]/.test(targetInput);
  const isPosixAbs = !isWinAbs && !isWinDriveRooted && targetInput.startsWith('/');
  let full: string;
  let fullIsWin = isWinAbs || isWinWorkspace;

  if (isWinAbs) {
    full = normalizePath(targetInput, true);
    fullIsWin = true;
  } else if (isWinDriveRooted) {
    const anchor = cwdNorm ?? rootNorm;
    const driveMatch = anchor ? /^([A-Za-z]:\/)/.exec(anchor) : null;
    if (!driveMatch) return null;
    full = normalizePath(`${driveMatch[1]}${targetInput.slice(1)}`, true);
    fullIsWin = true;
  } else if (isPosixAbs) {
    full = normalizePath(targetInput, false);
    fullIsWin = false;
  } else if (cwdNorm) {
    const rel = isWinWorkspace ? targetInput.replace(/\\/g, '/') : targetInput;
    const joiner = cwdNorm.endsWith('/') ? '' : '/';
    full = normalizePath(`${cwdNorm}${joiner}${rel}`, isWinWorkspace);
  } else {
    return null;
  }

  if (rootNorm) {
    const prefix = rootNorm.endsWith('/') ? rootNorm : `${rootNorm}/`;
    const matches = isWinWorkspace
      ? full.toLowerCase().startsWith(prefix.toLowerCase())
      : full.startsWith(prefix);
    if (matches) {
      const rel = full.slice(prefix.length);
      if (rel) return { kind: 'workspace', relativePath: rel };
    }
  }

  // Convert UNC external paths back to \\server\share\... so Windows Host accepts them as absolute.
  const externalPath = fullIsWin && full.startsWith('//') ? full.replace(/\//g, '\\') : full;
  return { kind: 'external', absolutePath: externalPath };
}
