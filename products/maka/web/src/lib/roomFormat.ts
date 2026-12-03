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

export interface RoomMemberLike {
  rootId?: string | null;
  rootName?: string | null;
  sessionId: string;
  title: string;
  unavailable?: boolean;
}

export type RoomAuthorLike =
  | { kind: 'human' }
  | { kind: 'session'; execution: { sessionId: string } }
  | { kind: 'remote'; rootId: string; sessionId: string };

export interface HostSummaryLike {
  rootId: string;
  displayName: string;
}

const QUALIFIED_SESSION_RE = /^maka:\/\/root\/([^/]+)\/session\/([^/?#]+)$/;

export function shortIdentifier(id: string): string {
  const trimmed = id.trim();
  if (trimmed.length <= 12) return trimmed;
  return `${trimmed.slice(0, 8)}…`;
}

export function buildHostNameMap(hosts: readonly HostSummaryLike[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const host of hosts) {
    if (host.rootId && host.displayName.trim()) {
      map.set(host.rootId, host.displayName.trim());
    }
  }
  return map;
}

export function roomMemberKey(member: Pick<RoomMemberLike, 'rootId' | 'sessionId'>): string {
  return member.rootId
    ? `maka://root/${member.rootId}/session/${member.sessionId}`
    : member.sessionId;
}

export function indexRoomMembers<T extends RoomMemberLike>(members: readonly T[]): Map<string, T> {
  const index = new Map<string, T>();
  for (const member of members) {
    index.set(roomMemberKey(member), member);
  }
  return index;
}

export function formatRoomMemberName(
  member: RoomMemberLike,
  hostNames: ReadonlyMap<string, string>,
): string {
  const rawTitle = member.title.trim();
  const displayTitle =
    rawTitle && rawTitle !== member.sessionId ? rawTitle : shortIdentifier(member.sessionId);
  if (!member.rootId) {
    return displayTitle;
  }
  const computer =
    hostNames.get(member.rootId) || member.rootName?.trim() || shortIdentifier(member.rootId);
  return `${computer} · ${displayTitle}`;
}

export function formatRoomAuthor(
  author: RoomAuthorLike,
  memberIndex: ReadonlyMap<string, RoomMemberLike>,
  hostNames: ReadonlyMap<string, string>,
  youLabel: string,
): string {
  if (author.kind === 'human') return youLabel;
  if (author.kind === 'session') {
    const member = memberIndex.get(author.execution.sessionId);
    if (member) return formatRoomMemberName(member, hostNames);
    return shortIdentifier(author.execution.sessionId);
  }
  const key = `maka://root/${author.rootId}/session/${author.sessionId}`;
  const member = memberIndex.get(key);
  if (member) return formatRoomMemberName(member, hostNames);
  const computer = hostNames.get(author.rootId) || shortIdentifier(author.rootId);
  return `${computer} · ${shortIdentifier(author.sessionId)}`;
}

export function formatDeliveryTarget(
  targetSessionId: string,
  memberIndex: ReadonlyMap<string, RoomMemberLike>,
  hostNames: ReadonlyMap<string, string>,
): string {
  const direct = memberIndex.get(targetSessionId);
  if (direct) return formatRoomMemberName(direct, hostNames);
  const match = QUALIFIED_SESSION_RE.exec(targetSessionId);
  if (match) {
    const [, rootId, sessionId] = match;
    if (rootId && sessionId) {
      const computer = hostNames.get(rootId) || shortIdentifier(rootId);
      return `${computer} · ${shortIdentifier(sessionId)}`;
    }
  }
  return shortIdentifier(targetSessionId);
}

export function formatRoomMentionToken(
  member: RoomMemberLike,
  hostNames: ReadonlyMap<string, string>,
): string {
  const label = formatRoomMemberName(member, hostNames)
    .replaceAll('\\', '\\\\')
    .replaceAll('[', '\\[')
    .replaceAll(']', '\\]');
  const uri = member.rootId
    ? `maka://root/${member.rootId}/session/${member.sessionId}`
    : `maka://session/${member.sessionId}`;
  return `[@${label}](${uri})`;
}
