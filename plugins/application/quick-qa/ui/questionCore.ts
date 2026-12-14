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
  AgentHistoryChunk,
  OperationReply,
  UiMutation,
} from '../../../../packages/plugin-sdk/src/index.js';

export const QUICK_HISTORY_PREFIX = 'maka.quick-history.';
export const MAX_SELECTION_TEXT_BYTES = 8000;
export const QUICK_QA_DEFAULT_SYSTEM_PROMPT =
  "Answer the user's question directly and concisely in their language.";

const ELLIPSIS = '…';
const ELLIPSIS_BYTES = 3;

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

function truncatePlainUtf8ByCodePoints(
  text: string,
  maxBytes: number,
): { text: string; truncated: boolean } {
  if (maxBytes <= 0) return { text: '', truncated: text.length > 0 };
  let bytes = 0;
  let i = 0;
  while (i < text.length) {
    const code = text.codePointAt(i)!;
    const width = code > 0xffff ? 2 : 1;
    const cpBytes = utf8CodePointBytes(code);
    if (bytes + cpBytes > maxBytes) {
      return { text: text.slice(0, i).trimEnd(), truncated: true };
    }
    bytes += cpBytes;
    i += width;
  }
  return { text, truncated: false };
}

/**
 * Formats a direct selection lookup as plain text within the UTF-8 byte budget without
 * deducting Markdown blockquote prefixes per line, preserving valid code points and surrogate pairs.
 */
export function formatQuickQaSelectionText(
  quote: { readonly text: string; readonly truncated?: boolean | undefined },
  maxBytes = MAX_SELECTION_TEXT_BYTES,
): string {
  const normalized = quote.text.replace(/\r\n?/g, '\n').trim();
  if (!normalized) return '';
  const limit = Math.max(ELLIPSIS_BYTES + 1, Math.floor(maxBytes));
  const fullWithMark =
    quote.truncated && !normalized.endsWith(ELLIPSIS) ? normalized + ELLIPSIS : normalized;
  if (utf8ByteLength(fullWithMark) <= limit) return fullWithMark;
  const clipped = truncatePlainUtf8ByCodePoints(normalized, limit - ELLIPSIS_BYTES);
  if (!clipped.text) return '';
  return clipped.text.endsWith(ELLIPSIS) ? clipped.text : clipped.text + ELLIPSIS;
}

function normalizeQuickQaLocaleTag(raw: string): string | null {
  const head = raw.trim().split(/[.@]/, 1)[0]?.trim() ?? '';
  if (!head || head.length > 35) return null;
  const parts = head.replaceAll('_', '-').split('-');
  const first = parts[0];
  if (!first || !/^[a-zA-Z]{2,3}$/.test(first)) return null;
  const out = [first.toLowerCase()];
  let inExtension = false;
  for (let i = 1; i < parts.length; i += 1) {
    const part = parts[i]!;
    if (!/^[a-zA-Z0-9]{1,8}$/.test(part)) return null;
    if (part.length === 1) {
      inExtension = true;
      out.push(part.toLowerCase());
    } else if (inExtension) {
      out.push(part.toLowerCase());
    } else if (i === 1 && /^[a-zA-Z]{4}$/.test(part)) {
      out.push(part[0]!.toUpperCase() + part.slice(1).toLowerCase());
    } else if (/^[a-zA-Z]{2}$/.test(part) || /^[0-9]{3}$/.test(part)) {
      out.push(part.toUpperCase());
    } else {
      out.push(part.toLowerCase());
    }
  }
  return out.join('-');
}

