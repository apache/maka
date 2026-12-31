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

import { formatCount } from './numberFormat';
import {
  cleanup,
  computed,
  effect,
  List,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type ScrollRef,
  type ViewRef,
} from 'nsh';
import { Popover, Tab } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';

import type {
  WorkspacePullRequestTarget,
  WorkspaceSourceItem,
} from '../../../../packages/plugin-sdk/src/workspace-view.js';
import { type AnswerSource, AnswerSourceList } from './AnswerSources';
import { useHost } from './host';
import {
  accessibleLinkNames,
  filterSessionAssets,
  inspectorAttachmentKinds,
  type SessionAssetActor,
  type SessionAssetFilter,
  type SessionAssetKind,
  type SessionLink,
} from './sessionLinks';
import { Icon, type IconName } from './Icon';
import { copyLinkToClipboard, LinkContextMenu } from './LinkContextMenu';
import { tr } from './locale';
import { createText, errorText } from './text';
import {
  basenameLabel,
  type GitHubPullSummary,
  type GitHubRepoRef,
  type GitRevisions,
  type GitWorktreeEntry,
} from './reviewState';
import {
  Button,
  C,
  captionTextStyle,
  controlStyle,
  dropdownMotionProps,
  floatingElevation,
  floatingStyle,
  fontSizes,
  fontWeights,
  ink,
  isTouchIdiom,
  layered,
  lineWidth,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  SearchClearButton,
  sectionHeaderTextStyle,
  sheetStyle,
  textTooltip,
  ViewSegmentGroup,
} from './ui';
import { compactHomePath, WorktreePicker } from './WorktreePicker';
import { countPatchLines } from './patchStats';

export type InspectorTab = 'assets' | 'workspace';

const OPEN_TABS_PREVIEW_LIMIT = 6;

const ASSET_FILTERS: readonly {
  id: SessionAssetFilter;
  labelKey: 'All' | 'Files' | 'Media' | 'Links';
}[] = [
  { id: 'all', labelKey: 'All' },
  { id: 'files', labelKey: 'Files' },
  { id: 'media', labelKey: 'Media' },
  { id: 'links', labelKey: 'Links' },
];

function assetIcon(kind: SessionAssetKind): IconName {
  if (kind === 'Image') return 'image';
  if (kind === 'Media') return 'video';
  if (kind === 'Web page') return 'globe';
  return 'file';
}

function actorLabel(actor: SessionAssetActor): string {
  if (actor === 'user') return tr('User');
  if (actor === 'assistant') return tr('Assistant');
  return tr('Attachment');
}

type HoveredAssetCell = {
  readonly id: number;
  readonly index: () => number;
  readonly enteredIndex: number;
  readonly isBound: () => boolean;
};

type FocusedAssetCell = {
  readonly id: number;
  readonly isBound: () => boolean;
};

function AssetRowActionButton(buttonProps: {
  label: string;
  tooltip: string;
  icon: IconName;
  onPress: () => void;
}) {
  const compactIcon = () => platform.idiom !== 'terminal' && !isTouchIdiom();
  return (
    <Button
      pressScale="icon"
      accessibilityLabel={buttonProps.label}
      tooltip={textTooltip(() => buttonProps.tooltip)}
      onPress={buttonProps.onPress}
      style={{
        ...controlStyle(),
        width: compactIcon() ? 24 : 32,
        minHeight: compactIcon() ? 24 : 32,
        paddingVertical: compactIcon() ? 4 : 8,
        paddingHorizontal: compactIcon() ? 4 : 8,
        alignItems: 'center',
        flexShrink: 0,
      }}
    >
      <Icon name={buttonProps.icon} size={compactIcon() ? 14 : 16} color={C.muted} />
    </Button>
  );
}

