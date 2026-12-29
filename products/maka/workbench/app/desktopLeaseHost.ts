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
  UiKeyMapping,
  UiKeyMappingApplyRequest,
  UiKeyMappingStatus,
} from '../../../../packages/plugin-sdk/src/workbench.js';

import {
  isDesktopCapabilitySupportedOnOs,
  MACOS_CAPABILITY_REQUIRED_GRANTS,
  requiredGrantsForDesktopCapability,
  type LeasePermissionGrant,
} from './desktopLeasePolicy';

export type { LeasePermissionGrant };

export const CAPABILITY_REQUIRED_GRANTS = MACOS_CAPABILITY_REQUIRED_GRANTS;

const MAX_SUMMARY_BYTES = 256;
const MAX_DETAILS_COUNT = 8;
const MAX_DETAIL_BYTES = 160;
const MAX_SCOPE_DIGEST_BYTES = 128;

const utf8Encoder = new TextEncoder();

function utf8ByteLength(value: string): number {
  return utf8Encoder.encode(value).length;
}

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

type StatusWireResponse = {
  active: boolean;
  lease: ActiveDesktopLease | null;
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
  reject(error: Error): void;
  isDisposed(): boolean;
};

// Bootstrap, App, and Settings are built into separate JS bundles that execute
// inside one QuickJS isolate; share one authoritative host state via Symbol.for.
const LEASE_HOST_STATE_KEY = Symbol.for('maka.workbench.desktopLeaseHost');

interface LeaseHostState {
  activeLeases: Signal<ActiveDesktopLease[]>;
  declaredCapabilities: Signal<readonly DesktopCapability[]>;
  pendingPrompt: Signal<PendingDesktopLeasePrompt | null>;
  canOpenSystemPermissions: Signal<boolean>;
  ownerRevokedListeners: Map<string, Set<(event: UiDesktopLeaseRevokedEvent) => void>>;
  pendingEntry: PendingEntry | null;
  approvingEntry: PendingEntry | null;
  shellBound: boolean;
  leaseStateVersion: number;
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
      declaredCapabilities: signal<readonly DesktopCapability[]>([]),
      pendingPrompt: signal<PendingDesktopLeasePrompt | null>(null),
      canOpenSystemPermissions: signal(false),
      ownerRevokedListeners: new Map(),
      pendingEntry: null,
      approvingEntry: null,
      shellBound: false,
      leaseStateVersion: 0,
      nextOwnerSeq: 0,
      nextPromptSeq: 0,
      openSystemPermissionsHandler: null,
    };
    host[LEASE_HOST_STATE_KEY] = state;
  }
  return state;
}

const hasShell = () =>
  Boolean(shell && typeof shell.available === 'function' && shell.available()) &&
  platform.os !== 'web';

export const desktopCapabilitySupported = (capability: UiDesktopCapability) =>
  hasShell() && isDesktopCapabilitySupportedOnOs(capability, platform.os);

export const desktopLeasesSupported = () =>
  hasShell() && (platform.os === 'macos' || platform.os === 'windows');

export const leaseInstanceIdKey = (instance: InstanceId) => JSON.stringify(instance);

export function allocateDesktopLeaseOwner(): string {
  const state = hostState();
  state.nextOwnerSeq += 1;
  return `lease-owner-${state.nextOwnerSeq}`;
}

