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

import {
  applySpecStreamPatch,
  autoFixSpec,
  getByPath,
  nestedToFlat,
  parseSpecStreamLine,
  type Spec,
  type StateModel,
  type StateStore,
} from '@json-render/core';
import { createStoreAdapter } from '@json-render/core/store-utils';
import { knownSpecComponentTypes } from './names.ts';

export type SpecFrame =
  | { kind: 'loading' }
  | { kind: 'ready'; spec: Spec }
  | { kind: 'error'; reason: string };

export { splitSpecMarkdown, type SpecMarkdownSegment } from './split.ts';

function normalizePath(path: string): string {
  if (!path || path === '/') return '/';
  return path.startsWith('/') ? path : `/${path}`;
}

function escapeToken(token: string): string {
  return token.replace(/~/g, '~0').replace(/\//g, '~1');
}

function isAncestorTouched(path: string, touched: ReadonlySet<string>): boolean {
  const normalized = normalizePath(path);
  for (const entry of touched) {
    if (entry === '/' || entry === normalized || normalized.startsWith(`${entry}/`)) {
      return true;
    }
  }
  return false;
}

function isPathTouched(path: string, touched: ReadonlySet<string>): boolean {
  const normalized = normalizePath(path);
  for (const entry of touched) {
    if (
      entry === '/' ||
      entry === normalized ||
      normalized.startsWith(`${entry}/`) ||
      entry.startsWith(`${normalized}/`)
    ) {
      return true;
    }
  }
  return false;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function cloneJson<T>(value: T): T {
  if (Array.isArray(value)) {
    return value.map((item) => cloneJson(item)) as unknown as T;
  }
  if (isPlainObject(value)) {
    const out: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(value)) {
      out[key] = cloneJson(item);
    }
    return out as T;
  }
  return value;
}

function jsonEquals(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!jsonEquals(a[i], b[i])) return false;
    }
    return true;
  }
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) return false;
  for (const k of keysA) {
    if (!Object.hasOwn(objB, k) || !jsonEquals(objA[k], objB[k])) return false;
  }
  return true;
}

function mergeUntouchedValue(
  prev: unknown,
  next: unknown,
  live: unknown,
  path: string,
  touched: ReadonlySet<string>,
): unknown {
  if (isAncestorTouched(path, touched)) {
    return cloneJson(live);
  }
  if (!isPathTouched(path, touched)) {
    return live !== undefined && jsonEquals(prev, next) ? cloneJson(live) : cloneJson(next);
  }
  if (isPlainObject(next)) {
    const prevObj = isPlainObject(prev) ? prev : {};
    const liveObj = isPlainObject(live) ? live : {};
    const out: Record<string, unknown> = { ...cloneJson(liveObj) };
    for (const [key, childNext] of Object.entries(next)) {
      const childPath = `${path}/${escapeToken(key)}`;
      out[key] = mergeUntouchedValue(prevObj[key], childNext, liveObj[key], childPath, touched);
    }
    for (const key of Object.keys(prevObj)) {
      if (!Object.hasOwn(next, key)) {
        const childPath = `${path}/${escapeToken(key)}`;
        if (!isPathTouched(childPath, touched)) {
          delete out[key];
        }
      }
    }
    return out;
  }
  if (Array.isArray(next)) {
    const prevArr = Array.isArray(prev) ? prev : [];
    const liveArr = Array.isArray(live) ? live : [];
    const out: unknown[] = [];
    for (let i = 0; i < next.length; i++) {
      const childPath = `${path}/${i}`;
      out.push(
        mergeUntouchedValue(
          prevArr[i],
          next[i],
          i < liveArr.length ? liveArr[i] : next[i],
          childPath,
          touched,
        ),
      );
    }
    return out;
  }
  return jsonEquals(prev, next) ? cloneJson(live) : cloneJson(next);
}

function parseWholeJsonSpec(trimmed: string): Record<string, unknown> | null {
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return null;
  try {
    const parsed = JSON.parse(trimmed) as unknown;
    if (!isPlainObject(parsed)) return null;
    if (typeof parsed.root === 'string' && isPlainObject(parsed.elements)) {
      return parsed;
    }
    if (typeof parsed.type === 'string') {
      return nestedToFlat(parsed) as unknown as Record<string, unknown>;
    }
    return null;
  } catch {
    return null;
  }
}

