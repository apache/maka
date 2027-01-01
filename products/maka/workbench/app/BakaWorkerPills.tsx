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

import { computed, effect, platform, Scroll, signal, Text, untracked, View } from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  layeredColor,
  lookRadius,
  resolveButtonRecipe,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  DEFAULT_VISIBLE_WORKER_PILLS,
  visibleWorkerPills,
  type BakaWorkerPillItem,
  type BakaWorkerPillState,
} from './bakaWorkerPillsCore';
import { tr } from './locale';
import { CARD_GAP } from './sideCardLayout';
import { SidebarStatusMark } from './SidebarStatusMark';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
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

export function BakaWorkerPills(props: {
  pills: () => readonly BakaWorkerPillItem[];
  scopeKey?: () => string | null;
  visible?: () => boolean;
  onOpen(pill: BakaWorkerPillItem, modifiers: { alt: boolean }): void;
}) {
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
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
  const pillHeight = () => (isTouch() ? 36 : 28);
  const workerPillRadius = () =>
    theme().terminal ? 0 : lookRadius(theme().look, isTouch() ? PILL : 12);
  const expandedMaxHeight = () => (isTouch() ? 124 : 98);
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const cardBackdrops = () => {
    const t = theme();
    const fill = t.surfaces.group.background;
    const hover = layeredColor(fill, t.colors.text, 'hover', t.dark, t.highContrast);
    const press = layeredColor(fill, t.colors.text, 'press', t.dark, t.highContrast);
    return { fill, hover, press, all: [fill, hover, press] as const };
  };
  const pillStatusColor = (state: BakaWorkerPillState) => {
    const t = theme();
    const base =
      state === 'waiting'
        ? t.colors.warning
        : state === 'failed'
          ? t.colors.danger
          : t.colors.secondary;
    return resolveReadableToneAcross(base, cardBackdrops().all, t);
  };
  const pillTitleColor = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.text, cardBackdrops().all, t);
  };
  const toggleTextColor = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.colors.secondary,
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const tooltipSecondaryColor = () => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds.secondary,
      t.surfaces.floating.background,
      t,
    );
  };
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
                rich
                placement="top"
                offset={6}
                margin={8}
                content={
                  <View style={{ gap: 2, maxWidth: 260 }}>
                    <If when={tooltipTitle().length > 0}>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.small,
                          lineHeight: 16,
                          color: theme().surfaces.floating.foregrounds.text,
                          fontWeight: FONT_WEIGHTS.medium,
                          numberOfLines: 2,
                        }}
                      >
                        {tooltipTitle()}
                      </Text>
                    </If>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        lineHeight: 16,
                        color: tooltipSecondaryColor(),
                        numberOfLines: 3,
                      }}
                    >
                      {tooltipMeta()}
                    </Text>
                  </View>
                }
              />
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
              backgroundColor: cardBackdrops().fill,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              maxWidth: 240,
              minWidth: 0,
              flexShrink: allowShrink ? 1 : 0,
              cursor: pill().canOpen ? 'pointer' : 'default',
            }}
            hoverStyle={{ backgroundColor: cardBackdrops().hover }}
            activeStyle={{ backgroundColor: cardBackdrops().press }}
            focusStyle={resolveFocusRingStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <SidebarStatusMark
              kind={() => PILL_MARKS[pill().state]}
              size={12}
              surface="group"
              visible={props.visible}
            />
            <If when={hasDistinctTitle()}>
              <Text
                style={[
                  {
                    ...captionStyle(),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: pillTitleColor(),
                    flexShrink: 1,
                    minWidth: 0,
                  },
                  SINGLE_LINE_TEXT,
                ]}
              >
                {label()}
              </Text>
            </If>
            <Text
              style={[
                {
                  ...captionStyle(),
                  fontWeight: hasDistinctTitle() ? FONT_WEIGHTS.regular : FONT_WEIGHTS.medium,
                  color: hasDistinctTitle() ? pillStatusColor(pill().state) : pillTitleColor(),
                  flexShrink: 0,
                },
                SINGLE_LINE_TEXT,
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
        emphasis="quiet"
        size="sm"
        surface="panel"
        testID="baka-worker-pills-toggle"
        accessibilityLabel={toggleLabel()}
        tooltip={<Tooltip content={toggleLabel()} />}
        onPress={() => expanded.set(!expanded())}
        style={{
          height: pillHeight(),
          minHeight: pillHeight(),
          paddingHorizontal: 10,
          paddingVertical: 0,
          borderRadius: workerPillRadius(),
          backgroundColor: 'transparent',
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
          justifyContent: 'center',
          alignItems: 'center',
          flexShrink: 0,
        }}
      >
        <Text
          style={{
            ...captionStyle(),
            color: toggleTextColor(),
            fontVariant: ['tabular-nums'],
          }}
        >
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
