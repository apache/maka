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

import { SettingsAnchor } from './SettingsAnchor';
import { Canvas, computed, effect, signal, Text, View } from 'nsh';
import {
  composerToolbar,
  isDefaultComposerToolbarLayout,
  type BakaWorkerPillsMode,
  type ComposerToolbarSlot,
  type ComposerToolbarWidget,
  type ContextUsageDisplay,
} from './composerToolbar';
import { createReorderSession, DragGhostOverlay } from './dragDrop';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  SettingsButton,
  SettingsSection,
  SettingsSegmented,
  SettingsSelect,
  SettingsSwitch,
  settingsInset,
} from './SettingsPage';
import {
  compositeOver,
  FONT_WEIGHTS,
  layeredColor,
  lookRadius,
  PILL,
  resolveReadableToneForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

function widgetLabel(widget: ComposerToolbarWidget): string {
  switch (widget) {
    case 'permissions':
      return tr('Permissions');
    case 'workspace':
      return tr('Workspace');
    case 'usage':
      return tr('Usage');
    case 'context':
      return tr('Context');
    case 'role':
      return tr('Role');
    case 'model':
      return tr('Model');
  }
}

function FixedAnchor(props: { icon: 'plus' | 'send'; color: string }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      accessibilityElementsHidden
      style={{
        width: 28,
        height: 28,
        borderRadius: lookRadius(theme().look, PILL),
        backgroundColor: theme().surfaces.inline.background,
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
        opacity: 0.7,
      }}
    >
      <Icon name={props.icon} color={props.color} />
    </View>
  );
}

function GripDots(props: { color: string }) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={[{ width: 10, height: 14, flexShrink: 0 }, { pointerEvents: 'none' }]}
      draw={(cx) => {
        cx.fillStyle = props.color;
        for (const x of [3, 7]) {
          for (const y of [3, 7, 11]) {
            cx.beginPath();
            cx.arc(x, y, 1, 0, Math.PI * 2);
            cx.fill();
          }
        }
      }}
    />
  );
}

