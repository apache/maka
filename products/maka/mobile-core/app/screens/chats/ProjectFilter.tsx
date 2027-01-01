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

import { computed, effect, platform, reduceMotion, signal, Scroll, Text, token, View } from 'nsh';
import type { MenuItem } from 'nsh/desktop';
import { createNavStack, Dialog, NavPage, NavStack, Sheet } from 'nsh/base';
import { catalogPager } from './catalogPager';
import { formatCount, tr } from '../../locale';
import { checkoutLabel, type createChatProjects, projectName } from '../../state/chatProjects';
import {
  hostConnectionProgress,
  hostStatusText,
  hostListStatus,
  scopedHosts,
  selectedScopeRootId,
} from '../../state/hostPool';
import {
  canLoadMoreSessions,
  hostSessionSync,
  loadMoreSessions,
  loadingMoreSessions,
  retryHostSessions,
  scopedCatalogComplete,
  scopedSessionLoad,
  showingArchivedSessions,
} from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  SearchField,
  CatalogSearch,
  Button,
  glassContentPressStyle,
  glassSurfaceStyle,
  GroupRow,
  Icon,
  InsetGroup,
} from '../../ui';
import { HostListNotices } from '../../ui/HostListNotices';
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

export function ProjectFilter(props: {
  projects: Projects;
  pagingScope: () => string;
  unread: () => boolean;
  unreadReady: () => boolean;
  unreadSync: typeof hostSessionSync;
  unreadRetry: (rootId?: string) => void;
}) {
  const projects = props.projects;
  const canPage = () => !props.unread() && canLoadMoreSessions();
  const complete = () => (props.unread() ? props.unreadReady() : scopedCatalogComplete());
  const pager = catalogPager(props.pagingScope, canPage, loadMoreSessions);
  const label = () => (projects.grouped() ? tr('Group by project') : projects.selected()?.name);
  const listStatus = computed(() => hostListStatus(scopedHosts()));
  const query = signal('');
  effect(() => {
    if (!projects.open()) query.set('');
  });
  const groups = computed(() => {
    const text = query().trim().toLowerCase();
    const all = projects.groups();
    if (!text) return all;
    return all.filter(
      (group) =>
        projectName(group).toLowerCase().includes(text) ||
        group.checkouts.some((checkout) => checkoutLabel(checkout).toLowerCase().includes(text)),
    );
  });
  const unreadFailed = () =>
    props.unread() &&
    scopedHosts().some(({ rootId }) => props.unreadSync(rootId).kind === 'failed');
  const statusText = () => {
    if (unreadFailed()) return;
    const reconnecting =
      props.unread() && scopedHosts().find(({ rootId }) => hostConnectionProgress(rootId));
    if (reconnecting) return hostStatusText(reconnecting.rootId);
    if (listStatus() === 'connecting') return tr('Connecting…');
    if (listStatus() === 'offline') return tr('Computer is offline');
    if (
      props.unread() ? !props.unreadReady() : loadingMoreSessions() || scopedSessionLoad().loading
    )
      return tr('Loading…');
    if (query().trim() && !groups().length && (props.unread() || !scopedSessionLoad().failed))
      return complete() ? tr('No matches') : tr('No matches yet');
    if (complete() && projects.groups().length === 0) return tr('No projects');
  };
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
              activeStyle={glassContentPressStyle()}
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
              activeStyle={glassContentPressStyle()}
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
      <ProjectPicker />
    </View>
  );

  function ProjectPicker() {
    if (platform.os === 'ios') {
      const nav = createNavStack(['projects']);
      return (
        <Dialog
          open={projects.open()}
          presentation="pageSheet"
          detents={['large']}
          animation={reduceMotion() ? 'none' : 'slide'}
          accessibilityLabel={tr('Projects')}
          onOpenChange={({ open }) => projects.open.set(open)}
          style={{ flex: 1 }}
        >
          <NavStack state={nav} style={{ flex: 1 }}>
            {() => (
              <NavPage
                title={tr('Projects')}
                headerTitle={
                  <Text
                    role="header"
                    accessibilityActions={
                      canPage() ? [{ name: 'nextPage', label: tr('Load more') }] : []
                    }
                    onAccessibilityAction={({ actionName }) => {
                      if (actionName === 'nextPage' && canPage()) void loadMoreSessions();
                    }}
                    style={{
                      ...type.headline,
                      color: token('foreground'),
                      numberOfLines: 1,
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {tr('Projects')}
                  </Text>
                }
                style={{
                  flex: 1,
                  backgroundColor: token('grouped-bg'),
                  paddingBottom: 'env(keyboard-inset-height)',
                }}
                ios={{
                  headerLeftItems: [
                    { key: 'cancel', systemItem: 'cancel', label: tr('Cancel'), onPress: close },
                  ],
                }}
              >
                <CatalogSearch
                  style={{ position: 'absolute', width: 0, height: 0 }}
                  initialQuery={query() ? undefined : ''}
                  placeholder={tr('Search…')}
                  onQuery={({ value }) => query.set(value)}
                />
                {list()}
              </NavPage>
            )}
          </NavStack>
        </Dialog>
      );
    }
    return (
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
        <SheetHeader
          title={tr('Projects')}
          action={tr('Cancel')}
          onPress={close}
          onLoadMore={canPage() ? loadMoreSessions : undefined}
        />
        <SearchField
          value={query()}
          placeholder={tr('Search…')}
          accessibilityLabel={tr('Projects')}
          onChange={(value) => query.set(value)}
        />
        {list()}
      </Sheet>
    );

    function list() {
      return (
        <Scroll
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          onScrollDragStart={pager.start}
          onScroll={pager.scroll}
          onScrollEnd={pager.end}
          style={{ flex: 1, minHeight: 0 }}
          contentStyle={{
            paddingTop: platform.os === 'ios' ? 12 : 0,
            paddingBottom:
              platform.os === 'ios' ? 'env(safe-area-inset-bottom)' : layout.bottomPadding(),
          }}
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
              divider={groups().length > 0}
            />
            <Each of={groups()} key={(group) => group.key}>
              {(group, index) => (
                <GroupRow
                  title={projectName(group())}
                  subtitle={group().checkouts.map(checkoutLabel).join('\n')}
                  value={complete() ? formatCount(group().sessions.length) : undefined}
                  leading={<Icon name="folder" size={18} color={token('muted-foreground')} />}
                  selected={projects.selected()?.key === group().key}
                  trailing={
                    projects.selected()?.key === group().key ? (
                      <Icon name="check" color={token('primary')} size={18} />
                    ) : undefined
                  }
                  onPress={() => projects.choose(group())}
                  divider={index() < groups().length - 1}
                />
              )}
            </Each>
          </InsetGroup>
          <If
            when={
              (props.unread() ? unreadFailed() : scopedSessionLoad().failed) ||
              listStatus() === 'needsConnect'
            }
          >
            <HostListNotices
              hosts={scopedHosts()}
              sync={props.unread() ? props.unreadSync : hostSessionSync}
              syncErrorTitle={tr('Could not sync chats')}
              onRetry={props.unread() ? props.unreadRetry : retryHostSessions}
              showSyncProgress={false}
            />
          </If>
          <If when={statusText()}>
            {(text) => (
              <Text
                style={{ ...type.footnote, color: token('muted-foreground'), textAlign: 'center' }}
              >
                {text()}
              </Text>
            )}
          </If>
          <If when={canPage() && !loadingMoreSessions()}>
            <ActionButton
              variant="quiet"
              title={tr('Load more')}
              onPress={() => void loadMoreSessions()}
            />
          </If>
        </Scroll>
      );
    }
  }
}
