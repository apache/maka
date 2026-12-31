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

import type {
  AgentWorkspaceSelection,
  MediaTrack,
  Microphone,
  SpaceMediaCommand,
  SpaceGuestToHostMessage,
  RoomLayout as SdkRoomLayout,
  SpaceBinding as SdkSpaceBinding,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host, Input, Output } from './host';
import {
  isNewerVersion,
  preferLaterInstall,
  type CommunityRepoMetadata,
} from './pluginLifecycle.ts';
import { createSerialQueue } from './roomMessage.ts';
import { settingsValue } from './settingsReply.ts';

export const CHAT_PACKAGE = 'maka.room.chat';
export const CHAT_SPACE_ID = 'chat';

export type RoomLayout = SdkRoomLayout;
export type RoomSpaceBinding = SdkSpaceBinding;
export type InstalledRoomSpacesResponse = Output<'management', 'roomSpaces'>;

export interface InstalledRoomSpaceOption {
  packageId: string;
  packageRevision: string;
  version: string | null;
  spaceId: string;
  displayName: string;
  description: string;
  defaultCompanionSpaces: string[];
  capabilities: string[];
}

export interface RoomCreateDraft {
  title: string;
  topic: string;
  workspace: AgentWorkspaceSelection | null;
  workspaceLabel: string;
  space: InstalledRoomSpaceOption | null;
  includeChat: boolean;
}

export function roomCreateDraftKey(rootId: string): string {
  return `maka.room.createDraft.v1:${JSON.stringify(rootId)}`;
}

function parseDraftWorkspace(value: unknown): AgentWorkspaceSelection | null | undefined {
  if (value === null) return null;
  if (!value || typeof value !== 'object') return undefined;
  const record = value as Record<string, unknown>;
  switch (record.kind) {
    case 'isolated_git':
    case 'directory':
      return typeof record.path === 'string' ? { kind: record.kind, path: record.path } : undefined;
    case 'project':
      return typeof record.projectId === 'string' && typeof record.path === 'string'
        ? { kind: 'project', projectId: record.projectId, path: record.path }
        : undefined;
    case 'session':
      return typeof record.sessionId === 'string'
        ? { kind: 'session', sessionId: record.sessionId }
        : undefined;
    default:
      return undefined;
  }
}

function parseDraftSpace(value: unknown): InstalledRoomSpaceOption | null | undefined {
  if (value === null) return null;
  if (!value || typeof value !== 'object') return undefined;
  const record = value as Record<string, unknown>;
  const strings = (field: unknown): field is string[] =>
    Array.isArray(field) && field.every((item) => typeof item === 'string');
  if (
    typeof record.packageId !== 'string' ||
    typeof record.packageRevision !== 'string' ||
    (record.version !== null && typeof record.version !== 'string') ||
    typeof record.spaceId !== 'string' ||
    typeof record.displayName !== 'string' ||
    typeof record.description !== 'string' ||
    !strings(record.defaultCompanionSpaces) ||
    !strings(record.capabilities)
  ) {
    return undefined;
  }
  return {
    packageId: record.packageId,
    packageRevision: record.packageRevision,
    version: record.version,
    spaceId: record.spaceId,
    displayName: record.displayName,
    description: record.description,
    defaultCompanionSpaces: [...record.defaultCompanionSpaces],
    capabilities: [...record.capabilities],
  };
}

export function serializeRoomCreateDraft(rootId: string, draft: RoomCreateDraft): string {
  return JSON.stringify({ rootId, draft });
}

export function parseRoomCreateDraft(raw: string | null, rootId: string): RoomCreateDraft | null {
  if (!raw) return null;
  try {
    const record = JSON.parse(raw) as { rootId?: unknown; draft?: unknown } | null;
    if (!record || record.rootId !== rootId || !record.draft || typeof record.draft !== 'object')
      return null;
    const draft = record.draft as Record<string, unknown>;
    if (
      typeof draft.title !== 'string' ||
      typeof draft.topic !== 'string' ||
      typeof draft.workspaceLabel !== 'string' ||
      typeof draft.includeChat !== 'boolean'
    ) {
      return null;
    }
    const workspace = parseDraftWorkspace(draft.workspace);
    const space = parseDraftSpace(draft.space);
    if (workspace === undefined || space === undefined) return null;
    return {
      title: draft.title,
      topic: draft.topic,
      workspace,
      workspaceLabel: draft.workspaceLabel,
      space,
      includeChat: draft.includeChat,
    };
  } catch {
    return null;
  }
}

export function defaultChatBinding(): RoomSpaceBinding {
  return {
    id: CHAT_SPACE_ID,
    package: CHAT_PACKAGE,
    entry: 'main',
    config: {},
    authority: 'home',
  };
}

export function defaultChatLayout(): RoomLayout {
  return {
    primary: CHAT_SPACE_ID,
    spaces: [defaultChatBinding()],
    bindings: [],
  };
}

