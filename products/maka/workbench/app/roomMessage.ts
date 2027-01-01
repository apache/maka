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
  AgentRoomDeliveryState,
  AgentRoomHistoryPage,
  AgentRoomMember,
  AgentRoomMessage,
  AgentSession,
  OperationReply,
  QuoteRef,
  RoleLocation,
  RolePermissions,
  RoleWorkspace,
} from '../../../../packages/plugin-sdk/src/index.js';
import { calendarDayKey } from './messageTimeCore.ts';
import type { RoleSummary } from './roleSettingsState';
import {
  INLINE_MARKDOWN_RE,
  LINE_START_MARKDOWN_RE,
  MULTILINE_OR_IMAGE_MARKDOWN_RE,
} from './skillMessageCore.ts';

type RootName = { rootId: string; name: string };

export function roomRootLabel(roots: readonly RootName[], rootId: string): string {
  const name = roots.find((root) => root.rootId === rootId)?.name.trim();
  if (name && name !== rootId) return name;
  return rootId.length > 12 ? rootId.slice(0, 12) + '…' : rootId;
}

const qualifiedSessionPrefix = 'maka://root/';
const qualifiedSessionPattern = /^(?:maka:\/\/root\/)([a-f0-9]{64})\/session\/([A-Za-z0-9_-]+)$/;

export function qualifiedRoomSession(id: string) {
  const match = qualifiedSessionPattern.exec(id);
  return match ? { rootId: match[1]!, sessionId: match[2]! } : undefined;
}

export function roomSessionId(sessionId: string, rootId?: string | null): string {
  return rootId ? `${qualifiedSessionPrefix}${rootId}/session/${sessionId}` : sessionId;
}

export function roomMemberId(member: Pick<AgentRoomMember, 'sessionId' | 'rootId'>): string {
  return roomSessionId(member.sessionId, member.rootId);
}

/**
 * One place in the roster. Every check of a scheduled plan is a conversation of its own, so the
 * conversation behind a plan's place changes while the place stays.
 */
export function roomSeatId(member: Pick<AgentRoomMember, 'sessionId' | 'rootId' | 'plan'>): string {
  return member.plan ? `plan:${member.plan.id}` : roomMemberId(member);
}

export function roomAuthorSession(message: AgentRoomMessage): string | null {
  const author = message.author;
  switch (author.kind) {
    case 'human':
    case 'remote_human':
    case 'guest_human':
    case 'guest_agent':
      return null;
    case 'session':
      return author.execution.sessionId;
    case 'remote':
      return roomSessionId(author.sessionId, author.rootId);
    case 'scheduled':
      return null;
  }
}

export function isOwnRoomMessage(message: AgentRoomMessage, membershipId?: string): boolean {
  const author = message.author;
  return membershipId === undefined
    ? author.kind === 'human'
    : author.kind === 'guest_human' && author.membershipId === membershipId;
}

export function roomAuthorMember(message: AgentRoomMessage, joined: boolean): string | null {
  const author = message.author;
  switch (author.kind) {
    case 'guest_human':
    case 'guest_agent':
      return `${author.kind}_${author.membershipId}`;
    case 'remote_human':
      return joined ? 'human' : null;
    case 'remote':
      return joined ? author.sessionId : roomAuthorSession(message);
    default:
      return roomAuthorSession(message);
  }
}

export function guestMember(id: string) {
  return /^(guest_human|guest_agent)_(.+)$/.exec(id);
}

export function isHumanRoomMember(member: Pick<AgentRoomMember, 'sessionId'>): boolean {
  return member.sessionId === 'human' || guestMember(member.sessionId)?.[1] === 'guest_human';
}

export function roomDefaultResponderCandidates(
  members: readonly AgentRoomMember[],
  roomId: string,
): AgentRoomMember[] {
  return members.filter(
    (member) =>
      !member.unavailable &&
      !member.archived &&
      !isHumanRoomMember(member) &&
      roomMemberId(member) !== roomId,
  );
}

export function effectiveRoomDeliveryTargets(input: {
  mentions: readonly string[];
  inlineRoles?: readonly string[];
  replyTo: string | null;
  defaultResponder: string | null | undefined;
}): string[] {
  if (input.mentions.length > 0) return [...input.mentions];
  if ((input.inlineRoles?.length ?? 0) > 0) return [];
  if (input.replyTo !== null) return [];
  return input.defaultResponder ? [input.defaultResponder] : [];
}

export function roomOwnerLabel(memberTitle: string | null | undefined, fallback: string): string {
  const trimmed = memberTitle?.trim();
  return trimmed && trimmed !== 'Human' ? trimmed : fallback;
}

