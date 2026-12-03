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
import { Tabs } from '@base-ui/react/tabs';
import { parseServerInviteLink } from '@shared/makaServer';
import { Globe } from 'lucide-react';
import { type FormEvent, useRef, useState } from 'react';
import { MakaMark } from '../components/MakaMark';
import { ApiError, joinDeviceWithInvite, MakaServerApi, type WhoAmI } from '../lib/api';
import { createDeviceEnrollmentProof } from '../lib/crypto';
import { type Locale, SUPPORTED_LOCALES } from '../lib/i18n';

export function SignInView(props: {
  locale: Locale;
  onChangeLocale: (locale: Locale) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
  onAuthenticated: (token: string, whoami: WhoAmI, persist: boolean) => void;
}) {
  const [tab, setTab] = useState<'token' | 'invite'>('token');
  const [token, setToken] = useState('');
  const [inviteInput, setInviteInput] = useState('');
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName());
  const [persist, setPersist] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [mismatchOrigin, setMismatchOrigin] = useState<string | null>(null);
  const pendingJoinRef = useRef<{
    inviteToken: string;
    peerId: string;
    proof: string;
    deviceToken?: string;
  } | null>(null);

  const submitToken = async (event: FormEvent) => {
    event.preventDefault();
    const trimmed = token.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setError('');
    try {
      const api = new MakaServerApi(trimmed);
      const me = await api.whoami();
      props.onAuthenticated(trimmed, me, persist);
    } catch (cause) {
      if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403)) {
        setError(props.tr('Invalid token or unauthorized.'));
      } else {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      setBusy(false);
    }
  };

  const submitInvite = async (event: FormEvent) => {
    event.preventDefault();
    const raw = inviteInput.trim();
    if (!raw || busy) return;
    setBusy(true);
    setError('');
    setMismatchOrigin(null);
    try {
      let inviteToken = raw;
      if (raw.startsWith('maka://')) {
        const parsed = parseServerInviteLink(raw);
        const targetUrl = new URL(parsed.serverUrl);
        const targetOrigin = targetUrl.origin;
        if (targetOrigin !== window.location.origin) {
          // When opened over the built-in server's loopback HTTP listener, verify via
          // same-origin /api/v1/health whether this listener belongs to the exact same
          // server instance that issued the HTTPS invite before accepting it locally.
          let sameInstanceLoopback = false;
          const host = window.location.hostname;
          if (host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1') {
            try {
              const healthRes = await fetch('/api/v1/health', { cache: 'no-store' });
              if (healthRes.ok) {
                const health = (await healthRes.json()) as { serverUrl?: string };
                if (health.serverUrl && new URL(health.serverUrl).origin === targetOrigin) {
                  sameInstanceLoopback = true;
                }
              }
            } catch {
              sameInstanceLoopback = false;
            }
          }
          if (!sameInstanceLoopback) {
            setMismatchOrigin(
              targetUrl.protocol === 'http:' || targetUrl.protocol === 'https:'
                ? targetOrigin
                : null,
            );
            setError(
              props.tr('This invite belongs to {origin}. Open that server to join.', {
                origin: targetOrigin,
              }),
            );
            return;
          }
        }
        inviteToken = parsed.inviteToken;
      }

      // Reuse the same (peerId, proof) across retries for this invite so the
      // server's idempotent enrollment path succeeds if an earlier response dropped.
      let attempt = pendingJoinRef.current;
      if (!attempt || attempt.inviteToken !== inviteToken) {
        const { peerId, proof } = await createDeviceEnrollmentProof(inviteToken);
        attempt = { inviteToken, peerId, proof };
        pendingJoinRef.current = attempt;
      }

      let deviceToken = attempt.deviceToken;
      if (!deviceToken) {
        const joined = await joinDeviceWithInvite({
          inviteToken,
          peerId: attempt.peerId,
          displayName: deviceName.trim() || 'Maka Web',
          proof: attempt.proof,
        });
        deviceToken = joined.deviceToken;
        attempt.deviceToken = deviceToken;
      }

      const api = new MakaServerApi(deviceToken);
      const me = await api.whoami();
      pendingJoinRef.current = null;
      props.onAuthenticated(deviceToken, me, persist);
    } catch (cause) {
      setError(cause instanceof Error ? props.tr(cause.message) : String(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-full items-center justify-center bg-chrome px-4 py-10">
      <div className="w-full max-w-[380px] rounded-[12px] border border-line bg-floating p-6 shadow-dialog">
        <div className="mb-5 flex items-center justify-between gap-2.5">
          <div className="flex min-w-0 items-center gap-2.5">
            <MakaMark size={26} />
            <div className="min-w-0">
              <h1 className="text-[15px] font-semibold tracking-[-0.01em] text-ink">
                {props.tr('Maka Server')}
              </h1>
              <div className="truncate font-mono text-xs text-muted">{window.location.host}</div>
            </div>
          </div>
          <label className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-xs font-medium text-muted hover:bg-surface hover:text-ink">
            <Globe className="h-3.5 w-3.5 shrink-0 pointer-events-none" aria-hidden="true" />
            <select
              aria-label={props.tr('Language')}
              title={props.tr('Language')}
              value={props.locale}
              onChange={(e) => props.onChangeLocale(e.target.value as Locale)}
              className="max-w-[116px] cursor-pointer truncate rounded bg-transparent text-xs font-medium text-inherit focus:outline-none focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              {SUPPORTED_LOCALES.map((entry) => (
                <option key={entry.tag} value={entry.tag} className="bg-canvas text-ink">
                  {entry.autonym}
                </option>
              ))}
            </select>
          </label>
        </div>

        <Tabs.Root
          value={tab}
          onValueChange={(value) => {
            setTab(value as 'token' | 'invite');
            setError('');
          }}
        >
          <Tabs.List className="mb-4 grid grid-cols-2 rounded-lg bg-surface p-0.5">
            <Tabs.Tab
              value="token"
              className="rounded-md px-3 py-2 text-[13px] font-medium text-muted transition-colors aria-selected:bg-floating aria-selected:text-ink aria-selected:shadow-xs md:py-1.5"
            >
              {props.tr('Token')}
            </Tabs.Tab>
            <Tabs.Tab
              value="invite"
              className="rounded-md px-3 py-2 text-[13px] font-medium text-muted transition-colors aria-selected:bg-floating aria-selected:text-ink aria-selected:shadow-xs md:py-1.5"
            >
              {props.tr('Invite')}
            </Tabs.Tab>
          </Tabs.List>

          <Tabs.Panel value="token">
            <form onSubmit={(e) => void submitToken(e)} className="space-y-4">
              <label className="block space-y-1.5">
                <span className="block text-xs font-medium text-secondary">
                  {props.tr('Access token')}
                </span>
                <input
                  type="password"
                  autoComplete="current-password"
                  autoFocus
                  value={token}
                  onChange={(e) => setToken(e.target.value)}
                  placeholder="maka_..."
                  className="h-9 w-full rounded-lg border border-line bg-canvas px-3 font-mono text-[13px] text-ink placeholder:text-muted/60 focus:border-accent focus:outline-none"
                />
              </label>

              <label className="flex cursor-pointer items-center gap-2 text-[13px] text-secondary">
                <input
                  type="checkbox"
                  checked={persist}
                  onChange={(e) => setPersist(e.target.checked)}
                  className="h-4 w-4 rounded accent-accent"
                />
                <span>{props.tr('Stay signed in')}</span>
              </label>

              {error && (
                <div
                  role="alert"
                  className="rounded-lg bg-surface px-3 py-2 text-[13px] text-danger"
                >
                  {error}
                </div>
              )}

              <button
                type="submit"
                disabled={busy || !token.trim()}
                className="h-11 w-full rounded-lg bg-action px-4 text-[13px] font-medium text-on-action transition-colors hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-9"
              >
                {busy ? props.tr('Signing in…') : props.tr('Sign in')}
              </button>
            </form>
          </Tabs.Panel>

          <Tabs.Panel value="invite">
            <form onSubmit={(e) => void submitInvite(e)} className="space-y-4">
              <label className="block space-y-1.5">
                <span className="block text-xs font-medium text-secondary">
                  {props.tr('Invitation link or token')}
                </span>
                <input
                  type="text"
                  value={inviteInput}
                  onChange={(e) => {
                    setInviteInput(e.target.value);
                    setMismatchOrigin(null);
                    pendingJoinRef.current = null;
                  }}
                  placeholder="maka://server/v1?..."
                  className="h-9 w-full rounded-lg border border-line bg-canvas px-3 font-mono text-[13px] text-ink placeholder:text-muted/60 focus:border-accent focus:outline-none"
                />
              </label>

              <label className="block space-y-1.5">
                <span className="block text-xs font-medium text-secondary">
                  {props.tr('Device name')}
                </span>
                <input
                  type="text"
                  value={deviceName}
                  onChange={(e) => setDeviceName(e.target.value)}
                  className="h-9 w-full rounded-lg border border-line bg-canvas px-3 text-[13px] text-ink focus:border-accent focus:outline-none"
                />
              </label>

              <label className="flex cursor-pointer items-center gap-2 text-[13px] text-secondary">
                <input
                  type="checkbox"
                  checked={persist}
                  onChange={(e) => setPersist(e.target.checked)}
                  className="h-4 w-4 rounded accent-accent"
                />
                <span>{props.tr('Stay signed in')}</span>
              </label>

              {error && (
                <div
                  role="alert"
                  className="rounded-lg bg-surface px-3 py-2 text-[13px] text-danger"
                >
                  {error}
                </div>
              )}

              <button
                type="submit"
                disabled={busy || !inviteInput.trim()}
                className="h-11 w-full rounded-lg bg-action px-4 text-[13px] font-medium text-on-action transition-colors hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-9"
              >
                {busy ? props.tr('Joining…') : props.tr('Join')}
              </button>
            </form>
          </Tabs.Panel>
        </Tabs.Root>
      </div>
    </div>
  );
}

function defaultDeviceName(): string {
  const ua = navigator.userAgent || '';
  if (ua.includes('iPhone')) return 'iPhone Browser';
  if (ua.includes('iPad')) return 'iPad Browser';
  if (ua.includes('Mac')) return 'Mac Browser';
  if (ua.includes('Windows')) return 'Windows Browser';
  if (ua.includes('Linux')) return 'Linux Browser';
  return 'Maka Web';
}
