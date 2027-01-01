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

import {
  computed,
  fontScale,
  keyboardFrame,
  platform,
  reduceMotion,
  Scroll,
  signal,
  type Signal,
  Text,
  token,
  View,
  windowSize,
} from 'nsh';
import { ContextMenu, Dialog, MenuButton, type MenuButtonItem } from 'nsh/base';
import {
  hasAgentEndpoint,
  type AgentWorkBucket,
  type AgentWorkItem,
  type AgentWorkMember,
} from '../../bridge';
import { formatCount, tr } from '../../locale';
import {
  enabledAccessibilityActions,
  pickPrimaryWorkMember,
  showManualBadge,
  sortWorkMembers,
  workMemberMenuId,
  workItemActions,
  workMemberStatusKey,
  type BakaWorkAction,
  type BakaWorkGroups,
  type BakaWorkItemAvailability,
  type BakaWorkMemberTarget,
} from '../../state/bakaWorkItems';
import { activeHostInfo, hostById, showToast } from '../../state/hostPool';
import {
  changeHostBakaWorkItem,
  hostBakaWorkError,
  retryHostBakaWorkItems,
} from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  BannerNotice,
  Button,
  GroupDivider,
  Icon,
  InsetGroup,
  StatusDot,
  glassContentPressStyle,
  glassSurfaceStyle,
  useLiquidGlass,
} from '../../ui';
import { sheetInsets } from '../../ui/SheetHeader';
import { familyDetent } from './familyRows';

const taskTarget = platform.os === 'android' ? 48 : spacing.rowMinHeight;

export function bakaWorkBucketLabel(bucket: AgentWorkBucket): string {
  switch (bucket) {
    case 'needs_you':
      return tr('Needs you');
    case 'in_progress':
      return tr('In progress');
    case 'done':
      return tr('Work bucket: Done');
  }
}

export function bakaWorkActionMenuItems(
  item: Pick<AgentWorkItem, 'id' | 'mode' | 'bucket' | 'mutedNeedsYou' | 'members'>,
  generation: number | undefined,
  target?: BakaWorkMemberTarget,
  busy = false,
  isOnline?: (rootId: string) => boolean,
  availability?: BakaWorkItemAvailability,
): { items: MenuButtonItem[]; lookup: Map<string, BakaWorkAction> } {
  const lookup = new Map<string, BakaWorkAction>();
  if (generation === undefined) return { items: [], lookup };
  const items: MenuButtonItem[] = [];
  for (const action of workItemActions(item, { target, isOnline, availability })) {
    if (action.kind === 'set_mode') {
      const id = `work-mode:${item.id}:${action.mode}:${generation}`;
      lookup.set(id, action);
      items.push({
        id,
        label: action.mode === 'direct' ? tr('Take over') : tr('Hand back to Baka'),
        icon: action.mode === 'direct' ? 'hand.raised' : 'arrow.uturn.left',
        disabled: busy,
      });
    } else if (action.kind === 'mute_needs_you') {
      const id = `work-mute:${item.id}:${action.muted ? '1' : '0'}:${generation}`;
      lookup.set(id, action);
      items.push({
        id,
        label: action.muted ? tr('Mute reminder') : tr('Unmute reminder'),
        icon: action.muted ? 'bell.slash' : 'bell',
        disabled: busy,
      });
    } else if (action.kind === 'detach_item') {
      const id = `work-detach-item:${action.id}:${generation}`;
      lookup.set(id, action);
      items.push({
        id,
        label: tr('Move to Chats'),
        icon: 'bubble.left.and.bubble.right',
        disabled: busy,
      });
    } else {
      const id = `work-detach:${action.rootId}:${action.sessionId}:${generation}`;
      lookup.set(id, action);
      items.push({
        id,
        label: tr('Move to Chats'),
        icon: 'bubble.left.and.bubble.right',
        disabled: busy,
      });
    }
  }
  return { items, lookup };
}

