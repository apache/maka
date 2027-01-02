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
import { computed, keymap, type JSX, Text, View, type ViewRef } from 'nsh';
import {
  Button,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  Tooltip,
  proportionalLineHeight,
  layeredColor,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveOnSolidColor,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSidebarLabelStyle,
  resolveThemeCornerRadius,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { BakaDestination, BakaWorkbench } from './bakaWorkbench';
import { BakaTaskBoard } from './BakaTaskBoard';
import {
  COMPACT_HEADER_BUTTON_RADIUS,
  COMPACT_HEADER_BUTTON_SIZE,
  COMPACT_HEADER_DIVIDER_GAP,
  compactPanelInsets,
  PANEL_HEADER_HEIGHT,
  stageShortcut,
} from './chrome';
import { CONTROL_RADIUS } from './sideCardLayout';
import { Icon, type IconName } from './Icon';
import { isRtlLayout, tr } from './locale';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

const shortcutLabel = (label: string, keystroke: string) => `${label} · ${keymap.label(keystroke)}`;

const destinations = {
  tasks: { icon: 'queue', label: () => tr('Tasks') },
  discovery: { icon: 'activity', label: () => tr('Proactive discovery') },
  stage: { icon: 'app', label: () => tr('Stage') },
  details: { icon: 'inspector', label: () => tr('Details') },
} as const;
const pages = Object.keys(destinations) as BakaDestination[];

function PanelToggleButton(props: {
  testID: string;
  open: boolean;
  toggle(): void;
  filesOpener?(node: ViewRef): void;
  size: number;
  label: string;
  hint?: string;
  dot?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const iconColor = () => {
    const t = theme();
    const baseBg = props.open ? t.surfaces.group.background : t.surfaces.panel.background;
    const hoverBg = props.open
      ? layeredColor(baseBg, t.colors.text, 'hover', t.dark, t.highContrast)
      : resolveOpaqueLayer(t.states.hover, baseBg);
    const pressBg = props.open
      ? layeredColor(baseBg, t.colors.text, 'press', t.dark, t.highContrast)
      : resolveOpaqueLayer(t.states.press, baseBg);
    return resolveReadableToneAcross(
      props.open ? t.colors.text : t.colors.muted,
      [baseBg, hoverBg, pressBg],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <Button
      emphasis="bare"
      class="group/stage-toggle"
      ref={(node) => props.filesOpener?.(node)}
      testID={props.testID}
      expanded={props.open}
      accessibilityLabel={props.label}
      tooltip={props.hint ?? props.label}
      tooltipPlacement="bottom"
      selected={props.open}
      onPress={props.toggle}
      style={{
        ...resolveControlStyle(theme()),
        width: props.size,
        height: props.size,
        minHeight: props.size,
        flexShrink: 0,
        paddingHorizontal: 0,
        paddingVertical: 0,
        alignItems: 'center',
        justifyContent: 'center',
        borderRadius: resolveThemeNominalRadius(theme(), CONTROL_RADIUS),
        backgroundColor: props.open ? theme().surfaces.group.background : 'transparent',
        ...(props.open
          ? { borderWidth: theme().geometry.lineWidth, borderColor: theme().colors.lineSoft }
          : {}),
      }}
      hoverStyle={
        props.open
          ? {
              backgroundColor: layeredColor(
                theme().surfaces.group.background,
                theme().colors.text,
                'hover',
                theme().dark,
                theme().highContrast,
              ),
            }
          : { backgroundColor: theme().states.hover }
      }
      activeStyle={
        props.open
          ? {
              backgroundColor: layeredColor(
                theme().surfaces.group.background,
                theme().colors.text,
                'press',
                theme().dark,
                theme().highContrast,
              ),
            }
          : { backgroundColor: theme().states.press }
      }
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <View
        accessibilityElementsHidden
        style={[
          { width: 18, height: 18, transform: isRtlLayout() ? [{ scaleX: -1 }] : [] },
          { pointerEvents: 'none' },
        ]}
      >
        <View class="group-hover/stage-toggle:opacity-0">
          <Icon name="panelRight" size={18} color={iconColor()} filled={props.open} />
        </View>
        <View
          class="opacity-0 group-hover/stage-toggle:opacity-100"
          style={{ position: 'absolute', left: 0, top: 0 }}
        >
          <Icon
            name={props.open ? 'panelRightClose' : 'panelRightOpen'}
            size={18}
            color={iconColor()}
            filled={props.open}
          />
        </View>
      </View>
      <If when={props.dot}>
        <View
          testID="baka-panel-dot"
          style={{
            position: 'absolute',
            end: 3,
            top: 3,
            width: STATUS_DOT_SIZE,
            height: STATUS_DOT_SIZE,
            borderRadius: STATUS_DOT_RADIUS,
            backgroundColor: theme().colors.accent,
            pointerEvents: 'none',
          }}
        />
      </If>
    </Button>
  );
}

export function BakaPanelToggle(props: { work: BakaWorkbench; newDiscovery: boolean }) {
  const { panel } = props.work;
  const waiting = computed(() => props.work.items().some((item) => item.bucket === 'needs_you'));
  return (
    <PanelToggleButton
      testID="baka-panel-toggle"
      size={32}
      open={panel.current() !== null}
      label={tr('Toggle right panel')}
      toggle={panel.toggle}
      dot={
        (panel.current() !== 'tasks' && waiting()) ||
        (panel.current() !== 'discovery' && props.newDiscovery)
      }
    />
  );
}

export function BakaPanel(props: {
  work: BakaWorkbench;
  docked: boolean;
  fullscreen: boolean;
  visible?: () => boolean;
  newDiscovery: boolean;
  discovery(header: (action: JSX.Element) => JSX.Element): JSX.Element;
  details(): JSX.Element;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const { work } = props;
  const { panel } = work;
  const page = panel.page;
  const count = computed(() => work.items().filter((item) => item.bucket === 'needs_you').length);
  function HeaderActionButton(actionProps: {
    icon: IconName;
    label: string;
    disabled?: boolean;
    onPress(): void;
  }) {
    const iconColor = () => {
      const t = theme();
      const bg = t.surfaces.panel.background;
      return resolveReadableToneAcross(
        t.colors.secondary,
        [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
        { dark: t.dark, highContrast: t.highContrast },
      );
    };
    return (
      <Button
        emphasis="quiet"
        pressScale="icon"
        accessibilityLabel={actionProps.label}
        tooltip={actionProps.label}
        tooltipPlacement="bottom"
        disabled={actionProps.disabled}
        onPress={actionProps.onPress}
        style={{
          width: COMPACT_HEADER_BUTTON_SIZE,
          height: COMPACT_HEADER_BUTTON_SIZE,
          minHeight: COMPACT_HEADER_BUTTON_SIZE,
          paddingHorizontal: 0,
          paddingVertical: 0,
          alignItems: 'center',
          justifyContent: 'center',
          borderRadius: resolveThemeNominalRadius(theme(), COMPACT_HEADER_BUTTON_RADIUS),
          flexShrink: 0,
        }}
      >
        <Icon name={actionProps.icon} size={16} color={iconColor()} />
      </Button>
    );
  }
  const header = (action?: JSX.Element) => (
    <View
      style={{
        height: PANEL_HEADER_HEIGHT,
        flexShrink: 0,
        flexDirection: 'row',
        alignItems: 'center',
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
        ...compactPanelInsets(props.docked),
        gap: 4,
      }}
    >
      <Text
        style={{
          ...resolveSidebarLabelStyle(theme()),
          ...SINGLE_LINE_TEXT,
          flex: 1,
          minWidth: 0,
          color: theme().colors.text,
        }}
      >
        {destinations[page()].label()}
      </Text>
      {action}
    </View>
  );
  return (
    <View testID="board" style={{ flex: 1, minHeight: 0, minWidth: 0 }}>
      <View
        style={{
          display: page() === 'stage' ? 'flex' : 'none',
          flexDirection: 'column',
          flex: 1,
          minHeight: 0,
        }}
        disabled={page() !== 'stage'}
        accessibilityElementsHidden={page() !== 'stage'}
      >
        {props.children}
      </View>
      <If when={page() === 'tasks'}>
        {header(
          <HeaderActionButton
            label={tr('New task')}
            icon="plus"
            disabled={!work.canNewTask()}
            onPress={work.newTask}
          />,
        )}
        <BakaTaskBoard
          work={work}
          visible={() => (props.visible?.() ?? true) && work.panel.current() === 'tasks'}
        />
      </If>
      <If when={page() === 'discovery'}>{props.discovery(header)}</If>
      <If when={page() === 'details'}>
        {header()}
        {props.details()}
      </If>
      <If when={!props.fullscreen}>
        <View
          style={{
            position: 'absolute',
            top: 0,
            start: 4,
            height: PANEL_HEADER_HEIGHT,
            flexDirection: 'row',
            alignItems: 'center',
          }}
        >
          <Each of={pages} key={(id) => id}>
            {(id) => {
              const item = destinations[id()];
              const selected = () => page() === id();
              const tabIconColor = () => {
                const t = theme();
                const bg = t.surfaces.panel.background;
                return resolveReadableToneAcross(
                  selected() ? t.colors.text : t.colors.muted,
                  [
                    bg,
                    resolveOpaqueLayer(t.states.hover, bg),
                    resolveOpaqueLayer(t.states.press, bg),
                  ],
                  { dark: t.dark, highContrast: t.highContrast },
                );
              };
              const hasTaskCount = () => id() === 'tasks' && count() > 0;
              return (
                <View
                  role="tab"
                  focusable
                  testID={'baka-panel-' + id()}
                  accessibilityLabel={item.label()}
                  accessibilityState={{ selected: selected() }}
                  tooltip={
                    <Tooltip
                      content={
                        id() === 'stage'
                          ? shortcutLabel(item.label(), stageShortcut)
                          : hasTaskCount()
                            ? `${item.label()} (${count()})`
                            : item.label()
                      }
                      placement="bottom"
                    />
                  }
                  onPress={() => panel.select(id())}
                  hoverStyle={{ backgroundColor: theme().states.hover }}
                  activeStyle={{ backgroundColor: theme().states.press }}
                  focusStyle={resolveFocusRingStyle(theme())}
                  style={{
                    width: COMPACT_HEADER_BUTTON_SIZE,
                    height: COMPACT_HEADER_BUTTON_SIZE,
                    alignItems: 'center',
                    justifyContent: 'center',
                    borderRadius: resolveThemeNominalRadius(theme(), COMPACT_HEADER_BUTTON_RADIUS),
                    backgroundColor: selected() ? theme().states.hover : 'transparent',
                  }}
                >
                  <If
                    when={hasTaskCount()}
                    else={<Icon name={item.icon} color={tabIconColor()} size={16} />}
                  >
                    {(() => {
                      const badgeFontSize = () => theme().typography.fontSizes.small;
                      const badgeLineHeight = () =>
                        proportionalLineHeight(badgeFontSize(), theme().terminal);
                      const badgeHeight = () => Math.max(18, badgeLineHeight());
                      const badgeColors = () => resolveOnSolidColor(theme().colors.accent, theme());
                      return (
                        <View
                          style={{
                            backgroundColor: badgeColors().fill,
                            borderRadius: theme().terminal
                              ? 0
                              : resolveThemeCornerRadius(theme(), {
                                  kind: 'capsule',
                                  height: badgeHeight(),
                                }),
                            minWidth: 20,
                            maxWidth: COMPACT_HEADER_BUTTON_SIZE - 2,
                            minHeight: badgeHeight(),
                            paddingHorizontal: 3,
                            alignItems: 'center',
                            justifyContent: 'center',
                            pointerEvents: 'none',
                          }}
                        >
                          <Text
                            style={{
                              fontSize: badgeFontSize(),
                              lineHeight: badgeLineHeight(),
                              color: badgeColors().foreground,
                              fontVariant: ['tabular-nums'],
                              numberOfLines: 1,
                            }}
                          >
                            {count() > 99 ? '99+' : String(count())}
                          </Text>
                        </View>
                      );
                    })()}
                  </If>
                  <If when={id() === 'discovery' && props.newDiscovery}>
                    <View
                      style={{
                        position: 'absolute',
                        top: 2,
                        end: 2,
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: theme().colors.accent,
                        pointerEvents: 'none',
                      }}
                    />
                  </If>
                </View>
              );
            }}
          </Each>
          <View
            testID="baka-panel-header-divider"
            style={{
              width: 1,
              height: 14,
              backgroundColor: theme().colors.lineSoft,
              marginHorizontal: COMPACT_HEADER_DIVIDER_GAP,
              flexShrink: 0,
            }}
          />
        </View>
        <If when={!props.docked}>
          <View
            style={{
              position: 'absolute',
              top: (PANEL_HEADER_HEIGHT - COMPACT_HEADER_BUTTON_SIZE) / 2,
              end: 4,
            }}
          >
            <HeaderActionButton label={tr('Close')} icon="close" onPress={panel.close} />
          </View>
        </If>
      </If>
    </View>
  );
}