export function distinctGuestOwner(
  agentTitle: string,
  ownerName: string | null | undefined,
): string | undefined {
  const owner = ownerName?.trim();
  if (!owner) return undefined;
  const title = agentTitle.trim();
  if (title && owner.toLowerCase() === title.toLowerCase()) return undefined;
  return owner;
}

export function formatGuestAgentName(
  agentTitle: string,
  ownerName: string | null | undefined,
  fallbackLabel?: string,
): string {
  const title = agentTitle.trim();
  const owner = distinctGuestOwner(title, ownerName);
  const qualifier = owner || fallbackLabel?.trim();
  if (!title) return qualifier ?? '';
  return qualifier ? `${title} · ${qualifier}` : title;
}

export function resolveGuestAgentOwner(
  membershipId: string,
  member: Pick<AgentRoomMember, 'ownerName'> | undefined,
  membersById?: ReadonlyMap<string, Pick<AgentRoomMember, 'title'>>,
): string | undefined {
  const explicit = member?.ownerName?.trim();
  if (explicit) return explicit;
  const human = membersById?.get(`guest_human_${membershipId}`)?.title.trim();
  return human || undefined;
}

export function formatGuestMemberLabel(
  id: string,
  membersById: ReadonlyMap<string, Pick<AgentRoomMember, 'title' | 'ownerName'>>,
  labels: { guest: string; guestAgent: string },
): string | null {
  const visitor = guestMember(id);
  if (!visitor) return null;
  const [, kind, membershipId] = visitor;
  const member = membersById.get(id);
  if (kind === 'guest_agent') {
    const owner = resolveGuestAgentOwner(membershipId!, member, membersById);
    return member
      ? formatGuestAgentName(member.title, owner, labels.guestAgent)
      : labels.guestAgent;
  }
  return member ? `${member.title} · ${labels.guest}` : labels.guest;
}

function roomAuthorKey(message: AgentRoomMessage, seat: (id: string) => string): string {
  const author = message.author;
  switch (author.kind) {
    case 'human':
      return 'human';
    case 'remote_human':
      return `remote_human:${author.rootId}`;
    case 'guest_human':
      return `guest_human:${author.membershipId}`;
    case 'guest_agent':
      return `guest_agent:${author.membershipId}`;
    case 'session':
      return `session:${seat(author.execution.sessionId)}`;
    case 'remote':
      return `remote:${roomSessionId(author.sessionId, author.rootId)}`;
    case 'scheduled':
      return 'scheduled';
  }
}

export function sameRoomAuthor(
  a: AgentRoomMessage,
  b: AgentRoomMessage,
  seat: (id: string) => string = (id) => id,
): boolean {
  return roomAuthorKey(a, seat) === roomAuthorKey(b, seat);
}

const GROUP_WINDOW_MS = 5 * 60 * 1000;

/**
 * True when `curr` continues `prev`'s message group assuming the caller already verified they fall
 * on the same calendar day.
 */
export function isSameDayGroupContinuation(
  prev: AgentRoomMessage | undefined,
  curr: AgentRoomMessage,
  seat?: (id: string) => string,
): boolean {
  if (!prev) return false;
  if (prev.deletedAt || curr.deletedAt) return false;
  if (curr.replyTo) return false;
  if (!sameRoomAuthor(prev, curr, seat)) return false;
  return curr.at >= prev.at && curr.at - prev.at < GROUP_WINDOW_MS;
}

/**
 * True when `curr` continues `prev`'s message group (same author, within 5 minutes, same day,
 * neither deleted, and `curr` is not starting a quoted reply).
 */
export function isGroupContinuation(
  prev: AgentRoomMessage | undefined,
  curr: AgentRoomMessage,
  timeZone?: string,
): boolean {
  return (
    isSameDayGroupContinuation(prev, curr) &&
    roomDayKey(prev!.at, timeZone) === roomDayKey(curr.at, timeZone)
  );
}

/**
 * Detect an active @mention token at the caret.
 * Supports start-of-line, whitespace, punctuation, and CJK text immediately before '@'
 * (e.g. "帮我看下@codex"), while ignoring mid-word ASCII identifiers such as email addresses ("a@b.com").
 */
export function roomMentionAt(text: string, selection: { start: number; end: number }) {
  if (selection.start !== selection.end) return null;
  const before = text.slice(0, selection.start);
  const at = before.lastIndexOf('@');
  if (at < 0) return null;
  const query = before.slice(at + 1);
  if (/[\s@\]()[\]]/.test(query)) return null;
  if (at > 0) {
    const prev = before[at - 1]!;
    // Reject email / identifier prefixes like "foo@bar" or "user1@host" or inside "[@Title](...)".
    if (/[A-Za-z0-9._+-]/.test(prev) || prev === '[') return null;
  }
  return { start: at, end: selection.start, query };
}

