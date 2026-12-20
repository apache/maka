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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  beginNativeHistoryStep,
  buildShareLinkPrompt,
  bumpTabReload,
  canTabGoBack,
  canTabGoForward,
  closeTab,
  createInitialBrowserState,
  getActiveTab,
  goBackInHistory,
  goForwardInHistory,
  MAX_BROWSER_TABS,
  MAX_HISTORY_ENTRIES,
  navigateTab,
  openTab,
  openUrlForExternalRequest,
  resolveMountedTabUrl,
  selectTab,
  setAddressDraft,
  setTabError,
  syncWebViewNavigation,
} from '../tabState.ts';

test('tab lifecycle supports opening up to MAX_BROWSER_TABS (12), switching, and closing safely', () => {
  let state = createInitialBrowserState();
  assert.equal(state.tabs.length, 1);
  assert.equal(getActiveTab(state).url, null);
  assert.equal(getActiveTab(state).requestedUrl, null);
  assert.equal(getActiveTab(state).navigationNonce, 0);

  for (let i = 2; i <= MAX_BROWSER_TABS; i++) {
    const res = openTab(state, { url: `https://example.com/${i}` });
    assert.equal(res.created, true);
    assert.equal(res.limitReached, false);
    state = res.state;
  }
  assert.equal(state.tabs.length, MAX_BROWSER_TABS);

  // 13th tab is rejected cleanly
  const overflow = openTab(state, { url: 'https://example.com/13' });
  assert.equal(overflow.created, false);
  assert.equal(overflow.limitReached, true);
  assert.equal(overflow.state.tabs.length, MAX_BROWSER_TABS);

  // Switch & close middle tab
  state = selectTab(state, 'tab-3');
  assert.equal(state.activeTabId, 'tab-3');
  state = closeTab(state, 'tab-3');
  assert.equal(state.tabs.length, MAX_BROWSER_TABS - 1);
  assert.equal(state.activeTabId, 'tab-4');

  // Closing the last remaining tab resets to a fresh empty tab
  let single = createInitialBrowserState('https://example.com');
  single = closeTab(single, single.activeTabId);
  assert.equal(single.tabs.length, 1);
  assert.equal(getActiveTab(single).url, null);
  assert.equal(getActiveTab(single).requestedUrl, null);
  assert.equal(getActiveTab(single).id, 'tab-2');
});

