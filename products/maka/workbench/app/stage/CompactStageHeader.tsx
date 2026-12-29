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
  effect,
  inputAction,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type ViewRef,
} from 'nsh';
import { Menu, MenuItem, Popover } from 'nsh/base';
import {
  COMPACT_HEADER_BUTTON_RADIUS,
  COMPACT_HEADER_BUTTON_SIZE,
  compactPanelInsets,
  inlineTitleBar,
  PANEL_HEADER_HEIGHT,
  windowDrag,
} from '../chrome';
import { Icon, type IconName } from '../Icon';
import { tr } from '../locale';
import { cannotStartTerminal, shellLabel } from '../Terminals';
import { terminalShortcut } from '../terminalLayout';
import {
  Button,
  C,
  captionTextStyle,
  dropdownMotionProps,
  floatingStyle,
  lineWidth,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  singleLineText,
  textTooltip,
} from '../ui';
import type { Resources, ResourceTab, StageSectionTab } from './resources';

export type StageTabDisplay = {
  text: string;
  badge: string | null;
  full: string;
};

export function CompactStageHeader(props: {
  resources: Resources;
  docked: boolean;
  attachFirstControl(node: ViewRef): void;
  sectionMeta(section: StageSectionTab): { icon: IconName; label: string };
  tabDisplayParts(tab: ResourceTab): StageTabDisplay;
  tabIcon(tab: ResourceTab): IconName;
}) {
  const resources = props.resources;
  const sessionId = resources.sessionId();
  const model = resources.terminals;
  const open = signal(false);
  const shell = () => (resources.active() === 'terminals' ? model.activeTab() : null);
  const shellTitle = (ref: string, index: number) => {
    const title = shellLabel(model, ref, true).label;
    return model.shellTabs().length > 1 ? `${title} ${index + 1}` : title;
  };
  const titleParts = (): StageTabDisplay => {
    const active = resources.active();
    if (typeof active === 'number') {
      const tab = resources.activeTab();
      return tab ? props.tabDisplayParts(tab) : { text: '', badge: null, full: '' };
    }
    const current = shell();
    const label = current
      ? shellTitle(current.activeRef, model.shellTabs().indexOf(current))
      : props.sectionMeta(active).label;
    return { text: label, badge: null, full: label };
  };
  const itemCount = () => {
    let total = resources.tabs().length;
    for (const section of resources.openSections()) {
      total +=
        section === 'terminals' && model.shellTabs().length > 0 ? model.shellTabs().length : 1;
    }
    return total;
  };
  let previousCount = itemCount();
  effect(() => {
    const count = itemCount();
    const droppedToEmpty = previousCount > 0 && count === 0;
    previousCount = count;
    if (droppedToEmpty && open()) open.set(false);
  });

  function Position(props: {
    title: string;
    badge?: string | null;
    fullTitle?: string;
    icon: IconName;
    selected: boolean;
    disabled?: boolean;
    quickTerminal?: boolean;
    tooltip?: string;
    select(): void;
    close(): void;
  }) {
    const accessibleTitle = () => props.fullTitle ?? props.title;
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          minHeight: 32,
          paddingEnd: 4,
          borderRadius: radius(8),
          ...(props.selected ? selectedRowStyle() : {}),
        }}
        hoverStyle={props.selected ? undefined : menuRowHoverStyle()}
      >
        <Button
          surface="bare"
          accessibilityLabel={accessibleTitle()}
          tooltip={textTooltip(() => props.tooltip ?? accessibleTitle())}
          selected={props.selected}
          disabled={props.disabled}
          onPress={() => {
            open.set(false);
            props.select();
          }}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 32,
            paddingStart: 8,
            paddingEnd: 4,
            paddingVertical: platform.idiom === 'terminal' ? 8 : 6,
            borderRadius: radius(8),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
          }}
          focusVisibleStyle={quietFocusStyle()}
        >
          <View
            style={{
              width: 16,
              height: 16,
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            <Icon name={props.icon} size={14} color={props.selected ? C.text : C.secondary} />
          </View>
          <Text
            style={[{ ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 }, singleLineText]}
          >
            {props.title}
          </Text>
          <If when={Boolean(props.badge)}>
            <Text
              style={{
                ...menuDetailTextStyle,
                fontFamily: 'monospace',
                color: C.muted,
                flexShrink: 0,
              }}
            >
              {props.badge!}
            </Text>
          </If>
          <If when={props.quickTerminal}>
            <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{keymap.label('ctrl+`')}</Text>
          </If>
          <If when={props.selected}>
            <View
              testID="compact-stage-selected-check"
              style={{
                width: 16,
                height: 16,
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
              }}
            >
              <Icon name="check" size={14} color={C.accentText} />
            </View>
          </If>
        </Button>
        <Button
          pressScale="icon"
          accessibilityLabel={tr('Close {name}', { name: accessibleTitle() })}
          tooltip={textTooltip(() => tr('Close {name}', { name: accessibleTitle() }))}
          disabled={props.disabled}
          onPress={props.close}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Icon name="close" size={12} color={C.muted} />
        </Button>
      </View>
    );
  }

  const isMac = platform.os === 'macos';
  function Action(props: { label: string; keys?: string; disabled?: boolean; select(): void }) {
    return (
      <MenuItem
        accessibilityLabel={props.label}
        disabled={props.disabled}
        onSelect={props.select}
        style={menuRowStyle()}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
      >
        <Text style={{ ...captionTextStyle, flex: 1, color: C.text }}>{props.label}</Text>
        <If when={props.keys}>
          <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
            {keymap.label(props.keys!)}
          </Text>
        </If>
      </MenuItem>
    );
  }

  return (
    <View
      testID="compact-stage-header"
      desktop={props.docked && inlineTitleBar ? windowDrag : undefined}
      style={{
        height: PANEL_HEADER_HEIGHT,
        flexShrink: 0,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
        ...compactPanelInsets(props.docked),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
      }}
    >
      <Popover
        open={open()}
        onOpenChange={(event) => open.set(event.open)}
        align="start"
        offset={4}
        margin={8}
        {...dropdownMotionProps('bottom', 'start')}
        style={{ flexShrink: 1, minWidth: 0, maxWidth: 200 }}
        popupStyle={{ ...floatingStyle(), width: 264 }}
        trigger={
          <Button
            ref={props.attachFirstControl}
            testID="compact-stage-switcher"
            accessibilityLabel={titleParts().full}
            tooltip={textTooltip(() => titleParts().full, 'bottom')}
            style={{
              height: COMPACT_HEADER_BUTTON_SIZE,
              minWidth: 0,
              maxWidth: '100%',
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 6,
              borderRadius: radius(COMPACT_HEADER_BUTTON_RADIUS),
              gap: 4,
            }}
          >
            <Text
              style={[
                {
                  ...captionTextStyle,
                  color: C.text,
                  flexShrink: 1,
                  minWidth: 0,
                },
                singleLineText,
              ]}
            >
              {titleParts().text}
            </Text>
            <If when={Boolean(titleParts().badge)}>
              <Text
                style={{
                  ...captionTextStyle,
                  fontFamily: 'monospace',
                  color: C.muted,
                  flexShrink: 0,
                }}
              >
                {titleParts().badge!}
              </Text>
            </If>
            <Icon name="down" size={13} color={C.secondary} />
          </Button>
        }
      >
        <View testID="compact-stage-switcher-popup">
          <If when={itemCount() > 0}>
            <Scroll style={{ maxHeight: 360 }}>
              <Each of={resources.openSections()} key={(section) => section}>
                {(section) => (
                  <If
                    when={section() === 'terminals' && model.shellTabs().length > 0}
                    else={
                      <Position
                        title={props.sectionMeta(section()).label}
                        icon={props.sectionMeta(section()).icon}
                        selected={resources.active() === section()}
                        quickTerminal={section() === 'terminals' && resources.humanOnlyTerminal()}
                        select={inputAction(resources.inventory, {
                          sessionId,
                          kind: section(),
                        })}
                        close={inputAction(resources.closeSection, {
                          sessionId,
                          section: section(),
                        })}
                      />
                    }
                  >
                    <Each of={model.shellTabs()} key={(tab) => tab.id}>
                      {(tab, index) => (
                        <Position
                          title={shellTitle(tab().activeRef, index())}
                          tooltip={shellLabel(model, tab().activeRef).tooltip}
                          icon="terminal"
                          selected={shell()?.id === tab().id}
                          disabled={model.closingAll() || model.closing().has(tab().activeRef)}
                          quickTerminal={
                            resources.humanOnlyTerminal() && model.activeTab()?.id === tab().id
                          }
                          select={() => {
                            model.selectTab(tab().id);
                            if (resources.active() !== 'terminals')
                              resources.inventory({ sessionId, kind: 'terminals' });
                          }}
                          close={() => model.requestCloseTab(tab().id)}
                        />
                      )}
                    </Each>
                  </If>
                )}
              </Each>
              <Each of={resources.tabs()} key={(tab) => tab.instance}>
                {(tab) => {
                  const parts = () => props.tabDisplayParts(tab());
                  return (
                    <Position
                      title={parts().text}
                      badge={parts().badge}
                      fullTitle={parts().full}
                      icon={props.tabIcon(tab())}
                      tooltip={tab().kind === 'image' ? parts().full : tab().title}
                      selected={resources.active() === tab().instance}
                      select={inputAction(resources.select, {
                        sessionId: tab().sessionId,
                        instance: tab().instance,
                      })}
                      close={inputAction(resources.closeTab, {
                        sessionId: tab().sessionId,
                        instance: tab().instance,
                      })}
                    />
                  );
                }}
              </Each>
            </Scroll>
            <View testID="compact-stage-new-tab-separator" style={menuSeparatorStyle()} />
          </If>
          <Button
            accessibilityLabel={tr('New tab…')}
            onPress={() => {
              open.set(false);
              resources.openLaunchpad({ sessionId });
            }}
            style={menuRowStyle()}
            focusVisibleStyle={menuRowHoverStyle()}
          >
            <View
              style={{
                width: 16,
                height: 16,
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
              }}
            >
              <Icon name="plus" size={14} color={C.secondary} />
            </View>
            <Text
              style={[{ ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 }, singleLineText]}
            >
              {tr('New tab…')}
            </Text>
          </Button>
        </View>
      </Popover>
      <View style={{ flex: 1, minWidth: 0 }} />
      <Menu
        align="end"
        offset={4}
        margin={8}
        {...dropdownMotionProps('bottom', 'end')}
        popupStyle={{ ...floatingStyle(), minWidth: 212 }}
        trigger={
          <Button
            accessibilityLabel={tr('More')}
            tooltip={textTooltip(() => tr('More'), 'bottom')}
            style={{
              width: COMPACT_HEADER_BUTTON_SIZE,
              height: COMPACT_HEADER_BUTTON_SIZE,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: radius(COMPACT_HEADER_BUTTON_RADIUS),
            }}
          >
            <Icon name="more" size={16} color={C.secondary} />
          </Button>
        }
      >
        <If when={resources.active() === 'terminals'}>
          <Action
            label={tr('New terminal')}
            keys={terminalShortcut('newTab', isMac)}
            disabled={cannotStartTerminal(model)}
            select={inputAction(model.start, null)}
          />
          <If when={shell()}>
            <Action
              label={tr('Split Right')}
              keys={terminalShortcut('splitRight', isMac)}
              select={() => void model.splitFocused('row')}
            />
            <Action
              label={tr('Split Down')}
              keys={terminalShortcut('splitDown', isMac)}
              select={() => void model.splitFocused('col')}
            />
            <If when={shell()?.root.kind === 'split'}>
              <Action
                label={shell()?.zoomedRef ? tr('Restore Pane') : tr('Zoom Pane')}
                keys={terminalShortcut('toggleZoom', isMac)}
                select={model.toggleZoom}
              />
            </If>
          </If>
          <View style={menuSeparatorStyle()} />
        </If>
        <If when={props.docked}>
          <Action
            label={tr('Enter fullscreen')}
            keys="shift+mod+f"
            select={() => resources.setFullscreen(true)}
          />
        </If>
        <Action
          label={tr('Go back')}
          keys="mod+["
          disabled={!resources.canGoBack()}
          select={resources.goBack}
        />
        <Action
          label={tr('Go forward')}
          keys="mod+]"
          disabled={!resources.canGoForward()}
          select={resources.goForward}
        />
        <View style={menuSeparatorStyle()} />
        <Action
          label={tr('Close workspace preview')}
          select={inputAction(resources.close, {
            sessionId,
            instance: resources.instance(),
          })}
        />
      </Menu>
    </View>
  );
}