/** Escape Markdown link brackets and control characters inside an inline token label. */
function escapeMentionLabel(label: string): string {
  return label.replace(/[\p{Cc}\p{Zl}\p{Zp}]/gu, ' ').replace(/[\\[\]]/g, '\\$&');
}

/** Format an inline clickable mention (`@`) or Room reference (`#`) token understood by RichInput and the Host. */
export function formatInlineMention(
  sessionId: string,
  title: string,
  kind: 'agent' | 'room' = 'agent',
): string {
  const clean = escapeMentionLabel(title.trim() || sessionId);
  const marker = kind === 'room' ? '#' : '@';
  return `[${marker}${clean}](${sessionLink(sessionId)}) `;
}

function sessionLink(id: string): string {
  return id.startsWith(qualifiedSessionPrefix) ? id : `maka://session/${id}`;
}

/** Format an inline clickable Role mention token for Room auto-spawn or delegation. */
export function formatInlineRoleMention(slug: string, name: string): string {
  const clean = escapeMentionLabel(name.trim() || slug);
  return `[@${clean}](maka://role/${slug}) `;
}

export type RoomMentionChoice =
  | {
      kind: 'all';
      id: '__all__';
      ids: string[];
      title: string;
    }
  | {
      kind: 'agent';
      id: string;
      title: string;
      roleName?: string | null;
      roleSlug?: string | null;
      homeRoomTitle?: string | null;
      workspacePath: string;
      activity: 'idle' | 'working' | 'waiting';
      isMember: boolean;
    }
  | {
      kind: 'role';
      id: string;
      slug: string;
      location: RoleLocation;
      title: string;
      description?: string | null;
      backendLabel?: string | null;
      permissions: RolePermissions;
      workspace: RoleWorkspace;
    }
  | {
      kind: 'room';
      id: string;
      title: string;
      workspacePath: string;
    };

/** Build grouped @-picker choices for a Room: room members, available roles, other rooms, and other conversations. */
export function buildRoomMentionChoices(options: {
  roomId: string;
  members: readonly AgentRoomMember[];
  sessions: readonly AgentSession[];
  roles?: readonly RoleSummary[];
  alreadyMentioned: ReadonlySet<string>;
  alreadyMentionedRoles?: ReadonlySet<string>;
  query: string;
  allLabel: string;
  allKeywords: readonly string[];
  sectionLimit?: number;
  name?(id: string): string;
}): RoomMentionChoice[] {
  const limit = options.sectionLimit ?? 8;
  const needle = options.query.trim().toLowerCase();
  const activeMembers = options.members.filter(
    (member) => !member.unavailable && !member.archived && roomMemberId(member) !== options.roomId,
  );
  const memberIds = new Set(activeMembers.map(roomMemberId));
  const activeRoleSlugs = new Set(
    activeMembers.map((member) => member.roleSlug).filter((slug): slug is string => Boolean(slug)),
  );
  const membersById = new Map(activeMembers.map((member) => [roomMemberId(member), member]));
  const unmentionedMembers = activeMembers.filter(
    (m) => !options.alreadyMentioned.has(roomMemberId(m)),
  );
  const rows: RoomMentionChoice[] = [];

  if (
    unmentionedMembers.length >= 2 &&
    (!needle || 'all'.startsWith(needle) || options.allKeywords.some((kw) => kw.includes(needle)))
  ) {
    rows.push({
      kind: 'all',
      id: '__all__',
      ids: unmentionedMembers.map(roomMemberId),
      title: options.allLabel,
    });
  }

  for (const member of unmentionedMembers) {
    const id = roomMemberId(member);
    const visitor = guestMember(id);
    const owner =
      visitor?.[1] === 'guest_agent'
        ? resolveGuestAgentOwner(visitor[2]!, member, membersById)
        : undefined;
    const title =
      options.name?.(id) ??
      (visitor?.[1] === 'guest_agent' ? formatGuestAgentName(member.title, owner) : member.title);
    if (
      !needle ||
      title.toLowerCase().includes(needle) ||
      (owner?.toLowerCase().includes(needle) ?? false) ||
      (member.roleName?.toLowerCase().includes(needle) ?? false) ||
      (member.roleSlug?.toLowerCase().includes(needle) ?? false)
    ) {
      rows.push({
        kind: 'agent',
        id,
        title,
        roleName: member.roleName,
        roleSlug: member.roleSlug,
        workspacePath: member.workspacePath,
        activity: member.activity,
        isMember: true,
      });
    }
  }

  const seenRoles = new Set<string>();
  let roleCount = 0;
  for (const role of options.roles ?? []) {
    if (
      role.overridden ||
      role.availability.kind !== 'available' ||
      activeRoleSlugs.has(role.slug) ||
      options.alreadyMentionedRoles?.has(role.slug) ||
      seenRoles.has(role.slug)
    )
      continue;
    if (
      needle &&
      !role.name.toLowerCase().includes(needle) &&
      !role.slug.toLowerCase().includes(needle) &&
      !(role.description?.toLowerCase().includes(needle) ?? false)
    )
      continue;
    seenRoles.add(role.slug);
    rows.push({
      kind: 'role',
      id: `role:${role.slug}`,
      slug: role.slug,
      location: role.location,
      title: role.name,
      description: role.description ?? null,
      backendLabel: role.backendDisplay
        ? [role.backendDisplay.label, role.backendDisplay.hostName].filter(Boolean).join(' · ')
        : null,
      permissions: role.permissions,
      workspace: role.workspace,
    });
    if (++roleCount >= limit) break;
  }

  const seenRooms = new Set<string>();
  let roomCount = 0;
  for (const session of options.sessions) {
    if (
      session.kind !== 'room' ||
      session.id === options.roomId ||
      session.archived ||
      seenRooms.has(session.id)
    )
      continue;
    seenRooms.add(session.id);
    rows.push({
      kind: 'room',
      id: session.id,
      title: session.title,
      workspacePath: session.workspace.path,
    });
    if (++roomCount >= limit) break;
  }

  const seenAgents = new Set<string>();
  let agentCount = 0;
  for (const session of options.sessions) {
    if (
      session.kind === 'room' ||
      session.id === options.roomId ||
      options.alreadyMentioned.has(session.id) ||
      memberIds.has(session.id) ||
      session.archived ||
      seenAgents.has(session.id)
    )
      continue;
    seenAgents.add(session.id);
    rows.push({
      kind: 'agent',
      id: session.id,
      title: session.title,
      roleName: session.appliedRole?.name ?? null,
      roleSlug: session.appliedRole?.slug ?? null,
      homeRoomTitle: session.homeRoomTitle,
      workspacePath: session.workspace.path,
      activity: session.activity,
      isMember: false,
    });
    if (++agentCount >= limit) break;
  }

  return rows;
}

