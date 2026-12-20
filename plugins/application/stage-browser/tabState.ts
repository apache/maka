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

import {
  deriveTabTitle,
  normalizeAddressBarUrl,
  type UrlRejectReason,
  validateStrictHttpUrl,
} from './urlSecurity.ts';

export const MAX_BROWSER_TABS = 12;
export const MAX_HISTORY_ENTRIES = 50;

export interface BrowserTab {
  readonly id: string;
  /** Current displayed URL (updated by both explicit navigations and WebView page navigations). */
  readonly url: string | null;
  /** Explicit URL requested for the WebView to load; only updated by explicit user/external navigations. */
  readonly requestedUrl: string | null;
  /** Monotonic counter incremented on every explicit load/reload/history step so WebView reloads reliably without looping on passive page navigations. */
  readonly navigationNonce: number;
  readonly title: string;
  readonly addressDraft: string;
  readonly history: readonly string[];
  readonly historyIndex: number;
  readonly loading: boolean;
  readonly nativeCanGoBack: boolean;
  readonly nativeCanGoForward: boolean;
  /** Direction of an in-flight native WebView goBack/goForward step awaiting its load callback. */
  readonly pendingHistoryStep?: 'back' | 'forward' | null;
  readonly error: string | null;
  /** Monotonic access sequence used for deterministic LRU eviction of inactive tabs at MAX_BROWSER_TABS. */
  readonly lastAccessedAt: number;
}

export interface BrowserState {
  readonly tabs: readonly BrowserTab[];
  readonly activeTabId: string;
  readonly nextTabSeq: number;
  readonly accessSeq: number;
}

export interface OpenTabResult {
  readonly state: BrowserState;
  readonly tabId: string;
  readonly created: boolean;
  readonly limitReached: boolean;
}

export interface NavigateResult {
  readonly state: BrowserState;
  readonly ok: boolean;
  readonly url?: string;
  readonly reason?: UrlRejectReason;
}

function makeTab(id: string, url: string | null, accessSeq: number, title?: string): BrowserTab {
  return {
    id,
    url,
    requestedUrl: url,
    navigationNonce: url ? 1 : 0,
    title: deriveTabTitle(url, title, ''),
    addressDraft: url ?? '',
    history: url ? [url] : [],
    historyIndex: url ? 0 : -1,
    loading: false,
    nativeCanGoBack: false,
    nativeCanGoForward: false,
    pendingHistoryStep: null,
    error: null,
    lastAccessedAt: accessSeq,
  };
}

/**
 * Resolves the URL a freshly mounted WebView should load for a tab,
 * preserving the latest in-page navigation (`tab.url`) over the initial `requestedUrl`.
 */
export function resolveMountedTabUrl(tab: Pick<BrowserTab, 'url' | 'requestedUrl'>): string | null {
  return tab.url ?? tab.requestedUrl;
}

export function createInitialBrowserState(
  initialUrl?: string,
  initialTitle?: string,
): BrowserState {
  let validUrl: string | null = null;
  if (initialUrl) {
    const validated = normalizeAddressBarUrl(initialUrl);
    if (validated.ok) validUrl = validated.url;
  }
  const first = makeTab('tab-1', validUrl, 1, initialTitle);
  return {
    tabs: [first],
    activeTabId: first.id,
    nextTabSeq: 2,
    accessSeq: 1,
  };
}

export function getActiveTab(state: BrowserState): BrowserTab {
  return state.tabs.find((tab) => tab.id === state.activeTabId) ?? state.tabs[0]!;
}

export function canTabGoBack(tab: BrowserTab): boolean {
  return tab.nativeCanGoBack || tab.historyIndex > 0;
}

export function canTabGoForward(tab: BrowserTab): boolean {
  return (
    tab.nativeCanGoForward || (tab.historyIndex >= 0 && tab.historyIndex < tab.history.length - 1)
  );
}

