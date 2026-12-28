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

import { cleanup, type JSX, platform, type Signal, signal, WebView } from 'nsh';
import type {
  StageSearchContext,
  StageSearchItem,
  StageViewProps,
  UiActivation,
  UiContext,
  UiHost,
  UiSubscription,
  UiToolProps,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { BrowserOpenEvent, BrowserOpenRequest } from '../contract';
import {
  type BrowserControlClientLike,
  BrowserOpenSyncState,
  browserScopeKey,
  probeWebViewAvailability,
  resolveStageTarget,
  ScopedBrowserStore,
} from '../sessionStore';
import { type BrowserState, MAX_BROWSER_TABS } from '../tabState';
import { normalizeAddressBarUrl } from '../urlSecurity';
import {
  type BrowserStageRouteParams,
  BrowserStageView,
  formatTabSearchDetail,
  formatTabSearchLabel,
} from './BrowserStageView';
import { BrowserToolCard } from './BrowserToolCard';
import { createBrowserTranslator } from './i18n';

const SUBSCRIBE_RETRY_DELAY_MS = 1_500;
const FAST_RECONNECT_THRESHOLD_MS = 250;

export function activate(context: UiContext<UiHost, JSX.Element>): UiActivation<JSX.Element> {
  const t = createBrowserTranslator(() => context.locale());

  // Session-scoped browser state store: each session maintains isolated tabs, active context,
  // and consumed route-param keys so distinct sessions never leak webpage context and Stage
  // tab switches never replay stale BrowserOpen parameters.
  const scopeSignals = new Map<string, Signal<BrowserState>>();
  const store = new ScopedBrowserStore({
    onScopeChange(scopeKey, nextState) {
      const existing = scopeSignals.get(scopeKey);
      if (existing) existing.set(nextState);
    },
    onScopeEvict(scopeKey) {
      scopeSignals.delete(scopeKey);
    },
  });

  const getScopeSignal = (sessionId: string | null | undefined): Signal<BrowserState> => {
    const key = browserScopeKey(sessionId);
    let sig = scopeSignals.get(key);
    if (!sig) {
      sig = signal<BrowserState>(store.getState(sessionId));
      scopeSignals.set(key, sig);
    }
    return sig;
  };

  // Resolve the active deployment path (instance.path) dynamically rather than context.instance
  // (UUID identity) so Launchpad search routes match resources.ts Stage lookup reliably.
  const currentStageTarget = () =>
    resolveStageTarget(context.runtime.stages(), context.instance, context.package.id, 'browser');

  // Passive Host subscription bridge for Agent BrowserOpen tool requests (desktop WebView only).
  const control = context.services.control?.[0];
  let disposed = false;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let activeStream: UiSubscription<BrowserOpenEvent> | null = null;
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
      }, SUBSCRIBE_RETRY_DELAY_MS);
    });

  const dispatchOpenBatch = (bootId: string, requests: readonly BrowserOpenRequest[]) => {
    const applied = store.applyHostOpenBatch(bootId, requests);
    if (applied.limitReachedSessions.length > 0) {
      context.ui?.toast({
        tone: 'info',
        message: t('tabLimitToast', { max: MAX_BROWSER_TABS }),
      });
    }
    // Activate the Stage Browser once per target session without overwriting route params;
    // all requests in the batch are already applied sequentially to each scope's BrowserState.
    for (const targetSessionId of applied.sessionsToOpen) {
      context.openStage('browser', {
        tabKey: 'browser',
        sessionId: targetSessionId,
      });
    }
  };

  cleanup(() => {
    disposed = true;
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
    const stream = activeStream;
    activeStream = null;
    if (stream) {
      void stream.close().catch(() => {});
    }
    scopeSignals.clear();
  });

  if (control) {
    const controlClient: BrowserControlClientLike = {
      subscribe(method, input) {
        return control.subscribe(method, input) as Promise<UiSubscription<BrowserOpenEvent>>;
      },
    };
    const syncState = new BrowserOpenSyncState();

    void (async () => {
      const availability = await probeWebViewAvailability(platform.idiom === 'terminal', () =>
        WebView.available(),
      );
      if (disposed || availability !== 'available') {
        return;
      }

      while (!disposed) {
        const startedAt = Date.now();
        let eventsReceived = 0;
        try {
          const stream = await syncState.openSubscription(controlClient);
          if (disposed) {
            void stream.close().catch(() => {});
            break;
          }
          activeStream = stream;
          while (!disposed) {
            const event = await stream.next();
            if (disposed || event === null) break;
            eventsReceived += 1;
            syncState.consumeEvent(event, dispatchOpenBatch);
          }
          if (activeStream === stream) {
            activeStream = null;
          }
          void stream.close().catch(() => {});
        } catch {
          const stream = activeStream;
          activeStream = null;
          if (stream) {
            void stream.close().catch(() => {});
          }
        }
        if (disposed) break;
        if (eventsReceived === 0 || Date.now() - startedAt < FAST_RECONNECT_THRESHOLD_MS) {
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
          const typedProps = stageProps as StageViewProps<BrowserStageRouteParams, JSX.Element>;
          const scopeSig = getScopeSignal(typedProps.sessionId);
          return (
            <BrowserStageView
              stageProps={typedProps}
              context={context}
              state={() => scopeSig()}
              setState={(next) => store.setState(typedProps.sessionId, next)}
              consumeRouteParams={(params) =>
                store.consumeRouteParams(typedProps.sessionId, params)
              }
              t={t}
            />
          );
        },
        async search(query: string, ctx: StageSearchContext): Promise<readonly StageSearchItem[]> {
          const items: StageSearchItem[] = [];
          const trimmed = query.trim();
          const lower = trimmed.toLowerCase();
          const stageTarget = currentStageTarget();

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

          // 2. Match open browser tabs strictly within the requesting session's scope
          const scopedState = store.peekState(ctx.sessionId);
          if (scopedState) {
            for (const tab of scopedState.tabs) {
              if (!tab.url) continue;
              const title = formatTabSearchLabel(tab, t('newTab'));
              if (
                lower.length > 0 &&
                !title.toLowerCase().includes(lower) &&
                !tab.url.toLowerCase().includes(lower)
              ) {
                continue;
              }
              localRequestSeq -= 1;
              items.push({
                id: `browser-tab:${tab.id}`,
                title,
                detail: formatTabSearchDetail(tab, t('searchActiveTabDetail')),
                icon: 'globe',
                route: {
                  target: stageTarget,
                  tabKey: 'browser',
                  params: {
                    tabId: tab.id,
                    requestSeq: localRequestSeq,
                  } satisfies BrowserStageRouteParams,
                },
              });
            }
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
