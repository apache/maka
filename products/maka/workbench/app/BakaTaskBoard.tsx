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

import { computed, type JSX, List, platform, reduceMotion, Scroll, signal, Text, View } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import { LoadingIndicator } from './Loading';
import { BakaComputer, handoffLabel } from './BakaTaskHeader';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import {
  type Attention,
  attentionItems,
  canHandOff,
  sameSession,
  workRef,
} from './bakaWorkbenchCore';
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
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  sidebarLabelStyle,
  sidebarSelectedRowStyle,
  sectionHeaderTextStyle,
  singleLineText,
  textTooltip,
  ViewSegment,
  ViewSegmentGroup,
} from './ui';
import { ContextMenu } from './Workbench';

const sections = {
  needs_you: { label: () => tr('Needs you'), color: () => C.warning },
  in_progress: { label: () => tr('In progress'), color: () => C.accent },
  to_review: { label: () => tr('To review'), color: () => C.success },
  accepted: { label: () => tr('Done'), color: () => C.muted },
} satisfies Record<WorkItem['bucket'], { label(): string; color(): string }>;
const buckets = Object.keys(sections) as WorkItem['bucket'][];
const boardRowHeight = 36;
const compactRowHeight = 32;
const headerHeight = 32;
const emptyRowStyle = { height: compactRowHeight, pointerEvents: 'none' } as const;
const rowStyle = () => ({
  flexDirection: 'row' as const,
  alignItems: 'center' as const,
  paddingHorizontal: 8,
  gap: 8,
  borderRadius: radius(CONTROL_RADIUS),
});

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
  const canAccept = () => item().bucket === 'to_review';
  const canMute = () => item().bucket === 'needs_you' || item().mutedNeedsYou;
  const canManage = () =>
    work.enabled() && canOpen() && (hasActiveMember() || canAccept() || canMute());
  const status = () => sections[item().bucket];
  const failed = computed(
    () => item().bucket === 'needs_you' && item().members.some((member) => member.failed),
  );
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
            height: props.compact ? compactRowHeight : boardRowHeight,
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
                        borderRadius: 4,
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
                  : !props.compact && failed()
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
          <If when={props.compact}>
            <Text
              style={{
                ...singleLineText,
                maxWidth: 68,
                flexShrink: 1,
                textAlign: 'right',
                fontSize: fontSizes.small,
                color: failed() ? C.danger : status().color(),
              }}
            >
              {status().label()}
            </Text>
          </If>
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
  color?: string;
  open?: boolean;
  toggle?(): void;
}) {
  return (
    <View
      role={props.toggle ? 'button' : 'header'}
      focusable={!!props.toggle}
      accessibilityLabel={`${props.label} (${props.count})`}
      accessibilityState={props.toggle ? { expanded: props.open } : undefined}
      onPress={props.toggle}
      focusStyle={quietFocusStyle()}
      hoverStyle={props.toggle ? quietHoverStyle() : undefined}
      style={{ ...rowStyle(), gap: 6, height: headerHeight }}
    >
      <View style={{ width: 12, alignItems: 'center' }}>
        <If
          when={!!props.toggle}
          else={
            <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: props.color }} />
          }
        >
          <If
            when={reduceMotion()}
            else={<DisclosureChevron open={!!props.open} size={12} color={C.muted} />}
          >
            <Icon name={props.open ? 'down' : 'right'} size={12} color={C.muted} />
          </If>
        </If>
      </View>
      <Text
        style={{
          ...sectionHeaderTextStyle(),
          ...singleLineText,
          flex: 1,
        }}
      >
        {props.label}
      </Text>
      <Text style={{ fontSize: fontSizes.small, fontVariant: ['tabular-nums'], color: C.muted }}>
        {String(props.count)}
      </Text>
    </View>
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
  const doneOpen = signal(false);
  const toggleDone = () => {
    animateDisclosure();
    doneOpen.set(!doneOpen());
  };
  const groups = computed(() => {
    const result: Record<WorkItem['bucket'], WorkItem[]> = {
      needs_you: [],
      in_progress: [],
      to_review: [],
      accepted: [],
    };
    for (const item of work.items()) result[item.bucket].push(item);
    return result;
  });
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
        <Icon name="queue" size={15} color={C.secondary} />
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
                borderRadius: 3,
                backgroundColor: C.accent,
                pointerEvents: 'none',
              }}
            />
          </If>
        </ViewSegmentGroup>
      </View>
      <If when={!discovery()} else={props.discoveries()}>
        <Scroll
          style={{ flex: 1, minHeight: 0 }}
          contentStyle={{ paddingHorizontal: CARD_GAP, paddingBottom: CARD_GAP, gap: CARD_GAP }}
          fadingEdgeLength={12}
        >
          <If when={!work.items().length}>
            <Text style={{ ...captionTextStyle, padding: CARD_GAP, color: C.muted }}>
              {tr('Tasks {name} is tracking appear here.', { name: name() })}
            </Text>
          </If>
          <Each of={buckets} key={(bucket) => bucket}>
            {(bucket) => {
              const done = bucket() === 'accepted';
              const section = sections[bucket()];
              const items = () => groups()[bucket()];
              return (
                <If when={items().length > 0}>
                  <View>
                    <GroupHeader
                      label={section.label()}
                      color={section.color()}
                      count={items().length}
                      open={doneOpen()}
                      toggle={done ? toggleDone : undefined}
                    />
                    <If when={!done || doneOpen()}>
                      <List
                        viewport="parent"
                        each={items()}
                        keyExtractor={(item) => item.id}
                        estimatedItemSize={boardRowHeight}
                      >
                        {(item) => (
                          <Each of={[item()]} key={(row) => row.id}>
                            {(row) => <TaskRow work={work} item={row} />}
                          </Each>
                        )}
                      </List>
                    </If>
                  </View>
                </If>
              );
            }}
          </Each>
        </Scroll>
      </If>
    </View>
  );
}

