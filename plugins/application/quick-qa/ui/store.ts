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

import { randomUUID } from 'crypto';
import { cleanup, signal, Storage } from 'nsh';
import type {
  AgentCreated,
  AgentHistoryChunk,
  AgentSession,
  AgentSessionPosition,
  OperationReply,
  UiMutation,
  UiService,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Output } from '../../../../products/maka/workbench/app/host';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  formatQuickQaPrompt,
  type QuickQaQuote,
} from '../../../../products/maka/workbench/app/quickQaSelection';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from '../../../../products/maka/workbench/app/quickToolsSettingsBus';
import { roomResult } from '../../../../products/maka/workbench/app/roomMessage';

const SYNC_QUESTIONS_KEY = 'maka.quick-launcher.sync-questions';
const QUICK_HISTORY_PREFIX = 'maka.quick-history.';

interface SampleResult {
  modelId: string;
  text: string;
  usage: NonNullable<AgentHistoryChunk['replyInfo']>['usage'];
  durationMs: number;
}

function returnedSample(reply: OperationReply): SampleResult {
  const receipt = reply.receipt;
  const outcome = receipt.kind === 'recorded' ? receipt.outcome : receipt;
  const failure = outcome.kind === 'returned' ? outcome.result : outcome;
  if (failure.kind === 'success') return failure.value as SampleResult;
  if ('diagnostic' in failure) {
    throw Error(
      failure.diagnostic === 'agent_sample_model_unavailable'
        ? tr('Select a model for Maka Bot first.')
        : failure.diagnostic,
    );
  }
  throw Error(tr('Quick question failed.'));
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

export interface QuickHistoryItem {
  id: string;
  title: string;
  updatedAt: number;
  local?: QuickThread;
}

export function createQuickQuestion(
  openBot: () => Promise<string>,
  beginSample?: (input: unknown) => Promise<UiMutation>,
  isPromoted?: (threadId: string) => boolean,
) {
  const thread = signal<QuickThread | null>(null);
  const running = signal(false);
  const error = signal('');
  let runId = 0;
  let active: UiMutation | undefined;
  let stopped = false;
  const prefix = async () => QUICK_HISTORY_PREFIX + (await openBot()) + '.';
  const save = (runScope: string, value: QuickThread) =>
    Storage.setItem(runScope + value.id, JSON.stringify(value));
  const list = async (): Promise<QuickThread[]> => {
    const root = await prefix();
    const keys = (await Storage.keys()).filter((key) => key.startsWith(root));
    const values = await Promise.all(keys.map((key) => Storage.getItem(key)));
    return values.flatMap((value) => (value ? [JSON.parse(value) as QuickThread] : []));
  };
  const stop = () => {
    stopped = true;
    active?.cancel();
  };
  const reset = () => {
    runId += 1;
    stopped = true;
    const previous = active;
    active = undefined;
    previous?.cancel();
    running.set(false);
    thread.set(null);
    error.set('');
  };
  cleanup(stop);
  const ask = async (
    text: string,
    existing: QuickThread | null,
    quote?: QuickQaQuote | QuickThreadQuote | null,
  ) => {
    const question = text.trim();
    if (!question || running()) return;
    if (existing && isPromoted?.(existing.id)) {
      error.set(tr('Continue in the main window to keep chatting.'));
      return;
    }
    const previous = existing?.turns ?? [];
    if (previous.length >= 32) {
      error.set(tr('Continue in the main window to keep chatting.'));
      return;
    }
    const turnQuote: QuickThreadQuote | undefined = quote
      ? { text: quote.text, ...(quote.truncated ? { truncated: true } : {}) }
      : undefined;
    const run = ++runId;
    const isCurrent = () => run === runId;
    let runScope = '';
    error.set('');
    running.set(true);
    stopped = false;
    const askedAt = Date.now();
    let value: QuickThread = {
      id: existing?.id ?? randomUUID(),
      updatedAt: askedAt,
      turns: [
        ...previous,
        { question, askedAt, answer: '', ...(turnQuote ? { quote: turnQuote } : {}) },
      ],
    };
    thread.set(value);
    try {
      const sessionId = await openBot();
      if (!isCurrent()) return;
      runScope = QUICK_HISTORY_PREFIX + sessionId + '.';
      await save(runScope, value);
      if (!isCurrent() || stopped) return;
      if (!beginSample) throw Error(tr('Quick question failed.'));
      const messages: { role: 'user' | 'assistant'; content: string }[] = [];
      for (const turn of previous) {
        messages.push({
          role: 'user',
          content: formatQuickQaPrompt(turn.question, turn.quote ?? null),
        });
        if (turn.answer) messages.push({ role: 'assistant', content: turn.answer });
      }
      messages.push({ role: 'user', content: formatQuickQaPrompt(question, turnQuote ?? null) });
      const mutation = await beginSample({
        system: "Answer the user's question directly and concisely in their language.",
        sessionId,
        messages,
        thinkingLevel: 'least',
        maxTokens: 2048,
      });
      if (!isCurrent()) {
        mutation.cancel();
        return;
      }
      active = mutation;
      if (stopped) mutation.cancel();
      let answer = '';
      for (;;) {
        const event = await mutation.next();
        if (!isCurrent()) {
          mutation.cancel();
          return;
        }
        if (!event || event.kind === 'not_dispatched') throw Error(tr('Quick question failed.'));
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
          const output = returnedSample(event.reply);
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
                answeredAt: Date.now(),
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
      if (isCurrent() && !stopped) error.set(String(cause));
    } finally {
      try {
        if (runScope && (isCurrent() || value.turns.some((turn) => turn.answer.length > 0))) {
          await save(runScope, value);
        }
      } catch (cause) {
        if (isCurrent()) error.set(String(cause));
      }
      if (isCurrent()) {
        active = undefined;
        running.set(false);
      }
    }
  };
  return {
    thread,
    running,
    error,
    ask,
    stop,
    reset,
    list,
    async remove(id: string) {
      await Storage.removeItem((await prefix()) + id);
    },
  };
}

export function createQuickQaStore(agent: UiService) {
  const openBot = async (): Promise<string> => {
    const receipt = await agent.mutation('openBot', {});
    const result = roomResult<Output<'agent', 'openBot'>>(receipt.reply);
    if (result.kind !== 'opened') throw Error(result.reason);
    return result.sessionId;
  };
  let promoted: { threadId: string; sessionId: string } | null = null;
  let nextPendingQuoteId = 0;
  const pendingQuoteState = signal<{ id: number; quote: QuickQaQuote } | null>(null);
  const pendingQuote = () => pendingQuoteState()?.quote ?? null;
  const setPendingQuote = (quote: QuickQaQuote): number => {
    const id = ++nextPendingQuoteId;
    pendingQuoteState.set({ id, quote });
    return id;
  };
  const clearPendingQuote = (expectedId?: number) => {
    const current = pendingQuoteState();
    if (!current) return;
    if (expectedId !== undefined && current.id !== expectedId) return;
    pendingQuoteState.set(null);
  };
  const question = createQuickQuestion(
    openBot,
    (input) => agent.beginMutation('sample', input),
    (threadId) => promoted?.threadId === threadId,
  );
  const promoting = signal(false);
  const library = signal<QuickHistoryItem[]>([]);
  const libraryStatus = signal('');
  let loadingLibrary = 0;

  const syncQuestions = signal(false);
  const syncFailure = signal<unknown>(null);
  let syncChosen = false;
  let saving: Promise<void> = Promise.resolve();
  const syncReady = Storage.getItem(SYNC_QUESTIONS_KEY)
    .then((value) => {
      if (!syncChosen) syncQuestions.set(value === 'true');
    })
    .catch((reason) => syncFailure.set(reason));

  const stopExternalSync = subscribeQuickToolsExternalApply((next) => {
    syncChosen = true;
    syncQuestions.set(next.quickQaSyncQuestions);
  });
  cleanup(stopExternalSync);

  const setSyncQuestions = (next: boolean) => {
    syncChosen = true;
    syncQuestions.set(next);
    saving = saving
      .then(async () => {
        await Storage.setItem(SYNC_QUESTIONS_KEY, String(next));
        notifyQuickToolsLocalChange('quickQaSyncQuestions');
      })
      .catch((reason) => syncFailure.set(reason));
  };

  const formalQuestions = async (): Promise<AgentSession[]> => {
    const matches: AgentSession[] = [];
    let position: AgentSessionPosition = { kind: 'start' };
    for (;;) {
      const result = (await agent.query('list', {
        kind: 'agent',
        filter: 'all',
        position,
      })) as Output<'agent', 'list'>;
      matches.push(...result.sessions.filter((item) => item.labels.includes('quick-question')));
      if (!result.after) return matches;
      position = { kind: 'after', revision: result.revision, cursor: result.after };
    }
  };

  const createQuickSession = async (sessionId: string): Promise<string> => {
    const source = (await agent.query('observe', { sessionId })) as Output<'agent', 'observe'>;
    const receipt = await agent.mutation('create', {
      title: tr('New quick question'),
      automaticTitle: true,
      labels: ['quick-question'],
      workspace: { kind: 'session', sessionId },
      backend: source.session.backend ?? source.rememberedBackend,
    });
    const result = roomResult<AgentCreated>(receipt.reply);
    if (result.kind !== 'created') throw Error(result.reason);
    return result.session.id;
  };

  const promote = async (openMainSession: (id: string) => Promise<boolean>) => {
    const item = question.thread();
    if (!item || promoting() || question.running() || !item.turns.length) return;
    promoting.set(true);
    question.error.set('');
    try {
      let id = promoted?.threadId === item.id ? promoted.sessionId : undefined;
      if (!id) {
        const existing = (await formalQuestions()).find((s) =>
          s.labels.includes('quick:' + item.id),
        );
        id = existing?.id;
      }
      if (!id) {
        const sessionId = await openBot();
        const bot = (await agent.query('observe', { sessionId })) as Output<'agent', 'observe'>;
        const receipt = await agent.mutation('import', {
          kind: 'quick_question',
          thread: item.id,
          turns: item.turns.map(({ question: q, answer, replyInfo, quote }) => ({
            question: formatQuickQaPrompt(q, quote ?? null),
            answer,
            replyInfo,
          })),
          title: [...item.turns[0]!.question].slice(0, 80).join('').replace(/\s+/g, ' ').trim(),
          path: bot.session.workspace.path,
          backend: bot.session.backend ?? bot.rememberedBackend,
        });
        const result = roomResult<Output<'agent', 'import'>>(receipt.reply);
        if (result.kind !== 'imported') throw Error(result.kind);
        id = result.session.id;
      }
      promoted = { threadId: item.id, sessionId: id };
      await question.remove(item.id);
      const opened = await openMainSession(id);
      if (!opened) {
        question.error.set(tr('Could not open the conversation.'));
        return;
      }
      promoted = null;
    } catch (reason) {
      question.error.set(String(reason));
    } finally {
      promoting.set(false);
    }
  };

  const loadHistory = async (stillActive: () => boolean) => {
    const request = ++loadingLibrary;
    try {
      library.set([]);
      libraryStatus.set(tr('Loading…'));
      const [sessions, local] = await Promise.all([formalQuestions(), question.list()]);
      if (request !== loadingLibrary || !stillActive()) return;
      const published = new Set(sessions.flatMap((item) => item.labels));
      const matches: QuickHistoryItem[] = [
        ...sessions,
        ...local
          .filter((item) => !published.has('quick:' + item.id))
          .map((item) => ({
            id: item.id,
            title: item.turns[0]!.question,
            updatedAt: item.updatedAt,
            local: item,
          })),
      ];
      library.set(matches.sort((a, b) => b.updatedAt - a.updatedAt));
      libraryStatus.set(matches.length ? '' : tr('No conversations yet.'));
    } catch (reason) {
      if (request === loadingLibrary) libraryStatus.set(String(reason));
    }
  };

  const cancelHistoryLoad = () => {
    ++loadingLibrary;
  };

  return {
    openBot,
    question,
    pendingQuote,
    setPendingQuote,
    clearPendingQuote,
    promoting,
    library,
    libraryStatus,
    syncQuestions,
    syncFailure,
    syncReady,
    setSyncQuestions,
    createQuickSession,
    promote,
    loadHistory,
    cancelHistoryLoad,
  };
}

export type QuickQaStore = ReturnType<typeof createQuickQaStore>;