export function describeQuickQaResponseLanguage(uiLocale?: string | null): string | null {
  if (typeof uiLocale !== 'string') return null;
  const normalized = normalizeQuickQaLocaleTag(uiLocale);
  if (!normalized) return null;
  const parts = normalized.toLowerCase().split('-');
  const lang = parts[0]!;
  const subtags: string[] = [];
  for (let i = 1; i < parts.length; i += 1) {
    const part = parts[i]!;
    if (part.length === 1) break;
    subtags.push(part);
  }
  switch (lang) {
    case 'zh': {
      if (subtags.includes('hk') || subtags.includes('mo')) {
        return 'Traditional Chinese (zh-HK)';
      }
      if (subtags.includes('tw') || subtags.includes('hant')) {
        return 'Traditional Chinese (zh-TW)';
      }
      return 'Simplified Chinese (zh-CN)';
    }
    case 'en':
      return normalized === 'en' ? 'English' : `English (${normalized})`;
    case 'ja':
      return `Japanese (${normalized})`;
    case 'ko':
      return `Korean (${normalized})`;
    case 'es':
      return `Spanish (${normalized})`;
    case 'fr':
      return `French (${normalized})`;
    case 'de':
      return `German (${normalized})`;
    case 'pt':
      return subtags.includes('br')
        ? `Brazilian Portuguese (${normalized})`
        : `Portuguese (${normalized})`;
    case 'ru':
      return `Russian (${normalized})`;
    case 'it':
      return `Italian (${normalized})`;
    default:
      return `the language for locale "${normalized}"`;
  }
}

export function buildQuickQaSelectionSystemPrompt(uiLocale?: string | null): string {
  const language = describeQuickQaResponseLanguage(uiLocale);
  const languageInstruction = language
    ? `Respond in ${language}.`
    : "Respond in the user's language.";
  return (
    'The user selected this text for a quick lookup without typing a separate question. ' +
    'If it is a term, concept, code snippet, error message, or statement, concisely explain its meaning, context, and usage. ' +
    'If the selected text is itself a question, answer it directly and concisely. ' +
    languageInstruction
  );
}

export function buildQuickQaSystemPrompt(options?: {
  readonly selectionOnly?: boolean | undefined;
  readonly uiLocale?: string | null | undefined;
}): string {
  if (options?.selectionOnly) {
    return buildQuickQaSelectionSystemPrompt(options.uiLocale);
  }
  return QUICK_QA_DEFAULT_SYSTEM_PROMPT;
}

export interface QuickQuestionSignal<T> {
  (): T;
  set(value: T): void;
}

export interface QuickQuestionStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
  keys(): Promise<string[]>;
}

export type QuickQuestionErrorKey =
  | 'Select a model for Maka Bot first.'
  | 'Quick question failed.'
  | 'Continue in the main window to keep chatting.';

interface SampleResult {
  modelId: string;
  text: string;
  usage: NonNullable<AgentHistoryChunk['replyInfo']>['usage'];
  durationMs: number;
}

function returnedSample(
  reply: OperationReply,
  translate: (key: QuickQuestionErrorKey) => string,
): SampleResult {
  const receipt = reply.receipt;
  const outcome = receipt.kind === 'recorded' ? receipt.outcome : receipt;
  const failure = outcome.kind === 'returned' ? outcome.result : outcome;
  if (failure.kind === 'success') return failure.value as SampleResult;
  if ('diagnostic' in failure) {
    throw Error(
      failure.diagnostic === 'agent_sample_model_unavailable'
        ? translate('Select a model for Maka Bot first.')
        : failure.diagnostic,
    );
  }
  throw Error(translate('Quick question failed.'));
}

export interface QuickThreadQuote {
  text: string;
  truncated?: boolean;
}

export interface QuickThread {
  id: string;
  turns: {
    question: string;
    answer: string;
    askedAt?: number;
    answeredAt?: number;
    replyInfo?: AgentHistoryChunk['replyInfo'];
    quote?: QuickThreadQuote;
  }[];
  updatedAt: number;
}

export interface QuickQuestionAskOptions {
  readonly selectionOnly?: boolean;
  readonly replace?: boolean;
}