export class SpecSession {
  private stateSnapshot: StateModel = {};
  private readonly stateListeners = new Set<() => void>();
  readonly store: StateStore = createStoreAdapter({
    getSnapshot: () => this.stateSnapshot,
    setSnapshot: (next) => this.setStateSnapshot(next),
    subscribe: (listener) => {
      this.stateListeners.add(listener);
      return () => {
        this.stateListeners.delete(listener);
      };
    },
  });
  lastSource = '';

  private hasIngested = false;
  private lastStreaming = false;
  private committedLines: string[] = [];
  private committedPatchCount = 0;
  private committedDoc: Record<string, unknown> = {};
  private hadSpecState = false;
  private initialState: StateModel = {};
  private syncedSpecState: StateModel = {};
  private readonly touchedPaths = new Set<string>();
  private frame: SpecFrame = { kind: 'loading' };
  private readonly frameListeners = new Set<() => void>();

  private setStateSnapshot(next: StateModel): void {
    if (this.stateSnapshot === next) return;
    this.stateSnapshot = next;
    for (const listener of this.stateListeners) {
      listener();
    }
  }

  getFrame(): SpecFrame {
    return this.frame;
  }

  subscribeFrame(listener: () => void): () => void {
    this.frameListeners.add(listener);
    return () => {
      this.frameListeners.delete(listener);
    };
  }

  userSet(path: string, value: unknown): void {
    const normalized = normalizePath(path);
    this.touchedPaths.add(normalized);
    this.store.set(normalized, value);
  }

  userUpdate(updates: Record<string, unknown>): void {
    const normalizedUpdates: Record<string, unknown> = {};
    for (const [path, value] of Object.entries(updates)) {
      const normalized = normalizePath(path);
      this.touchedPaths.add(normalized);
      normalizedUpdates[normalized] = value;
    }
    this.store.update(normalizedUpdates);
  }

  resetState(statePath?: string): void {
    if (statePath && statePath !== '/') {
      const normalized = normalizePath(statePath);
      for (const entry of [...this.touchedPaths]) {
        if (entry === normalized || entry.startsWith(`${normalized}/`)) {
          this.touchedPaths.delete(entry);
        }
      }
      const initial = getByPath(this.initialState, normalized);
      if (initial !== undefined) {
        this.store.set(normalized, cloneJson(initial));
      } else {
        const segments = normalized
          .slice(1)
          .split('/')
          .map((seg) => seg.replace(/~1/g, '/').replace(/~0/g, '~'));
        if (segments.length === 1 && Object.hasOwn(this.stateSnapshot, segments[0]!)) {
          const next = { ...this.stateSnapshot };
          delete next[segments[0]!];
          this.setStateSnapshot(next);
        } else {
          this.store.set(normalized, undefined);
        }
      }
      return;
    }
    this.touchedPaths.clear();
    this.setStateSnapshot(cloneJson(this.initialState));
  }

  ingest(source: string, streaming: boolean): SpecFrame {
    if (this.hasIngested && source === this.lastSource && streaming === this.lastStreaming) {
      return this.frame;
    }
    this.hasIngested = true;
    this.lastSource = source;
    this.lastStreaming = streaming;
    const nextFrame = this.compile(source, streaming);
    this.frame = nextFrame;
    for (const listener of this.frameListeners) {
      listener();
    }
    return nextFrame;
  }

