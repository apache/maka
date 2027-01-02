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

import { normalizeLocaleTag } from '../../../../packages/plugin-sdk/src/i18n.ts';
import type {
  AgentHistoryChunk,
  OperationReply,
  UiMutation,
} from '../../../../packages/plugin-sdk/src/index.js';

export const QUICK_HISTORY_PREFIX = 'maka.quick-history.';
export const QUICK_QA_DEFAULT_SYSTEM_PROMPT =
  "Answer the user's question directly and concisely in their language.";

const ELLIPSIS = '…';

export function describeQuickQaResponseLanguage(uiLocale?: string | null): string | null {
  if (typeof uiLocale !== 'string') return null;
  const normalized = normalizeLocaleTag(uiLocale);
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

export interface QuickThreadQuote {
  text: string;
  truncated?: boolean;
}

export interface SelectionAutoSubmitRequest {
  readonly quote: QuickThreadQuote;
  consumed: boolean;
}

export interface QuickQaPanelParams {
  readonly fromHistory?: boolean;
  readonly fromSelection?: boolean;
  readonly selectionRequest?: SelectionAutoSubmitRequest;
}

export function createSelectionAutoSubmitRequest(
  quote: QuickThreadQuote,
): SelectionAutoSubmitRequest {
  return { quote, consumed: false };
}

/**
 * Consumes a selection request on the request object itself so hot-reloads / re-activations
 * that remount QuickQaPanelView with preserved panel.params never re-submit an already-handled selection.
 */
export function consumeSelectionAutoSubmitRequest(
  params: QuickQaPanelParams | undefined,
): QuickThreadQuote | null {
  if (params?.fromSelection !== true) return null;
  const request = params.selectionRequest;
  if (!request || request.consumed) return null;
  request.consumed = true;
  return request.quote;
}

export function triggerSelectionAutoSubmit(
  params: QuickQaPanelParams | undefined,
  askSelection: (quote: QuickThreadQuote) => Promise<void> | void,
): boolean {
  const quote = consumeSelectionAutoSubmitRequest(params);
  if (!quote) return false;
  void askSelection(quote);
  return true;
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
  | 'Select a model for Baka first.'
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
        ? translate('Select a model for Baka first.')
        : failure.diagnostic,
    );
  }
  throw Error(translate('Quick question failed.'));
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

