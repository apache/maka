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

import { computed, Scroll, Text, token, View } from 'nsh';
import type { MenuItem } from 'nsh/desktop';
import { Sheet } from 'nsh/base';
import { formatCount, tr } from '../../locale';
import { checkoutLabel, type createChatProjects, projectName } from '../../state/chatProjects';
import { selectedScopeRootId } from '../../state/hostPool';
import {
  canLoadMoreSessions,
  hasMoreSessions,
  loadMoreSessions,
  loadingMoreSessions,
  scopedCatalogPartial,
  scopedSessionLoad,
  showingArchivedSessions,
} from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Button, glassSurfaceStyle, GroupRow, Icon, InsetGroup } from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';

type Projects = ReturnType<typeof createChatProjects>;

export function projectMenu(projects: Projects): MenuItem[] {
  const { selected, shortcuts, scope, archived } = projects.menu();
  const inScope = () => selectedScopeRootId() === scope && showingArchivedSessions() === archived;
  const showCurrent = selected && !shortcuts.some((group) => group.key === selected.key);
  return [
    {
      label: tr('All projects'),
      symbol: 'tray.full',
      checked: !projects.selectionKey(),
      onSelect: () => {
        if (inScope()) projects.choose(null);
      },
    },
    {
      label: tr('Group by project'),
      symbol: 'rectangle.3.group',
      checked: projects.grouped(),
      onSelect: () => {
        if (inScope()) projects.choose('grouped');
      },
    },
    ...(showCurrent
      ? [{ label: selected.name, checked: true, disabled: true, symbol: 'folder' }]
      : []),
    ...shortcuts.map(({ key, checkout, label }) => ({
      label,
      symbol: 'folder',
      checked: selected?.key === key,
      onSelect: () => {
        if (inScope()) projects.chooseShortcut(key, checkout);
      },
    })),
    { type: 'separator' },
    {
      label: tr('Browse projects…'),
      symbol: 'magnifyingglass',
      onSelect: () => {
        if (inScope()) projects.open.set(true);
      },
    },
  ];
}

export function ProjectFilter(props: { projects: Projects }) {
  const projects = props.projects;
  const label = () => (projects.grouped() ? tr('Group by project') : projects.selected()?.name);
  const partial = computed(() => scopedCatalogPartial() || hasMoreSessions());
  const loading = () => loadingMoreSessions() || scopedSessionLoad().loading;
  const layout = sheetInsets();
  const close = () => projects.open.set(false);
  return (
    <View>
      <If when={label()}>
        {(name) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              marginHorizontal: spacing.pageX,
              marginBottom: 12,
              ...glassSurfaceStyle(spacing.pillRadius),
              overflow: 'hidden',
            }}
          >
            <Button
              accessibilityLabel={tr('Projects')}
              accessibilityValue={{ text: name() }}
              onPress={() => projects.open.set(true)}
              activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
              style={{
                flex: 1,
                minHeight: spacing.rowMinHeight,
                paddingHorizontal: spacing.pageX,
                flexDirection: 'row',
                gap: 8,
                alignItems: 'center',
              }}
            >
              <Icon name="folder" color={token('glass-accent')} size={18} />
              <Text
                style={{
                  ...type.bodyMedium,
                  flexShrink: 1,
                  color: token('glass-foreground'),
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {name()}
              </Text>
              <Icon name="chevronDown" color={token('glass-muted')} size={14} />
            </Button>
            <Button
              accessibilityLabel={tr('Clear project filter')}
              onPress={() => projects.choose(null)}
              activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
              style={{
                width: spacing.rowMinHeight,
                height: spacing.rowMinHeight,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="close" color={token('glass-muted')} size={16} />
            </Button>
          </View>
        )}
      </If>
      <Sheet
        open={projects.open()}
        accessibilityLabel={tr('Projects')}
        detents={['large']}
        onOpenChange={({ open }) => projects.open.set(open)}
        backdropStyle={{ backgroundColor: token('scrim') }}
        popupStyle={{
          ...layout.extraGutters(),
          backgroundColor: token('grouped-bg'),
          borderTopLeftRadius: spacing.panelRadius,
          borderTopRightRadius: spacing.panelRadius,
          borderCurve: 'continuous',
          paddingTop: 4,
        }}
      >
        <SheetHeader title={tr('Projects')} action={tr('Cancel')} onPress={close} />
        <Scroll
          style={{ flex: 1, minHeight: 0 }}
          contentStyle={{ paddingBottom: layout.bottomPadding() }}
        >
          <InsetGroup elevated>
            <GroupRow
              title={tr('All projects')}
              selected={!projects.selectionKey()}
              leading={<Icon name="chat" size={18} color={token('muted-foreground')} />}
              trailing={
                !projects.selectionKey() ? (
                  <Icon name="check" color={token('primary')} size={18} />
                ) : undefined
              }
              onPress={() => projects.choose(null)}
              divider
            />
            <GroupRow
              title={tr('Group by project')}
              selected={projects.grouped()}
              leading={<Icon name="folder" size={18} color={token('muted-foreground')} />}
              trailing={
                projects.grouped() ? (
                  <Icon name="check" color={token('primary')} size={18} />
                ) : undefined
              }
              onPress={() => projects.choose('grouped')}
              divider={projects.groups().length > 0}
            />
            <Each of={projects.groups()} key={(group) => group.key}>
              {(group, index) => (
                <GroupRow
                  title={projectName(group())}
                  subtitle={group().checkouts.map(checkoutLabel).join('\n')}
                  value={partial() ? undefined : formatCount(group().sessions.length)}
                  leading={<Icon name="folder" size={18} color={token('muted-foreground')} />}
                  selected={projects.selected()?.key === group().key}
                  trailing={
                    projects.selected()?.key === group().key ? (
                      <Icon name="check" color={token('primary')} size={18} />
                    ) : undefined
                  }
                  onPress={() => projects.choose(group())}
                  divider={index() < projects.groups().length - 1}
                />
              )}
            </Each>
          </InsetGroup>
          <If
            when={
              loading() ||
              (!partial() && !scopedSessionLoad().failed && projects.groups().length === 0)
            }
          >
            <Text
              style={{ ...type.footnote, color: token('muted-foreground'), textAlign: 'center' }}
            >
              {loading() ? tr('Loading…') : tr('No projects')}
            </Text>
          </If>
          <If when={canLoadMoreSessions()}>
            <ActionButton
              variant="quiet"
              title={tr('Load more chats')}
              onPress={() => void loadMoreSessions()}
            />
          </If>
        </Scroll>
      </Sheet>
    </View>
  );
}
