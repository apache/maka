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

import { computed, effect, List, platform, reduceMotion, signal, Text, untracked, View } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import { resolveBakaDisplayName } from './bakaAppearance';
import { handoffLabel } from './BakaTaskHeader';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import {
  BOARD_WORK_BUCKETS,
  buildWorkListModel,
  canHandOff,
  groupWorkItems,
  sameSession,
  SIDEBAR_WORK_BUCKETS,
  type WorkBucket,
  type WorkBucketGroups,
  type WorkListModel,
  distinctWorkItemPreview,
  type WorkListRow,
  workItemPreview,
  workItemTooltip,
  workRef,
} from './bakaWorkbenchCore';
import { SidebarStatusDot, type SidebarStatusKind } from './SidebarStatusDot';
import { sidebarRowHeight } from './chrome';
import { Icon } from './Icon';
import { tr } from './locale';
import { CARD_GAP, CONTROL_RADIUS } from './sideCardLayout';
import {
  animateDisclosure,
  Button,
  C,
  captionTextStyle,
  DisclosureChevron,
  floatingStyle,
  fontSizes,
  isTouchIdiom,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  sectionHeaderTextStyle,
  sidebarLabelStyle,
  sidebarSelectedRowStyle,
  singleLineText,
  stateLayer,
  textTooltip,
} from './ui';
import { ContextMenu } from './Workbench';

const sections = {
  needs_you: { label: () => tr('Needs you') },
  in_progress: { label: () => tr('In progress') },
  done: { label: () => tr('Done') },
} satisfies Record<WorkBucket, { label(): string }>;

const boardRowHeight = 36;
const boardSubtitleRowHeight = 44;
const boardHeaderHeight = 32;
const compactSubtitleExtra = 12;
const rowStyle = () => ({
  flexDirection: 'row' as const,
  alignItems: 'center' as const,
  paddingHorizontal: 8,
  gap: 8,
  borderRadius: radius(CONTROL_RADIUS),
});

function hasExternalComputers(work: BakaWorkbench, item: WorkItem): boolean {
  const manager = work.managerRootId();
  const managerOnline = work.online(manager);
  for (const member of item.members) {
    if (!managerOnline || member.rootId !== manager) return true;
  }
  return false;
}

function hasBoardSubtitle(work: BakaWorkbench, item: WorkItem): boolean {
  return (
    hasExternalComputers(work, item) ||
    Boolean(distinctWorkItemPreview(item.title, workItemPreview(item)))
  );
}

function sidebarItemHeight(work: BakaWorkbench, item: WorkItem): number {
  const base = sidebarRowHeight();
  return hasExternalComputers(work, item) ? base + compactSubtitleExtra : base;
}

function bucketHeaderKind(bucket: WorkBucket): SidebarStatusKind {
  switch (bucket) {
    case 'in_progress':
      return 'working';
    case 'needs_you':
      return 'waiting';
    case 'done':
      return 'muted';
  }
}

export function estimateSidebarWorkContentHeight(
  rows: readonly WorkListRow[],
  work: BakaWorkbench,
): number {
  const header = sidebarRowHeight();
  let height = 0;
  for (const row of rows) {
    if (row.kind === 'header') height += header;
    else if (row.kind === 'placeholder') height += sidebarItemHeight(work, row.previous);
    else height += sidebarItemHeight(work, row.item);
  }
  return height;
}

function Action(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  hint?: string;
  select(): void;
}) {
  return (
    <MenuItem
      accessibilityLabel={props.label}
      onSelect={props.select}
      style={{ ...menuRowStyle(), minWidth: 220 }}
      hoverStyle={menuRowHoverStyle()}
      focusStyle={quietFocusStyle()}
    >
      <Icon name={props.icon} color={C.secondary} />
      <Text style={{ ...captionTextStyle, color: C.text }}>{props.label}</Text>
      <If when={!!props.hint}>
        <View style={{ flex: 1 }} />
        <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{props.hint}</Text>
      </If>
    </MenuItem>
  );
}

