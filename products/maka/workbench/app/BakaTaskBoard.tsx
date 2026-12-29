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

import { computed, type JSX, List, platform, reduceMotion, signal, Text, View } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import { LoadingIndicator } from './Loading';
import { BakaComputer, handoffLabel } from './BakaTaskHeader';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import {
  BOARD_WORK_BUCKETS,
  buildWorkListModel,
  canHandOff,
  groupWorkItems,
  sameSession,
  selectAcceptTargets,
  SIDEBAR_WORK_BUCKETS,
  visibleBucketItems,
  type WorkBucket,
  type WorkBucketGroups,
  type WorkListModel,
  type WorkListRow,
  workRef,
} from './bakaWorkbenchCore';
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
  fontWeights,
  IconButton,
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
  ViewSegment,
  ViewSegmentGroup,
} from './ui';
import { ContextMenu } from './Workbench';

const sections = {
  needs_you: { label: () => tr('Needs you'), color: () => C.warning },
  to_review: { label: () => tr('To review'), color: () => C.success },
  in_progress: { label: () => tr('In progress'), color: () => C.accent },
  accepted: { label: () => tr('Done'), color: () => C.muted },
} satisfies Record<WorkBucket, { label(): string; color(): string }>;

const boardRowHeight = 36;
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

function sidebarItemHeight(work: BakaWorkbench, item: WorkItem): number {
  const base = sidebarRowHeight();
  return hasExternalComputers(work, item) ? base + compactSubtitleExtra : base;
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

function TaskRow(props: { work: BakaWorkbench; item(): WorkItem; compact?: boolean }) {
  const { work, item } = props;
  const clipped = signal(false);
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
  const canAccept = () => item().bucket === 'to_review' && work.enabled();
  const canMute = () => item().bucket === 'needs_you' && work.enabled();
  const canManage = () =>
    canAccept() || canMute() || hasActiveMember() || membersAvailable() || handoff();
  const failed = () => item().members.some((member) => member.failed);
  const status = () => sections[item().bucket];
  const rowHeight = () =>
    props.compact
      ? computers()
        ? sidebarRowHeight() + compactSubtitleExtra
        : sidebarRowHeight()
      : computers()
        ? 44
        : boardRowHeight;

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
          tooltip={textTooltip(() => (clipped() || computers() ? rowTitle() : undefined))}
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
            height: rowHeight(),
            ...(selected()
              ? props.compact
                ? sidebarSelectedRowStyle()
                : { backgroundColor: C.raised }
              : {}),
          }}
        >
          <View accessibilityElementsHidden style={{ width: 15, alignItems: 'center' }}>
            <If
              when={item().bucket === 'accepted'}
              else={
                <If
                  when={item().bucket === 'in_progress' && !reduceMotion()}
                  else={
                    <View
                      style={{
                        width: 7,
                        height: 7,
                        borderRadius: 999,
                        backgroundColor: status().color(),
                      }}
                    />
                  }
                >
                  <LoadingIndicator size={13} label={status().label()} color={status().color()} />
                </If>
              }
            >
              <Icon name="check" size={14} color={C.muted} />
            </If>
          </View>
          <View style={{ flex: 1, minWidth: 0 }}>
            <Text
              onTextLayout={({ lines }) =>
                clipped.set(
                  lines.length > 1 ||
                    (lines.length === 1 && lines[0].text.trimEnd() !== item().title.trimEnd()),
                )
              }
              style={{
                ...sidebarLabelStyle,
                ...singleLineText,
                color: !canOpen()
                  ? C.muted
                  : failed()
                    ? C.danger
                    : item().bucket === 'accepted'
                      ? C.secondary
                      : C.text,
              }}
            >
              {item().title}
            </Text>
            <If when={!!computers()}>
              <Text
                style={{
                  ...singleLineText,
                  lineHeight: 14,
                  fontSize: fontSizes.caption,
                  color: canOpen() ? C.secondary : C.warning,
                }}
              >
                {computers()}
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
      <If when={canAccept()}>
        <Action icon="check" label={tr('Mark as done')} select={() => work.accept(item())} />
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
  label: string;
  count: number;
  color: string;
  open: boolean;
  compact?: boolean;
  surface: 'chrome' | 'card';
  toggle(): void;
  onAcceptAll?: () => void;
  acceptingAll?: boolean;
}) {
  const rowHovered = signal(false);
  const actionHovered = signal(false);
  const actionFocused = signal(false);
  const rowHeight = () => (props.compact ? sidebarRowHeight() : boardHeaderHeight);
  const chevronSize = () => (props.compact ? 11 : 12);
  const headerLabel = () => tr('{label} ({count})', { label: props.label, count: props.count });
  const acceptAllLabel = () => tr('Accept all {section} tasks', { section: props.label });
  const hoverFill = () => (props.surface === 'chrome' ? stateLayer('quiet') : stateLayer('hover'));
  const actionActive = () => actionHovered() || actionFocused();

  return (
    <View
      style={{
        height: rowHeight(),
        backgroundColor: props.surface === 'chrome' ? C.chrome : C.card,
        justifyContent: 'center',
      }}
    >
      <View
        onMouseEnter={() => rowHovered.set(true)}
        onMouseLeave={() => {
          rowHovered.set(false);
          actionHovered.set(false);
        }}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          height: rowHeight(),
          borderRadius: radius(CONTROL_RADIUS),
          backgroundColor: rowHovered() && !actionHovered() ? hoverFill() : 'transparent',
        }}
      >
        <Button
          accessibilityLabel={headerLabel()}
          expanded={props.open}
          onPress={props.toggle}
          surface="bare"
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
          <View
            accessibilityElementsHidden
            style={{
              width: 7,
              height: 7,
              borderRadius: 999,
              backgroundColor: props.color,
              flexShrink: 0,
            }}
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
        </Button>
        <If when={Boolean(props.onAcceptAll)}>
          <View
            onMouseEnter={() => actionHovered.set(true)}
            onMouseLeave={() => actionHovered.set(false)}
            onFocusIn={() => actionFocused.set(true)}
            onFocusOut={() => actionFocused.set(false)}
            style={{ flexShrink: 0 }}
          >
            <Button
              accessibilityLabel={acceptAllLabel()}
              tooltip={textTooltip(acceptAllLabel)}
              busy={props.acceptingAll}
              disabled={props.acceptingAll}
              onPress={props.onAcceptAll}
              surface={props.surface === 'chrome' ? 'subtle' : 'quiet'}
              focusStyle={quietFocusStyle()}
              style={{
                height: 22,
                paddingHorizontal: 6,
                borderRadius: radius(6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text
                style={{
                  ...singleLineText,
                  fontSize: fontSizes.small,
                  lineHeight: 16,
                  fontWeight: fontWeights.medium,
                  color: actionActive() ? C.text : C.muted,
                }}
              >
                {tr('Accept all')}
              </Text>
            </Button>
          </View>
        </If>
        <View
          accessibilityElementsHidden
          onPress={props.toggle}
          style={{
            minWidth: 22,
            height: rowHeight(),
            paddingStart: 4,
            paddingEnd: 8,
            alignItems: 'flex-end',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Text
            style={{
              fontSize: fontSizes.small,
              fontVariant: ['tabular-nums'],
              color: C.muted,
            }}
          >
            {String(props.count)}
          </Text>
        </View>
      </View>
    </View>
  );
}

function WorkBucketList(props: {
  work: BakaWorkbench;
  model(): WorkListModel;
  reviewTargets(): readonly WorkItem[];
  collapsed(): ReadonlySet<WorkBucket>;
  toggleBucket(bucket: WorkBucket): void;
  onAcceptAll(): void;
  compact?: boolean;
  surface: 'chrome' | 'card';
  style?: Record<string, unknown>;
  contentStyle?: Record<string, unknown>;
  scrollbarInset?: { left?: number; right?: number };
}) {
  const acceptingAll = computed(() => {
    if (props.work.acceptingReview()) return true;
    const targets = props.reviewTargets();
    if (targets.length === 0) return false;
    return selectAcceptTargets(targets, props.work.pendingAcceptedVersions()).length === 0;
  });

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
      {(row) => (
        <Each of={[row()]} key={(entry) => entry.key}>
          {(entry) => {
            const kind = entry().kind;
            if (kind === 'header') {
              const bucket = (entry() as Extract<WorkListRow, { kind: 'header' }>).bucket;
              const section = sections[bucket];
              const count = () => {
                const current = entry();
                return current.kind === 'header' ? current.count : 0;
              };
              const open = () => !props.collapsed().has(bucket);
              const canAcceptAll = () =>
                bucket === 'to_review' &&
                count() > 0 &&
                props.reviewTargets().length > 0 &&
                props.work.enabled();
              return (
                <GroupHeader
                  label={section.label()}
                  color={section.color()}
                  count={count()}
                  open={open()}
                  compact={props.compact}
                  surface={props.surface}
                  toggle={() => props.toggleBucket(bucket)}
                  onAcceptAll={canAcceptAll() ? props.onAcceptAll : undefined}
                  acceptingAll={acceptingAll()}
                />
              );
            }
            if (kind === 'placeholder') {
              const previous = () =>
                (entry() as Extract<WorkListRow, { kind: 'placeholder' }>).previous;
              const placeholderHeight = () =>
                props.compact
                  ? sidebarItemHeight(props.work, previous())
                  : hasExternalComputers(props.work, previous())
                    ? 44
                    : boardRowHeight;
              return <View style={{ height: placeholderHeight(), pointerEvents: 'none' }} />;
            }
            return (
              <TaskRow
                work={props.work}
                item={() => (entry() as Extract<WorkListRow, { kind: 'item' }>).item}
                compact={props.compact}
              />
            );
          }}
        </Each>
      )}
    </List>
  );
}

export function BakaTaskBoard(props: {
  work: BakaWorkbench;
  close(): void;
  discoveries(): JSX.Element;
  newDiscovery?(): boolean;
  canLeave?(): boolean;
}) {
  const { work } = props;
  const name = () => work.appearance().displayName || tr('Baka');
  const discovery = signal(false);
  const toggleBucket = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleBoardBucket(bucket);
  };
  const groups = computed(() => groupWorkItems(work.items()));
  const model = computed(() =>
    buildWorkListModel(groups(), BOARD_WORK_BUCKETS, work.boardCollapsedBuckets()),
  );
  const reviewTargets = computed(() => visibleBucketItems(groups(), 'to_review'));
  const segment = { height: 28, flex: 1, minWidth: 0, alignItems: 'center' } as const;
  const segmentText = {
    ...singleLineText,
    fontSize: fontSizes.small,
    fontWeight: fontWeights.medium,
  };
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <View
        style={{
          flexDirection: 'row',
          paddingHorizontal: CARD_GAP,
          paddingTop: CARD_GAP,
          gap: CARD_GAP,
          alignItems: 'center',
        }}
      >
        <Icon name="inspector" size={15} color={C.secondary} />
        <Text
          tooltip={textTooltip(name)}
          style={{
            ...sidebarLabelStyle,
            ...singleLineText,
            minWidth: 0,
            flexShrink: 1,
            color: C.text,
            fontWeight: fontWeights.semibold,
          }}
        >
          {name()}
        </Text>
        <BakaComputer work={work} rootId={work.managerRootId()} />
        <View style={{ flex: 1 }} />
        <If when={!discovery()}>
          <IconButton
            icon="plus"
            label={tr('New task')}
            disabled={!work.canNewTask()}
            onPress={work.newTask}
          />
        </If>
        <IconButton icon="close" label={tr('Close')} onPress={props.close} />
      </View>
      <View style={{ padding: CARD_GAP }}>
        <ViewSegmentGroup accessibilityLabel={tr('Tasks and discovery')}>
          <ViewSegment
            label={tr('Tasks')}
            style={segment}
            textStyle={segmentText}
            selected={!discovery()}
            onPress={() => {
              if (discovery() && props.canLeave?.() !== false) discovery.set(false);
            }}
          />
          <ViewSegment
            label={tr('Discovery')}
            style={segment}
            textStyle={segmentText}
            selected={discovery()}
            onPress={() => discovery.set(true)}
          />
          <If when={props.newDiscovery?.()}>
            <View
              style={{
                position: 'absolute',
                end: 10,
                top: 7,
                width: 6,
                height: 6,
                borderRadius: 999,
                backgroundColor: C.accent,
                pointerEvents: 'none',
              }}
            />
          </If>
        </ViewSegmentGroup>
      </View>
      <If when={!discovery()} else={props.discoveries()}>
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
            reviewTargets={reviewTargets}
            collapsed={work.boardCollapsedBuckets}
            toggleBucket={toggleBucket}
            onAcceptAll={() => void work.acceptAllReview(reviewTargets())}
            surface="card"
            style={{ flex: 1, minHeight: 0 }}
            contentStyle={{ paddingHorizontal: CARD_GAP, paddingBottom: CARD_GAP }}
          />
        </If>
      </If>
    </View>
  );
}

