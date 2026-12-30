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
import { computed, type JSX, Text, View } from 'nsh';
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
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import {
  Button,
  C,
  lineWidth,
  PanelToggle,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  shortcut,
  sidebarLabelStyle,
  singleLineText,
  stateLayer,
  textTooltip,
} from './ui';

const destinations = {
  tasks: { icon: 'queue', label: () => tr('Tasks') },
  discovery: { icon: 'activity', label: () => tr('Proactive discovery') },
  stage: { icon: 'app', label: () => tr('Stage') },
  details: { icon: 'inspector', label: () => tr('Details') },
} as const;
const pages = Object.keys(destinations) as BakaDestination[];

export function BakaPanelToggle(props: { work: BakaWorkbench; newDiscovery: boolean }) {
  const { panel } = props.work;
  const waiting = computed(() => props.work.items().some((item) => item.bucket === 'needs_you'));
  return (
    <PanelToggle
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
    return (
      <Button
        pressScale="icon"
        accessibilityLabel={actionProps.label}
        tooltip={textTooltip(() => actionProps.label, 'bottom')}
        disabled={actionProps.disabled}
        onPress={actionProps.onPress}
        style={{
          width: COMPACT_HEADER_BUTTON_SIZE,
          height: COMPACT_HEADER_BUTTON_SIZE,
          alignItems: 'center',
          justifyContent: 'center',
          borderRadius: radius(COMPACT_HEADER_BUTTON_RADIUS),
          flexShrink: 0,
        }}
      >
        <Icon name={actionProps.icon} size={16} color={C.secondary} />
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
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
        ...compactPanelInsets(props.docked),
        gap: 4,
      }}
    >
      <Text
        style={{ ...sidebarLabelStyle, ...singleLineText, flex: 1, minWidth: 0, color: C.text }}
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
              return (
                <View
                  role="tab"
                  focusable
                  testID={'baka-panel-' + id()}
                  accessibilityLabel={item.label()}
                  accessibilityState={{ selected: selected() }}
                  tooltip={textTooltip(
                    () => (id() === 'stage' ? shortcut(item.label(), stageShortcut) : item.label()),
                    'bottom',
                  )}
                  onPress={() => panel.select(id())}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                  style={{
                    width: COMPACT_HEADER_BUTTON_SIZE,
                    height: COMPACT_HEADER_BUTTON_SIZE,
                    alignItems: 'center',
                    justifyContent: 'center',
                    borderRadius: radius(COMPACT_HEADER_BUTTON_RADIUS),
                    backgroundColor: selected() ? stateLayer('hover') : 'transparent',
                  }}
                >
                  <Icon name={item.icon} color={selected() ? C.text : C.muted} size={16} />
                  <If when={id() === 'tasks' && count() > 0}>
                    <View
                      style={{
                        position: 'absolute',
                        top: -2,
                        end: -2,
                        backgroundColor: C.accent,
                        borderRadius: 7,
                        minWidth: 13,
                        height: 13,
                        paddingHorizontal: 2,
                        alignItems: 'center',
                        pointerEvents: 'none',
                      }}
                    >
                      <Text style={{ fontSize: 10, lineHeight: 13, color: C.onAccent }}>
                        {count() > 99 ? '99+' : String(count())}
                      </Text>
                    </View>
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
                        backgroundColor: C.accent,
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
              backgroundColor: C.lineSoft,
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