export function openTab(
  state: BrowserState,
  options?: { readonly url?: string; readonly title?: string; readonly activate?: boolean },
): OpenTabResult {
  if (state.tabs.length >= MAX_BROWSER_TABS) {
    return {
      state,
      tabId: state.activeTabId,
      created: false,
      limitReached: true,
    };
  }

  let validUrl: string | null = null;
  if (options?.url) {
    const validated = normalizeAddressBarUrl(options.url);
    if (validated.ok) validUrl = validated.url;
  }

  const nextAccess = state.accessSeq + 1;
  const id = `tab-${state.nextTabSeq}`;
  const tab = makeTab(id, validUrl, nextAccess, options?.title);
  const activate = options?.activate ?? true;

  const previousTabs = activate
    ? state.tabs.map((existing) =>
        existing.id === state.activeTabId
          ? {
              ...existing,
              nativeCanGoBack: false,
              nativeCanGoForward: false,
              pendingHistoryStep: null,
            }
          : existing,
      )
    : state.tabs;

  return {
    state: {
      tabs: [...previousTabs, tab],
      activeTabId: activate ? id : state.activeTabId,
      nextTabSeq: state.nextTabSeq + 1,
      accessSeq: nextAccess,
    },
    tabId: id,
    created: true,
    limitReached: false,
  };
}

export function selectTab(state: BrowserState, tabId: string): BrowserState {
  if (state.activeTabId === tabId) return state;
  if (!state.tabs.some((tab) => tab.id === tabId)) return state;
  const previousActiveId = state.activeTabId;
  const nextAccess = state.accessSeq + 1;
  return {
    ...state,
    activeTabId: tabId,
    accessSeq: nextAccess,
    tabs: state.tabs.map((tab) => {
      if (tab.id === tabId) {
        return {
          ...tab,
          lastAccessedAt: nextAccess,
          nativeCanGoBack: false,
          nativeCanGoForward: false,
          pendingHistoryStep: null,
        };
      }
      if (tab.id === previousActiveId) {
        return {
          ...tab,
          nativeCanGoBack: false,
          nativeCanGoForward: false,
          pendingHistoryStep: null,
        };
      }
      return tab;
    }),
  };
}

export function closeTab(state: BrowserState, tabId: string): BrowserState {
  const index = state.tabs.findIndex((tab) => tab.id === tabId);
  if (index === -1) return state;

  const nextAccess = state.accessSeq + 1;
  if (state.tabs.length === 1) {
    const replacementId = `tab-${state.nextTabSeq}`;
    const replacement = makeTab(replacementId, null, nextAccess);
    return {
      tabs: [replacement],
      activeTabId: replacementId,
      nextTabSeq: state.nextTabSeq + 1,
      accessSeq: nextAccess,
    };
  }

  const nextTabs = state.tabs.filter((tab) => tab.id !== tabId);
  let nextActive = state.activeTabId;
  if (state.activeTabId === tabId) {
    const fallbackIndex = Math.min(index, nextTabs.length - 1);
    nextActive = nextTabs[fallbackIndex]!.id;
  }

  const switchedActive = state.activeTabId === tabId;
  return {
    ...state,
    tabs: nextTabs.map((tab) =>
      tab.id === nextActive
        ? {
            ...tab,
            lastAccessedAt: nextAccess,
            ...(switchedActive
              ? {
                  nativeCanGoBack: false,
                  nativeCanGoForward: false,
                  pendingHistoryStep: null,
                }
              : {}),
          }
        : tab,
    ),
    activeTabId: nextActive,
    accessSeq: nextAccess,
  };
}

function updateTabById(
  state: BrowserState,
  tabId: string,
  updater: (tab: BrowserTab) => BrowserTab,
): BrowserState {
  let changed = false;
  const nextTabs = state.tabs.map((tab) => {
    if (tab.id !== tabId) return tab;
    const updated = updater(tab);
    if (updated !== tab) changed = true;
    return updated;
  });
  return changed ? { ...state, tabs: nextTabs } : state;
}