export function createSidebarWorkSection(work: BakaWorkbench, hovered: () => boolean) {
  let releasedEpoch = 0;
  const releaseEpoch = signal(0);
  const groups = computed<WorkBucketGroups>((previous) => {
    const epoch = releaseEpoch();
    const keepHeld = hovered() && epoch === releasedEpoch;
    releasedEpoch = epoch;
    return groupWorkItems(work.items(), keepHeld ? previous : undefined);
  });
  const model = computed(() =>
    buildWorkListModel(groups(), SIDEBAR_WORK_BUCKETS, work.sidebarCollapsedBuckets()),
  );
  const reviewTargets = computed(() => visibleBucketItems(groups(), 'to_review'));
  const visible = () => model().rows.length > 0;
  const expanded = () => !work.sidebarTasksCollapsed();
  const headerHeight = () => sidebarRowHeight();
  const contentHeight = () => estimateSidebarWorkContentHeight(model().rows, work);
  const toggleSection = () => {
    animateDisclosure();
    work.toggleSidebarTasks();
  };
  const toggleBucket = (bucket: WorkBucket) => {
    animateDisclosure();
    work.toggleSidebarBucket(bucket);
  };
  const acceptAll = () => {
    const targets = reviewTargets();
    void work.acceptAllReview(targets).then(() => {
      releaseEpoch.update((n) => n + 1);
    });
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
            accessibilityLabel={tr('Open task board')}
            tooltip={textTooltip(() => tr('Open task board'))}
            onPress={work.openBoard}
            style={{
              width: isTouchIdiom() ? headerHeight() : 26,
              height: isTouchIdiom() ? headerHeight() : 26,
              borderRadius: radius(CONTROL_RADIUS),
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="inspector" size={14} color={C.muted} />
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
              reviewTargets={reviewTargets}
              collapsed={work.sidebarCollapsedBuckets}
              toggleBucket={toggleBucket}
              onAcceptAll={acceptAll}
              compact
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