function TaskRow(props: {
  work: BakaWorkbench;
  item(): WorkItem;
  compact?: boolean;
  visible?: () => boolean;
}) {
  const { work, item } = props;
  const titleLines = props.compact ? 1 : 2;
  const clipped = signal(false);
  const computerClipped = signal(false);
  const itemKey = computed(() => item().id);
  let lastItemKey = untracked(itemKey);
  effect(() => {
    const key = itemKey();
    if (key === lastItemKey) return;
    lastItemKey = key;
    untracked(() => {
      clipped.set(false);
      computerClipped.set(false);
    });
  });
  const selected = computed(
    () =>
      work.active() &&
      item().members.some((member) => sameSession(work.selected(), workRef(member))),
  );
  const computers = computed(() => {
    const ids = new Set(item().members.map((member) => member.rootId));
    if (work.online(work.managerRootId())) ids.delete(work.managerRootId());
    return [...ids]
      .map((id) => {
        const computer = work.computerName(id);
        return work.online(id) ? computer : `${computer} · ${tr('Offline')}`;
      })
      .join(tr(', '));
  });
  const rowTitle = () =>
    computers()
      ? tr('{title} on {computer}', {
          title: item().title,
          computer: computers(),
        })
      : item().title;
  const canOpen = () =>
    item().members.length ? item().members.some((m) => work.online(m.rootId)) : work.enabled();
  const beside = computed(() => work.besideTarget(item()));
  const openBeside = () => {
    const ref = beside();
    if (ref) work.openBeside(ref);
  };
  const hasActiveMember = computed(() => item().members.some((member) => !member.archived));
  const membersAvailable = computed(() => canHandOff(item(), work.online));
  const handoff = () => work.enabled() && membersAvailable();
  const canMute = () => item().bucket === 'needs_you' && work.enabled();
  const canManage = () => canMute() || hasActiveMember() || membersAvailable() || handoff();
  const failed = () => item().members.some((member) => member.failed);
  const status = () => sections[item().bucket];
  const preview = computed(() => workItemPreview(item()));
  const distinctPreview = () => distinctWorkItemPreview(item().title, preview());
  const boardPreview = () => (!props.compact && !computers() ? distinctPreview() : undefined);
  const statusKind = (): SidebarStatusKind => {
    if (item().bucket === 'done') return 'done';
    if (failed()) return 'failed';
    return bucketHeaderKind(item().bucket);
  };

  return (
    <ContextMenu
      disabled={!canManage() && beside() === null}
      offset={4}
      margin={8}
      popupStyle={floatingStyle()}
      trigger={
        <View
          role="button"
          disabled={!canOpen()}
          focusable
          accessibilityLabel={`${rowTitle()}, ${status().label()}`}
          accessibilityState={{ selected: selected() }}
          tooltip={textTooltip(() =>
            workItemTooltip({
              title: item().title,
              rowTitle: rowTitle(),
              clipped: clipped() || (Boolean(computers()) && computerClipped()),
              hasComputers: Boolean(computers()),
              preview: preview(),
            }),
          )}
          onPress={({ modifiers }) => {
            if (modifiers.alt) openBeside();
            else work.openItem(item());
          }}
          focusStyle={quietFocusStyle()}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
          style={{
            ...rowStyle(),
            paddingStart: props.compact ? 14 : 8,
            ...(props.compact
              ? { height: sidebarItemHeight(work, item()) }
              : { minHeight: boardRowHeight, paddingVertical: 6 }),
            ...(selected()
              ? props.compact
                ? sidebarSelectedRowStyle()
                : { backgroundColor: C.raised }
              : {}),
          }}
        >
          <View accessibilityElementsHidden style={{ width: 15, alignItems: 'center' }}>
            <SidebarStatusDot
              testID={`${props.compact ? 'sidebar' : 'board'}-task-status-${item().id}`}
              kind={statusKind}
              pulse={() => item().bucket === 'in_progress'}
              visible={props.visible}
            />
          </View>
          <View style={{ flex: 1, minWidth: 0 }}>
            <Text
              onTextLayout={({ lines }) =>
                clipped.set(
                  lines.length > titleLines ||
                    lines
                      .map((line) => line.text)
                      .join('')
                      .replace(/\s/g, '') !== item().title.replace(/\s/g, ''),
                )
              }
              style={{
                ...sidebarLabelStyle,
                numberOfLines: titleLines,
                textOverflow: 'ellipsis',
                color: !canOpen()
                  ? C.muted
                  : failed()
                    ? C.danger
                    : item().bucket === 'done'
                      ? C.secondary
                      : C.text,
              }}
            >
              {item().title}
            </Text>
            <If when={!!computers() || !!boardPreview()}>
              <Text
                onTextLayout={({ lines }) =>
                  computerClipped.set(
                    lines.length > 1 || lines[0]?.text.trimEnd() !== computers().trimEnd(),
                  )
                }
                style={{
                  ...singleLineText,
                  lineHeight: 14,
                  fontSize: fontSizes.caption,
                  color: computers() ? (canOpen() ? C.secondary : C.warning) : C.muted,
                }}
              >
                {computers() || boardPreview()}
              </Text>
            </If>
          </View>
          <If when={!props.compact && item().members.length > 1}>
            <Text
              style={{ fontSize: fontSizes.small, fontVariant: ['tabular-nums'], color: C.muted }}
            >
              {String(item().members.length)}
            </Text>
          </If>
          <If when={!props.compact && hasActiveMember() && item().mode === 'direct'}>
            <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>{tr('Manual')}</Text>
          </If>
          <If when={!props.compact && item().mutedNeedsYou}>
            <Text style={{ fontSize: fontSizes.small, color: C.muted }}>{tr('Muted')}</Text>
          </If>
        </View>
      }
    >
      <If when={beside() !== null}>
        <Action
          icon="split"
          label={tr('Open beside')}
          hint={tr('{key}Click', {
            key: platform.os === 'macos' || platform.os === 'ios' ? '⌥' : 'Alt+',
          })}
          select={openBeside}
        />
      </If>
      <If when={handoff()}>
        <Action
          icon="baka"
          label={handoffLabel(work, item())}
          select={() => work.setMode(item(), item().mode === 'direct' ? 'delegated' : 'direct')}
        />
      </If>
      <If when={(beside() !== null || handoff()) && canManage()}>
        <MenuSeparator style={menuSeparatorStyle()} />
      </If>
      <If when={hasActiveMember()}>
        <Action
          icon="conversation"
          label={tr('Move to Chats')}
          select={() => work.detach(item())}
        />
      </If>
      <If when={canMute()}>
        <Action
          icon={item().mutedNeedsYou ? 'play' : 'pause'}
          label={item().mutedNeedsYou ? tr('Resume reminders') : tr('Mute reminder')}
          select={() => work.mute(item())}
        />
      </If>
      <If when={membersAvailable()}>
        <MenuSeparator style={menuSeparatorStyle()} />
        <Action icon="archive" label={tr('Archive')} select={() => work.archive(item())} />
      </If>
    </ContextMenu>
  );
}

