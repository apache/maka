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

import { cleanup, effect, List, signal, token, untracked, View, windowSize } from 'nsh';
import { Sheet } from 'nsh/base';
import {
  hostMutate,
  hostQuery,
  MutationNotSubmitted,
  type AgentObservation,
  type AgentSession,
  type ServiceMethods,
} from '../../bridge';
import { tr } from '../../locale';
import { activeHostInfo, showToast } from '../../state/hostPool';
import { refreshHostSessions } from '../../state/sessions';
import { spacing } from '../../theme/tokens';
import { BannerNotice, GroupFooter, GroupHeader, GroupRow, Icon } from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';

type Groups = ServiceMethods['agent']['sessionGroups']['output'];
type Change = ServiceMethods['agent']['changeSessionGroup'];
type Destination = { id: string | null; name: string };

export function canMoveToGroup(source: AgentSession | undefined) {
  return (
    source?.kind === 'agent' && !source.archived && !source.branch?.side && !source.parentSessionId
  );
}

export function MoveToGroupSheet(props: {
  rootId: string;
  hostName: string;
  sessionId: string;
  generation: number;
  eligible: () => boolean;
  onClose: () => void;
}) {
  const { rootId, sessionId, generation } = props;
  const layout = sheetInsets();
  const choices = signal<Destination[]>([]);
  const selected = signal<string | null>(null);
  const phase = signal<'loading' | 'ready' | 'saving' | 'failed'>('loading');
  const notice = signal<string | null>(null);
  const saving = () => phase() === 'saving';
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const current = () =>
    alive && activeHostInfo(rootId)?.generation === generation && props.eligible();

  const fail = (message: string) => {
    notice.set(message);
    phase.set('failed');
  };
  const observe = () =>
    hostQuery<AgentObservation>('agent', 'observe', { sessionId }, rootId, generation);
  const accept = (session: AgentSession) => {
    if (!current()) return false;
    if (session.id === sessionId && canMoveToGroup(session)) return true;
    fail(tr('Group or conversation not found.'));
    return false;
  };

  const load = async (changed?: AgentObservation) => {
    if (!current()) return;
    phase.set('loading');
    notice.set(null);
    try {
      const [{ groups }, { session }] = await Promise.all([
        hostQuery<Groups>('agent', 'sessionGroups', {}, rootId, generation),
        changed ?? observe(),
      ]);
      if (!accept(session)) return;
      selected.set(session.groupId ?? null);
      choices.set(groups.length ? [{ id: null, name: tr('Ungrouped') }, ...groups] : []);
      if (changed) notice.set(tr('The group changed. Choose again.'));
      phase.set('ready');
    } catch {
      if (current()) fail(tr('Could not load groups.'));
    }
  };
  effect(() => {
    void untracked(load);
  });

  const move = async (group: Destination) => {
    if (!current() || phase() !== 'ready') return;
    if (group.id === selected()) {
      props.onClose();
      return;
    }
    phase.set('saving');
    notice.set(null);
    // assign_session has no compare-and-set. Reject changes visible at the last read.
    let latest: AgentObservation;
    try {
      latest = await observe();
    } catch {
      if (current()) fail(tr('Could not load groups.'));
      return;
    }
    if (!accept(latest.session)) return;
    if ((latest.session.groupId ?? null) !== selected()) {
      await load(latest);
      return;
    }
    const change: Change['input'] = { kind: 'assign_session', sessionId, groupId: group.id };
    let result: Change['output'];
    try {
      result = await hostMutate<Change['output']>('agent', 'changeSessionGroup', change, {
        rootId,
        generation,
      });
    } catch (cause) {
      if (!current()) return;
      fail(
        cause instanceof MutationNotSubmitted
          ? tr('Could not update the conversation group.')
          : tr('Could not confirm the result of “{action}”.', { action: tr('Move to group') }),
      );
      return;
    }
    if (!current()) return;
    if (
      result.kind !== 'session_updated' ||
      result.sessionId !== sessionId ||
      result.groupId !== group.id
    ) {
      fail(
        result.kind === 'not_found'
          ? tr('Group or conversation not found.')
          : tr('Could not update the conversation group.'),
      );
      return;
    }
    void refreshHostSessions(rootId, props.hostName, 'mutation');
    props.onClose();
    showToast(tr('Moved to {group}', { group: group.name }));
  };
  return (
    <Sheet
      open
      accessibilityLabel={tr('Move to group')}
      detents={windowSize().height <= 430 ? ['large'] : ['medium', 'large']}
      closeOnSwipe={!saving()}
      closeOnBackdropPress={!saving()}
      closeOnEscape={!saving()}
      onOpenChange={({ open }) => {
        if (!open && !saving()) props.onClose();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{ backgroundColor: token('grouped-bg'), ...layout.extraGutters() }}
    >
      <SheetHeader
        title={saving() ? tr('Saving…') : tr('Move to group')}
        action={tr('Cancel')}
        disabled={saving()}
        onPress={props.onClose}
      />
      <If when={notice()}>
        {(message) => (
          <BannerNotice
            tone="warning"
            title={message()}
            actionLabel={phase() === 'failed' ? tr('Refresh') : undefined}
            onAction={() => {
              if (phase() === 'failed') void load();
            }}
          />
        )}
      </If>
      <List
        each={phase() === 'ready' || saving() ? choices() : []}
        keyExtractor={(group) => (group.id === null ? 'ungrouped' : 'group:' + group.id)}
        estimatedItemSize={spacing.rowMinHeight}
        style={{ flex: 1 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        header={
          <View>
            <GroupHeader title={tr('Computer: {name}', { name: props.hostName })} />
            <If when={phase() === 'loading' || (phase() === 'ready' && !choices().length)}>
              <GroupFooter text={phase() === 'loading' ? tr('Loading…') : tr('No groups yet.')} />
            </If>
          </View>
        }
        footer={
          <GroupFooter
            text={tr(
              'Only the group changes. Moving chats to another project or computer isn’t supported.',
            )}
          />
        }
      >
        {(group, index) => (
          <View
            style={{
              marginHorizontal: spacing.pageX,
              backgroundColor: token('surface'),
              borderCurve: 'continuous',
              borderTopLeftRadius: index() === 0 ? spacing.groupRadius : 0,
              borderTopRightRadius: index() === 0 ? spacing.groupRadius : 0,
              borderBottomLeftRadius: index() === choices().length - 1 ? spacing.groupRadius : 0,
              borderBottomRightRadius: index() === choices().length - 1 ? spacing.groupRadius : 0,
              overflow: 'hidden',
            }}
          >
            <GroupRow
              divider={index() < choices().length - 1}
              title={group().name}
              selected={group().id === selected()}
              disabled={saving()}
              trailing={
                group().id === selected() ? (
                  <Icon name="check" size={18} color={token('primary')} />
                ) : undefined
              }
              onPress={() => void move(group())}
            />
          </View>
        )}
      </List>
    </Sheet>
  );
}
