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
  List,
  reduceMotion,
  Text,
  token,
  View,
  windowSize,
} from 'nsh';
import { Dialog } from 'nsh/base';
import type { AgentSession } from '../../bridge';
import { formatCount, tr } from '../../locale';
import { watchRelatedSessions } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import { BannerNotice, Button, GroupDivider, GroupRow, Icon, StatusDot } from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';

export type FamilyTarget =
  | { kind: 'parent'; id: string }
  | { kind: 'session'; session: AgentSession };
type Catalog = ReturnType<typeof watchRelatedSessions>;

type Section = {
  kind: 'section';
  key: 'siblings' | 'children';
  title: string;
};
type Destination = {
  kind: 'destination';
  session: AgentSession;
  title: string;
  relation: string;
};
type FamilyItem = Section | Destination;

function familyList(children: Catalog, siblings: Catalog | undefined, currentId: string) {
  const rows: FamilyItem[] = [];
  const headers: number[] = [];

  function append(key: Section['key'], title: string, catalog: Catalog) {
    const sessions = catalog.sessions();
    const error = catalog.error();
    const groups: Record<AgentSession['activity'], AgentSession[]> = {
      waiting: [],
      working: [],
      idle: [],
    };
    // Number equal titles in catalog order, before filtering self or ranking by activity.
    const counts = new Map<string, number>();
    const ordinals = new Map<string, number>();
    for (const session of sessions ?? []) {
      const ordinal = (counts.get(session.title) ?? 0) + 1;
      counts.set(session.title, ordinal);
      if (ordinal > 1) ordinals.set(session.id, ordinal);
      if (session.id !== currentId) groups[session.activity].push(session);
    }
    const { waiting, working, idle } = groups;
    const total = waiting.length + working.length + idle.length;
    if (!total && (error || (sessions && siblings))) return;
    const summary = total
      ? [
          title + ' (' + formatCount(total) + ')',
          waiting.length && tr('{count} waiting', { count: waiting.length }),
          working.length && tr('{count} running', { count: working.length }),
        ]
          .filter(Boolean)
          .join(' · ')
      : sessions
        ? tr('No subagents')
        : title + ' · ' + tr('Loading…');
    headers.push(rows.length);
    rows.push({ kind: 'section', key, title: summary });
    for (const band of [waiting, working, idle]) {
      for (const session of band) {
        const name =
          counts.get(session.title)! > 1
            ? '#' + formatCount(ordinals.get(session.id) ?? 1) + ' · ' + session.title
            : session.title;
        rows.push({
          kind: 'destination',
          relation: title,
          session,
          title: name,
        });
      }
    }
  }

  if (siblings) append('siblings', tr('Sibling conversations'), siblings);
  append('children', tr('Subagents'), children);
  return { rows, headers };
}