export function normalizeRoomLayout(layout: RoomLayout | null | undefined): RoomLayout {
  if (!layout || !Array.isArray(layout.spaces) || layout.spaces.length === 0) {
    return defaultChatLayout();
  }
  return {
    primary: layout.primary || layout.spaces[0].id,
    spaces: layout.spaces.map((space) => ({
      id: space.id,
      package: space.package,
      entry: space.entry,
      config: space.config ?? {},
      authority: space.authority ?? 'home',
    })),
    bindings: [...(layout.bindings ?? [])],
  };
}

export function primarySpaceBinding(
  layout: RoomLayout | null | undefined,
): RoomSpaceBinding | null {
  const normalized = normalizeRoomLayout(layout);
  return normalized.spaces.find((s) => s.id === normalized.primary) ?? normalized.spaces[0] ?? null;
}

export function isChatPrimary(layout: RoomLayout | null | undefined): boolean {
  const primary = primarySpaceBinding(layout);
  return !primary || primary.package === CHAT_PACKAGE;
}

export function hasChatSpace(layout: RoomLayout | null | undefined): boolean {
  const normalized = normalizeRoomLayout(layout);
  return normalized.spaces.some((s) => s.package === CHAT_PACKAGE);
}

export type RoomMessageRevealAction = 'none' | 'open-drawer' | 'escape-to-chat';

/**
 * Determines how jumping to a room message should reveal the chat timeline
 * when a plugin space is currently active in the foreground.
 */
export function planRoomMessageReveal(
  layout: RoomLayout | null | undefined,
  options: { pluginSpaceActive: boolean; chatDrawerOpen: boolean },
): RoomMessageRevealAction {
  if (!options.pluginSpaceActive) return 'none';
  if (hasChatSpace(layout)) {
    return options.chatDrawerOpen ? 'none' : 'open-drawer';
  }
  return 'escape-to-chat';
}

export function allocateSpaceInstanceId(
  existing: readonly RoomSpaceBinding[],
  baseId: string,
): string {
  const used = new Set(existing.map((s) => s.id));
  const clean = baseId.trim() || 'space';
  if (!used.has(clean)) return clean;
  let index = 2;
  while (used.has(`${clean}-${index}`)) index++;
  return `${clean}-${index}`;
}

export function buildInitialRoomLayout(
  selected: InstalledRoomSpaceOption | null,
  includeChatDrawer: boolean,
): RoomLayout {
  if (!selected) return defaultChatLayout();
  const primaryId = selected.spaceId === CHAT_SPACE_ID ? 'space-1' : selected.spaceId;
  const pluginBinding: RoomSpaceBinding = {
    id: primaryId,
    package: selected.packageId,
    entry: selected.spaceId,
    config: {},
    authority: 'home',
  };
  const spaces: RoomSpaceBinding[] = [pluginBinding];
  if (includeChatDrawer) {
    spaces.push(defaultChatBinding());
  }
  return {
    primary: primaryId,
    spaces,
    bindings: [],
  };
}

export function switchPrimarySpace(layout: RoomLayout, spaceId: string): RoomLayout {
  const normalized = normalizeRoomLayout(layout);
  if (!normalized.spaces.some((s) => s.id === spaceId)) {
    return normalized;
  }
  return {
    ...normalized,
    primary: spaceId,
  };
}

export function mountSpaceInLayout(
  layout: RoomLayout,
  option: InstalledRoomSpaceOption,
  makePrimary: boolean,
): RoomLayout {
  const normalized = normalizeRoomLayout(layout);
  const existing = normalized.spaces.find(
    (s) => s.package === option.packageId && s.entry === option.spaceId,
  );
  if (existing) {
    return makePrimary ? switchPrimarySpace(normalized, existing.id) : normalized;
  }
  const id = allocateSpaceInstanceId(normalized.spaces, option.spaceId);
  const nextSpaces: RoomSpaceBinding[] = [
    ...normalized.spaces,
    {
      id,
      package: option.packageId,
      entry: option.spaceId,
      config: {},
      authority: 'home',
    },
  ];
  if (
    option.defaultCompanionSpaces.includes(CHAT_PACKAGE) &&
    !nextSpaces.some((s) => s.package === CHAT_PACKAGE)
  ) {
    nextSpaces.push(defaultChatBinding());
  }
  return {
    ...normalized,
    primary: makePrimary ? id : normalized.primary,
    spaces: nextSpaces,
  };
}

