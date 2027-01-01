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

import { computed, platform, Text, View } from 'nsh';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  layeredColor,
  lookRadius,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { deriveBakaChoiceViewportStrip } from './bakaChoicesCore';
import { BakaWorkerPills } from './BakaWorkerPills';
import type { BakaWorkerPillItem } from './bakaWorkerPillsCore';
import { CollapsedBakaNeedsYou } from './CollapsedBakaNeedsYou';
import { BakaChoiceViewportStrip, type BakaChoiceViewportStripProps } from './ComposerDetails';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  pinnedPromptPillState,
  type PromptTemplate,
  promptTemplatePillLabel,
  promptTemplatePreview,
} from './promptTemplatesCore';
import { CARD_GAP } from './sideCardLayout';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

export function BakaComposerActions(props: {
  pinnedTemplates?: () => readonly PromptTemplate[];
  onActivatePinnedTemplate?(
    template: PromptTemplate,
    modifiers: { alt: boolean; shift: boolean },
  ): void;
  canSendPinnedTemplate?(): boolean;
  canInsertPinnedTemplate?(): boolean;
  pinnedSendBlockMessage?(): string | null;
  choiceStrip?: BakaChoiceViewportStripProps;
  workerPillsVisible?: () => boolean;
  workerPillsDotVisible?: () => boolean;
  workerPills?: () => readonly BakaWorkerPillItem[];
  workerPillsScopeKey?: () => string | null;
  onOpenWorkerPill?(pill: BakaWorkerPillItem, modifiers: { alt: boolean }): void;
}) {
  const pinned = () => props.pinnedTemplates?.() ?? [];
  const choice = props.choiceStrip;
  const activeWorkerPills = computed(() =>
    props.workerPillsVisible?.() ? (props.workerPills?.() ?? []) : [],
  );
  const showingWorkerPills = computed(
    () => Boolean(props.onOpenWorkerPill) && activeWorkerPills().length > 0,
  );
  const strip = computed(() => {
    if (!choice) return null;
    if (choice.strip) return choice.strip();
    const snapshot = choice.visibility();
    return (
      snapshot &&
      deriveBakaChoiceViewportStrip(choice.openChoices(), snapshot, choice.lastFocusedKey?.())
    );
  });
  const barLabel = () => {
    if (!pinned().length) return tr('Jump to pending choice');
    const label = tr('Pinned prompt shortcuts');
    const state = strip();
    return state?.visible
      ? `${label} · ${tr('bakaChoice.pendingCount', { count: state.openCount })}`
      : label;
  };
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const pillBackdrops = () => {
    const t = theme();
    const fill = t.colors.raised;
    const hover = layeredColor(fill, t.colors.text, 'hover', t.dark, t.highContrast);
    const press = layeredColor(fill, t.colors.text, 'press', t.dark, t.highContrast);
    return { fill, hover, press, all: [fill, hover, press] as const };
  };
  const pillFg = (role: 'text' | 'secondary' | 'accentText') => {
    const t = theme();
    return resolveReadableToneAcross(t.colors[role], pillBackdrops().all, t);
  };
  const tooltipTextBase = () => ({
    fontSize: FONT_SIZES.small,
    lineHeight: 16,
    color: theme().surfaces.floating.foregrounds.text,
    numberOfLines: 4,
  });
  const tooltipSecondaryColor = () => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds.secondary,
      t.surfaces.floating.background,
      t,
    );
  };
  const tooltipMutedColor = () => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds.muted,
      t.surfaces.floating.background,
      t,
    );
  };
  const tooltipWarningColor = () => resolveSurfaceStatusForeground(theme(), 'floating', 'warning');

  return (
    <>
      <If when={!showingWorkerPills()}>
        <CollapsedBakaNeedsYou />
      </If>
      <If when={pinned().length > 0 || strip()?.visible}>
        <View
          accessibilityLabel={barLabel()}
          style={{
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            gap: 6,
            marginBottom: CARD_GAP,
            flexShrink: 0,
          }}
        >
          <Each of={pinned()} key={(template) => template.id}>
            {(template) => {
              const label = () => promptTemplatePillLabel(template());
              const heading = () => {
                const name = template().name;
                const title = template().title.trim();
                return title && title.toLowerCase() !== name.toLowerCase()
                  ? `/${name} · ${title}`
                  : `/${name}`;
              };
              const state = computed(() =>
                pinnedPromptPillState({
                  template: template(),
                  canSend: props.canSendPinnedTemplate?.() ?? true,
                  canInsert: props.canInsertPinnedTemplate?.() ?? true,
                  sendBlockMessage: props.pinnedSendBlockMessage?.() ?? null,
                }),
              );
              const send = () => state().defaultAction === 'send';
              const hint = () => {
                switch (state().actionHint) {
                  case 'send_or_insert':
                    return tr('Click to send · Alt/Shift-click to insert');
                  case 'insert_or_send':
                    return tr('Click to insert · Alt/Shift-click to send');
                  case 'insert_only':
                    return tr('Click to insert');
                  case 'alt_insert':
                    return tr('Alt/Shift-click to insert');
                  case null:
                    return null;
                }
              };
              const activate = ({ alt, shift }: { alt: boolean; shift: boolean }) =>
                props.onActivatePinnedTemplate?.(template(), { alt, shift });

              return (
                <View
                  role="button"
                  disabled={state().disabled}
                  focusable={!state().disabled}
                  accessibilityLabel={
                    send()
                      ? tr('Send prompt {label}', { label: label() })
                      : tr('Insert prompt {label}', { label: label() })
                  }
                  onPress={(event) => activate(event.modifiers)}
                  captureKeys={['alt+enter', 'shift+enter', 'alt+shift+enter']}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && event.defaultPrevented && !event.repeat) {
                      activate(event.modifiers);
                    }
                  }}
                  tooltip={
                    <Tooltip
                      rich
                      placement="top"
                      content={
                        <View style={{ gap: 4 }}>
                          <Text
                            style={{
                              ...tooltipTextBase(),
                              ...SINGLE_LINE_TEXT,
                              fontWeight: FONT_WEIGHTS.medium,
                            }}
                          >
                            {heading()}
                          </Text>
                          <Text
                            style={{
                              ...tooltipTextBase(),
                              color: tooltipSecondaryColor(),
                              numberOfLines: 2,
                            }}
                          >
                            {promptTemplatePreview(template().content, 120)}
                          </Text>
                          <If when={state().blockMessage}>
                            <Text style={{ ...tooltipTextBase(), color: tooltipWarningColor() }}>
                              {state().blockMessage}
                            </Text>
                          </If>
                          <If when={hint()}>
                            <Text style={{ ...tooltipTextBase(), color: tooltipMutedColor() }}>
                              {hint()}
                            </Text>
                          </If>
                        </View>
                      }
                    />
                  }
                  style={{
                    height: theme().terminal ? undefined : isTouch() ? 36 : 28,
                    paddingHorizontal: theme().terminal ? 6 : 10,
                    paddingVertical: theme().terminal ? 2 : 0,
                    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                    backgroundColor: pillBackdrops().fill,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().terminal ? theme().colors.line : theme().colors.lineSoft,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    maxWidth: 220,
                    flexShrink: 1,
                    minWidth: 0,
                    cursor: state().disabled ? 'default' : 'pointer',
                  }}
                  hoverStyle={{ backgroundColor: pillBackdrops().hover }}
                  activeStyle={{ backgroundColor: pillBackdrops().press }}
                  focusStyle={resolveFocusRingStyle(theme())}
                  disabledStyle={resolveDisabledStyle(theme())}
                >
                  <Icon
                    name="snippet"
                    size={12}
                    color={state().sendBlocked ? pillFg('secondary') : pillFg('accentText')}
                  />
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: theme().terminal ? 16 : 20,
                      ...SINGLE_LINE_TEXT,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: state().sendBlocked ? pillFg('secondary') : pillFg('text'),
                      flexShrink: 1,
                      minWidth: 0,
                    }}
                  >
                    {label()}
                  </Text>
                  <Icon name={send() ? 'send' : 'edit'} size={10} color={pillFg('secondary')} />
                </View>
              );
            }}
          </Each>
          {choice ? (
            <If when={strip()}>
              {(state) => <BakaChoiceViewportStrip {...choice} strip={state} />}
            </If>
          ) : null}
        </View>
      </If>
      <If when={showingWorkerPills()}>
        <BakaWorkerPills
          pills={activeWorkerPills}
          scopeKey={props.workerPillsScopeKey}
          visible={props.workerPillsDotVisible}
          onOpen={props.onOpenWorkerPill!}
        />
      </If>
    </>
  );
}
