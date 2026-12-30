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
  cleanup,
  computed,
  effect,
  fontScale,
  LayoutAnimation,
  reduceMotion,
  safeAreaInsets,
  Scroll,
  type Signal,
  signal,
  Text,
  token,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { AlertDialog, Sheet } from 'nsh/base';
import { formatCount, tr } from '../../locale';
import { showToast } from '../../state/hostPool';
import { hapticImpact, hapticSelection } from '../../state/preferences';
import type { RemovalChoice } from '../../state/sessionCatalogCore';
import { editCatalogSession, listHostProjects, refreshHostSessions } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  BannerNotice,
  Button,
  glassSurfaceStyle,
  GroupFooter,
  GroupRow,
  Icon,
  InsetGroup,
} from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import {
  beginBatch,
  type ChatAction,
  type Outcome,
  planBatch,
  reconcile,
  type Selection,
  type Target,
  toggleAll,
  toggleChat,
} from './chatListSelection';

const message = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

export function animateEditing() {
  if (!reduceMotion())
    LayoutAnimation.configureNext(LayoutAnimation.create(150, 'easeInEaseOut', 'opacity'));
}

type Picker = Pick<Target, 'rootId' | 'hostName'>;

export function createChatSelection(
  selected: Signal<Selection | null>,
  readChoices: (limit?: number) => Selection,
  active: () => boolean,
  epoch: () => number,
  confirmDelete: (title: string, description: string, items: Target[]) => Promise<RemovalChoice>,
) {
  const editing = computed(() => selected() !== null);
  const choices = computed(() => (editing() ? readChoices() : new Map<string, Target>()));
  const count = computed(() => selected()?.size ?? 0);
  const phase = signal<'idle' | 'confirming' | 'saving' | Picker>('idle');
  const busy = () => editing() && phase() !== 'idle';
  const canBegin = computed(() => !editing() && phase() === 'idle' && readChoices(1).size > 0);
  const moving = () => {
    const value = phase();
    return typeof value === 'object' ? value : null;
  };
  const reset = () => {
    selected.set(null);
    if (untracked(moving)) phase.set('idle');
  };
  cleanup(reset);
  effect(() => {
    const available = choices();
    if (!available.size && phase() === 'idle' && editing()) {
      reset();
      return;
    }
    untracked(() => {
      const before = selected();
      if (!before || !active()) return;
      const kept = reconcile(before, available);
      if (kept.size === before.size) return;
      const saving = phase() === 'saving';
      if (!saving) {
        if (moving()) phase.set('idle');
        showToast(tr('Some chats changed or are unavailable. Review your selection.'));
      }
      selected.set(available.size || saving ? kept : null);
    });
  });

  const begin = (keys?: readonly string[]) => {
    if (!active() || !canBegin()) return false;
    const initial = new Map<string, Target>();
    if (keys) {
      const available = readChoices();
      for (const key of keys) {
        const target = available.get(key);
        if (target) initial.set(key, target);
      }
      if (!initial.size) return false;
    }
    if (!keys) animateEditing();
    selected.set(initial);
    return true;
  };
  const done = () => {
    if (busy()) return;
    animateEditing();
    reset();
  };
  const toggle = (key?: string) => {
    const before = selected();
    if (!before || busy() || (key !== undefined && !choices().has(key))) return;
    selected.set(
      key === undefined ? toggleAll(before, choices()) : toggleChat(before, choices(), key),
    );
    hapticSelection();
  };
  const run = async (request: ChatAction | { host: Picker; path: string }) => {
    const snapshot = selected();
    if (!snapshot?.size || !active()) return;
    if (typeof request === 'string' ? busy() : request.host !== moving()) return;
    const action = typeof request === 'string' ? request : 'move';
    const plan = planBatch(snapshot, choices(), action);
    if (plan.unavailable.length || plan.mixedMove) {
      phase.set('idle');
      showToast(
        action === 'move'
          ? tr('Select only top-level chats on one computer. Rooms can’t be moved.')
          : tr('Refresh and try again.'),
      );
      return;
    }
    if (request === 'move') {
      const [host] = plan.byHost.values();
      const { rootId, hostName } = host[0];
      phase.set({ rootId, hostName });
      return;
    }
    const batch = beginBatch(active, epoch, selected);
    try {
      let change: (key: string) => Parameters<typeof editCatalogSession>[1];
      if (request === 'delete') {
        phase.set('confirming');
        const remove = await confirmDelete(
          tr('Permanently delete the selected chats ({count})?', {
            count: formatCount(snapshot.size),
          }),
          [...plan.byHost.values()]
            .map((items) => {
              const rooms = items.filter(({ session }) => session.kind === 'room').length;
              const total = items[0].hostName + ': ' + formatCount(items.length);
              return rooms ? total + ' (' + tr('Rooms') + ': ' + formatCount(rooms) + ')' : total;
            })
            .join('\n'),
          [...snapshot.values()],
        );
        if (!remove || !batch.current()) return;
        if (!batch.canConfirm(choices())) {
          showToast(tr('Some chats changed or are unavailable. Review your selection.'));
          return;
        }
        change = remove;
      } else {
        change = () => (typeof request === 'string' ? { action: request } : request);
      }
      phase.set('saving');
      hapticImpact();
      const results = await Promise.all(
        [...plan.byHost.values()].map(async (items) => {
          const outcomes: Outcome[] = [];
          for (const target of items) {
            try {
              const kind = await editCatalogSession(target, change(target.key));
              outcomes.push({ target, kind });
            } catch (cause) {
              outcomes.push({ target, kind: 'failed', error: message(cause) });
            }
          }
          const { rootId, hostName } = items[0];
          await refreshHostSessions(rootId, hostName, 'mutation');
          return outcomes;
        }),
      );
      const result = batch.settle(results.flat());
      if (!result) return;
      const { succeeded, unchanged, failed, errors, remaining } = result;
      if (!remaining) animateEditing();
      selected.set(remaining);
      if (!failed.size && !unchanged) return;
      const title = tr('Completed: {done} of {total}', {
        done: formatCount(succeeded),
        total: formatCount(snapshot.size),
      });
      const details = [...errors].map(([detail, n]) => detail + ' × ' + formatCount(n));
      if (unchanged)
        details.unshift(tr('Already in this project: {count}', { count: formatCount(unchanged) }));
      if (!failed.size) showToast([title, ...details].join('\n'));
      else
        await AlertDialog.show({
          title,
          description: details.join('\n'),
          actions: [{ id: 'done', label: tr('Done') }],
        });
    } catch (cause) {
      if (batch.current()) showToast(message(cause));
      else console.warn('Background chat batch failed', cause);
    } finally {
      phase.set('idle');
    }
  };
  return {
    editing,
    busy,
    count,
    begin,
    reset,
    done,
    toggle,
    run,
    moving,
    saving: () => phase() === 'saving',
    cancelMove: (host: Picker) => {
      if (moving() === host) phase.set('idle');
    },
    selectable: (key: string) => choices().has(key),
    checked: (key: string) => selected()?.has(key) ?? false,
    canBegin,
    allLabel: computed(() =>
      count() && count() === choices().size ? tr('Deselect All') : tr('Select All'),
    ),
  };
}