const INLINE_LABEL_BODY = String.raw`(?:\\[^\r\n]|[^\]\\\r\n])+`;
const LOCAL_SESSION_ID = String.raw`[A-Za-z0-9_-]+`;
const QUALIFIED_SESSION_URI = String.raw`maka:\/\/root\/[a-f0-9]{64}\/session\/${LOCAL_SESSION_ID}`;
const ROLE_SLUG = String.raw`[a-z0-9][a-z0-9_-]*`;

const INLINE_MENTION_RE = new RegExp(
  String.raw`\[@${INLINE_LABEL_BODY}\]\((?:maka:\/\/session\/(${LOCAL_SESSION_ID})|(${QUALIFIED_SESSION_URI}))\)`,
  'g',
);

const INLINE_ROLE_MENTION_RE = new RegExp(
  String.raw`\[@${INLINE_LABEL_BODY}\]\(maka:\/\/role\/(${ROLE_SLUG})\)`,
  'g',
);

function isBlockquoteLine(line: string): boolean {
  return line.trimStart().startsWith('>');
}

export function formatRoomQuote(quote: QuoteRef): string {
  const header = quote.label ? `> **${quote.label}**\n` : '';
  const body = quote.text
    .split(/\r?\n/)
    .map((line) => `> ${line}`)
    .join('\n');
  const block = header + body;
  // The Room host scans even blockquotes for mentions and unescapes a backslash before @.
  const quoted = block.includes('](maka://') ? block.replace(/\[(?=\\?@)/g, '\\u005b') : block;
  return quote.note ? `${quoted}\n\n${quote.note}` : quoted;
}

export function appendRoomPrompt(draft: string, block: string): string {
  if (!draft.trim()) return block;
  const separator = /\n\r?\n$/.test(draft) ? '' : draft.endsWith('\n') ? '\n' : '\n\n';
  return draft + separator + block;
}

function stripBlockquoteLines(text: string): string {
  return text
    .split(/\r?\n/)
    .filter((line) => !isBlockquoteLine(line))
    .join('\n');
}

/** Extract deduplicated Agent session IDs referenced via inline [@Title](maka://session/<id>) tokens outside blockquotes. */
export function extractInlineMentionIds(text: string): string[] {
  const ids: string[] = [];
  const seen = new Set<string>();
  for (const match of stripBlockquoteLines(text).matchAll(INLINE_MENTION_RE)) {
    const id = match[1] ?? match[2];
    if (id && !seen.has(id)) {
      seen.add(id);
      ids.push(id);
    }
  }
  return ids;
}

/** Extract inline mention IDs exactly as Host Room delivery scans them, including blockquote lines. */
export function extractRoomMentionIdsForDelivery(text: string): string[] {
  const ids: string[] = [];
  const seen = new Set<string>();
  for (const match of text.matchAll(INLINE_MENTION_RE)) {
    const id = match[1] ?? match[2];
    if (id && !seen.has(id)) {
      seen.add(id);
      ids.push(id);
    }
  }
  return ids;
}

/** Extract deduplicated Role slugs referenced via inline [@Role](maka://role/<slug>) tokens outside blockquotes. */
export function extractInlineRoleMentions(text: string): string[] {
  const slugs: string[] = [];
  const seen = new Set<string>();
  for (const match of stripBlockquoteLines(text).matchAll(INLINE_ROLE_MENTION_RE)) {
    const slug = match[1];
    if (slug && !seen.has(slug)) {
      seen.add(slug);
      slugs.push(slug);
    }
  }
  return slugs;
}

/** Replace inline [@...](maka://role/<slug>) tokens outside blockquotes with concrete [@Title](maka://session/<id>) links. */
export function replaceInlineRoleMention(
  text: string,
  slug: string,
  sessionId: string,
  title: string,
): string {
  const escapedSlug = slug.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(
    '\\[@(?:\\\\[^\\r\\n]|[^\\]\\\\\\r\\n])+\\]\\(maka:\\/\\/role\\/' + escapedSlug + '\\)',
    'g',
  );
  const replacement = formatInlineMention(sessionId, title, 'agent').trimEnd();
  return text
    .split(/(\r?\n)/)
    .map((part, idx) =>
      idx % 2 === 1 || isBlockquoteLine(part) ? part : part.replace(re, replacement),
    )
    .join('');
}

/** Remove all inline mention tokens targeting a given sessionId from draft text. */
export function stripInlineMention(text: string, sessionId: string): string {
  const escapedId = sessionLink(sessionId).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`\\[@(?:\\\\[^\\r\\n]|[^\\]\\\\\\r\\n])+\\]\\(${escapedId}\\) ?`, 'g');
  return text.replace(re, '');
}