test('explicit navigation always bumps navigationNonce and requestedUrl while passive WebView sync does not', () => {
  let state = createInitialBrowserState();
  const tabId = state.activeTabId;

  // 1. Address bar navigation to first URL
  const nav1 = navigateTab(state, tabId, 'example.com/1');
  assert.equal(nav1.ok, true);
  state = nav1.state;
  assert.equal(getActiveTab(state).url, 'https://example.com/1');
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/1');
  assert.equal(getActiveTab(state).navigationNonce, 1);
  assert.equal(canTabGoBack(getActiveTab(state)), false);
  assert.equal(canTabGoForward(getActiveTab(state)), false);

  // 2. Passive in-page link click from WebView must NOT touch requestedUrl or navigationNonce
  state = syncWebViewNavigation(state, tabId, {
    url: 'https://example.com/1/details',
    title: 'Details',
    loading: false,
    canGoBack: true,
    canGoForward: false,
  });
  assert.equal(getActiveTab(state).url, 'https://example.com/1/details');
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/1');
  assert.equal(getActiveTab(state).navigationNonce, 1);

  // 3. Address bar navigation to a NEW URL MUST bump navigationNonce and update requestedUrl
  state = navigateTab(state, tabId, 'https://example.com/2').state;
  assert.equal(getActiveTab(state).url, 'https://example.com/2');
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/2');
  assert.equal(getActiveTab(state).navigationNonce, 2);

  // 4. Same-URL re-navigation bumps navigationNonce without duplicating history
  const historyLenBefore = getActiveTab(state).history.length;
  state = navigateTab(state, tabId, 'https://example.com/2').state;
  assert.equal(getActiveTab(state).history.length, historyLenBefore);
  assert.equal(getActiveTab(state).navigationNonce, 3);

  // 5. History back & forward MUST bump navigationNonce and update requestedUrl
  const back = goBackInHistory(state, tabId);
  assert.equal(back.navigatedUrl, 'https://example.com/1/details');
  state = back.state;
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/1/details');
  assert.equal(getActiveTab(state).navigationNonce, 4);
  assert.equal(canTabGoBack(getActiveTab(state)), true);
  assert.equal(canTabGoForward(getActiveTab(state)), true);

  const fwd = goForwardInHistory(state, tabId);
  assert.equal(fwd.navigatedUrl, 'https://example.com/2');
  state = fwd.state;
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/2');
  assert.equal(getActiveTab(state).navigationNonce, 5);

  // 6. Reload bumps navigationNonce and targets current url
  state = bumpTabReload(state, tabId);
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/2');
  assert.equal(getActiveTab(state).navigationNonce, 6);

  // 7. Branching after back truncates forward history
  state = goBackInHistory(state, tabId).state;
  state = navigateTab(state, tabId, 'https://example.com/branch').state;
  assert.deepEqual(getActiveTab(state).history, [
    'https://example.com/1',
    'https://example.com/1/details',
    'https://example.com/branch',
  ]);
  assert.equal(canTabGoForward(getActiveTab(state)), false);

  // 8. Reject dangerous URL without mutating state
  const bad = navigateTab(state, tabId, 'javascript:alert(1)');
  assert.equal(bad.ok, false);
  assert.equal(bad.reason, 'unsupported_scheme');
  assert.equal(bad.state, state);

  // 9. History cap
  for (let i = 0; i < MAX_HISTORY_ENTRIES + 10; i++) {
    state = navigateTab(state, tabId, `https://example.com/page-${i}`).state;
  }
  assert.equal(getActiveTab(state).history.length, MAX_HISTORY_ENTRIES);
});

test('syncWebViewNavigation updates metadata safely and respects focused address draft', () => {
  let state = createInitialBrowserState('https://example.com');
  const tabId = state.activeTabId;

  state = setAddressDraft(state, tabId, 'localhost:3000');
  state = syncWebViewNavigation(
    state,
    tabId,
    {
      url: 'https://example.com/docs',
      title: 'Example Docs',
      loading: false,
      canGoBack: true,
      canGoForward: false,
    },
    { preserveAddressDraft: true },
  );

  const tab = getActiveTab(state);
  assert.equal(tab.url, 'https://example.com/docs');
  assert.equal(tab.title, 'Example Docs');
  assert.equal(tab.addressDraft, 'localhost:3000');
  assert.equal(tab.nativeCanGoBack, true);

  // Malicious URL reported from WebView is ignored
  state = syncWebViewNavigation(state, tabId, { url: 'javascript:alert(1)' });
  assert.equal(getActiveTab(state).url, 'https://example.com/docs');

  // Error + reload reset updates requestedUrl to current navigated url
  state = setTabError(state, tabId, 'ERR_CONNECTION_REFUSED');
  assert.equal(getActiveTab(state).error, 'ERR_CONNECTION_REFUSED');
  assert.equal(getActiveTab(state).loading, false);
  const nonceBeforeReload = getActiveTab(state).navigationNonce;
  state = bumpTabReload(state, tabId);
  assert.equal(getActiveTab(state).error, null);
  assert.equal(getActiveTab(state).loading, true);
  assert.equal(getActiveTab(state).requestedUrl, 'https://example.com/docs');
  assert.equal(getActiveTab(state).navigationNonce, nonceBeforeReload + 1);
});