export function SessionInspector(props: {
  embedded?: boolean;
  sessionId: string;
  workspacePath?: string;
  visible?(): boolean;
  floating: boolean;
  assetsFocusTick?(): number;
  activeWorktree?(): string | null;
  selectWorktree?(worktreePath: string | null): void;
  sources?(): readonly WorkspaceSourceItem[];
  answerSources(): readonly AnswerSource[];
  links(): readonly SessionLink[];
  scanError?(): string;
  openSessionLink(
    target: string,
    restoreFocus: () => boolean,
    sourceSessionId: string,
  ): Promise<void>;
  openHistoryAttachment?(link: SessionLink, restoreFocus: () => boolean): void;
  jumpToAsset?(link: SessionLink): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  openChanges?(worktreePath?: string | null): void;
  openFiles?(): void;
  openLaunchpad?(): void;
  openPullRequest?(target: Omit<WorkspacePullRequestTarget, 'sessionId'>): void;
  onTabChange?(tab: InspectorTab): void;
}) {
  const host = useHost();
  const attachmentKind = inspectorAttachmentKinds(props.links, (ref) =>
    host.query('agent', 'attachmentIsImage', ref),
  );
  const accessibleNames = computed(() => accessibleLinkNames(props.links()));
  const revisions = signal<GitRevisions | null>(null);
  const diffStats = signal<{ files: number; added: number; deleted: number } | null>(null);
  const changesError = createText();
  const repositoryError = createText();
  const pulls = signal<GitHubPullSummary[]>([]);
  const githubRepo = signal<GitHubRepoRef | null>(null);
  const repoMenuOpen = signal(false);
  const query = signal('');
  const searchFocused = signal(false);
  const assetFilter = signal<SessionAssetFilter>('all');
  let nextAssetCellId = 0;
  const hoveredAssetCell = signal<HoveredAssetCell | null>(null);
  const focusedAssetCell = signal<FocusedAssetCell | null>(null);
  const openTabsExpanded = signal(false);
  const scrollY = signal(0);
  const viewportHeight = signal(0);
  const contentHeight = signal(0);
  let bodyScroll: ScrollRef | null = null;
  let alive = true;
  let loadSeq = 0;
  let lastAssetsFocusTick = props.assetsFocusTick?.() ?? 0;
  cleanup(() => {
    alive = false;
    loadSeq += 1;
    bodyScroll = null;
  });

  const selectedWorktree = () => props.activeWorktree?.() ?? null;
  const effectivePath = () => selectedWorktree() ?? props.workspacePath ?? '';
  const openSources = () => props.sources?.() ?? [];
  const hasWorkspaceTab = () =>
    Boolean(effectivePath()) ||
    openSources().length > 0 ||
    props.openFiles !== undefined ||
    props.openChanges !== undefined ||
    props.openLaunchpad !== undefined ||
    props.openPullRequest !== undefined;

  // Lock the opening tab once so background asset scanning never hijacks an active Workspace view.
  const activeTab = signal<InspectorTab>(
    untracked(() => {
      if (props.answerSources().length > 0 || props.links().length > 0) return 'assets';
      if (Boolean(effectivePath()) || openSources().length > 0) return 'workspace';
      return 'assets';
    }),
  );

  const selectTab = (tab: InspectorTab) => {
    activeTab.set(tab);
    hoveredAssetCell.set(null);
    focusedAssetCell.set(null);
    scrollY.set(0);
    bodyScroll?.scrollTo({ y: 0, animated: false });
  };

  effect(() => {
    props.onTabChange?.(activeTab());
  });

  effect(() => {
    const tick = props.assetsFocusTick?.() ?? 0;
    if (tick > lastAssetsFocusTick) {
      lastAssetsFocusTick = tick;
      selectTab('assets');
    }
  });

  effect(() => {
    if (openSources().length <= OPEN_TABS_PREVIEW_LIMIT) {
      openTabsExpanded.set(false);
    }
  });

  const refreshGit = async () => {
    const seq = ++loadSeq;
    changesError.set('');
    repositoryError.set('');
    if (!props.workspacePath) {
      revisions.set(null);
      diffStats.set(null);
      pulls.set([]);
      githubRepo.set(null);
      return;
    }
    const wt = selectedWorktree();
    const input = { sessionId: props.sessionId, ...(wt ? { worktreePath: wt } : {}) };
    const current = () => alive && seq === loadSeq;

    const loadChanges = async () => {
      const [st, wsDiff] = await Promise.all([
        host.query('agent', 'gitStatus', input),
        host.query('agent', 'gitWorkspaceDiff', input),
      ]);
      if (!current()) return;
      if (wsDiff || st) {
        const counts = wsDiff ? countPatchLines(wsDiff.patch) : { added: 0, deleted: 0 };
        diffStats.set({
          files: st ? new Set(st.entries.map((entry) => entry.path.bytesBase64)).size : 0,
          added: counts.added,
          deleted: counts.deleted,
        });
      } else {
        diffStats.set(null);
      }
    };

    const loadRepository = async () => {
      const rev = await host.query('agent', 'gitRevisions', input).catch((reason) => {
        if (current()) repositoryError.set(errorText(reason, 'Workspace is unavailable'));
        return null;
      });
      if (!current()) return;
      revisions.set(rev);
      const ghRemote =
        rev?.remotes.find((r) => r.host.toLowerCase() === 'github.com' && r.remote === 'origin') ??
        rev?.remotes.find((r) => r.host.toLowerCase() === 'github.com');
      if (ghRemote) {
        const repoRef: GitHubRepoRef = {
          host: ghRemote.host,
          owner: ghRemote.owner,
          repo: ghRemote.repo,
        };
        githubRepo.set(repoRef);
        const prRes = await host.query('agent', 'githubPullRequests', {
          sessionId: input.sessionId,
          repo: repoRef,
          state: 'open',
        });
        if (!current()) return;
        if (prRes.kind === 'ready') {
          const headBranch = rev?.headBranch ?? null;
          const sorted = [...prRes.pulls].sort((a, b) => {
            const aMatch = headBranch !== null && a.headRef === headBranch ? 0 : 1;
            const bMatch = headBranch !== null && b.headRef === headBranch ? 0 : 1;
            return aMatch - bMatch;
          });
          pulls.set(sorted.slice(0, 5));
        } else {
          pulls.set([]);
        }
      } else {
        githubRepo.set(null);
        pulls.set([]);
      }
    };

    await Promise.all([
      loadRepository().catch((reason) => {
        if (!current()) return;
        pulls.set([]);
        repositoryError.set(errorText(reason, 'Could not load GitHub pull requests.'));
      }),
      loadChanges().catch((reason) => {
        if (!current()) return;
        diffStats.set(null);
        changesError.set(errorText(reason, 'Could not read file changes.'));
      }),
    ]);
  };

  const isVisible = () => props.visible?.() ?? true;
  effect(() => {
    if (!isVisible()) {
      repoMenuOpen.set(false);
      hoveredAssetCell.set(null);
      focusedAssetCell.set(null);
      return;
    }
    void props.workspacePath;
    void selectedWorktree();
    untracked(() => {
      void refreshGit();
    });
  });

  const worktrees = (): readonly GitWorktreeEntry[] => revisions()?.worktrees ?? [];
  const currentWorktreeEntry = () => {
    const list = worktrees();
    const sel = selectedWorktree();
    if (sel) return list.find((w) => w.path === sel) ?? list.find((w) => w.isCurrent) ?? null;
    return list.find((w) => w.isCurrent) ?? list[0] ?? null;
  };
  const repoLabel = () => {
    const gh = githubRepo();
    if (gh) return gh.repo;
    const mainWt = worktrees().find((w) => w.isMain);
    if (mainWt) return mainWt.name;
    return basenameLabel(effectivePath()) || tr('Files');
  };
  const filteredLinks = computed(() =>
    filterSessionAssets(props.links(), {
      filter: assetFilter(),
      query: query(),
      resolveKind: attachmentKind.resolve,
    }),
  );

  effect(() => {
    const hovered = hoveredAssetCell();
    if (!hovered) return;
    if (!hovered.isBound() || hovered.index() !== hovered.enteredIndex) {
      hoveredAssetCell.set(null);
    }
  });
  effect(() => {
    const focused = focusedAssetCell();
    if (!focused) return;
    if (!focused.isBound()) {
      focusedAssetCell.set(null);
    }
  });

  const hasActiveFilter = () => query().trim().length > 0 || assetFilter() !== 'all';

  const showScrollbar = () => viewportHeight() > 48 && contentHeight() > viewportHeight() + 2;
  const thumbMetrics = () => {
    const vh = viewportHeight();
    const ch = contentHeight();
    const track = Math.max(16, vh - 12);
    const height = Math.max(24, Math.round((vh / Math.max(1, ch)) * track));
    const maxScroll = Math.max(1, ch - vh);
    const ratio = Math.max(0, Math.min(1, scrollY() / maxScroll));
    const top = 6 + Math.round(ratio * Math.max(0, track - height));
    return { top, height };
  };

  const panelColor = () => (props.floating ? C.floating : C.sheet);
  const sectionTitleStyle = sectionHeaderTextStyle;
  const divider = () => (
    <View style={{ height: 1, backgroundColor: C.lineSoft, marginHorizontal: 12 }} />
  );

  const openAsset = (link: SessionLink, restoreFocus: () => boolean) => {
    if (link.historyAttachment && props.openHistoryAttachment) {
      props.openHistoryAttachment(link, restoreFocus);
      return;
    }
    void props.openSessionLink(link.openTarget, restoreFocus, link.targetSessionId);
  };

  function InspectorTabButton(tabProps: { id: InspectorTab; label: string; count?: () => number }) {
    const selected = () => activeTab() === tabProps.id;
    return (
      <Tab
        accessibilityLabel={tabProps.label}
        selected={selected()}
        onPress={() => selectTab(tabProps.id)}
        hoverStyle={selected() ? undefined : quietHoverStyle()}
        activeStyle={selected() ? undefined : quietActiveStyle()}
        focusVisibleStyle={quietFocusStyle()}
        style={{
          flex: 1,
          minWidth: 0,
          height: 26,
          paddingHorizontal: 8,
          borderRadius: radius(PILL),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'center',
          gap: 4,
          backgroundColor: 'transparent',
        }}
      >
        <Text
          style={[
            {
              fontSize: fontSizes.secondary,
              lineHeight: 16,
              color: selected() ? C.text : C.secondary,
              fontWeight: selected() ? fontWeights.medium : fontWeights.regular,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {tabProps.label}
        </Text>
        <If when={(tabProps.count?.() ?? 0) > 0}>
          <Text
            style={{
              fontSize: fontSizes.small,
              lineHeight: 14,
              color: C.muted,
              flexShrink: 0,
            }}
          >
            {formatCount(tabProps.count!())}
          </Text>
        </If>
      </Tab>
    );
  }

  function AssetsTabContent() {
    let searchInput: { focus(): void } | null = null;
    cleanup(() => {
      searchFocused.set(false);
      hoveredAssetCell.set(null);
      focusedAssetCell.set(null);
    });
    return (
      <View style={{ paddingBottom: 8 }}>
        <If when={props.answerSources().length > 0}>
          <View style={{ paddingHorizontal: 12, paddingVertical: 10, gap: 4 }}>
            <Text style={sectionTitleStyle()}>{tr('Answer sources')}</Text>
            <AnswerSourceList sources={props.answerSources} openLink={props.openLink} />
          </View>
          {divider()}
        </If>

        <View style={{ paddingHorizontal: 12, paddingTop: 10, paddingBottom: 6, gap: 8 }}>
          <View
            style={{
              height: 28,
              borderRadius: radius(8),
              backgroundColor: ink(0.04),
              borderWidth: lineWidth(),
              borderColor: searchFocused() ? C.accent : C.lineSoft,
              paddingHorizontal: 8,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon name="search" size={13} color={C.muted} />
            <Input
              ref={(node) => {
                searchInput = node;
              }}
              value={query()}
              onFocus={() => searchFocused.set(true)}
              onBlur={() => searchFocused.set(false)}
              onChange={({ value }) => query.set(value)}
              placeholder={tr('Filter assets…')}
              accessibilityLabel={tr('Filter assets…')}
              style={{
                ...captionTextStyle,
                flex: 1,
                minWidth: 0,
                color: C.text,
                placeholderColor: C.muted,
              }}
            />
            <SearchClearButton
              compact
              visible={query().length > 0}
              label={tr('Clear search')}
              onPress={() => {
                query.set('');
                searchInput?.focus();
              }}
            />
          </View>

          <View
            role="tablist"
            accessibilityLabel={tr('Filter assets by type')}
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 4,
            }}
          >
            <Each of={ASSET_FILTERS} key={(item) => item.id}>
              {(item) => {
                const selected = () => assetFilter() === item().id;
                const label = () => tr(item().labelKey);
                return (
                  <Button
                    role="tab"
                    accessibilityLabel={label()}
                    selected={selected()}
                    onPress={() => assetFilter.set(item().id)}
                    surface={selected() ? 'bare' : 'quiet'}
                    hoverStyle={quietHoverStyle()}
                    activeStyle={quietActiveStyle()}
                    focusStyle={quietFocusStyle()}
                    style={{
                      height: 22,
                      paddingHorizontal: 8,
                      borderRadius: radius(PILL),
                      borderWidth: lineWidth(),
                      borderColor: selected() ? C.line : C.lineSoft,
                      backgroundColor: selected() ? C.raised : 'transparent',
                      justifyContent: 'center',
                      alignItems: 'center',
                    }}
                  >
                    <Text
                      style={{
                        fontSize: fontSizes.small,
                        lineHeight: 14,
                        color: selected() ? C.text : C.secondary,
                        fontWeight: selected() ? fontWeights.medium : fontWeights.regular,
                      }}
                    >
                      {label()}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </View>
        </View>

        <If when={Boolean(props.scanError?.())}>
          <View style={{ paddingHorizontal: 12 }}>
            <Text style={{ ...menuDetailTextStyle, color: C.danger }}>{props.scanError!()}</Text>
          </View>
        </If>

        <If
          when={props.links().length > 0}
          else={
            <View
              style={{
                paddingHorizontal: 16,
                paddingVertical: 20,
                gap: 4,
                alignItems: 'center',
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.secondary, textAlign: 'center' }}>
                {tr('No assets in this session yet.')}
              </Text>
              <Text style={{ ...menuDetailTextStyle, color: C.muted, textAlign: 'center' }}>
                {tr('Links, files, and attachments shared in messages appear here.')}
              </Text>
            </View>
          }
        >
          <If
            when={filteredLinks().length > 0}
            else={
              <View
                style={{
                  paddingHorizontal: 16,
                  paddingVertical: 20,
                  gap: 8,
                  alignItems: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary, textAlign: 'center' }}>
                  {tr('No matching assets.')}
                </Text>
                <If when={hasActiveFilter()}>
                  <Button
                    accessibilityLabel={tr('Clear filters')}
                    onPress={() => {
                      query.set('');
                      assetFilter.set('all');
                    }}
                    style={{
                      ...controlStyle(),
                      minHeight: 26,
                      paddingHorizontal: 10,
                      paddingVertical: 4,
                      borderRadius: radius(6),
                    }}
                    hoverStyle={quietHoverStyle()}
                    activeStyle={quietActiveStyle()}
                    focusStyle={quietFocusStyle()}
                  >
                    <Text style={{ ...menuDetailTextStyle, color: C.text }}>
                      {tr('Clear filters')}
                    </Text>
                  </Button>
                </If>
              </View>
            }
          >
            <List
              viewport="parent"
              each={filteredLinks()}
              keyExtractor={(link) => link.key}
              estimatedItemSize={42}
              style={{ paddingHorizontal: 8 }}
              contentStyle={{ gap: 2 }}
            >
              {(link, index) => {
                const cellId = ++nextAssetCellId;
                let ref: ViewRef | undefined;
                cleanup(() => {
                  ref = undefined;
                  if (untracked(hoveredAssetCell)?.id === cellId) hoveredAssetCell.set(null);
                  if (untracked(focusedAssetCell)?.id === cellId) focusedAssetCell.set(null);
                });
                const kind = attachmentKind(link);
                const name = () => link().label || link().target;
                const accessibleName = () => accessibleNames().get(link().key) || name();
                const actorSummary = () => link().actors.map(actorLabel).join(' · ');
                const isCellBound = () => {
                  const currentIndex = index();
                  return currentIndex >= 0 && currentIndex < filteredLinks().length;
                };
                const boundLink = (): SessionLink | null => (isCellBound() ? link() : null);
                const canCopyLink = () => !link().historyAttachment;
                const isHovered = () => hoveredAssetCell()?.id === cellId;
                const isFocused = () => focusedAssetCell()?.id === cellId;
                const rowHighlighted = () => !isTouchIdiom() && (isHovered() || isFocused());
                const actionsVisible = () => isHovered() || isFocused() || isTouchIdiom();
                const rowSurfaceColor = () =>
                  rowHighlighted() ? layered(panelColor(), 'hover') : panelColor();
                const openCurrentAsset = () => {
                  const current = untracked(boundLink);
                  if (!current) return;
                  const openedKey = current.key;
                  openAsset(current, () => {
                    if (!ref) return false;
                    if (untracked(boundLink)?.key !== openedKey) return false;
                    ref.focus();
                    return true;
                  });
                };
                const markHovered = () => {
                  if (!untracked(isCellBound)) return;
                  const currentIndex = untracked(index);
                  const current = untracked(hoveredAssetCell);
                  if (current?.id === cellId && current.enteredIndex === currentIndex) return;
                  hoveredAssetCell.set({
                    id: cellId,
                    index,
                    enteredIndex: currentIndex,
                    isBound: isCellBound,
                  });
                };
                const copy = () => {
                  const current = untracked(boundLink);
                  if (!current || current.historyAttachment) return;
                  void copyLinkToClipboard(current.copyTarget);
                };
                const jump = () => {
                  const current = untracked(boundLink);
                  if (!current) return;
                  props.jumpToAsset?.(current);
                };
                return (
                  <View
                    onMouseEnter={markHovered}
                    onMouseMove={markHovered}
                    onMouseLeave={() => {
                      if (untracked(hoveredAssetCell)?.id === cellId) hoveredAssetCell.set(null);
                    }}
                    onFocusIn={() => {
                      if (!untracked(isCellBound)) return;
                      if (untracked(focusedAssetCell)?.id !== cellId) {
                        focusedAssetCell.set({ id: cellId, isBound: isCellBound });
                      }
                    }}
                    onFocusOut={() => {
                      if (untracked(focusedAssetCell)?.id === cellId) focusedAssetCell.set(null);
                    }}
                    style={{
                      position: 'relative',
                      flexDirection: 'row',
                      alignItems: 'center',
                      minHeight: 40,
                      borderRadius: radius(8),
                      backgroundColor: rowHighlighted() ? rowSurfaceColor() : undefined,
                    }}
                  >
                    <LinkContextMenu
                      style={{ flex: 1, minWidth: 0 }}
                      url={() => {
                        const current = boundLink();
                        return current && !current.historyAttachment
                          ? current.copyTarget
                          : undefined;
                      }}
                      openUrl={() => {
                        const current = boundLink();
                        return current && !current.historyAttachment
                          ? current.openTarget
                          : undefined;
                      }}
                      targetKey={() => boundLink()?.key ?? null}
                      sessionId={(() => {
                        const current = boundLink();
                        return current && !current.historyAttachment
                          ? current.targetSessionId
                          : undefined;
                      })()}
                      onOpen={openCurrentAsset}
                      onJump={props.jumpToAsset ? jump : undefined}
                      trigger={
                        <Button
                          ref={(node) => {
                            ref = node;
                          }}
                          role="link"
                          accessibilityLabel={
                            accessibleName() +
                            ', ' +
                            tr(kind()) +
                            (actorSummary() ? ', ' + actorSummary() : '')
                          }
                          tooltip={textTooltip(() => link().copyTarget)}
                          onPress={openCurrentAsset}
                          style={{
                            width: '100%',
                            minWidth: 0,
                            minHeight: 40,
                            paddingLeft: 8,
                            paddingRight: isTouchIdiom() ? 56 : 8,
                            paddingVertical: 5,
                            borderRadius: radius(8),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                          }}
                          hoverStyle={isTouchIdiom() ? quietHoverStyle() : undefined}
                          activeStyle={quietActiveStyle()}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name={assetIcon(kind())} size={14} color={C.secondary} />
                          <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 5,
                                minWidth: 0,
                              }}
                            >
                              <Text
                                style={[
                                  {
                                    ...captionTextStyle,
                                    flex: 1,
                                    minWidth: 0,
                                    color: kind() === 'Web page' ? C.accentText : C.text,
                                    fontWeight: fontWeights.medium,
                                  },
                                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                                ]}
                              >
                                {name()}
                              </Text>
                              <If when={link().occurrenceCount > 1}>
                                <View
                                  style={{
                                    paddingHorizontal: 5,
                                    height: 16,
                                    borderRadius: radius(PILL),
                                    backgroundColor: ink(0.06),
                                    justifyContent: 'center',
                                    alignItems: 'center',
                                    flexShrink: 0,
                                  }}
                                >
                                  <Text
                                    style={{
                                      fontSize: fontSizes.small,
                                      lineHeight: 14,
                                      color: C.secondary,
                                    }}
                                  >
                                    {`×${formatCount(link().occurrenceCount)}`}
                                  </Text>
                                </View>
                              </If>
                            </View>
                            <Text
                              style={[
                                {
                                  ...menuDetailTextStyle,
                                  color: C.muted,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {actorSummary() ? `${tr(kind())} · ${actorSummary()}` : tr(kind())}
                            </Text>
                          </View>
                        </Button>
                      }
                    />
                    <View
                      testID={`session-asset-actions-${link().key}`}
                      style={[
                        {
                          position: 'absolute',
                          right: 4,
                          top: 0,
                          bottom: 0,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 2,
                          paddingLeft: 8,
                          borderRadius: radius(6),
                          backgroundColor: actionsVisible() ? rowSurfaceColor() : 'transparent',
                          opacity: actionsVisible() ? 1 : 0,
                        },
                        { pointerEvents: actionsVisible() ? 'auto' : 'none' },
                      ]}
                    >
                      <If when={canCopyLink()}>
                        <AssetRowActionButton
                          label={tr('Copy link') + ' · ' + accessibleName()}
                          tooltip={tr('Copy link')}
                          icon="copy"
                          onPress={copy}
                        />
                      </If>
                      <If when={props.jumpToAsset !== undefined}>
                        <AssetRowActionButton
                          label={tr('Jump to message') + ' · ' + accessibleName()}
                          tooltip={tr('Jump to message')}
                          icon="arrow"
                          onPress={jump}
                        />
                      </If>
                    </View>
                  </View>
                );
              }}
            </List>
          </If>
        </If>
      </View>
    );
  }

  function WorkspaceTabContent() {
    const hasWorkspaceContent = () => Boolean(effectivePath()) || openSources().length > 0;
    return (
      <If
        when={hasWorkspaceContent() || props.openFiles !== undefined}
        else={
          <View style={{ paddingHorizontal: 16, paddingVertical: 20, alignItems: 'center' }}>
            <Text style={{ ...captionTextStyle, color: C.muted, textAlign: 'center' }}>
              {tr('No workspace connected to this session.')}
            </Text>
          </View>
        }
      >
        <View style={{ paddingVertical: 4 }}>
          <If when={Boolean(effectivePath())}>
            <View style={{ paddingHorizontal: 12, paddingVertical: 12, gap: 8 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text style={{ ...sectionTitleStyle(), flex: 1 }}>{tr('Worktree reference')}</Text>
                <Button
                  accessibilityLabel={tr('Refresh')}
                  tooltip={textTooltip(() => tr('Refresh'))}
                  onPress={() => void refreshGit()}
                  style={{
                    ...controlStyle(),
                    width: 24,
                    minHeight: 24,
                    height: 24,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    alignItems: 'center',
                  }}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="refresh" size={12} color={C.muted} />
                </Button>
              </View>
              <If when={Boolean(repositoryError())}>
                <Text style={{ ...captionTextStyle, color: C.danger }}>{repositoryError()}</Text>
              </If>
              <If
                when={worktrees().length > 1 && props.selectWorktree !== undefined}
                else={
                  <View style={{ gap: 4, minWidth: 0 }}>
                    <Text
                      tooltip={textTooltip(() => effectivePath())}
                      style={[
                        { ...menuDetailTextStyle, color: C.text, minWidth: 0 },
                        { numberOfLines: 1, userSelect: 'text' },
                      ]}
                    >
                      {compactHomePath(effectivePath())}
                    </Text>
                    <Text
                      style={[
                        { ...menuDetailTextStyle, color: C.muted, minWidth: 0 },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {currentWorktreeEntry()?.isMain === false
                        ? tr('Linked checkout')
                        : tr('Main checkout')}
                      {revisions()?.headBranch ? ` · ${revisions()!.headBranch}` : ''}
                    </Text>
                  </View>
                }
              >
                <WorktreePicker
                  variant="card"
                  align="end"
                  worktrees={worktrees}
                  activeWorktree={selectedWorktree}
                  activeBranch={() => revisions()?.headBranch}
                  onSelect={(path) => props.selectWorktree?.(path)}
                />
                <Text
                  tooltip={textTooltip(() => effectivePath())}
                  style={[
                    { ...menuDetailTextStyle, color: C.muted, minWidth: 0 },
                    { numberOfLines: 1, userSelect: 'text' },
                  ]}
                >
                  {compactHomePath(effectivePath())}
                </Text>
              </If>
            </View>
            {divider()}
          </If>

          <If when={Boolean(effectivePath()) && props.openChanges !== undefined}>
            <View style={{ paddingHorizontal: 12, paddingVertical: 12, gap: 4 }}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                  marginBottom: 4,
                }}
              >
                <Text style={{ ...sectionTitleStyle(), flex: 1 }}>{repoLabel()}</Text>
                <Popover
                  open={repoMenuOpen()}
                  onOpenChange={({ open }) => repoMenuOpen.set(open)}
                  placement="bottom"
                  align="end"
                  offset={4}
                  margin={8}
                  {...dropdownMotionProps('bottom', 'end')}
                  popupStyle={{ ...floatingStyle(), width: 184 }}
                  trigger={
                    <Button
                      accessibilityLabel={tr('More')}
                      style={{
                        ...controlStyle(),
                        width: 24,
                        minHeight: 24,
                        height: 24,
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        alignItems: 'center',
                      }}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon name="more" size={14} color={C.muted} />
                    </Button>
                  }
                >
                  <View style={{ gap: 2 }}>
                    <If when={props.openFiles !== undefined}>
                      <Button
                        accessibilityLabel={tr('Browse files')}
                        onPress={() => {
                          repoMenuOpen.set(false);
                          props.openFiles?.();
                        }}
                        style={menuRowStyle()}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="folder" size={14} color={C.secondary} />
                        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Files')}</Text>
                      </Button>
                    </If>
                    <If when={props.openLaunchpad !== undefined}>
                      <Button
                        accessibilityLabel={tr('New tab')}
                        onPress={() => {
                          repoMenuOpen.set(false);
                          props.openLaunchpad?.();
                        }}
                        style={menuRowStyle()}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="globe" size={14} color={C.secondary} />
                        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('New tab')}</Text>
                      </Button>
                    </If>
                  </View>
                </Popover>
              </View>

              <Button
                accessibilityLabel={tr('Review workspace changes')}
                onPress={() => props.openChanges?.(selectedWorktree())}
                style={{
                  minHeight: 32,
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                  marginHorizontal: -8,
                  borderRadius: radius(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="diff" size={14} color={C.secondary} />
                <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>{tr('Changes')}</Text>
                <If
                  when={
                    diffStats() !== null && (diffStats()!.added > 0 || diffStats()!.deleted > 0)
                  }
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                    <Text
                      style={{
                        ...menuDetailTextStyle,
                        color: C.success,
                        fontWeight: fontWeights.medium,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      {`+${formatCount(diffStats()!.added)}`}
                    </Text>
                    <Text
                      style={{
                        ...menuDetailTextStyle,
                        color: C.danger,
                        fontWeight: fontWeights.medium,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      {`-${formatCount(diffStats()!.deleted)}`}
                    </Text>
                  </View>
                </If>
                <If
                  when={
                    diffStats() !== null &&
                    diffStats()!.added === 0 &&
                    diffStats()!.deleted === 0 &&
                    diffStats()!.files > 0
                  }
                >
                  <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                    {tr('{count} files', { count: diffStats()!.files })}
                  </Text>
                </If>
              </Button>
              <If when={Boolean(changesError())}>
                <Text style={{ ...captionTextStyle, color: C.danger }}>{changesError()}</Text>
              </If>
            </View>
            {divider()}
          </If>

          <If when={githubRepo() !== null && props.openPullRequest !== undefined}>
            <View style={{ paddingHorizontal: 12, paddingVertical: 12, gap: 4 }}>
              <Text style={{ ...sectionTitleStyle(), marginBottom: 4 }}>{tr('Pull requests')}</Text>
              <If
                when={pulls().length > 0}
                else={
                  <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                    {tr('No open pull requests.')}
                  </Text>
                }
              >
                <Each of={pulls()} key={(pr) => pr.number}>
                  {(pr) => (
                    <Button
                      accessibilityLabel={`${pr().title} #${pr().number}`}
                      tooltip={textTooltip(() => `#${pr().number} · ${pr().title}`)}
                      onPress={() =>
                        props.openPullRequest?.({
                          ...(githubRepo() ? { repo: githubRepo()! } : {}),
                          number: pr().number,
                          title: pr().title,
                        })
                      }
                      style={{
                        minHeight: 32,
                        paddingHorizontal: 8,
                        paddingVertical: 4,
                        marginHorizontal: -8,
                        borderRadius: radius(8),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                      }}
                      hoverStyle={quietHoverStyle()}
                      activeStyle={quietActiveStyle()}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon
                        name="pullRequest"
                        size={14}
                        color={
                          pr().draft ? C.muted : pr().state === 'closed' ? C.accentText : C.success
                        }
                      />
                      <Text
                        style={[
                          { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {pr().title}
                      </Text>
                      <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                        {`#${pr().number}`}
                      </Text>
                    </Button>
                  )}
                </Each>
              </If>
            </View>
            {divider()}
          </If>

          <View style={{ paddingHorizontal: 12, paddingVertical: 12, gap: 4 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                marginBottom: 4,
              }}
            >
              <Text style={{ ...sectionTitleStyle(), flex: 1 }}>{tr('Open tabs')}</Text>
              <If when={props.openFiles !== undefined}>
                <Button
                  accessibilityLabel={tr('Browse files')}
                  tooltip={textTooltip(() => tr('Browse files'))}
                  onPress={() => props.openFiles?.()}
                  style={{
                    ...controlStyle(),
                    width: 24,
                    minHeight: 24,
                    height: 24,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    alignItems: 'center',
                  }}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="plus" size={14} color={C.muted} />
                </Button>
              </If>
            </View>
            <If
              when={openSources().length > 0}
              else={
                <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                  {tr('No open files')}
                </Text>
              }
            >
              <Each
                of={
                  openTabsExpanded()
                    ? openSources()
                    : openSources().slice(0, OPEN_TABS_PREVIEW_LIMIT)
                }
                key={(item) => item.id}
              >
                {(item) => (
                  <Button
                    accessibilityLabel={item().title}
                    tooltip={textTooltip(() => item().detail || item().title)}
                    onPress={() => item().select()}
                    style={{
                      minHeight: 32,
                      paddingHorizontal: 8,
                      paddingVertical: 4,
                      marginHorizontal: -8,
                      borderRadius: radius(8),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                    }}
                    hoverStyle={quietHoverStyle()}
                    activeStyle={quietActiveStyle()}
                    focusStyle={quietFocusStyle()}
                  >
                    <Icon
                      name={
                        item().kind === 'pr'
                          ? 'pullRequest'
                          : item().kind === 'diff'
                            ? 'diff'
                            : item().kind === 'image'
                              ? 'image'
                              : 'file'
                      }
                      size={14}
                      color={C.secondary}
                    />
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {item().title}
                    </Text>
                  </Button>
                )}
              </Each>
            </If>
            <If when={openSources().length > OPEN_TABS_PREVIEW_LIMIT}>
              <Button
                accessibilityLabel={openTabsExpanded() ? tr('Show less') : tr('View all')}
                onPress={() => openTabsExpanded.set(!openTabsExpanded())}
                style={{
                  minHeight: 28,
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                  marginHorizontal: -8,
                  borderRadius: radius(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                  {openTabsExpanded() ? tr('Show less') : tr('View all')}
                </Text>
              </Button>
            </If>
          </View>
        </View>
      </If>
    );
  }

  return (
    <View
      accessibilityLabel={tr('Session details')}
      style={{
        position: 'relative',
        ...(props.embedded
          ? { flex: 1, minHeight: 0 }
          : {
              width: 272,
              maxHeight: '100%',
              flexShrink: 1,
              minHeight: 0,
              marginTop: props.floating ? 4 : 8,
              marginBottom: 12,
              marginRight: 12,
              borderRadius: radius(12),
              backgroundColor: panelColor(),
              ...(props.floating
                ? {
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                    boxShadow: floatingElevation(),
                  }
                : sheetStyle(12)),
              overflow: 'hidden',
            }),
      }}
    >
      <If when={!props.embedded}>
        <View style={{ paddingHorizontal: 12, paddingTop: 10, paddingBottom: 8, flexShrink: 0 }}>
          <ViewSegmentGroup accessibilityLabel={tr('Inspector sections')}>
            <InspectorTabButton
              id="assets"
              label={tr('Assets')}
              count={() => props.links().length}
            />
            <If when={hasWorkspaceTab()}>
              <InspectorTabButton id="workspace" label={tr('Workspace')} />
            </If>
          </ViewSegmentGroup>
        </View>
        <View style={{ height: 1, backgroundColor: C.lineSoft, flexShrink: 0 }} />
      </If>
      <View
        onLayout={({ bounds }) => viewportHeight.set(bounds.size.height)}
        style={{ position: 'relative', flexShrink: 1, minHeight: 0 }}
      >
        <Scroll
          ref={(node) => {
            bodyScroll = node;
          }}
          onScroll={({ offset }) => {
            if (offset.y !== untracked(scrollY)) {
              scrollY.set(offset.y);
              if (untracked(hoveredAssetCell) !== null) hoveredAssetCell.set(null);
            }
          }}
          style={{ flexShrink: 1, minHeight: 0 }}
        >
          <View onLayout={({ bounds }) => contentHeight.set(bounds.size.height)}>
            <If
              when={!hasWorkspaceTab() || activeTab() === 'assets'}
              else={<WorkspaceTabContent />}
            >
              <AssetsTabContent />
            </If>
          </View>
        </Scroll>
        <If when={showScrollbar()}>
          <View
            style={[
              {
                position: 'absolute',
                right: 2,
                top: thumbMetrics().top,
                width: 3,
                height: thumbMetrics().height,
                borderRadius: 2,
                backgroundColor: `${C.muted}75`,
              },
              { pointerEvents: 'none' },
            ]}
          />
        </If>
      </View>
    </View>
  );
}
