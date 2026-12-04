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

import { bytesToBase64 } from './contentDigest.ts';

export type ParsedMarkdownLink =
  | { kind: 'attachment'; id: string }
  | { kind: 'remote'; uri: string }
  | {
      kind: 'disk';
      pathBytes: string;
      line: number | null;
      endLine: number | null;
      column: number | null;
    };

type LinkAnchor = {
  line: number | null;
  endLine: number | null;
  column: number | null;
};

const EMPTY_ANCHOR: LinkAnchor = { line: null, endLine: null, column: null };
const ATTACHMENT_PREFIX = 'maka://runtime/attachments/';

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function parsePositiveInt(value: string): number | null {
  if (!/^\d+$/.test(value)) return null;
  const num = Number(value);
  return Number.isSafeInteger(num) && num >= 1 && num <= 0xffffffff ? num : null;
}

function parseLineColPart(part: string): [number | null, number | null] {
  const sep = part.search(/[Cc:]/);
  if (sep >= 0) {
    const line = parsePositiveInt(part.slice(0, sep));
    const col = parsePositiveInt(part.slice(sep + 1));
    return [line !== null ? line - 1 : null, col !== null ? col - 1 : null];
  }
  const line = parsePositiveInt(part);
  return [line !== null ? line - 1 : null, null];
}

function parseFragmentAnchor(fragment: string): LinkAnchor {
  const trimmed = fragment.trim();
  if (!trimmed.startsWith('L') && !trimmed.startsWith('l')) return EMPTY_ANCHOR;
  const rest = trimmed.slice(1);
  const dash = rest.indexOf('-');
  const first = dash >= 0 ? rest.slice(0, dash) : rest;
  const second = dash >= 0 ? rest.slice(dash + 1) : '';
  const [line, column] = parseLineColPart(first);
  let endLine: number | null = null;
  if (second.length > 0) {
    const stripped = second.startsWith('L') || second.startsWith('l') ? second.slice(1) : second;
    endLine = parseLineColPart(stripped)[0];
  }
  return { line, endLine, column };
}

function splitColonSuffix(rawPath: string): [string, LinkAnchor] {
  const lastColon = rawPath.lastIndexOf(':');
  if (lastColon <= 0) return [rawPath, EMPTY_ANCHOR];
  const lastNum = parsePositiveInt(rawPath.slice(lastColon + 1));
  if (lastNum === null) return [rawPath, EMPTY_ANCHOR];
  const beforeLast = rawPath.slice(0, lastColon);
  const prevColon = beforeLast.lastIndexOf(':');
  if (prevColon > 0) {
    const midNum = parsePositiveInt(beforeLast.slice(prevColon + 1));
    if (midNum !== null) {
      return [
        beforeLast.slice(0, prevColon),
        { line: midNum - 1, endLine: null, column: lastNum - 1 },
      ];
    }
  }
  return [beforeLast, { line: lastNum - 1, endLine: null, column: null }];
}

function percentDecodeBytes(input: string): Uint8Array {
  const utf8 = new TextEncoder().encode(input);
  const out: number[] = [];
  for (let i = 0; i < utf8.length; i++) {
    if (utf8[i] === 0x25 && i + 2 < utf8.length) {
      const hex = String.fromCharCode(utf8[i + 1], utf8[i + 2]);
      if (/^[0-9a-fA-F]{2}$/.test(hex)) {
        out.push(Number.parseInt(hex, 16));
        i += 2;
        continue;
      }
    }
    out.push(utf8[i]);
  }
  return Uint8Array.from(out);
}

function parseDisk(target: string): ParsedMarkdownLink {
  const hashIdx = target.indexOf('#');
  const fragment = hashIdx >= 0 ? target.slice(hashIdx + 1) : '';
  const beforeHash = hashIdx >= 0 ? target.slice(0, hashIdx) : target;
  const queryIdx = beforeHash.indexOf('?');
  const rawBeforeQuery = queryIdx >= 0 ? beforeHash.slice(0, queryIdx) : beforeHash;
  if (!rawBeforeQuery) {
    throw new Error('Links to a message heading are not yet supported.');
  }
  const fragAnchor = parseFragmentAnchor(fragment);
  const [pathSlice, colonAnchor] =
    fragAnchor.line === null ? splitColonSuffix(rawBeforeQuery) : [rawBeforeQuery, EMPTY_ANCHOR];
  const anchor = fragAnchor.line !== null ? fragAnchor : colonAnchor;
  const bytes = percentDecodeBytes(pathSlice);
  if (bytes.length === 0 || bytes.includes(0)) {
    throw new Error('Invalid file path.');
  }
  return {
    kind: 'disk',
    pathBytes: bytesToBase64(bytes),
    line: anchor.line,
    endLine: anchor.endLine,
    column: anchor.column,
  };
}

/**
 * Mirrors desktop `products/maka/workbench/src/bindings/links.rs` so Web NSH
 * classifies URLs, attachments, file:// authorities, and line/column anchors identically.
 */
export function parseMarkdownLink(target: string): ParsedMarkdownLink {
  if (!target || hasControlChar(target)) {
    throw new Error('The link is empty or contains control characters.');
  }
  if (target.startsWith(ATTACHMENT_PREFIX) || target.startsWith('attachment:')) {
    const id = target.startsWith(ATTACHMENT_PREFIX)
      ? target.slice(ATTACHMENT_PREFIX.length)
      : target.slice('attachment:'.length);
    if (!id || id.includes('/') || id.includes('\\') || id === '.' || id === '..') {
      throw new Error('Invalid session image reference.');
    }
    return { kind: 'attachment', id };
  }
  if (target.startsWith('file://')) {
    const rest = target.slice('file://'.length);
    const path = rest.startsWith('localhost/') ? rest.slice('localhost'.length) : rest;
    if (!path.startsWith('/') || path.startsWith('//')) {
      throw new Error('A file URL must name a path on the connected Host.');
    }
    return parseDisk(path);
  }
  if (/^[A-Za-z]:[\\/]/.test(target)) {
    return parseDisk(target);
  }
  const colonIdx = target.indexOf(':');
  let looksLikeScheme = false;
  if (colonIdx > 0) {
    const head = target.slice(0, colonIdx);
    const tail = target.slice(colonIdx + 1);
    const validScheme = /^[A-Za-z][A-Za-z0-9+.-]*$/.test(head);
    if (validScheme) {
      const beforeFrag = tail.split(/[?#]/, 1)[0] ?? '';
      const segs = beforeFrag.split(':');
      const numericLineTail =
        beforeFrag.length > 0 &&
        segs.length <= 2 &&
        segs.every((seg) => seg.length > 0 && /^\d+$/.test(seg));
      looksLikeScheme = !numericLineTail || (!head.includes('.') && !/^[A-Z]/.test(head));
    }
  }
  if (looksLikeScheme || target.startsWith('//')) {
    let url: URL;
    try {
      url = new URL(target);
    } catch {
      throw new Error('The link is not a valid URI or workspace-relative path.');
    }
    if ((url.protocol !== 'http:' && url.protocol !== 'https:') || !url.hostname) {
      throw new Error('Only HTTP(S) links can open in the system browser.');
    }
    return { kind: 'remote', uri: url.toString() };
  }
  return parseDisk(target);
}