test('openUrlForExternalRequest reuses blank or matching tabs and replaces LRU inactive tab at 12-tab cap', () => {
  let state = createInitialBrowserState();

  // Reuses blank tab
  const first = openUrlForExternalRequest(state, {
    url: 'http://localhost:5173',
    title: 'Local App',
  });
  assert.equal(first.ok, true);
  assert.equal(first.state.tabs.length, 1);
  assert.equal(getActiveTab(first.state).title, 'Local App');
  assert.equal(getActiveTab(first.state).requestedUrl, 'http://localhost:5173/');
  state = first.state;

  // Opens new tab for different URL
  const second = openUrlForExternalRequest(state, {
    url: 'https://github.com/apache/maka',
  });
  assert.equal(second.ok, true);
  assert.equal(second.state.tabs.length, 2);
  state = second.state;

  // Reuses existing matching tab when newTab is false
  const focusExisting = openUrlForExternalRequest(state, {
    url: 'http://localhost:5173/',
    newTab: false,
  });
  assert.equal(focusExisting.ok, true);
  assert.equal(focusExisting.state.tabs.length, 2);
  assert.equal(focusExisting.tabId, 'tab-1');
  state = focusExisting.state;

  // Forces a new tab when newTab is true
  const forcedNew = openUrlForExternalRequest(state, {
    url: 'http://localhost:5173/',
    newTab: true,
  });
  assert.equal(forcedNew.ok, true);
  assert.equal(forcedNew.state.tabs.length, 3);
  state = forcedNew.state;

  // Fill up to MAX_BROWSER_TABS; tab-2 (github.com/apache/maka) was least recently accessed.
  while (state.tabs.length < MAX_BROWSER_TABS) {
    state = openTab(state, { url: `https://example.com/${state.tabs.length}` }).state;
  }
  const activeBeforeCap = getActiveTab(state);
  assert.equal(activeBeforeCap.id, 'tab-12');
  const activeUrlBeforeCap = activeBeforeCap.url;

  const atLimit = openUrlForExternalRequest(state, {
    url: 'https://apache.org',
    title: 'Apache',
    newTab: true,
  });
  assert.equal(atLimit.ok, true);
  assert.equal(atLimit.limitReached, true);
  assert.equal(atLimit.state.tabs.length, MAX_BROWSER_TABS);
  // Active tab before request (tab-12) must remain untouched!
  const preservedActive = atLimit.state.tabs.find((t) => t.id === activeBeforeCap.id);
  assert.ok(preservedActive);
  assert.equal(preservedActive.url, activeUrlBeforeCap);
  // LRU inactive tab (tab-2) was replaced and focused
  assert.equal(atLimit.tabId, 'tab-2');
  assert.equal(getActiveTab(atLimit.state).id, 'tab-2');
  assert.equal(getActiveTab(atLimit.state).url, 'https://apache.org/');
  assert.equal(getActiveTab(atLimit.state).requestedUrl, 'https://apache.org/');
  assert.deepEqual(getActiveTab(atLimit.state).history, ['https://apache.org/']);

  // Rejects unsafe scheme
  const unsafe = openUrlForExternalRequest(state, { url: 'file:///etc/passwd' });
  assert.equal(unsafe.ok, false);
  assert.equal(unsafe.reason, 'unsupported_scheme');
});

test('buildShareLinkPrompt formats safe Markdown links, escapes parentheses, and rejects blank/unsafe tabs', () => {
  assert.equal(buildShareLinkPrompt({ url: null, title: '' }), null);
  assert.equal(buildShareLinkPrompt({ url: 'javascript:alert(1)', title: 'Bad' }), null);
  assert.equal(
    buildShareLinkPrompt({ url: 'https://github.com/apache/maka', title: 'Apache [Maka]' }),
    '[Apache Maka](https://github.com/apache/maka)',
  );
  assert.equal(
    buildShareLinkPrompt({
      url: 'https://en.wikipedia.org/wiki/Rust_(programming_language)',
      title: 'Rust',
    }),
    '[Rust](https://en.wikipedia.org/wiki/Rust_%28programming_language%29)',
  );
  assert.equal(
    buildShareLinkPrompt({ url: 'http://localhost:3000/', title: 'http://localhost:3000/' }),
    'http://localhost:3000/',
  );
});