function pushHistory(
  history: readonly string[],
  historyIndex: number,
  nextUrl: string,
): { readonly history: readonly string[]; readonly historyIndex: number } {
  const current = historyIndex >= 0 ? history[historyIndex] : undefined;
  if (current === nextUrl) {
    return { history, historyIndex };
  }
  const base = historyIndex >= 0 ? history.slice(0, historyIndex + 1) : [];
  const appended = [...base, nextUrl];
  const overflow = Math.max(0, appended.length - MAX_HISTORY_ENTRIES);
  const trimmed = overflow > 0 ? appended.slice(overflow) : appended;
  return {
    history: trimmed,
    historyIndex: trimmed.length - 1,
  };
}

export function navigateTab(
  state: BrowserState,
  tabId: string,
  rawUrl: string,
  options?: { readonly title?: string; readonly strict?: boolean },
): NavigateResult {
  const validation = options?.strict
    ? validateStrictHttpUrl(rawUrl)
    : normalizeAddressBarUrl(rawUrl);

  if (!validation.ok) {
    return {
      state,
      ok: false,
      reason: validation.reason,
    };
  }

  const nextAccess = state.accessSeq + 1;
  const nextState = updateTabById({ ...state, accessSeq: nextAccess }, tabId, (tab) => {
    const nextHistory = pushHistory(tab.history, tab.historyIndex, validation.url);
    return {
      ...tab,
      url: validation.url,
      requestedUrl: validation.url,
      navigationNonce: tab.navigationNonce + 1,
      title: deriveTabTitle(validation.url, options?.title, ''),
      addressDraft: validation.url,
      history: nextHistory.history,
      historyIndex: nextHistory.historyIndex,
      loading: true,
      nativeCanGoBack: false,
      nativeCanGoForward: false,
      pendingHistoryStep: null,
      error: null,
      lastAccessedAt: nextAccess,
    };
  });

  return {
    state: nextState,
    ok: true,
    url: validation.url,
  };
}

export function beginNativeHistoryStep(
  state: BrowserState,
  tabId: string,
  direction: 'back' | 'forward',
): BrowserState {
  return updateTabById(state, tabId, (tab) =>
    tab.pendingHistoryStep === direction ? tab : { ...tab, pendingHistoryStep: direction },
  );
}

export function goBackInHistory(
  state: BrowserState,
  tabId: string,
): { readonly state: BrowserState; readonly navigatedUrl: string | null } {
  const tab = state.tabs.find((item) => item.id === tabId);
  if (!tab || tab.historyIndex <= 0) {
    return { state, navigatedUrl: null };
  }
  const nextIndex = tab.historyIndex - 1;
  const targetUrl = tab.history[nextIndex]!;
  const nextState = updateTabById(state, tabId, (current) => ({
    ...current,
    url: targetUrl,
    requestedUrl: targetUrl,
    navigationNonce: current.navigationNonce + 1,
    addressDraft: targetUrl,
    historyIndex: nextIndex,
    loading: true,
    nativeCanGoBack: false,
    nativeCanGoForward: false,
    pendingHistoryStep: null,
    error: null,
  }));
  return { state: nextState, navigatedUrl: targetUrl };
}

export function goForwardInHistory(
  state: BrowserState,
  tabId: string,
): { readonly state: BrowserState; readonly navigatedUrl: string | null } {
  const tab = state.tabs.find((item) => item.id === tabId);
  if (!tab || tab.historyIndex < 0 || tab.historyIndex >= tab.history.length - 1) {
    return { state, navigatedUrl: null };
  }
  const nextIndex = tab.historyIndex + 1;
  const targetUrl = tab.history[nextIndex]!;
  const nextState = updateTabById(state, tabId, (current) => ({
    ...current,
    url: targetUrl,
    requestedUrl: targetUrl,
    navigationNonce: current.navigationNonce + 1,
    addressDraft: targetUrl,
    historyIndex: nextIndex,
    loading: true,
    nativeCanGoBack: false,
    nativeCanGoForward: false,
    pendingHistoryStep: null,
    error: null,
  }));
  return { state: nextState, navigatedUrl: targetUrl };
}

