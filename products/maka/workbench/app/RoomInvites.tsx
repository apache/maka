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
  Clipboard,
  computed,
  effect,
  untracked,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from 'nsh';
import type { Host, Output } from './host';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { PairingCode } from './PairingCode';
import { pairingQr } from './pairingQr';
import { roomInviteNavigation } from './roomInviteNavigation';
import { guestMember, roomResult } from './roomMessage';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  lineWidth,
  ViewSegment,
  ViewSegmentGroup,
} from './ui';

type Props = {
  members(): readonly { sessionId: string }[];
  host: Pick<Host, 'query' | 'control'>;
  sessionId: string;
  onClose(): void;
};
type Invites = Output<'agent', 'roomInvites'>;
const hour = 3600000;
const row = { flexDirection: 'row', alignItems: 'center', gap: 8 } as const;

export function RoomInvites(props: Props) {
  const open = signal(false);
  return (
    <>
      <ActionButton
        icon="link"
        label={tr('Invite another computer')}
        onPress={() => open.set(true)}
      />
      <If when={open()}>
        <InviteDialog {...props} close={() => open.set(false)} />
      </If>
    </>
  );
}

function Choice(props: { label: string; children: JSX.Element }) {
  return (
    <View style={{ ...row, flexWrap: 'wrap' }}>
      <Text style={{ ...bodyTextStyle, color: C.secondary, flexGrow: 1 }}>{props.label}</Text>
      <ViewSegmentGroup accessibilityLabel={props.label}>{props.children}</ViewSegmentGroup>
    </View>
  );
}

function InviteDialog(props: Props & { close(): void }) {
  const hours = signal(24);
  const maxUses = signal(1);
  const mode = signal<'collaborate' | 'chat_only'>('collaborate');
  const status = signal<Invites | null>(null);
  const active = signal<{
    id: string;
    uri: string;
    expiresAt: number;
    qr: ReturnType<typeof pairingQr>;
  } | null>(null);
  const copied = signal(false);
  const busy = signal(false);
  const error = signal('');
  const now = signal(Date.now());
  const clock = setInterval(() => now.set(Date.now()), 60000);
  cleanup(() => clearInterval(clock));
  const sessionId = props.sessionId;
  const run = async (action?: () => Promise<void>) => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    try {
      await action?.();
      const next = await props.host.query('agent', 'roomInvites', { sessionId });
      status.set(next);
      if (active() && !next.invites.some((item) => item.inviteId === active()!.id))
        active.set(null);
      now.set(Date.now());
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const guests = computed(
    () => props.members().filter((m) => guestMember(m.sessionId)?.[1] === 'guest_human').length,
  );
  effect(() => {
    guests();
    untracked(() => void run());
  });
  const issue = () =>
    run(async () => {
      const expiresAt = Date.now() + hours() * hour;
      const result = roomResult<Output<'agent', 'createRoomInvite'>>(
        (
          await props.host.control('createRoomInvite', {
            sessionId,
            mode: mode(),
            maxUses: maxUses(),
            expiresAtMs: expiresAt,
          })
        ).reply,
      );
      copied.set(false);
      active.set({ id: result.inviteId, uri: result.uri, expiresAt, qr: pairingQr(result.uri) });
    });
  const revoke = (inviteId: string) =>
    run(async () => {
      roomResult((await props.host.control('revokeRoomInvite', { sessionId, inviteId })).reply);
      if (active()?.id === inviteId) active.set(null);
    });
  const copy = async () => {
    try {
      await Clipboard.writeText(active()!.uri);
      copied.set(true);
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    }
  };
  const remaining = (expires: number) => {
    const ms = expires - now();
    return ms >= hour
      ? tr('{n}h left', { n: String(Math.ceil(ms / hour)) })
      : tr('{n}m left', { n: String(Math.ceil(ms / 60000)) });
  };
  const valid = computed(
    () => status()?.invites.filter((i) => i.expiresAtMs > now() && i.uses < i.maxUses) ?? [],
  );
  const sharing = () => !!active() && active()!.expiresAt > now();
  return (
    <ModalDialog size="form" dismissOnBackdrop onCancel={props.close}>
      <DialogHeader title={tr('Invite another computer')} />
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <If
          when={sharing()}
          else={
            <>
              <Choice label={tr('Expires in')}>
                <ViewSegment
                  label={tr('1 hour')}
                  selected={hours() === 1}
                  onPress={() => hours.set(1)}
                />
                <ViewSegment
                  label={tr('24 hours')}
                  selected={hours() === 24}
                  onPress={() => hours.set(24)}
                />
                <ViewSegment
                  label={tr('7 days')}
                  selected={hours() === 168}
                  onPress={() => hours.set(168)}
                />
              </Choice>
              <Choice label={tr('Uses')}>
                <ViewSegment
                  label={tr('Single use')}
                  selected={maxUses() === 1}
                  onPress={() => maxUses.set(1)}
                />
                <ViewSegment
                  label={tr('Up to 10')}
                  selected={maxUses() === 10}
                  onPress={() => maxUses.set(10)}
                />
              </Choice>
              <Choice label={tr('Permissions')}>
                <ViewSegment
                  label={tr('Collaborate')}
                  selected={mode() === 'collaborate'}
                  onPress={() => mode.set('collaborate')}
                />
                <ViewSegment
                  label={tr('Chat only')}
                  selected={mode() === 'chat_only'}
                  onPress={() => mode.set('chat_only')}
                />
              </Choice>
            </>
          }
        >
          <PairingCode grid={active()?.qr} />
          <Text
            style={[
              { ...captionTextStyle, color: C.secondary },
              { numberOfLines: 1, textOverflow: 'ellipsis', userSelect: 'text' },
            ]}
          >
            {active()?.uri}
          </Text>
        </If>
        <If when={status()?.directOnly}>
          <View style={{ ...row, flexWrap: 'wrap' }}>
            <Text style={{ ...captionTextStyle, color: C.secondary, flexGrow: 1 }}>
              {tr('Local or private networks only')}
            </Text>
            <Button
              accessibilityLabel={tr('Configure public relay')}
              onPress={() => {
                props.onClose();
                roomInviteNavigation.set({ kind: 'relay' });
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.accentText }}>
                {tr('Configure public relay')}
              </Text>
            </Button>
          </View>
        </If>
        <Each of={valid()} key={(item) => item.inviteId}>
          {(item) => (
            <View
              style={{
                ...row,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
                paddingTop: 8,
              }}
            >
              <Text style={[{ ...captionTextStyle, color: C.text, flex: 1 }, { numberOfLines: 1 }]}>
                {item().mode === 'collaborate' ? tr('Collaborate') : tr('Chat only')} ·{' '}
                {item().inviteId.slice(0, 6)}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {item().uses}/{item().maxUses} · {remaining(item().expiresAtMs)}
              </Text>
              <ActionButton
                tone="quiet"
                label={tr('Disable link')}
                disabled={busy()}
                onPress={() => void revoke(item().inviteId)}
              />
            </View>
          )}
        </Each>
        <If when={error()}>
          <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
        </If>
      </Scroll>
      <DialogFooter>
        <ActionButton
          tone="quiet"
          label={sharing() ? tr('Back') : tr('Close')}
          onPress={() => (sharing() ? active.set(null) : props.close())}
        />
        <ActionButton
          tone="primary"
          disabled={busy()}
          icon={sharing() ? 'copy' : 'link'}
          label={sharing() ? (copied() ? tr('Copied') : tr('Copy link')) : tr('Create link')}
          onPress={() => void (sharing() ? copy() : issue())}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