test('remount URL preserves in-page navigation across tab switches and native goBack/goForward moves history cursor without duplicating', () => {
  let state = createInitialBrowserState('https://example.com/a');
  const tab1 = state.activeTabId;

  // In-page navigation A -> B
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/b',
    title: 'Page B',
    loading: false,
    canGoBack: true,
    canGoForward: false,
  });
  assert.equal(resolveMountedTabUrl(getActiveTab(state)), 'https://example.com/b');
  assert.deepEqual(getActiveTab(state).history, ['https://example.com/a', 'https://example.com/b']);
  assert.equal(getActiveTab(state).historyIndex, 1);

  // Native goBack() callback must step historyIndex 1 -> 0 instead of appending [A, B, A]
  state = beginNativeHistoryStep(state, tab1, 'back');
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/a',
    title: 'Page A',
    loading: false,
    canGoBack: false,
    canGoForward: true,
  });
  assert.deepEqual(getActiveTab(state).history, ['https://example.com/a', 'https://example.com/b']);
  assert.equal(getActiveTab(state).historyIndex, 0);
  assert.equal(canTabGoBack(getActiveTab(state)), false);
  assert.equal(canTabGoForward(getActiveTab(state)), true);

  // Native goForward() callback steps historyIndex 0 -> 1 cleanly
  state = beginNativeHistoryStep(state, tab1, 'forward');
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/b',
    title: 'Page B',
    loading: false,
    canGoBack: true,
    canGoForward: false,
  });
  assert.deepEqual(getActiveTab(state).history, ['https://example.com/a', 'https://example.com/b']);
  assert.equal(getActiveTab(state).historyIndex, 1);

  // Trackpad swipe-back (without beginNativeHistoryStep) also steps cursor back instead of appending
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/a',
    loading: false,
    canGoBack: false,
    canGoForward: true,
  });
  assert.deepEqual(getActiveTab(state).history, ['https://example.com/a', 'https://example.com/b']);
  assert.equal(getActiveTab(state).historyIndex, 0);

  // Step forward again to B, switch to Tab 2, then back to Tab 1
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/b',
    loading: false,
    canGoBack: true,
    canGoForward: false,
  });
  const opened2 = openTab(state, { url: 'https://example.com/other' });
  state = opened2.state;
  state = selectTab(state, tab1);

  // Remounting Tab 1 reloads in-page navigated URL (B), resets stale native flags, and still allows JS back to A
  const remounted = getActiveTab(state);
  assert.equal(resolveMountedTabUrl(remounted), 'https://example.com/b');
  assert.equal(remounted.nativeCanGoBack, false);
  assert.equal(remounted.nativeCanGoForward, false);
  assert.equal(remounted.pendingHistoryStep, null);
  assert.equal(canTabGoBack(remounted), true);
  const jsBack = goBackInHistory(state, tab1);
  assert.equal(jsBack.navigatedUrl, 'https://example.com/a');
  assert.equal(getActiveTab(jsBack.state).historyIndex, 0);

  // Also verify native flags + pendingHistoryStep reset when switching away via selectTab or closing active tab
  state = syncWebViewNavigation(state, tab1, {
    url: 'https://example.com/b',
    loading: false,
    canGoBack: true,
    canGoForward: true,
  });
  state = beginNativeHistoryStep(state, tab1, 'back');
  state = selectTab(state, opened2.tabId);
  const inactiveTab1 = state.tabs.find((t) => t.id === tab1);
  assert.equal(inactiveTab1.nativeCanGoBack, false);
  assert.equal(inactiveTab1.nativeCanGoForward, false);
  assert.equal(inactiveTab1.pendingHistoryStep, null);

  // Re-set native flags on Tab 2, close Tab 2, and verify newly active Tab 1 has clean native flags
  state = syncWebViewNavigation(state, tab1, {
    canGoBack: true,
    canGoForward: true,
  });
  state = beginNativeHistoryStep(state, tab1, 'forward');
  state = closeTab(state, opened2.tabId);
  assert.equal(state.activeTabId, tab1);
  assert.equal(getActiveTab(state).nativeCanGoBack, false);
  assert.equal(getActiveTab(state).nativeCanGoForward, false);
  assert.equal(getActiveTab(state).pendingHistoryStep, null);
});