export interface CreateQuickQuestionControllerDeps {
  createSignal<T>(initial: T): QuickQuestionSignal<T>;
  storage: QuickQuestionStorage;
  onCleanup?(dispose: () => void): void;
  translate(key: QuickQuestionErrorKey): string;
  getUiLocale?: () => string | null | undefined;
  formatPrompt?: (question: string, quote: QuickThreadQuote | null) => string;
  maxSelectionBytes?: number;
  openBot: () => Promise<string>;
  beginSample?: (input: unknown) => Promise<UiMutation>;
  isPromoted?: (threadId: string) => boolean;
  newId?: () => string;
  now?: () => number;
}

interface ActiveRunState {
  readonly id: number;
  stopped: boolean;
  mutation?: UiMutation;
}

function defaultFormatPrompt(question: string, quote: QuickThreadQuote | null): string {
  const trimmed = question.trim();
  if (!quote) return trimmed;
  const block = quote.text
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => (line.length > 0 ? `> ${line}` : '>'))
    .join('\n');
  const quoted = quote.truncated && !block.endsWith(ELLIPSIS) ? block + ELLIPSIS : block;
  return trimmed ? `${quoted}\n\n${trimmed}` : quoted;
}

export function createQuickQuestionController(deps: CreateQuickQuestionControllerDeps) {
  const {
    createSignal,
    storage,
    onCleanup,
    translate,
    getUiLocale,
    formatPrompt = defaultFormatPrompt,
    maxSelectionBytes = MAX_SELECTION_TEXT_BYTES,
    openBot,
    beginSample,
    isPromoted,
    newId = () => globalThis.crypto.randomUUID(),
    now = Date.now,
  } = deps;

  const thread = createSignal<QuickThread | null>(null);
  const running = createSignal(false);
  const error = createSignal('');
  let runId = 0;
  let activeRun: ActiveRunState | undefined;

  const prefix = async () => QUICK_HISTORY_PREFIX + (await openBot()) + '.';
  const save = (runScope: string, value: QuickThread) =>
    storage.setItem(runScope + value.id, JSON.stringify(value));
  const list = async (): Promise<QuickThread[]> => {
    const root = await prefix();
    const keys = (await storage.keys()).filter((key) => key.startsWith(root));
    const values = await Promise.all(keys.map((key) => storage.getItem(key)));
    return values.flatMap((value) => (value ? [JSON.parse(value) as QuickThread] : []));
  };

  const stop = () => {
    if (!activeRun) return;
    activeRun.stopped = true;
    activeRun.mutation?.cancel();
  };

  const reset = () => {
    runId += 1;
    const previous = activeRun;
    activeRun = undefined;
    if (previous) {
      previous.stopped = true;
      previous.mutation?.cancel();
    }
    running.set(false);
    thread.set(null);
    error.set('');
  };

  onCleanup?.(stop);

  const readUiLocale = (): string | null | undefined => {
    if (!getUiLocale) return undefined;
    try {
      return getUiLocale();
    } catch {
      return undefined;
    }
  };

  const ask = async (
    text: string,
    existing: QuickThread | null,
    quote?: QuickThreadQuote | null,
    options?: QuickQuestionAskOptions,
  ) => {
    const question = text.trim();
    if (!question) return;
    const replace = options?.replace === true;
    if (replace) {
      reset();
    } else if (running()) {
      return;
    }

    const baseThread = replace ? null : existing;
    if (baseThread && isPromoted?.(baseThread.id)) {
      error.set(translate('Continue in the main window to keep chatting.'));
      return;
    }
    const previous = baseThread?.turns ?? [];
    if (previous.length >= 32) {
      error.set(translate('Continue in the main window to keep chatting.'));
      return;
    }

    const selectionOnly = options?.selectionOnly === true;
    const turnQuote: QuickThreadQuote | undefined =
      !selectionOnly && quote
        ? { text: quote.text, ...(quote.truncated ? { truncated: true } : {}) }
        : undefined;

    const runState: ActiveRunState = { id: ++runId, stopped: false };
    activeRun = runState;
    const isCurrent = () => runState.id === runId && activeRun === runState;
    let runScope = '';
    error.set('');
    running.set(true);
    const askedAt = now();
    let value: QuickThread = {
      id: baseThread?.id ?? newId(),
      updatedAt: askedAt,
      turns: [
        ...previous,
        { question, askedAt, answer: '', ...(turnQuote ? { quote: turnQuote } : {}) },
      ],
    };
    thread.set(value);
    try {
      const sessionId = await openBot();
      if (!isCurrent() || runState.stopped) return;
      runScope = QUICK_HISTORY_PREFIX + sessionId + '.';
      await save(runScope, value);
      if (!isCurrent() || runState.stopped) return;
      if (!beginSample) throw Error(translate('Quick question failed.'));
      const messages: { role: 'user' | 'assistant'; content: string }[] = [];
      for (const turn of previous) {
        messages.push({
          role: 'user',
          content: formatPrompt(turn.question, turn.quote ?? null),
        });
        if (turn.answer) messages.push({ role: 'assistant', content: turn.answer });
      }
      messages.push({ role: 'user', content: formatPrompt(question, turnQuote ?? null) });
      const system = buildQuickQaSystemPrompt({
        selectionOnly,
        uiLocale: selectionOnly ? readUiLocale() : undefined,
      });
      const mutation = await beginSample({
        system,
        sessionId,
        messages,
        thinkingLevel: 'least',
        maxTokens: 2048,
      });
      if (!isCurrent() || runState.stopped) {
        mutation.cancel();
        return;
      }
      runState.mutation = mutation;
      let answer = '';
      for (;;) {
        const event = await mutation.next();
        if (!isCurrent() || runState.stopped) {
          mutation.cancel();
          return;
        }
        if (!event || event.kind === 'not_dispatched') {
          throw Error(translate('Quick question failed.'));
        }
        if (
          event.kind === 'progress' &&
          event.value &&
          typeof event.value === 'object' &&
          'text' in event.value &&
          typeof event.value.text === 'string'
        ) {
          answer += event.value.text;
          value = {
            ...value,
            turns: [
              ...previous,
              { question, askedAt, answer, ...(turnQuote ? { quote: turnQuote } : {}) },
            ],
          };
          thread.set(value);
        }
        if (event.kind === 'finished') {
          const output = returnedSample(event.reply, translate);
          const replyInfo: AgentHistoryChunk['replyInfo'] = {
            modelId: output.modelId,
            durationMs: output.durationMs,
            usage: output.usage,
          };
          value = {
            ...value,
            turns: [
              ...previous,
              {
                question,
                askedAt,
                answer: output.text || answer,
                answeredAt: now(),
                replyInfo,
                ...(turnQuote ? { quote: turnQuote } : {}),
              },
            ],
          };
          thread.set(value);
          if (event.cleanupError) throw Error(event.cleanupError);
          break;
        }
      }
    } catch (cause) {
      if (isCurrent() && !runState.stopped) error.set(String(cause));
    } finally {
      try {
        if (runScope && (isCurrent() || value.turns.some((turn) => turn.answer.length > 0))) {
          await save(runScope, value);
        }
      } catch (cause) {
        if (isCurrent()) error.set(String(cause));
      }
      if (isCurrent()) {
        activeRun = undefined;
        running.set(false);
      }
    }
  };

  const askSelection = async (quote: {
    readonly text: string;
    readonly truncated?: boolean | undefined;
  }) => {
    const selectionText = formatQuickQaSelectionText(quote, maxSelectionBytes);
    if (!selectionText) return;
    await ask(selectionText, null, null, { selectionOnly: true, replace: true });
  };

  return {
    thread,
    running,
    error,
    ask,
    askSelection,
    stop,
    reset,
    list,
    async remove(id: string) {
      await storage.removeItem((await prefix()) + id);
    },
  };
}
