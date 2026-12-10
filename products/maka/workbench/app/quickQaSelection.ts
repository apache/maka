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

// Matches ImportChange::QuickQuestion's 16,000-byte UTF-8 question limit in imports.rs.
export const MAX_QUICK_QA_IMPORT_BYTES = 16000;
// Reserves half the import byte budget for the formatted blockquote so user questions still fit.
export const MAX_QUICK_QA_QUOTE_BYTES = 8000;
export const QUICK_QA_QUOTE_PREVIEW_CHARS = 180;
export const QUICK_QA_HISTORY_DETAIL_CHARS = 80;

const ELLIPSIS = '…';
const ELLIPSIS_BYTES = 3;

export interface QuickQaQuote {
  readonly text: string;
  readonly truncated: boolean;
}

export interface QuickQaSelectionHandler {
  open(quote: QuickQaQuote): boolean;
}

export type QuickQaSelectionListener = () => void;

export interface QuickQaSelectionBridge {
  register(handler: QuickQaSelectionHandler): () => void;
  isAvailable(): boolean;
  open(rawText: string): boolean;
  subscribe(listener: QuickQaSelectionListener): () => void;
}

function utf8CodePointBytes(code: number): number {
  if (code <= 0x7f) return 1;
  if (code <= 0x7ff) return 2;
  if (code <= 0xffff) return 3;
  return 4;
}

export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; ) {
    const code = text.codePointAt(i)!;
    bytes += utf8CodePointBytes(code);
    i += code > 0xffff ? 2 : 1;
  }
  return bytes;
}

function truncateUtf8ByCodePoints(
  text: string,
  maxBytes: number,
): { text: string; truncated: boolean } {
  if (maxBytes <= 0) return { text: '', truncated: text.length > 0 };
  let bytes = 0;
  let i = 0;
  while (i < text.length) {
    const code = text.codePointAt(i)!;
    const cpBytes = utf8CodePointBytes(code);
    if (bytes + cpBytes > maxBytes) {
      return { text: text.slice(0, i).trimEnd(), truncated: true };
    }
    bytes += cpBytes;
    i += code > 0xffff ? 2 : 1;
  }
  return { text, truncated: false };
}

function formatBlockquoteWithinBytes(
  rawText: string,
  alreadyTruncated: boolean,
  maxBytes: number,
): string {
  const normalized = rawText.replace(/\r\n?/g, '\n');
  if (maxBytes <= 0 || !normalized) return '';

  // Reserve room for a trailing ellipsis when we may need to mark truncation.
  const full = normalized
    .split('\n')
    .map((line) => (line.length > 0 ? `> ${line}` : '>'))
    .join('\n');
  const fullWithMark = alreadyTruncated && !full.endsWith(ELLIPSIS) ? full + ELLIPSIS : full;
  if (utf8ByteLength(fullWithMark) <= maxBytes) return fullWithMark;

  const contentBudget = maxBytes - ELLIPSIS_BYTES;
  if (contentBudget <= 2) return '';

  let out = '';
  let bytes = 0;
  let atLineStart = true;
  let i = 0;
  while (i < normalized.length) {
    const code = normalized.codePointAt(i)!;
    const width = code > 0xffff ? 2 : 1;
    if (code === 0x0a) {
      const prefix = atLineStart ? '>' : '';
      const needed = prefix.length + 1;
      if (bytes + needed > contentBudget) break;
      out += prefix + '\n';
      bytes += needed;
      atLineStart = true;
      i += 1;
      continue;
    }
    const prefix = atLineStart ? '> ' : '';
    const cpBytes = utf8CodePointBytes(code);
    if (bytes + prefix.length + cpBytes > contentBudget) break;
    out += prefix + normalized.slice(i, i + width);
    bytes += prefix.length + cpBytes;
    atLineStart = false;
    i += width;
  }

  const trimmed = out.trimEnd();
  if (!trimmed || trimmed === '>') return '';
  return trimmed.endsWith(ELLIPSIS) ? trimmed : trimmed + ELLIPSIS;
}

export function normalizeQuickQaQuote(
  raw: string,
  maxBytes = MAX_QUICK_QA_QUOTE_BYTES,
): QuickQaQuote | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const limit = Math.max(8, Math.floor(maxBytes));

  let text = '';
  // Track blockquote-formatted UTF-8 bytes so formatted quotes never exceed maxBytes.
  let formattedBytes = 0;
  let atLineStart = true;
  let truncated = false;
  let i = 0;
  // Reserve 3 bytes for the trailing ellipsis emitted when truncated.
  const bodyBudget = limit - ELLIPSIS_BYTES;

  while (i < trimmed.length) {
    const code = trimmed.codePointAt(i)!;
    if (code === 0x0d || code === 0x0a) {
      const step = code === 0x0d && trimmed.charCodeAt(i + 1) === 0x0a ? 2 : 1;
      const needed = (atLineStart ? 1 : 0) + 1;
      if (formattedBytes + needed > bodyBudget) {
        truncated = true;
        break;
      }
      text += '\n';
      formattedBytes += needed;
      atLineStart = true;
      i += step;
      continue;
    }
    const width = code > 0xffff ? 2 : 1;
    const prefixBytes = atLineStart ? 2 : 0;
    const cpBytes = utf8CodePointBytes(code);
    if (formattedBytes + prefixBytes + cpBytes > bodyBudget) {
      truncated = true;
      break;
    }
    text += trimmed.slice(i, i + width);
    formattedBytes += prefixBytes + cpBytes;
    atLineStart = false;
    i += width;
  }

  const finalText = truncated ? text.trimEnd() : text;
  if (!finalText) return null;
  return { text: finalText, truncated };
}