export function setAddressDraft(state: BrowserState, tabId: string, draft: string): BrowserState {
  return updateTabById(state, tabId, (tab) =>
    tab.addressDraft === draft ? tab : { ...tab, addressDraft: draft },
  );
}

export function setTabError(
  state: BrowserState,
  tabId: string,
  error: string | null,
): BrowserState {
  return updateTabById(state, tabId, (tab) => ({
    ...tab,
    loading: error ? false : tab.loading,
    error,
  }));
}

export function bumpTabReload(state: BrowserState, tabId: string): BrowserState {
  return updateTabById(state, tabId, (tab) => {
    const reloadUrl = tab.url ?? tab.requestedUrl;
    if (!reloadUrl) return tab;
    return {
      ...tab,
      requestedUrl: reloadUrl,
      navigationNonce: tab.navigationNonce + 1,
      loading: true,
      error: null,
    };
  });
}

export interface WebViewNavigationPatch {
  readonly url?: string;
  readonly title?: string;
  readonly loading?: boolean;
  readonly canGoBack?: boolean;
  readonly canGoForward?: boolean;
}

/**
 * Passively sync live navigation metadata emitted by the mounted WebView.
 * Deliberately preserves `requestedUrl` and `navigationNonce` so in-page link clicks
 * never trigger a remount/reload loop.
 */
export function syncWebViewNavigation(
  state: BrowserState,
  tabId: string,
  patch: WebViewNavigationPatch,
  options?: { readonly preserveAddressDraft?: boolean },
): BrowserState {
  return updateTabById(state, tabId, (tab) => {
    let nextUrl = tab.url;
    let nextHistory = tab.history;
    let nextHistoryIndex = tab.historyIndex;
    let nextPendingStep = tab.pendingHistoryStep ?? null;

    if (typeof patch.url === 'string' && patch.url.trim()) {
      const validated = validateStrictHttpUrl(patch.url);
      if (validated.ok) {
        nextUrl = validated.url;
        const currentUrl = tab.historyIndex >= 0 ? tab.history[tab.historyIndex] : undefined;
        const prevUrl = tab.historyIndex > 0 ? tab.history[tab.historyIndex - 1] : undefined;
        const fwdUrl =
          tab.historyIndex >= 0 && tab.historyIndex + 1 < tab.history.length
            ? tab.history[tab.historyIndex + 1]
            : undefined;

        if (currentUrl === validated.url) {
          if (patch.loading === false) nextPendingStep = null;
        } else if (
          (nextPendingStep === 'back' && prevUrl === validated.url) ||
          (nextPendingStep === null && prevUrl === validated.url && patch.canGoForward === true)
        ) {
          nextHistoryIndex = tab.historyIndex - 1;
          nextPendingStep = null;
        } else if (
          (nextPendingStep === 'forward' && fwdUrl === validated.url) ||
          (nextPendingStep === null && fwdUrl === validated.url && patch.canGoBack === true)
        ) {
          nextHistoryIndex = tab.historyIndex + 1;
          nextPendingStep = null;
        } else {
          const pushed = pushHistory(tab.history, tab.historyIndex, validated.url);
          nextHistory = pushed.history;
          nextHistoryIndex = pushed.historyIndex;
          nextPendingStep = null;
        }
      }
    } else if (patch.loading === false) {
      nextPendingStep = null;
    }

    const nextTitle =
      typeof patch.title === 'string' && patch.title.trim()
        ? patch.title.trim()
        : tab.title || deriveTabTitle(nextUrl, undefined, '');

    return {
      ...tab,
      url: nextUrl,
      title: nextTitle,
      addressDraft: options?.preserveAddressDraft || !nextUrl ? tab.addressDraft : nextUrl,
      history: nextHistory,
      historyIndex: nextHistoryIndex,
      loading: typeof patch.loading === 'boolean' ? patch.loading : tab.loading,
      nativeCanGoBack: typeof patch.canGoBack === 'boolean' ? patch.canGoBack : tab.nativeCanGoBack,
      nativeCanGoForward:
        typeof patch.canGoForward === 'boolean' ? patch.canGoForward : tab.nativeCanGoForward,
      pendingHistoryStep: nextPendingStep,
      error: patch.loading ? null : tab.error,
    };
  });
}

