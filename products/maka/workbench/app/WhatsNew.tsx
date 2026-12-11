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

import { cleanup, openUrl, platform, Scroll, Text, View, windowSize } from 'nsh';
import { TextView } from 'nsh/base';
import { PANEL_INSET } from './chrome';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { DialogFooter, DialogHeader, hasOpenModalSurface, ModalDialog } from './ModalDialog';
import {
  actionFocusStyle,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  IconButton,
  interactiveTransition,
  lineWidth,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
} from './ui';
import { whatsNew, type createWhatsNewController } from './whatsNewState';
import {
  extractActionableSettingsLinks,
  resolveWhatsNewLink,
  sanitizeReleaseNotesMarkdown,
  sanitizeWhatsNewExternalUrl,
  summarizeReleaseNotes,
  type WhatsNewSettingsRoute,
} from './whatsNewCore';

export type WhatsNewOverlayProps = {
  controller?: ReturnType<typeof createWhatsNewController>;
  openSettings?: (page: WhatsNewSettingsRoute) => void;
};

export function WhatsNewOverlay(props: WhatsNewOverlayProps) {
  const controller = props.controller ?? whatsNew;
  const off = controller.init();
  cleanup(off);

  const snap = () => controller.snapshot();
  const version = () => snap()?.currentVersion ?? '';
  const previousVersion = () => snap()?.previousVersion ?? null;
  const routeOptions = () => ({
    allowSystemPermissions: platform.os === 'macos' && platform.idiom !== 'terminal',
  });
  const sanitizedNotes = () => sanitizeReleaseNotesMarkdown(snap()?.notes, routeOptions());
  const highlights = () =>
    summarizeReleaseNotes(snap()?.notes, 2).map((text, index) => ({
      id: `${index}:${text}`,
      text,
    }));
  const safeReleaseUrl = () => sanitizeWhatsNewExternalUrl(snap()?.releaseUrl);
  const actionLinks = () =>
    props.openSettings ? extractActionableSettingsLinks(snap()?.notes, routeOptions()) : [];

  const openExternal = (url: string) => {
    const safe = sanitizeWhatsNewExternalUrl(url);
    if (!safe) return;
    void openUrl(safe).catch(() => undefined);
  };

  const jumpToSettings = (route: WhatsNewSettingsRoute) => {
    controller.closePanel();
    props.openSettings?.(route);
  };

  const handleMarkdownLink = (rawUrl: string) => {
    const resolved = resolveWhatsNewLink(rawUrl, routeOptions());
    if (!resolved) return;
    if (resolved.kind === 'settings') {
      jumpToSettings(resolved.route);
      return;
    }
    void openUrl(resolved.url).catch(() => undefined);
  };

  const showCornerCard = () => controller.bannerVisible() && !hasOpenModalSurface();
  const showPanel = () => controller.panelOpen() && snap() !== null;

  return (
    <>
      <If when={showCornerCard()}>
        <View
          role="status"
          accessibilityLabel={tr('Updated to {version}', { version: version() })}
          style={[
            {
              ...floatingStyle(),
              position: 'absolute',
              bottom: windowSize().height >= 540 ? PANEL_INSET + 88 : PANEL_INSET + 12,
              right: PANEL_INSET + 16,
              zIndex: 84,
              width: Math.min(356, Math.max(260, windowSize().width - 32)),
              paddingHorizontal: 14,
              paddingVertical: 12,
              gap: 10,
            },
            { pointerEvents: 'auto' },
          ]}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <View
              style={{
                width: 24,
                height: 24,
                borderRadius: radius(12),
                flexShrink: 0,
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: C.cardRaised,
              }}
            >
              <Icon name="download" size={13} color={C.accentText} />
            </View>
            <Text
              style={[
                {
                  ...bodyTextStyle,
                  fontWeight: fontWeights.semibold,
                  color: C.text,
                  flex: 1,
                  minWidth: 0,
                },
                { numberOfLines: 1 },
              ]}
            >
              {tr('Updated to {version}', { version: version() })}
            </Text>
            <IconButton compact icon="close" label={tr('Dismiss')} onPress={controller.dismiss} />
          </View>

          <If
            when={highlights().length > 0}
            else={
              <Text style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 2 }]}>
                {tr('See what changed in this release.')}
              </Text>
            }
          >
            <View style={{ gap: 4 }}>
              <Each of={highlights()} key={(item) => item.id}>
                {(item) => (
                  <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6 }}>
                    <Text style={{ ...captionTextStyle, color: C.muted }}>·</Text>
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                        { numberOfLines: 1 },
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
              alignItems: 'center',
              justifyContent: 'flex-end',
              gap: 6,
            }}
          >
            <Button
              accessibilityLabel={tr('Got it')}
              onPress={controller.dismiss}
              style={{
                ...interactiveTransition(),
                height: 26,
                paddingHorizontal: 10,
                borderRadius: radius(PILL),
                alignItems: 'center',
                justifyContent: 'center',
              }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Got it')}</Text>
            </Button>
            <Button
              accessibilityLabel={tr("What's New")}
              onPress={controller.openFromBanner}
              style={{
                ...interactiveTransition(),
                height: 26,
                paddingHorizontal: 10,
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
                {tr("What's New")}
              </Text>
            </Button>
          </View>
        </View>
      </If>

      <If when={showPanel()}>
        <ModalDialog
          size="form"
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

          <Scroll style={{ maxHeight: Math.min(360, Math.max(160, windowSize().height - 280)) }}>
            <View style={{ gap: 12 }}>
              <If when={controller.loadingNotes() && !sanitizedNotes()}>
                <View style={{ paddingVertical: 12 }}>
                  <LoadingIndicator label={tr('Loading release notes…')} />
                </View>
              </If>
              <If
                when={Boolean(sanitizedNotes())}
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
                  markdown={sanitizedNotes()}
                  options={{
                    html: false,
                    images: false,
                    math: false,
                    alerts: false,
                    links: true,
                    preserveLineBreaks: true,
                  }}
                  onLinkPress={({ url }) => handleMarkdownLink(url)}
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

          <If when={actionLinks().length > 0}>
            <View
              style={{
                gap: 8,
                paddingTop: 10,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
              }}
            >
              <Text style={{ ...captionTextStyle, fontWeight: fontWeights.medium, color: C.muted }}>
                {tr('Jump to settings')}
              </Text>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <Each of={actionLinks()} key={(link) => link.route}>
                  {(link) => (
                    <Button
                      accessibilityLabel={tr(link().labelKey)}
                      onPress={() => jumpToSettings(link().route)}
                      style={{
                        ...interactiveTransition(),
                        height: 28,
                        paddingHorizontal: 10,
                        borderRadius: radius(PILL),
                        backgroundColor: C.cardRaised,
                        borderWidth: lineWidth(),
                        borderColor: C.lineSoft,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                      }}
                      hoverStyle={quietHoverStyle()}
                      activeStyle={quietActiveStyle()}
                      focusStyle={quietFocusStyle()}
                    >
                      <Text style={{ ...captionTextStyle, color: C.text }}>
                        {tr(link().labelKey)}
                      </Text>
                      <Icon name="right" size={12} color={C.muted} />
                    </Button>
                  )}
                </Each>
              </View>
            </View>
          </If>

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
