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

import { computed, View } from 'nsh';
import type { AgentSession } from '../../bridge';
import { tr, formatCount } from '../../locale';
import { watchRelatedSessions } from '../../state/sessions';
import { BannerNotice, GroupFooter, GroupHeader, GroupRow, InsetGroup } from '../../ui';
import { ChatSheet } from './ChatSheet';

export type FamilyTarget =
  | { kind: 'parent'; id: string }
  | { kind: 'session'; session: AgentSession };
type Catalog = ReturnType<typeof watchRelatedSessions>;

function FamilyRows(props: {
  title: string;
  catalog: Catalog;
  omit?: string;
  onSelect: (s: AgentSession) => void;
}) {
  const rows = computed(() => props.catalog.sessions()?.filter((s) => s.id !== props.omit));
  const status = (s: AgentSession) =>
    s.activity === 'working'
      ? tr('Running')
      : s.activity === 'waiting'
        ? tr('Waiting for your response')
        : tr('Idle');
  const heading = () => {
    const items = rows();
    if (!items) return props.title;
    const waiting = items.filter((s) => s.activity === 'waiting').length;
    const working = items.filter((s) => s.activity === 'working').length;
    return [
      props.title + ' (' + formatCount(items.length) + ')',
      waiting && tr('{count} waiting', { count: waiting }),
      working && tr('{count} running', { count: working }),
    ]
      .filter(Boolean)
      .join(' · ');
  };
  return (
    <View>
      <If when={props.catalog.error()}>
        {(error) => <BannerNotice title={error()} tone="destructive" />}
      </If>
      <If when={rows()?.length}>
        <GroupHeader title={heading()} />
        <InsetGroup>
          <Each of={rows() ?? []} key={(s) => s.id}>
            {(s, index) => (
              <GroupRow
                title={s().title}
                subtitle={status(s())}
                accessibilityLabel={s().title + ' · ' + status(s())}
                chevron
                divider={index() + 1 < (rows()?.length ?? 0)}
                onPress={() => props.onSelect(s())}
              />
            )}
          </Each>
        </InsetGroup>
      </If>
      <If when={!rows() && !props.catalog.error()}>
        <GroupFooter text={tr('Loading…')} />
      </If>
    </View>
  );
}

export function ChatFamily(props: {
  rootId: string;
  session: AgentSession;
  childrenCatalog: Catalog;
  onOpen: (target: FamilyTarget) => void;
  onClose: () => void;
}) {
  const parent = props.session.parentSessionId;
  const siblings = parent
    ? watchRelatedSessions(props.rootId, parent, () => true, 'children')
    : undefined;
  const select = (s: AgentSession) => {
    props.onClose();
    props.onOpen({ kind: 'session', session: s });
  };
  return (
    <ChatSheet
      title={tr('Related conversations')}
      scrollId="family-picker"
      detent={{ fraction: 0.55 }}
      onClose={props.onClose}
    >
      <GroupHeader title={tr('Related conversations')} />
      <If when={parent}>
        {(id) => (
          <InsetGroup>
            <GroupRow
              title={tr('Open parent conversation')}
              subtitle={props.session.parentTitle ?? undefined}
              chevron
              onPress={() => {
                props.onClose();
                props.onOpen({ kind: 'parent', id: id() });
              }}
            />
          </InsetGroup>
        )}
      </If>
      <If when={siblings}>
        {(catalog) => (
          <FamilyRows
            title={tr('Switch sibling')}
            catalog={catalog()}
            omit={props.session.id}
            onSelect={select}
          />
        )}
      </If>
      <FamilyRows title={tr('Subagents')} catalog={props.childrenCatalog} onSelect={select} />
      <If
        when={
          !parent &&
          props.childrenCatalog.sessions()?.length === 0 &&
          !props.childrenCatalog.error()
        }
      >
        <GroupFooter text={tr('No subagents')} />
      </If>
    </ChatSheet>
  );
}