export function setDeployedDesktopCapabilities(capabilities: readonly DesktopCapability[]): void {
  const unique = [...new Set(capabilities)];
  hostState().declaredCapabilities.set(unique);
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

export async function restartForDesktopPermission(): Promise<void> {
  if (!hasShell()) {
    throw new Error('Desktop shell is unavailable');
  }
  await shell.call('desktopLeases.restart', {});
}

function upsertActiveLease(lease: ActiveDesktopLease) {
  const state = hostState();
  state.leaseStateVersion += 1;
  state.activeLeases.update((current) => [
    ...current.filter(
      (item) => item.capability !== lease.capability && item.leaseId !== lease.leaseId,
    ),
    lease,
  ]);
}

function removeActiveLease(leaseId: string) {
  const state = hostState();
  state.leaseStateVersion += 1;
  state.activeLeases.update((current) => current.filter((item) => item.leaseId !== leaseId));
}

function removeOwnerLeases(owner: string) {
  const state = hostState();
  state.leaseStateVersion += 1;
  state.activeLeases.update((current) => current.filter((item) => item.owner !== owner));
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
  const state = hostState();
  const version = state.leaseStateVersion;
  try {
    const listed = await shell.call<ActiveDesktopLease[]>('desktopLeases.list', {});
    if (Array.isArray(listed) && state.leaseStateVersion === version) {
      state.leaseStateVersion += 1;
      state.activeLeases.set(listed);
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
  hasDeclaredCapability(capability: UiDesktopCapability): boolean {
    return hostState().declaredCapabilities().includes(capability);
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
  if (!desktopCapabilitySupported(entry.prompt.capability)) {
    state.pendingEntry = null;
    state.pendingPrompt.set(null);
    entry.resolve({ status: 'denied', reason: 'unsupported' });
    return;
  }
  state.approvingEntry = entry;
  try {
    const response = await shell.call<ActiveDesktopLease>('desktopLeases.grant', {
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
        })
        .catch(() => undefined);
      removeActiveLease(response.leaseId);
      return;
    }
    state.pendingEntry = null;
    state.pendingPrompt.set(null);
    upsertActiveLease(response);
    const lease: UiDesktopLease = {
      leaseId: response.leaseId,
      capability: response.capability,
      summary: response.summary,
      details: response.details,
      scopeDigest: response.scopeDigest,
      grantedAtMs: response.grantedAtMs,
    };
    entry.resolve({ status: 'granted', lease });
  } catch (error) {
    const err = error instanceof Error ? error : new Error(String(error));
    if (state.pendingEntry === entry) {
      state.pendingEntry = null;
      state.pendingPrompt.set(null);
      entry.reject(err);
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

  state.ownerRevokedListeners.set(meta.owner, listeners);

  const declaredSet = new Set<DesktopCapability>(meta.declaredCapabilities);
  const pluginName = meta.pluginName.trim() || 'Plugin';

  const isDeclared = (capability: unknown): capability is UiDesktopCapability =>
    (capability === 'keyMapping' || capability === 'menuBarItems') && declaredSet.has(capability);

  const api: UiDesktopLeases = {
    request(input: UiDesktopLeaseRequest): Promise<UiDesktopLeaseRequestResult> {
      if (disposed) {
        return Promise.resolve({ status: 'denied', reason: 'disposed' });
      }
      if (!input || typeof input !== 'object') {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }
      if (input.capability !== 'keyMapping' && input.capability !== 'menuBarItems') {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }
      if (!desktopCapabilitySupported(input.capability)) {
        return Promise.resolve({ status: 'denied', reason: 'unsupported' });
      }
      if (!isDeclared(input.capability)) {
        return Promise.resolve({ status: 'denied', reason: 'undeclared' });
      }

      if (typeof input.summary !== 'string') {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }
      const summary = input.summary.trim();
      if (!summary || utf8ByteLength(summary) > MAX_SUMMARY_BYTES) {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }

      const details: string[] = [];
      if (input.details !== undefined) {
        if (!Array.isArray(input.details) || input.details.length > MAX_DETAILS_COUNT) {
          return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
        }
        for (const item of input.details) {
          if (typeof item !== 'string') {
            return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
          }
          const detail = item.trim();
          if (!detail || utf8ByteLength(detail) > MAX_DETAIL_BYTES) {
            return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
          }
          details.push(detail);
        }
      }

      if (
        input.scopeDigest !== undefined &&
        input.scopeDigest !== null &&
        typeof input.scopeDigest !== 'string'
      ) {
        return Promise.resolve({ status: 'denied', reason: 'invalidRequest' });
      }
      const scopeDigest =
        typeof input.scopeDigest === 'string' && input.scopeDigest.length > 0
          ? input.scopeDigest
          : null;
      if (scopeDigest !== null && utf8ByteLength(scopeDigest) > MAX_SCOPE_DIGEST_BYTES) {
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
        pluginName,
        capability: input.capability,
        summary,
        details,
        scopeDigest,
        requiredGrants: requiredGrantsForDesktopCapability(input.capability, platform.os),
      };

      if (desktopAvailable && platform.idiom !== 'terminal') {
        try {
          currentWindow().focus();
        } catch {
          // Best-effort focus when requesting interactive user approval.
        }
      }

      return new Promise<UiDesktopLeaseRequestResult>((resolve, reject) => {
        state.pendingEntry = {
          prompt,
          resolve,
          reject,
          isDisposed: () => disposed,
        };
        state.pendingPrompt.set(prompt);
      });
    },

    async revoke(leaseId?: string): Promise<{ readonly revoked: boolean }> {
      if (disposed || !hasShell()) return { revoked: false };
      const payload: Record<string, string> = { owner: meta.owner };
      if (leaseId) payload.leaseId = leaseId;
      const result = await shell.call<{ revoked: boolean }>('desktopLeases.revoke', payload);
      if (result?.revoked) {
        if (leaseId) {
          removeActiveLease(leaseId);
        } else {
          removeOwnerLeases(meta.owner);
        }
      }
      return { revoked: Boolean(result?.revoked) };
    },

    async status(capability: UiDesktopCapability): Promise<UiDesktopLeaseStatus> {
      const declared = isDeclared(capability);
      const supported = desktopCapabilitySupported(capability);
      if (disposed || !supported) {
        return {
          supported,
          declared,
          active: false,
          leaseId: null,
          summary: null,
          scopeDigest: null,
          grantedAtMs: null,
        };
      }
      const wire = await shell.call<StatusWireResponse>('desktopLeases.status', {
        owner: meta.owner,
        capability,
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

const UNSUPPORTED_KEY_MAPPING_STATUS: UiKeyMappingStatus = {
  supported: false,
  status: 'unsupported',
  ruleCount: 0,
  activeLeaseId: null,
};

export function createDesktopKeyMappingHandle(owner: string): {
  api: UiKeyMapping;
  dispose(): void;
} {
  let disposed = false;

  const api: UiKeyMapping = {
    async apply(request: UiKeyMappingApplyRequest): Promise<UiKeyMappingStatus> {
      if (disposed) {
        throw new Error('Plugin key mapping handle was disposed.');
      }
      if (!desktopCapabilitySupported('keyMapping')) {
        return UNSUPPORTED_KEY_MAPPING_STATUS;
      }
      const payload: Record<string, unknown> = {
        owner,
        leaseId: request?.leaseId,
      };
      if (request?.rules !== undefined) {
        payload.rules = request.rules;
      }
      if (request?.modifierRemaps !== undefined) {
        payload.modifierRemaps = request.modifierRemaps;
      }
      if (request?.tapHoldRules !== undefined) {
        payload.tapHoldRules = request.tapHoldRules;
      }
      return shell.call<UiKeyMappingStatus>('desktopKeyMapping.apply', payload);
    },

    async status(): Promise<UiKeyMappingStatus> {
      const supported = desktopCapabilitySupported('keyMapping');
      if (disposed || !supported) {
        return supported
          ? { supported: true, status: 'inactive', ruleCount: 0, activeLeaseId: null }
          : UNSUPPORTED_KEY_MAPPING_STATUS;
      }
      return shell.call<UiKeyMappingStatus>('desktopKeyMapping.status', { owner });
    },

    async deactivate(): Promise<UiKeyMappingStatus> {
      const supported = desktopCapabilitySupported('keyMapping');
      if (disposed || !supported) {
        return supported
          ? { supported: true, status: 'inactive', ruleCount: 0, activeLeaseId: null }
          : UNSUPPORTED_KEY_MAPPING_STATUS;
      }
      return shell.call<UiKeyMappingStatus>('desktopKeyMapping.deactivate', { owner });
    },
  };

  return {
    api,
    dispose() {
      disposed = true;
    },
  };
}
