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
import { handoffLabel } from './BakaTaskHeader';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import {
  BOARD_WORK_BUCKETS,
  blockedFirst,
  buildSidebarWorkRows,
  buildWorkListModel,
  canHandOff,
  groupSidebarWork,
  groupWorkItems,
  sameSession,
  type SidebarWorkRow,
  type WorkBucket,
  type WorkListModel,
  distinctWorkItemPreview,
  workItemPreview,
  workItemTooltip,
  workRef,
  workUrgency,
} from './bakaWorkbenchCore';
import { SidebarFoldRow } from './SidebarFoldRow';
import {
  SIDEBAR_MARK_GAP,
  SIDEBAR_MARK_SLOT,
  SidebarStatusMark,
  type SidebarStatusKind,
} from './SidebarStatusMark';
import { sidebarRowHeight } from './chrome';
import { Icon } from './Icon';
import { tr } from './locale';
import { CARD_GAP, CONTROL_RADIUS } from './sideCardLayout';
import {
  animateDisclosure,
  Button,
  DisclosureChevron,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  layeredColor,
  lookRadius,
  resolveButtonRecipe,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSectionHeaderStyle,
  resolveSidebarSelectedRowStyle,
  sidebarSelectedUsesSheet,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { ContextMenu } from './Workbench';

const sections = {
  needs_you: { label: () => tr('Needs you') },
  in_progress: { label: () => tr('In progress') },
  done: { label: () => tr('Done') },
} satisfies Record<WorkBucket, { label(): string }>;

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const captionStyle = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const sidebarLabelStyleOf = (t: ResolvedTheme) =>
  t.terminal
    ? { fontSize: FONT_SIZES.secondary, lineHeight: 16 }
    : {
        fontSize: FONT_SIZES.secondary,
        lineHeight: 18,
        transform: [{ translateY: -0.5 }],
      };

const boardRowHeight = 36;
const boardHeaderHeight = 32;
const compactSubtitleExtra = 12;
const rowStyle = (t: ResolvedTheme) => ({
  flexDirection: 'row' as const,
  alignItems: 'center' as const,
  paddingHorizontal: 8,
  gap: SIDEBAR_MARK_GAP,
  borderRadius: t.terminal ? 0 : lookRadius(t.look, CONTROL_RADIUS),
});

function hasExternalComputers(work: BakaWorkbench, item: WorkItem): boolean {
  const manager = work.managerRootId();
  const managerOnline = work.online(manager);
  for (const member of item.members) {
    if (!managerOnline || member.rootId !== manager) return true;
  }
  return false;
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
      return 'asking';
    case 'done':
      return 'done';
  }
}

function sidebarWorkContentHeight(rows: readonly SidebarWorkRow[], work: BakaWorkbench): number {
  let height = 0;
  for (const row of rows) {
    height += row.kind === 'fold' ? sidebarRowHeight() : sidebarItemHeight(work, row.item);
  }
  return height;
}

function Action(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  hint?: string;
  select(): void;
}) {
  const theme = () => useResolvedTheme();
  const rowBgs = () => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const hover = resolveOpaqueLayer(t.surfaces.floating.states.hover, bg);
    return [bg, hover] as const;
  };
  const fg = (role: 'text' | 'secondary' | 'muted') => {
    const t = theme();
    return resolveReadableToneAcross(t.surfaces.floating.foregrounds[role], rowBgs(), t);
  };
  return (
    <MenuItem
      accessibilityLabel={props.label}
      onSelect={props.select}
      style={{ ...resolveMenuRowStyle(theme()), minWidth: 220 }}
      hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <Icon name={props.icon} color={fg('secondary')} />
      <Text style={{ ...captionStyle(theme()), color: fg('text') }}>{props.label}</Text>
      <If when={!!props.hint}>
        <View style={{ flex: 1 }} />
        <Text style={{ ...resolveMenuDetailTextStyle(theme()), color: fg('muted') }}>
          {props.hint}
        </Text>
      </If>
    </MenuItem>
  );
}