const MARKDOWN_LINK_RE = /\[((?:\\[^\r\n]|[^\]\\\r\n])+)\]\((?:[^)\r\n]+)\)/g;

/** Format raw Room message Markdown into clean single/multi-line preview prose for quotes, pins, and search snippets. */
export type RoomLink = {
  kind: 'direct' | 'relay';
  rttMs: number;
};

export function formatRoomLatency(rttMs: number): string {
  const rounded = Math.round(rttMs);
  return rounded < 1 ? '<1 ms' : `${rounded} ms`;
}

export function formatRoomPreviewText(text: string): string {
  return text
    .replace(MARKDOWN_LINK_RE, (_, label: string) => label.replace(/\\([\[\]\\])/g, '$1'))
    .replace(/\s+/g, ' ')
    .trim();
}

export type RoomInlineSegment =
  | { kind: 'text'; text: string }
  | { kind: 'mention'; label: string; target: string };

const INLINE_TOKEN_RE = new RegExp(
  String.raw`\[([@#]${INLINE_LABEL_BODY})\]\((maka:\/\/session\/${LOCAL_SESSION_ID}|${QUALIFIED_SESSION_URI})\)|\[(@${INLINE_LABEL_BODY})\]\((maka:\/\/role\/${ROLE_SLUG})\)`,
  'g',
);

export function roomInlineSegments(text: string): RoomInlineSegment[] | null {
  if (MULTILINE_OR_IMAGE_MARKDOWN_RE.test(text) || LINE_START_MARKDOWN_RE.test(text)) return null;
  const segments: RoomInlineSegment[] = [];
  const plain = (value: string) => {
    if (INLINE_MARKDOWN_RE.test(value)) return false;
    if (value) segments.push({ kind: 'text', text: value });
    return true;
  };
  let at = 0;
  for (const match of text.matchAll(INLINE_TOKEN_RE)) {
    if (!plain(text.slice(at, match.index))) return null;
    const rawLabel = match[1] ?? match[3]!;
    const target = match[2] ?? match[4]!;
    segments.push({
      kind: 'mention',
      label: rawLabel.replace(/\\([\[\]\\])/g, '$1'),
      target,
    });
    at = match.index + match[0].length;
  }
  return plain(text.slice(at)) ? segments : null;
}

