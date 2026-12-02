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

import { Scroll, Text, View, platform, signal, type JSX } from 'nsh';
import { Button, Input } from 'nsh/base';
import { ownTitleBar } from './chrome';
import { InteractionAction } from './InteractionComposer';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { tr } from './locale';
import type { RootCatalog } from './rootCatalog';
import type { ConnectRoot } from './rootClient';
import {
  sessionKey,
  checkoutKey,
  checkoutPath,
  type ProjectCheckout,
  type RootInfo,
  type ScopedCatalogRow,
  type ScopedSessionRef,
} from './scopedRoots';
import { errorText, renderText } from './text';
import {
  bodyTextStyle,
  captionTextStyle,
  controlFocusStyle,
  controlHoverStyle,
  controlStyle,
  C,
  SidebarTitleRow,
} from './ui';

export function RootSidebar(props: {
  catalog: RootCatalog;
  roots(): RootInfo[];
  selected(): ScopedSessionRef | null;
  target(): RootInfo | undefined;
  targetRootId(): string | undefined;
  checkout(): ProjectCheckout | null;
  choose(rootId: string, checkout?: ProjectCheckout): void;
  open(ref: ScopedSessionRef): void;
  newConversation(): void;
  creating(): boolean;
  retryCreation(): boolean;
  connect(): void;
  configureServer(): void;
  searchServer(): void;
  offline(root: RootInfo): void;
  openRooms(root: RootInfo): void;
  reconnect(root: RootInfo): void;
  refreshRoots(): void;
  local(): void;
  toggle(): void;
  dialog?: boolean;
  pin?: () => void;
  suppressHover(): void;
}) {
  const machine = (rootId: string) =>
    props.roots().find((root) => root.rootId === rootId)?.name ?? rootId;
  const row = (item: () => ScopedCatalogRow): JSX.Element => (
    <Button
      selected={sessionKey(item().ref) === (props.selected() && sessionKey(props.selected()!))}
      accessibilityLabel={tr('{title} on {computer}', {
        title: item().session.title,
        computer: machine(item().ref.rootId),
      })}
      onPress={() => props.open(item().ref)}
      style={{ ...controlStyle(), alignItems: 'stretch', paddingHorizontal: 8 }}
      hoverStyle={controlHoverStyle()}
      focusStyle={controlFocusStyle()}
    >
      <Text style={{ ...bodyTextStyle, color: C.text, numberOfLines: 1 }}>
        {item().session.title || tr('Untitled conversation')}
      </Text>
      <Text style={{ ...captionTextStyle, color: C.secondary, numberOfLines: 1 }}>
        {machine(item().ref.rootId)} · {checkoutPath(item().session)}
        {item().session.activity === 'waiting' ? ` · ${tr('Needs you')}` : ''}
      </Text>
    </Button>
  );
  return (
    <View style={{ flex: 1, minHeight: 0, paddingHorizontal: 8, paddingBottom: 8, gap: 6 }}>
      <If when={ownTitleBar && !props.dialog}>
        <SidebarTitleRow
          toggle={props.toggle}
          pin={props.pin}
          suppressHover={props.suppressHover}
        />
      </If>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
        <InteractionAction label={tr('This computer')} onPress={props.local} />
        <InteractionAction label={tr('Connect computer')} onPress={props.connect} />
        <InteractionAction label={tr('Maka Server')} onPress={props.configureServer} />
        <If when={props.roots().some((root) => root.mirrored)}>
          <InteractionAction label={tr('Search across computers')} onPress={props.searchServer} />
        </If>
        <If when={platform.idiom === 'terminal' && !props.dialog}>
          <InteractionAction label={tr('Hide sidebar')} onPress={props.toggle} />
        </If>
      </View>
      <Text style={{ ...captionTextStyle, color: C.secondary }}>
        {tr('New conversation target')}
      </Text>
      <View style={{ flexDirection: 'row', gap: 4, flexWrap: 'wrap' }}>
        <Each
          of={props.roots().filter((root) => root.endpoints.includes('agent') || root.mirrored)}
          key={(root) => root.rootId}
        >
          {(root) => (
            <InteractionAction
              label={
                root().connected
                  ? root().name
                  : `${root().name} · ${root().mirrored ? tr('Offline mirror · Read only') : tr('Offline')}`
              }
              kind="radio"
              selected={props.target()?.rootId === root().rootId}
              onPress={() =>
                root().connected ? props.choose(root().rootId) : props.offline(root())
              }
            />
          )}
        </Each>
      </View>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
        <Each
          of={props
            .roots()
            .filter(
              (root) =>
                root.kind === 'remote' && root.connected && root.endpoints.includes('agent'),
            )}
          key={(root) => root.rootId}
        >
          {(root) => (
            <InteractionAction
              label={tr('{title} on {computer}', { title: tr('Rooms'), computer: root().name })}
              onPress={() => props.openRooms(root())}
            />
          )}
        </Each>
      </View>
      <If when={props.targetRootId() && !props.target()}>
        <Text style={{ ...captionTextStyle, color: C.warning }}>
          {props.targetRootId()} · {tr('Offline')}
        </Text>
      </If>
      <If when={props.target()?.kind === 'remote' && !props.target()?.connected}>
        <InteractionAction
          label={tr('Connect {name}', { name: props.target()!.name })}
          onPress={() => props.reconnect(props.target()!)}
        />
      </If>
      <If when={props.checkout()}>
        <Text style={{ ...captionTextStyle, color: C.secondary, numberOfLines: 1 }}>
          {props.checkout()?.path}
        </Text>
      </If>
      <InteractionAction
        label={props.retryCreation() ? tr('Retry') : tr('New conversation')}
        disabled={
          props.creating() ||
          !props.target()?.connected ||
          !props.target()?.endpoints.includes('agent')
        }
        onPress={props.newConversation}
      />
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
        <InteractionAction
          label={tr('Conversations')}
          selected={props.catalog.filter() === 'all'}
          onPress={() => props.catalog.setFilter('all')}
        />
        <InteractionAction
          label={tr('Needs you')}
          selected={props.catalog.filter() === 'needs_you'}
          onPress={() => props.catalog.setFilter('needs_you')}
        />
      </View>
      <Scroll style={{ flex: 1, minHeight: 0 }}>
        <View style={{ gap: 8 }}>
          <If when={props.catalog.errors().length}>
            <Each
              of={props.catalog.errors()}
              key={({ root, reason }) => JSON.stringify([root.rootId, String(reason)])}
            >
              {(item) => (
                <Text style={{ ...captionTextStyle, color: C.warning }}>
                  {item().root.name} ·{' '}
                  {renderText(errorText(item().reason, 'Could not open the conversation.'))}
                </Text>
              )}
            </Each>
            <InteractionAction label={tr('Retry')} onPress={props.refreshRoots} />
          </If>
          <If when={props.catalog.merged().loading || props.catalog.merged().waitingFor !== null}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Loading…')}</Text>
          </If>
          <If
            when={props.catalog.filter() === 'all'}
            else={
              <Each of={props.catalog.merged().rows} key={(item) => sessionKey(item.ref)}>
                {row}
              </Each>
            }
          >
            <Each of={props.catalog.groups()} key={(group) => group.key}>
              {(group) => (
                <View style={{ gap: 4, paddingTop: 4 }}>
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontWeight: '600',
                      color: C.secondary,
                      numberOfLines: 1,
                    }}
                  >
                    {group().name}
                  </Text>
                  <Each
                    of={group().checkouts}
                    key={({ rootId, path }) => checkoutKey(rootId, path)}
                  >
                    {(checkout) => (
                      <Button
                        accessibilityLabel={tr('Use {path} on {computer}', {
                          path: checkout().path,
                          computer: machine(checkout().rootId),
                        })}
                        onPress={() => props.choose(checkout().rootId, checkout())}
                        style={{ ...controlStyle(), alignItems: 'stretch', paddingHorizontal: 8 }}
                        hoverStyle={controlHoverStyle()}
                        focusStyle={controlFocusStyle()}
                      >
                        <Text
                          style={{ ...captionTextStyle, color: C.accentText, numberOfLines: 1 }}
                        >
                          {machine(checkout().rootId)} · {checkout().path}
                        </Text>
                      </Button>
                    )}
                  </Each>
                  <Each of={group().sessions} key={(item) => sessionKey(item.ref)}>
                    {row}
                  </Each>
                </View>
              )}
            </Each>
          </If>
          <If when={props.catalog.merged().hasMore && props.catalog.merged().waitingFor === null}>
            <InteractionAction label={tr('Load more')} onPress={props.catalog.more} />
          </If>
        </View>
      </Scroll>
    </View>
  );
}