const isOpenTask = (work: BakaWorkbench, item: WorkItem) =>
  work.active() && item.members.some((member) => sameSession(work.selected(), workRef(member)));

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
  const selected = computed(() => isOpenTask(work, item()));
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
  const blocked = () => statusKind() === 'blocked';
  const status = () => sections[item().bucket];
  const preview = computed(() => workItemPreview(item()));
  const distinctPreview = () => distinctWorkItemPreview(item().title, preview());
  const neverStarted = () =>
    item().bucket === 'done' && item().members.length > 0 && !item().members.some((m) => m.preview);
  const boardPreview = () =>
    !props.compact && !computers()
      ? neverStarted()
        ? tr('Never started')
        : distinctPreview()
      : undefined;
  const theme = () => useResolvedTheme();
  const statusKind = (): SidebarStatusKind => {
    if (item().bucket === 'needs_you') return workUrgency(item());
    return bucketHeaderKind(item().bucket);
  };
  const usesSheetSelection = () =>
    Boolean(props.compact && selected() && sidebarSelectedUsesSheet(theme()));
  const rowSurfaceColors = () => {
    const t = theme();
    if (props.compact) {
      if (usesSheetSelection()) {
        const bg = t.surfaces.sheet.background;
        const hover = layeredColor(
          bg,
          t.surfaces.sheet.foregrounds.text,
          'hover',
          t.dark,
          t.highContrast,
        );
        const press = layeredColor(
          bg,
          t.surfaces.sheet.foregrounds.text,
          'press',
          t.dark,
          t.highContrast,
        );
        return {
          foregrounds: t.surfaces.sheet.foregrounds,
          hoverBg: hover,
          pressBg: press,
          backdrops: [bg, hover, press] as const,
        };
      }
      const s = t.surfaces.canvas;
      const bg = s.background;
      const sel = resolveOpaqueLayer(s.states.selected, bg);
      const hover = resolveOpaqueLayer(s.states.hover, bg);
      const press = resolveOpaqueLayer(s.states.press, bg);
      return {
        foregrounds: s.foregrounds,
        hoverBg: s.states.hover,
        pressBg: s.states.press,
        backdrops: (selected() ? [sel, hover, press] : [bg, hover, press]) as readonly string[],
      };
    }
    const s = t.surfaces.panel;
    const bg = selected() ? t.colors.raised : s.background;
    const hover = resolveOpaqueLayer(s.states.hover, bg);
    const press = resolveOpaqueLayer(s.states.press, bg);
    return {
      foregrounds: s.foregrounds,
      hoverBg: s.states.hover,
      pressBg: s.states.press,
      backdrops: [bg, hover, press] as const,
    };
  };
  const rowFg = (role: 'text' | 'secondary' | 'muted' | 'warning') => {
    const t = theme();
    const sc = rowSurfaceColors();
    const base = role === 'warning' ? t.colors.warning : sc.foregrounds[role];
    return resolveReadableToneAcross(base, sc.backdrops, t);
  };
  const tooltipText = () =>
    workItemTooltip({
      title: item().title,
      rowTitle: rowTitle(),
      clipped: clipped() || (Boolean(computers()) && computerClipped()),
      hasComputers: Boolean(computers()),
      preview: preview(),
      mode: hasActiveMember() ? item().mode : undefined,
      manualLabel: tr('Manual'),
    });

  return (
    <ContextMenu
      disabled={!canManage() && beside() === null}
      offset={4}
      margin={8}
      popupStyle={resolveFloatingSurfaceStyle(theme())}
      trigger={
        <View
          role="button"
          disabled={!canOpen()}
          focusable
          accessibilityLabel={`${rowTitle()}, ${status().label()}`}
          accessibilityState={{ selected: selected() }}
          tooltip={
            <Tooltip content={tooltipText()} placement={props.compact ? 'right' : undefined} />
          }
          onPress={({ modifiers }) => {
            if (modifiers.alt) openBeside();
            else work.openItem(item());
          }}
          focusStyle={resolveFocusRingStyle(theme())}
          hoverStyle={{ backgroundColor: rowSurfaceColors().hoverBg }}
          activeStyle={{ backgroundColor: rowSurfaceColors().pressBg }}
          style={{
            ...rowStyle(theme()),
            ...(props.compact
              ? { height: sidebarItemHeight(work, item()) }
              : { minHeight: boardRowHeight, paddingVertical: 6 }),
            ...(selected()
              ? props.compact
                ? resolveSidebarSelectedRowStyle(theme())
                : { backgroundColor: theme().colors.raised }
              : {}),
          }}
        >
          <View
            accessibilityElementsHidden
            style={{ width: props.compact ? SIDEBAR_MARK_SLOT : 16, alignItems: 'center' }}
          >
            <If when={!neverStarted()}>
              <SidebarStatusMark
                testID={`${props.compact ? 'sidebar' : 'board'}-task-status-${item().id}`}
                kind={statusKind}
                surface={props.compact ? 'canvas' : 'group'}
                selected={selected}
                visible={props.visible}
              />
            </If>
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
                ...sidebarLabelStyleOf(theme()),
                numberOfLines: titleLines,
                textOverflow: 'ellipsis',
                color: !canOpen()
                  ? rowFg('muted')
                  : item().bucket === 'done'
                    ? rowFg('secondary')
                    : rowFg('text'),
                fontWeight: blocked() ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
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
                  ...SINGLE_LINE_TEXT,
                  lineHeight: 14,
                  fontSize: FONT_SIZES.caption,
                  color: computers()
                    ? canOpen()
                      ? rowFg('secondary')
                      : rowFg('warning')
                    : rowFg('muted'),
                }}
              >
                {computers() || boardPreview()}
              </Text>
            </If>
          </View>
          <If when={!props.compact && item().members.length > 1}>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                fontVariant: ['tabular-nums'],
                color: rowFg('muted'),
              }}
            >
              {String(item().members.length)}
            </Text>
          </If>
          <If when={hasActiveMember() && item().mode === 'direct'}>
            <Text
              style={{
                ...SINGLE_LINE_TEXT,
                fontSize: props.compact ? FONT_SIZES.caption : FONT_SIZES.small,
                color: rowFg('secondary'),
                flexShrink: 0,
              }}
            >
              {tr('Manual')}
            </Text>
          </If>
          <If when={!props.compact && item().mutedNeedsYou}>
            <Text style={{ fontSize: FONT_SIZES.small, color: rowFg('muted') }}>{tr('Muted')}</Text>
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
        <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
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
        <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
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
  visible?: () => boolean;
  toggle(): void;
}) {
  const theme = () => useResolvedTheme();
  const mutedFg = () => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'group' });
    return resolveReadableToneAcross(
      t.surfaces.group.foregrounds.muted,
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  return (
    <View
      style={{
        height: boardHeaderHeight,
        backgroundColor: theme().surfaces.group.background,
        justifyContent: 'center',
      }}
    >
      <Button
        emphasis="quiet"
        size="sm"
        surface="group"
        accessibilityLabel={tr('{label} ({count})', { label: props.label, count: props.count })}
        expanded={props.open}
        onPress={props.toggle}
        style={{
          flex: 1,
          minWidth: 0,
          height: boardHeaderHeight,
          minHeight: boardHeaderHeight,
          flexDirection: 'row',
          alignItems: 'center',
          paddingStart: 8,
          paddingEnd: 6,
          paddingVertical: 0,
          gap: 6,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, CONTROL_RADIUS),
        }}
      >
        <View accessibilityElementsHidden style={{ width: 12, alignItems: 'center' }}>
          <If
            when={reduceMotion()}
            else={<DisclosureChevron open={props.open} size={12} color={mutedFg()} />}
          >
            <Icon name={props.open ? 'down' : 'right'} size={12} color={mutedFg()} />
          </If>
        </View>
        <SidebarStatusMark
          testID={`board-bucket-status-${props.bucket}`}
          kind={() => bucketHeaderKind(props.bucket)}
          spin={() => !props.open && props.count > 0}
          surface="group"
          visible={props.visible}
          size={14}
        />
        <Text
          role="header"
          style={{
            ...resolveSectionHeaderStyle(theme(), 'group'),
            color: mutedFg(),
            ...SINGLE_LINE_TEXT,
            flex: 1,
            minWidth: 0,
          }}
        >
          {props.label}
        </Text>
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            fontVariant: ['tabular-nums'],
            color: mutedFg(),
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
  visible?: () => boolean;
  style?: Record<string, unknown>;
  contentStyle?: Record<string, unknown>;
}) {
  return (
    <List
      each={props.model().rows}
      keyExtractor={(row) => row.key}
      stickyHeaderIndices={props.model().stickyHeaderIndices}
      estimatedItemSize={boardRowHeight}
      style={props.style}
      contentStyle={props.contentStyle}
      fadingEdgeLength={{ end: 12 }}
    >
      {(row) => {
        const header = () => {
          const current = row();
          return current.kind === 'header' ? current : null;
        };
        const workRow = () => {
          const current = row();
          return current.kind === 'item' ? current : null;
        };
        return (
          <View>
            <If when={header()}>
              {(entry) => (
                <GroupHeader
                  bucket={entry().bucket}
                  label={sections[entry().bucket].label()}
                  count={entry().count}
                  open={!props.collapsed().has(entry().bucket)}
                  visible={props.visible}
                  toggle={() => props.toggleBucket(entry().bucket)}
                />
              )}
            </If>
            <If when={workRow()}>
              {(entry) => (
                <TaskRow
                  work={props.work}
                  item={() => entry().item}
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
  const name = () => work.appearance().displayName || tr('Baka');
  const toggleBucket = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleBoardBucket(bucket);
  };
  const groups = computed(() => groupWorkItems(blockedFirst(work.items())));
  const model = computed(() =>
    buildWorkListModel(groups(), BOARD_WORK_BUCKETS, work.boardCollapsedBuckets()),
  );
  const theme = () => useResolvedTheme();
  return (
    <If
      when={model().rows.length > 0}
      else={
        <View style={{ flex: 1, minHeight: 0, paddingHorizontal: CARD_GAP }}>
          <Text
            style={{
              ...captionStyle(theme()),
              padding: CARD_GAP,
              color: theme().surfaces.panel.foregrounds.muted,
            }}
          >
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
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingHorizontal: CARD_GAP, paddingBottom: CARD_GAP }}
      />
    </If>
  );
}

/** The tasks under Baka's own row: what waits for the person first, then what is running. */
export function createSidebarWorkSection(
  work: BakaWorkbench,
  sidebarVisible: () => boolean = () => true,
) {
  const groups = computed(() => groupSidebarWork(work.items()));
  const rows = computed(() =>
    buildSidebarWorkRows(groups(), work.sidebarOpenBuckets(), (item) => isOpenTask(work, item)),
  );
  const contentHeight = computed(() => sidebarWorkContentHeight(rows(), work));
  let previousHeight = untracked(contentHeight);
  let previousRowCount = untracked(() => rows().length);
  effect(() => {
    const nextHeight = contentHeight();
    const nextRowCount = rows().length;
    if (nextHeight !== previousHeight || nextRowCount !== previousRowCount) {
      previousHeight = nextHeight;
      previousRowCount = nextRowCount;
      animateDisclosure();
    }
  });
  const unfolded = () => rows().some((row) => row.kind === 'fold' && row.open);
  const boardOpen = () =>
    work.active() && work.isBakaSelected() && work.panel.current() === 'tasks';
  const boardLabel = () => (boardOpen() ? tr('Close task board') : tr('Open task board'));
  const toggle = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleSidebarBucket(bucket);
  };
  const foldLabel = (row: Extract<SidebarWorkRow, { kind: 'fold' }>) => {
    if (row.bucket === 'in_progress') return tr('{count} in progress', { count: row.count });
    return row.open ? tr('Show less') : tr('{count} more waiting for you', { count: row.count });
  };
  const boardButton = () => {
    const theme = () => useResolvedTheme();
    const iconColor = () => {
      const t = theme();
      const s = t.surfaces.canvas;
      const bg = s.background;
      const btn = resolveButtonRecipe(t, {
        emphasis: 'quiet',
        size: 'sm',
        surface: 'canvas',
        selected: boardOpen(),
      });
      const backdrops = [
        resolveOpaqueLayer(btn.backgroundColor, bg),
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ];
      return resolveReadableToneAcross(
        boardOpen() ? s.foregrounds.accentText : s.foregrounds.muted,
        backdrops,
        t,
      );
    };
    return (
      <Button
        emphasis="quiet"
        size="sm"
        surface="canvas"
        pressScale="icon"
        accessibilityLabel={boardLabel()}
        tooltip={<Tooltip content={boardLabel()} />}
        selected={boardOpen()}
        expanded={boardOpen()}
        onPress={work.openBoard}
        style={{
          width: isTouchIdiom() ? sidebarRowHeight() : 26,
          height: isTouchIdiom() ? sidebarRowHeight() : 26,
          minHeight: isTouchIdiom() ? sidebarRowHeight() : 26,
          paddingHorizontal: 0,
          paddingVertical: 0,
          marginEnd: 4,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, CONTROL_RADIUS),
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        }}
      >
        <Icon name="inspector" size={14} color={iconColor()} filled={boardOpen()} />
      </Button>
    );
  };
  const render = (height: () => number) => (
    <If when={rows().length > 0}>
      <View testID="sidebar-tasks-list" style={{ height: height(), minHeight: 0 }}>
        <List
          each={rows()}
          keyExtractor={(row) => row.key}
          estimatedItemSize={sidebarRowHeight()}
          accessibilityLabel={tr('Tasks')}
          fadingEdgeLength={{ end: 12 }}
          style={{ flex: 1, minHeight: 0 }}
        >
          {(row) => {
            const fold = () => {
              const current = row();
              return current.kind === 'fold' ? current : null;
            };
            const workRow = () => {
              const current = row();
              return current.kind === 'item' ? current : null;
            };
            return (
              <View>
                <If when={fold()}>
                  {(entry) => (
                    <SidebarFoldRow
                      label={foldLabel(entry())}
                      open={entry().open}
                      mark={
                        entry().bucket === 'in_progress'
                          ? () => (
                              <SidebarStatusMark
                                testID="sidebar-tasks-running"
                                kind={() => 'working'}
                                spin={() => !entry().open}
                                visible={sidebarVisible}
                              />
                            )
                          : undefined
                      }
                      toggle={() => toggle(entry().bucket)}
                    />
                  )}
                </If>
                <If when={workRow()}>
                  {(entry) => (
                    <TaskRow
                      work={work}
                      item={() => entry().item}
                      compact
                      visible={sidebarVisible}
                    />
                  )}
                </If>
              </View>
            );
          }}
        </List>
      </View>
    </If>
  );
  return { contentHeight, unfolded, boardButton, render };
}