export function unmountSpaceFromLayout(layout: RoomLayout, spaceId: string): RoomLayout {
  const normalized = normalizeRoomLayout(layout);
  if (normalized.spaces.length <= 1) return normalized;
  const remaining = normalized.spaces.filter((s) => s.id !== spaceId);
  if (remaining.length === 0 || remaining.length === normalized.spaces.length) {
    return normalized;
  }
  const remainingIds = new Set(remaining.map((s) => s.id));
  const nextPrimary = remainingIds.has(normalized.primary)
    ? normalized.primary
    : (remaining.find((s) => s.package === CHAT_PACKAGE)?.id ?? remaining[0].id);
  return {
    primary: nextPrimary,
    spaces: remaining,
    bindings: normalized.bindings.filter(
      (b) => remainingIds.has(b.consumer) && remainingIds.has(b.provider),
    ),
  };
}

export function toggleCompanionChatInLayout(layout: RoomLayout, enabled: boolean): RoomLayout {
  const normalized = normalizeRoomLayout(layout);
  const chatSpace = normalized.spaces.find((s) => s.package === CHAT_PACKAGE);
  if (enabled) {
    if (chatSpace) return normalized;
    return {
      ...normalized,
      spaces: [...normalized.spaces, defaultChatBinding()],
    };
  }
  if (!chatSpace || normalized.primary === chatSpace.id || normalized.spaces.length <= 1) {
    return normalized;
  }
  return unmountSpaceFromLayout(normalized, chatSpace.id);
}

export function latestRoomPackages(response: InstalledRoomSpacesResponse) {
  const latest = new Map<string, InstalledRoomSpacesResponse['packages'][number]>();
  for (const pkg of response.packages) {
    const current = latest.get(pkg.package.id);
    if (!current || preferLaterInstall(current.version, pkg.version)) {
      latest.set(pkg.package.id, pkg);
    }
  }
  return latest;
}

export function communityRoomAction(
  repo: CommunityRepoMetadata,
  installed: { version: string | null } | null | undefined,
) {
  if (!installed) return 'install';
  return repo.installable && isNewerVersion(installed.version, repo.version)
    ? 'update'
    : 'installed';
}

export function flattenInstalledRoomSpaces(
  response: InstalledRoomSpacesResponse,
): InstalledRoomSpaceOption[] {
  const options: InstalledRoomSpaceOption[] = [];
  for (const pkg of latestRoomPackages(response).values()) {
    for (const space of pkg.spaces ?? []) {
      options.push({
        packageId: pkg.package.id,
        packageRevision: pkg.package.revision,
        version: pkg.version ?? null,
        spaceId: space.id,
        displayName: space.displayName || space.id,
        description: space.description || pkg.presentation?.description || '',
        defaultCompanionSpaces: [...(space.defaultCompanionSpaces ?? [])],
        capabilities: [...(space.capabilities ?? [])],
      });
    }
  }
  return options;
}

export async function loadInstalledRoomSpaces(
  host: Pick<Host, 'query'>,
): Promise<InstalledRoomSpaceOption[]> {
  const res = await host.query('management', 'roomSpaces', {});
  return flattenInstalledRoomSpaces(res);
}

export async function installCommunityRoomPlugin(
  host: Pick<Host, 'query' | 'settingsMutation' | 'refresh'>,
  repo: string,
): Promise<{ packageId: string; spaces: string[] }> {
  const read = await host.query('management', 'read', {});
  const url = `https://github.com/${repo}/releases/latest/download/plugin.maka-plugin`;
  const { reply } = await host.settingsMutation('management', 'installUrl', {
    expectedRevision: read.source.reference.revision,
    url,
  });
  const installed = settingsValue(reply) as Output<'management', 'installUrl'>;
  if (installed.status === 'conflict')
    throw new Error(
      `Plugin configuration changed (current revision ${installed.currentRevision}). Refresh and try again.`,
    );
  if (installed.status === 'rejected') throw new Error(installed.diagnostic ?? installed.reason);
  await host.refresh();
  return {
    packageId: installed.value.package.id,
    spaces: (installed.value.entries?.roomSpaces ?? []).map((space) => space.id),
  };
}

export type RoomModelShareRequest = Extract<
  SpaceGuestToHostMessage,
  { type: 'model_share_request' }
>;

export function isRoomModelShareRequest(payload: unknown): payload is RoomModelShareRequest {
  return (payload as { type?: unknown } | null)?.type === 'model_share_request';
}

export function isLocalSpaceMessage(payload: unknown): boolean {
  const type = (payload as { type?: unknown } | null)?.type;
  return (
    type === 'media_event' ||
    type === 'media_result' ||
    type === 'model_share_result' ||
    type === 'model_share_request'
  );
}