export function previewQuickQaQuote(
  quote: Pick<QuickQaQuote, 'text'> | string,
  maxChars = QUICK_QA_QUOTE_PREVIEW_CHARS,
): string {
  const raw = typeof quote === 'string' ? quote : quote.text;
  const trimmed = raw.trim();
  if (!trimmed) return '';
  const limit = Math.max(1, Math.floor(maxChars));

  let text = '';
  let count = 0;
  let pendingSpace = false;
  let i = 0;
  while (i < trimmed.length) {
    const code = trimmed.codePointAt(i)!;
    const width = code > 0xffff ? 2 : 1;
    const ch = trimmed.slice(i, i + width);
    i += width;
    if (/\s/.test(ch)) {
      pendingSpace = true;
      continue;
    }
    if (pendingSpace) {
      if (count >= limit) return text.trimEnd() + ELLIPSIS;
      text += ' ';
      count += 1;
      pendingSpace = false;
    }
    if (count >= limit) return text.trimEnd() + ELLIPSIS;
    text += ch;
    count += 1;
  }
  return text;
}

export function formatQuickQaPrompt(
  question: string,
  quote: { readonly text: string; readonly truncated?: boolean | undefined } | null,
  maxBytes = MAX_QUICK_QA_IMPORT_BYTES,
): string {
  const trimmedQuestion = question.trim();
  const limit = Math.max(1, Math.floor(maxBytes));
  if (!quote) {
    return truncateUtf8ByCodePoints(trimmedQuestion, limit).text;
  }
  if (!trimmedQuestion) {
    return formatBlockquoteWithinBytes(quote.text, Boolean(quote.truncated), limit);
  }
  const safeQuestion = truncateUtf8ByCodePoints(trimmedQuestion, limit).text;
  const questionBytes = utf8ByteLength(safeQuestion);
  const separatorBytes = 2; // '\n\n'
  const quoteBudget = limit - questionBytes - separatorBytes;
  if (quoteBudget <= 5) return safeQuestion;
  const quotedBlock = formatBlockquoteWithinBytes(
    quote.text,
    Boolean(quote.truncated),
    quoteBudget,
  );
  if (!quotedBlock) return safeQuestion;
  return `${quotedBlock}\n\n${safeQuestion}`;
}

export function createQuickQaSelectionBridge(): QuickQaSelectionBridge {
  let handler: QuickQaSelectionHandler | null = null;
  const listeners = new Set<QuickQaSelectionListener>();

  const emit = () => {
    for (const listener of [...listeners]) listener();
  };

  return {
    register(next) {
      const changed = handler !== next;
      handler = next;
      if (changed) emit();
      return () => {
        if (handler !== next) return;
        handler = null;
        emit();
      };
    },
    isAvailable: () => handler !== null,
    open(rawText) {
      if (!handler) return false;
      const quote = normalizeQuickQaQuote(rawText);
      if (!quote) return false;
      return handler.open(quote);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

// Workbench, agent.conversations, and quick-qa are compiled as independent split:false bundles;
// share the bridge on globalThis so registration and triggers cross bundle boundaries.
export const GLOBAL_QUICK_QA_SELECTION_KEY = Symbol.for('maka.workbench.quickQaSelection');

type GlobalWithQuickQaSelection = typeof globalThis & {
  [GLOBAL_QUICK_QA_SELECTION_KEY]?: QuickQaSelectionBridge;
};

export function getQuickQaSelectionBridge(): QuickQaSelectionBridge {
  const host = globalThis as GlobalWithQuickQaSelection;
  if (!host[GLOBAL_QUICK_QA_SELECTION_KEY]) {
    host[GLOBAL_QUICK_QA_SELECTION_KEY] = createQuickQaSelectionBridge();
  }
  return host[GLOBAL_QUICK_QA_SELECTION_KEY]!;
}

export const quickQaSelection: QuickQaSelectionBridge = {
  register: (handler) => getQuickQaSelectionBridge().register(handler),
  isAvailable: () => getQuickQaSelectionBridge().isAvailable(),
  open: (rawText) => getQuickQaSelectionBridge().open(rawText),
  subscribe: (listener) => getQuickQaSelectionBridge().subscribe(listener),
};
