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

import { createHash } from 'crypto';

/** Matches Rust `maka_agent_facts::artifact::content_digest` (`sha256:<lowercase-hex>`). */
export function contentDigest(bytes: Uint8Array): string {
  return `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
}

export function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return binary ? btoa(binary) : '';
}

const CONTROL_CHARS_RE = /[\u0000-\u001F\u007F-\u009F]/g;

/**
 * Decode a Host WorkspacePath (`{ bytesBase64 }`) into a display string,
 * matching Desktop's `bindings/files.rs::path_label`.
 */
export function decodeWorkspacePathLabel(path: unknown): string {
  if (typeof path === 'string') {
    return path.replace(CONTROL_CHARS_RE, '\uFFFD');
  }
  if (!path || typeof path !== 'object' || !('bytesBase64' in path)) {
    throw new Error('Invalid workspace path');
  }
  const encoded = (path as { bytesBase64?: unknown }).bytesBase64;
  if (typeof encoded !== 'string') {
    throw new Error('Invalid workspace path');
  }
  let bytes: Uint8Array;
  try {
    bytes = base64ToBytes(encoded);
  } catch {
    throw new Error('Invalid workspace path');
  }
  return new TextDecoder('utf-8', { fatal: false })
    .decode(bytes)
    .replace(CONTROL_CHARS_RE, '\uFFFD');
}

export function svgToDataUri(svg: string): string {
  const bytes = new TextEncoder().encode(svg);
  return `data:image/svg+xml;base64,${bytesToBase64(bytes)}`;
}

/**
 * Restore the original line-ending convention (`\r\n` / `\r` / `\n`) after a browser
 * `<textarea>` normalizes line breaks to `\n`, matching `CurrentFile.tsx::sourceLineEndings`.
 */
export function preserveLineEndings(previous: string, edited: string): string {
  if (!previous.includes('\r')) return edited;
  const endings = previous.match(/\r\n|[\r\n]/g);
  if (!endings) return edited;
  const before = previous.split(/\r\n|[\r\n]/);
  const after = edited.split('\n');
  let tail = 0;
  while (
    tail < Math.min(before.length, after.length) &&
    before[before.length - 1 - tail] === after[after.length - 1 - tail]
  ) {
    tail += 1;
  }
  const delta = after.length - before.length;
  const changedEnd = after.length - tail;
  return after
    .map((line, i) => {
      if (i === after.length - 1) return line;
      const old = i >= changedEnd - 1 ? i - delta : i;
      return line + (endings[old] ?? endings[Math.max(0, changedEnd - delta - 1)] ?? endings[0]);
    })
    .join('');
}
