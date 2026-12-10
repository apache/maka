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

import { cleanup, effect, signal, type JSX, type Signal } from 'nsh';
import type {
  UiEmbeddedViewProps,
  UiModule,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickPanelView,
  quickToolView,
  type QuickFallback,
  type QuickItem,
  type QuickPanelInput,
  type QuickToolInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createHost, HostProvider } from '../../../../products/maka/workbench/app/host';
import { localizedKeywords, tr } from '../../../../products/maka/workbench/app/locale';
import {
  QUICK_QA_HISTORY_DETAIL_CHARS,
  previewQuickQaQuote,
  quickQaSelection,
  type QuickQaQuote,
} from '../../../../products/maka/workbench/app/quickQaSelection';
import { afterKeyword, matchOf } from '../../../shared/quick-search';
import { QuickQuestionPanel } from './panel';
import { QuickQaSettings, quickQaSettingsSearch } from './settings';
import { createQuickQaStore, type QuickQaStore } from './store';

interface PanelParams {
  readonly fromHistory?: boolean;
  readonly fromSelection?: boolean;
  readonly quoteId?: number;
}

const keywords = () =>
  localizedKeywords(
    ['qa', 'history', 'library', 'quick question history'],
    'launcher.keywords.quick_ask',
  );

function QuickQaTool(props: {
  input: QuickToolInput;
  store: QuickQaStore;
  panelOpen: Signal<boolean>;
}) {
  const { input, store, panelOpen } = props;
  const inHistory = () => input.activeEntry() === 'history';
  effect(() => {
    if (input.visible() && inHistory() && !panelOpen()) {
      void store.loadHistory(() => input.visible() && inHistory() && !panelOpen());
    } else {
      store.cancelHistoryLoad();
    }
  });

  const openFromSelection = (quote: QuickQaQuote): boolean => {
    store.question.reset();
    const quoteId = store.setPendingQuote(quote);
    const opened = input.openPanel('question', {
      params: { fromSelection: true, quoteId } satisfies PanelParams,
    });
    if (opened === false) {
      store.clearPendingQuote(quoteId);
      return false;
    }
    if (opened && typeof (opened as Promise<boolean>).then === 'function') {
      void (opened as Promise<boolean>).then(
        (ok) => {
          if (!ok) store.clearPendingQuote(quoteId);
        },
        () => store.clearPendingQuote(quoteId),
      );
    }
    return true;
  };
  cleanup(quickQaSelection.register({ open: openFromSelection }));

  let creating = false;
  const openHistorySession = async (id: string) => {
    if (creating) return;
    creating = true;
    try {
      await input.openSession(id, { target: 'launcher' });
    } catch (reason) {
      input.report(reason);
    } finally {
      creating = false;
    }
  };
  const askQuestion = async (text: string) => {
    if (creating || !text) return;
    creating = true;
    try {
      await store.syncReady;
      if (!input.visible()) return;
      if (!store.syncQuestions()) {
        if (store.question.running()) return;
        store.clearPendingQuote();
        const pending = store.question.ask(text, null);
        input.openPanel('question', { params: { fromHistory: false } satisfies PanelParams });
        await pending;
        return;
      }
      const sessionId = await store.openBot();
      if (!input.visible()) return;
      const id = await store.createQuickSession(sessionId);
      if (!input.visible()) return;
      await input.openSession(id, { target: 'launcher', initialMessage: text });
    } catch (reason) {
      input.report(reason);
    } finally {
      creating = false;
    }
  };

  input.attach({
    entries: () => [
      {
        id: 'history',
        title: tr('Quick Q&A'),
        icon: 'maka',
        keywords: keywords(),
        maxItems: 'unlimited',
      },
    ],
    fallbacks: (): readonly QuickFallback[] => [
      {
        id: 'quick-question',
        title: tr('Quick question'),
        shortcut: 'mod+enter',
        run: (text) => void askQuestion(text),
      },
    ],
    emptyMessage: () => (inHistory() ? store.libraryStatus() : ''),
    items(): readonly QuickItem[] {
      if (!inHistory()) return [];
      const text = (afterKeyword(input.query(), keywords()) ?? '').trim();
      return store.library().flatMap((item) => {
        const match = text ? matchOf([item.title], text) : 0;
        if (match === null) return [];
        return [
          {
            id: 'history/' + item.id,
            title: item.title,
            ...(item.local?.turns[0]?.quote
              ? {
                  detail: previewQuickQaQuote(
                    item.local.turns[0].quote.text,
                    QUICK_QA_HISTORY_DETAIL_CHARS,
                  ),
                }
              : {}),
            icon: 'note' as const,
            source: tr('Quick Q&A'),
            action: tr('Open'),
            match,
            run: () => {
              if (!item.local) {
                void openHistorySession(item.id);
                return;
              }
              if (store.question.running() && store.question.thread()?.id !== item.id) return;
              if (!store.question.running()) {
                store.clearPendingQuote();
                store.question.thread.set(item.local);
                store.question.error.set('');
              }
              input.openPanel('question', { params: { fromHistory: true } satisfies PanelParams });
            },
          },
        ];
      });
    },
  });
  return null;
}

function QuickQaPanelView(props: {
  input: QuickPanelInput;
  store: QuickQaStore;
  host: ReturnType<typeof createHost>;
  panelOpen: Signal<boolean>;
}) {
  const params = props.input.params as PanelParams | undefined;
  const fromHistory = params?.fromHistory === true;
  const fromSelection = params?.fromSelection === true;
  const quoteId = params?.quoteId;
  if (!fromSelection) props.store.clearPendingQuote();
  effect(() => {
    props.panelOpen.set(true);
    cleanup(() => {
      props.panelOpen.set(false);
      // Scope cleanup to this panel's quote id so re-opening with a newer selection is not wiped.
      if (quoteId !== undefined) props.store.clearPendingQuote(quoteId);
      else props.store.clearPendingQuote();
    });
  });
  return (
    <HostProvider value={props.host}>
      <QuickQuestionPanel
        question={props.store.question}
        pendingQuote={props.store.pendingQuote}
        clearPendingQuote={() => props.store.clearPendingQuote()}
        promoting={props.store.promoting}
        promote={() =>
          void props.store.promote((id) => props.input.openSession(id, { target: 'main' }))
        }
        back={() => {
          if (fromSelection) {
            if (props.input.close) props.input.close();
            else props.input.back();
          } else if (fromHistory) {
            props.input.back();
          } else {
            props.input.enter('history');
          }
        }}
      />
    </HostProvider>
  );
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const agent = context.services.agent?.[0];
  if (!agent) throw new Error('Quick Q&A requires the agent service.');
  const host = createHost(context.application);
  const store = createQuickQaStore(agent);
  const panelOpen = signal(false);
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) => (
          <QuickQaTool input={input} store={store} panelOpen={panelOpen} />
        ),
      },
      question: {
        kind: 'view',
        contract: quickPanelView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickPanelInput, JSX.Element>) => (
          <QuickQaPanelView input={input} store={store} host={host} panelOpen={panelOpen} />
        ),
      },
      preferences: {
        kind: 'settings',
        search: quickQaSettingsSearch,
        render: () => <QuickQaSettings store={store} />,
      },
    },
  };
};
