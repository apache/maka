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
import type { ServerUpdateRequest, ServerUpdateStatus } from '../../../workbench/app/ServerUpdates';
import type {
  MirrorReader,
  MirrorReply,
  MirrorRequest,
} from '../../../../../plugins/shared/makaServer.ts';

export type CallerRole = 'admin' | 'control' | 'device';

export interface WhoAmI {
  server?: { version: string; mode: 'standalone' | 'builtin' | 'development' };
  role: CallerRole;
  peerId?: string;
  displayName?: string;
  serverUrl: string;
  certSha256?: string;
  webGateway: boolean;
}

export interface ServerHostEntry {
  rootId: string;
  peerId: string;
  displayName: string;
  capabilities: string[];
  lastHeartbeatAtMs: number | null;
  joinedAtMs: number;
  revokedAtMs: number | null;
  revision: number;
  online: boolean;
}

export interface ServerDeviceEntry {
  peerId: string;
  displayName: string;
  role: 'device' | 'control';
  joinedAtMs: number;
  revokedAtMs: number | null;
  revision: number;
  hostRootId?: string | null;
}

export interface DirectorySnapshot {
  directoryRevision: number;
  hosts: ServerHostEntry[];
  devices: ServerDeviceEntry[];
  revokedPeers: string[];
  revokedHosts: { rootId: string; peerId: string; revokedAtMs: number; revision: number }[];
}

export interface ServerInviteRelay {
  url: string;
  quicPort?: number | null;
  certSha256?: string | null;
}

export interface IssuedInvite {
  controlPeerId?: string | null;
  controlRelays?: ServerInviteRelay[];
  relayGrants?: Record<string, string>;
  serverUrl: string;
  serverUrls?: string[];
  token: string;
  certSha256?: string | null;
  role: 'host' | 'device' | 'any';
  expiresAtMs: number;
  maxUses: number;
}

export type WebTicket =
  | {
      status: 'ready';
      ticket: string;
      expiresInSecs: number;
      websocketPath: string;
    }
  | {
      status: 'host_offline';
      mirrorPath: string;
    };

export interface StoragePolicy {
  retentionDays: number | null;
  excludeArchived: boolean;
  updatedAtMs: number | null;
}

export interface StoragePolicyPreview {
  matchingSessions: number;
  matchingMessages: number;
  estimatedContentBytes: number;
  protectedActiveSessions: number;
}

export interface HostStorageSummary {
  rootId: string;
  displayName: string;
  status: 'online' | 'offline' | 'revoked' | 'orphan';
  mirrorState: 'active' | 'paused' | 'hostDisabled' | 'empty';
  mirrorPaused: boolean;
  sessionCount: number;
  archivedSessionCount: number;
  messageCount: number;
  contentBytes: number;
  lastSyncedAtMs: number | null;
}

export interface LargeSessionSummary {
  rootId: string;
  hostDisplayName: string;
  sessionId: string;
  title: string;
  kind: 'agent' | 'room';
  archived: boolean;
  active: boolean;
  messageCount: number;
  contentBytes: number;
  updatedAtMs: number;
}

export interface ExcludedSessionEntry {
  rootId: string;
  hostDisplayName: string;
  sessionId: string;
  title: string;
  excludedAtMs: number;
}

export interface StorageOverview {
  mirrorDbBytes: number;
  mirrorActiveBytes: number;
  mirrorReclaimableBytes: number;
  directoryDbBytes: number;
  totalSessions: number;
  archivedSessions: number;
  totalMessages: number;
  totalContentBytes: number;
  orphanHostCount: number;
  orphanSessions: number;
  orphanContentBytes: number;
  policy: StoragePolicy;
  hosts: HostStorageSummary[];
  largestSessions: LargeSessionSummary[];
  excludedSessions: ExcludedSessionEntry[];
}

export interface StorageActionResult {
  removedRoots: number;
  removedSessions: number;
  removedMessages: number;
  bytesBefore: number;
  bytesAfter: number;
  reclaimedBytes: number;
}

export interface SharedConfigSnapshot {
  revision: number;
  config: {
    settings?: Record<string, unknown>;
    presets?: unknown[];
    skills?: unknown[];
    modelAliases?: Record<string, unknown>;
    connectionTemplates?: unknown[];
    [key: string]: unknown;
  };
}

export class ApiError extends Error {
  readonly status: number;
  readonly actualRevision?: number;

  constructor(status: number, message: string, actualRevision?: number) {
    super(message);
    this.status = status;
    this.actualRevision = actualRevision;
  }
}