export function ConnectComputer(props: {
  initial: { rootId?: string; name?: string };
  connect(input: ConnectRoot): Promise<void>;
  close(): void;
}) {
  const id = signal(props.initial.rootId ?? '');
  const address = signal('');
  const bearer = signal('');
  const name = signal(props.initial.name ?? '');
  const busy = signal(false);
  const failure = signal('');
  const ready = () => id().trim() && address().trim() && bearer().trim();
  const connect = async () => {
    if (!ready() || busy()) return;
    busy.set(true);
    failure.set('');
    try {
      await props.connect({
        rootId: id().trim(),
        endpoint: address().trim(),
        bearer: bearer().trim(),
        name: name().trim() || undefined,
      });
      bearer.set('');
      props.close();
    } catch (reason) {
      failure.set(renderText(errorText(reason, 'Could not connect to the computer.')));
    } finally {
      busy.set(false);
    }
  };
  return (
    <ModalDialog
      size="form"
      onCancel={() => {
        if (!busy()) props.close();
      }}
    >
      <DialogHeader title={tr('Connect computer')} />
      <Input
        accessibilityLabel={tr('Computer name')}
        placeholder={tr('Computer name')}
        value={name()}
        onChange={({ value }) => name.set(value)}
      />
      <Input
        accessibilityLabel={tr('Root ID')}
        placeholder={tr('Root ID')}
        value={id()}
        onChange={({ value }) => id.set(value)}
      />
      <Input
        accessibilityLabel={tr('WebSocket endpoint')}
        placeholder="wss://"
        autoCapitalize="none"
        value={address()}
        onChange={({ value }) => address.set(value)}
      />
      <Input
        accessibilityLabel={tr('Access token')}
        placeholder={tr('Access token')}
        masked
        autoComplete="off"
        value={bearer()}
        onChange={({ value }) => bearer.set(value)}
      />
      <If when={failure()}>
        <Text style={{ ...bodyTextStyle, color: C.danger }}>{failure()}</Text>
      </If>
      <DialogFooter>
        <InteractionAction label={tr('Cancel')} disabled={busy()} onPress={props.close} />
        <InteractionAction
          label={busy() ? tr('Connecting…') : tr('Connect computer')}
          primary
          disabled={!ready() || busy()}
          onPress={() => void connect()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
