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

import { inputAction, List, signal, Text, View, windowSize } from 'nsh';
import {
  Button,
  lookRadius,
  PILL,
  Popover,
  proportionalLineHeight,
  resolveThemeCornerRadius,
  UiIcon,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import {
  settingsControlActiveStyle,
  settingsControlHoverStyle,
  settingsControlSurfaceStyle,
  SettingsRow,
} from './SettingsPage';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { ChoiceIndicator } from './ChoiceIndicator';
import { tr } from './locale';
import { rootUiTitle, type RootUiSettingsOwner } from './rootUiSettingsState';

export function RootUiSettings(props: { owner: RootUiSettingsOwner }) {
  const owner = props.owner;
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const open = signal(false);
  const title = () => {
    const choice = owner.current();
    return choice ? rootUiTitle(choice) : tr('Choose interface');
  };
  const captionStyle = () => {
    const size = theme().typography.fontSizes.secondary;
    return {
      fontSize: size,
      lineHeight: proportionalLineHeight(size, theme().terminal),
    };
  };
  const detailStyle = () => {
    const size = theme().typography.fontSizes.small;
    return {
      fontSize: size,
      lineHeight: proportionalLineHeight(size, theme().terminal),
    };
  };
  const floatingRadius = () =>
    theme().terminal ? 0 : resolveThemeCornerRadius(theme(), { kind: 'floating' });
  const rowRadius = () =>
    theme().terminal
      ? 0
      : resolveThemeCornerRadius(theme(), {
          kind: 'concentric',
          outer: floatingRadius(),
          inset: 8,
        });
  return (
    <SettingsRow
      label={tr('Interface')}
      description={
        owner.notice() ||
        (owner.pending().length > 0 ? tr('Checking whether the interface changed…') : undefined)
      }
      status={owner.error() || undefined}
      trailing={
        <Popover
          open={open()}
          onOpenChange={({ open: value }) => {
            if (value) owner.query.set('');
            open.set(value);
          }}
          placement="bottom"
          align="start"
          offset={8}
          margin={8}
          popupStyle={{
            width: 420,
            maxHeight: Math.min(360, Math.max(0, windowSize().height - 16)),
            gap: 8,
          }}
          trigger={
            <Button
              emphasis="default"
              surface="group"
              accessibilityLabel={tr('Choose interface')}
              disabled={owner.disabled()}
              style={{
                ...settingsControlSurfaceStyle(),
                minHeight: theme().terminal ? 16 : 28,
                ...(theme().terminal ? {} : { height: 28 }),
                paddingLeft: theme().terminal ? 0 : 10,
                paddingRight: theme().terminal ? 0 : 8,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                flexDirection: 'row',
                gap: 6,
                alignItems: 'center',
              }}
              hoverStyle={settingsControlHoverStyle()}
              activeStyle={settingsControlActiveStyle()}
            >
              <Text style={{ ...captionStyle(), color: theme().surfaces.group.foregrounds.text }}>
                {title()}
              </Text>
              <UiIcon
                name="down"
                color={() => theme().surfaces.group.foregrounds.muted}
                size={14}
              />
            </Button>
          }
        >
          <If when={open()}>
            <Input
              accessibilityLabel={tr('Search interfaces')}
              autoFocus={!shared.isTouchIdiom()}
              value={owner.query()}
              onChange={({ value }) => owner.query.set(value)}
              placeholder={tr('Search interfaces…')}
              style={{
                fontSize: shared.isTouchIdiom()
                  ? 16
                  : theme().terminal
                    ? theme().typography.fontSizes.body
                    : theme().typography.fontSizes.secondary,
                lineHeight: theme().terminal
                  ? 16
                  : shared.isTouchIdiom()
                    ? 22
                    : proportionalLineHeight(theme().typography.fontSizes.secondary, false),
                color: theme().colors.text,
                placeholderColor: theme().surfaces.inline.foregrounds.muted,
                backgroundColor: theme().colors.background,
                height: theme().terminal ? 16 : shared.isTouchIdiom() ? 36 : 30,
                paddingHorizontal: theme().terminal ? 0 : 10,
                borderRadius: rowRadius(),
              }}
            />
            <List
              each={owner.filtered()}
              keyExtractor={(choice) => choice.key}
              estimatedItemSize={56}
              style={{
                height: Math.max(1, owner.filtered().length) * 56,
                minHeight: 0,
                flexShrink: 1,
              }}
              empty={
                <Text
                  style={{ ...captionStyle(), color: theme().surfaces.floating.foregrounds.muted }}
                >
                  {tr('No matching interfaces.')}
                </Text>
              }
            >
              {(choice) => (
                <Button
                  emphasis="quiet"
                  surface="panel"
                  fullWidth
                  hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                  activeStyle={{ backgroundColor: theme().surfaces.floating.states.press }}
                  accessibilityLabel={tr('Use interface {name}', { name: rootUiTitle(choice()) })}
                  selected={owner.selected(choice())}
                  disabled={owner.disabled()}
                  onPress={inputAction((request) => {
                    open.set(false);
                    return owner.choose(request);
                  }, owner.action(choice()))}
                  style={{
                    height: 56,
                    paddingHorizontal: theme().terminal ? 0 : 8,
                    paddingVertical: theme().terminal ? 0 : 4,
                    borderRadius: rowRadius(),
                    flexDirection: 'row',
                    gap: 8,
                    alignItems: 'center',
                  }}
                  selectedStyle={{
                    backgroundColor: theme().surfaces.floating.states.selected,
                  }}
                >
                  <ChoiceIndicator
                    kind="radio"
                    checked={owner.selected(choice())}
                    disabled={owner.disabled()}
                  />
                  <View style={{ flex: 1, minWidth: 0, gap: 4, pointerEvents: 'none' }}>
                    <Text
                      style={{
                        ...captionStyle(),
                        color: theme().surfaces.floating.foregrounds.text,
                      }}
                    >
                      {rootUiTitle(choice())}
                    </Text>
                    <Text
                      style={{
                        ...detailStyle(),
                        color: theme().surfaces.floating.foregrounds.muted,
                      }}
                    >
                      {choice().instance.package.id}
                    </Text>
                  </View>
                </Button>
              )}
            </List>
          </If>
        </Popover>
      }
    />
  );
}