export async function performBakaWorkAction(
  rootId: string,
  generation: number | undefined,
  action: BakaWorkAction,
): Promise<boolean> {
  if (generation === undefined || activeHostInfo(rootId)?.generation !== generation) {
    showToast(tr('Refresh and try again.'));
    return false;
  }
  try {
    if (action.kind === 'set_mode') {
      await changeHostBakaWorkItem(
        rootId,
        { kind: 'set_mode', id: action.id, mode: action.mode },
        generation,
      );
    } else if (action.kind === 'mute_needs_you') {
      await changeHostBakaWorkItem(
        rootId,
        { kind: 'mute_needs_you', id: action.id, muted: action.muted },
        generation,
      );
    } else if (action.kind === 'detach_item') {
      await changeHostBakaWorkItem(rootId, { kind: 'detach_item', id: action.id }, generation);
    } else {
      await changeHostBakaWorkItem(
        rootId,
        { kind: 'detach', rootId: action.rootId, sessionId: action.sessionId },
        generation,
      );
    }
    return true;
  } catch (cause) {
    showToast(cause instanceof Error ? cause.message : String(cause));
    return false;
  }
}

export function BakaTaskButton(props: { groups: BakaWorkGroups; onPress: () => void }) {
  const lead = () => props.groups.leadItem;
  const needsYou = () => props.groups.needsYou;
  const inProgress = () => props.groups.inProgress;
  const fullSummary = () =>
    [
      needsYou() && tr('{count} needs you', { count: formatCount(needsYou()) }),
      inProgress() && tr('{count} in progress', { count: formatCount(inProgress()) }),
    ]
      .filter(Boolean)
      .join(' · ');
  const compactSummary = () => {
    if (needsYou() > 0) return tr('{count} needs you', { count: formatCount(needsYou()) });
    if (inProgress() > 0) return tr('{count} in progress', { count: formatCount(inProgress()) });
    return '';
  };
  const title = () => [tr('Tasks'), lead()?.title].filter(Boolean).join(' · ');
  const dotKind = () => (needsYou() ? 'waiting' : 'working');
  return (
    <Button
      testID="baka-tasks"
      accessibilityLabel={[tr('Tasks'), fullSummary(), lead()?.title].filter(Boolean).join(' · ')}
      activeStyle={glassContentPressStyle()}
      onPress={props.onPress}
      style={{
        ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
        flexDirection: 'row',
        alignItems: 'center',
        minHeight: taskTarget,
        paddingHorizontal: 14,
        gap: 8,
        marginBottom: 6,
      }}
    >
      <StatusDot kind={dotKind()} />
      <Text
        testID="baka-tasks-title"
        style={{
          ...type.subheadlineMedium,
          color: token('glass-foreground'),
          flex: 1,
          minWidth: 0,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {title()}
      </Text>
      <If when={compactSummary()}>
        {(text) => (
          <Text
            testID="baka-tasks-summary"
            style={{
              ...type.footnote,
              color: token(needsYou() ? 'warning-ink' : 'glass-muted'),
              flexShrink: 0,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {text()}
          </Text>
        )}
      </If>
      <Icon name="chevronRight" color={token('glass-muted')} size={14} />
    </Button>
  );
}

function BakaWorkRow(props: {
  rootId: string;
  generation: () => number | undefined;
  item: AgentWorkItem;
  divider: boolean;
  onOpen: (item: AgentWorkItem, member: AgentWorkMember) => void;
  onReference?: (member: AgentWorkMember, title: string) => void;
}) {
  const isHostReachable = (targetRootId: string) =>
    hasAgentEndpoint(activeHostInfo(targetRootId)) &&
    (targetRootId === props.rootId || hostById(targetRootId) != null);
  const openTarget = computed(() =>
    pickPrimaryWorkMember(props.item, (member) => isHostReachable(member.rootId)),
  );
  const displayMember = computed(() => openTarget() ?? pickPrimaryWorkMember(props.item));
  const unavailable = () => props.item.members.length > 0 && !openTarget();
  const memberItems = computed(() =>
    sortWorkMembers(props.item.members).map((member) => {
      const host = hostById(member.rootId);
      const status = workMemberStatusKey(member);
      const connection = activeHostInfo(member.rootId);
      const remote = member.rootId !== props.rootId;
      const availability =
        remote && !host
          ? tr('Unavailable')
          : !connection
            ? tr('Offline')
            : !hasAgentEndpoint(connection)
              ? tr('Unavailable')
              : undefined;
      const detail = [remote && host?.hostName, availability, status && tr(status)]
        .filter(Boolean)
        .join(' · ');
      return {
        id: workMemberMenuId(member.rootId, member.sessionId),
        label: platform.os === 'ios' || !detail ? member.title : member.title + ' · ' + detail,
        subtitle: platform.os === 'ios' && detail ? detail : undefined,
        disabled: !isHostReachable(member.rootId),
        member,
      };
    }),
  );
  const manual = () => showManualBadge(props.item);
  const busy = signal(false);
  const menu = computed(() =>
    bakaWorkActionMenuItems(props.item, props.generation(), undefined, busy(), isHostReachable),
  );
  const selectMenu = (id: string) => {
    if (busy()) return;
    const action = menu().lookup.get(id);
    if (!action) return showToast(tr('Refresh and try again.'));
    busy.set(true);
    void performBakaWorkAction(props.rootId, props.generation(), action).finally(() =>
      busy.set(false),
    );
  };
  const computerTag = () => {
    const member = displayMember();
    if (!member || member.rootId === props.rootId) return undefined;
    const host = hostById(member.rootId);
    if (!host) return tr('Unavailable');
    const conn = activeHostInfo(member.rootId);
    if (!conn) return host.hostName + ' · ' + tr('Offline');
    return hasAgentEndpoint(conn) ? host.hostName : host.hostName + ' · ' + tr('Unavailable');
  };
  const detail = () => {
    const member = displayMember();
    const computer = computerTag();
    const count =
      props.item.members.length > 1
        ? tr('{count} chats', { count: formatCount(props.item.members.length) })
        : undefined;
    const preview = member?.preview?.replace(/\s+/g, ' ').trim();
    const statusKey = member && workMemberStatusKey(member);
    const status = statusKey ? tr(statusKey) : undefined;
    return [computer, count, preview || status].filter(Boolean).join(' · ');
  };
  const rowLabel = () =>
    [
      bakaWorkBucketLabel(props.item.bucket),
      props.item.title,
      manual() ? tr('Manual') : undefined,
      detail(),
    ]
      .filter(Boolean)
      .join(' · ');
  const mainStyle = {
    flex: 1,
    minWidth: 0,
    minHeight: spacing.rowMinHeight,
    paddingLeft: spacing.pageX,
    paddingRight: 0,
    paddingVertical: 11,
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    gap: 10,
  };
  const renderMainBody = () => (
    <>
      <View
        accessibilityElementsHidden
        style={{ width: 18, alignItems: 'center', justifyContent: 'center', flexShrink: 0 }}
      >
        <If when={props.item.bucket === 'needs_you'}>
          <Icon name="warning" size={16} color={token('warning-ink')} />
        </If>
        <If when={props.item.bucket === 'in_progress'}>
          <StatusDot kind="working" />
        </If>
        <If when={props.item.bucket === 'done'}>
          <Icon name="checkCircle" size={15} color={token('muted-foreground')} />
        </If>
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Text
            style={{
              ...type.body,
              color: token(unavailable() ? 'muted-foreground' : 'foreground'),
              flexShrink: 1,
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {props.item.title}
          </Text>
          <If when={manual()}>
            <View
              style={{
                paddingHorizontal: 6,
                paddingVertical: 1.5,
                borderRadius: 6,
                borderCurve: 'continuous',
                backgroundColor: token('surface-muted'),
                flexShrink: 0,
              }}
            >
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Manual')}
              </Text>
            </View>
          </If>
        </View>
        <If when={detail()}>
          {(text) => (
            <Text
              style={{
                ...type.footnote,
                color: token(
                  unavailable()
                    ? 'warning-ink'
                    : props.item.bucket === 'needs_you'
                      ? 'warning-ink'
                      : 'muted-foreground',
                ),
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {text()}
            </Text>
          )}
        </If>
      </View>
    </>
  );
  const accessibilityActions = () => (busy() ? [] : enabledAccessibilityActions(menu().items));
  const rowContent = (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, paddingRight: 6 }}>
      <If
        when={openTarget()}
        else={
          <View
            testID={'baka-work-row:' + props.item.id}
            accessible
            accessibilityLabel={rowLabel()}
            accessibilityState={unavailable() ? { disabled: true } : undefined}
            accessibilityActions={accessibilityActions()}
            onAccessibilityAction={({ actionName }) => selectMenu(actionName)}
            style={mainStyle}
          >
            {renderMainBody()}
          </View>
        }
      >
        {(member) => (
          <If
            when={props.item.members.length > 1}
            else={
              <Button
                testID={'baka-work-row:' + props.item.id}
                accessibilityLabel={rowLabel()}
                accessibilityActions={accessibilityActions()}
                onAccessibilityAction={({ actionName }) => selectMenu(actionName)}
                onPress={() => props.onOpen(props.item, member())}
                style={mainStyle}
              >
                {renderMainBody()}
              </Button>
            }
          >
            <MenuButton
              testID={'baka-work-row:' + props.item.id}
              accessibilityLabel={rowLabel()}
              accessibilityActions={accessibilityActions()}
              onAccessibilityAction={({ actionName }) => selectMenu(actionName)}
              items={memberItems().map(({ id, label, subtitle, disabled }) => ({
                id,
                label,
                subtitle,
                disabled,
              }))}
              onSelect={({ id }) => {
                const target = memberItems().find((entry) => entry.id === id);
                if (target && !target.disabled && isHostReachable(target.member.rootId))
                  props.onOpen(props.item, target.member);
              }}
              style={mainStyle}
            >
              {renderMainBody()}
            </MenuButton>
          </If>
        )}
      </If>
      <If when={props.onReference && displayMember()}>
        <Button
          testID={'baka-reference:' + props.item.id}
          accessibilityLabel={tr('Add a reference') + ' · ' + props.item.title}
          accessibilityHint={tr('Insert into input')}
          pressScale="icon"
          onPress={() => {
            const target = displayMember();
            if (target) props.onReference?.(target, props.item.title);
          }}
          style={{
            height: taskTarget,
            width: taskTarget,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...type.headline, color: token('muted-foreground') }}>@</Text>
        </Button>
      </If>
      <If when={menu().items.length > 0}>
        <MenuButton
          testID={'baka-work-menu:' + props.item.id}
          accessibilityLabel={tr('More') + ' · ' + props.item.title}
          title={props.item.title}
          disabled={busy()}
          items={menu().items}
          onSelect={({ id }) => selectMenu(id)}
          style={{
            height: taskTarget,
            width: taskTarget,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="more" size={17} color={token('muted-foreground')} />
        </MenuButton>
      </If>
    </View>
  );
  return (
    <View>
      <ContextMenu
        disabled={busy() || menu().items.length === 0}
        items={menu().items}
        onSelect={({ id }) => selectMenu(id)}
        trigger={rowContent}
      />
      <If when={props.divider}>
        <GroupDivider />
      </If>
    </View>
  );
}

export function BakaWorkSheet(props: {
  rootId: string;
  groups: () => BakaWorkGroups;
  onOpenMember: (item: AgentWorkItem, member: AgentWorkMember) => void;
  onReference?: (member: AgentWorkMember, title: string) => void;
  onNewTask?: (mode: 'delegate' | 'direct') => void;
  onClose: () => void;
}) {
  const open = signal(true);
  const doneExpanded = signal(false);
  const collapsed = signal<ReadonlySet<AgentWorkBucket>>(new Set(['done']));
  let action: (() => void) | undefined;
  const finish = (next?: () => void) => {
    if (!open()) return;
    action = next;
    open.set(false);
  };
  const generation = computed(() => activeHostInfo(props.rootId)?.generation);
  const visibleRows = () => {
    const groups = props.groups();
    if (platform.os === 'ios')
      return groups.buckets.reduce(
        (count, group) => count + 1 + (collapsed().has(group.bucket) ? 0 : group.items.length),
        0,
      );
    return groups.activeCount + (groups.done ? (doneExpanded() ? groups.done : 1) : 0);
  };
  const detent = () =>
    familyDetent(
      Math.max(1, visibleRows()),
      windowSize().height,
      fontScale(),
      keyboardFrame().height,
    );
  return (
    <Dialog
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      open={open()}
      accessibilityLabel={tr('Tasks')}
      detents={[detent()]}
      grabber
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) finish();
      }}
      onClose={() => {
        const next = action;
        action = undefined;
        props.onClose();
        next?.();
      }}
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: platform.os === 'android' ? token('grouped-bg') : undefined,
      }}
    >
      <BakaWorkContent
        rootId={props.rootId}
        generation={generation}
        groups={props.groups}
        doneExpanded={doneExpanded}
        collapsed={collapsed}
        onNewTask={props.onNewTask ? (mode) => finish(() => props.onNewTask!(mode)) : undefined}
        onOpen={(item, member) => finish(() => props.onOpenMember(item, member))}
        onReference={
          props.onReference
            ? (member, title) => finish(() => props.onReference!(member, title))
            : undefined
        }
        onClose={() => finish()}
      />
    </Dialog>
  );
}

export function BakaWorkContent(props: {
  rootId: string;
  generation: () => number | undefined;
  groups: () => BakaWorkGroups;
  doneExpanded: ReturnType<typeof signal<boolean>>;
  collapsed?: Signal<ReadonlySet<AgentWorkBucket>>;
  onOpen: (item: AgentWorkItem, member: AgentWorkMember) => void;
  onReference?: (member: AgentWorkMember, title: string) => void;
  onNewTask?: (mode: 'delegate' | 'direct') => void;
  onClose: () => void;
}) {
  const layout = sheetInsets();
  const workError = () => hostBakaWorkError(props.rootId);
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        ...layout.extraGutters(),
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        paddingBottom: 'env(keyboard-inset-height)',
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          flexShrink: 0,
          paddingHorizontal: spacing.pageX,
          paddingVertical: 6,
          gap: 12,
        }}
      >
        <Text
          role="header"
          style={{
            ...type.headline,
            flex: 1,
            minWidth: 0,
            color: token('foreground'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {tr('Tasks')}
        </Text>
        <If when={platform.os === 'ios' && !!props.onNewTask}>
          <MenuButton
            testID="baka-work-new-task"
            accessibilityLabel={tr('New Task')}
            title={tr('New Task')}
            disabled={!hasAgentEndpoint(activeHostInfo(props.rootId))}
            items={[
              { id: 'delegate', label: tr('Hand to Baka'), icon: 'arrow.turn.up.right' },
              { id: 'direct', label: tr("I'll handle it"), icon: 'hand.raised' },
            ]}
            onSelect={({ id }) => {
              if (!hasAgentEndpoint(activeHostInfo(props.rootId))) return;
              if (id === 'delegate' || id === 'direct') props.onNewTask?.(id);
            }}
            style={{
              width: 44,
              height: 44,
              ...glassSurfaceStyle(22, { interactive: true }),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="plus" size={20} color={token('foreground')} />
          </MenuButton>
        </If>
        <Button
          bare
          accessibilityLabel={tr('Close')}
          activeStyle={
            useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
          }
          onPress={props.onClose}
          style={{
            width: 44,
            height: 44,
            ...glassSurfaceStyle(22, { interactive: true }),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={20} color={token('foreground')} />
        </Button>
      </View>
      <Scroll
        testID="baka-work-sheet"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingTop: 4, paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
      >
        <If when={workError()}>
          {(error) => (
            <View style={{ marginBottom: 16 }}>
              <BannerNotice
                source={tr('Tasks')}
                title={error()}
                tone="destructive"
                actionLabel={tr('Retry')}
                onAction={() => retryHostBakaWorkItems(props.rootId)}
              />
            </View>
          )}
        </If>
        <If
          when={props.groups().buckets.length > 0}
          else={
            <If when={!workError()}>
              <Text
                style={{
                  ...type.footnote,
                  color: token('muted-foreground'),
                  paddingHorizontal: spacing.pageX + 16,
                  paddingVertical: 12,
                }}
              >
                {tr('No tasks')}
              </Text>
            </If>
          }
        >
          <Each of={props.groups().buckets} key={(group) => group.bucket}>
            {(group) => {
              const isDone = () => group().bucket === 'done';
              const expanded = () =>
                platform.os === 'ios' && props.collapsed
                  ? !props.collapsed().has(group().bucket)
                  : !isDone() || props.doneExpanded();
              const toggle = () => {
                if (platform.os === 'ios' && props.collapsed) {
                  props.collapsed.update((previous) => {
                    const next = new Set(previous);
                    if (next.has(group().bucket)) next.delete(group().bucket);
                    else next.add(group().bucket);
                    return next;
                  });
                } else props.doneExpanded.update((value) => !value);
              };
              const headerLabel = () =>
                bakaWorkBucketLabel(group().bucket) +
                ' (' +
                formatCount(group().items.length) +
                ')';
              return (
                <View>
                  <If
                    when={isDone() || (platform.os === 'ios' && !!props.collapsed)}
                    else={
                      <Text
                        role="header"
                        style={{
                          ...type.subheadlineMedium,
                          color: token(
                            group().bucket === 'needs_you' ? 'warning-ink' : 'muted-foreground',
                          ),
                          paddingHorizontal: spacing.pageX + 16,
                          paddingBottom: 6,
                        }}
                      >
                        {headerLabel()}
                      </Text>
                    }
                  >
                    <Button
                      testID={'baka-work-' + group().bucket.replace('_', '-') + '-toggle'}
                      accessibilityLabel={headerLabel()}
                      accessibilityState={{ expanded: expanded() }}
                      onPress={toggle}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                        minHeight: spacing.rowMinHeight,
                        paddingHorizontal: spacing.pageX + 16,
                        paddingBottom: expanded() ? 6 : 0,
                      }}
                    >
                      <Icon
                        name={expanded() ? 'chevronDown' : 'chevronRight'}
                        size={13}
                        color={token('muted-foreground')}
                      />
                      <Text
                        role="header"
                        style={{
                          ...type.subheadlineMedium,
                          color: token(
                            group().bucket === 'needs_you' ? 'warning-ink' : 'muted-foreground',
                          ),
                        }}
                      >
                        {headerLabel()}
                      </Text>
                    </Button>
                  </If>
                  <If when={expanded()}>
                    <InsetGroup elevated>
                      <Each of={group().items} key={(item) => item.id}>
                        {(item, index) => (
                          <BakaWorkRow
                            rootId={props.rootId}
                            generation={props.generation}
                            item={item()}
                            divider={index() + 1 < group().items.length}
                            onOpen={props.onOpen}
                            onReference={props.onReference}
                          />
                        )}
                      </Each>
                    </InsetGroup>
                  </If>
                </View>
              );
            }}
          </Each>
        </If>
      </Scroll>
    </View>
  );
}