function GroupHeader(props: {
  bucket: WorkBucket;
  label: string;
  count: number;
  open: boolean;
  compact?: boolean;
  visible?: () => boolean;
  surface: 'chrome' | 'card';
  toggle(): void;
}) {
  const rowHeight = () => (props.compact ? sidebarRowHeight() : boardHeaderHeight);
  const chevronSize = () => (props.compact ? 11 : 12);
  const headerLabel = () => tr('{label} ({count})', { label: props.label, count: props.count });
  return (
    <View
      style={{
        height: rowHeight(),
        backgroundColor: props.surface === 'chrome' ? C.chrome : C.card,
        justifyContent: 'center',
      }}
    >
      <Button
        accessibilityLabel={headerLabel()}
        expanded={props.open}
        onPress={props.toggle}
        surface={props.surface === 'chrome' ? 'subtle' : 'quiet'}
        focusStyle={quietFocusStyle()}
        style={{
          flex: 1,
          minWidth: 0,
          height: rowHeight(),
          flexDirection: 'row',
          alignItems: 'center',
          paddingStart: props.compact ? 14 : 8,
          paddingEnd: 6,
          gap: 6,
          borderRadius: radius(CONTROL_RADIUS),
        }}
      >
        <View accessibilityElementsHidden style={{ width: 12, alignItems: 'center' }}>
          <If
            when={reduceMotion()}
            else={<DisclosureChevron open={props.open} size={chevronSize()} color={C.muted} />}
          >
            <Icon name={props.open ? 'down' : 'right'} size={chevronSize()} color={C.muted} />
          </If>
        </View>
        <SidebarStatusDot
          testID={`${props.compact ? 'sidebar' : 'board'}-bucket-status-${props.bucket}`}
          kind={() => bucketHeaderKind(props.bucket)}
          pulse={() => props.bucket === 'in_progress' && !props.open && props.count > 0}
          visible={props.visible}
        />
        <Text
          role="header"
          style={{
            ...sectionHeaderTextStyle(),
            ...singleLineText,
            flex: 1,
            minWidth: 0,
          }}
        >
          {props.label}
        </Text>
        <Text
          style={{
            fontSize: fontSizes.small,
            fontVariant: ['tabular-nums'],
            color: C.muted,
          }}
        >
          {String(props.count)}
        </Text>
      </Button>
    </View>
  );
}

