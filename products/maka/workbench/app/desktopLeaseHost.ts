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

import { host as shell, platform, signal, untracked, type Signal } from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import type {
  DesktopCapability,
  InstanceId,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import type {
  UiDesktopCapability,
  UiDesktopLease,
  UiDesktopLeaseRequest,
  UiDesktopLeaseRequestResult,
  UiDesktopLeaseRevokedEvent,
  UiDesktopLeaseRevokeReason,
  UiDesktopLeases,
  UiDesktopLeaseStatus,
} from '../../../../packages/plugin-sdk/src/workbench.js';

export type LeasePermissionGrant = 'accessibility' | 'input_monitoring' | 'screen_recording';

export const CAPABILITY_REQUIRED_GRANTS: Record<
  UiDesktopCapability,
  readonly LeasePermissionGrant[]
> = {
  keyMapping: ['accessibility', 'input_monitoring'],
  menuBarItems: ['accessibility', 'screen_recording'],
};

const MAX_PLUGIN_NAME_BYTES = 128;
const MAX_SUMMARY_BYTES = 256;
const MAX_DETAILS_COUNT = 16;
const MAX_DETAIL_BYTES = 160;
const MAX_SCOPE_DIGEST_BYTES = 128;

export interface ActiveDesktopLease {
  readonly leaseId: string;
  readonly owner: string;
  readonly instanceId: string;
  readonly packageId: string;
  readonly pluginName: string;
  readonly capability: UiDesktopCapability;
  readonly summary: string;
  readonly details: readonly string[];
  readonly scopeDigest: string | null;
  readonly grantedAtMs: number;
}

export interface PendingDesktopLeasePrompt {
  readonly promptId: number;
  readonly owner: string;
  readonly instanceId: string;
  readonly packageId: string;
  readonly pluginName: string;
  readonly capability: UiDesktopCapability;
  readonly summary: string;
  readonly details: readonly string[];
  readonly scopeDigest: string | null;
  readonly requiredGrants: readonly LeasePermissionGrant[];
}

type LeaseChangedPayload =
  | { kind: 'granted'; lease: ActiveDesktopLease }
  | { kind: 'revoked'; lease: ActiveDesktopLease; reason: UiDesktopLeaseRevokeReason };

type GrantWireResponse = ActiveDesktopLease & { token: string };

type StatusWireResponse = {
  active: boolean;
  lease: ActiveDesktopLease | null;
  tokenValid: boolean;
};

type OwnerMeta = {
  owner: string;
  instanceId: string;
  packageId: string;
  pluginName: string;
  declaredCapabilities: readonly DesktopCapability[];
};

type PendingEntry = {
  prompt: PendingDesktopLeasePrompt;
  resolve(result: UiDesktopLeaseRequestResult): void;
  onGranted(lease: UiDesktopLease): void;
  isDisposed(): boolean;
};

// Bootstrap, App, and Settings are built into separate JS bundles that execute
// inside one QuickJS isolate; share one authoritative host state via Symbol.for.
const LEASE_HOST_STATE_KEY = Symbol.for('maka.workbench.desktopLeaseHost');

interface LeaseHostState {
  activeLeases: Signal<ActiveDesktopLease[]>;
  pendingPrompt: Signal<PendingDesktopLeasePrompt | null>;
  canOpenSystemPermissions: Signal<boolean>;
  ownerRevokedListeners: Map<string, Set<(event: UiDesktopLeaseRevokedEvent) => void>>;
  ownerTokenCleanup: Map<string, (leaseId: string, capability: UiDesktopCapability) => void>;
  pendingEntry: PendingEntry | null;
  approvingEntry: PendingEntry | null;
  shellBound: boolean;
  nextOwnerSeq: number;
  nextPromptSeq: number;
  openSystemPermissionsHandler: (() => void) | null;
}

type GlobalWithLeaseHost = typeof globalThis & {
  [LEASE_HOST_STATE_KEY]?: LeaseHostState;
};

function hostState(): LeaseHostState {
  const host = globalThis as GlobalWithLeaseHost;
  let state = host[LEASE_HOST_STATE_KEY];
  if (!state) {
    state = {
      activeLeases: signal<ActiveDesktopLease[]>([]),
      pendingPrompt: signal<PendingDesktopLeasePrompt | null>(null),
      canOpenSystemPermissions: signal(false),
      ownerRevokedListeners: new Map(),
      ownerTokenCleanup: new Map(),
      pendingEntry: null,
      approvingEntry: null,
      shellBound: false,
      nextOwnerSeq: 0,
      nextPromptSeq: 0,
      openSystemPermissionsHandler: null,
    };
    host[LEASE_HOST_STATE_KEY] = state;
  }
  return state;
}

const hasShell = () => Boolean(shell && typeof shell.available === 'function' && shell.available());

export const desktopLeasesSupported = () => hasShell() && platform.os === 'macos';

export const leaseInstanceIdKey = (instance: InstanceId) => JSON.stringify(instance);

export function allocateDesktopLeaseOwner(): string {
  const state = hostState();
  state.nextOwnerSeq += 1;
  return `lease-owner-${state.nextOwnerSeq}`;
}

export function registerDesktopLeaseSystemPermissionsOpener(handler: () => void): () => void {
  const state = hostState();
  state.openSystemPermissionsHandler = handler;
  state.canOpenSystemPermissions.set(true);
  return () => {
    if (state.openSystemPermissionsHandler === handler) {
      state.openSystemPermissionsHandler = null;
      state.canOpenSystemPermissions.set(false);
    }
  };
}

export function openDesktopLeaseSystemPermissions(): void {
  hostState().openSystemPermissionsHandler?.();
}

function utf8CodePointBytes(cp: number): number {
  if (cp <= 0x7f) return 1;
  if (cp <= 0x7ff) return 2;
  if (cp <= 0xffff) return 3;
  return 4;
}

function utf8ByteLength(value: string): number {
  let total = 0;
  for (const ch of value) {
    total += utf8CodePointBytes(ch.codePointAt(0)!);
  }
  return total;
}

function isDisallowedControlOrBidi(cp: number): boolean {
  return (
    cp <= 0x1f ||
    (cp >= 0x7f && cp <= 0x9f) ||
    cp === 0x200e ||
    cp === 0x200f ||
    (cp >= 0x202a && cp <= 0x202e) ||
    (cp >= 0x2066 && cp <= 0x2069)
  );
}

function sanitizeDisplay(value: unknown, maxBytes: number): string | null {
  if (typeof value !== 'string') return null;
  if (utf8ByteLength(value) > maxBytes * 4) return null;
  let cleaned = '';
  for (const ch of value) {
    const cp = ch.codePointAt(0)!;
    if (cp === 0x09 || cp === 0x0a || cp === 0x0d) {
      cleaned += ' ';
    } else if (!isDisallowedControlOrBidi(cp)) {
      cleaned += ch;
    }
  }
  const trimmed = cleaned.trim();
  if (!trimmed || utf8ByteLength(trimmed) > maxBytes) return null;
  return trimmed;
}

function sanitizePluginName(value: string): string {
  let cleaned = '';
  let bytes = 0;
  for (const ch of value) {
    const cp = ch.codePointAt(0)!;
    if (cp === 0x09 || cp === 0x0a || cp === 0x0d) {
      if (bytes + 1 > MAX_PLUGIN_NAME_BYTES) break;
      cleaned += ' ';
      bytes += 1;
    } else if (!isDisallowedControlOrBidi(cp)) {
      const len = utf8CodePointBytes(cp);
      if (bytes + len > MAX_PLUGIN_NAME_BYTES) break;
      cleaned += ch;
      bytes += len;
    }
  }
  return cleaned.trim() || 'Plugin';
}

function sanitizeOptionalIdentifier(
  value: unknown,
  maxBytes: number,
): { ok: true; value: string | null } | { ok: false } {
  if (value === undefined || value === null || value === '') {
    return { ok: true, value: null };
  }
  if (typeof value !== 'string') return { ok: false };
  if (utf8ByteLength(value) > maxBytes) return { ok: false };
  for (const ch of value) {
    if (isDisallowedControlOrBidi(ch.codePointAt(0)!)) {
      return { ok: false };
    }
  }
  return { ok: true, value };
}

function upsertActiveLease(lease: ActiveDesktopLease) {
  hostState().activeLeases.update((current) => [
    ...current.filter(
      (item) => item.capability !== lease.capability && item.leaseId !== lease.leaseId,
    ),
    lease,
  ]);
}

function removeActiveLease(leaseId: string) {
  hostState().activeLeases.update((current) => current.filter((item) => item.leaseId !== leaseId));
}

function removeOwnerLeases(owner: string) {
  hostState().activeLeases.update((current) => current.filter((item) => item.owner !== owner));
}

function ensureShellBound() {
  const state = hostState();
  if (state.shellBound || !hasShell()) return;
  state.shellBound = true;
  shell.on<LeaseChangedPayload>('desktopLeases.changed', (payload) => {
    if (!payload || typeof payload !== 'object' || !payload.lease) return;
    if (payload.kind === 'granted') {
      upsertActiveLease(payload.lease);
      return;
    }
    if (payload.kind === 'revoked') {
      removeActiveLease(payload.lease.leaseId);
      state.ownerTokenCleanup.get(payload.lease.owner)?.(
        payload.lease.leaseId,
        payload.lease.capability,
      );
      const listeners = state.ownerRevokedListeners.get(payload.lease.owner);
      if (listeners && listeners.size > 0) {
        const event: UiDesktopLeaseRevokedEvent = {
          leaseId: payload.lease.leaseId,
          capability: payload.lease.capability,
          reason: payload.reason,
        };
        for (const listener of [...listeners]) {
          try {
            listener(event);
          } catch {
            // Isolate plugin listener failures from host lease bookkeeping.
          }
        }
      }
    }
  });
  void refreshDesktopLeases();
}

export async function refreshDesktopLeases(): Promise<void> {
  if (!hasShell()) return;
  try {
    const listed = await shell.call<ActiveDesktopLease[]>('desktopLeases.list', {});
    if (Array.isArray(listed)) {
      hostState().activeLeases.set(listed);
    }
  } catch {
    // Keep last known snapshot when shell channel is temporarily unavailable.
  }
}

export const desktopLeaseHost = {
  activeLeases: () => {
    ensureShellBound();
    return hostState().activeLeases();
  },
  pendingPrompt: () => hostState().pendingPrompt(),
  canOpenSystemPermissions: () => hostState().canOpenSystemPermissions(),
  activeForCapability(capability: UiDesktopCapability): ActiveDesktopLease | null {
    ensureShellBound();
    return (
      hostState()
        .activeLeases()
        .find((item) => item.capability === capability) ?? null
    );
  },
  activeForInstance(
    instance: InstanceId,
    capability: UiDesktopCapability,
  ): ActiveDesktopLease | null {
    ensureShellBound();
    const id = leaseInstanceIdKey(instance);
    return (
      hostState()
        .activeLeases()
        .find((item) => item.instanceId === id && item.capability === capability) ?? null
    );
  },
  async revoke(leaseId: string): Promise<boolean> {
    if (!hasShell()) return false;
    const result = await shell.call<{ revoked: boolean }>('desktopLeases.revoke', { leaseId });
    if (result?.revoked) {
      removeActiveLease(leaseId);
    }
    return Boolean(result?.revoked);
  },
};

export function denyPendingDesktopLease(
  reason: 'userDenied' | 'permissionRequired' | 'disposed' = 'userDenied',
) {
  const state = hostState();
  const entry = state.pendingEntry;
  if (!entry) return;
  state.pendingEntry = null;
  state.pendingPrompt.set(null);
  entry.resolve({ status: 'denied', reason });
}

export async function approvePendingDesktopLease(): Promise<void> {
  const state = hostState();
  const entry = state.pendingEntry;
  if (!entry || state.approvingEntry !== null) return;
  if (entry.isDisposed()) {
    denyPendingDesktopLease('disposed');
    return;
  }
  if (!desktopLeasesSupported()) {
    state.pendingEntry = null;
    state.pendingPrompt.set(null);
    entry.resolve({ status: 'denied', reason: 'unsupported' });
    return;
  }
  state.approvingEntry = entry;
  try {
    const response = await shell.call<GrantWireResponse>('desktopLeases.grant', {
      owner: entry.prompt.owner,
      instanceId: entry.prompt.instanceId,
      packageId: entry.prompt.packageId,
      pluginName: entry.prompt.pluginName,
      capability: entry.prompt.capability,
      summary: entry.prompt.summary,
      details: entry.prompt.details,
      scopeDigest: entry.prompt.scopeDigest,
    });
    if (entry.isDisposed()) {
      void shell
        .call('desktopLeases.revokeOwner', { owner: entry.prompt.owner })
        .catch(() => undefined);
      removeOwnerLeases(entry.prompt.owner);
      if (state.pendingEntry === entry) {
        state.pendingEntry = null;
        state.pendingPrompt.set(null);
        entry.resolve({ status: 'denied', reason: 'disposed' });
      }
      return;
    }
    if (state.pendingEntry !== entry) {
      // Roll back only this grant so sibling capability leases held by the same owner survive.
      void shell
        .call('desktopLeases.revoke', {
          owner: entry.prompt.owner,
          leaseId: response.leaseId,
          token: response.token,
        })
        .catch(() => undefined);
      removeActiveLease(response.leaseId);
      return;
    }
    state.pendingEntry = null;
    state.pendingPrompt.set(null);
    const snapshot: ActiveDesktopLease = {
      leaseId: response.leaseId,
      owner: response.owner,
      instanceId: response.instanceId,
      packageId: response.packageId,
      pluginName: response.pluginName,
      capability: response.capability,
      summary: response.summary,
      details: response.details,
      scopeDigest: response.scopeDigest,
      grantedAtMs: response.grantedAtMs,
    };
    upsertActiveLease(snapshot);
    const lease: UiDesktopLease = {
      leaseId: response.leaseId,
      token: response.token,
      capability: response.capability,
      summary: response.summary,
      details: response.details,
      scopeDigest: response.scopeDigest,
      grantedAtMs: response.grantedAtMs,
    };
    entry.onGranted(lease);
    entry.resolve({ status: 'granted', lease });
  } catch {
    if (state.pendingEntry === entry) {
      state.pendingEntry = null;
      state.pendingPrompt.set(null);
      entry.resolve({ status: 'denied', reason: 'userDenied' });
    }
  } finally {
    if (state.approvingEntry === entry) {
      state.approvingEntry = null;
    }
  }
}

export function createDesktopLeasesHandle(meta: OwnerMeta): {
  api: UiDesktopLeases;
  dispose(): void;
} {
  ensureShellBound();
  const state = hostState();
  let disposed = false;
  const listeners = new Set<(event: UiDesktopLeaseRevokedEvent) => void>();
  const tokensByLeaseId = new Map<string, { token: string; capability: UiDesktopCapability }>();
  const activeByCapability = new Map<UiDesktopCapability, { leaseId: string; token: string }>();

  const forgetLease = (leaseId: string, capability?: UiDesktopCapability) => {
    const entry = tokensByLeaseId.get(leaseId);
    tokensByLeaseId.delete(leaseId);
    const cap = capability ?? entry?.capability;
    if (cap && activeByCapability.get(cap)?.leaseId === leaseId) {
      activeByCapability.delete(cap);
    }
  };

  state.ownerRevokedListeners.set(meta.owner, listeners);
  state.ownerTokenCleanup.set(meta.owner, forgetLease);

  const isDeclared = (capability: UiDesktopCapability) =>
    meta.declaredCapabilities.includes(capability);

  const sanitizedPluginName = sanitizePluginName(meta.pluginName);

  const api: UiDesktopLeases = {
    request(input: UiDesktopLeaseRequest): Promise<UiDesktopLeaseRequestResult> {
      if (disposed) return Promise.resolve({ status: 'denied', reason: 'disposed' });
      if (!desktopLeasesSupported()) {
        return Promise.resolve({ status: 'denied', reason: 'unsupported' });
      }
      if (
        !input ||
        typeof input !== 'object' ||
        (input.capability !== 'keyMapping' && input.capability !== 'menuBarItems') ||
        !isDeclared(input.capability)
      ) {
        return Promise.resolve({ status: 'denied', reason: 'undeclared' });
      }

      const summary = sanitizeDisplay(input.summary, MAX_SUMMARY_BYTES);
      if (!summary) {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }

      const details: string[] = [];
      if (input.details !== undefined) {
        if (!Array.isArray(input.details) || input.details.length > MAX_DETAILS_COUNT) {
          return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
        }
        for (const item of input.details) {
          const sanitized = sanitizeDisplay(item, MAX_DETAIL_BYTES);
          if (!sanitized) {
            return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
          }
          details.push(sanitized);
        }
      }

      const digest = sanitizeOptionalIdentifier(input.scopeDigest, MAX_SCOPE_DIGEST_BYTES);
      if (!digest.ok) {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }

      if (
        state.pendingEntry !== null ||
        state.approvingEntry !== null ||
        untracked(state.pendingPrompt) !== null
      ) {
        return Promise.resolve({ status: 'denied', reason: 'busy' });
      }

      state.nextPromptSeq += 1;
      const prompt: PendingDesktopLeasePrompt = {
        promptId: state.nextPromptSeq,
        owner: meta.owner,
        instanceId: meta.instanceId,
        packageId: meta.packageId,
        pluginName: sanitizedPluginName,
        capability: input.capability,
        summary,
        details,
        scopeDigest: digest.value,
        requiredGrants: CAPABILITY_REQUIRED_GRANTS[input.capability],
      };

      if (desktopAvailable && platform.idiom !== 'terminal') {
        try {
          currentWindow().focus();
        } catch {
          // Best-effort focus when requesting interactive user approval.
        }
      }

      return new Promise<UiDesktopLeaseRequestResult>((resolve) => {
        state.pendingEntry = {
          prompt,
          resolve,
          isDisposed: () => disposed,
          onGranted: (lease) => {
            tokensByLeaseId.set(lease.leaseId, {
              token: lease.token,
              capability: lease.capability,
            });
            activeByCapability.set(lease.capability, {
              leaseId: lease.leaseId,
              token: lease.token,
            });
          },
        };
        state.pendingPrompt.set(prompt);
      });
    },

    async revoke(leaseId?: string): Promise<{ readonly revoked: boolean }> {
      if (disposed || !hasShell()) return { revoked: false };
      const cached = leaseId ? tokensByLeaseId.get(leaseId) : undefined;
      const payload: Record<string, string> = { owner: meta.owner };
      if (leaseId) payload.leaseId = leaseId;
      if (cached) payload.token = cached.token;
      const result = await shell.call<{ revoked: boolean }>('desktopLeases.revoke', payload);
      if (result?.revoked) {
        if (leaseId) {
          forgetLease(leaseId, cached?.capability);
          removeActiveLease(leaseId);
        } else {
          tokensByLeaseId.clear();
          activeByCapability.clear();
          removeOwnerLeases(meta.owner);
        }
      }
      return { revoked: Boolean(result?.revoked) };
    },

    async status(capability: UiDesktopCapability): Promise<UiDesktopLeaseStatus> {
      const declared = isDeclared(capability);
      if (disposed || !desktopLeasesSupported()) {
        return {
          supported: desktopLeasesSupported(),
          declared,
          active: false,
          leaseId: null,
          summary: null,
          scopeDigest: null,
          grantedAtMs: null,
        };
      }
      const token = activeByCapability.get(capability)?.token;
      const wire = await shell.call<StatusWireResponse>('desktopLeases.status', {
        owner: meta.owner,
        capability,
        ...(token ? { token } : {}),
      });
      return {
        supported: true,
        declared,
        active: Boolean(wire?.active),
        leaseId: wire?.lease?.leaseId ?? null,
        summary: wire?.lease?.summary ?? null,
        scopeDigest: wire?.lease?.scopeDigest ?? null,
        grantedAtMs: wire?.lease?.grantedAtMs ?? null,
      };
    },

    onRevoked(listener: (event: UiDesktopLeaseRevokedEvent) => void): () => void {
      if (disposed) return () => {};
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    listeners.clear();
    state.ownerRevokedListeners.delete(meta.owner);
    state.ownerTokenCleanup.delete(meta.owner);
    tokensByLeaseId.clear();
    activeByCapability.clear();
    if (state.pendingEntry?.prompt.owner === meta.owner) {
      denyPendingDesktopLease('disposed');
    }
    removeOwnerLeases(meta.owner);
    if (hasShell()) {
      void shell.call('desktopLeases.revokeOwner', { owner: meta.owner }).catch(() => undefined);
    }
  };

  return { api, dispose };
}
