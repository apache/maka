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

import type { AgentDirectory } from '../../../../packages/plugin-sdk/src/index.js';
import { pathBasename, splitPathSegments } from './pathUtils.ts';

export type RecentWorkspace = { path: string };

export function parseRecentWorkspaces(value: unknown): RecentWorkspace[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const recent: RecentWorkspace[] = [];
  for (const item of value) {
    const path =
      typeof item === 'string'
        ? item
        : item && typeof item === 'object' && typeof (item as { path?: unknown }).path === 'string'
          ? (item as { path: string }).path
          : null;
    if (!path || seen.has(path)) continue;
    seen.add(path);
    recent.push({ path });
  }
  return recent;
}

export function normalizePastedWorkspacePath(
  input: string,
  windowsOption?: boolean,
): string | null {
  let text = input.trim();
  if (!text) return null;
  if (
    (text.startsWith('"') && text.endsWith('"')) ||
    (text.startsWith("'") && text.endsWith("'"))
  ) {
    text = text.slice(1, -1).trim();
  }
  if (/^file:\/\//i.test(text)) {
    try {
      const url = new URL(text);
      if (url.protocol !== 'file:') return null;
      const pathname = decodeURIComponent(url.pathname);
      const server = url.hostname ? decodeURIComponent(url.hostname) : '';
      if (server && server.toLowerCase() !== 'localhost') {
        const share = pathname.replace(/^\/+/, '').replace(/\//g, '\\');
        text = `\\\\${server}\\${share}`;
      } else {
        text = pathname;
        if (/^\/[A-Za-z]:\//.test(text)) text = text.slice(1);
      }
    } catch {
      return null;
    }
  }
  const absolute =
    text === '~' ||
    /^~[\\/]/.test(text) ||
    text.startsWith('/') ||
    /^[A-Za-z]:[\\/]/.test(text) ||
    text.startsWith('\\\\');
  if (!absolute) return null;
  const root =
    text === '/' || text === '~' || /^~[\\/]$/.test(text) || /^[A-Za-z]:[\\/]$/.test(text);
  if (root) return text;
  const windows = windowsOption ?? (isWindowsPath(text) || text.startsWith('~\\'));
  if (text.startsWith('//')) return text.replace(windows ? /[\\/]+$/ : /\/+$/, '');
  if (text.startsWith('/') || text.startsWith('~/')) return text.replace(/\/+$/, '');
  return text.replace(windows ? /[\\/]+$/ : /\/+$/, '');
}

export function isWindowsWorkspacePath(path: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(path) || path.startsWith('\\\\');
}

function isWindowsPath(path: string): boolean {
  return isWindowsWorkspacePath(path) || path.startsWith('~\\');
}

export function joinWorkspacePath(base: string, relative: string): string {
  if (!relative) return base;
  const windows = isWindowsPath(base);
  const rest = windows
    ? relative.replace(/^[\\/]+/, '').replace(/\//g, '\\')
    : relative.replace(/^\/+/, '');
  if (base.endsWith('/') || (windows && base.endsWith('\\'))) return base + rest;
  const separator =
    base.startsWith('/') || base === '~' || base.startsWith('~/') ? '/' : windows ? '\\' : '/';
  return base + separator + rest;
}

export function workspacePathTrail(path: string, windowsOption?: boolean): AgentDirectory[] {
  if (path === '/' || path === '~') return [{ name: path, path }];
  if (/^~[\\/]/.test(path)) {
    const trail: AgentDirectory[] = [{ name: '~', path: '~' }];
    let current = '~';
    const rest = path.slice(2);
    for (const segment of (path.startsWith('~/') ? rest.split('/') : rest.split(/[\\/]+/)).filter(
      Boolean,
    )) {
      current = joinWorkspacePath(current, segment);
      trail.push({ name: segment, path: current });
    }
    return trail;
  }
  const windows = windowsOption ?? isWindowsPath(path);
  if (path.startsWith('//')) {
    const parts = (windows ? path.split(/[\\/]+/) : path.split('/')).filter(Boolean);
    if (parts.length >= 2) {
      const root = `//${parts[0]}/${parts[1]}`;
      const trail: AgentDirectory[] = [{ name: root, path: root }];
      let current = root;
      for (const segment of parts.slice(2)) {
        current = joinWorkspacePath(current, segment);
        trail.push({ name: segment, path: current });
      }
      return trail;
    }
  }
  if (path.startsWith('/')) {
    const trail: AgentDirectory[] = [{ name: '/', path: '/' }];
    let current = '/';
    for (const segment of splitPathSegments(path)) {
      current = joinWorkspacePath(current, segment);
      trail.push({ name: segment, path: current });
    }
    return trail;
  }
  if (/^[A-Za-z]:[\\/]/.test(path)) {
    const root = `${path.slice(0, 2)}\\`;
    const trail: AgentDirectory[] = [{ name: path.slice(0, 2), path: root }];
    let current = root;
    for (const segment of splitPathSegments(path.slice(3))) {
      current = joinWorkspacePath(current, segment);
      trail.push({ name: segment, path: current });
    }
    return trail;
  }
  if (path.startsWith('\\\\')) {
    const parts = path.split(/[\\/]+/).filter(Boolean);
    if (parts.length >= 2) {
      const root = `\\\\${parts[0]}\\${parts[1]}`;
      const trail: AgentDirectory[] = [{ name: root, path: root }];
      let current = root;
      for (const segment of parts.slice(2)) {
        current = joinWorkspacePath(current, segment);
        trail.push({ name: segment, path: current });
      }
      return trail;
    }
  }
  return [{ name: pathBasename(path), path }];
}

function isWindowsLikePath(path: string, windowsOption?: boolean): boolean {
  return (
    windowsOption === true ||
    /^[A-Za-z]:[\\/]/.test(path) ||
    path.startsWith('\\\\') ||
    path.startsWith('~\\')
  );
}

function isDescendantPath(path: string, base: string, windows: boolean): boolean {
  if (!path.startsWith(base)) return false;
  const next = path.charAt(base.length);
  return next === '/' || (windows && next === '\\');
}

export function extendWorkspaceTrail(
  trail: readonly AgentDirectory[],
  basePath: string | null,
  path: string,
  windowsOption?: boolean,
): AgentDirectory[] {
  const windows = isWindowsLikePath(basePath ?? '', windowsOption);
  if (!basePath || !isDescendantPath(path, basePath, windows))
    return workspacePathTrail(path, windows);
  const rest = path.slice(basePath.length).replace(windows ? /^[\\/]+/ : /^\/+/, '');
  if (!rest) return [...trail];
  const segments = (windows ? rest.split(/[\\/]+/) : rest.split('/')).filter(Boolean);
  const next = [...trail];
  let current = basePath;
  for (const segment of segments) {
    current = joinWorkspacePath(current, segment);
    next.push({ name: segment, path: current });
  }
  return next;
}