function WorkBucketList(props: {
  work: BakaWorkbench;
  model(): WorkListModel;
  collapsed(): ReadonlySet<WorkBucket>;
  toggleBucket(bucket: WorkBucket): void;
  compact?: boolean;
  visible?: () => boolean;
  surface: 'chrome' | 'card';
  style?: Record<string, unknown>;
  contentStyle?: Record<string, unknown>;
  scrollbarInset?: { left?: number; right?: number };
}) {
  return (
    <List
      each={props.model().rows}
      keyExtractor={(row) => row.key}
      stickyHeaderIndices={props.model().stickyHeaderIndices}
      estimatedItemSize={props.compact ? sidebarRowHeight() : boardRowHeight}
      style={props.style}
      contentStyle={props.contentStyle}
      scrollbarInset={props.scrollbarInset}
      fadingEdgeLength={{ end: 12 }}
    >
      {(row) => {
        const header = () => {
          const current = row();
          return current.kind === 'header' ? current : null;
        };
        const placeholder = () => {
          const current = row();
          return current.kind === 'placeholder' ? current : null;
        };
        const workRow = () => {
          const current = row();
          return current.kind === 'item' ? current : null;
        };
        return (
          <View>
            <If when={header()}>
              {(entry) => {
                const bucket = () => entry().bucket;
                const section = () => sections[bucket()];
                const count = () => entry().count;
                const open = () => !props.collapsed().has(bucket());
                return (
                  <GroupHeader
                    bucket={bucket()}
                    label={section().label()}
                    count={count()}
                    open={open()}
                    compact={props.compact}
                    visible={props.visible}
                    surface={props.surface}
                    toggle={() => props.toggleBucket(bucket())}
                  />
                );
              }}
            </If>
            <If when={placeholder()}>
              {(entry) => {
                const placeholderHeight = () =>
                  props.compact
                    ? sidebarItemHeight(props.work, entry().previous)
                    : hasBoardSubtitle(props.work, entry().previous)
                      ? boardSubtitleRowHeight
                      : boardRowHeight;
                return <View style={{ height: placeholderHeight(), pointerEvents: 'none' }} />;
              }}
            </If>
            <If when={workRow()}>
              {(entry) => (
                <TaskRow
                  work={props.work}
                  item={() => entry().item}
                  compact={props.compact}
                  visible={() =>
                    (props.visible?.() ?? true) && !props.collapsed().has(entry().bucket)
                  }
                />
              )}
            </If>
          </View>
        );
      }}
    </List>
  );
}

export function BakaTaskBoard(props: { work: BakaWorkbench; visible?: () => boolean }) {
  const { work } = props;
  const name = () => resolveBakaDisplayName(work.appearance().displayName, tr('Baka'));
  const toggleBucket = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleBoardBucket(bucket);
  };
  const groups = computed(() => groupWorkItems(work.items()));
  const model = computed(() =>
    buildWorkListModel(groups(), BOARD_WORK_BUCKETS, work.boardCollapsedBuckets()),
  );
  return (
    <If
      when={model().rows.length > 0}
      else={
        <View style={{ flex: 1, minHeight: 0, paddingHorizontal: CARD_GAP }}>
          <Text style={{ ...captionTextStyle, padding: CARD_GAP, color: C.muted }}>
            {tr('Tasks {name} is tracking appear here.', { name: name() })}
          </Text>
        </View>
      }
    >
      <WorkBucketList
        work={work}
        model={model}
        collapsed={work.boardCollapsedBuckets}
        toggleBucket={toggleBucket}
        visible={props.visible}
        surface="card"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingHorizontal: CARD_GAP, paddingBottom: CARD_GAP }}
      />
    </If>
  );
}

