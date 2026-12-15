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
  effect,
  openUrl,
  platform,
  safeArea,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { TextView } from 'nsh/base';
import { PANEL_INSET, TOASTER_TOP } from './chrome';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { currentLocale, tr } from './locale';
import { DialogFooter, DialogHeader, hasOpenModalSurface, ModalDialog } from './ModalDialog';
import { getToastStore, type ToastStore } from './toastStore';
import {
  actionFocusStyle,
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  IconButton,
  interactiveTransition,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  sheetStyle,
} from './ui';
import {
  canDockWhatsNewInSidebar,
  computeWhatsNewTopRightLayout,
  sanitizeWhatsNewExternalUrl,
  summarizeReleaseNotes,
  type WhatsNewBannerPlacement,
} from './whatsNewCore';
import { type createWhatsNewController, whatsNew } from './whatsNewState';

const WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT = 560;

export type WhatsNewSidebarCardProps = {
  controller?: ReturnType<typeof createWhatsNewController>;
  eligible?: () => boolean;
  availableHeight: () => number | null;
  availableWidth?: () => number | null;
};

export type WhatsNewOverlayProps = {
  controller?: ReturnType<typeof createWhatsNewController>;
  mobileDrawerOpen?: () => boolean;
  toastStore?: ToastStore;
};

