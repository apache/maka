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

import { base64ToBytes, contentDigest } from './contentDigest.ts';

export type FileLine = {
  offset: number;
  line: number;
  text: string;
};

export type CapturedFile = {
  metadata(): Record<string, unknown>;
  readonly length: number;
  at(index: number): FileLine;
  originalText(): string;
};

type FileReadPart =
  | {
      kind: 'begin';
      version: string;
      digest: string;
      bytes: number;
      content: { kind: 'text' } | { kind: 'image'; mimeType: string };
    }
  | { kind: 'chunk'; offset: number; data: string }
  | { kind: 'end'; version: string; digest: string; bytes: number }
  | { kind: 'absent' }
  | { kind: 'changed' }
  | { kind: 'binary'; bytes: number }
  | { kind: 'unsupported'; fileKind: string };

const ALLOWED_IMAGE_MIMES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp']);
const textDecoder = new TextDecoder('utf-8', { fatal: true });

function isDigest(value: unknown): value is string {
  return typeof value === 'string' && /^sha256:[0-9a-f]{64}$/.test(value);
}

function buildTextCapture(metadata: Record<string, unknown>, text: string): CapturedFile {
  const starts: number[] = [0];
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 0x0a && i + 1 < text.length) {
      starts.push(i + 1);
    }
  }
  return {
    metadata: () => ({ ...metadata }),
    get length() {
      return starts.length;
    },
    at(index: number) {
      if (!Number.isInteger(index) || index < 0 || index >= starts.length) {
        throw new Error('Source line is out of range');
      }
      const start = starts[index]!;
      const end = index + 1 < starts.length ? starts[index + 1]! : text.length;
      return {
        offset: start,
        line: index + 1,
        text: text.slice(start, end),
      };
    },
    originalText() {
      return text;
    },
  };
}

function buildNonTextCapture(metadata: Record<string, unknown>): CapturedFile {
  return {
    metadata: () => ({ ...metadata }),
    get length() {
      return 0;
    },
    at() {
      throw new Error('The capture is not text');
    },
    originalText() {
      throw new Error('The capture is not text');
    },
  };
}

/**
 * Collects a complete `agent.readFile` wire stream into a `CapturedFile` matching
 * native `products/maka/workbench/src/bindings/files.rs`.
 */
export async function collectCapturedFile(
  stream: { next(): Promise<unknown | null>; close(): Promise<void> },
  options?: {
    expectedVersion?: string | null;
    createImageUri?: (mimeType: string, bytes: Uint8Array) => Promise<string>;
  },
): Promise<CapturedFile> {
  const invalid = () => new Error('The current file stream could not be verified');
  let capture: {
    version: string;
    digest: string;
    total: number;
    content: { kind: 'text' } | { kind: 'image'; mimeType: string };
    chunks: Uint8Array[];
    received: number;
  } | null = null;
  let unavailable: Record<string, unknown> | null = null;
  let ended = false;

  try {
    for (;;) {
      const raw = await stream.next();
      if (raw === null) break;
      if (!raw || typeof raw !== 'object' || typeof (raw as { kind?: unknown }).kind !== 'string') {
        throw invalid();
      }
      if (ended || unavailable !== null) throw invalid();
      const part = raw as FileReadPart;

      if (part.kind === 'begin') {
        if (capture !== null) throw invalid();
        if (
          !isDigest(part.version) ||
          !isDigest(part.digest) ||
          !Number.isSafeInteger(part.bytes) ||
          part.bytes < 0 ||
          (options?.expectedVersion && options.expectedVersion !== part.version)
        ) {
          throw invalid();
        }
        if (part.content?.kind === 'image' && !ALLOWED_IMAGE_MIMES.has(part.content.mimeType)) {
          throw invalid();
        }
        if (part.content?.kind !== 'text' && part.content?.kind !== 'image') {
          throw invalid();
        }
        capture = {
          version: part.version,
          digest: part.digest,
          total: part.bytes,
          content: part.content,
          chunks: [],
          received: 0,
        };
      } else if (part.kind === 'chunk') {
        if (!capture || part.offset !== capture.received || typeof part.data !== 'string') {
          throw invalid();
        }
        const bytes = base64ToBytes(part.data);
        if (bytes.byteLength === 0 || capture.received + bytes.byteLength > capture.total) {
          throw invalid();
        }
        capture.chunks.push(bytes);
        capture.received += bytes.byteLength;
      } else if (part.kind === 'end') {
        if (
          !capture ||
          capture.version !== part.version ||
          capture.digest !== part.digest ||
          capture.total !== part.bytes ||
          capture.received !== part.bytes
        ) {
          throw invalid();
        }
        ended = true;
      } else if (
        part.kind === 'absent' ||
        part.kind === 'changed' ||
        part.kind === 'binary' ||
        part.kind === 'unsupported'
      ) {
        if (capture !== null) throw invalid();
        unavailable = part as unknown as Record<string, unknown>;
      } else {
        throw invalid();
      }
    }
  } finally {
    await stream.close();
  }

  if (unavailable !== null) {
    return buildNonTextCapture(unavailable);
  }
  if (!capture || !ended) {
    throw invalid();
  }

  const combined = new Uint8Array(capture.total);
  let offset = 0;
  for (const chunk of capture.chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  if (contentDigest(combined) !== capture.digest) {
    throw new Error('The current file digest does not match');
  }

  if (capture.content.kind === 'text') {
    const text = textDecoder.decode(combined);
    return buildTextCapture(
      {
        kind: 'text',
        version: capture.version,
        digest: capture.digest,
        bytes: capture.total,
      },
      text,
    );
  }

  const uri = options?.createImageUri
    ? await options.createImageUri(capture.content.mimeType, combined)
    : '';
  return buildNonTextCapture({
    kind: 'image',
    uri,
    mimeType: capture.content.mimeType,
    version: capture.version,
    digest: capture.digest,
    bytes: capture.total,
  });
}
