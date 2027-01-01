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
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  dropdownMotionConfig,
  resolveComposerIconSlotStyle,
  resolveComposerToolbarControlStyle,
  resolveComposerToolbarMetrics,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { useToolbarCompact } from './composerToolbar';
import { Icon } from './Icon';
import { tr } from './locale';

export type RecentWorkspace = { path: string };
const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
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
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  // Folders that share a name also show their parent's.
  const parent = (path: string) =>
    props.recent().filter((item) => name(item.path) === name(path)).length > 1
      ? (parts(path).at(-2) ?? '')
      : '';
  const iconOnly = () => useToolbarCompact();
  const metrics = () => resolveComposerToolbarMetrics(theme(), { touch: isTouch() });
  const dropdown = () => dropdownMotionConfig(theme(), 'top', 'start');
  const triggerTone = (role: 'muted' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.sheet.background;
    return resolveReadableToneAcross(
      t.colors[role],
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const menuTone = (role: 'accentText' | 'muted' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      [bg, resolveOpaqueLayer(t.surfaces.floating.states.hover, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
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
      popupStartingStyle={dropdown().popupStartingStyle}
      popupEndingStyle={dropdown().popupEndingStyle}
      popupStyle={{
        ...resolveFloatingSurfaceStyle(theme()),
        ...dropdown().popupTransitionStyle,
        width: 260,
        maxHeight: Math.min(380, windowSize().height - 32),
      }}
      trigger={
        <View
          tooltip={<Tooltip content={props.path() || tr('Choose workspace')} />}
          style={
            iconOnly()
              ? {
                  ...resolveComposerIconSlotStyle(theme(), { touch: isTouch() }),
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                }
              : {
                  ...resolveComposerToolbarControlStyle(theme(), { touch: isTouch() }),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  maxWidth: '100%',
                  minWidth: 0,
                  flexShrink: 1,
                }
          }
          hoverStyle={{ backgroundColor: theme().states.hover }}
          focusVisibleStyle={resolveFocusRingStyle(theme())}
        >
          <Icon
            name="folder"
            size={metrics().iconSize}
            color={iconOnly() ? triggerTone('muted') : triggerTone('secondary')}
          />
          <If when={!iconOnly()}>
            <Text
              style={[
                {
                  ...resolveSecondaryTextStyle(theme()),
                  color: triggerTone('secondary'),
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
            <Icon name="down" size={metrics().chevronSize} color={triggerTone('muted')} />
          </If>
        </View>
      }
      itemStyle={{ padding: 0 }}
      itemClass={
        theme().terminal
          ? undefined
          : `rounded-lg focus:bg-[${theme().surfaces.floating.states.hover}]`
      }
      renderGroup={() => <View style={resolveMenuSeparatorStyle(theme())} />}
      renderItem={(item) => {
        const isBrowse = item.value === 'browse';
        const isSelected = () => !isBrowse && item.value === props.path();
        return (
          <View
            tooltip={isBrowse ? undefined : <Tooltip content={item.value} />}
            style={{
              ...resolveMenuRowStyle(theme()),
              minHeight: theme().terminal ? 16 : isTouch() ? 36 : 30,
              paddingVertical: theme().terminal ? 0 : 4,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
            }}
          >
            <Icon
              name={isBrowse ? 'plus' : 'folder'}
              size={14}
              color={
                isSelected()
                  ? menuTone('accentText')
                  : isBrowse
                    ? menuTone('muted')
                    : menuTone('secondary')
              }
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
                    fontSize: isBrowse ? FONT_SIZES.small : FONT_SIZES.secondary,
                    lineHeight: theme().terminal ? 16 : 18,
                    fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    color: isBrowse
                      ? menuTone('secondary')
                      : theme().surfaces.floating.foregrounds.text,
                    flex: 1,
                    minWidth: 0,
                  },
                  SINGLE_LINE_TEXT,
                ]}
              >
                {isBrowse ? item.title : name(item.value)}
              </Text>
              <If when={!isBrowse && parent(item.value)}>
                <Text
                  style={[
                    {
                      fontSize: FONT_SIZES.caption,
                      lineHeight: 16,
                      color: menuTone('muted'),
                      flexShrink: 1,
                      maxWidth: '42%',
                    },
                    SINGLE_LINE_TEXT,
                  ]}
                >
                  {parent(item.value)}
                </Text>
              </If>
            </View>
            <View style={{ width: 16, alignItems: 'center', justifyContent: 'center' }}>
              <If when={isSelected()}>
                <Icon name="check" size={14} color={menuTone('accentText')} />
              </If>
            </View>
          </View>
        );
      }}
    />
  );
}
