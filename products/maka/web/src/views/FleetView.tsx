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
import { formatCompactTime } from '@shared/makaServer';
import { Check, Copy, Monitor, Plus, Smartphone, Trash2 } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { ModalDialog } from '../components/ModalDialog';
import { QrCode } from '../components/QrCode';
import {
  type DirectorySnapshot,
  type IssuedInvite,
  type MakaServerApi,
  type ServerDeviceEntry,
  type ServerHostEntry,
  type WhoAmI,
} from '../lib/api';
import { buildHostJoinCommand, buildServerInviteLink } from '../lib/crypto';

type RevokeTarget =
  | { kind: 'host'; id: string; name: string; purgeMirror: boolean }
  | { kind: 'device'; id: string; name: string };

function shortId(id: string): string {
  return id.length > 14 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id;
}

function CopyRow(props: { label: string; value: string; copyLabel: string; copiedLabel: string }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.value);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard unavailable.
    }
  };
  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between">
        <span className="text-xs font-medium text-secondary">{props.label}</span>
        <button
          type="button"
          onClick={() => void copy()}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-xs text-muted hover:bg-surface hover:text-ink"
        >
          {copied ? (
            <Check className="h-3.5 w-3.5 text-success" />
          ) : (
            <Copy className="h-3.5 w-3.5" />
          )}
          <span>{copied ? props.copiedLabel : props.copyLabel}</span>
        </button>
      </div>
      <pre className="m-0 whitespace-pre-wrap break-all rounded-lg border border-line bg-panel px-3 py-2 font-mono text-[12px] leading-[1.45] text-ink select-all">
        {props.value}
      </pre>
    </div>
  );
}