function readQuickThread(raw: string, key: string, root: string): QuickThread | null {
  let item: QuickThread;
  try {
    item = JSON.parse(raw);
  } catch {
    return null;
  }
  if (
    typeof item?.id !== 'string' ||
    !item.id ||
    root + item.id !== key ||
    !Number.isFinite(item.updatedAt) ||
    !Array.isArray(item.turns) ||
    item.turns.length === 0 ||
    !item.turns.every(
      (turn) =>
        typeof turn?.question === 'string' &&
        typeof turn.answer === 'string' &&
        (turn.quote === undefined || typeof turn.quote?.text === 'string'),
    )
  ) {
    return null;
  }
  return item;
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
  formatPrompt: (question: string, quote: QuickThreadQuote | null) => string;
  normalizeSelection: (raw: string) => QuickThreadQuote | null;
  openBaka: () => Promise<string>;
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

export function createQuickQuestionController(deps: CreateQuickQuestionControllerDeps) {
  const {
    createSignal,
    storage,
    onCleanup,
    translate,
    getUiLocale,
    formatPrompt,
    normalizeSelection,
    openBaka,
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

  const prefix = async () => QUICK_HISTORY_PREFIX + (await openBaka()) + '.';
  const historyOwners = new Map<string, number>();
  const list = async (active: () => boolean = () => true): Promise<QuickThread[]> => {
    const root = await prefix();
    if (!active()) return [];
    const keys = (await storage.keys()).filter((key) => key.startsWith(root));
    if (!active()) return [];
    const values = await Promise.all(keys.map((key) => storage.getItem(key)));
    return values.flatMap((value, index) => {
      if (value === null) return [];
      const item = readQuickThread(value, keys[index]!, root);
      if (item) return [item];
      console.warn('Skipping an unreadable local Quick Q&A history entry');
      return [];
    });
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
    let historyKey = '';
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
      const sessionId = await openBaka();
      if (!isCurrent() || runState.stopped) return;
      historyKey = QUICK_HISTORY_PREFIX + sessionId + '.' + value.id;
      historyOwners.set(historyKey, runState.id);
      await storage.setItem(historyKey, JSON.stringify(value));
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
        uiLocale: selectionOnly ? getUiLocale?.() : undefined,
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
        if (historyOwners.get(historyKey) === runState.id) {
          historyOwners.delete(historyKey);
          if (isCurrent() || value.turns.some((turn) => turn.answer.length > 0)) {
            await storage.setItem(historyKey, JSON.stringify(value));
          }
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

  const askSelection = async (quote: QuickThreadQuote) => {
    const normalized = normalizeSelection(quote.text);
    if (!normalized) return;
    const selectionText =
      (quote.truncated || normalized.truncated) && !normalized.text.endsWith(ELLIPSIS)
        ? `${normalized.text}${ELLIPSIS}`
        : normalized.text;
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
      const key = (await prefix()) + id;
      historyOwners.delete(key);
      await storage.removeItem(key);
    },
  };
}

export interface PromotedThreadRef {
  readonly threadId: string;
  readonly sessionId: string;
}

export interface PromoteQuickThreadDeps {
  readonly thread: QuickQuestionSignal<QuickThread | null>;
  readonly running: QuickQuestionSignal<boolean>;
  readonly error: QuickQuestionSignal<string>;
  readonly promoting: QuickQuestionSignal<boolean>;
  readonly getPromoted: () => PromotedThreadRef | null;
  readonly setPromoted: (next: PromotedThreadRef | null) => void;
  readonly findExistingSessionId: (threadId: string) => Promise<string | undefined>;
  readonly importThread: (item: QuickThread) => Promise<string>;
  readonly removeLocal: (threadId: string) => Promise<void>;
  readonly openMainSession: (id: string) => Promise<boolean>;
  readonly openFailedMessage: () => string;
}

export async function promoteQuickThread(deps: PromoteQuickThreadDeps): Promise<void> {
  const item = deps.thread();
  if (!item || deps.promoting() || deps.running() || !item.turns.length) return;
  const stillSameThread = () => deps.thread()?.id === item.id;
  deps.promoting.set(true);
  deps.error.set('');
  try {
    const currentPromoted = deps.getPromoted();
    let id = currentPromoted?.threadId === item.id ? currentPromoted.sessionId : undefined;
    if (!id) {
      id = await deps.findExistingSessionId(item.id);
    }
    if (!id) {
      id = await deps.importThread(item);
    }
    deps.setPromoted({ threadId: item.id, sessionId: id });
    await deps.removeLocal(item.id);
    // Keep the committed import and local cleanup, but do not steal focus or dismiss a newer selection.
    if (!stillSameThread()) {
      deps.setPromoted(null);
      return;
    }
    const opened = await deps.openMainSession(id);
    if (!opened) {
      if (stillSameThread()) deps.error.set(deps.openFailedMessage());
      return;
    }
    deps.setPromoted(null);
  } catch (reason) {
    if (stillSameThread()) deps.error.set(String(reason));
  } finally {
    deps.promoting.set(false);
  }
}

export interface QuickQaHistorySearchEntry<
  T extends { readonly title: string; readonly local?: QuickThread },
> {
  readonly item: T;
  readonly displayTitle: string;
  readonly match: number;
}

export function filterQuickQaHistoryItems<
  T extends { readonly title: string; readonly local?: QuickThread },
>(
  items: readonly T[],
  query: string,
  matchTitle: (fields: readonly string[], query: string) => number | null,
  previewLocalTitle: (title: string) => string,
): QuickQaHistorySearchEntry<T>[] {
  const trimmed = query.trim();
  return items.flatMap((item) => {
    const match = trimmed ? matchTitle([item.title], trimmed) : 0;
    if (match === null) return [];
    return [
      {
        item,
        displayTitle: item.local ? previewLocalTitle(item.title) : item.title,
        match,
      },
    ];
  });
}
