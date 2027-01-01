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

import { type JSX, type TouchProps, computed, effect, signal, Image, Text, View } from 'nsh';
import { Tree, type TreeEntry, type TreeItem } from 'nsh/base';
import {
  DisclosureChevron,
  FONT_SIZES,
  resolveFloatingSurfaceStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { FileActions } from './fileActions';
import { FileMenuItems } from './FileActionMenu';
import { ContextMenu } from './Workbench';
import { fileIcon } from './pierreIcons.js';
import { Icon } from './Icon';

export interface FileDrag {
  enabled(): boolean;
  handlers(entry: TreeEntry): TouchProps;
}

export function NativeFileTree(props: {
  label: string;
  items: TreeItem[];
  expanded: string[];
  setExpanded(ids: string[]): void;
  open(id: string): void;
  demand?(id: string): void;
  detail?(id: string): JSX.Element;
  actions?(entry: TreeEntry): FileActions;
  dragFile?: FileDrag;
  selected?: string;
}) {
  const theme = () => useResolvedTheme();
  const open = computed(() => new Set(props.expanded));
  const selected = signal<string | null>(null);
  effect(() => selected.set(props.selected ?? null));
  const secondaryTone = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors.secondary,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.selected, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const mutedTone = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors.muted,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.selected, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <Tree
      accessibilityLabel={props.label}
      items={props.items}
      expanded={props.expanded}
      selected={selected()}
      onSelectedChange={({ selected: id }) => selected.set(id)}
      onExpandedChange={({ expanded }) => props.setExpanded(expanded)}
      singleClickAction
      onAction={({ id }) => props.open(id)}
      style={{ flex: 1, minHeight: 0 }}
      listStyle={{ padding: 4 }}
      itemClass={`group rounded-md hover:bg-[${theme().states.hover}] selected:bg-[${theme().states.selected}] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[${theme().states.focusRing}]`}
      itemStyle={{ height: 28 }}
      renderItem={(entry) => {
        const more = entry.id.startsWith('more:');
        const placeholder = more || entry.id.startsWith('status:');
        const image = !entry.folder && !placeholder ? fileIcon(entry.label) : undefined;
        const drag = !entry.folder && !entry.disabled && !placeholder ? props.dragFile : undefined;
        const handlers = drag?.handlers(entry);
        const row = (
          <View
            {...handlers}
            onLayout={more ? () => props.demand?.(entry.id) : undefined}
            style={{
              height: 28,
              cursor: drag?.enabled() ? 'grab' : undefined,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
              paddingLeft: 4 + 12 * entry.depth,
              paddingRight: 6,
            }}
          >
            <View style={{ width: 11 }}>
              {entry.folder ? <DisclosureChevron open={open().has(entry.id)} size={11} /> : null}
            </View>
            {entry.folder ? (
              <Icon name="folder" color={secondaryTone()} size={15} />
            ) : placeholder ? null : theme().terminal ? (
              <Icon name="file" color={secondaryTone()} size={15} />
            ) : (
              <Image
                accessibilityElementsHidden
                src={image}
                style={{ height: 15, width: 15, flexShrink: 0, tintColor: secondaryTone() }}
              />
            )}
            <Text
              style={[
                {
                  flex: 1,
                  minWidth: 0,
                  fontSize: FONT_SIZES.secondary,
                  color: entry.disabled ? mutedTone() : theme().colors.text,
                },
                { numberOfLines: 1 },
              ]}
            >
              {entry.label}
            </Text>
            {props.detail?.(entry.id)}
          </View>
        );
        const actions = props.actions?.(entry);
        if (!actions?.reveal && !actions?.openInDefaultApp) return row;
        return (
          <ContextMenu
            trigger={row}
            offset={4}
            margin={8}
            popupStyle={resolveFloatingSurfaceStyle(theme())}
          >
            <FileMenuItems actions={actions} />
          </ContextMenu>
        );
      }}
    />
  );
}