export type ChatSelection = ReturnType<typeof createChatSelection>;

function ProjectPicker(props: { host: Picker; selection: ChatSelection }) {
  const layout = sheetInsets();
  const host = props.host;
  const projects = signal<Awaited<ReturnType<typeof listHostProjects>>>();
  const error = signal('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const close = () => props.selection.cancelMove(host);
  const load = () => {
    error.set('');
    const current = () => alive && props.selection.moving() === host;
    void listHostProjects(host.rootId, current).then(
      (items) => {
        if (current()) projects.set(items);
      },
      (cause) => {
        if (current()) error.set(message(cause));
      },
    );
  };
  untracked(load);
  return (
    <Sheet
      open
      accessibilityLabel={tr('Move to Project')}
      detents={windowSize().height <= 430 ? ['large'] : ['medium', 'large']}
      onOpenChange={({ open }) => {
        if (!open) close();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{ backgroundColor: token('grouped-bg'), ...layout.extraGutters() }}
    >
      <SheetHeader title={tr('Move to Project')} action={tr('Cancel')} onPress={close} />
      <Scroll
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
      >
        <If when={!error() && !!projects()?.length && props.selection.count() > 0}>
          <GroupFooter
            text={tr('This changes {count} chats’ workspace.', {
              count: formatCount(props.selection.count()),
            })}
          />
        </If>
        <If when={error()}>
          <BannerNotice
            tone="warning"
            title={error()}
            source={host.hostName}
            actionLabel={tr('Retry')}
            onAction={load}
          />
        </If>
        <If when={!error() && !projects()?.length}>
          <GroupFooter text={projects() ? tr('No available projects') : tr('Loading…')} />
        </If>
        <If when={projects()?.length}>
          <InsetGroup elevated header={tr('Computer: {name}', { name: host.hostName })}>
            <Each of={projects() ?? []} key={(item) => item.reference.id}>
              {(item, index) => (
                <GroupRow
                  title={item().name}
                  subtitle={item().path}
                  divider={index() < projects()!.length - 1}
                  onPress={() => void props.selection.run({ host, path: item().path })}
                />
              )}
            </Each>
          </InsetGroup>
        </If>
      </Scroll>
    </Sheet>
  );
}

const toolSymbols = {
  archive: 'archivebox',
  restore: 'arrow.uturn.backward',
  folder: 'folder',
  trash: 'trash',
};

function Tool(props: {
  title: string;
  icon: keyof typeof toolSymbols;
  danger?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const compact = () => windowSize().width < 360 * fontScale();
  const color = () => token(props.danger ? 'glass-destructive' : 'glass-foreground');
  return (
    <Button
      ios={{
        largeContentSymbol: compact() ? toolSymbols[props.icon] : undefined,
      }}
      accessibilityLabel={props.title}
      disabled={props.disabled}
      onPress={props.onPress}
      activeStyle={{
        backgroundColor: token(
          props.danger ? 'glass-destructive-pressed-bg' : 'glass-action-pressed-bg',
        ),
      }}
      style={{
        flex: 1,
        minWidth: spacing.rowMinHeight,
        minHeight: spacing.rowMinHeight,
        alignItems: 'center',
        justifyContent: 'center',
        borderRadius: spacing.panelRadius - 4,
        padding: 4,
      }}
    >
      <If when={!compact()} else={<Icon name={props.icon} color={color()} size={20} />}>
        <Text
          style={{
            ...type.subheadlineMedium,
            maxWidth: '100%',
            color: color(),
            textAlign: 'center',
          }}
        >
          {props.title}
        </Text>
      </If>
    </Button>
  );
}

export function ChatListSelectionBar(props: {
  selection: ChatSelection;
  archived: boolean;
  bottom: number;
  onHeight: (height: number) => void;
}) {
  const selection = props.selection;
  const insets = safeAreaInsets();
  const disabled = () => !selection.count() || selection.busy();
  return (
    <View
      role="toolbar"
      accessibilityLabel={tr('{count} selected', { count: formatCount(selection.count()) })}
      onLayout={({ bounds }) => props.onHeight(bounds.size.height)}
      style={{
        ...glassSurfaceStyle(spacing.panelRadius),
        position: 'absolute',
        left: Math.max(spacing.pageX, insets().left),
        right: Math.max(spacing.pageX, insets().right),
        bottom: props.bottom,
        padding: 4,
      }}
    >
      <If when={selection.saving()}>
        <Text
          role="status"
          style={{ ...type.footnote, color: token('glass-foreground'), textAlign: 'center' }}
        >
          {tr('Saving…')}
        </Text>
      </If>
      <View
        style={{
          flexDirection: 'row',
          borderRadius: spacing.panelRadius - 4,
          overflow: 'hidden',
        }}
      >
        <Tool
          title={props.archived ? tr('Restore') : tr('Archive')}
          icon={props.archived ? 'restore' : 'archive'}
          disabled={disabled()}
          onPress={() => void selection.run(props.archived ? 'restore' : 'archive')}
        />
        <If when={!props.archived}>
          <Tool
            title={tr('Move to Project')}
            icon="folder"
            disabled={disabled()}
            onPress={() => void selection.run('move')}
          />
        </If>
        <Tool
          title={tr('Delete')}
          icon="trash"
          danger
          disabled={disabled()}
          onPress={() => void selection.run('delete')}
        />
      </View>
      <If when={selection.moving()}>
        {(host) => <ProjectPicker host={host()} selection={selection} />}
      </If>
    </View>
  );
}
