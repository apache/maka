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
import { Tooltip } from 'nsh/base';
import type { BakaWorkerPillsMode } from './bakaAppearance';
import { deriveBakaChoiceViewportStrip } from './bakaChoicesCore';
import { BakaWorkerPills } from './BakaWorkerPills';
import { shouldShowBakaWorkerPills, type BakaWorkerPillItem } from './bakaWorkerPillsCore';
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
import {
  C,
  captionTextStyle,
  controlDisabledStyle,
  filledActiveStyle,
  filledHoverStyle,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  PILL,
  quietFocusStyle,
  radius,
  richTooltipStyle,
  singleLineText,
  tooltipMotionProps,
  tooltipTextStyle,
} from './ui';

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
  workerPills?: () => readonly BakaWorkerPillItem[];
  workerPillsMode?: () => BakaWorkerPillsMode;
  sidebarShown?: () => boolean;
  onOpenWorkerPill?(pill: BakaWorkerPillItem): void;
}) {
  const pinned = () => props.pinnedTemplates?.() ?? [];
  const choice = props.choiceStrip;
  const workerPills = () => props.workerPills?.() ?? [];
  const workerPillsMode = () => props.workerPillsMode?.() ?? 'off';
  const sidebarShown = () => props.sidebarShown?.() ?? false;
  const showingWorkerPills = computed(() =>
    shouldShowBakaWorkerPills({
      mode: workerPillsMode(),
      sidebarShown: sidebarShown(),
      pillCount: workerPills().length,
    }),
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
  const terminal = platform.idiom === 'terminal';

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
                      placement="top"
                      {...tooltipMotionProps('top')}
                      style={richTooltipStyle()}
                    >
                      <Text
                        style={{
                          ...tooltipTextStyle(),
                          ...singleLineText,
                          fontWeight: fontWeights.medium,
                        }}
                      >
                        {heading()}
                      </Text>
                      <Text style={{ ...tooltipTextStyle(), color: C.secondary, numberOfLines: 2 }}>
                        {promptTemplatePreview(template().content, 120)}
                      </Text>
                      <If when={state().blockMessage}>
                        <Text style={{ ...tooltipTextStyle(), color: C.warning }}>
                          {state().blockMessage}
                        </Text>
                      </If>
                      <If when={hint()}>
                        <Text style={{ ...tooltipTextStyle(), color: C.muted }}>{hint()}</Text>
                      </If>
                    </Tooltip>
                  }
                  style={{
                    height: terminal ? undefined : isTouchIdiom() ? 36 : 28,
                    paddingHorizontal: terminal ? 6 : 10,
                    paddingVertical: terminal ? 2 : 0,
                    borderRadius: radius(terminal ? 6 : PILL),
                    backgroundColor: C.cardRaised,
                    borderWidth: lineWidth(),
                    borderColor: terminal ? C.line : C.lineSoft,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    maxWidth: 220,
                    flexShrink: 1,
                    minWidth: 0,
                    cursor: state().disabled ? 'default' : 'pointer',
                  }}
                  hoverStyle={filledHoverStyle(C.cardRaised)}
                  activeStyle={filledActiveStyle(C.cardRaised)}
                  focusStyle={quietFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon
                    name="snippet"
                    size={12}
                    color={state().sendBlocked ? C.secondary : C.accentText}
                  />
                  <Text
                    style={{
                      ...captionTextStyle,
                      ...singleLineText,
                      fontWeight: fontWeights.medium,
                      color: state().sendBlocked ? C.secondary : C.text,
                      flexShrink: 1,
                      minWidth: 0,
                    }}
                  >
                    {label()}
                  </Text>
                  <Icon name={send() ? 'send' : 'edit'} size={10} color={C.secondary} />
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
      {props.onOpenWorkerPill ? (
        <BakaWorkerPills
          mode={workerPillsMode}
          sidebarShown={sidebarShown}
          pills={workerPills}
          onOpen={props.onOpenWorkerPill}
        />
      ) : null}
    </>
  );
}