function BoardLink(props: { label: string; open(): void }) {
  return (
    <Button
      accessibilityLabel={props.label}
      onPress={props.open}
      surface="subtle"
      style={{ ...rowStyle(), height: compactRowHeight }}
    >
      <Text
        style={{
          ...sidebarLabelStyle,
          ...singleLineText,
          flex: 1,
          color: C.secondary,
          fontVariant: ['tabular-nums'],
        }}
      >
        {props.label}
      </Text>
      <Icon name="right" size={12} color={C.muted} />
    </Button>
  );
}

export function BakaAttention(props: { work: BakaWorkbench; hovered(): boolean }) {
  const { work } = props;
  const attention = computed<Attention>((previous) =>
    attentionItems(work.items(), props.hovered() ? previous : undefined),
  );
  const open = signal(true);
  const toggle = () => {
    animateDisclosure();
    open.set(!open());
  };
  return (
    <If when={attention().items.length || attention().links.length}>
      <View style={{ marginTop: 8 }}>
        <If
          when={attention().count}
          else={<View style={{ height: headerHeight, pointerEvents: 'none' }} />}
        >
          <GroupHeader
            label={tr('Tasks')}
            count={attention().count}
            open={open()}
            toggle={toggle}
          />
        </If>
        <If when={open()}>
          <Each of={attention().items} key={(item, index) => item?.id ?? index}>
            {(item) => (
              <If when={item()} else={<View style={emptyRowStyle} />}>
                {(row) => <TaskRow work={work} item={row} compact />}
              </If>
            )}
          </Each>
          <Each of={attention().links} key="index">
            {(link) => (
              <If when={link()} else={<View style={emptyRowStyle} />}>
                {(row) => (
                  <BoardLink
                    label={
                      row().kind === 'more'
                        ? tr('{count} more', { count: row().count })
                        : tr('In progress ({count})', { count: row().count })
                    }
                    open={work.openBoard}
                  />
                )}
              </If>
            )}
          </Each>
        </If>
      </View>
    </If>
  );
}
