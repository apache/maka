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

import { computed, effect, Scroll, signal, Text, untracked, View } from 'nsh';
import { Tooltip } from 'nsh/base';
import {
  DEFAULT_VISIBLE_WORKER_PILLS,
  visibleWorkerPills,
  type BakaWorkerPillItem,
  type BakaWorkerPillState,
} from './bakaWorkerPillsCore';
import { tr } from './locale';
import { CARD_GAP } from './sideCardLayout';
import { SidebarStatusMark } from './SidebarStatusMark';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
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

const PILL_MARKS = { waiting: 'blocked', failed: 'failed', working: 'working' } as const;

function pillStatusLabel(state: BakaWorkerPillState): string {
  switch (state) {
    case 'waiting':
      return tr('Needs you');
    case 'failed':
      return tr('Failed');
    case 'working':
      return tr('Working');
  }
}

function pillStatusColor(state: BakaWorkerPillState): string {
  switch (state) {
    case 'waiting':
      return C.warning;
    case 'failed':
      return C.danger;
    case 'working':
      return C.secondary;
  }
}

export function BakaWorkerPills(props: {
  pills: () => readonly BakaWorkerPillItem[];
  scopeKey?: () => string | null;
  visible?: () => boolean;
  onOpen(pill: BakaWorkerPillItem, modifiers: { alt: boolean }): void;
}) {
  const expanded = signal(false);

  effect(() => {
    props.scopeKey?.();
    if (untracked(expanded)) expanded.set(false);
  });

  effect(() => {
    if (props.pills().length <= DEFAULT_VISIBLE_WORKER_PILLS && untracked(expanded)) {
      expanded.set(false);
    }
  });

  const sliced = computed(() => visibleWorkerPills(props.pills(), expanded()));
  const pillHeight = () => (isTouchIdiom() ? 36 : 28);
  const workerPillRadius = () => radius(isTouchIdiom() ? PILL : 12);
  const expandedMaxHeight = () => (isTouchIdiom() ? 124 : 98);
  const toggleLabel = () =>
    expanded()
      ? tr('Collapse tasks')
      : tr('Show {count} more tasks', { count: sliced().hiddenCount });

  const renderPills = (allowShrink: boolean) => (
    <Each of={sliced().shown} key={(pill) => pill.id}>
      {(pill) => {
        const status = () => pillStatusLabel(pill().state);
        const label = () => pill().shortLabel || status();
        const hasDistinctTitle = () =>
          pill().shortLabel.length > 0 && pill().shortLabel !== status();
        const detail = () => pill().statusDetail;
        const tooltipTitle = () =>
          pill().detailTitle && pill().detailTitle !== status() ? pill().detailTitle : '';
        const tooltipMeta = () => {
          const parts = [status()];
          if (!pill().canOpen) parts.push(tr('Offline'));
          const text = detail();
          if (text) parts.push(text);
          return parts.join(' · ');
        };
        const accessibleName = () => {
          const parts = hasDistinctTitle() ? [label(), status()] : [status()];
          if (!pill().canOpen) parts.push(tr('Offline'));
          return parts.join(', ');
        };

        return (
          <View
            role="button"
            focusable
            accessibilityLabel={accessibleName()}
            disabled={!pill().canOpen}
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
                    {tooltipMeta()}
                  </Text>
                </View>
              </Tooltip>
            }
            onPress={({ modifiers }) => {
              if (!pill().canOpen) return;
              props.onOpen(pill(), { alt: modifiers.alt });
            }}
            style={{
              height: pillHeight(),
              paddingHorizontal: 10,
              paddingVertical: 0,
              borderRadius: workerPillRadius(),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              maxWidth: 240,
              minWidth: 0,
              flexShrink: allowShrink ? 1 : 0,
              cursor: pill().canOpen ? 'pointer' : 'default',
            }}
            hoverStyle={filledHoverStyle(C.card)}
            activeStyle={filledActiveStyle(C.card)}
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <SidebarStatusMark
              kind={() => PILL_MARKS[pill().state]}
              size={12}
              visible={props.visible}
            />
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
          </View>
        );
      }}
    </Each>
  );

  const renderToggle = () => (
    <If when={sliced().canToggle}>
      <Button
        testID="baka-worker-pills-toggle"
        accessibilityLabel={toggleLabel()}
        tooltip={textTooltip(toggleLabel)}
        onPress={() => expanded.set(!expanded())}
        style={{
          height: pillHeight(),
          paddingHorizontal: 10,
          paddingVertical: 0,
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
  );

  return (
    <If
      when={expanded()}
      else={
        <View
          testID="baka-worker-pills"
          accessibilityLabel={tr('Active Baka tasks')}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            height: pillHeight(),
            maxHeight: pillHeight(),
            marginBottom: CARD_GAP,
            flexShrink: 0,
          }}
        >
          <Scroll
            horizontal
            scrollbar={false}
            focusable={false}
            fadingEdgeLength={12}
            style={{ flex: 1, minWidth: 0, height: pillHeight() }}
          >
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'nowrap',
                alignItems: 'center',
                gap: 6,
              }}
            >
              {renderPills(false)}
            </View>
          </Scroll>
          {renderToggle()}
        </View>
      }
    >
      <Scroll
        testID="baka-worker-pills"
        accessibilityLabel={tr('Active Baka tasks')}
        style={{
          maxHeight: expandedMaxHeight(),
          minHeight: 0,
          marginBottom: CARD_GAP,
          flexShrink: 0,
        }}
        contentStyle={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 6,
        }}
      >
        {renderPills(true)}
        {renderToggle()}
      </Scroll>
    </If>
  );
}