export function ComposerToolbarSettings(props: { scrollTick?: () => number } = {}) {
  const theme = () => useResolvedTheme();
  const detailTextStyle = () => ({
    fontSize: theme().typography.fontSizes.small,
    lineHeight: theme().terminal ? 16 : 18,
  });
  const focusRingStyle = () =>
    theme().terminal
      ? { backgroundColor: theme().colors.raised }
      : {
          outlineStyle: 'solid' as const,
          outlineWidth: 2,
          outlineColor: theme().states.focusRing,
          outlineOffset: -2,
        };
  const selected = signal<ComposerToolbarWidget | null>(null);

  const isOff = (widget: ComposerToolbarWidget) =>
    (widget === 'context' && composerToolbar.contextUsage() === 'off') ||
    (widget === 'usage' && !composerToolbar.usageLimits()) ||
    (widget === 'role' && !composerToolbar.rolePicker());

  const reorder = createReorderSession<ComposerToolbarSlot>({
    axis: 'horizontal',
    alongMargin: 16,
    crossMargin: 24,
    getOrder: () => composerToolbar.layout(),
    onCommit: (slot, targetIndex) => {
      if (slot !== 'spacer') composerToolbar.moveWidget(slot, targetIndex);
    },
  });
  effect(() => {
    props.scrollTick?.();
    reorder.invalidate();
  });
  const drag = () => reorder.state();
  const overSpacer = () => drag()?.insideTrack && drag()?.hoveredSlotId === 'spacer';

  const selectedIndex = () => {
    const current = selected();
    return current ? composerToolbar.layout().indexOf(current) : -1;
  };
  const selectionNote = () => {
    const current = selected();
    const index = selectedIndex();
    if (!current || index === -1) {
      return tr('Drag widgets to reorder, or select one to move with buttons.');
    }
    const spacer = composerToolbar.layout().indexOf('spacer');
    return tr(index < spacer ? '{name} · Left' : '{name} · Right', {
      name: widgetLabel(current),
    });
  };

  const canReset = computed(() => !isDefaultComposerToolbarLayout(composerToolbar.layout()));

  return (
    <SettingsAnchor id="composer">
      <SettingsSection
        title={tr('Composer')}
        trailing={
          canReset() ? (
            <SettingsButton
              label={tr('Reset')}
              tone="quiet"
              onPress={() => {
                selected.set(null);
                composerToolbar.resetLayout();
              }}
            />
          ) : undefined
        }
      >
        <View
          style={{
            paddingHorizontal: settingsInset,
            paddingVertical: 12,
            gap: 10,
          }}
        >
          <View style={{ gap: 2 }}>
            <Text
              style={{
                fontSize: theme().typography.fontSizes.secondary,
                lineHeight: 19,
                color: theme().surfaces.group.foregrounds.text,
              }}
            >
              {tr('Toolbar layout')}
            </Text>
            <Text
              style={{
                ...detailTextStyle(),
                color: theme().surfaces.group.foregrounds.muted,
              }}
            >
              {tr('Drag widgets to change their order or move them across the spacer.')}
            </Text>
          </View>
          <View
            accessibilityLabel={tr('Composer toolbar layout')}
            style={{
              backgroundColor: theme().surfaces.panel.background,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
              borderRadius: lookRadius(theme().look, 8),
              padding: 6,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              minHeight: 44,
            }}
          >
            <FixedAnchor icon="plus" color={theme().surfaces.inline.foregrounds.muted} />
            <DragGhostOverlay
              active={() => {
                const s = drag();
                return s ? { label: s.label, point: s.point, lit: s.track } : null;
              }}
            />
            <View
              ref={reorder.setTrackRef}
              style={{
                flex: 1,
                minWidth: 0,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                minHeight: 30,
                position: 'relative',
              }}
            >
              <Each<ComposerToolbarSlot>
                of={composerToolbar.layout()}
                key={(slot: ComposerToolbarSlot) => slot}
              >
                {(item) => {
                  const slot = item();
                  if (slot === 'spacer') {
                    return (
                      <View
                        ref={reorder.registerSlot('spacer')}
                        style={{
                          flex: 1,
                          minWidth: 20,
                          height: 28,
                          borderRadius: lookRadius(theme().look, 6),
                          borderWidth: theme().geometry.lineWidth,
                          borderStyle: 'dashed',
                          borderColor: overSpacer() ? theme().colors.accent : theme().colors.line,
                          backgroundColor: overSpacer() ? theme().states.selected : 'transparent',
                          alignItems: 'center',
                          justifyContent: 'center',
                          paddingHorizontal: 4,
                          overflow: 'hidden',
                        }}
                      >
                        <Text
                          style={[
                            {
                              fontSize: theme().typography.fontSizes.caption,
                              lineHeight: 16,
                              color: overSpacer()
                                ? resolveReadableToneForeground(
                                    theme().colors.accent,
                                    compositeOver(
                                      theme().states.selected,
                                      theme().surfaces.panel.background,
                                    ),
                                    theme(),
                                  )
                                : theme().surfaces.group.foregrounds.muted,
                              flexShrink: 1,
                              minWidth: 0,
                            },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {tr('Spacer')}
                        </Text>
                      </View>
                    );
                  }
                  const widget = slot;
                  const dragHandlers = reorder.draggableProps(
                    () => widget,
                    () => ({ label: widgetLabel(widget) }),
                  );
                  return (
                    <View
                      ref={reorder.registerSlot(widget)}
                      role="button"
                      accessibilityLabel={widgetLabel(widget)}
                      onPress={() => selected.set(selected() === widget ? null : widget)}
                      {...dragHandlers}
                      onResponderGrant={(event) => {
                        selected.set(widget);
                        return dragHandlers.onResponderGrant(event);
                      }}
                      style={{
                        height: 30,
                        paddingLeft: 6,
                        paddingRight: 8,
                        borderRadius: lookRadius(theme().look, PILL),
                        backgroundColor: theme().surfaces.group.background,
                        borderWidth: theme().geometry.lineWidth,
                        borderStyle: isOff(widget) ? 'dashed' : 'solid',
                        borderColor:
                          selected() === widget ? theme().colors.accent : theme().colors.line,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        flexShrink: 1,
                        minWidth: 0,
                        cursor: drag()?.id === widget ? 'grabbing' : 'grab',
                        opacity: drag()?.id === widget ? 0.35 : 1,
                      }}
                      hoverStyle={{
                        backgroundColor: theme().terminal
                          ? theme().colors.raised
                          : layeredColor(
                              theme().surfaces.group.background,
                              theme().colors.text,
                              'hover',
                              theme().dark,
                              theme().highContrast,
                            ),
                      }}
                      focusStyle={focusRingStyle()}
                    >
                      <GripDots color={theme().surfaces.group.foregrounds.muted} />
                      <Text
                        style={[
                          {
                            ...detailTextStyle(),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: isOff(widget)
                              ? theme().surfaces.group.foregrounds.muted
                              : theme().surfaces.group.foregrounds.text,
                            flexShrink: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {widgetLabel(widget)}
                      </Text>
                    </View>
                  );
                }}
              </Each>
              <If when={drag()?.insideTrack}>
                <View
                  style={[
                    {
                      position: 'absolute',
                      top: 2,
                      bottom: 2,
                      left: drag()?.indicatorOffset ?? 0,
                      width: 2,
                      borderRadius: 1,
                      backgroundColor: theme().colors.accent,
                    },
                    { pointerEvents: 'none' },
                  ]}
                />
              </If>
            </View>
            <FixedAnchor icon="send" color={theme().surfaces.inline.foregrounds.secondary} />
          </View>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <Text
              style={[
                {
                  ...detailTextStyle(),
                  color: theme().surfaces.group.foregrounds.muted,
                  flex: 1,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {selectionNote()}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <SettingsButton
                label={tr('Move left')}
                tone="quiet"
                disabled={selectedIndex() <= 0}
                onPress={() => {
                  const current = selected();
                  if (current) composerToolbar.stepWidget(current, -1);
                }}
              />
              <SettingsButton
                label={tr('Move right')}
                tone="quiet"
                disabled={
                  selectedIndex() === -1 || selectedIndex() >= composerToolbar.layout().length - 1
                }
                onPress={() => {
                  const current = selected();
                  if (current) composerToolbar.stepWidget(current, 1);
                }}
              />
            </View>
          </View>
        </View>
        <SettingsAnchor id="context-usage">
          <SettingsSegmented
            label={tr('Context usage')}
            description={tr('Show how much of the model context window is in use.')}
            value={composerToolbar.contextUsage()}
            choices={[
              { value: 'always', title: tr('Always') },
              { value: 'high', title: tr('70%+') },
              { value: 'off', title: tr('Off') },
            ]}
            change={(value) => composerToolbar.chooseContextUsage(value as ContextUsageDisplay)}
          />
        </SettingsAnchor>
        <SettingsAnchor id="usage-limits">
          <SettingsSwitch
            label={tr('Usage limits')}
            description={tr('Show remaining usage when the selected model connection reports it.')}
            checked={composerToolbar.usageLimits()}
            onPress={() => composerToolbar.setUsageLimits(!composerToolbar.usageLimits())}
          />
        </SettingsAnchor>
        <SettingsAnchor id="role-picker">
          <SettingsSwitch
            label={tr('Role selector')}
            description={tr(
              'Show the Agent Role selector in the composer toolbar for new conversations.',
            )}
            checked={composerToolbar.rolePicker()}
            onPress={() => composerToolbar.setRolePicker(!composerToolbar.rolePicker())}
          />
        </SettingsAnchor>
        <SettingsAnchor id="baka-worker-pills">
          <SettingsSelect
            label={tr('Show tasks above composer')}
            description={tr('Show active Baka tasks in a compact row above the composer.')}
            value={composerToolbar.bakaWorkerPills()}
            choices={[
              { value: 'when_sidebar_closed', title: tr('When sidebar is hidden') },
              { value: 'always', title: tr('Always') },
              { value: 'off', title: tr('Off') },
            ]}
            change={(value) => composerToolbar.chooseBakaWorkerPills(value as BakaWorkerPillsMode)}
          />
        </SettingsAnchor>
      </SettingsSection>
    </SettingsAnchor>
  );
}