// One lightness and a moderate chroma (OKLCH L 0.54, C 0.08) around the hue wheel, so no
// avatar shouts over the cool neutrals; white initials read at >= 4.8:1 on each.
const AVATAR_PALETTE = [
  '#49729c', // blue
  '#65699d', // indigo
  '#3c7d63', // green
  '#8f653a', // amber
  '#905b79', // plum
  '#287b88', // teal
  '#985c57', // clay
  '#7d6192', // violet
] as const;

/** Deterministic accent color for an Agent session avatar in Rooms. */
export function roomAvatarColor(id: string): string {
  let hash = 2166136261;
  for (let i = 0; i < id.length; i++) {
    hash ^= id.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return AVATAR_PALETTE[Math.abs(hash) % AVATAR_PALETTE.length]!;
}

export function roomAvatarInitial(title: string): string {
  const trimmed = title.trim();
  if (!trimmed) return '?';
  return Array.from(trimmed)[0]!.toUpperCase();
}

export function roomDayKey(at: number, timeZone?: string): string {
  return calendarDayKey(at, timeZone);
}

export function workspaceTailName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
}

export type RoomDeliveryReasonKey =
  | 'Reason model unavailable'
  | 'Reason self mention'
  | 'Reason hop limit'
  | 'Reason reply tool unavailable'
  | 'Reason session unavailable'
  | 'Reason turn stopped'
  | 'Reason room has no backend';

export function roomDeliveryReasonKey(reason: string): RoomDeliveryReasonKey | null {
  switch (reason) {
    case 'agent_model_unavailable':
      return 'Reason model unavailable';
    case 'agent_room_self_mention':
      return 'Reason self mention';
    case 'agent_room_hop_limit_reached':
      return 'Reason hop limit';
    case 'agent_room_reply_tool_unavailable':
      return 'Reason reply tool unavailable';
    case 'agent_session_unavailable':
      return 'Reason session unavailable';
    case 'agent_turn_stopped':
      return 'Reason turn stopped';
    case 'agent_room_has_no_backend':
      return 'Reason room has no backend';
    default:
      return null;
  }
}

/** Deliveries a per-message stop can still act on: local queued / working / waiting flagged stoppable. */
export function roomStoppableDeliveries(
  states: readonly AgentRoomDeliveryState[] | undefined,
): AgentRoomDeliveryState[] {
  return (states ?? []).filter(
    (s) =>
      (s.kind === 'queued' || s.kind === 'working' || s.kind === 'waiting') && s.stoppable === true,
  );
}

/** Deliveries a stopped Run is still winding down: working / waiting flagged stopping. */
export function roomStoppingDeliveries(
  states: readonly AgentRoomDeliveryState[] | undefined,
): AgentRoomDeliveryState[] {
  return (states ?? []).filter(
    (s) => (s.kind === 'working' || s.kind === 'waiting') && s.stopping === true,
  );
}

export interface RoomWatchState {
  through: number;
  revision: number | null;
}

export interface RoomWatchActions {
  hasAfterCursor: () => boolean;
  loadedThrough: () => number;
  onThrough: (through: number) => void;
  onUnseenDelta: (delta: number) => void;
  appendNew: (refreshExisting: boolean, targetThrough: number) => Promise<boolean>;
  refreshExisting: () => Promise<boolean>;
}

/**
 * Reconcile one Room watch watermark against the client's loaded timeline state.
 * Only advances `state.through` / `state.revision` after the corresponding read reaches
 * `update.through` (when at the live tail) and completes cleanly.
 */
export async function applyRoomWatchUpdate(
  state: RoomWatchState,
  update: { through: number; revision: number },
  actions: RoomWatchActions,
): Promise<boolean> {
  const revChanged = state.revision === null || update.revision !== state.revision;
  const effectiveThrough = actions.hasAfterCursor()
    ? state.through
    : Math.min(state.through, actions.loadedThrough());
  if (update.through > effectiveThrough) {
    const delta = update.through - effectiveThrough;
    if (actions.hasAfterCursor()) {
      const ok = revChanged ? await actions.refreshExisting() : true;
      if (!ok) return false;
      state.through = update.through;
      actions.onThrough(update.through);
      actions.onUnseenDelta(delta);
      state.revision = update.revision;
      return true;
    }
    const ok = await actions.appendNew(revChanged, update.through);
    const loaded = actions.loadedThrough();
    if (!ok || loaded < update.through) return false;
    state.through = loaded;
    actions.onThrough(loaded);
    state.revision = update.revision;
    return true;
  }
  if (revChanged) {
    const ok = await actions.refreshExisting();
    if (!ok) return false;
    state.revision = update.revision;
  }
  return true;
}

/**
 * Serialize async timeline mutations (watch updates, paging, jump, post-send refresh) so a
 * page read can never return mid-watch and split the loaded window or overtake the watermark.
 * Rejections propagate to the caller without poisoning subsequent queued tasks.
 */
