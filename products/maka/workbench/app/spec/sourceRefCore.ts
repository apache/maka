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

import type {
  StageDiffSourceRef,
  StageFileSourceRef,
} from '../../../../../packages/plugin-sdk/src/stage.js';

export type SpecSourceRef =
  | {
      readonly kind: 'file';
      readonly path: string;
      readonly line?: number;
      readonly endLine?: number;
      readonly column?: number;
      readonly label?: string;
    }
  | {
      readonly kind: 'diff';
      readonly path: string;
      readonly line?: number;
      readonly endLine?: number;
      readonly side?: 'old' | 'new';
      readonly label?: string;
    }
  | {
      readonly kind: 'session';
      readonly sessionId: string;
      readonly label?: string;
    }
  | {
      readonly kind: 'tool';
      readonly toolName?: string;
      readonly callId?: string;
      readonly path?: string;
      readonly line?: number;
      readonly summary?: string;
      readonly detail?: string;
      readonly label?: string;
    };

export type SpecSourceActions<Element = unknown> = {
  readonly openFile?: (target: StageFileSourceRef) => boolean | void | Promise<boolean | void>;
  readonly openDiff?: (target: StageDiffSourceRef) => boolean | void | Promise<boolean | void>;
  readonly openBesideSession?: (sessionId: string) => boolean | void | Promise<boolean | void>;
  readonly openOverlay?: (render: (close: () => void) => Element) => () => void;
  readonly openLink?: (target: string, restoreFocus: () => boolean) => Promise<void>;
};

export type NormalizedSourceRefPath =
  | { readonly kind: 'workspace'; readonly relative: string }
  | { readonly kind: 'external'; readonly absolute: string };

export type ZeroBasedFileAnchor = {
  readonly line: number;
  readonly endLine?: number;
  readonly column?: number;
};

export type ZeroBasedDiffAnchor = {
  readonly side: 'old' | 'new';
  readonly line: number;
  readonly endLine?: number;
};

function positiveInt(value: unknown): number | undefined {
  if (typeof value !== 'number' || !Number.isFinite(value)) return undefined;
  const rounded = Math.trunc(value);
  return rounded >= 1 ? rounded : undefined;
}

