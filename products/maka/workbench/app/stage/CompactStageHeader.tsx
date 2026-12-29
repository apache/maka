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

import { inputAction, keymap, platform, Scroll, signal, Text, View, type ViewRef } from 'nsh';
import { Menu, MenuItem, Popover } from 'nsh/base';
import { compactPanelInsets, inlineTitleBar, PANEL_HEADER_HEIGHT, windowDrag } from '../chrome';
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
  IconButton,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  radius,
  singleLineText,
  textTooltip,
} from '../ui';
import type { Resources, ResourceTab, StageSectionTab } from './resources';

export function CompactStageHeader(props: {
  resources: Resources;
  docked: boolean;
  attachFirstControl(node: ViewRef): void;
  sectionMeta(section: StageSectionTab): { icon: IconName; label: string };
  tabDisplayTitle(tab: ResourceTab): string;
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
  const title = () => {
    const active = resources.active();
    if (typeof active === 'number') {
      const tab = resources.activeTab();
      return tab ? props.tabDisplayTitle(tab) : '';
    }
    const current = shell();
    return current
      ? shellTitle(current.activeRef, model.shellTabs().indexOf(current))
      : props.sectionMeta(active).label;
  };

  function Position(props: {
    title: string;
    icon: IconName;
    selected: boolean;
    disabled?: boolean;
    quickTerminal?: boolean;
    tooltip?: string;
    select(): void;
    close(): void;
  }) {
    return (
      <View style={{ flexDirection: 'row', alignItems: 'center' }}>
        <Button
          accessibilityLabel={props.title}
          tooltip={textTooltip(() => props.tooltip ?? props.title)}
          selected={props.selected}
          disabled={props.disabled}
          onPress={() => {
            open.set(false);
            props.select();
          }}
          style={{ ...menuRowStyle(), flex: 1, minWidth: 0 }}
        >
          <Icon
            name={props.selected ? 'check' : props.icon}
            size={14}
            color={props.selected ? C.accentText : C.secondary}
          />
          <Text
            style={[{ ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 }, singleLineText]}
          >
            {props.title}
          </Text>
          <If when={props.quickTerminal}>
            <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{keymap.label('ctrl+`')}</Text>
          </If>
        </Button>
        <IconButton
          compact
          icon="close"
          label={tr('Close {name}', { name: props.title })}
          disabled={props.disabled}
          onPress={() => {
            open.set(false);
            props.close();
          }}
        />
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
      desktop={props.docked && inlineTitleBar ? windowDrag : undefined}
      style={{
        height: PANEL_HEADER_HEIGHT,
        flexShrink: 0,
        ...compactPanelInsets(props.docked),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 2,
      }}
    >
      <Popover
        open={open()}
        onOpenChange={(event) => open.set(event.open)}
        align="end"
        offset={4}
        margin={8}
        {...dropdownMotionProps('bottom', 'end')}
        style={{ flex: 1, minWidth: 0 }}
        popupStyle={{ ...floatingStyle(), width: 264 }}
        trigger={
          <Button
            ref={props.attachFirstControl}
            accessibilityLabel={title()}
            tooltip={textTooltip(title, 'bottom')}
            style={{
              height: 26,
              minWidth: 0,
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 5,
              borderRadius: radius(7),
              gap: 3,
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
              {title()}
            </Text>
            <Icon name="down" size={13} color={C.secondary} />
          </Button>
        }
      >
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
            {(tab) => (
              <Position
                title={props.tabDisplayTitle(tab())}
                icon={props.tabIcon(tab())}
                tooltip={tab().title}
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
            )}
          </Each>
        </Scroll>
      </Popover>
      <IconButton
        compact
        icon="plus"
        label={tr('New tab')}
        onPress={inputAction(resources.openLaunchpad, { sessionId })}
      />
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
              width: 24,
              height: 24,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: radius(7),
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
