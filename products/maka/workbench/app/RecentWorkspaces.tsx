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

import { platform, Text, View, windowSize } from 'nsh';
import { Select } from 'nsh/base';
import { useToolbarCompact } from './composerToolbar';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  C,
  captionTextStyle,
  composerIconSlot,
  composerToolbarChevronSize,
  composerToolbarControlStyle,
  composerToolbarIconSize,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  isTouchIdiom,
  menuRowStyle,
  quietFocusStyle,
  radius,
  singleLineText,
  stateLayer,
  textTooltip,
} from './ui';

export type RecentWorkspace = { path: string };
const parts = (path: string) => path.split(/[\\/]/).filter(Boolean);
const name = (path: string) => parts(path).at(-1) ?? path;

export function RecentWorkspaces(props: {
  path(): string;
  recent(): RecentWorkspace[];
  open(): boolean;
  changed(open: boolean): void;
  choose(workspace: RecentWorkspace): void;
  browse(): void;
  disabled(): boolean;
}) {
  // Folders that share a name also show their parent's.
  const parent = (path: string) =>
    props.recent().filter((item) => name(item.path) === name(path)).length > 1
      ? (parts(path).at(-2) ?? '')
      : '';
  const iconOnly = () => useToolbarCompact();
  return (
    <Select
      style={{ minWidth: 0, flexShrink: iconOnly() ? 0 : 1, maxWidth: '100%' }}
      accessibilityLabel={tr('Choose composer workspace')}
      disabled={props.disabled()}
      value={props.path() || null}
      items={[
        ...props.recent().map((item) => ({
          value: item.path,
          title: tr('Use folder {path}', { path: item.path }),
        })),
        {
          value: 'browse',
          title: tr('Choose another folder…'),
          ...(props.recent().length ? { group: 'actions' } : {}),
        },
      ]}
      onChange={({ value }) => {
        if (value === 'browse') props.browse();
        else {
          const selected = props.recent().find((item) => item.path === value);
          if (selected) props.choose(selected);
        }
      }}
      open={props.open()}
      onOpenChange={({ open }) => props.changed(open)}
      placement="top"
      align="start"
      offset={8}
      margin={8}
      {...dropdownMotionProps('top', 'start')}
      popupStyle={{
        ...floatingStyle(),
        width: 260,
        maxHeight: Math.min(380, windowSize().height - 32),
      }}
      trigger={
        <View
          tooltip={textTooltip(() => props.path() || tr('Choose workspace'))}
          style={
            iconOnly()
              ? { ...composerIconSlot, borderRadius: radius(8) }
              : {
                  ...composerToolbarControlStyle(),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  maxWidth: '100%',
                  minWidth: 0,
                  flexShrink: 1,
                }
          }
          hoverStyle={{ backgroundColor: stateLayer('hover') }}
          focusVisibleStyle={quietFocusStyle()}
        >
          <Icon
            name="folder"
            size={composerToolbarIconSize}
            color={iconOnly() ? C.muted : C.secondary}
          />
          <If when={!iconOnly()}>
            <Text
              style={[
                {
                  ...captionTextStyle,
                  color: C.secondary,
                  minWidth: 0,
                  flexShrink: 1,
                  textOverflow: 'ellipsis-middle',
                },
                { numberOfLines: 1 },
              ]}
            >
              {props.path() ? name(props.path()) : tr('Choose workspace')}
            </Text>
          </If>
          <If when={!iconOnly()}>
            <Icon name="down" size={composerToolbarChevronSize} color={C.muted} />
          </If>
        </View>
      }
      itemStyle={{ padding: 0 }}
      itemClass={`rounded-lg focus:bg-[${stateLayer('hover')}]`}
      renderGroup={() => (
        <View
          style={{
            height: 1,
            backgroundColor: C.lineSoft,
            marginVertical: 4,
            marginHorizontal: 6,
          }}
        />
      )}
      renderItem={(item) => {
        const isBrowse = item.value === 'browse';
        const isSelected = () => !isBrowse && item.value === props.path();
        return (
          <View
            tooltip={isBrowse ? undefined : textTooltip(() => item.value)}
            style={{
              ...menuRowStyle(),
              minHeight: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 36 : 30,
              paddingVertical: platform.idiom === 'terminal' ? 0 : 4,
              borderRadius: radius(8),
            }}
          >
            <Icon
              name={isBrowse ? 'plus' : 'folder'}
              size={14}
              color={isSelected() ? C.accentText : isBrowse ? C.muted : C.secondary}
            />
            <View
              style={{
                flex: 1,
                minWidth: 0,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Text
                style={[
                  {
                    fontSize: isBrowse ? fontSizes.small : fontSizes.secondary,
                    lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                    fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                    color: isBrowse ? C.secondary : C.text,
                    flex: 1,
                    minWidth: 0,
                  },
                  singleLineText,
                ]}
              >
                {isBrowse ? item.title : name(item.value)}
              </Text>
              <If when={!isBrowse && parent(item.value)}>
                <Text
                  style={[
                    {
                      fontSize: fontSizes.caption,
                      lineHeight: 16,
                      color: C.muted,
                      flexShrink: 1,
                      maxWidth: '42%',
                    },
                    singleLineText,
                  ]}
                >
                  {parent(item.value)}
                </Text>
              </If>
            </View>
            <View style={{ width: 16, alignItems: 'center', justifyContent: 'center' }}>
              <If when={isSelected()}>
                <Icon name="check" size={14} color={C.accentText} />
              </If>
            </View>
          </View>
        );
      }}
    />
  );
}
