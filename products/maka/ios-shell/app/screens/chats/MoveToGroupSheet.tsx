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
  const error = signal<string | null>(null);
  const saving = () => phase() === 'saving';
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const current = () =>
    alive && activeHostInfo(rootId)?.generation === generation && props.eligible();

  const load = async () => {
    if (!current()) return;
    phase.set('loading');
    error.set(null);
    try {
      const [{ groups }, { session }] = await Promise.all([
        hostQuery<Groups>('agent', 'sessionGroups', {}, rootId, generation),
        hostQuery<AgentObservation>('agent', 'observe', { sessionId }, rootId, generation),
      ]);
      if (!current()) return;
      if (session.id !== sessionId || !canMoveToGroup(session)) {
        error.set(tr('Group or conversation not found.'));
        phase.set('failed');
        return;
      }
      selected.set(session.groupId ?? null);
      choices.set(groups.length ? [{ id: null, name: tr('Ungrouped') }, ...groups] : []);
      phase.set('ready');
    } catch {
      if (!current()) return;
      error.set(tr('Could not load groups.'));
      phase.set('failed');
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
    const change: Change['input'] = { kind: 'assign_session', sessionId, groupId: group.id };
    let result: Change['output'];
    try {
      result = await hostMutate<Change['output']>('agent', 'changeSessionGroup', change, {
        rootId,
        generation,
      });
    } catch (cause) {
      if (!current()) return;
      error.set(
        cause instanceof MutationNotSubmitted
          ? tr('Could not update the conversation group.')
          : tr('Could not confirm the result of “{action}”.', { action: tr('Move to group') }),
      );
      phase.set('failed');
      return;
    }
    if (!current()) return;
    if (
      result.kind !== 'session_updated' ||
      result.sessionId !== sessionId ||
      result.groupId !== group.id
    ) {
      error.set(
        result.kind === 'not_found'
          ? tr('Group or conversation not found.')
          : tr('Could not update the conversation group.'),
      );
      phase.set('failed');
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
      <List
        each={phase() === 'ready' || saving() ? choices() : []}
        keyExtractor={(group) => (group.id === null ? 'ungrouped' : 'group:' + group.id)}
        estimatedItemSize={spacing.rowMinHeight}
        style={{ flex: 1 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        header={
          <View>
            <GroupHeader title={tr('Computer: {name}', { name: props.hostName })} />
            <If when={error()}>
              {(message) => (
                <BannerNotice
                  tone="warning"
                  title={message()}
                  actionLabel={tr('Refresh')}
                  onAction={() => {
                    if (phase() === 'failed') void load();
                  }}
                />
              )}
            </If>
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