function findLruInactiveTab(state: BrowserState): BrowserTab | null {
  let candidate: BrowserTab | null = null;
  for (const tab of state.tabs) {
    if (tab.id === state.activeTabId) continue;
    if (!candidate || tab.lastAccessedAt < candidate.lastAccessedAt) {
      candidate = tab;
    }
  }
  return candidate;
}

/**
 * Open a validated URL requested by an Agent tool or Launchpad search item.
 * - If `!newTab` and a tab already points to the same normalized URL, focuses it.
 * - If `!newTab` and the active tab is empty, reuses the active tab.
 * - Otherwise opens a new tab.
 * - When already at MAX_BROWSER_TABS, replaces the least-recently-accessed **inactive** tab
 *   instead of hijacking the page the user is currently viewing.
 */
export function openUrlForExternalRequest(
  state: BrowserState,
  request: { readonly url: string; readonly title?: string; readonly newTab?: boolean },
): NavigateResult & { readonly tabId: string; readonly limitReached: boolean } {
  const validated = validateStrictHttpUrl(request.url);
  if (!validated.ok) {
    return {
      state,
      ok: false,
      reason: validated.reason,
      tabId: state.activeTabId,
      limitReached: false,
    };
  }

  if (!request.newTab) {
    const existing = state.tabs.find((tab) => tab.url === validated.url);
    if (existing) {
      const selected = selectTab(state, existing.id);
      const updated = request.title
        ? updateTabById(selected, existing.id, (tab) => ({
            ...tab,
            title: deriveTabTitle(validated.url, request.title, tab.title),
          }))
        : selected;
      return {
        state: updated,
        ok: true,
        url: validated.url,
        tabId: existing.id,
        limitReached: false,
      };
    }

    const active = getActiveTab(state);
    if (!active.url) {
      const nav = navigateTab(state, active.id, validated.url, {
        title: request.title,
        strict: true,
      });
      return { ...nav, tabId: active.id, limitReached: false };
    }
  }

  const opened = openTab(state, {
    url: validated.url,
    title: request.title,
    activate: true,
  });
  if (opened.created) {
    return {
      state: opened.state,
      ok: true,
      url: validated.url,
      tabId: opened.tabId,
      limitReached: false,
    };
  }

  // At tab cap: replace the least-recently-accessed INACTIVE tab so the user's active tab is never clobbered.
  const victim = findLruInactiveTab(state) ?? getActiveTab(state);
  const nextAccess = state.accessSeq + 1;
  const replacedTab: BrowserTab = {
    id: victim.id,
    url: validated.url,
    requestedUrl: validated.url,
    navigationNonce: victim.navigationNonce + 1,
    title: deriveTabTitle(validated.url, request.title, ''),
    addressDraft: validated.url,
    history: [validated.url],
    historyIndex: 0,
    loading: true,
    nativeCanGoBack: false,
    nativeCanGoForward: false,
    error: null,
    lastAccessedAt: nextAccess,
  };
  const nextState: BrowserState = {
    ...state,
    activeTabId: victim.id,
    accessSeq: nextAccess,
    tabs: state.tabs.map((tab) => (tab.id === victim.id ? replacedTab : tab)),
  };
  return {
    state: nextState,
    ok: true,
    url: validated.url,
    tabId: victim.id,
    limitReached: true,
  };
}

/** Build a clean Markdown reference to insert into the conversation composer. */
export function buildShareLinkPrompt(tab: Pick<BrowserTab, 'url' | 'title'>): string | null {
  if (!tab.url) return null;
  const validated = validateStrictHttpUrl(tab.url);
  if (!validated.ok) return null;
  const cleanTitle = tab.title.trim().replace(/[\[\]]/g, '');
  if (!cleanTitle || cleanTitle === validated.url) {
    return validated.url;
  }
  const safeHref = validated.url.replace(/\(/g, '%28').replace(/\)/g, '%29');
  return `[${cleanTitle}](${safeHref})`;
}