function nonEmptyString(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

export function toZeroBasedIndex(oneBased: number): number {
  if (!Number.isFinite(oneBased)) return 0;
  return Math.max(0, Math.trunc(oneBased) - 1);
}

export function toZeroBasedFileAnchor(target: {
  readonly line?: number;
  readonly endLine?: number;
  readonly column?: number;
}): ZeroBasedFileAnchor | undefined {
  if (typeof target.line !== 'number' || !Number.isFinite(target.line)) return undefined;
  const line = toZeroBasedIndex(target.line);
  const endLine =
    typeof target.endLine === 'number' && Number.isFinite(target.endLine)
      ? Math.max(line, toZeroBasedIndex(target.endLine))
      : undefined;
  const column =
    typeof target.column === 'number' && Number.isFinite(target.column)
      ? toZeroBasedIndex(target.column)
      : undefined;
  return {
    line,
    ...(endLine !== undefined ? { endLine } : {}),
    ...(column !== undefined ? { column } : {}),
  };
}

export function toZeroBasedDiffAnchor(target: {
  readonly line?: number;
  readonly endLine?: number;
  readonly side?: 'old' | 'new';
}): ZeroBasedDiffAnchor | undefined {
  if (typeof target.line !== 'number' || !Number.isFinite(target.line)) return undefined;
  const line = toZeroBasedIndex(target.line);
  const endLine =
    typeof target.endLine === 'number' && Number.isFinite(target.endLine)
      ? Math.max(line, toZeroBasedIndex(target.endLine))
      : undefined;
  return {
    side: target.side ?? 'new',
    line,
    ...(endLine !== undefined ? { endLine } : {}),
  };
}

function isWindowsDrivePath(p: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(p);
}

function stripFileUrlPrefix(raw: string): string {
  if (!raw.startsWith('file://')) return raw;
  const rest = raw.slice('file://'.length);
  const withoutHost = rest.startsWith('localhost/') ? rest.slice('localhost'.length) : rest;
  // Windows file:///C:/foo -> C:/foo
  if (/^\/[A-Za-z]:[\\/]/.test(withoutHost)) {
    return decodeURIComponentSafe(withoutHost.slice(1));
  }
  return decodeURIComponentSafe(withoutHost);
}

function decodeURIComponentSafe(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function normalizePosixSlashes(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+/g, '/');
}

function collapseRelativeSegments(raw: string): string | null {
  const parts = normalizePosixSlashes(raw).split('/');
  const stack: string[] = [];
  for (const part of parts) {
    if (!part || part === '.') continue;
    if (part === '..') {
      if (stack.length === 0) return null;
      stack.pop();
      continue;
    }
    stack.push(part);
  }
  return stack.length > 0 ? stack.join('/') : null;
}

function stripWorkspacePrefix(absolutePath: string, workspaceDir: string): string | null {
  const normDir = normalizePosixSlashes(workspaceDir.trim()).replace(/\/+$/, '');
  if (!normDir) return null;
  const normPath = normalizePosixSlashes(absolutePath);
  const winDrive = isWindowsDrivePath(normDir) && isWindowsDrivePath(normPath);
  const cmpDir = winDrive ? normDir.toLowerCase() : normDir;
  const cmpPath = winDrive ? normPath.toLowerCase() : normPath;
  if (cmpPath === cmpDir) return null;
  if (!cmpPath.startsWith(cmpDir + '/')) return null;
  return collapseRelativeSegments(normPath.slice(normDir.length + 1));
}

export function normalizeSourceRefPath(
  rawPath: string,
  workspaceDir?: string | null,
): NormalizedSourceRefPath | null {
  const trimmed = rawPath.trim();
  if (!trimmed) return null;
  const cleaned = stripFileUrlPrefix(trimmed).trim();
  if (!cleaned) return null;

  const isAbs = cleaned.startsWith('/') || isWindowsDrivePath(cleaned);
  if (isAbs) {
    if (workspaceDir) {
      const relative = stripWorkspacePrefix(cleaned, workspaceDir);
      if (relative) {
        return { kind: 'workspace', relative };
      }
    }
    return { kind: 'external', absolute: cleaned };
  }

  const relative = collapseRelativeSegments(cleaned);
  if (!relative) return null;
  return { kind: 'workspace', relative };
}

export function parseSpecSourceRef(raw: unknown): SpecSourceRef | null {
  if (!raw || typeof raw !== 'object') return null;
  const obj = raw as Record<string, unknown>;
  const kind = nonEmptyString(obj.kind);
  const label = nonEmptyString(obj.label);

  if (kind === 'file' || (!kind && nonEmptyString(obj.path) && !nonEmptyString(obj.toolName))) {
    const path = nonEmptyString(obj.path);
    if (!path) return null;
    const line = positiveInt(obj.line);
    const endLine = positiveInt(obj.endLine);
    const column = positiveInt(obj.column);
    return {
      kind: 'file',
      path,
      ...(line ? { line } : {}),
      ...(endLine ? { endLine } : {}),
      ...(column ? { column } : {}),
      ...(label ? { label } : {}),
    };
  }

  if (kind === 'diff') {
    const path = nonEmptyString(obj.path);
    if (!path) return null;
    const line = positiveInt(obj.line);
    const endLine = positiveInt(obj.endLine);
    const side =
      obj.side === 'old' || obj.side === 'base'
        ? 'old'
        : obj.side === 'new' || obj.side === 'head'
          ? 'new'
          : undefined;
    return {
      kind: 'diff',
      path,
      ...(line ? { line } : {}),
      ...(endLine ? { endLine } : {}),
      ...(side ? { side } : {}),
      ...(label ? { label } : {}),
    };
  }

  if (kind === 'session' || (!kind && nonEmptyString(obj.sessionId))) {
    const sessionId = nonEmptyString(obj.sessionId);
    if (!sessionId) return null;
    return {
      kind: 'session',
      sessionId,
      ...(label ? { label } : {}),
    };
  }

  if (kind === 'tool') {
    const toolName = nonEmptyString(obj.toolName) ?? nonEmptyString(obj.name);
    const callId = nonEmptyString(obj.callId);
    const path = nonEmptyString(obj.path);
    const line = positiveInt(obj.line);
    const summary = nonEmptyString(obj.summary);
    const detail = nonEmptyString(obj.detail);
    if (!toolName && !callId && !path && !summary && !detail) return null;
    return {
      kind: 'tool',
      ...(toolName ? { toolName } : {}),
      ...(callId ? { callId } : {}),
      ...(path ? { path } : {}),
      ...(line ? { line } : {}),
      ...(summary ? { summary } : {}),
      ...(detail ? { detail } : {}),
      ...(label ? { label } : {}),
    };
  }

  return null;
}

export function basenameOfPath(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function formatSpecSourceRefLabel(ref: SpecSourceRef): string {
  if (ref.label) return ref.label;
  switch (ref.kind) {
    case 'file': {
      const base = basenameOfPath(ref.path);
      return ref.line ? `${base}:${ref.line}` : base;
    }
    case 'diff': {
      const base = basenameOfPath(ref.path);
      return ref.line ? `diff ${base}:${ref.line}` : `diff ${base}`;
    }
    case 'session': {
      const display = ref.sessionId.startsWith('maka://')
        ? basenameOfPath(ref.sessionId)
        : ref.sessionId;
      return display.length > 14 ? `${display.slice(0, 12)}…` : display;
    }
    case 'tool':
      return ref.toolName ?? (ref.path ? basenameOfPath(ref.path) : (ref.callId ?? 'tool'));
  }
}

export function canOpenSpecSourceRef<Element = unknown>(
  ref: SpecSourceRef | null,
  actions: SpecSourceActions<Element>,
): boolean {
  if (!ref) return false;
  switch (ref.kind) {
    case 'file':
      return Boolean(actions.openFile || actions.openLink);
    case 'diff':
      return Boolean(actions.openDiff || actions.openFile || actions.openLink);
    case 'session':
      return Boolean(actions.openBesideSession || actions.openLink);
    case 'tool':
      return Boolean((ref.path && (actions.openFile || actions.openLink)) || actions.openOverlay);
  }
}

export function buildFileLinkTarget(path: string, line?: number, endLine?: number): string {
  if (!line) return path;
  return endLine && endLine >= line ? `${path}#L${line}-L${endLine}` : `${path}#L${line}`;
}

export function buildSessionLinkTarget(sessionId: string): string {
  if (sessionId.startsWith('maka://')) return sessionId;
  return `maka://session/${sessionId}`;
}

export async function dispatchSpecSourceRef<Element = unknown>(
  ref: SpecSourceRef,
  actions: SpecSourceActions<Element>,
  options: {
    readonly sessionId?: string;
    readonly renderToolOverlay?: (
      refData: Extract<SpecSourceRef, { kind: 'tool' }>,
      close: () => void,
    ) => Element;
  } = {},
): Promise<boolean> {
  const { sessionId, renderToolOverlay } = options;
  switch (ref.kind) {
    case 'file': {
      if (actions.openFile) {
        const result = await actions.openFile({
          path: ref.path,
          ...(ref.line ? { line: ref.line } : {}),
          ...(ref.endLine ? { endLine: ref.endLine } : {}),
          ...(ref.column ? { column: ref.column } : {}),
          ...(sessionId ? { sessionId } : {}),
        });
        if (result !== false) return true;
      }
      if (actions.openLink) {
        await actions.openLink(buildFileLinkTarget(ref.path, ref.line, ref.endLine), () => false);
        return true;
      }
      return false;
    }
    case 'diff': {
      if (actions.openDiff) {
        const result = await actions.openDiff({
          path: ref.path,
          ...(ref.line ? { line: ref.line } : {}),
          ...(ref.endLine ? { endLine: ref.endLine } : {}),
          ...(ref.side ? { side: ref.side } : {}),
          ...(sessionId ? { sessionId } : {}),
        });
        if (result !== false) return true;
      }
      if (actions.openFile) {
        const result = await actions.openFile({
          path: ref.path,
          ...(ref.line ? { line: ref.line } : {}),
          ...(ref.endLine ? { endLine: ref.endLine } : {}),
          ...(sessionId ? { sessionId } : {}),
        });
        if (result !== false) return true;
      }
      if (actions.openLink) {
        await actions.openLink(buildFileLinkTarget(ref.path, ref.line, ref.endLine), () => false);
        return true;
      }
      return false;
    }
    case 'session': {
      if (ref.sessionId.startsWith('maka://') && actions.openLink) {
        await actions.openLink(ref.sessionId, () => false);
        return true;
      }
      if (actions.openBesideSession) {
        const result = await actions.openBesideSession(ref.sessionId);
        if (result !== false) return true;
      }
      if (actions.openLink) {
        await actions.openLink(buildSessionLinkTarget(ref.sessionId), () => false);
        return true;
      }
      return false;
    }
    case 'tool': {
      if (ref.path && !ref.detail && !ref.summary) {
        return dispatchSpecSourceRef(
          {
            kind: 'file',
            path: ref.path,
            ...(ref.line ? { line: ref.line } : {}),
            ...(ref.label ? { label: ref.label } : {}),
          },
          actions,
          options,
        );
      }
      if (actions.openOverlay && renderToolOverlay) {
        actions.openOverlay((close) => renderToolOverlay(ref, close));
        return true;
      }
      if (ref.path) {
        return dispatchSpecSourceRef(
          {
            kind: 'file',
            path: ref.path,
            ...(ref.line ? { line: ref.line } : {}),
            ...(ref.label ? { label: ref.label } : {}),
          },
          actions,
          options,
        );
      }
      return false;
    }
  }
}
