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
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { Host, Output } from './host';
import { tr } from './locale';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { PairingCode } from './PairingCode';
import { pairingQr } from './pairingQr';
import { roomInviteNavigation } from './roomInviteNavigation';
import {
  guestMember,
  MAX_ROOM_INVITE_USES,
  parseRoomInviteMaxUses,
  roomResult,
} from './roomMessage';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  inputBorderRadius,
  inputTextStyle,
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
  const usesPreset = signal<'1' | '10' | 'custom'>('1');
  const customUses = signal('');
  const mode = signal<'collaborate' | 'chat_only'>('collaborate');
  const parsedCustomUses = computed(() => parseRoomInviteMaxUses(customUses()));
  const resolvedMaxUses = () => {
    const preset = usesPreset();
    if (preset === '1') return 1;
    if (preset === '10') return 10;
    const parsed = parsedCustomUses();
    return parsed.ok ? parsed.value : null;
  };
  const customUsesError = () => {
    if (usesPreset() !== 'custom') return '';
    const parsed = parsedCustomUses();
    if (parsed.ok || parsed.reason === 'empty') return '';
    return parsed.reason === 'too_large'
      ? tr('Maximum is {max} uses.', { max: String(MAX_ROOM_INVITE_USES) })
      : tr('Enter a whole number between 1 and {max}.', { max: String(MAX_ROOM_INVITE_USES) });
  };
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
  const issue = () => {
    const maxUses = resolvedMaxUses();
    if (maxUses === null) return;
    void run(async () => {
      const expiresAt = Date.now() + hours() * hour;
      const result = roomResult<Output<'agent', 'createRoomInvite'>>(
        (
          await props.host.control('createRoomInvite', {
            sessionId,
            mode: mode(),
            maxUses,
            expiresAtMs: expiresAt,
          })
        ).reply,
      );
      copied.set(false);
      active.set({ id: result.inviteId, uri: result.uri, expiresAt, qr: pairingQr(result.uri) });
    });
  };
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
      <DialogHeader
        title={tr('Invite another computer')}
        trailing={<DialogClose onPress={props.close} />}
      />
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
              <View style={{ gap: 6 }}>
                <Choice label={tr('Uses')}>
                  <ViewSegment
                    label={tr('Single use')}
                    selected={usesPreset() === '1'}
                    onPress={() => {
                      usesPreset.set('1');
                      error.set('');
                    }}
                  />
                  <ViewSegment
                    label={tr('Up to 10')}
                    selected={usesPreset() === '10'}
                    onPress={() => {
                      usesPreset.set('10');
                      error.set('');
                    }}
                  />
                  <ViewSegment
                    label={tr('Custom')}
                    selected={usesPreset() === 'custom'}
                    onPress={() => {
                      usesPreset.set('custom');
                      error.set('');
                    }}
                  />
                </Choice>
                <If when={usesPreset() === 'custom'}>
                  <View style={{ gap: 4 }}>
                    <Input
                      autoFocus
                      accessibilityLabel={tr('Custom uses')}
                      placeholder={`1–${MAX_ROOM_INVITE_USES}`}
                      value={customUses()}
                      readonly={busy()}
                      onChange={({ value }) => {
                        customUses.set(value);
                        error.set('');
                      }}
                      onSubmit={() => {
                        if (!busy() && resolvedMaxUses() !== null) issue();
                      }}
                      style={{
                        ...inputTextStyle,
                        color: C.text,
                        placeholderColor: C.muted,
                        backgroundColor: C.raised,
                        borderWidth: lineWidth(),
                        borderColor: customUsesError() ? C.danger : C.line,
                        borderRadius: inputBorderRadius(),
                        paddingHorizontal: 10,
                        paddingVertical: 7,
                      }}
                      focusStyle={{ borderColor: customUsesError() ? C.danger : C.accent }}
                    />
                    <If when={Boolean(customUsesError())}>
                      <Text style={{ ...captionTextStyle, color: C.danger }}>
                        {customUsesError()}
                      </Text>
                    </If>
                  </View>
                </If>
              </View>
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
        <If when={sharing()}>
          <ActionButton tone="quiet" label={tr('Back')} onPress={() => active.set(null)} />
        </If>
        <ActionButton
          tone="primary"
          disabled={busy() || (!sharing() && resolvedMaxUses() === null)}
          icon={sharing() ? 'copy' : 'link'}
          label={sharing() ? (copied() ? tr('Copied') : tr('Copy link')) : tr('Create link')}
          onPress={() => {
            if (sharing()) void copy();
            else issue();
          }}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