export function createSerialQueue() {
  let tail: Promise<unknown> = Promise.resolve();
  return <T>(task: () => Promise<T>): Promise<T> => {
    const next = tail.then(task, task);
    tail = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  };
}

export type RoomTimelineInitialSurface =
  | { kind: 'none' }
  | { kind: 'loading' }
  | { kind: 'error'; message: string; reconnecting: boolean };

export function resolveRoomTimelineInitialSurface(state: {
  ready: boolean;
  showLoading: boolean;
  connecting: boolean;
  error: string;
  updatingApp: boolean;
}): RoomTimelineInitialSurface {
  if (state.ready) return { kind: 'none' };
  const visibleError = state.updatingApp ? '' : state.error;
  if (visibleError) {
    return {
      kind: 'error',
      message: visibleError,
      reconnecting: state.connecting,
    };
  }
  return state.showLoading ? { kind: 'loading' } : { kind: 'none' };
}

export const MAX_ROOM_INVITE_USES = 1000;

export type ParsedRoomInviteMaxUses =
  | { ok: true; value: number }
  | { ok: false; reason: 'empty' | 'invalid' | 'too_large' };

export function parseRoomInviteMaxUses(raw: string): ParsedRoomInviteMaxUses {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, reason: 'empty' };
  if (!/^\d+$/.test(trimmed)) return { ok: false, reason: 'invalid' };
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value < 1) return { ok: false, reason: 'invalid' };
  if (value > MAX_ROOM_INVITE_USES) return { ok: false, reason: 'too_large' };
  return { ok: true, value };
}

export function roomResult<T>(reply: unknown): T {
  const receipt = (reply as OperationReply).receipt;
  if (receipt.kind !== 'recorded') throw new Error('Operation receipt is not recorded.');
  const outcome = receipt.outcome;
  if (outcome.kind !== 'returned') throw new Error(`Operation outcome: ${outcome.kind}`);
  if (outcome.result.kind === 'failure') throw new Error(outcome.result.diagnostic);
  return outcome.result.value as T;
}

export function mergeRoomMentions(input: {
  text: string;
  extraMentions: readonly string[];
  replyAutoMention: string | null;
  selfSessionId: string;
}): string[] {
  const merged: string[] = [];
  const seen = new Set<string>();
  const add = (id: string) => {
    if (!id || id === input.selfSessionId || seen.has(id)) return;
    seen.add(id);
    merged.push(id);
  };
  for (const id of extractInlineMentionIds(input.text)) add(id);
  for (const id of input.extraMentions) add(id);
  if (input.replyAutoMention) add(input.replyAutoMention);
  return merged;
}

export function visibleRoomExtraMentions(input: {
  text: string;
  extraMentions: readonly string[];
  replyAutoMention: string | null;
  selfSessionId: string;
}): string[] {
  const inline = new Set(extractInlineMentionIds(input.text));
  const visible: string[] = [];
  const seen = new Set<string>();
  const add = (id: string) => {
    if (!id || id === input.selfSessionId || inline.has(id) || seen.has(id)) return;
    seen.add(id);
    visible.push(id);
  };
  for (const id of input.extraMentions) add(id);
  if (input.replyAutoMention) add(input.replyAutoMention);
  return visible;
}

function normalizeMentionId(id: string): string {
  const trimmed = id.trim();
  return trimmed.startsWith('maka://session/') ? trimmed.slice('maka://session/'.length) : trimmed;
}

function stripNonRenderedMentionText(text: string): string {
  const lines = text.split(/\r?\n/);
  const visible: string[] = [];
  let fenceChar = '';
  let fenceLen = 0;

  for (const line of lines) {
    const fenceMatch = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (fenceChar) {
      if (
        fenceMatch &&
        fenceMatch[1][0] === fenceChar &&
        fenceMatch[1].length >= fenceLen &&
        fenceMatch[2].trim() === ''
      ) {
        fenceChar = '';
        fenceLen = 0;
      }
      continue;
    }
    if (fenceMatch && !(fenceMatch[1][0] === '`' && fenceMatch[2].includes('`'))) {
      fenceChar = fenceMatch[1][0];
      fenceLen = fenceMatch[1].length;
      continue;
    }
    if (isBlockquoteLine(line)) continue;
    visible.push(line);
  }

  const joined = visible.join('\n');
  let out = '';
  let i = 0;
  while (i < joined.length) {
    if (joined[i] === '`') {
      let end = i;
      while (end < joined.length && joined[end] === '`') end++;
      const ticks = joined.slice(i, end);
      let close = joined.indexOf(ticks, end);
      while (close !== -1) {
        const beforeOk = close === end || joined[close - 1] !== '`';
        const afterOk =
          close + ticks.length >= joined.length || joined[close + ticks.length] !== '`';
        if (beforeOk && afterOk) break;
        close = joined.indexOf(ticks, close + 1);
      }
      if (close !== -1) {
        i = close + ticks.length;
        continue;
      }
      out += ticks;
      i = end;
      continue;
    }
    if (joined[i] === '\\' && i + 1 < joined.length) {
      if (joined[i + 1] === '[') {
        i += 2;
        continue;
      }
      if (joined[i + 1] === '\\') {
        out += '\\\\';
        i += 2;
        continue;
      }
    }
    out += joined[i];
    i++;
  }
  return out;
}

