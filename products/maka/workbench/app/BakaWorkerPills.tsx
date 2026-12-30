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

import { computed, effect, platform, signal, Text, untracked, View } from 'nsh';
import { Tooltip } from 'nsh/base';
import type { BakaWorkerPillsMode } from './bakaAppearance';
import {
  DEFAULT_VISIBLE_WORKER_PILLS,
  shouldShowBakaWorkerPills,
  visibleWorkerPills,
  type BakaWorkerPillItem,
  type BakaWorkerPillState,
} from './bakaWorkerPillsCore';
import { Icon } from './Icon';
import { AgentLoader } from './Loading';
import { tr } from './locale';
import { CARD_GAP } from './sideCardLayout';
import { SidebarStatusDot } from './SidebarStatusDot';
import {
  Button,
  C,
  captionTextStyle,
  filledActiveStyle,
  filledHoverStyle,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  richTooltipStyle,
  singleLineText,
  textTooltip,
  tooltipMotionProps,
  tooltipTextStyle,
} from './ui';

function pillStatusLabel(state: BakaWorkerPillState): string {
  switch (state) {
    case 'waiting':
      return tr('Needs you');
    case 'failed':
      return tr('Failed');
    case 'working':
      return tr('Working');
    case 'completed':
      return tr('Done');
    case 'idle':
      return tr('Idle');
  }
}

function pillStatusColor(state: BakaWorkerPillState): string {
  switch (state) {
    case 'waiting':
      return C.warning;
    case 'failed':
      return C.danger;
    case 'completed':
      return C.success;
    case 'working':
      return C.secondary;
    case 'idle':
      return C.muted;
  }
}

function PillIndicator(props: { state(): BakaWorkerPillState }) {
  return (
    <View style={{ flexShrink: 0, alignItems: 'center', justifyContent: 'center' }}>
      <If
        when={props.state() === 'working'}
        else={
          <If
            when={props.state() === 'completed'}
            else={
              <SidebarStatusDot
                kind={() => {
                  const state = props.state();
                  if (state === 'waiting') return 'waiting';
                  if (state === 'failed') return 'failed';
                  return 'muted';
                }}
              />
            }
          >
            <Icon name="check" size={12} color={C.success} />
          </If>
        }
      >
        <AgentLoader
          state={() => 'working'}
          size={14}
          color={() => C.accentText}
          surface={() => C.card}
          nudgeY={0}
        />
      </If>
    </View>
  );
}

export function BakaWorkerPills(props: {
  mode: () => BakaWorkerPillsMode;
  sidebarShown: () => boolean;
  pills: () => readonly BakaWorkerPillItem[];
  onOpen(pill: BakaWorkerPillItem): void;
}) {
  const expanded = signal(false);

  effect(() => {
    if (props.pills().length <= DEFAULT_VISIBLE_WORKER_PILLS && untracked(expanded)) {
      expanded.set(false);
    }
  });

  const visible = computed(() =>
    shouldShowBakaWorkerPills({
      mode: props.mode(),
      sidebarShown: props.sidebarShown(),
      pillCount: props.pills().length,
    }),
  );
  const sliced = computed(() => visibleWorkerPills(props.pills(), expanded()));
  const terminal = platform.idiom === 'terminal';
  const pillHeight = () => (terminal ? undefined : isTouchIdiom() ? 36 : 28);
  const workerPillRadius = () => radius(terminal ? 6 : isTouchIdiom() ? PILL : 12);
  const toggleLabel = () =>
    expanded()
      ? tr('Collapse tasks')
      : tr('Show {count} more tasks', { count: sliced().hiddenCount });

  return (
    <If when={visible()}>
      <View
        testID="baka-worker-pills"
        accessibilityLabel={tr('Active Baka tasks')}
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 6,
          marginBottom: CARD_GAP,
          flexShrink: 0,
        }}
      >
        <Each of={sliced().shown} key={(pill) => pill.id}>
          {(pill) => {
            const status = () => pillStatusLabel(pill().state);
            const label = () => pill().shortLabel || status();
            const hasDistinctTitle = () =>
              pill().shortLabel.length > 0 && pill().shortLabel !== status();
            const detail = () => pill().statusDetail;
            const tooltipTitle = () =>
              pill().detailTitle && pill().detailTitle !== status() ? pill().detailTitle : '';
            const accessibleName = () =>
              hasDistinctTitle() ? `${label()}, ${status()}` : status();

            return (
              <Button
                accessibilityLabel={accessibleName()}
                tooltip={
                  <Tooltip
                    offset={6}
                    margin={8}
                    {...tooltipMotionProps('top')}
                    style={richTooltipStyle()}
                  >
                    <View style={{ gap: 2, maxWidth: 260 }}>
                      <If when={tooltipTitle().length > 0}>
                        <Text
                          style={[
                            tooltipTextStyle(),
                            { fontWeight: fontWeights.medium, numberOfLines: 2 },
                          ]}
                        >
                          {tooltipTitle()}
                        </Text>
                      </If>
                      <Text style={[tooltipTextStyle(), { color: C.secondary, numberOfLines: 3 }]}>
                        {detail() ? `${status()} · ${detail()}` : status()}
                      </Text>
                    </View>
                  </Tooltip>
                }
                onPress={() => props.onOpen(pill())}
                style={{
                  height: pillHeight(),
                  paddingHorizontal: terminal ? 6 : 10,
                  paddingVertical: terminal ? 2 : 0,
                  borderRadius: workerPillRadius(),
                  backgroundColor: C.card,
                  borderWidth: lineWidth(),
                  borderColor: terminal ? C.line : C.lineSoft,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  maxWidth: terminal ? 220 : 240,
                  minWidth: 0,
                  flexShrink: 1,
                }}
                hoverStyle={filledHoverStyle(C.card)}
                activeStyle={filledActiveStyle(C.card)}
                focusStyle={quietFocusStyle()}
              >
                <PillIndicator state={() => pill().state} />
                <If when={hasDistinctTitle()}>
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                        flexShrink: 1,
                        minWidth: 0,
                      },
                      singleLineText,
                    ]}
                  >
                    {label()}
                  </Text>
                </If>
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      fontWeight: hasDistinctTitle() ? fontWeights.regular : fontWeights.medium,
                      color: hasDistinctTitle() ? pillStatusColor(pill().state) : C.text,
                      flexShrink: 0,
                    },
                    singleLineText,
                  ]}
                >
                  {status()}
                </Text>
              </Button>
            );
          }}
        </Each>
        <If when={sliced().canToggle}>
          <Button
            testID="baka-worker-pills-toggle"
            accessibilityLabel={toggleLabel()}
            tooltip={textTooltip(toggleLabel)}
            onPress={() => expanded.set(!expanded())}
            style={{
              height: pillHeight(),
              paddingHorizontal: 10,
              paddingVertical: terminal ? 2 : 0,
              borderRadius: workerPillRadius(),
              backgroundColor: 'transparent',
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              justifyContent: 'center',
              alignItems: 'center',
              flexShrink: 0,
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {expanded() ? tr('Collapse tasks') : `+${sliced().hiddenCount}`}
            </Text>
          </Button>
        </If>
      </View>
    </If>
  );
}
