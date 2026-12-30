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
  Scroll,
  signal,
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
import {
  BannerNotice,
  Button,
  glassSurfaceStyle,
  useLiquidGlass,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
  StatusDot,
} from '../../ui';
import { sheetInsets } from '../../ui/SheetHeader';
import { familyDetent, familyRows } from './familyRows';

export type FamilyTarget =
  | { kind: 'parent'; id: string }
  | { kind: 'member'; rootId: string; id: string; replace?: boolean }
  | { kind: 'session'; session: AgentSession };
type Catalog = ReturnType<typeof watchRelatedSessions>;

function FamilyDestination(props: {
  session: AgentSession;
  relation: string;
  ordinal?: number;
  divider: boolean;
  onSelect: (session: AgentSession) => void;
}) {
  const title = () =>
    props.ordinal
      ? '#' + formatCount(props.ordinal) + ' · ' + props.session.title
      : props.session.title;
  const activity = () => props.session.activity;
  const status = () =>
    activity() === 'working'
      ? tr('Running')
      : activity() === 'waiting'
        ? tr('Waiting for your response')
        : tr('Idle');
  const detail = () =>
    [activity() !== 'idle' && status(), props.session.appliedRole?.name]
      .filter(Boolean)
      .join(' · ');
  return (
    <View>
      <Button
        testID={'family-row:' + props.session.id}
        accessibilityLabel={[props.relation, title(), status(), props.session.appliedRole?.name]
          .filter(Boolean)
          .join(' · ')}
        onPress={() => props.onSelect(props.session)}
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
            {title()}
          </Text>
          <If when={detail()}>
            {(text) => (
              <Text
                style={{
                  ...type.footnote,
                  color: token(activity() === 'waiting' ? 'warning-ink' : 'muted-foreground'),
                  numberOfLines: 2,
                  textOverflow: 'ellipsis',
                }}
              >
                {text()}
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
      <If when={props.divider}>
        <GroupDivider />
      </If>
    </View>
  );
}

function FamilySection(props: {
  title: string;
  catalog: Catalog;
  currentId: string;
  showEmpty?: boolean;
  onSelect: (session: AgentSession) => void;
}) {
  const group = computed(() => familyRows(props.catalog.sessions() ?? [], props.currentId));
  const heading = () => {
    const { rows, waiting, running } = group();
    if (!rows.length) {
      if (props.catalog.error()) return null;
      if (!props.catalog.sessions()) return props.title + ' · ' + tr('Loading…');
      return props.showEmpty ? tr('No subagents') : null;
    }
    return [
      props.title + ' (' + formatCount(rows.length) + ')',
      waiting && tr('{count} waiting', { count: waiting }),
      running && tr('{count} running', { count: running }),
    ]
      .filter(Boolean)
      .join(' · ');
  };
  return (
    <View>
      <If when={props.catalog.error()}>
        {(error) => (
          <View style={{ marginHorizontal: spacing.pageX, marginBottom: 8 }}>
            <BannerNotice source={props.title} title={error()} tone="destructive" />
          </View>
        )}
      </If>
      <If when={heading()}>
        {(label) => (
          <Text
            role="header"
            style={{
              ...type.subheadlineMedium,
              color: token('muted-foreground'),
              paddingHorizontal: spacing.pageX + 16,
              paddingBottom: 6,
            }}
          >
            {label()}
          </Text>
        )}
      </If>
      <If when={group().rows.length > 0}>
        <InsetGroup elevated>
          <List
            viewport="parent"
            each={group().rows}
            keyExtractor={(session) => session.id}
            estimatedItemSize={spacing.rowMinHeight}
          >
            {(session, index) => (
              <FamilyDestination
                session={session()}
                relation={props.title}
                ordinal={group().ordinal(session())}
                divider={index() + 1 < group().rows.length}
                onSelect={props.onSelect}
              />
            )}
          </List>
        </InsetGroup>
      </If>
    </View>
  );
}

type FamilyProps = {
  rootId: string;
  session: AgentSession;
  childrenCatalog: Catalog;
  sides?: Catalog;
  onOpenSide: (session: AgentSession) => void;
  onOpen: (target: FamilyTarget) => void;
  onClose: () => void;
};

export function ChatFamily(props: FamilyProps) {
  const parent = props.session.parentSessionId;
  const open = signal(true);
  let action: (() => void) | undefined;
  const finish = (next?: () => void) => {
    if (!open()) return;
    action = next;
    open.set(false);
  };
  const siblings = parent
    ? watchRelatedSessions(props.rootId, parent, () => true, 'children')
    : undefined;
  const detent = () => {
    const children = props.childrenCatalog.sessions();
    if (parent || !children || props.childrenCatalog.error() || props.sides?.error())
      return 'large';
    return familyDetent(
      children.length + (props.sides?.sessions()?.length ?? 0),
      windowSize().height,
      fontScale(),
      keyboardFrame().height,
    );
  };
  return (
    <Dialog
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      open={open()}
      accessibilityLabel={tr('Related conversations')}
      detents={[detent()]}
      grabber
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) finish();
      }}
      onClose={() => {
        props.onClose();
        action?.();
      }}
      style={{ flex: 1, minHeight: 0 }}
    >
      <FamilyContents
        {...props}
        siblings={siblings}
        onClose={() => finish()}
        onOpen={(target) => finish(() => props.onOpen(target))}
        onOpenSide={(session) => finish(() => props.onOpenSide(session))}
      />
    </Dialog>
  );
}

function FamilyContents(props: FamilyProps & { siblings?: Catalog }) {
  const layout = sheetInsets();
  const select = (session: AgentSession) => {
    props.onOpen({ kind: 'session', session });
  };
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
          {tr('Related conversations')}
        </Text>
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
        testID="family-picker"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
      >
        <Text
          style={{
            ...type.subheadline,
            color: token('muted-foreground'),
            paddingHorizontal: spacing.pageX,
            paddingBottom: 16,
            numberOfLines: 2,
            textOverflow: 'ellipsis',
          }}
        >
          {tr('Current conversation: {title}', { title: props.session.title })}
        </Text>
        <If when={props.session.parentSessionId}>
          {(id) => (
            <InsetGroup elevated>
              <GroupRow
                leading={<Icon name="restore" size={20} color={token('primary')} />}
                title={tr('Open parent conversation')}
                subtitle={props.session.parentTitle ?? undefined}
                chevron
                onPress={() => {
                  const parentId = id();
                  props.onOpen({ kind: 'parent', id: parentId });
                }}
              />
            </InsetGroup>
          )}
        </If>
        <If when={props.siblings}>
          {(catalog) => (
            <FamilySection
              title={tr('Sibling conversations')}
              catalog={catalog()}
              currentId={props.session.id}
              onSelect={select}
            />
          )}
        </If>
        <FamilySection
          title={tr('Subagents')}
          catalog={props.childrenCatalog}
          currentId={props.session.id}
          showEmpty={!props.siblings && !props.sides?.sessions()?.length}
          onSelect={select}
        />
        <If when={props.sides}>
          {(catalog) => (
            <FamilySection
              title={tr('All Side Questions')}
              catalog={catalog()}
              currentId={props.session.id}
              onSelect={(session) => {
                props.onOpenSide(session);
              }}
            />
          )}
        </If>
      </Scroll>
    </View>
  );
}
