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
  View,
  windowSize,
} from 'nsh';
import { TextView } from 'nsh/base';
import { PANEL_INSET, toasterTop } from './chrome';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { DialogFooter, DialogHeader, hasOpenModalSurface, ModalDialog } from './ModalDialog';
import { getToastStore, type ToastStore } from './toastStore';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  lookRadius,
  PILL,
  resolveSurfaceStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  canDockWhatsNewInSidebar,
  computeWhatsNewTopRightLayout,
  sanitizeWhatsNewExternalUrl,
  type WhatsNewBannerPlacement,
  type WhatsNewSidebarSectionLayout,
} from './whatsNewCore';
import { type createWhatsNewController, whatsNew } from './whatsNewState';

const WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT = 560;

export type WhatsNewSidebarCardProps = {
  controller?: ReturnType<typeof createWhatsNewController>;
  eligible?: () => boolean;
  availableHeight: () => number | null;
  availableWidth?: () => number | null;
  sectionLayout?: () => WhatsNewSidebarSectionLayout | null;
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
  const theme = () => useResolvedTheme();
  const isSidebar = props.variant === 'sidebar';
  const surfaceFg = () =>
    isSidebar ? theme().surfaces.sheet.foregrounds : theme().surfaces.floating.foregrounds;
  const bodyStyle = () => ({ fontSize: FONT_SIZES.body, lineHeight: theme().terminal ? 16 : 24 });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  const snap = () => controller.snapshot();
  const version = () => snap()?.currentVersion ?? '';
  const highlights = () =>
    controller.highlights(2).map((text, index) => ({
      id: `${index}:${text}`,
      text,
    }));

  const floatingCardStyle = () => {
    const size = windowSize();
    const insets = safeArea();
    const layout = computeWhatsNewTopRightLayout({
      windowWidth: size.width,
      windowHeight: size.height,
      topOffset: toasterTop(),
      rightInset: PANEL_INSET + 16,
      safeTop: insets.top,
      safeRight: insets.right,
    });
    return [
      {
        ...floatingSurfaceStyle(theme()),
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

  const sidebarCardStyle = () => {
    const s = resolveSurfaceStyle(theme(), { level: 'sheet', bordered: true, radius: 12 });
    return {
      backgroundColor: s.backgroundColor,
      borderRadius: s.borderRadius,
      ...(s.borderWidth > 0 && s.borderColor
        ? { borderWidth: s.borderWidth, borderColor: s.borderColor }
        : {}),
      width: '100%' as const,
      minWidth: 0,
      flexShrink: 0,
      paddingHorizontal: 10,
      paddingVertical: 10,
      gap: 8,
    };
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
      style={isSidebar ? sidebarCardStyle() : floatingCardStyle()}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: isSidebar ? 6 : 8 }}>
        <View
          style={{
            width: isSidebar ? 20 : 24,
            height: isSidebar ? 20 : 24,
            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, isSidebar ? 10 : 12),
            flexShrink: 0,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: theme().surfaces.inline.background,
          }}
        >
          <Icon
            name="download"
            size={isSidebar ? 11 : 13}
            color={theme().surfaces.inline.foregrounds.accentText}
          />
        </View>
        <Text
          style={[
            {
              ...(isSidebar ? { fontSize: FONT_SIZES.secondary, lineHeight: 18 } : bodyStyle()),
              fontWeight: FONT_WEIGHTS.semibold,
              color: surfaceFg().text,
              flex: 1,
              minWidth: 0,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {tr('Updated to {version}', { version: version() })}
        </Text>
        <IconButton
          size="sm"
          emphasis="quiet"
          icon="close"
          label={tr('Dismiss')}
          onPress={controller.dismiss}
        />
      </View>

      <If
        when={highlights().length > 0}
        else={
          <Text
            style={[
              { ...captionStyle(), color: surfaceFg().secondary },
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
                <Text style={{ ...captionStyle(), color: surfaceFg().muted, flexShrink: 0 }}>
                  ·
                </Text>
                <Text
                  style={[
                    { ...captionStyle(), color: surfaceFg().secondary, flex: 1, minWidth: 0 },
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
        <If when={!isSidebar}>
          <Button
            emphasis="quiet"
            size="sm"
            accessibilityLabel={tr('Got it')}
            onPress={controller.dismiss}
            style={{
              minHeight: 26,
              height: 26,
              paddingHorizontal: 10,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              maxWidth: '100%',
            }}
          >
            <Text
              style={[
                { ...captionStyle(), color: surfaceFg().secondary },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {tr('Got it')}
            </Text>
          </Button>
        </If>
        <Button
          emphasis="primary"
          size="sm"
          accessibilityLabel={tr("What's New")}
          onPress={controller.openFromBanner}
          style={{
            minHeight: 26,
            height: 26,
            paddingHorizontal: 10,
            paddingVertical: 0,
            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
            maxWidth: '100%',
          }}
        >
          <Text
            style={[
              {
                ...captionStyle(),
                fontWeight: FONT_WEIGHTS.medium,
                color: theme().colors.onAction,
              },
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
      canDockWhatsNewInSidebar(
        props.availableHeight(),
        measuredCardHeight(),
        props.sectionLayout?.() ?? null,
      ),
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
  const notes = () => controller.notes();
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

  return (
    <>
      <If when={showFloatingCard()}>
        <WhatsNewReminderCard controller={controller} variant="top-right" />
      </If>

      <ModalDialog
        open={showPanel()}
        size="editor"
        dismissOnBackdrop
        accessibilityLabel={tr("What's New in {version}", { version: version() })}
        onCancel={controller.closePanel}
      >
        <DialogHeader
          title={tr("What's New in {version}", { version: version() })}
          detail={
            previousVersion()
              ? tr('Updated from {version}', { version: previousVersion()! })
              : undefined
          }
        />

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
              when={Boolean(notes())}
              else={
                <If when={!controller.loadingNotes()}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.body,
                      lineHeight: useResolvedTheme().terminal ? 16 : 24,
                      color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
                    }}
                  >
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
                markdown={notes()}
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
                  root: {
                    fontSize: FONT_SIZES.body,
                    lineHeight: useResolvedTheme().terminal ? 16 : 24,
                    color: useResolvedTheme().surfaces.modal.foregrounds.text,
                  },
                  paragraph: {
                    fontSize: FONT_SIZES.body,
                    lineHeight: useResolvedTheme().terminal ? 16 : 24,
                  },
                  heading: {
                    fontSize: FONT_SIZES.body,
                    lineHeight: useResolvedTheme().terminal ? 16 : 24,
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: useResolvedTheme().surfaces.modal.foregrounds.text,
                  },
                  heading1: { fontSize: FONT_SIZES.title },
                  heading2: { fontSize: FONT_SIZES.subtitle },
                  heading3: { fontSize: FONT_SIZES.body },
                  blockquote: {
                    borderLeftColor: useResolvedTheme().colors.line,
                    color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
                  },
                  link: { color: useResolvedTheme().surfaces.modal.foregrounds.accentText },
                  code: {
                    color: useResolvedTheme().surfaces.group.foregrounds.text,
                    backgroundColor: useResolvedTheme().surfaces.group.background,
                    borderRadius: useResolvedTheme().terminal
                      ? 0
                      : lookRadius(useResolvedTheme().look, 4),
                  },
                  rule: { backgroundColor: useResolvedTheme().colors.line },
                }}
              />
            </If>
          </View>
        </Scroll>

        <DialogFooter>
          <If when={Boolean(safeReleaseUrl())}>
            <Button
              emphasis="quiet"
              size="sm"
              accessibilityLabel={tr('Full release notes')}
              onPress={() => {
                const url = safeReleaseUrl();
                if (url) openExternal(url);
              }}
              style={{
                minHeight: 30,
                height: 30,
                paddingHorizontal: 12,
                paddingVertical: 0,
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, PILL),
                gap: 4,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: useResolvedTheme().terminal ? 16 : 20,
                  color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
                }}
              >
                {tr('Full release notes')}
              </Text>
              <Icon
                name="arrow"
                size={12}
                color={useResolvedTheme().surfaces.modal.foregrounds.muted}
              />
            </Button>
          </If>
          <Button
            emphasis="primary"
            size="sm"
            accessibilityLabel={tr('Done')}
            onPress={controller.closePanel}
            style={{
              minHeight: 30,
              height: 30,
              paddingHorizontal: 14,
              paddingVertical: 0,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, PILL),
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                lineHeight: useResolvedTheme().terminal ? 16 : 20,
                fontWeight: FONT_WEIGHTS.medium,
                color: useResolvedTheme().colors.onAction,
              }}
            >
              {tr('Done')}
            </Text>
          </Button>
        </DialogFooter>
      </ModalDialog>
    </>
  );
}
