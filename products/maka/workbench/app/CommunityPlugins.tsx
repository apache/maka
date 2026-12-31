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

import { SettingsAnchor } from './SettingsAnchor';
import {
  cleanup,
  effect,
  keymap,
  openUrl,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type ViewRef,
} from 'nsh';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { hasOpenModalSurface } from './ModalDialog';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  settingsInset,
} from './SettingsPage';
import { nextSettingsTabKey, rovingTabKey } from './settingsTabsCore';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  useResolvedTheme,
} from '@maka-agent/ui';

const communityCaptionStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});
const communityFocusStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
import { communityRoomAction } from './roomSpacesCore';
import { currentLocale, tr } from './locale';

import {
  formatVersionLabel,
  formatVersionTransition,
  groupInstalledVersion,
  hasAvailableUpdate,
} from './pluginLifecycle';
import type { CommunityPluginRepo } from './community';
import type { CommunityPluginCategory, PluginSettingsOwner } from './pluginSettingsState';
function SearchPlaceholder() {
  const theme = () => useResolvedTheme();
  const bar = () => ({ height: 9, borderRadius: 5, backgroundColor: theme().colors.pressed });
  return (
    <View role="progressbar" accessibilityLabel={tr('Reading plugins…')}>
      <If
        when={platform.idiom === 'terminal'}
        else={
          <View
            accessibilityElementsHidden
            style={{
              height: 54,
              paddingHorizontal: settingsInset,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 24,
              animationName: reduceMotion() ? 'none' : 'pulse',
              animationDuration: theme().motion.pulse,
              animationTimingFunction: 'ease-in-out',
              animationIterationCount: 'infinite',
              animationFrameRate: 30,
            }}
          >
            <View style={{ flex: 1, minWidth: 0, gap: 7 }}>
              <View style={{ ...bar(), width: '32%', maxWidth: 140 }} />
              <View style={{ ...bar(), width: '72%', maxWidth: 320 }} />
            </View>
            <View
              style={{
                width: 52,
                height: 24,
                borderRadius: lookRadius(theme().look, 8),
                backgroundColor: theme().surfaces.inline.background,
              }}
            />
          </View>
        }
      >
        <Text
          style={{
            ...communityCaptionStyle(),
            color: theme().surfaces.group.foregrounds.secondary,
          }}
        >
          {tr('Reading plugins…')}
        </Text>
      </If>
    </View>
  );
}
export function CommunityPlugins(props: { owner: PluginSettingsOwner }) {
  const query = props.owner.communityQuery,
    category = props.owner.communityCategory,
    rows = props.owner.communityRows,
    busy = props.owner.communityBusy,
    more = props.owner.communityMore,
    error = props.owner.communityError;
  const filtered = () =>
    rows().filter(
      (r) => category() === 'all' || category() === 'room' || category() === r.category,
    );
  effect(() => {
    const term = query();
    const locale = currentLocale();
    const cat = category();
    untracked(() => props.owner.syncCommunity(term, locale, cat));
  });
  const terminal = platform.idiom === 'terminal';
  const categories: readonly { key: CommunityPluginCategory; label: () => string }[] = [
    { key: 'all', label: () => tr('All plugins') },
    { key: 'room', label: () => tr('Room') },
    { key: 'quick', label: () => tr('Quick tools') },
    { key: 'other', label: () => tr('Other plugins') },
  ];
  const categoryBarFocused = signal(false);
  const categoryNodes = new Map<CommunityPluginCategory, ViewRef>();
  const focusableCategory = () => rovingTabKey(categories, category());
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const selectCategory = (next: CommunityPluginCategory) => {
    category.set(next);
    categoryNodes.get(next)?.focus();
    queueMicrotask(() => {
      if (alive && untracked(category) === next) categoryNodes.get(next)?.focus();
    });
  };
  effect(() => {
    if (!categoryBarFocused() || hasOpenModalSurface()) return;
    const opts = { when: 'notEditing' } as const;
    for (const [stroke, key] of [
      ['left', 'ArrowLeft'],
      ['right', 'ArrowRight'],
      ['home', 'Home'],
      ['end', 'End'],
    ] as const) {
      cleanup(
        keymap.bind(
          stroke,
          () => {
            const next = nextSettingsTabKey(categories, category(), key);
            if (next !== null) selectCategory(next as CommunityPluginCategory);
          },
          opts,
        ),
      );
    }
  });
  const reload = () => props.owner.reloadCommunity(currentLocale());
  const loadMore = () => props.owner.loadMoreCommunity(currentLocale());
  return (
    <SettingsBody>
      <View style={{ gap: terminal ? 0 : 12 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingRight: settingsInset,
          }}
        >
          <View style={{ flex: 1, minWidth: 0 }}>
            <SettingsAnchor id="search-plugins">
              <SettingsSearch label={tr('Search plugins')} value={query()} change={query.set} />
            </SettingsAnchor>
          </View>
          <SettingsButton
            label={tr('Refresh')}
            icon="refresh"
            iconOnly
            tone="quiet"
            disabled={busy()}
            onPress={reload}
          />
        </View>
        <View
          role="tablist"
          accessibilityLabel={tr('Categories')}
          ref={() => {
            // NSH does not dispatch onFocusOut when a focused subtree unmounts.
            cleanup(() => categoryBarFocused.set(false));
          }}
          onFocusIn={() => categoryBarFocused.set(true)}
          onFocusOut={() => categoryBarFocused.set(false)}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: settingsInset,
            gap: terminal ? 4 : 6,
            flexWrap: 'wrap',
          }}
        >
          <Each of={categories} key={(item) => item.key}>
            {(item) => {
              const selected = () => category() === item().key;
              return (
                <Button
                  emphasis="quiet"
                  surface="panel"
                  role="tab"
                  ref={(node) => {
                    const key = item().key;
                    categoryNodes.set(key, node);
                    cleanup(() => {
                      if (categoryNodes.get(key) === node) categoryNodes.delete(key);
                    });
                  }}
                  focusable={focusableCategory() === item().key}
                  accessibilityLabel={item().label()}
                  selected={selected()}
                  onPress={() => selectCategory(item().key)}
                  style={{
                    minHeight: terminal ? 16 : 28,
                    paddingHorizontal: terminal ? 4 : 10,
                    paddingVertical: terminal ? 0 : 4,
                    borderRadius: terminal ? 0 : lookRadius(useResolvedTheme().look, PILL),
                    backgroundColor: selected()
                      ? terminal
                        ? useResolvedTheme().surfaces.inline.background
                        : useResolvedTheme().states.selected
                      : 'transparent',
                    justifyContent: 'center',
                    alignItems: 'center',
                  }}
                  hoverStyle={
                    terminal
                      ? {
                          backgroundColor: selected()
                            ? useResolvedTheme().surfaces.inline.background
                            : useResolvedTheme().colors.raised,
                        }
                      : {
                          backgroundColor: selected()
                            ? useResolvedTheme().states.selected
                            : useResolvedTheme().states.hover,
                        }
                  }
                  activeStyle={
                    terminal
                      ? { backgroundColor: useResolvedTheme().colors.pressed }
                      : { backgroundColor: useResolvedTheme().states.press }
                  }
                  focusVisibleStyle={
                    terminal && selected()
                      ? { backgroundColor: useResolvedTheme().colors.pressed }
                      : communityFocusStyle()
                  }
                >
                  <Text
                    style={{
                      ...communityCaptionStyle(),
                      color: selected()
                        ? useResolvedTheme().surfaces.panel.foregrounds.text
                        : useResolvedTheme().surfaces.panel.foregrounds.secondary,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {item().label()}
                  </Text>
                </Button>
              );
            }}
          </Each>
        </View>
        <SettingsSection>
          <Each of={filtered()} key={(r: CommunityPluginRepo) => r.name}>
            {(r) => {
              const installing = () => props.owner.installingCommunity() === r().name;
              const updating = () =>
                props.owner.updatingCommunity()?.toLowerCase() === r().name.toLowerCase();
              const updatableGroup = () =>
                r().installable ? props.owner.communityGroup(r().name, r().id) : undefined;
              const installedGroup = () =>
                r().installable
                  ? props.owner.marketplaceInstalledGroup(r().name, r().id)
                  : undefined;
              const installedRoom = () =>
                r().installable ? props.owner.installedRoomPackage(r().name, r().id) : null;
              const updateAvailable = () => {
                const group = updatableGroup();
                return group
                  ? hasAvailableUpdate(group, r())
                  : !installedGroup() && communityRoomAction(r(), installedRoom()) === 'update';
              };
              const versionTransition = () => {
                const group = updatableGroup();
                return formatVersionTransition(
                  group ? groupInstalledVersion(group) : installedRoom()?.version,
                  r().version,
                );
              };
              const installedVersionLabel = () => {
                const group = installedGroup();
                if (group) return formatVersionLabel(groupInstalledVersion(group));
                const roomPkg = installedRoom();
                return roomPkg ? formatVersionLabel(roomPkg.version) : null;
              };
              return (
                <If
                  when={
                    r().installable && !installing() && Boolean(installedGroup() || installedRoom())
                  }
                  else={
                    <SettingsRow
                      label={r().title || r().name}
                      description={r().description}
                      trailing={
                        r().installable ? (
                          <If
                            when={installing()}
                            else={
                              <SettingsButton
                                label={tr('Install')}
                                disabled={props.owner.disabled()}
                                onPress={() => void props.owner.installCommunity(r().name)}
                              />
                            }
                          >
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                              <LoadingIndicator size={14} label={tr('Installing…')} />
                              <Text
                                style={{
                                  ...communityCaptionStyle(),
                                  color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                                }}
                              >
                                {tr('Installing…')}
                              </Text>
                            </View>
                          </If>
                        ) : undefined
                      }
                      opens={!r().installable}
                      onPress={
                        r().installable
                          ? undefined
                          : () =>
                              void openUrl('https://github.com/' + r().name).catch((e) =>
                                error.set(String(e)),
                              )
                      }
                    />
                  }
                >
                  <If
                    when={updating() || updateAvailable()}
                    else={
                      <SettingsRow
                        label={r().title || r().name}
                        description={r().description}
                        accessibilityLabel={
                          installedGroup()
                            ? tr('Open plugin {name}', { name: r().title || r().name })
                            : r().title || r().name
                        }
                        disabled={props.owner.disabled()}
                        opens={Boolean(installedGroup())}
                        trailing={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <If when={installedVersionLabel()}>
                              <Text
                                style={{
                                  ...communityCaptionStyle(),
                                  color: useResolvedTheme().surfaces.group.foregrounds.muted,
                                }}
                              >
                                {installedVersionLabel()!}
                              </Text>
                            </If>
                            <Icon
                              name="check"
                              color={useResolvedTheme().surfaces.group.foregrounds.secondary}
                              size={14}
                            />
                            <Text
                              style={{
                                ...communityCaptionStyle(),
                                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                              }}
                            >
                              {tr('Installed')}
                            </Text>
                          </View>
                        }
                        onPress={() => {
                          const group = installedGroup();
                          if (group)
                            props.owner.open({
                              request: props.owner.action(),
                              instance: group.primary.instance,
                            });
                        }}
                      />
                    }
                  >
                    <SettingsRow
                      label={r().title || r().name}
                      description={r().description}
                      status={versionTransition() ?? tr('Update available')}
                      trailing={
                        <If
                          when={updating()}
                          else={
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                              <SettingsButton
                                label={tr('Update')}
                                tone="primary"
                                disabled={props.owner.disabled()}
                                onPress={() => {
                                  const group = updatableGroup();
                                  if (group) void props.owner.updateCommunity(r().name, group);
                                  else void props.owner.updateCommunityRoom(r().name);
                                }}
                              />
                              <If when={updatableGroup()}>
                                {(group) => (
                                  <SettingsButton
                                    label={tr('Details')}
                                    tone="quiet"
                                    disabled={props.owner.disabled()}
                                    onPress={() =>
                                      props.owner.open({
                                        request: props.owner.action(),
                                        instance: group().primary.instance,
                                      })
                                    }
                                  />
                                )}
                              </If>
                            </View>
                          }
                        >
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <LoadingIndicator size={14} label={tr('Updating…')} />
                            <Text
                              style={{
                                ...communityCaptionStyle(),
                                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                              }}
                            >
                              {tr('Updating…')}
                            </Text>
                          </View>
                        </If>
                      }
                    />
                  </If>
                </If>
              );
            }}
          </Each>
          <If when={busy()}>
            <SearchPlaceholder />
          </If>
          <If when={error() !== ''}>
            <SettingsProblem message={error()} retry={reload} surface="group" />
          </If>
          <If when={!busy() && !error() && !filtered().length && !more()}>
            <SettingsRow label={tr('No matching plugins.')} tone="muted" />
          </If>
          <If when={more() && !busy()}>
            <SettingsButton label={tr('Load more')} onPress={loadMore} />
          </If>
        </SettingsSection>
      </View>
    </SettingsBody>
  );
}
