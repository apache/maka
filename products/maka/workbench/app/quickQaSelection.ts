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

export const MAX_QUICK_QA_QUOTE_CHARS = 4000;
export const QUICK_QA_QUOTE_PREVIEW_CHARS = 180;
export const QUICK_QA_HISTORY_DETAIL_CHARS = 80;

export interface QuickQaQuote {
  readonly text: string;
  readonly truncated: boolean;
  readonly originalLength: number;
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

export function normalizeQuickQaQuote(
  raw: string,
  maxChars = MAX_QUICK_QA_QUOTE_CHARS,
): QuickQaQuote | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const limit = Number.isFinite(maxChars)
    ? Math.max(1, Math.floor(maxChars))
    : MAX_QUICK_QA_QUOTE_CHARS;

  let text = '';
  let count = 0;
  let truncated = false;
  let i = 0;
  while (i < trimmed.length) {
    const code = trimmed.codePointAt(i)!;
    let ch: string;
    if (code === 0x0d) {
      i += trimmed.charCodeAt(i + 1) === 0x0a ? 2 : 1;
      ch = '\n';
    } else {
      const width = code > 0xffff ? 2 : 1;
      ch = trimmed.slice(i, i + width);
      i += width;
    }
    count += 1;
    if (count <= limit) {
      text += ch;
    } else {
      truncated = true;
    }
  }

  return {
    text: truncated ? text.trimEnd() : text,
    truncated,
    originalLength: count,
  };
}

export function previewQuickQaQuote(
  quote: Pick<QuickQaQuote, 'text'> | string,
  maxChars = QUICK_QA_QUOTE_PREVIEW_CHARS,
): string {
  const raw = typeof quote === 'string' ? quote : quote.text;
  const trimmed = raw.trim();
  if (!trimmed) return '';
  const limit = Number.isFinite(maxChars)
    ? Math.max(1, Math.floor(maxChars))
    : QUICK_QA_QUOTE_PREVIEW_CHARS;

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
      if (count >= limit) return text.trimEnd() + '…';
      text += ' ';
      count += 1;
      pendingSpace = false;
    }
    if (count >= limit) return text.trimEnd() + '…';
    text += ch;
    count += 1;
  }
  return text;
}

export function formatQuickQaPrompt(
  question: string,
  quote: { readonly text: string; readonly truncated?: boolean | undefined } | null,
): string {
  const trimmedQuestion = question.trim();
  if (!quote) return trimmedQuestion;
  const quotedLines = quote.text
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => (line.length > 0 ? `> ${line}` : '>'))
    .join('\n');
  const note = quote.truncated ? '\n\n[Excerpt truncated]' : '';
  if (!trimmedQuestion) return `Quoted context:\n${quotedLines}${note}`;
  return `Quoted context:\n${quotedLines}${note}\n\nQuestion:\n${trimmedQuestion}`;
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
