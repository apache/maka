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
  cleanup,
  computed,
  effect,
  type JSX,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  WebView,
  type WebViewNavigation,
  type WebViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import type {
  StageViewProps,
  UiContext,
  UiHost,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  Button,
  darkBackground,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  MakaUiProvider,
  proportionalLineHeight,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSurfaceStatusForeground,
  resolveSurfaceStyle,
  Tooltip,
  UiIcon,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import { probeWebViewAvailability, type WebViewAvailabilityState } from '../sessionStore';
import {
  beginNativeHistoryStep,
  type BrowserState,
  type BrowserTab,
  buildShareLinkPrompt,
  bumpTabReload,
  canTabGoBack,
  canTabGoForward,
  closeTab,
  getActiveTab,
  goBackInHistory,
  goForwardInHistory,
  MAX_BROWSER_TABS,
  navigateTab,
  openTab,
  resolveMountedTabUrl,
  selectTab,
  setAddressDraft,
  setTabError,
  syncWebViewNavigation,
} from '../tabState';
import {
  deriveTabTitle,
  formatHostLabel,
  type UrlRejectReason,
  validateStrictHttpUrl,
} from '../urlSecurity';
import type { BrowserTranslator } from './i18n';

export interface BrowserStageRouteParams {
  readonly url?: string;
  readonly title?: string;
  readonly newTab?: boolean;
  readonly tabId?: string;
  readonly requestSeq?: number;
}

const QUICK_OPEN_PRESETS = [
  { label: 'localhost:3000', url: 'http://localhost:3000' },
  { label: 'localhost:5173', url: 'http://localhost:5173' },
  { label: 'apache/maka', url: 'https://github.com/apache/maka' },
] as const;

function rejectReasonMessage(reason: UrlRejectReason | undefined, t: BrowserTranslator): string {
  switch (reason) {
    case 'empty':
      return t('invalidUrlEmpty');
    case 'unsupported_scheme':
      return t('invalidUrlScheme');
    case 'credentials_disallowed':
      return t('invalidUrlCredentials');
    default:
      return t('invalidUrlGeneric');
  }
}

type BrowserStageViewProps = {
  readonly stageProps: StageViewProps<BrowserStageRouteParams, JSX.Element>;
  readonly context: UiContext<UiHost, JSX.Element>;
  readonly state: () => BrowserState;
  readonly setState: (next: BrowserState) => void;
  readonly consumeRouteParams: (params: BrowserStageRouteParams | null | undefined) => {
    readonly applied: boolean;
    readonly ok: boolean;
    readonly reason?: string;
    readonly limitReached?: boolean;
  };
  readonly t: BrowserTranslator;
};

export function BrowserStageView(props: BrowserStageViewProps) {
  const ui = props.context.ui;
  if (ui) {
    return (
      <MakaUiProvider runtime={ui}>
        <BrowserStageViewBody {...props} />
      </MakaUiProvider>
    );
  }
  return <BrowserStageViewBody {...props} />;
}

function BrowserStageViewBody(props: BrowserStageViewProps) {
  const { stageProps, context, state, setState, consumeRouteParams, t } = props;
  const resolved = () => useResolvedTheme();
  const shared = useUiShared();
  const isTouchIdiom = () => shared.isTouchIdiom();
  const isTerminal = () => resolved().terminal;
  const colors = new Proxy(
    {} as ReturnType<typeof useResolvedTheme>['colors'] & {
      chrome: string;
      panel: string;
      card: string;
      cardRaised: string;
      sheet: string;
    },
    {
      get: (_, key) => {
        const current = resolved();
        switch (key) {
          case 'chrome':
            return current.surfaces.canvas.background;
          case 'panel':
            return current.surfaces.panel.background;
          case 'card':
            return current.surfaces.group.background;
          case 'cardRaised':
            return current.surfaces.inline.background;
          case 'sheet':
            return current.surfaces.sheet.background;
          default:
            return current.colors[key as keyof typeof current.colors];
        }
      },
    },
  );
  const rad = (n: number) => (resolved().terminal ? 0 : lookRadius(resolved().look, n));
  const lw = () => resolved().geometry.lineWidth;
  const controlSize = () => (isTouchIdiom() ? 36 : 32);
  const bodyTextStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: resolved().terminal ? 16 : 24,
  });
  const captionTextStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: resolved().terminal ? 16 : 20,
  });
  const quietFocusStyle = () => resolveFocusRingStyle(resolved());
  const sheetCardStyle = () => {
    const s = resolveSurfaceStyle(resolved(), { level: 'sheet', bordered: true, radius: 12 });
    return {
      backgroundColor: s.backgroundColor,
      borderRadius: s.borderRadius,
      ...(s.borderWidth > 0 && s.borderColor
        ? { borderWidth: s.borderWidth, borderColor: s.borderColor }
        : {}),
    };
  };
  const maybeTooltip = (label: () => string) =>
    isTerminal() ? undefined : <Tooltip content={label()} />;

  const renderIcon = (name: string, size: number, color: string | (() => string)) => {
    if (context.ui) {
      return context.ui.icon(name, { size, color });
    }
    return <UiIcon name={name} size={size} color={color} />;
  };

  const addressFocused = signal(false);
  const validationError = signal<string | null>(null);
  const webViewSupport = signal<WebViewAvailabilityState>(
    isTerminal() ? 'unavailable' : 'checking',
  );

  let alive = true;
  let webViewRef: WebViewRef | null = null;
  let webViewTabId: string | null = null;

  if (!isTerminal()) {
    void probeWebViewAvailability(false, () => WebView.available()).then((availability) => {
      if (!alive) return;
      webViewSupport.set(availability);
    });
  }

  cleanup(() => {
    alive = false;
    stageProps.stage.publishActiveContext(null);
    webViewRef = null;
    webViewTabId = null;
    addressFocused.set(false);
    validationError.set(null);
  });

  const activeTab = computed<BrowserTab>(() => getActiveTab(state()));
  const tabs = computed(() => state().tabs);
  const atTabLimit = computed(() => tabs().length >= MAX_BROWSER_TABS);

  const activeUrlInfo = computed(() => {
    const url = activeTab().url;
    if (!url) return null;
    const checked = validateStrictHttpUrl(url);
    return checked.ok ? checked : null;
  });

  const activeDisplayTitle = computed(() => {
    const tab = activeTab();
    return deriveTabTitle(tab.url, tab.title, t('newTab'));
  });

  // Apply incoming Stage route params through the scope-owned deduplicator so switching
  // Stage tabs (unmounting/remounting this view) never replays previously consumed params.
  effect(() => {
    const rawParams = stageProps.params();
    const result = consumeRouteParams(rawParams);
    if (!result.applied) return;
    if (result.ok) {
      validationError.set(null);
      if (result.limitReached) {
        context.ui?.toast({
          tone: 'info',
          message: t('tabLimitToast', { max: MAX_BROWSER_TABS }),
        });
      }
    } else {
      validationError.set(rejectReasonMessage(result.reason as UrlRejectReason | undefined, t));
    }
  });

  // Sync Stage tab chrome metadata & publish active webpage context for the Session Agent.
  effect(() => {
    const tab = activeTab();
    const count = tabs().length;
    const tabTitle = tab.url
      ? deriveTabTitle(tab.url, tab.title, t('stageTitle'))
      : t('stageTitle');

    stageProps.stage.setTabMeta({
      title: tabTitle,
      icon: 'globe',
      badge: count > 1 ? String(count) : undefined,
    });

    if (tab.url) {
      stageProps.stage.publishActiveContext({
        kind: 'webpage',
        id: tab.id,
        title: tabTitle,
        uri: tab.url,
      });
    } else {
      stageProps.stage.publishActiveContext(null);
    }
  });

  const handleSubmitAddress = () => {
    const tab = activeTab();
    const result = navigateTab(state(), tab.id, tab.addressDraft);
    if (!result.ok) {
      validationError.set(rejectReasonMessage(result.reason, t));
      return;
    }
    validationError.set(null);
    setState(result.state);
  };

  const handleNavigatePreset = (url: string) => {
    const tab = activeTab();
    const result = navigateTab(state(), tab.id, url, { strict: true });
    if (result.ok) {
      validationError.set(null);
      setState(result.state);
    }
  };

  const handleNewTab = () => {
    const opened = openTab(state());
    if (opened.limitReached) {
      context.ui?.toast({
        tone: 'warning',
        message: t('tabLimitToast', { max: MAX_BROWSER_TABS }),
      });
      return;
    }
    validationError.set(null);
    setState(opened.state);
  };

  const handleCloseTab = (tabId: string) => {
    if (webViewTabId === tabId) {
      webViewRef = null;
      webViewTabId = null;
    }
    validationError.set(null);
    setState(closeTab(state(), tabId));
  };

  const handleSelectTab = (tabId: string) => {
    if (activeTab().id === tabId) return;
    validationError.set(null);
    setState(selectTab(state(), tabId));
  };

  const handleBack = () => {
    const tab = activeTab();
    if (!canTabGoBack(tab)) return;
    validationError.set(null);
    if (tab.nativeCanGoBack && webViewRef && webViewTabId === tab.id) {
      setState(beginNativeHistoryStep(state(), tab.id, 'back'));
      webViewRef.goBack();
      return;
    }
    const stepped = goBackInHistory(state(), tab.id);
    if (stepped.navigatedUrl) {
      setState(stepped.state);
    }
  };

  const handleForward = () => {
    const tab = activeTab();
    if (!canTabGoForward(tab)) return;
    validationError.set(null);
    if (tab.nativeCanGoForward && webViewRef && webViewTabId === tab.id) {
      setState(beginNativeHistoryStep(state(), tab.id, 'forward'));
      webViewRef.goForward();
      return;
    }
    const stepped = goForwardInHistory(state(), tab.id);
    if (stepped.navigatedUrl) {
      setState(stepped.state);
    }
  };

  const handleReloadOrStop = () => {
    const tab = activeTab();
    if (!tab.url && !tab.requestedUrl) return;
    validationError.set(null);
    if (tab.loading) {
      if (webViewRef && webViewTabId === tab.id) {
        webViewRef.stopLoading();
      }
      setState(syncWebViewNavigation(state(), tab.id, { loading: false }));
      return;
    }
    if (!tab.error && webViewRef && webViewTabId === tab.id) {
      webViewRef.reload();
      setState(syncWebViewNavigation(state(), tab.id, { loading: true }));
      return;
    }
    setState(bumpTabReload(state(), tab.id));
  };

  const handleOpenExternal = () => {
    const info = activeUrlInfo();
    if (!info) return;
    void openUrl(info.url);
  };

  const handleSendToChat = () => {
    const tab = activeTab();
    const promptText = buildShareLinkPrompt(tab);
    if (!promptText) return;
    const ok = stageProps.stage.prompt({
      text: promptText,
      mode: 'insert',
    });
    if (ok) {
      context.ui?.toast({
        tone: 'info',
        message: t('linkSentToast'),
      });
    } else {
      context.ui?.toast({
        tone: 'warning',
        message: t('linkSendUnavailableToast'),
      });
    }
  };

  const onWebNavigation = (tabId: string, nav: WebViewNavigation, loadingOverride?: boolean) => {
    setState(
      syncWebViewNavigation(
        state(),
        tabId,
        {
          url: nav.url,
          title: nav.title,
          loading: loadingOverride ?? nav.loading,
          canGoBack: nav.canGoBack,
          canGoForward: nav.canGoForward,
        },
        { preserveAddressDraft: addressFocused() && activeTab().id === tabId },
      ),
    );
  };

  // Key exclusively on explicit navigation nonce so address bar submissions, history steps,
  // and reloads always navigate the WebView without looping on passive in-page navigations.
  const webViewKey = computed(() => {
    const tab = activeTab();
    return resolveMountedTabUrl(tab) ? `${tab.id}:${tab.navigationNonce}` : '';
  });

  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: colors.panel,
      }}
    >
      {/* Lightweight multi-tab strip (up to 12 tabs) */}
      <View
        style={{
          height: isTouchIdiom() ? 38 : 32,
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 8,
          gap: 4,
          backgroundColor: colors.chrome,
          borderBottomWidth: lw(),
          borderBottomColor: colors.lineSoft,
          flexShrink: 0,
        }}
      >
        <Scroll horizontal focusable={false} style={{ flex: 1, minWidth: 0 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Each of={tabs()} key={(tab) => tab.id}>
              {(tab) => {
                const isSelected = () => activeTab().id === tab().id;
                const label = () => deriveTabTitle(tab().url, tab().title, t('newTab'));
                return (
                  <View
                    style={{
                      height: isTouchIdiom() ? 30 : 24,
                      maxWidth: 184,
                      minWidth: 92,
                      flexDirection: 'row',
                      alignItems: 'center',
                      borderRadius: rad(6),
                      borderWidth: lw(),
                      borderColor: isSelected() ? colors.lineSoft : 'transparent',
                      backgroundColor: isSelected() ? colors.panel : 'transparent',
                      paddingLeft: 8,
                      paddingRight: 2,
                      gap: 4,
                    }}
                  >
                    <Button
                      emphasis="bare"
                      selected={isSelected()}
                      accessibilityLabel={label()}
                      onPress={() => handleSelectTab(tab().id)}
                      focusStyle={quietFocusStyle()}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        height: isTouchIdiom() ? 28 : 22,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 5,
                      }}
                    >
                      {renderIcon(tab().loading ? 'loader' : 'globe', 12, () =>
                        isSelected()
                          ? resolved().surfaces.panel.foregrounds.accentText
                          : resolved().surfaces.canvas.foregrounds.muted,
                      )}
                      <Text
                        style={[
                          {
                            ...captionTextStyle(),
                            flex: 1,
                            color: isSelected()
                              ? resolved().surfaces.panel.foregrounds.text
                              : resolved().surfaces.canvas.foregrounds.secondary,
                            fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {label()}
                      </Text>
                    </Button>
                    <Button
                      emphasis="quiet"
                      size="sm"
                      surface={isSelected() ? 'panel' : 'canvas'}
                      accessibilityLabel={t('closeTabAction')}
                      tooltip={maybeTooltip(() => t('closeTabAction'))}
                      onPress={() => handleCloseTab(tab().id)}
                      focusStyle={quietFocusStyle()}
                      style={{
                        minHeight: isTouchIdiom() ? 26 : 20,
                        width: isTouchIdiom() ? 26 : 20,
                        height: isTouchIdiom() ? 26 : 20,
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        borderRadius: rad(4),
                      }}
                    >
                      {renderIcon('close', 11, () =>
                        isSelected()
                          ? resolved().surfaces.panel.foregrounds.muted
                          : resolved().surfaces.canvas.foregrounds.muted,
                      )}
                    </Button>
                  </View>
                );
              }}
            </Each>
          </View>
        </Scroll>

        <If when={tabs().length >= 8}>
          <Text
            style={{
              ...captionTextStyle(),
              color: resolved().surfaces.canvas.foregrounds.muted,
              paddingHorizontal: 4,
            }}
          >
            {t('tabCountLabel', { count: tabs().length, max: MAX_BROWSER_TABS })}
          </Text>
        </If>

        <Button
          emphasis="quiet"
          size="sm"
          surface="canvas"
          accessibilityLabel={t('newTabAction')}
          tooltip={maybeTooltip(() =>
            atTabLimit() ? t('tabLimitToast', { max: MAX_BROWSER_TABS }) : t('newTabAction'),
          )}
          disabled={atTabLimit()}
          onPress={handleNewTab}
          focusStyle={quietFocusStyle()}
          style={{
            minHeight: isTouchIdiom() ? 30 : 24,
            width: isTouchIdiom() ? 30 : 24,
            height: isTouchIdiom() ? 30 : 24,
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: rad(6),
            flexShrink: 0,
          }}
        >
          {renderIcon('plus', 13, () => resolved().surfaces.canvas.foregrounds.secondary)}
        </Button>
      </View>

      {/* Minimalist 32px control bar (36pt on touch idioms) */}
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 8,
          paddingVertical: 6,
          gap: 6,
          backgroundColor: colors.chrome,
          borderBottomWidth: lw(),
          borderBottomColor: colors.lineSoft,
          flexShrink: 0,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            emphasis="quiet"
            size="sm"
            surface="canvas"
            accessibilityLabel={t('backAction')}
            tooltip={maybeTooltip(() => t('backAction'))}
            disabled={!canTabGoBack(activeTab())}
            onPress={handleBack}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: controlSize(),
              width: controlSize(),
              height: controlSize(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(6),
            }}
          >
            {renderIcon('back', 16, () => resolved().surfaces.canvas.foregrounds.secondary)}
          </Button>
          <Button
            emphasis="quiet"
            size="sm"
            surface="canvas"
            accessibilityLabel={t('forwardAction')}
            tooltip={maybeTooltip(() => t('forwardAction'))}
            disabled={!canTabGoForward(activeTab())}
            onPress={handleForward}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: controlSize(),
              width: controlSize(),
              height: controlSize(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(6),
            }}
          >
            {renderIcon('right', 16, () => resolved().surfaces.canvas.foregrounds.secondary)}
          </Button>
          <Button
            emphasis="quiet"
            size="sm"
            surface="canvas"
            accessibilityLabel={activeTab().loading ? t('stopAction') : t('reloadAction')}
            tooltip={maybeTooltip(() =>
              activeTab().loading ? t('stopAction') : t('reloadAction'),
            )}
            disabled={!activeTab().url && !activeTab().requestedUrl}
            onPress={handleReloadOrStop}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: controlSize(),
              width: controlSize(),
              height: controlSize(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(6),
            }}
          >
            {renderIcon(
              activeTab().loading ? 'close' : 'refresh',
              14,
              () => resolved().surfaces.canvas.foregrounds.secondary,
            )}
          </Button>
        </View>

        {/* Address bar */}
        <View
          style={{
            flex: 1,
            minWidth: 0,
            height: controlSize(),
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 10,
            gap: 6,
            borderRadius: rad(8),
            borderWidth: lw(),
            borderColor: validationError()
              ? resolveSurfaceStatusForeground(resolved(), 'panel', 'danger')
              : addressFocused()
                ? colors.line
                : colors.lineSoft,
            backgroundColor: colors.panel,
          }}
        >
          {renderIcon(activeUrlInfo()?.isSecure ? 'lock' : 'globe', 13, () =>
            activeUrlInfo()?.isSecure
              ? resolveSurfaceStatusForeground(resolved(), 'panel', 'success')
              : resolved().surfaces.panel.foregrounds.muted,
          )}
          <Input
            value={activeTab().addressDraft}
            placeholder={t('addressPlaceholder')}
            onFocus={() => addressFocused.set(true)}
            onBlur={() => addressFocused.set(false)}
            onChange={({ value }) => {
              setState(setAddressDraft(state(), activeTab().id, value));
              if (validationError()) validationError.set(null);
            }}
            onSubmit={handleSubmitAddress}
            onKeyPress={({ key }) => {
              if (key === 'Escape') {
                validationError.set(null);
                setState(setAddressDraft(state(), activeTab().id, activeTab().url ?? ''));
              }
            }}
            style={{
              ...bodyTextStyle(),
              fontSize: 13,
              flex: 1,
              minWidth: 0,
              height: controlSize() - 2,
              color: colors.text,
              backgroundColor: 'transparent',
            }}
          />
          <If
            when={
              activeUrlInfo()?.isLocalhost === true &&
              !addressFocused() &&
              validationError() === null
            }
          >
            <View
              style={{
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: rad(4),
                backgroundColor: colors.card,
              }}
            >
              <Text
                style={{
                  fontSize: resolved().typography.fontSizes.caption,
                  lineHeight: proportionalLineHeight(
                    resolved().typography.fontSizes.caption,
                    resolved().terminal,
                  ),
                  color: colors.secondary,
                }}
              >
                {t('localLabel')}
              </Text>
            </View>
          </If>
        </View>

        {/* External & Chat actions */}
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            emphasis="quiet"
            size="sm"
            surface="canvas"
            accessibilityLabel={t('openInSystemBrowser')}
            tooltip={maybeTooltip(() => t('openInSystemBrowser'))}
            disabled={!activeUrlInfo()}
            onPress={handleOpenExternal}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: controlSize(),
              width: controlSize(),
              height: controlSize(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(6),
            }}
          >
            {renderIcon('arrow', 15, () => resolved().surfaces.canvas.foregrounds.secondary)}
          </Button>
          <Button
            emphasis="quiet"
            size="sm"
            surface="canvas"
            accessibilityLabel={t('sendLinkToChat')}
            tooltip={maybeTooltip(() => t('sendLinkToChat'))}
            disabled={!activeUrlInfo() || stageProps.sessionId === null}
            onPress={handleSendToChat}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: controlSize(),
              width: controlSize(),
              height: controlSize(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(6),
            }}
          >
            {renderIcon('send', 15, () => resolved().surfaces.canvas.foregrounds.accentText)}
          </Button>
        </View>
      </View>

      {/* Inline URL security validation error */}
      <If when={validationError() !== null}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 12,
            paddingVertical: 6,
            gap: 8,
            backgroundColor: colors.surface,
            borderBottomWidth: lw(),
            borderBottomColor: colors.lineSoft,
            flexShrink: 0,
          }}
        >
          {renderIcon('warning', 13, () =>
            resolveSurfaceStatusForeground(resolved(), 'group', 'danger'),
          )}
          <Text
            style={{
              ...captionTextStyle(),
              flex: 1,
              color: resolveSurfaceStatusForeground(resolved(), 'group', 'danger'),
            }}
          >
            {validationError() ?? ''}
          </Text>
          <Button
            emphasis="quiet"
            size="sm"
            surface="group"
            accessibilityLabel={t('closeTabAction')}
            onPress={() => validationError.set(null)}
            focusStyle={quietFocusStyle()}
            style={{
              minHeight: isTouchIdiom() ? 30 : 22,
              width: isTouchIdiom() ? 30 : 22,
              height: isTouchIdiom() ? 30 : 22,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: rad(4),
            }}
          >
            {renderIcon('close', 11, () => colors.muted)}
          </Button>
        </View>
      </If>

      {/* Main viewport */}
      <View style={{ flex: 1, minHeight: 0, backgroundColor: colors.panel }}>
        <If
          when={activeTab().requestedUrl !== null}
          else={
            /* Restrained empty / start surface */
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                justifyContent: 'center',
                padding: 24,
              }}
            >
              <View
                style={{
                  width: '100%',
                  maxWidth: 420,
                  gap: 14,
                  alignItems: 'flex-start',
                }}
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                  <View
                    style={{
                      width: 32,
                      height: 32,
                      borderRadius: rad(8),
                      backgroundColor: colors.card,
                      borderWidth: lw(),
                      borderColor: colors.lineSoft,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    {renderIcon('globe', 16, () => colors.secondary)}
                  </View>
                  <Text
                    style={{
                      ...bodyTextStyle(),
                      fontSize: 15,
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: colors.text,
                    }}
                  >
                    {t('startTitle')}
                  </Text>
                </View>

                <Text
                  style={{
                    ...captionTextStyle(),
                    fontSize: 13,
                    color: colors.secondary,
                    lineHeight: 19,
                  }}
                >
                  {t('startHint')}
                </Text>

                <View style={{ gap: 8, width: '100%' }}>
                  <Text style={{ ...captionTextStyle(), color: colors.muted }}>
                    {t('quickLinksLabel')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                    {QUICK_OPEN_PRESETS.map((preset) => (
                      <Button
                        emphasis="default"
                        size="sm"
                        fill={colors.sheet}
                        accessibilityLabel={preset.url}
                        onPress={() => handleNavigatePreset(preset.url)}
                        focusStyle={quietFocusStyle()}
                        style={{
                          minHeight: isTouchIdiom() ? 36 : 30,
                          height: isTouchIdiom() ? 36 : 30,
                          paddingHorizontal: 10,
                          paddingVertical: 0,
                          borderRadius: rad(8),
                          gap: 6,
                        }}
                      >
                        {renderIcon('globe', 12, () => colors.muted)}
                        <Text style={{ ...captionTextStyle(), color: colors.text }}>
                          {preset.label}
                        </Text>
                      </Button>
                    ))}
                  </View>
                </View>
              </View>
            </View>
          }
        >
          <If
            when={webViewSupport() === 'unavailable'}
            else={
              <If
                when={activeTab().error !== null}
                else={
                  <If when={webViewSupport() === 'available'}>
                    <Each of={webViewKey() ? [webViewKey()] : []} key={(k) => k}>
                      {() => {
                        const mountedTab = untracked(activeTab);
                        const mountedTabId = mountedTab.id;
                        const targetUrl = resolveMountedTabUrl(mountedTab);
                        if (!targetUrl) return <View style={{ flex: 1, minHeight: 0 }} />;
                        let mountedNode: WebViewRef | null = null;
                        cleanup(() => {
                          if (mountedNode && webViewRef === mountedNode) {
                            webViewRef = null;
                            webViewTabId = null;
                          }
                          mountedNode = null;
                        });
                        return (
                          <WebView
                            ref={(node: WebViewRef | null) => {
                              if (node) {
                                mountedNode = node;
                                webViewRef = node;
                                webViewTabId = mountedTabId;
                              } else if (mountedNode && webViewRef === mountedNode) {
                                webViewRef = null;
                                webViewTabId = null;
                                mountedNode = null;
                              }
                            }}
                            src={targetUrl}
                            incognito
                            desktop={{ allowsBackForwardNavigationGestures: true }}
                            ios={{ allowsBackForwardNavigationGestures: true }}
                            style={{ flex: 1, minHeight: 0 }}
                            onLoadStart={(nav) => onWebNavigation(mountedTabId, nav, true)}
                            onLoad={(nav) => onWebNavigation(mountedTabId, nav, false)}
                            onNavigationStateChange={(nav) => onWebNavigation(mountedTabId, nav)}
                            onError={({ message }) => {
                              setState(
                                setTabError(state(), mountedTabId, message || t('loadErrorTitle')),
                              );
                            }}
                          />
                        );
                      }}
                    </Each>
                  </If>
                }
              >
                {/* Clean inline error state */}
                <View
                  style={{
                    flex: 1,
                    alignItems: 'center',
                    justifyContent: 'center',
                    padding: 24,
                  }}
                >
                  <View
                    style={{
                      ...sheetCardStyle(),
                      width: '100%',
                      maxWidth: 420,
                      padding: 16,
                      gap: 10,
                    }}
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      {renderIcon('warning', 16, () =>
                        resolveSurfaceStatusForeground(resolved(), 'sheet', 'warning'),
                      )}
                      <Text
                        style={{
                          ...bodyTextStyle(),
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: resolved().surfaces.sheet.foregrounds.text,
                        }}
                      >
                        {t('loadErrorTitle')}
                      </Text>
                    </View>
                    <Text
                      style={{
                        ...captionTextStyle(),
                        color: resolved().surfaces.sheet.foregrounds.secondary,
                      }}
                    >
                      {activeTab().error ?? ''}
                    </Text>
                    <Text
                      style={[
                        {
                          ...captionTextStyle(),
                          color: resolved().surfaces.sheet.foregrounds.muted,
                        },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {activeTab().url ?? activeTab().requestedUrl ?? ''}
                    </Text>
                    <View style={{ flexDirection: 'row', gap: 8, paddingTop: 4 }}>
                      <Button
                        emphasis="default"
                        size="sm"
                        fill={colors.cardRaised}
                        accessibilityLabel={t('retryAction')}
                        onPress={handleReloadOrStop}
                        focusStyle={quietFocusStyle()}
                        style={{
                          minHeight: isTouchIdiom() ? 36 : 30,
                          height: isTouchIdiom() ? 36 : 30,
                          paddingHorizontal: 12,
                          paddingVertical: 0,
                          borderRadius: rad(8),
                        }}
                      >
                        <Text
                          style={{
                            ...captionTextStyle(),
                            color: resolved().surfaces.inline.foregrounds.text,
                            fontWeight: FONT_WEIGHTS.medium,
                          }}
                        >
                          {t('retryAction')}
                        </Text>
                      </Button>
                      <Button
                        emphasis="quiet"
                        size="sm"
                        accessibilityLabel={t('openInSystemBrowser')}
                        onPress={handleOpenExternal}
                        focusStyle={quietFocusStyle()}
                        style={{
                          minHeight: isTouchIdiom() ? 36 : 30,
                          height: isTouchIdiom() ? 36 : 30,
                          paddingHorizontal: 12,
                          paddingVertical: 0,
                          borderRadius: rad(8),
                          borderWidth: lw(),
                          borderColor: colors.lineSoft,
                        }}
                      >
                        <Text
                          style={{
                            ...captionTextStyle(),
                            color: resolved().surfaces.sheet.foregrounds.secondary,
                          }}
                        >
                          {t('openInSystemBrowser')}
                        </Text>
                      </Button>
                    </View>
                  </View>
                </View>
              </If>
            }
          >
            {/* Terminal mode graceful fallback */}
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                justifyContent: 'center',
                padding: 20,
              }}
            >
              <View
                style={{
                  ...sheetCardStyle(),
                  width: '100%',
                  maxWidth: 460,
                  padding: 16,
                  gap: 10,
                }}
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  {renderIcon('globe', 15, () => resolved().surfaces.sheet.foregrounds.accentText)}
                  <Text
                    style={{
                      ...bodyTextStyle(),
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: resolved().surfaces.sheet.foregrounds.text,
                    }}
                  >
                    {activeDisplayTitle()}
                  </Text>
                </View>
                <Text
                  style={[
                    {
                      ...captionTextStyle(),
                      color: resolved().surfaces.sheet.foregrounds.muted,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {activeTab().url ?? activeTab().requestedUrl ?? ''}
                </Text>
                <Text
                  style={{
                    ...captionTextStyle(),
                    color: resolved().surfaces.sheet.foregrounds.secondary,
                  }}
                >
                  {isTerminal()
                    ? `${t('terminalUnsupportedTitle')} — ${t('terminalUnsupportedHint')}`
                    : `${t('webviewUnavailableTitle')} — ${t('webviewUnavailableHint')}`}
                </Text>
                <View style={{ flexDirection: 'row', gap: 8, paddingTop: 4 }}>
                  <Button
                    emphasis="default"
                    size="sm"
                    fill={resolveOpaqueLayer(
                      resolved().surfaces.sheet.states.selected,
                      resolved().surfaces.sheet.background,
                    )}
                    accessibilityLabel={t('openInSystemBrowser')}
                    onPress={handleOpenExternal}
                    style={{
                      minHeight: 30,
                      height: 30,
                      paddingHorizontal: 12,
                      paddingVertical: 0,
                      borderRadius: rad(8),
                    }}
                  >
                    <Text
                      style={{
                        ...captionTextStyle(),
                        color: resolveReadableToneAcross(
                          resolved().colors.accentText,
                          [
                            resolveOpaqueLayer(
                              resolved().surfaces.sheet.states.selected,
                              resolved().surfaces.sheet.background,
                            ),
                          ],
                          {
                            dark: darkBackground(
                              resolveOpaqueLayer(
                                resolved().surfaces.sheet.states.selected,
                                resolved().surfaces.sheet.background,
                              ),
                            ),
                            highContrast: resolved().highContrast,
                          },
                        ),
                      }}
                    >
                      {t('openInSystemBrowser')}
                    </Text>
                  </Button>
                  <If when={stageProps.sessionId !== null}>
                    <Button
                      emphasis="quiet"
                      size="sm"
                      accessibilityLabel={t('sendLinkToChat')}
                      onPress={handleSendToChat}
                      style={{
                        minHeight: 30,
                        height: 30,
                        paddingHorizontal: 12,
                        paddingVertical: 0,
                        borderRadius: rad(8),
                        borderWidth: lw(),
                        borderColor: colors.lineSoft,
                      }}
                    >
                      <Text
                        style={{
                          ...captionTextStyle(),
                          color: resolved().surfaces.sheet.foregrounds.secondary,
                        }}
                      >
                        {t('sendLinkToChat')}
                      </Text>
                    </Button>
                  </If>
                </View>
              </View>
            </View>
          </If>
        </If>
      </View>
    </View>
  );
}

export function formatTabSearchLabel(tab: BrowserTab, emptyLabel: string): string {
  return deriveTabTitle(tab.url, tab.title, emptyLabel);
}

export function formatTabSearchDetail(tab: BrowserTab, fallback: string): string {
  return tab.url ? formatHostLabel(tab.url) : fallback;
}
