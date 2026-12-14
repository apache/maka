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
  AgentSession,
  AgentSessionPosition,
  UiMutation,
  UiService,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Output } from '../../../../products/maka/workbench/app/host';
import { currentLocale, tr } from '../../../../products/maka/workbench/app/locale';
import {
  formatQuickQaPrompt,
  MAX_QUICK_QA_QUOTE_BYTES,
  previewQuickQaQuote,
  QUICK_QA_HISTORY_DETAIL_CHARS,
} from '../../../../products/maka/workbench/app/quickQaSelection';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from '../../../../products/maka/workbench/app/quickToolsSettingsBus';
import { roomResult } from '../../../../products/maka/workbench/app/roomMessage';
import {
  createQuickQuestionController,
  type QuickThread,
  type QuickThreadQuote,
} from './questionCore';

export type { QuickThread, QuickThreadQuote };

const SYNC_QUESTIONS_KEY = 'maka.quick-launcher.sync-questions';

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
  getUiLocale: () => string | null | undefined = () => currentLocale(),
) {
  return createQuickQuestionController({
    createSignal: signal,
    storage: Storage,
    onCleanup: cleanup,
    translate: tr,
    getUiLocale,
    formatPrompt: formatQuickQaPrompt,
    maxSelectionBytes: MAX_QUICK_QA_QUOTE_BYTES,
    openBot,
    beginSample,
    isPromoted,
    newId: randomUUID,
  });
}

export function createQuickQaStore(agent: UiService) {
  const openBot = async (): Promise<string> => {
    const receipt = await agent.mutation('openBot', {});
    const result = roomResult<Output<'agent', 'openBot'>>(receipt.reply);
    if (result.kind !== 'opened') throw Error(result.reason);
    return result.sessionId;
  };
  let promoted: { threadId: string; sessionId: string } | null = null;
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
    const stillSameThread = () => question.thread()?.id === item.id;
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
        if (stillSameThread()) question.error.set(tr('Could not open the conversation.'));
        return;
      }
      promoted = null;
    } catch (reason) {
      if (stillSameThread()) question.error.set(String(reason));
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
            title: previewQuickQaQuote(item.turns[0]!.question, QUICK_QA_HISTORY_DETAIL_CHARS),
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