export function createSidebarWorkSection(
  work: BakaWorkbench,
  hovered: () => boolean,
  sidebarVisible: () => boolean = () => true,
) {
  const groups = computed(
    (previous?: WorkBucketGroups & { collapsed: ReadonlySet<WorkBucket> }) => {
      const collapsed = work.sidebarCollapsedBuckets();
      const held = hovered() && previous?.collapsed === collapsed ? previous : undefined;
      return { ...groupWorkItems(work.items(), held), collapsed };
    },
  );
  const model = computed(() =>
    buildWorkListModel(groups(), SIDEBAR_WORK_BUCKETS, work.sidebarCollapsedBuckets()),
  );
  const visible = () => model().rows.length > 0;
  const expanded = () => !work.sidebarTasksCollapsed();
  const headerHeight = () => sidebarRowHeight();
  const contentHeight = () => estimateSidebarWorkContentHeight(model().rows, work);
  const toggleSection = () => {
    animateDisclosure();
    work.toggleSidebarTasks();
  };
  const boardOpen = () =>
    work.active() && work.isBakaSelected() && work.panel.current() === 'tasks';
  const boardLabel = () => (boardOpen() ? tr('Close task board') : tr('Open task board'));
  const toggleBucket = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleSidebarBucket(bucket);
  };
  const render = (options: {
    contentHeight(): number;
    contentStyle?: () => Record<string, unknown> | undefined;
    scrollbarInset?: () => { left?: number; right?: number } | undefined;
    listMarginEnd?: number;
  }) => (
    <If when={visible()}>
      <View testID="sidebar-tasks-section" style={{ flexShrink: 0, minHeight: 0 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            height: headerHeight(),
            gap: 2,
          }}
        >
          <Button
            accessibilityLabel={tr('Tasks')}
            expanded={expanded()}
            onPress={toggleSection}
            style={{
              flex: 1,
              minWidth: 0,
              height: headerHeight(),
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 8,
              gap: 6,
              borderRadius: radius(CONTROL_RADIUS),
            }}
            surface="subtle"
            focusStyle={quietFocusStyle()}
          >
            <DisclosureChevron open={expanded()} size={12} color={C.muted} />
            <Text
              role="header"
              style={{ ...sectionHeaderTextStyle(), ...singleLineText, flexShrink: 1 }}
            >
              {tr('Tasks')}
            </Text>
          </Button>
          <Button
            pressScale="icon"
            accessibilityLabel={boardLabel()}
            tooltip={textTooltip(boardLabel)}
            selected={boardOpen()}
            expanded={boardOpen()}
            onPress={work.openBoard}
            style={{
              width: isTouchIdiom() ? headerHeight() : 26,
              height: isTouchIdiom() ? headerHeight() : 26,
              borderRadius: radius(CONTROL_RADIUS),
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
              backgroundColor: boardOpen() ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={
              boardOpen() ? { backgroundColor: stateLayer('selected') } : quietHoverStyle()
            }
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Icon
              name="inspector"
              size={14}
              color={boardOpen() ? C.accentText : C.muted}
              filled={boardOpen()}
            />
          </Button>
        </View>
        <If when={expanded() && model().rows.length > 0}>
          <View
            testID="sidebar-tasks-list"
            style={{ height: options.contentHeight(), minHeight: 0 }}
          >
            <WorkBucketList
              work={work}
              model={model}
              collapsed={work.sidebarCollapsedBuckets}
              toggleBucket={toggleBucket}
              compact
              visible={() => sidebarVisible() && expanded()}
              surface="chrome"
              style={{ flex: 1, minHeight: 0, marginEnd: options.listMarginEnd ?? 0 }}
              contentStyle={options.contentStyle?.()}
              scrollbarInset={options.scrollbarInset?.()}
            />
          </View>
        </If>
      </View>
    </If>
  );
  return {
    visible,
    expanded,
    headerHeight,
    contentHeight,
    render,
  };
}
