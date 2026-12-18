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

import { cleanup, type JSX, signal } from 'nsh';
import type {
  StageSearchContext,
  StageSearchItem,
  StageViewProps,
  UiActivation,
  UiContext,
  UiHost,
  UiToolProps,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { BrowserOpenRequest, BrowserPollOutput, BrowserSnapshotOutput } from '../contract';
import { type BrowserState, createInitialBrowserState } from '../tabState';
import { normalizeAddressBarUrl } from '../urlSecurity';
import {
  type BrowserStageRouteParams,
  BrowserStageView,
  formatTabSearchDetail,
  formatTabSearchLabel,
} from './BrowserStageView';
import { BrowserToolCard } from './BrowserToolCard';
import { createBrowserTranslator } from './i18n';

const POLL_TIMEOUT_MS = 20_000;
const POLL_RETRY_DELAY_MS = 1_500;
const FAST_EMPTY_POLL_THRESHOLD_MS = 250;

export function activate(context: UiContext<UiHost, JSX.Element>): UiActivation<JSX.Element> {
  const t = createBrowserTranslator(() => context.locale());
  const browserState = signal<BrowserState>(createInitialBrowserState());
  const stageTarget = { path: [...context.instance], id: 'browser' };

  // Background long-poll bridge for Agent BrowserOpen tool requests.
  const control = context.services.control?.[0];
  let disposed = false;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let localRequestSeq = 0;

  const sleepRetry = () =>
    new Promise<void>((resolve) => {
      if (disposed) {
        resolve();
        return;
      }
      retryTimer = setTimeout(() => {
        retryTimer = null;
        resolve();
      }, POLL_RETRY_DELAY_MS);
    });

  const dispatchOpenRequests = (requests: readonly BrowserOpenRequest[]) => {
    for (const req of requests) {
      context.openStage('browser', {
        tabKey: 'browser',
        sessionId: req.sessionId,
        params: {
          url: req.url,
          title: req.title,
          newTab: req.newTab,
          requestSeq: req.seq,
        } satisfies BrowserStageRouteParams,
      });
    }
  };

  cleanup(() => {
    disposed = true;
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
  });

  if (control) {
    void (async () => {
      let cursor = 0;
      const syncSnapshot = async (deliverPending: boolean) => {
        const snap = (await control.query('snapshot', {})) as BrowserSnapshotOutput | null;
        if (disposed || !snap) return;
        if (deliverPending && Array.isArray(snap.requests) && snap.requests.length > 0) {
          dispatchOpenRequests(snap.requests);
        }
        if (typeof snap.seq === 'number' && Number.isFinite(snap.seq)) {
          cursor = Math.max(0, Math.floor(snap.seq));
        }
      };

      try {
        await syncSnapshot(false);
      } catch {
        // Fallback to cursor 0 if initial snapshot fails temporarily.
      }

      while (!disposed) {
        const startedAt = Date.now();
        try {
          const reply = (await control.query('pollOpenRequests', {
            afterSeq: cursor,
            timeoutMs: POLL_TIMEOUT_MS,
          })) as BrowserPollOutput | null;
          if (disposed) break;

          // Host restarted (seq counter reset below our cursor): reset cursor and re-pull snapshot
          // so post-restart BrowserOpen calls are never silently missed.
          if (reply && typeof reply.seq === 'number' && reply.seq < cursor) {
            cursor = 0;
            await syncSnapshot(true);
            await sleepRetry();
            continue;
          }

          const received = reply && Array.isArray(reply.requests) ? reply.requests : [];
          if (received.length > 0) {
            dispatchOpenRequests(received);
            for (const req of received) {
              if (req.seq > cursor) cursor = req.seq;
            }
          }
          if (reply && typeof reply.seq === 'number' && reply.seq > cursor) {
            cursor = reply.seq;
          }

          // Guard against tight spin-loops if host closed its queue and returns immediately with empty requests.
          if (received.length === 0 && Date.now() - startedAt < FAST_EMPTY_POLL_THRESHOLD_MS) {
            await sleepRetry();
          }
        } catch {
          if (disposed) break;
          await sleepRetry();
        }
      }
    })();
  }

  return {
    exports: {
      browser: {
        kind: 'stage',
        render(stageProps: StageViewProps<unknown, JSX.Element>) {
          return (
            <BrowserStageView
              stageProps={stageProps as StageViewProps<BrowserStageRouteParams, JSX.Element>}
              context={context}
              state={browserState}
              t={t}
            />
          );
        },
        async search(query: string, _ctx: StageSearchContext): Promise<readonly StageSearchItem[]> {
          const items: StageSearchItem[] = [];
          const trimmed = query.trim();
          const lower = trimmed.toLowerCase();

          // 1. Direct URL entry from Launchpad / ⌘K
          if (trimmed.length > 0) {
            const candidate = normalizeAddressBarUrl(trimmed);
            if (candidate.ok) {
              localRequestSeq -= 1;
              items.push({
                id: `browser-open:${candidate.url}`,
                title: candidate.url,
                detail: t('searchOpenUrlDetail'),
                icon: 'globe',
                route: {
                  target: stageTarget,
                  tabKey: 'browser',
                  params: {
                    url: candidate.url,
                    newTab: true,
                    requestSeq: localRequestSeq,
                  } satisfies BrowserStageRouteParams,
                },
              });
            }
          }

          // 2. Match currently open browser tabs
          for (const tab of browserState().tabs) {
            if (!tab.url) continue;
            const title = formatTabSearchLabel(tab, t('newTab'));
            if (
              lower.length > 0 &&
              !title.toLowerCase().includes(lower) &&
              !tab.url.toLowerCase().includes(lower)
            ) {
              continue;
            }
            items.push({
              id: `browser-tab:${tab.id}`,
              title,
              detail: formatTabSearchDetail(tab, t('searchActiveTabDetail')),
              icon: 'globe',
              route: {
                target: stageTarget,
                tabKey: 'browser',
                params: { tabId: tab.id } satisfies BrowserStageRouteParams,
              },
            });
          }

          return items.slice(0, 8);
        },
      },
      'open-browser': {
        kind: 'command',
        run(cmdCtx) {
          const arg = typeof cmdCtx.argument === 'string' ? cmdCtx.argument.trim() : '';
          if (arg) {
            const validated = normalizeAddressBarUrl(arg);
            if (validated.ok) {
              localRequestSeq -= 1;
              context.openStage('browser', {
                tabKey: 'browser',
                sessionId: cmdCtx.sessionId,
                params: {
                  url: validated.url,
                  requestSeq: localRequestSeq,
                } satisfies BrowserStageRouteParams,
              });
              return;
            }
          }
          context.openStage('browser', {
            tabKey: 'browser',
            sessionId: cmdCtx.sessionId,
          });
        },
      },
      'browser-open': {
        kind: 'tool_renderer',
        render(toolProps: UiToolProps) {
          return (
            <BrowserToolCard
              {...toolProps}
              uiContext={context}
              t={t}
              openInBrowser={(url, title, sessionId) => {
                localRequestSeq -= 1;
                context.openStage('browser', {
                  tabKey: 'browser',
                  sessionId,
                  params: {
                    url,
                    title,
                    requestSeq: localRequestSeq,
                  } satisfies BrowserStageRouteParams,
                });
              }}
            />
          );
        },
      },
    },
  };
}
