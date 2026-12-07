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

import { host as shell, platform, signal, untracked } from 'nsh';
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

const activeLeasesSignal = signal<ActiveDesktopLease[]>([]);
const pendingPromptSignal = signal<PendingDesktopLeasePrompt | null>(null);
const ownerRevokedListeners = new Map<string, Set<(event: UiDesktopLeaseRevokedEvent) => void>>();

let pendingEntry: PendingEntry | null = null;
let approving = false;
let shellBound = false;

const hasShell = () => Boolean(shell && typeof shell.available === 'function' && shell.available());

export const desktopLeasesSupported = () => hasShell() && platform.os === 'macos';

export const leaseInstanceIdKey = (instance: InstanceId) => JSON.stringify(instance);

function upsertActiveLease(lease: ActiveDesktopLease) {
  activeLeasesSignal.update((current) => [
    ...current.filter(
      (item) => item.capability !== lease.capability && item.leaseId !== lease.leaseId,
    ),
    lease,
  ]);
}

function removeActiveLease(leaseId: string) {
  activeLeasesSignal.update((current) => current.filter((item) => item.leaseId !== leaseId));
}

function removeOwnerLeases(owner: string) {
  activeLeasesSignal.update((current) => current.filter((item) => item.owner !== owner));
}

function ensureShellBound() {
  if (shellBound || !hasShell()) return;
  shellBound = true;
  shell.on<LeaseChangedPayload>('desktopLeases.changed', (payload) => {
    if (!payload || typeof payload !== 'object' || !payload.lease) return;
    if (payload.kind === 'granted') {
      upsertActiveLease(payload.lease);
      return;
    }
    if (payload.kind === 'revoked') {
      removeActiveLease(payload.lease.leaseId);
      const listeners = ownerRevokedListeners.get(payload.lease.owner);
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
      activeLeasesSignal.set(listed);
    }
  } catch {
    // Keep last known snapshot when shell channel is temporarily unavailable.
  }
}

export const desktopLeaseHost = {
  activeLeases: () => {
    ensureShellBound();
    return activeLeasesSignal();
  },
  pendingPrompt: () => pendingPromptSignal(),
  activeForCapability(capability: UiDesktopCapability): ActiveDesktopLease | null {
    ensureShellBound();
    return activeLeasesSignal().find((item) => item.capability === capability) ?? null;
  },
  activeForInstance(
    instance: InstanceId,
    capability: UiDesktopCapability,
  ): ActiveDesktopLease | null {
    ensureShellBound();
    const id = leaseInstanceIdKey(instance);
    return (
      activeLeasesSignal().find(
        (item) => item.instanceId === id && item.capability === capability,
      ) ?? null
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
  const entry = pendingEntry;
  if (!entry) return;
  pendingEntry = null;
  approving = false;
  pendingPromptSignal.set(null);
  entry.resolve({ status: 'denied', reason });
}

export async function approvePendingDesktopLease(): Promise<void> {
  const entry = pendingEntry;
  if (!entry || approving) return;
  if (entry.isDisposed()) {
    denyPendingDesktopLease('disposed');
    return;
  }
  if (!desktopLeasesSupported()) {
    pendingEntry = null;
    pendingPromptSignal.set(null);
    entry.resolve({ status: 'denied', reason: 'unsupported' });
    return;
  }
  approving = true;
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
    if (pendingEntry !== entry || entry.isDisposed()) {
      void shell
        .call('desktopLeases.revokeOwner', { owner: entry.prompt.owner })
        .catch(() => undefined);
      removeOwnerLeases(entry.prompt.owner);
      if (pendingEntry === entry) {
        pendingEntry = null;
        pendingPromptSignal.set(null);
        entry.resolve({ status: 'denied', reason: 'disposed' });
      }
      return;
    }
    pendingEntry = null;
    pendingPromptSignal.set(null);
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
    if (pendingEntry === entry) {
      pendingEntry = null;
      pendingPromptSignal.set(null);
      entry.resolve({ status: 'denied', reason: 'userDenied' });
    }
  } finally {
    approving = false;
  }
}

export function createDesktopLeasesHandle(meta: OwnerMeta): {
  api: UiDesktopLeases;
  dispose(): void;
} {
  ensureShellBound();
  let disposed = false;
  const listeners = new Set<(event: UiDesktopLeaseRevokedEvent) => void>();
  const tokensByLeaseId = new Map<string, string>();
  const tokenByCapability = new Map<UiDesktopCapability, string>();
  ownerRevokedListeners.set(meta.owner, listeners);

  const isDeclared = (capability: UiDesktopCapability) =>
    meta.declaredCapabilities.includes(capability);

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
      const summary = typeof input.summary === 'string' ? input.summary.trim() : '';
      if (!summary) {
        return Promise.resolve({ status: 'denied', reason: 'userDenied' });
      }
      if (pendingEntry !== null || untracked(pendingPromptSignal) !== null) {
        return Promise.resolve({ status: 'denied', reason: 'busy' });
      }
      const details = Array.isArray(input.details)
        ? input.details
            .filter((item): item is string => typeof item === 'string')
            .map((item) => item.trim())
            .filter((item) => item.length > 0)
            .slice(0, 16)
        : [];
      const scopeDigest =
        typeof input.scopeDigest === 'string' && input.scopeDigest.trim().length > 0
          ? input.scopeDigest.trim()
          : null;
      const prompt: PendingDesktopLeasePrompt = {
        owner: meta.owner,
        instanceId: meta.instanceId,
        packageId: meta.packageId,
        pluginName: meta.pluginName,
        capability: input.capability,
        summary,
        details,
        scopeDigest,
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
        pendingEntry = {
          prompt,
          resolve,
          isDisposed: () => disposed,
          onGranted: (lease) => {
            tokensByLeaseId.set(lease.leaseId, lease.token);
            tokenByCapability.set(lease.capability, lease.token);
          },
        };
        pendingPromptSignal.set(prompt);
      });
    },

    async revoke(leaseId?: string): Promise<{ readonly revoked: boolean }> {
      if (disposed || !hasShell()) return { revoked: false };
      const token = leaseId ? tokensByLeaseId.get(leaseId) : undefined;
      const payload: Record<string, string> = { owner: meta.owner };
      if (leaseId) payload.leaseId = leaseId;
      if (token) payload.token = token;
      const result = await shell.call<{ revoked: boolean }>('desktopLeases.revoke', payload);
      if (result?.revoked) {
        if (leaseId) {
          tokensByLeaseId.delete(leaseId);
          removeActiveLease(leaseId);
        } else {
          tokensByLeaseId.clear();
          tokenByCapability.clear();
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
      const token = tokenByCapability.get(capability);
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
    ownerRevokedListeners.delete(meta.owner);
    tokensByLeaseId.clear();
    tokenByCapability.clear();
    if (pendingEntry?.prompt.owner === meta.owner) {
      denyPendingDesktopLease('disposed');
    }
    removeOwnerLeases(meta.owner);
    if (hasShell()) {
      void shell.call('desktopLeases.revokeOwner', { owner: meta.owner }).catch(() => undefined);
    }
  };

  return { api, dispose };
}