export function createRoomSpaceViewEvents(
  token: string,
  stage: {
    currentToken(): string | null;
    send(input: Input<'agent', 'roomSpaceSend'>): Promise<unknown>;
    deliverMessage(payload: unknown): void;
    setReady(ready: boolean): void;
    onError(message: string): void;
    onMedia?(requestId: string, command: SpaceMediaCommand): void;
  },
) {
  const isCurrent = () => stage.currentToken() === token;

  const onMessage = (payload: unknown) => {
    if (!isCurrent()) return;
    if (isRoomModelShareRequest(payload)) {
      stage.deliverMessage({
        type: 'model_share_result',
        requestId: payload.requestId,
        ok: false,
        error: 'model_sharing_unavailable',
      });
      return;
    }
    const request = payload as {
      type?: unknown;
      requestId?: unknown;
      command?: SpaceMediaCommand;
    } | null;
    if (stage.onMedia && request?.type === 'media') {
      if (typeof request.requestId === 'string' && request.command) {
        stage.onMedia(request.requestId, request.command);
      }
      return;
    }
    void stage.send({ kind: 'message', token, payload }).catch((cause) => {
      if (!isCurrent()) return;
      const error = cause instanceof Error ? cause.message : String(cause);
      if (request?.type === 'action') {
        const { requestId } = request;
        stage.deliverMessage({
          type: 'action_result',
          ...(typeof requestId === 'string' ? { requestId } : {}),
          ok: false,
          error,
        });
      }
      stage.onError(error);
    });
  };

  return {
    isCurrent,
    onMessage,
    onLoadStart() {
      if (isCurrent()) stage.setReady(false);
    },
    onReady() {
      if (!isCurrent()) return;
      stage.setReady(true);
      onMessage({ type: 'ready' });
    },
    onBinary(bytes: Uint8Array) {
      if (!isCurrent()) return;
      void stage.send({ kind: 'binary', token, data: encodeBase64Bytes(bytes) }).catch(() => {
        // Best-effort datagrams drop silently; reliable sends and the stream report disconnects.
      });
    },
    onError(message: string) {
      if (isCurrent()) stage.onError(message);
    },
  };
}

export interface MediaPrompt {
  kind: MediaTrack['kind'];
  devices?: Microphone[];
  selected?: string;
}

export function createRoomMediaDispatcher() {
  const approve = createSerialQueue();
  return async (
    command: SpaceMediaCommand,
    send: (command: SpaceMediaCommand) => Promise<unknown>,
    confirm: (prompt: MediaPrompt) => Promise<string | null>,
  ): Promise<unknown> => {
    if (command.op !== 'publishTrack') return send(command);
    const selection = await approve(async () => {
      if (command.kind === 'video') return confirm({ kind: 'video' });
      if (command.kind !== 'audio') throw new Error('Unknown media kind');
      const devices = (await send({ op: 'listMicrophones' })) as Microphone[];
      return confirm({ kind: 'audio', devices, selected: command.deviceId });
    });
    if (selection === null) throw new Error('Room media capture denied');
    return send(
      command.kind === 'audio'
        ? { op: 'publishTrack', kind: 'audio', deviceId: selection || undefined }
        : { op: 'publishTrack', kind: 'video' },
    );
  };
}

const B64_CHARS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const B64_LOOKUP = (() => {
  const table = new Uint8Array(128).fill(255);
  for (let i = 0; i < B64_CHARS.length; i++) table[B64_CHARS.charCodeAt(i)] = i;
  return table;
})();

export function encodeBase64Bytes(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i];
    const has1 = i + 1 < bytes.length;
    const has2 = i + 2 < bytes.length;
    const b1 = has1 ? bytes[i + 1] : 0;
    const b2 = has2 ? bytes[i + 2] : 0;
    out += B64_CHARS[b0 >> 2];
    out += B64_CHARS[((b0 & 0x03) << 4) | (b1 >> 4)];
    out += has1 ? B64_CHARS[((b1 & 0x0f) << 2) | (b2 >> 6)] : '=';
    out += has2 ? B64_CHARS[b2 & 0x3f] : '=';
  }
  return out;
}

export function decodeBase64Bytes(b64: string): Uint8Array {
  const clean = b64.replace(/\s+/g, '');
  if (clean.length === 0) return new Uint8Array(0);
  const pad = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0;
  const out = new Uint8Array(Math.max(0, (clean.length * 3) / 4 - pad));
  let p = 0;
  for (let i = 0; i < clean.length; i += 4) {
    const c0 = B64_LOOKUP[clean.charCodeAt(i)] ?? 0;
    const c1 = B64_LOOKUP[clean.charCodeAt(i + 1)] ?? 0;
    const c2 = clean[i + 2] === '=' ? 0 : (B64_LOOKUP[clean.charCodeAt(i + 2)] ?? 0);
    const c3 = clean[i + 3] === '=' ? 0 : (B64_LOOKUP[clean.charCodeAt(i + 3)] ?? 0);
    const triplet = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
    if (p < out.length) out[p++] = (triplet >> 16) & 0xff;
    if (p < out.length) out[p++] = (triplet >> 8) & 0xff;
    if (p < out.length) out[p++] = triplet & 0xff;
  }
  return out;
}