function FamilyDestination(props: {
  item: Destination;
  onSelect: (session: AgentSession) => void;
}) {
  const session = () => props.item.session;
  const activity = () => session().activity;
  const status = () =>
    activity() === 'working'
      ? tr('Running')
      : activity() === 'waiting'
        ? tr('Waiting for your response')
        : tr('Idle');
  return (
    <View style={{ backgroundColor: token('surface') }}>
      <Button
        accessibilityLabel={[
          props.item.relation,
          status(),
          session().appliedRole?.name,
          props.item.title,
        ]
          .filter(Boolean)
          .join(' · ')}
        onPress={() => props.onSelect(session())}
        style={{
          minHeight: spacing.rowMinHeight,
          paddingHorizontal: spacing.pageX,
          paddingVertical: 11,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
        }}
      >
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <Text
            style={{
              ...type.body,
              color: token('foreground'),
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {props.item.title}
          </Text>
          <If when={session().appliedRole?.name}>
            {(role) => (
              <Text
                style={{
                  ...type.footnote,
                  color: token('muted-foreground'),
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {role()}
              </Text>
            )}
          </If>
        </View>
        <If when={activity() === 'waiting'}>
          <Icon name="warning" size={16} color={token('warning-ink')} />
        </If>
        <If when={activity() === 'working'}>
          <StatusDot kind="working" />
        </If>
        <Icon name="chevronRight" size={16} color={token('tertiary-foreground')} />
      </Button>
      <GroupDivider />
    </View>
  );
}

type FamilyProps = {
  rootId: string;
  session: AgentSession;
  childrenCatalog: Catalog;
  onOpen: (target: FamilyTarget) => void;
  onClose: () => void;
};

export function ChatFamily(props: FamilyProps) {
  // Budget half a screen for the heading, summary, three rows and safe area.
  const canCollapse = () =>
    keyboardFrame().height === 0 &&
    fontScale() <= 1.2 &&
    windowSize().height / 2 >= 8 * spacing.rowMinHeight * fontScale();
  // Snapshot only the opening choice. Siblings load after presentation; UIKit owns later drags.
  const children = props.childrenCatalog.sessions();
  const startMedium =
    canCollapse() &&
    !props.session.parentSessionId &&
    !props.childrenCatalog.error() &&
    children &&
    children.length <= 3;
  return (
    <Dialog
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Related conversations')}
      detents={canCollapse() ? ['medium', 'large'] : ['large']}
      defaultDetent={startMedium ? 'medium' : 'large'}
      grabber={canCollapse()}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <FamilyContents {...props} />
    </Dialog>
  );
}

function FamilyContents(props: FamilyProps) {
  const layout = sheetInsets();
  const parent = props.session.parentSessionId;
  const siblings = parent
    ? watchRelatedSessions(props.rootId, parent, () => true, 'children')
    : undefined;
  const list = computed(() => familyList(props.childrenCatalog, siblings, props.session.id));
  const select = (session: AgentSession) => {
    props.onClose();
    props.onOpen({ kind: 'session', session });
  };
  const constrained = () => (windowSize().height - keyboardFrame().height) / fontScale() < 430;
  const heading = () => (
    <View>
      <SheetHeader
        title={tr('Related conversations')}
        action={tr('Done')}
        onPress={props.onClose}
      />
      <Text
        style={{
          ...type.subheadline,
          color: token('muted-foreground'),
          paddingHorizontal: spacing.pageX,
          paddingBottom: 8,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {tr('Current conversation: {title}', { title: props.session.title })}
      </Text>
    </View>
  );
  return (
    <View
      style={{
        flex: 1,
        ...layout.extraGutters(),
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        paddingBottom: 'env(keyboard-inset-height)',
      }}
    >
      <If when={!constrained()}>{heading()}</If>
      <List
        testID="family-picker"
        each={list().rows}
        keyExtractor={(row) => (row.kind === 'section' ? row.key : 'chat:' + row.session.id)}
        stickyHeaderIndices={constrained() ? [] : list().headers}
        estimatedItemSize={spacing.rowMinHeight}
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
        header={
          <View style={{ gap: 8 }}>
            <If when={constrained()}>{heading()}</If>
            <If when={parent}>
              {(id) => (
                <View style={{ backgroundColor: token('surface') }}>
                  <GroupRow
                    title={tr('Open parent conversation')}
                    subtitle={props.session.parentTitle ?? undefined}
                    chevron
                    onPress={() => {
                      props.onClose();
                      props.onOpen({ kind: 'parent', id: id() });
                    }}
                  />
                </View>
              )}
            </If>
            <If when={siblings?.error()}>
              {(error) => (
                <BannerNotice
                  source={tr('Sibling conversations')}
                  title={error()}
                  tone="destructive"
                />
              )}
            </If>
            <If when={props.childrenCatalog.error()}>
              {(error) => (
                <BannerNotice source={tr('Subagents')} title={error()} tone="destructive" />
              )}
            </If>
          </View>
        }
      >
        {(row) => {
          const destination = () => {
            const item = row();
            return item.kind === 'destination' ? item : null;
          };
          return (
            <If
              when={destination()}
              else={
                <Text
                  role="header"
                  style={{
                    ...type.footnote,
                    fontWeight: '500',
                    color: token('muted-foreground'),
                    backgroundColor: token('grouped-bg'),
                    paddingHorizontal: spacing.pageX,
                    paddingVertical: 8,
                  }}
                >
                  {row().title}
                </Text>
              }
            >
              {(item) => <FamilyDestination item={item()} onSelect={select} />}
            </If>
          );
        }}
      </List>
    </View>
  );
}