export function FleetView(props: {
  api: MakaServerApi;
  whoami: WhoAmI;
  directory: DirectorySnapshot;
  onRefreshDirectory: () => Promise<void>;
  onOpenHost: (rootId: string) => void;
  onToast: (message: string) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const isAdmin = props.whoami.role === 'admin';
  const canRevokeDevices = isAdmin || props.whoami.role === 'control';

  const [inviteOpen, setInviteOpen] = useState(false);
  const [role, setRole] = useState<'host' | 'device' | 'any'>('device');
  const [label, setLabel] = useState('');
  const [ttlSecs, setTtlSecs] = useState(3600);
  const [maxUses, setMaxUses] = useState(1);
  const [control, setControl] = useState(false);
  const [inviteBusy, setInviteBusy] = useState(false);
  const [inviteError, setInviteError] = useState('');
  const [issued, setIssued] = useState<IssuedInvite | null>(null);

  const [revokeTarget, setRevokeTarget] = useState<RevokeTarget | null>(null);
  const [revokeBusy, setRevokeBusy] = useState(false);
  const [revokeError, setRevokeError] = useState('');

  const openInviteDialog = () => {
    setIssued(null);
    setInviteError('');
    setLabel('');
    setMaxUses(1);
    setControl(false);
    setInviteOpen(true);
  };

  const submitInvite = async (event: FormEvent) => {
    event.preventDefault();
    if (inviteBusy) return;
    setInviteBusy(true);
    setInviteError('');
    try {
      const result = await props.api.createInvite({
        role,
        label,
        ttlSecs,
        maxUses: Math.max(1, Math.min(100, Number(maxUses) || 1)),
        control,
      });
      setIssued(result);
    } catch (cause) {
      setInviteError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setInviteBusy(false);
    }
  };

  const confirmRevoke = async () => {
    if (!revokeTarget || revokeBusy) return;
    setRevokeBusy(true);
    setRevokeError('');
    try {
      if (revokeTarget.kind === 'host') {
        await props.api.revokeHost(revokeTarget.id, isAdmin && revokeTarget.purgeMirror);
      } else {
        await props.api.revokeDevice(revokeTarget.id);
      }
      setRevokeTarget(null);
      props.onToast(props.tr('Revoked'));
      await props.onRefreshDirectory();
    } catch (cause) {
      setRevokeError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setRevokeBusy(false);
    }
  };

  const hosts: ServerHostEntry[] = props.directory.hosts;
  const devices: ServerDeviceEntry[] = props.directory.devices;
  const issuedPin = issued?.certSha256 ?? props.whoami.certSha256 ?? null;
  const hostByRootId = new Map(hosts.map((host) => [host.rootId, host]));
  const issuedLink = issued
    ? buildServerInviteLink({
        serverUrl: issued.serverUrl,
        token: issued.token,
        certSha256: issuedPin,
        role: issued.role,
      })
    : '';
  const issuedHostCommand = issued
    ? buildHostJoinCommand({
        serverUrl: issued.serverUrl,
        token: issued.token,
        certSha256: issuedPin,
        label,
      })
    : '';

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <header className="flex h-12 shrink-0 items-center justify-between px-5">
        <h2 className="text-[14px] font-semibold text-ink">{props.tr('Fleet')}</h2>
        {isAdmin && (
          <button
            type="button"
            onClick={openInviteDialog}
            className="inline-flex h-10 items-center gap-1.5 rounded-lg bg-action px-3 text-[13px] font-medium text-on-action transition-colors hover:bg-action-hover md:h-8"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>{props.tr('New invite')}</span>
          </button>
        )}
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-6">
        <div className="mx-auto w-full max-w-[820px] space-y-8">
          {/* Computers */}
          <section className="space-y-2.5">
            <div className="flex items-center justify-between px-1">
              <h3 className="text-[13px] font-normal text-muted">
                {props.tr('Computers')} · {hosts.length}
              </h3>
            </div>

            {hosts.length === 0 ? (
              <div className="rounded-[12px] bg-card px-4 py-6 text-center text-[13px] text-muted">
                {props.tr('No computers enrolled yet.')}
              </div>
            ) : (
              <div className="divide-y divide-line overflow-hidden rounded-[12px] bg-card">
                {hosts.map((host) => (
                  <div
                    key={host.rootId}
                    className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                  >
                    <button
                      type="button"
                      onClick={() => props.onOpenHost(host.rootId)}
                      className="flex min-w-0 flex-1 items-center gap-3 text-left"
                    >
                      <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-panel text-secondary">
                        <Monitor className="h-4 w-4" />
                      </div>
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="truncate font-medium text-ink hover:text-accent-text">
                            {host.displayName}
                          </span>
                          <span
                            className={`inline-flex items-center gap-1 text-xs ${host.online ? 'text-success' : 'text-muted'}`}
                          >
                            <span
                              className={`h-1.5 w-1.5 rounded-full ${host.online ? 'bg-success' : 'bg-muted/60'}`}
                            />
                            {host.online ? props.tr('Online') : props.tr('Offline')}
                          </span>
                        </div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted">
                          <span className="font-mono">{shortId(host.rootId)}</span>
                          <span>·</span>
                          <span>
                            {host.lastHeartbeatAtMs !== null
                              ? props.tr('Last seen {time}', {
                                  time: formatCompactTime(host.lastHeartbeatAtMs),
                                })
                              : props.tr('Never seen')}
                          </span>
                        </div>
                      </div>
                    </button>

                    {isAdmin && (
                      <button
                        type="button"
                        onClick={() => {
                          setRevokeError('');
                          setRevokeTarget({
                            kind: 'host',
                            id: host.rootId,
                            name: host.displayName,
                            purgeMirror: false,
                          });
                        }}
                        className="inline-flex h-11 items-center gap-1.5 rounded-lg px-3 text-xs font-medium text-muted transition-colors hover:bg-card-raised hover:text-danger md:h-8 md:px-2.5"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        <span>{props.tr('Revoke')}</span>
                      </button>
                    )}
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Devices */}
          <section className="space-y-2.5">
            <div className="flex items-center justify-between px-1">
              <h3 className="text-[13px] font-normal text-muted">
                {props.tr('Devices')} · {devices.length}
              </h3>
            </div>

            {devices.length === 0 ? (
              <div className="rounded-[12px] bg-card px-4 py-6 text-center text-[13px] text-muted">
                {props.tr('No devices enrolled.')}
              </div>
            ) : (
              <div className="divide-y divide-line overflow-hidden rounded-[12px] bg-card">
                {devices.map((device) => (
                  <div
                    key={device.peerId}
                    className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-3">
                      <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-panel text-secondary">
                        <Smartphone className="h-4 w-4" />
                      </div>
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="truncate font-medium text-ink">
                            {device.displayName}
                          </span>
                          {device.role === 'control' && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[11px] font-medium text-secondary">
                              {props.tr('Control')}
                            </span>
                          )}
                          {device.hostRootId && hostByRootId.has(device.hostRootId) && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[11px] text-muted">
                              {hostByRootId.get(device.hostRootId)!.displayName}
                            </span>
                          )}
                        </div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-x-2 text-xs text-muted">
                          <span className="font-mono">{shortId(device.peerId)}</span>
                          <span>·</span>
                          <span>
                            {props.tr('Joined {time}', {
                              time: formatCompactTime(device.joinedAtMs),
                            })}
                          </span>
                        </div>
                      </div>
                    </div>

                    {canRevokeDevices && (
                      <button
                        type="button"
                        onClick={() => {
                          setRevokeError('');
                          setRevokeTarget({
                            kind: 'device',
                            id: device.peerId,
                            name: device.displayName,
                          });
                        }}
                        className="inline-flex h-11 items-center gap-1.5 rounded-lg px-3 text-xs font-medium text-muted transition-colors hover:bg-card-raised hover:text-danger md:h-8 md:px-2.5"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        <span>{props.tr('Revoke')}</span>
                      </button>
                    )}
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>
      </div>

      {/* Issue invite dialog */}
      <ModalDialog
        open={inviteOpen}
        onOpenChange={setInviteOpen}
        title={props.tr('New invite')}
        closeLabel={props.tr('Close')}
        maxWidthClass="max-w-lg"
        dismissOnBackdrop={Boolean(issued)}
      >
        {!issued ? (
          <form onSubmit={(e) => void submitInvite(e)} className="space-y-4">
            <div className="space-y-1.5">
              <span className="block text-xs font-medium text-secondary">{props.tr('Role')}</span>
              <div className="grid grid-cols-3 gap-1 rounded-lg bg-surface p-0.5">
                {(['device', 'host', 'any'] as const).map((item) => (
                  <button
                    key={item}
                    type="button"
                    onClick={() => setRole(item)}
                    className={`rounded-md py-1.5 text-[13px] font-medium transition-colors ${role === item ? 'bg-canvas text-ink' : 'text-muted hover:text-ink'}`}
                  >
                    {item === 'device'
                      ? props.tr('Device')
                      : item === 'host'
                        ? props.tr('Host')
                        : props.tr('Any')}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-2 gap-3">
              <label className="block space-y-1.5">
                <span className="block text-xs font-medium text-secondary">
                  {props.tr('Expires in')}
                </span>
                <select
                  value={ttlSecs}
                  onChange={(e) => setTtlSecs(Number(e.target.value))}
                  className="h-9 w-full rounded-lg border border-line bg-canvas px-2.5 text-[13px] text-ink focus:border-accent focus:outline-none"
                >
                  <option value={3600}>{props.tr('1 hour')}</option>
                  <option value={86400}>{props.tr('24 hours')}</option>
                  <option value={604800}>{props.tr('7 days')}</option>
                </select>
              </label>

              <label className="block space-y-1.5">
                <span className="block text-xs font-medium text-secondary">
                  {props.tr('Max uses')}
                </span>
                <input
                  type="number"
                  min={1}
                  max={100}
                  value={maxUses}
                  onChange={(e) => setMaxUses(Number(e.target.value))}
                  className="h-9 w-full rounded-lg border border-line bg-canvas px-3 text-[13px] text-ink focus:border-accent focus:outline-none"
                />
              </label>
            </div>

            <label className="block space-y-1.5">
              <span className="block text-xs font-medium text-secondary">{props.tr('Label')}</span>
              <input
                type="text"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder={role === 'host' ? 'Linux Dev Box' : 'iPhone'}
                className="h-9 w-full rounded-lg border border-line bg-canvas px-3 text-[13px] text-ink placeholder:text-muted/60 focus:border-accent focus:outline-none"
              />
            </label>

            <label className="flex cursor-pointer items-center gap-2 text-[13px] text-secondary">
              <input
                type="checkbox"
                checked={control}
                onChange={(e) => setControl(e.target.checked)}
                className="h-4 w-4 rounded accent-accent"
              />
              <span>{props.tr('Allow revoking devices')}</span>
            </label>

            {inviteError && (
              <div role="alert" className="rounded-lg bg-surface px-3 py-2 text-[13px] text-danger">
                {inviteError}
              </div>
            )}

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={() => setInviteOpen(false)}
                className="h-9 rounded-lg px-3.5 text-[13px] font-medium text-secondary hover:bg-surface hover:text-ink"
              >
                {props.tr('Cancel')}
              </button>
              <button
                type="submit"
                disabled={inviteBusy}
                className="h-9 rounded-lg bg-action px-4 text-[13px] font-medium text-on-action hover:bg-action-hover disabled:opacity-40"
              >
                {inviteBusy ? props.tr('Creating…') : props.tr('Create invite')}
              </button>
            </div>
          </form>
        ) : (
          <div className="space-y-4">
            {issued.role !== 'host' && issued.serverUrl.startsWith('https://') && (
              <div className="flex flex-col items-center gap-2 rounded-[12px] bg-card py-4">
                <QrCode value={issuedLink} alt={props.tr('Invite link')} />
                <span className="text-xs text-muted">{props.tr('Scan with Maka on iPhone')}</span>
              </div>
            )}

            <CopyRow
              label={props.tr('Invite link')}
              value={issuedLink}
              copyLabel={props.tr('Copy')}
              copiedLabel={props.tr('Copied')}
            />

            {issued.role !== 'device' && (
              <CopyRow
                label={props.tr('Host join command')}
                value={issuedHostCommand}
                copyLabel={props.tr('Copy')}
                copiedLabel={props.tr('Copied')}
              />
            )}

            <div className="flex justify-end pt-1">
              <button
                type="button"
                onClick={() => setInviteOpen(false)}
                className="h-9 rounded-lg bg-action px-4 text-[13px] font-medium text-on-action hover:bg-action-hover"
              >
                {props.tr('Done')}
              </button>
            </div>
          </div>
        )}
      </ModalDialog>

      {/* Revoke confirmation dialog */}
      <ModalDialog
        open={Boolean(revokeTarget)}
        onOpenChange={(open) => {
          if (!open) {
            setRevokeTarget(null);
          }
        }}
        title={revokeTarget ? props.tr('Revoke {name}?', { name: revokeTarget.name }) : ''}
        closeLabel={props.tr('Close')}
      >
        <div className="space-y-4">
          <p className="text-[13px] text-secondary">
            {props.tr('Active connections will be disconnected immediately.')}
          </p>
          {isAdmin && revokeTarget?.kind === 'host' && (
            <label className="flex cursor-pointer items-start gap-2.5 rounded-lg bg-card px-3 py-2.5 text-[13px] text-secondary">
              <input
                type="checkbox"
                checked={revokeTarget.purgeMirror}
                onChange={(e) =>
                  setRevokeTarget((prev) =>
                    prev?.kind === 'host' ? { ...prev, purgeMirror: e.target.checked } : prev,
                  )
                }
                className="mt-0.5 h-4 w-4 shrink-0 rounded accent-accent"
              />
              <span className="space-y-0.5">
                <span className="block font-medium text-ink">
                  {props.tr('Also delete mirrored history on this server')}
                </span>
                <span className="block text-xs text-muted">
                  {props.tr(
                    'Frees server disk space immediately. Local conversations on that computer are unaffected.',
                  )}
                </span>
              </span>
            </label>
          )}
          {revokeError && (
            <div role="alert" className="rounded-lg bg-surface px-3 py-2 text-[13px] text-danger">
              {revokeError}
            </div>
          )}
          <div className="flex justify-end gap-2">
            <button
              type="button"
              // Destructive confirmation dialogs focus Cancel by default.
              autoFocus
              onClick={() => setRevokeTarget(null)}
              className="h-9 rounded-lg px-3.5 text-[13px] font-medium text-secondary hover:bg-surface hover:text-ink"
            >
              {props.tr('Cancel')}
            </button>
            <button
              type="button"
              disabled={revokeBusy}
              onClick={() => void confirmRevoke()}
              className="h-9 rounded-lg bg-danger px-4 text-[13px] font-medium text-white hover:opacity-90 disabled:opacity-40"
            >
              {revokeBusy ? props.tr('Revoking…') : props.tr('Revoke')}
            </button>
          </div>
        </div>
      </ModalDialog>
    </div>
  );
}
