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

import { keyboardFrame, safeArea, Scroll, signal, Text, View, windowSize } from 'nsh';
import { parseServerInviteLink } from '../../../../../plugins/shared/makaServer.ts';
import { Icon } from '../../../workbench/app/Icon';
import { tr } from '../../../workbench/app/locale';
import { HeroMark } from '../../../workbench/app/QuickBar';
import {
  SettingsButton,
  SettingsInput,
  SettingsProblem,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
} from '../../../workbench/app/SettingsPage';
import { FONT_SIZES, FONT_WEIGHTS, lookRadius, useResolvedTheme } from '@maka-agent/ui';
import { ApiError, joinDeviceWithInvite } from '../lib/api';
import { createDeviceEnrollmentProof } from '../lib/crypto';
import { webHostRuntime } from '../webHost';

type PendingInviteAttempt = {
  inviteToken: string;
  peerId: string;
  proof: string;
  deviceToken?: string;
};

function normalizeOrigin(rawUrl: string): string | null {
  try {
    return new URL(rawUrl).origin.toLowerCase();
  } catch {
    return null;
  }
}

export function SignInView(props: {
  initialInvite?: string;
  initialError?: string;
  onSignedIn(): void;
}) {
  const mode = signal<'invite' | 'token'>(props.initialInvite ? 'invite' : 'token');
  const inviteInput = signal(props.initialInvite ?? '');
  const deviceName = signal('Web Browser');
  const tokenInput = signal('');
  const rememberMe = signal(true);
  const busy = signal(false);
  const error = signal<string>(props.initialError ?? '');
  // Retain peer/proof and any already-issued device token per invite so a dropped
  // response on a single-use invite can be retried idempotently.
  let pendingAttempt: PendingInviteAttempt | null = null;

  const submitToken = async () => {
    const clean = tokenInput().trim();
    if (!clean || busy()) return;
    busy.set(true);
    error.set('');
    try {
      await webHostRuntime.signIn(clean, rememberMe());
      props.onSignedIn();
    } catch (cause) {
      error.set(
        cause instanceof ApiError && cause.status === 401
          ? tr('Invalid token or unauthorized.')
          : cause instanceof Error
            ? cause.message
            : tr('Invalid token or unauthorized.'),
      );
    } finally {
      busy.set(false);
    }
  };

  const submitInvite = async () => {
    const raw = inviteInput().trim();
    if (!raw || busy()) return;
    busy.set(true);
    error.set('');
    try {
      let inviteToken = raw;
      if (raw.startsWith('maka://')) {
        const parsed = parseServerInviteLink(raw);
        const candidateOrigins = (
          parsed.serverUrls?.length ? parsed.serverUrls : [parsed.serverUrl]
        )
          .map(normalizeOrigin)
          .filter((origin): origin is string => Boolean(origin));
        const primaryOrigin = candidateOrigins[0];
        const localOrigin = normalizeOrigin(webHostRuntime.currentOrigin());
        if (!primaryOrigin) {
          throw new Error(tr('Invalid Maka Server invitation link.'));
        }
        if (localOrigin && !candidateOrigins.includes(localOrigin)) {
          throw new Error(
            tr('This invite belongs to {origin}. Open that server to join.', {
              origin: primaryOrigin,
            }),
          );
        }
        inviteToken = parsed.inviteToken;
      }

      if (!pendingAttempt || pendingAttempt.inviteToken !== inviteToken) {
        const { peerId, proof } = await createDeviceEnrollmentProof(inviteToken);
        pendingAttempt = { inviteToken, peerId, proof };
      }

      if (!pendingAttempt.deviceToken) {
        const joined = await joinDeviceWithInvite({
          inviteToken,
          peerId: pendingAttempt.peerId,
          displayName: deviceName().trim() || 'Web Browser',
          proof: pendingAttempt.proof,
        });
        pendingAttempt.deviceToken = joined.deviceToken;
      }

      await webHostRuntime.signIn(pendingAttempt.deviceToken, rememberMe());
      pendingAttempt = null;
      props.onSignedIn();
    } catch (cause) {
      error.set(cause instanceof Error ? cause.message : tr('Invalid token or unauthorized.'));
    } finally {
      busy.set(false);
    }
  };

  const submit = () => {
    if (mode() === 'invite') void submitInvite();
    else void submitToken();
  };

  const theme = () => useResolvedTheme();
  const canSubmit = () =>
    !busy() && (mode() === 'invite' ? Boolean(inviteInput().trim()) : Boolean(tokenInput().trim()));

  return (
    <Scroll
      style={{ flex: 1, minHeight: 0, backgroundColor: theme().surfaces.canvas.background }}
      contentStyle={{
        flexGrow: 1,
        alignItems: 'center',
        justifyContent: 'center',
        paddingTop: 20 + safeArea().top,
        paddingLeft: (windowSize().width < 520 ? 12 : 20) + safeArea().left,
        paddingRight: (windowSize().width < 520 ? 12 : 20) + safeArea().right,
        paddingBottom: 20 + Math.max(safeArea().bottom, keyboardFrame().height),
      }}
    >
      <View
        style={{
          width: '100%',
          maxWidth: 440,
          backgroundColor: theme().surfaces.panel.background,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
          padding: windowSize().width < 520 ? 16 : 24,
          gap: 20,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12 }}>
          <HeroMark size={28} />
          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
            <Text
              style={{
                fontSize: FONT_SIZES.title,
                lineHeight: 24,
                fontWeight: FONT_WEIGHTS.semibold,
                color: theme().surfaces.panel.foregrounds.text,
              }}
            >
              {tr('Maka Server')}
            </Text>
            <Text
              style={[
                {
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: theme().terminal ? 16 : 20,
                  color: theme().surfaces.panel.foregrounds.muted,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {webHostRuntime.currentOrigin() || tr('Connecting…')}
            </Text>
          </View>
        </View>

        <SettingsSection>
          <SettingsSegmented
            label={tr('Sign in')}
            value={mode()}
            choices={[
              { value: 'token', title: tr('Token') },
              { value: 'invite', title: tr('Invite') },
            ]}
            disabled={busy()}
            change={(next) => {
              mode.set(next === 'invite' ? 'invite' : 'token');
              error.set('');
            }}
          />

          <If
            when={mode() === 'invite'}
            else={
              <SettingsInput
                label={tr('Access token')}
                stacked
                masked
                value={tokenInput()}
                placeholder="maka_…"
                disabled={busy()}
                change={(value) => {
                  tokenInput.set(value);
                  if (error()) error.set('');
                }}
                onSubmit={submit}
              />
            }
          >
            <SettingsInput
              label={tr('Invitation link or token')}
              stacked
              value={inviteInput()}
              placeholder="maka://server/v1?url=…&invite=…"
              disabled={busy()}
              change={(value) => {
                inviteInput.set(value);
                if (error()) error.set('');
              }}
              onSubmit={submit}
            />
            <SettingsInput
              label={tr('Device name')}
              stacked
              value={deviceName()}
              placeholder="Web Browser"
              disabled={busy()}
              change={(value) => deviceName.set(value)}
              onSubmit={submit}
            />
          </If>

          <SettingsSwitch
            label={tr('Stay signed in')}
            checked={rememberMe()}
            disabled={busy()}
            onPress={() => rememberMe.set(!rememberMe())}
          />
        </SettingsSection>

        <If when={Boolean(error())}>
          <SettingsProblem message={error()} />
        </If>

        <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
          <SettingsButton
            label={
              busy()
                ? mode() === 'invite'
                  ? tr('Joining…')
                  : tr('Signing in…')
                : mode() === 'invite'
                  ? tr('Join')
                  : tr('Sign in')
            }
            tone="primary"
            disabled={!canSubmit()}
            onPress={submit}
          />
        </View>
      </View>
    </Scroll>
  );
}