  private compile(source: string, streaming: boolean): SpecFrame {
    const trimmed = source.trim();
    if (!trimmed) {
      return streaming ? { kind: 'loading' } : { kind: 'error', reason: 'Empty spec block' };
    }

    const lines = source.split('\n');
    const completeLines = lines.slice(0, -1);
    const tailLine = lines[lines.length - 1] ?? '';

    const prefixMatches =
      completeLines.length >= this.committedLines.length &&
      this.committedLines.every((prev, idx) => completeLines[idx] === prev);

    if (!prefixMatches) {
      this.committedLines = [];
      this.committedPatchCount = 0;
      this.committedDoc = {};
    }

    try {
      for (let i = this.committedLines.length; i < completeLines.length; i++) {
        const line = completeLines[i]!;
        const patch = parseSpecStreamLine(line);
        if (patch) {
          applySpecStreamPatch(this.committedDoc, patch);
          this.committedPatchCount++;
        }
        this.committedLines.push(line);
      }

      let workingDoc = this.committedDoc;
      let patchCount = this.committedPatchCount;
      const tailPatch = parseSpecStreamLine(tailLine);
      if (tailPatch) {
        workingDoc = cloneJson(this.committedDoc);
        applySpecStreamPatch(workingDoc, tailPatch);
        patchCount++;
      }

      if (patchCount === 0) {
        const whole = parseWholeJsonSpec(trimmed);
        if (whole) {
          workingDoc = whole;
        } else {
          return streaming
            ? { kind: 'loading' }
            : { kind: 'error', reason: 'Invalid JSONL spec patch stream' };
        }
      } else if (!streaming && tailLine.trim() && !tailPatch && !tailLine.trim().startsWith('//')) {
        return {
          kind: 'error',
          reason: `Malformed spec patch line: ${tailLine.trim().slice(0, 80)}`,
        };
      }

      if (isPlainObject(workingDoc.state)) {
        this.hadSpecState = true;
        this.syncSpecState(workingDoc.state);
      } else if (this.hadSpecState) {
        this.hadSpecState = false;
        this.syncSpecState({});
      }

      const rootKey = typeof workingDoc.root === 'string' ? workingDoc.root : '';
      const rawElements = isPlainObject(workingDoc.elements) ? workingDoc.elements : {};
      if (!rootKey || !isPlainObject(rawElements[rootKey])) {
        return streaming
          ? { kind: 'loading' }
          : {
              kind: 'error',
              reason: rootKey ? `Missing root element "${rootKey}"` : 'Missing /root',
            };
      }

      const candidate: Spec = {
        root: rootKey,
        elements: cloneJson(rawElements) as Spec['elements'],
        ...(isPlainObject(workingDoc.state) ? { state: cloneJson(workingDoc.state) } : {}),
      };
      const { spec } = autoFixSpec(candidate, { lossy: false });

      for (const [key, el] of Object.entries(spec.elements)) {
        if (!el || typeof el.type !== 'string') {
          if (streaming) continue;
          return { kind: 'error', reason: `Element "${key}" is missing a component type` };
        }
        if (!knownSpecComponentTypes.has(el.type)) {
          return { kind: 'error', reason: `Unknown component "${el.type}" on element "${key}"` };
        }
      }

      return { kind: 'ready', spec };
    } catch (error) {
      return {
        kind: 'error',
        reason: error instanceof Error ? error.message : String(error),
      };
    }
  }

  private syncSpecState(nextState: StateModel): void {
    this.initialState = cloneJson(nextState);
    const liveSnapshot = this.stateSnapshot;
    const nextSnapshot: StateModel = { ...liveSnapshot };
    let changed = false;
    const allKeys = new Set([...Object.keys(this.syncedSpecState), ...Object.keys(nextState)]);

    for (const key of allKeys) {
      const topPath = `/${escapeToken(key)}`;
      if (!Object.hasOwn(nextState, key)) {
        if (!isPathTouched(topPath, this.touchedPaths)) {
          if (Object.hasOwn(nextSnapshot, key)) {
            delete nextSnapshot[key];
            changed = true;
          }
        } else if (isPlainObject(this.syncedSpecState[key])) {
          const merged = mergeUntouchedValue(
            this.syncedSpecState[key],
            {},
            liveSnapshot[key],
            topPath,
            this.touchedPaths,
          );
          if (!jsonEquals(merged, liveSnapshot[key])) {
            nextSnapshot[key] = merged;
            changed = true;
          }
        }
        continue;
      }

      const prevVal = this.syncedSpecState[key];
      const nextVal = nextState[key];
      if (Object.hasOwn(liveSnapshot, key) && jsonEquals(prevVal, nextVal)) {
        continue;
      }
      const merged = mergeUntouchedValue(
        prevVal,
        nextVal,
        liveSnapshot[key],
        topPath,
        this.touchedPaths,
      );
      if (!Object.hasOwn(liveSnapshot, key) || !jsonEquals(merged, liveSnapshot[key])) {
        nextSnapshot[key] = merged;
        changed = true;
      }
    }

    this.syncedSpecState = cloneJson(nextState);
    if (changed) {
      this.setStateSnapshot(nextSnapshot);
    }
  }
}