export function visibleRoomMessageMentions(input: {
  text: string;
  mentions?: readonly string[] | null;
}): string[] {
  const inline = new Set(
    extractInlineMentionIds(stripNonRenderedMentionText(input.text)).map(normalizeMentionId),
  );
  const visible: string[] = [];
  const seen = new Set<string>();
  for (const raw of input.mentions ?? []) {
    const id = normalizeMentionId(raw);
    if (!id || inline.has(id) || seen.has(id)) continue;
    seen.add(id);
    visible.push(id);
  }
  return visible;
}

export function planReplyAutoMention(input: {
  sender: string | null;
  selfSessionId: string;
  text: string;
  extraMentions: readonly string[];
}): string | null {
  if (!input.sender || input.sender === input.selfSessionId) return null;
  if (extractInlineMentionIds(input.text).includes(input.sender)) return null;
  if (input.extraMentions.includes(input.sender)) return null;
  return input.sender;
}

export function normalizeRestoredRoomDraft(input: {
  text: string;
  mentions?: readonly string[];
  replyTo?: string | null;
  replyAutoMention?: string | null;
  selfSessionId: string;
}): { extraMentions: string[]; replyAutoMention: string | null } {
  const inlineIds = new Set(extractInlineMentionIds(input.text));
  const extraMentions: string[] = [];
  const seen = new Set<string>();
  for (const id of input.mentions ?? []) {
    if (!id || id === input.selfSessionId || inlineIds.has(id) || seen.has(id)) continue;
    seen.add(id);
    extraMentions.push(id);
  }
  const candidate = input.replyTo ? (input.replyAutoMention ?? null) : null;
  const replyAutoMention =
    candidate &&
    candidate !== input.selfSessionId &&
    !inlineIds.has(candidate) &&
    !seen.has(candidate)
      ? candidate
      : null;
  return { extraMentions, replyAutoMention };
}

export type RoomSearchState<T> =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly query: string }
  | { readonly kind: 'error'; readonly query: string; readonly message: string }
  | { readonly kind: 'empty'; readonly query: string }
  | { readonly kind: 'results'; readonly query: string; readonly items: readonly T[] };

export function beginRoomSearch<T>(rawQuery: string): RoomSearchState<T> {
  const query = rawQuery.trim();
  if (!query) return { kind: 'idle' };
  return { kind: 'loading', query };
}

export function resolveRoomSearchSuccess<T>(
  query: string,
  items: readonly T[],
): RoomSearchState<T> {
  if (items.length === 0) return { kind: 'empty', query };
  return { kind: 'results', query, items };
}

/** Rough character weight for bounding the room tail SWR cache. */
export function estimateRoomHistoryPageChars(page: AgentRoomHistoryPage): number {
  let chars = 0;
  for (const item of page.items) {
    chars += item.content.text.length + 64;
  }
  return chars;
}

/**
 * Whether a cached room tail page can paint immediately before fresh RPCs settle.
 * Rooms with a saved non-tail anchor skip tail hydration to avoid flashing the wrong span.
 */
export function canHydrateRoomTailFromCache(
  cached: AgentRoomHistoryPage | null,
  saved: { readonly messageId: string; readonly nearTail: boolean } | null,
): cached is AgentRoomHistoryPage {
  if (cached === null) return false;
  if (saved === null) return true;
  if (!saved.nearTail) return false;
  return cached.items.some((message) => message.id === saved.messageId);
}

/**
 * Whether a virtualized room list opened at the tail needs to scroll up to reveal the first
 * unread message instead of staying at the bottom.
 */
export function shouldOpenRoomAtUnread(
  targetIndex: number,
  viewportStart: { readonly index: number; readonly offset: number } | null,
): boolean {
  if (targetIndex < 0 || viewportStart === null) return false;
  return (
    targetIndex < viewportStart.index ||
    (targetIndex === viewportStart.index && viewportStart.offset > 0)
  );
}
