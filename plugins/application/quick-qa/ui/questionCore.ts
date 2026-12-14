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
import {
  buildQuickQaSystemPrompt,
  formatQuickQaPrompt,
  formatQuickQaSelectionText,
  type QuickQaQuote,
} from '../../../../products/maka/workbench/app/quickQaSelection.ts';

export const QUICK_HISTORY_PREFIX = 'maka.quick-history.';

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

export function createQuickQuestionController(deps: CreateQuickQuestionControllerDeps) {
  const {
    createSignal,
    storage,
    onCleanup,
    translate,
    getUiLocale,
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
    quote?: QuickQaQuote | QuickThreadQuote | null,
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
          content: formatQuickQaPrompt(turn.question, turn.quote ?? null),
        });
        if (turn.answer) messages.push({ role: 'assistant', content: turn.answer });
      }
      messages.push({ role: 'user', content: formatQuickQaPrompt(question, turnQuote ?? null) });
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

  const askSelection = async (quote: QuickQaQuote) => {
    const selectionText = formatQuickQaSelectionText(quote);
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