function WhatsNewReminderCard(props: {
  controller: ReturnType<typeof createWhatsNewController>;
  variant: WhatsNewBannerPlacement;
  onMeasureHeight?: (height: number) => void;
}) {
  const controller = props.controller;
  const isSidebar = props.variant === 'sidebar';

  const snap = () => controller.snapshot();
  const version = () => snap()?.currentVersion ?? '';
  const notes = () => snap()?.notes?.trim() ?? '';
  const translation = () =>
    controller.translationView({
      version: version(),
      notes: notes(),
      uiLocale: currentLocale(),
    });
  const displayNotes = () => translation().displayNotes;
  const highlights = () =>
    summarizeReleaseNotes(displayNotes(), 2).map((text, index) => ({
      id: `${index}:${text}`,
      text,
    }));

  const floatingCardStyle = () => {
    const size = windowSize();
    const insets = safeArea();
    const layout = computeWhatsNewTopRightLayout({
      windowWidth: size.width,
      windowHeight: size.height,
      topOffset: TOASTER_TOP,
      rightInset: PANEL_INSET + 16,
      safeTop: insets.top,
      safeRight: insets.right,
    });
    return [
      {
        ...floatingStyle(),
        position: 'absolute' as const,
        top: layout.top,
        right: layout.right,
        zIndex: 78,
        width: layout.width,
        paddingHorizontal: 14,
        paddingVertical: 12,
        gap: 10,
      },
      { pointerEvents: 'auto' as const },
    ];
  };

  return (
    <View
      role="status"
      accessibilityLabel={tr('Updated to {version}', { version: version() })}
      onLayout={
        props.onMeasureHeight
          ? ({ bounds }) => props.onMeasureHeight?.(bounds.size.height)
          : undefined
      }
      style={
        isSidebar
          ? {
              ...sheetStyle(12),
              width: '100%',
              minWidth: 0,
              flexShrink: 0,
              paddingHorizontal: 10,
              paddingVertical: 10,
              gap: 8,
            }
          : floatingCardStyle()
      }
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: isSidebar ? 6 : 8 }}>
        <View
          style={{
            width: isSidebar ? 20 : 24,
            height: isSidebar ? 20 : 24,
            borderRadius: radius(isSidebar ? 10 : 12),
            flexShrink: 0,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: C.cardRaised,
          }}
        >
          <Icon name="download" size={isSidebar ? 11 : 13} color={C.accentText} />
        </View>
        <Text
          style={[
            {
              ...(isSidebar ? { fontSize: fontSizes.secondary, lineHeight: 18 } : bodyTextStyle),
              fontWeight: fontWeights.semibold,
              color: C.text,
              flex: 1,
              minWidth: 0,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {tr('Updated to {version}', { version: version() })}
        </Text>
        <IconButton compact icon="close" label={tr('Dismiss')} onPress={controller.dismiss} />
      </View>

      <If
        when={highlights().length > 0}
        else={
          <Text
            style={[
              { ...captionTextStyle, color: C.secondary },
              { numberOfLines: 2, textOverflow: 'ellipsis' },
            ]}
          >
            {tr('See what changed in this release.')}
          </Text>
        }
      >
        <View style={{ gap: isSidebar ? 3 : 4 }}>
          <Each of={highlights()} key={(item) => item.id}>
            {(item) => (
              <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 5 }}>
                <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>·</Text>
                <Text
                  style={[
                    { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {item().text}
                </Text>
              </View>
            )}
          </Each>
        </View>
      </If>

      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          justifyContent: 'flex-end',
          gap: 6,
        }}
      >
        <If when={translation().translating}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
              flexGrow: 1,
              flexShrink: 1,
              minWidth: 0,
            }}
          >
            <LoadingIndicator size={11} label={tr('Translating…')} />
            <Text
              style={[
                { ...captionTextStyle, color: C.muted, flexShrink: 1 },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {tr('Translating…')}
            </Text>
          </View>
        </If>
        <If when={!isSidebar}>
          <Button
            accessibilityLabel={tr('Got it')}
            onPress={controller.dismiss}
            style={{
              ...interactiveTransition(),
              height: 26,
              paddingHorizontal: 10,
              borderRadius: radius(PILL),
              maxWidth: '100%',
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Text
              style={[
                { ...captionTextStyle, color: C.secondary },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {tr('Got it')}
            </Text>
          </Button>
        </If>
        <Button
          accessibilityLabel={tr("What's New")}
          onPress={controller.openFromBanner}
          style={{
            ...interactiveTransition(),
            height: 26,
            paddingHorizontal: 10,
            borderRadius: radius(PILL),
            maxWidth: '100%',
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: C.action,
          }}
          hoverStyle={{ backgroundColor: C.actionHover }}
          focusStyle={actionFocusStyle()}
          activeStyle={{ opacity: 0.85 }}
        >
          <Text
            style={[
              { ...captionTextStyle, fontWeight: fontWeights.medium, color: C.onAction },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {tr("What's New")}
          </Text>
        </Button>
      </View>
    </View>
  );
}

export function WhatsNewSidebarCard(props: WhatsNewSidebarCardProps) {
  const controller = props.controller ?? whatsNew;
  const measuredCardHeight = signal(0);
  let lastMeasuredWidth = 0;

  // Re-measure only when the sidebar widens so a previously wrapped card can reclaim
  // height without oscillating at a fixed width.
  effect(() => {
    const width = props.availableWidth?.() ?? null;
    if (width !== null && lastMeasuredWidth > 0 && width > lastMeasuredWidth) {
      lastMeasuredWidth = width;
      measuredCardHeight.set(0);
    }
  });

  const dock = controller.registerDock(
    () =>
      platform.idiom !== 'terminal' &&
      (props.eligible?.() ?? true) &&
      canDockWhatsNewInSidebar(props.availableHeight(), measuredCardHeight()),
  );
  cleanup(dock.dispose);

  return (
    <If when={dock.claimed() && controller.bannerVisible()}>
      <WhatsNewReminderCard
        controller={controller}
        variant="sidebar"
        onMeasureHeight={(height) => {
          if (height <= 0) return;
          const rounded = Math.ceil(height);
          const width = props.availableWidth?.() ?? null;
          if (width !== null && width > 0) lastMeasuredWidth = width;
          if (rounded !== measuredCardHeight()) measuredCardHeight.set(rounded);
        }}
      />
    </If>
  );
}

export function WhatsNewOverlay(props: WhatsNewOverlayProps) {
  const controller = props.controller ?? whatsNew;
  const off = controller.init();
  cleanup(off);

  const toastStore = props.toastStore ?? getToastStore();
  const hasActiveToasts = signal(toastStore.snapshot().length > 0);
  const offToast = toastStore.subscribe(() => {
    hasActiveToasts.set(toastStore.snapshot().length > 0);
  });
  cleanup(offToast);

  const snap = () => controller.snapshot();
  const version = () => snap()?.currentVersion ?? '';
  const previousVersion = () => snap()?.previousVersion ?? null;
  const notes = () => snap()?.notes?.trim() ?? '';
  const translation = () =>
    controller.translationView({
      version: version(),
      notes: notes(),
      uiLocale: currentLocale(),
    });
  const displayNotes = () => translation().displayNotes;
  const safeReleaseUrl = () => sanitizeWhatsNewExternalUrl(snap()?.releaseUrl);

  const openExternal = (url: string) => {
    const safe = sanitizeWhatsNewExternalUrl(url);
    if (!safe) return;
    void openUrl(safe).catch(() => undefined);
  };

  const showFloatingCard = () =>
    !controller.hasDockedSlot() &&
    controller.bannerVisible() &&
    !hasOpenModalSurface() &&
    !hasActiveToasts() &&
    !(props.mobileDrawerOpen?.() ?? false);
  const showPanel = () => controller.panelOpen() && snap() !== null;

  // Bind to bannerVisible() || showPanel() so docked sidebar cards, top-right
  // floating cards, and the detail modal all trigger on-demand Chinese translation.
  effect(() => {
    const visible = controller.bannerVisible() || showPanel();
    const ver = version();
    const raw = notes();
    const locale = currentLocale();
    untracked(() => {
      void controller.syncTranslation({
        visible,
        version: ver,
        notes: raw,
        uiLocale: locale,
      });
    });
  });

  return (
    <>
      <If when={showFloatingCard()}>
        <WhatsNewReminderCard controller={controller} variant="top-right" />
      </If>

      <If when={showPanel()}>
        <ModalDialog
          size="editor"
          dismissOnBackdrop
          accessibilityLabel={tr("What's New in {version}", { version: version() })}
          onCancel={controller.closePanel}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'flex-start',
              justifyContent: 'space-between',
              gap: 12,
            }}
          >
            <View style={{ flex: 1, minWidth: 0 }}>
              <DialogHeader
                title={tr("What's New in {version}", { version: version() })}
                detail={
                  previousVersion()
                    ? tr('Updated from {version}', { version: previousVersion()! })
                    : undefined
                }
              />
            </View>
            <If when={translation().translating}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingTop: 2,
                  flexShrink: 0,
                }}
              >
                <LoadingIndicator size={12} label={tr('Translating…')} />
                <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Translating…')}</Text>
              </View>
            </If>
            <If when={translation().isTranslated}>
              <Button
                accessibilityLabel={
                  translation().showingOriginal ? tr('View translation') : tr('View original')
                }
                onPress={() =>
                  controller.toggleOriginalNotes({
                    version: version(),
                    notes: notes(),
                    uiLocale: currentLocale(),
                  })
                }
                style={{
                  ...interactiveTransition(),
                  height: 26,
                  paddingHorizontal: 10,
                  borderRadius: radius(PILL),
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexShrink: 0,
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  {translation().showingOriginal ? tr('View translation') : tr('View original')}
                </Text>
              </Button>
            </If>
          </View>

          <Scroll
            style={{
              maxHeight: WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT,
              flexShrink: 1,
              minHeight: 0,
            }}
          >
            <View style={{ gap: 12 }}>
              <If when={controller.loadingNotes() && !notes()}>
                <View style={{ paddingVertical: 12 }}>
                  <LoadingIndicator label={tr('Loading release notes…')} />
                </View>
              </If>
              <If
                when={Boolean(displayNotes())}
                else={
                  <If when={!controller.loadingNotes()}>
                    <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                      {tr(
                        'Updated to {version}. Open the full release notes on GitHub to view every change.',
                        { version: version() },
                      )}
                    </Text>
                  </If>
                }
              >
                <TextView
                  selectable
                  markdown={displayNotes()}
                  options={{
                    html: false,
                    images: false,
                    math: false,
                    alerts: false,
                    links: true,
                    preserveLineBreaks: true,
                  }}
                  onLinkPress={({ url }) => openExternal(url)}
                  styles={{
                    root: { ...bodyTextStyle, color: C.text },
                    paragraph: bodyTextStyle,
                    heading: {
                      ...bodyTextStyle,
                      fontWeight: fontWeights.semibold,
                      color: C.text,
                    },
                    heading1: { fontSize: fontSizes.title },
                    heading2: { fontSize: fontSizes.subtitle },
                    heading3: { fontSize: fontSizes.body },
                    blockquote: { borderLeftColor: C.line, color: C.secondary },
                    link: { color: C.accentText },
                    code: {
                      color: C.text,
                      backgroundColor: C.card,
                      borderRadius: radius(4),
                    },
                    rule: { backgroundColor: C.line },
                  }}
                />
              </If>
            </View>
          </Scroll>

          <DialogFooter>
            <If when={Boolean(safeReleaseUrl())}>
              <Button
                accessibilityLabel={tr('Full release notes')}
                onPress={() => {
                  const url = safeReleaseUrl();
                  if (url) openExternal(url);
                }}
                style={{
                  ...interactiveTransition(),
                  height: 30,
                  paddingHorizontal: 12,
                  borderRadius: radius(PILL),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  {tr('Full release notes')}
                </Text>
                <Icon name="arrow" size={12} color={C.muted} />
              </Button>
            </If>
            <Button
              accessibilityLabel={tr('Done')}
              onPress={controller.closePanel}
              style={{
                ...interactiveTransition(),
                height: 30,
                paddingHorizontal: 14,
                borderRadius: radius(PILL),
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: C.action,
              }}
              hoverStyle={{ backgroundColor: C.actionHover }}
              focusStyle={actionFocusStyle()}
              activeStyle={{ opacity: 0.85 }}
            >
              <Text
                style={{ ...captionTextStyle, fontWeight: fontWeights.medium, color: C.onAction }}
              >
                {tr('Done')}
              </Text>
            </Button>
          </DialogFooter>
        </ModalDialog>
      </If>
    </>
  );
}