export class NetworkError extends Error {
  readonly cause: unknown;

  constructor(message: string, cause: unknown) {
    super(message);
    this.name = 'NetworkError';
    this.cause = cause;
  }
}

async function fetchServer(input: string | URL | Request, init?: RequestInit): Promise<Response> {
  try {
    return await fetch(input, init);
  } catch (cause) {
    if (cause instanceof Error && cause.name === 'AbortError') throw cause;
    throw new NetworkError(
      cause instanceof Error && cause.message ? cause.message : 'Network request failed.',
      cause,
    );
  }
}

async function readJson<T>(response: Response): Promise<T> {
  try {
    return (await response.json()) as T;
  } catch (cause) {
    if (cause instanceof SyntaxError) throw cause;
    if (cause instanceof Error && cause.name === 'AbortError') throw cause;
    throw new NetworkError(
      cause instanceof Error && cause.message ? cause.message : 'Network request failed.',
      cause,
    );
  }
}

export class MakaServerApi {
  readonly token: string;

  constructor(token: string) {
    this.token = token;
  }

  private async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers = new Headers(init.headers);
    headers.set('authorization', `Bearer ${this.token}`);
    if (init.body && !headers.has('content-type')) {
      headers.set('content-type', 'application/json');
    }
    const res = await fetchServer(path, { ...init, headers });
    if (!res.ok) {
      let message = `HTTP ${res.status}`;
      let actualRevision: number | undefined;
      try {
        const body = (await res.json()) as { error?: string; actualRevision?: number };
        if (body.error) message = body.error;
        if (typeof body.actualRevision === 'number') actualRevision = body.actualRevision;
      } catch {
        // Non-JSON error body; keep HTTP status message.
      }
      throw new ApiError(res.status, message, actualRevision);
    }
    if (res.status === 204) return undefined as T;
    return await readJson<T>(res);
  }

  whoami(): Promise<WhoAmI> {
    return this.request<WhoAmI>('/api/v1/whoami');
  }

  serverUpdate(request: ServerUpdateRequest): Promise<ServerUpdateStatus> {
    return this.request<ServerUpdateStatus>('/api/v1/server/update', {
      method: 'POST',
      body: JSON.stringify(request),
    });
  }

  directory(): Promise<DirectorySnapshot> {
    return this.request<DirectorySnapshot>('/api/v1/directory');
  }

  createInvite(input: {
    role: 'host' | 'device' | 'any';
    label?: string;
    ttlSecs: number;
    maxUses: number;
    control?: boolean;
  }): Promise<IssuedInvite> {
    return this.request<IssuedInvite>('/api/v1/invites', {
      method: 'POST',
      body: JSON.stringify({
        role: input.role,
        label: input.label?.trim() || null,
        ttlSecs: input.ttlSecs,
        maxUses: input.maxUses,
        control: Boolean(input.control),
      }),
    });
  }

  revokeHost(rootId: string, purgeMirror = false): Promise<{ revoked: boolean }> {
    return this.request('/api/v1/hosts/revoke', {
      method: 'POST',
      body: JSON.stringify(purgeMirror ? { rootId, purgeMirror: true } : { rootId }),
    });
  }

  storageOverview(): Promise<StorageOverview> {
    return this.request<StorageOverview>('/api/v1/storage');
  }

  storagePolicyPreview(input: {
    retentionDays: number | null;
    excludeArchived: boolean;
  }): Promise<StoragePolicyPreview> {
    return this.request<StoragePolicyPreview>('/api/v1/storage/policy/preview', {
      method: 'POST',
      body: JSON.stringify(input),
    });
  }

  storageUpdatePolicy(input: {
    retentionDays: number | null;
    excludeArchived: boolean;
    compact?: boolean;
  }): Promise<StorageActionResult> {
    return this.request<StorageActionResult>('/api/v1/storage/policy', {
      method: 'PUT',
      body: JSON.stringify({ compact: true, ...input }),
    });
  }

  storageSetHostPause(
    rootId: string,
    input: { paused: boolean; purgeExisting?: boolean; compact?: boolean },
  ): Promise<StorageActionResult> {
    return this.request<StorageActionResult>(
      `/api/v1/storage/hosts/${encodeURIComponent(rootId)}/pause`,
      {
        method: 'POST',
        body: JSON.stringify(input),
      },
    );
  }

  storageDeleteHost(rootId: string, compact = true): Promise<StorageActionResult> {
    return this.request<StorageActionResult>(
      `/api/v1/storage/hosts/${encodeURIComponent(rootId)}?compact=${compact ? 'true' : 'false'}`,
      { method: 'DELETE' },
    );
  }

  storagePruneOrphans(compact = true): Promise<StorageActionResult> {
    return this.request<StorageActionResult>('/api/v1/storage/prune-orphans', {
      method: 'POST',
      body: JSON.stringify({ compact }),
    });
  }

  storageExcludeSession(
    rootId: string,
    sessionId: string,
    compact = true,
  ): Promise<StorageActionResult> {
    return this.request<StorageActionResult>('/api/v1/storage/sessions/exclude', {
      method: 'POST',
      body: JSON.stringify({ rootId, sessionId, compact }),
    });
  }

  storageRestoreSession(rootId: string, sessionId: string): Promise<{ restored: boolean }> {
    return this.request<{ restored: boolean }>('/api/v1/storage/sessions/restore', {
      method: 'POST',
      body: JSON.stringify({ rootId, sessionId }),
    });
  }

  storageCompact(): Promise<StorageActionResult> {
    return this.request<StorageActionResult>('/api/v1/storage/compact', {
      method: 'POST',
    });
  }

  revokeDevice(peerId: string): Promise<{ revoked: boolean }> {
    return this.request('/api/v1/devices/revoke', {
      method: 'POST',
      body: JSON.stringify({ peerId }),
    });
  }

  async latestConfig(): Promise<SharedConfigSnapshot | null> {
    const res = await this.request<SharedConfigSnapshot | undefined>('/api/v1/config/latest');
    return res ?? null;
  }

  requestWebTicket(rootId: string): Promise<WebTicket> {
    return this.request<WebTicket>('/api/v1/web/ticket', {
      method: 'POST',
      body: JSON.stringify({ rootId }),
    });
  }

  publishConfig(expectedRevision: number, config: unknown): Promise<{ revision: number }> {
    return this.request('/api/v1/config/publish', {
      method: 'POST',
      body: JSON.stringify({ expectedRevision, config }),
    });
  }

  mirrorReader(): MirrorReader {
    return async (req: MirrorRequest): Promise<MirrorReply> => {
      let path: string;
      const params = new URLSearchParams();
      switch (req.kind) {
        case 'projects':
          path = '/api/v1/mirror/projects';
          break;
        case 'search':
          params.set('q', req.query);
          path = `/api/v1/mirror/search?${params.toString()}`;
          break;
        case 'sessions':
          if (req.rootId) params.set('root_id', req.rootId);
          if (req.repoIdentity) params.set('repo_identity', req.repoIdentity);
          if (req.cursor != null) params.set('cursor', JSON.stringify(req.cursor));
          path = `/api/v1/mirror/sessions${params.size ? `?${params.toString()}` : ''}`;
          break;
        case 'transcript':
          if (req.cursor != null) params.set('cursor', JSON.stringify(req.cursor));
          path = `/api/v1/mirror/sessions/${encodeURIComponent(req.rootId)}/${encodeURIComponent(req.sessionId)}${params.size ? `?${params.toString()}` : ''}`;
          break;
      }
      const res = await fetchServer(path, {
        headers: { authorization: `Bearer ${this.token}` },
      });
      if (res.status === 409) return { kind: 'changed' };
      if (res.status === 413) return { kind: 'too_large' };
      if (!res.ok) {
        let message = `HTTP ${res.status}`;
        try {
          const body = (await res.json()) as { error?: string };
          if (body.error) message = body.error;
        } catch {
          // Ignore non-JSON body.
        }
        throw new ApiError(res.status, message);
      }
      return { kind: 'ready', value: await readJson(res) };
    };
  }
}

export async function joinDeviceWithInvite(input: {
  inviteToken: string;
  peerId: string;
  displayName: string;
  proof: string;
}): Promise<{ deviceToken: string; directory: DirectorySnapshot }> {
  const res = await fetchServer('/api/v1/devices/join', {
    method: 'POST',
    headers: {
      authorization: `Bearer ${input.inviteToken}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify({
      peerId: input.peerId,
      displayName: input.displayName,
      proof: input.proof,
    }),
  });
  if (!res.ok) {
    let message = `HTTP ${res.status}`;
    try {
      const body = (await res.json()) as { error?: string };
      if (body.error) message = body.error;
    } catch {
      // Ignore non-JSON body.
    }
    throw new ApiError(res.status, message);
  }
  return await readJson<{ deviceToken: string; directory: DirectorySnapshot }>(res);
}
