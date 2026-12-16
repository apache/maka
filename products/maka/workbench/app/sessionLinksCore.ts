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
  AgentHistoryAttachment,
  AttachmentKind,
  HistoryOrder,
  HistoryRowAddress,
  MessageOrigin,
} from '../../../../packages/plugin-sdk/src/generated/runtime.ts';
import type { TextViewBlock, TextViewDocument, TextViewInline } from 'nsh/base';
import { botChatHidesRow } from './botTranscriptCore.ts';
import { compareHistoryOrder, historyRowKey, messageBytes } from './history.ts';

export type SessionAssetKind = 'Web page' | 'Image' | 'Media' | 'File';
export type SessionAssetFilter = 'all' | 'files' | 'media' | 'links';
export type SessionAssetActor = 'user' | 'assistant' | 'attachment';

export type DocumentTarget = { target: string; label: string; kind: SessionAssetKind };

export type SessionAssetAnchor = {
  anchorSessionId: string;
  entryKey: string;
  rowId?: string;
  sourceKey: string;
  position?: HistoryRowAddress;
  messageId?: string;
  through?: number;
  turnId?: string;
  sourceKind: 'row' | 'bot';
  at: number;
  order: number;
  historyOrder?: HistoryOrder;
};

export type SessionAssetHistoryAttachment = {
  kind: 'history';
  through: number;
  position: HistoryRowAddress;
  attachmentIndex: number;
  name: string;
  mimeType: string;
  bytes: number;
  attachmentKind: AttachmentKind;
};

export type SessionLink = DocumentTarget & {
  key: string;
  targetSessionId: string;
  sessionId: string;
  openTarget: string;
  copyTarget: string;
  at: number;
  occurrenceCount: number;
  firstAnchor: SessionAssetAnchor;
  latestAnchor: SessionAssetAnchor;
  anchorSessionId: string;
  actors: readonly SessionAssetActor[];
  historyAttachment?: SessionAssetHistoryAttachment;
};

export type SessionAssetMention = DocumentTarget & {
  key: string;
  targetSessionId: string;
  openTarget: string;
  copyTarget: string;
  actor: SessionAssetActor;
  anchor: SessionAssetAnchor;
  attachmentId?: string;
  historyAttachment?: SessionAssetHistoryAttachment;
};

export type NormalizedAssetTarget = {
  key: string;
  target: string;
  openTarget: string;
  copyTarget: string;
  targetSessionId: string;
  attachmentId?: string;
  isWeb: boolean;
  canonicalPath?: string;
};

export const DEFAULT_MAX_SESSION_ASSETS = 500;

const IMAGE_EXTENSION_RE = /\.(?:png|jpe?g|gif|svg|webp|avif|bmp|tiff?|ico|heic)$/i;
const MEDIA_EXTENSION_RE = /\.(?:mp4|mov|webm|m4v|mkv|avi|mp3|wav|m4a|ogg|flac|aac|opus)$/i;
const WEB_FILE_EXTENSION_RE = /\.(?:pdf|zip|tar|gz|docx?|xlsx?|pptx?|csv)$/i;
const ATTACHMENT_DIRECT_RE = /^(?:attachment:|maka:\/\/runtime\/attachments\/)([A-Za-z0-9_-]+)$/i;
const ATTACHMENT_SESSION_RE = /^maka:\/\/session\/([^/?#\s]+)\/attachments\/([A-Za-z0-9_-]+)$/i;
const WINDOWS_DRIVE_RE = /^[A-Za-z]:[\\/]/;
const ACTOR_ORDER: readonly SessionAssetActor[] = ['user', 'assistant', 'attachment'];
const KIND_PRIORITY: Record<SessionAssetKind, number> = {
  Image: 4,
  Media: 3,
  'Web page': 2,
  File: 1,
};

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function safePercentDecode(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

const COLON_RANGE_SUFFIX_RE = /^(.+?):([1-9]\d*(?::[1-9]\d*)?-[1-9]\d*(?::[1-9]\d*)?)$/;
const NUMERIC_LINE_TAIL_RE = /^\d+(?::\d+)?(?:-\d+(?::\d+)?)?$/;

function stripColonLineSuffix(rawPath: string): string {
  const rangeMatch = COLON_RANGE_SUFFIX_RE.exec(rawPath);
  if (rangeMatch && !/^[A-Za-z]$/.test(rangeMatch[1]!)) {
    return rangeMatch[1]!;
  }
  const lastColon = rawPath.lastIndexOf(':');
  if (lastColon <= 0) return rawPath;
  const lastPart = rawPath.slice(lastColon + 1);
  if (!/^[1-9]\d*$/.test(lastPart)) return rawPath;
  const beforeLast = rawPath.slice(0, lastColon);
  const prevColon = beforeLast.lastIndexOf(':');
  if (prevColon > 0) {
    const midPart = beforeLast.slice(prevColon + 1);
    if (/^[1-9]\d*$/.test(midPart)) {
      const prefix = beforeLast.slice(0, prevColon);
      if (prefix.length > 0 && !/^[A-Za-z]$/.test(prefix)) return prefix;
    }
  }
  return beforeLast.length > 0 && !/^[A-Za-z]$/.test(beforeLast) ? beforeLast : rawPath;
}

function looksLikeUnsupportedScheme(target: string): boolean {
  const colon = target.indexOf(':');
  if (colon <= 0) return false;
  const head = target.slice(0, colon);
  if (!/^[A-Za-z][A-Za-z0-9+.-]*$/.test(head)) return false;
  const tail = target.slice(colon + 1);
  const beforeFrag = tail.split(/[?#]/, 1)[0];
  const numericLineTail = beforeFrag.length > 0 && NUMERIC_LINE_TAIL_RE.test(beforeFrag);
  if (!numericLineTail) return true;
  return !head.includes('.') && !/^[A-Z]/.test(head);
}

function normalizeDriveLetter(path: string): string {
  return /^[a-z]:\//.test(path) ? path[0]!.toUpperCase() + path.slice(1) : path;
}

function normalizeWorkspacePrefix(workspacePath: string | undefined): string | null {
  if (!workspacePath) return null;
  const normalized = normalizeDriveLetter(workspacePath.replace(/\\/g, '/').replace(/\/+$/, ''));
  return normalized.length > 0 ? normalized : null;
}

function normalizeDiskCanonicalPath(raw: string, workspacePath?: string): string {
  const beforeQuery = raw.split(/[?#]/, 1)[0];
  const withoutLine = stripColonLineSuffix(beforeQuery);
  const decoded = safePercentDecode(withoutLine).replace(/\\/g, '/');
  const collapsed = normalizeDriveLetter(
    decoded.replace(/\/+/g, '/').replace(/\/+$/, '') || decoded,
  );
  const strippedDot = collapsed.replace(/^(?:\.\/)+/, '');
  const ws = normalizeWorkspacePrefix(workspacePath);
  if (ws && strippedDot.startsWith(ws + '/')) {
    return strippedDot.slice(ws.length + 1);
  }
  return strippedDot;
}

export function classifyAssetKind(
  filename: string,
  options?: {
    isWeb?: boolean;
    isImage?: boolean;
    mimeType?: string;
    attachmentKind?: AttachmentKind;
  },
): SessionAssetKind {
  const mime = options?.mimeType?.toLowerCase() ?? '';
  if (
    options?.isImage ||
    options?.attachmentKind === 'image' ||
    mime.startsWith('image/') ||
    IMAGE_EXTENSION_RE.test(filename)
  ) {
    return 'Image';
  }
  if (
    options?.attachmentKind === 'audio' ||
    options?.attachmentKind === 'video' ||
    mime.startsWith('audio/') ||
    mime.startsWith('video/') ||
    MEDIA_EXTENSION_RE.test(filename)
  ) {
    return 'Media';
  }
  if (options?.isWeb && !WEB_FILE_EXTENSION_RE.test(filename)) {
    return 'Web page';
  }
  return 'File';
}

function inlineLabel(nodes: TextViewInline[]): string {
  return nodes
    .map((node) => {
      if (node.type === 'code') return node.code;
      if (node.type === 'image') return node.alt ?? '';
      if ('text' in node) return node.text ?? '';
      return 'content' in node && node.content ? inlineLabel(node.content) : '';
    })
    .join('');
}

function extractFilename(target: string, isWeb: boolean): string {
  const sessionAtt = ATTACHMENT_SESSION_RE.exec(target);
  if (sessionAtt) return sessionAtt[2];
  const directAtt = ATTACHMENT_DIRECT_RE.exec(target);
  if (directAtt) return directAtt[1];
  const web = isWeb ? /^https?:\/\/([^/?#]*)([^?#]*)/i.exec(target) : null;
  const path = web ? web[2] : stripColonLineSuffix(target.split(/[?#]/, 1)[0]);
  return (
    safePercentDecode(path)
      .replace(/[\\/]+$/, '')
      .split(/[\\/]/)
      .pop() ?? ''
  );
}

function describeTarget(
  target: string,
  label: string,
  title: string | undefined,
  image: boolean,
): DocumentTarget {
  const web = /^https?:\/\/([^/?#]*)([^?#]*)/i.exec(target);
  const filename = extractFilename(target, Boolean(web));
  const kind = classifyAssetKind(filename, { isWeb: Boolean(web), isImage: image });
  const name = [label.trim(), title?.trim()].find(
    (value) => value && value !== target && !/^https?:\/\//i.test(value),
  );
  const host = web?.[1].split('@').pop();
  return {
    target,
    kind,
    label: name || (kind === 'Web page' ? host : filename) || host || target,
  };
}

export function documentTargets(document: TextViewDocument): DocumentTarget[] {
  const targets: DocumentTarget[] = [];
  function inlines(nodes: TextViewInline[]) {
    for (const node of nodes) {
      if (node.type === 'link')
        targets.push(describeTarget(node.url, inlineLabel(node.content), node.title, false));
      else if (node.type === 'image')
        targets.push(describeTarget(node.src, node.alt ?? '', node.title, true));
      if ('content' in node && node.content) inlines(node.content);
    }
  }
  function blocks(nodes: TextViewBlock[]) {
    for (const node of nodes) {
      if (node.type === 'codeBlock') continue;
      if ('content' in node && node.content) inlines(node.content);
      if (node.type === 'details') inlines(node.summary);
      if ('children' in node && node.children) blocks(node.children);
      if (node.type === 'list') for (const item of node.items) blocks(item.children);
      if (node.type === 'table') {
        for (const cell of node.head) inlines(cell.content);
        for (const row of node.rows ?? []) for (const cell of row) inlines(cell.content);
      }
    }
  }
  blocks(document.blocks);
  for (const note of document.footnotes ?? []) blocks(note.children);
  return targets;
}

export function normalizeAssetTarget(
  rawTarget: string,
  options: {
    anchorSessionId: string;
    defaultTargetSessionId: string;
    workspacePath?: string;
  },
): NormalizedAssetTarget | null {
  const target = rawTarget.trim();
  if (
    !target ||
    target.startsWith('#') ||
    target.startsWith('?') ||
    target.startsWith('//') ||
    hasControlChar(target)
  ) {
    return null;
  }

  const sessionAtt = ATTACHMENT_SESSION_RE.exec(target);
  if (sessionAtt) {
    const ownerSessionId = sessionAtt[1];
    const attachmentId = sessionAtt[2];
    const openTarget = `attachment:${attachmentId}`;
    const copyTarget =
      ownerSessionId !== options.anchorSessionId
        ? `maka://session/${ownerSessionId}/attachments/${attachmentId}`
        : openTarget;
    return {
      key: `attachment:${ownerSessionId}:${attachmentId}`,
      target: copyTarget,
      openTarget,
      copyTarget,
      targetSessionId: ownerSessionId,
      attachmentId,
      isWeb: false,
    };
  }

  const directAtt = ATTACHMENT_DIRECT_RE.exec(target);
  if (directAtt) {
    const attachmentId = directAtt[1];
    const ownerSessionId = options.defaultTargetSessionId;
    const openTarget = `attachment:${attachmentId}`;
    const copyTarget =
      ownerSessionId !== options.anchorSessionId
        ? `maka://session/${ownerSessionId}/attachments/${attachmentId}`
        : openTarget;
    return {
      key: `attachment:${ownerSessionId}:${attachmentId}`,
      target: copyTarget,
      openTarget,
      copyTarget,
      targetSessionId: ownerSessionId,
      attachmentId,
      isWeb: false,
    };
  }

  if (/^https?:\/\//i.test(target)) {
    let parsed: URL;
    try {
      parsed = new URL(target);
    } catch {
      return null;
    }
    if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || !parsed.hostname) {
      return null;
    }
    const normalizedHref = parsed.href.replace(/#$/, '');
    return {
      key: `web:${normalizedHref}`,
      target,
      openTarget: target,
      copyTarget: target,
      targetSessionId: options.defaultTargetSessionId,
      isWeb: true,
    };
  }

  if (/^file:\/\//i.test(target)) {
    const rest = target.slice('file://'.length);
    const localPath = /^localhost\//i.test(rest) ? rest.slice('localhost'.length) : rest;
    if (!localPath.startsWith('/') || localPath.startsWith('//')) return null;
    const diskInput = /^\/[A-Za-z](?::|%3[Aa])[\\/]/.test(localPath)
      ? localPath.slice(1)
      : localPath;
    const canonicalPath = normalizeDiskCanonicalPath(diskInput, options.workspacePath);
    if (!canonicalPath) return null;
    return {
      key: `file:${options.defaultTargetSessionId}:${canonicalPath}`,
      target,
      openTarget: target,
      copyTarget: target,
      targetSessionId: options.defaultTargetSessionId,
      isWeb: false,
      canonicalPath,
    };
  }

  if (WINDOWS_DRIVE_RE.test(target)) {
    const canonicalPath = normalizeDiskCanonicalPath(target, options.workspacePath);
    if (!canonicalPath) return null;
    return {
      key: `file:${options.defaultTargetSessionId}:${canonicalPath}`,
      target,
      openTarget: target,
      copyTarget: target,
      targetSessionId: options.defaultTargetSessionId,
      isWeb: false,
      canonicalPath,
    };
  }

  if (looksLikeUnsupportedScheme(target)) {
    return null;
  }

  const canonicalPath = normalizeDiskCanonicalPath(target, options.workspacePath);
  if (!canonicalPath) return null;
  return {
    key: `file:${options.defaultTargetSessionId}:${canonicalPath}`,
    target,
    openTarget: target,
    copyTarget: target,
    targetSessionId: options.defaultTargetSessionId,
    isWeb: false,
    canonicalPath,
  };
}

export function isScanEligibleHistoryRow(
  row: {
    role: string;
    field: string;
    tool?: unknown;
    work?: unknown;
    sourceCitation?: boolean;
    origin?: MessageOrigin | null;
  },
  options: { botChat: boolean },
): boolean {
  if ((row.role !== 'user' && row.role !== 'assistant') || row.field !== 'body') return false;
  if (row.tool != null || row.work != null || row.sourceCitation === true) return false;
  if (options.botChat) return !botChatHidesRow(row);
  if (row.role === 'user') {
    return row.origin == null || row.origin.kind === 'session';
  }
  return true;
}

export function isActiveStreamingRow(
  row: {
    role: string;
    position?: HistoryRowAddress;
    turnId?: string;
    closedAt?: number | null;
    finalOutput?: boolean;
  },
  activeTurnId: string | null,
): boolean {
  return (
    row.role === 'assistant' &&
    row.position?.kind === 'live' &&
    row.closedAt == null &&
    row.finalOutput !== true &&
    activeTurnId !== null &&
    row.turnId === activeTurnId
  );
}

export type RowTextCoverage = {
  hasPrefix: boolean;
  complete: boolean;
  coveredBytes: number;
  prefixText: string;
};

export function rowTextCoverage(row: {
  text: string;
  fragments?: readonly { offset: number; text: string }[];
  totalBytes?: number;
  prefix?: boolean;
}): RowTextCoverage {
  if (!row.fragments) {
    if (row.prefix === false) {
      return { hasPrefix: false, complete: false, coveredBytes: 0, prefixText: '' };
    }
    return {
      hasPrefix: true,
      complete: true,
      coveredBytes: messageBytes(row.text),
      prefixText: row.text,
    };
  }
  if (row.fragments.length === 0 || row.fragments[0]!.offset !== 0) {
    return { hasPrefix: false, complete: false, coveredBytes: 0, prefixText: '' };
  }
  let offset = 0;
  let contiguousCount = 0;
  const parts: string[] = [];
  for (const fragment of row.fragments) {
    if (fragment.offset !== offset) break;
    parts.push(fragment.text);
    offset += messageBytes(fragment.text);
    contiguousCount += 1;
  }
  const complete =
    row.totalBytes !== undefined &&
    offset >= row.totalBytes &&
    contiguousCount === row.fragments.length;
  return {
    hasPrefix: true,
    complete,
    coveredBytes: offset,
    prefixText: parts.join(''),
  };
}

export function preferMoreCompleteRow<
  T extends {
    text: string;
    fragments?: readonly { offset: number; text: string }[];
    totalBytes?: number;
    prefix?: boolean;
  },
>(current: T | undefined, candidate: T): T {
  if (!current) return candidate;
  const cur = rowTextCoverage(current);
  const next = rowTextCoverage(candidate);
  if (next.complete && !cur.complete) return candidate;
  if (next.hasPrefix && !cur.hasPrefix) return candidate;
  if (next.hasPrefix && cur.hasPrefix && next.coveredBytes > cur.coveredBytes) return candidate;
  return current;
}

export function isAmbiguousAttachmentTarget(rawTarget: string): boolean {
  return ATTACHMENT_DIRECT_RE.test(rawTarget.trim());
}

export function extractDocumentAssetMentions(
  targets: readonly DocumentTarget[],
  options: {
    actor: SessionAssetActor;
    anchor: SessionAssetAnchor;
    resolveTargetSessionId: (rawTarget: string) => string;
    workspacePath?: string;
    skipAmbiguousAttachments?: boolean;
  },
): SessionAssetMention[] {
  const mentions: SessionAssetMention[] = [];
  for (const item of targets) {
    if (options.skipAmbiguousAttachments && isAmbiguousAttachmentTarget(item.target)) continue;
    const normalized = normalizeAssetTarget(item.target, {
      anchorSessionId: options.anchor.anchorSessionId,
      defaultTargetSessionId: options.resolveTargetSessionId(item.target),
      workspacePath: options.workspacePath,
    });
    if (!normalized) continue;
    mentions.push({
      key: normalized.key,
      target: normalized.target,
      openTarget: normalized.openTarget,
      copyTarget: normalized.copyTarget,
      targetSessionId: normalized.targetSessionId,
      attachmentId: normalized.attachmentId,
      label: item.label,
      kind: item.kind,
      actor: options.actor,
      anchor: options.anchor,
    });
  }
  return mentions;
}

export function extractHistoryAttachmentMentions(
  attachments: readonly AgentHistoryAttachment[] | undefined,
  options: {
    targetSessionId: string;
    position: HistoryRowAddress | undefined;
    through: number;
    anchor: SessionAssetAnchor;
  },
): SessionAssetMention[] {
  if (!attachments?.length || !options.position) return [];
  const positionKey = historyRowKey(options.position);
  const mentions: SessionAssetMention[] = [];
  for (let attachmentIndex = 0; attachmentIndex < attachments.length; attachmentIndex++) {
    const att = attachments[attachmentIndex]!;
    const label = att.name.trim() || `Attachment ${attachmentIndex + 1}`;
    const kind = classifyAssetKind(label, {
      mimeType: att.mimeType,
      attachmentKind: att.kind,
    });
    mentions.push({
      key: `history-attachment:${options.targetSessionId}:${positionKey}:${attachmentIndex}`,
      target: label,
      openTarget: label,
      copyTarget: label,
      targetSessionId: options.targetSessionId,
      label,
      kind,
      actor: 'attachment',
      anchor: options.anchor,
      historyAttachment: {
        kind: 'history',
        through: options.through,
        position: { ...options.position },
        attachmentIndex,
        name: label,
        mimeType: att.mimeType,
        bytes: att.bytes,
        attachmentKind: att.kind,
      },
    });
  }
  return mentions;
}

export function extractArtifactAttachmentMentions(
  attachments:
    | ReadonlyArray<{
        id: string;
        name: string;
        mimeType: string;
        bytes: number;
        kind: AttachmentKind;
      }>
    | undefined,
  options: {
    targetSessionId: string;
    anchor: SessionAssetAnchor;
  },
): SessionAssetMention[] {
  if (!attachments?.length) return [];
  const mentions: SessionAssetMention[] = [];
  for (const att of attachments) {
    const rawTarget = `attachment:${att.id}`;
    const normalized = normalizeAssetTarget(rawTarget, {
      anchorSessionId: options.anchor.anchorSessionId,
      defaultTargetSessionId: options.targetSessionId,
    });
    if (!normalized) continue;
    const label = att.name.trim() || att.id;
    const kind = classifyAssetKind(label, {
      mimeType: att.mimeType,
      attachmentKind: att.kind,
    });
    mentions.push({
      key: normalized.key,
      target: normalized.target,
      openTarget: normalized.openTarget,
      copyTarget: normalized.copyTarget,
      targetSessionId: normalized.targetSessionId,
      attachmentId: att.id,
      label,
      kind,
      actor: 'attachment',
      anchor: options.anchor,
    });
  }
  return mentions;
}

function compareAnchors(a: SessionAssetAnchor, b: SessionAssetAnchor): number {
  if (a.at !== b.at) return a.at - b.at;
  if (a.historyOrder && b.historyOrder) {
    const ordered = compareHistoryOrder(a.historyOrder, b.historyOrder);
    if (ordered !== 0) return ordered;
  }
  return a.order - b.order;
}

function isDescriptiveLabel(label: string, mention: SessionAssetMention): boolean {
  const trimmed = label.trim();
  if (!trimmed) return false;
  if (
    trimmed === mention.target ||
    trimmed === mention.openTarget ||
    trimmed === mention.copyTarget
  )
    return false;
  if (mention.attachmentId && trimmed === mention.attachmentId) return false;
  if (/^(?:https?:\/\/|attachment:|maka:\/\/)/i.test(trimmed)) return false;
  return true;
}

function materializeAsset(occurrences: readonly SessionAssetMention[]): SessionLink {
  let first = occurrences[0]!;
  let latest = occurrences[0]!;
  let bestKind = occurrences[0]!.kind;
  let bestLabel = occurrences[0]!.label;
  let bestLabelDescriptive = isDescriptiveLabel(bestLabel, occurrences[0]!);
  let bestLabelAt = occurrences[0]!.anchor;
  let historyAttachment = occurrences[0]!.historyAttachment;
  const actorSet = new Set<SessionAssetActor>();

  for (const item of occurrences) {
    actorSet.add(item.actor);
    if (compareAnchors(item.anchor, first.anchor) < 0) first = item;
    if (compareAnchors(item.anchor, latest.anchor) >= 0) latest = item;
    if (KIND_PRIORITY[item.kind] > KIND_PRIORITY[bestKind]) bestKind = item.kind;
    if (item.historyAttachment) historyAttachment = item.historyAttachment;
    const descriptive = isDescriptiveLabel(item.label, item);
    if (
      (descriptive && !bestLabelDescriptive) ||
      (descriptive === bestLabelDescriptive && compareAnchors(item.anchor, bestLabelAt) >= 0)
    ) {
      bestLabel = item.label;
      bestLabelDescriptive = descriptive;
      bestLabelAt = item.anchor;
    }
  }

  const actors = ACTOR_ORDER.filter((actor) => actorSet.has(actor));
  return {
    key: latest.key,
    target: latest.target,
    openTarget: latest.openTarget,
    copyTarget: latest.copyTarget,
    label: bestLabel,
    kind: bestKind,
    targetSessionId: latest.targetSessionId,
    sessionId: latest.targetSessionId,
    at: latest.anchor.at,
    occurrenceCount: occurrences.length,
    firstAnchor: first.anchor,
    latestAnchor: latest.anchor,
    anchorSessionId: latest.anchor.anchorSessionId,
    actors,
    ...(historyAttachment ? { historyAttachment } : {}),
  };
}

function compareAssetsDesc(a: SessionLink, b: SessionLink): number {
  return compareAnchors(b.latestAnchor, a.latestAnchor);
}

export function aggregateSessionAssetMentions(
  mentions: readonly SessionAssetMention[],
  options?: { maxAssets?: number },
): SessionLink[] {
  const maxAssets = options?.maxAssets ?? DEFAULT_MAX_SESSION_ASSETS;
  const grouped = new Map<string, SessionAssetMention[]>();
  for (const mention of mentions) {
    let bucket = grouped.get(mention.key);
    if (!bucket) {
      bucket = [];
      grouped.set(mention.key, bucket);
    }
    bucket.push(mention);
  }
  const result = [...grouped.values()].map(materializeAsset).sort(compareAssetsDesc);
  return maxAssets > 0 && result.length > maxAssets ? result.slice(0, maxAssets) : result;
}

export function recentLinks(
  mentions: SessionLink[],
  options?: { maxAssets?: number },
): SessionLink[] {
  const maxAssets = options?.maxAssets ?? DEFAULT_MAX_SESSION_ASSETS;
  const links = new Map<string, SessionLink>();
  for (const mention of [...mentions].reverse().sort((a, b) => b.at - a.at)) {
    if (!links.has(mention.key)) links.set(mention.key, mention);
  }
  const values = [...links.values()];
  return maxAssets > 0 && values.length > maxAssets ? values.slice(0, maxAssets) : values;
}

type AssetRecord = {
  bySource: Map<string, SessionAssetMention[]>;
  asset: SessionLink;
};

type SourceRecord = {
  ref: object;
  assetKeys: Set<string>;
};

export class SessionAssetIndex {
  readonly #maxAssets: number;
  readonly #maxStoredAssets: number;
  readonly #assets = new Map<string, AssetRecord>();
  readonly #sources = new Map<string, SourceRecord>();
  #emptyRefs = new WeakSet<object>();
  #publishedList: SessionLink[] = [];
  #oldestStoredAsset: SessionLink | null = null;

  constructor(options?: { maxAssets?: number; maxStoredAssets?: number }) {
    this.#maxAssets = Math.max(1, options?.maxAssets ?? DEFAULT_MAX_SESSION_ASSETS);
    this.#maxStoredAssets = Math.max(
      this.#maxAssets,
      options?.maxStoredAssets ?? this.#maxAssets * 2,
    );
  }

  size(): number {
    return this.#publishedList.length;
  }

  storedSize(): number {
    return this.#assets.size;
  }

  clear(): void {
    this.#assets.clear();
    this.#sources.clear();
    this.#emptyRefs = new WeakSet<object>();
    this.#publishedList = [];
    this.#oldestStoredAsset = null;
  }

  upsertSource(
    sourceKey: string,
    ref: object,
    extract: () => readonly SessionAssetMention[],
    options?: { force?: boolean },
  ): boolean {
    const force = options?.force === true;
    const existing = this.#sources.get(sourceKey);
    if (!force) {
      if (existing) {
        if (existing.ref === ref) return false;
      } else if (this.#emptyRefs.has(ref)) {
        return false;
      }
    }

    const touched = new Set<string>();
    if (existing) {
      for (const assetKey of existing.assetKeys) {
        const record = this.#assets.get(assetKey);
        if (!record) continue;
        record.bySource.delete(sourceKey);
        touched.add(assetKey);
      }
      this.#sources.delete(sourceKey);
    }

    const mentions = extract();
    if (mentions.length === 0) {
      this.#emptyRefs.add(ref);
    } else {
      const grouped = new Map<string, SessionAssetMention[]>();
      for (const mention of mentions) {
        let bucket = grouped.get(mention.key);
        if (!bucket) {
          bucket = [];
          grouped.set(mention.key, bucket);
        }
        bucket.push(mention);
      }

      const assetKeys = new Set<string>();
      for (const [assetKey, list] of grouped) {
        let record = this.#assets.get(assetKey);
        if (!record) {
          const candidate = materializeAsset(list);
          if (
            this.#assets.size >= this.#maxStoredAssets &&
            this.#oldestStoredAsset !== null &&
            compareAssetsDesc(candidate, this.#oldestStoredAsset) > 0
          ) {
            continue;
          }
          record = {
            bySource: new Map<string, SessionAssetMention[]>([[sourceKey, list]]),
            asset: candidate,
          };
          this.#assets.set(assetKey, record);
        } else {
          record.bySource.set(sourceKey, list);
          touched.add(assetKey);
        }
        assetKeys.add(assetKey);
        touched.add(assetKey);
      }
      if (assetKeys.size > 0) {
        this.#sources.set(sourceKey, { ref, assetKeys });
      }
    }

    if (touched.size === 0) return false;

    for (const assetKey of touched) {
      const record = this.#assets.get(assetKey);
      if (!record) continue;
      if (record.bySource.size === 0) {
        this.#assets.delete(assetKey);
        continue;
      }
      if (record.bySource.size === 1) {
        const only = record.bySource.values().next().value!;
        if (!record.asset || existing) {
          record.asset = materializeAsset(only);
        }
        continue;
      }
      const all: SessionAssetMention[] = [];
      for (const list of record.bySource.values()) {
        for (const item of list) all.push(item);
      }
      record.asset = materializeAsset(all);
    }

    this.#enforceStoredCap();
    return this.#syncPublishedList();
  }

  removeSource(sourceKey: string): boolean {
    const existing = this.#sources.get(sourceKey);
    if (!existing) return false;
    this.#sources.delete(sourceKey);
    for (const assetKey of existing.assetKeys) {
      const record = this.#assets.get(assetKey);
      if (!record) continue;
      record.bySource.delete(sourceKey);
      if (record.bySource.size === 0) {
        this.#assets.delete(assetKey);
      } else {
        const all: SessionAssetMention[] = [];
        for (const list of record.bySource.values()) {
          for (const item of list) all.push(item);
        }
        record.asset = materializeAsset(all);
      }
    }
    this.#refreshOldestStored();
    return this.#syncPublishedList();
  }

  pruneSources(activeSourceKeys: ReadonlySet<string>, prefix?: string): boolean {
    let changed = false;
    for (const key of [...this.#sources.keys()]) {
      if (prefix && !key.startsWith(prefix)) continue;
      if (!activeSourceKeys.has(key)) {
        if (this.removeSource(key)) changed = true;
      }
    }
    return changed;
  }

  list(): readonly SessionLink[] {
    return this.#publishedList;
  }

  #syncPublishedList(): boolean {
    const ranked: SessionLink[] = [];
    for (const record of this.#assets.values()) ranked.push(record.asset);
    ranked.sort(compareAssetsDesc);
    const nextTop = ranked.length > this.#maxAssets ? ranked.slice(0, this.#maxAssets) : ranked;
    if (
      nextTop.length === this.#publishedList.length &&
      nextTop.every((item, idx) => item === this.#publishedList[idx])
    ) {
      return false;
    }
    this.#publishedList = nextTop;
    return true;
  }

  #refreshOldestStored(): void {
    if (this.#assets.size < this.#maxStoredAssets) {
      this.#oldestStoredAsset = null;
      return;
    }
    let oldest: SessionLink | null = null;
    for (const record of this.#assets.values()) {
      if (oldest === null || compareAssetsDesc(record.asset, oldest) > 0) {
        oldest = record.asset;
      }
    }
    this.#oldestStoredAsset = oldest;
  }

  #enforceStoredCap(): void {
    if (this.#assets.size <= this.#maxStoredAssets) {
      this.#refreshOldestStored();
      return;
    }
    const ranked = [...this.#assets.entries()].sort((a, b) =>
      compareAssetsDesc(a[1].asset, b[1].asset),
    );
    for (let i = this.#maxStoredAssets; i < ranked.length; i++) {
      const [evictKey, record] = ranked[i]!;
      this.#assets.delete(evictKey);
      for (const sourceKey of record.bySource.keys()) {
        const src = this.#sources.get(sourceKey);
        if (!src) continue;
        src.assetKeys.delete(evictKey);
        if (src.assetKeys.size === 0) this.#sources.delete(sourceKey);
      }
    }
    this.#oldestStoredAsset = ranked[this.#maxStoredAssets - 1]?.[1].asset ?? null;
  }
}

export function attachmentProbeTarget(
  link: Pick<
    SessionLink,
    'openTarget' | 'target' | 'targetSessionId' | 'sessionId' | 'historyAttachment'
  >,
): { sessionId: string; id: string } | null {
  if (link.historyAttachment) return null;
  const candidate = link.openTarget || link.target;
  const sessionMatch = ATTACHMENT_SESSION_RE.exec(candidate);
  if (sessionMatch) {
    return { sessionId: sessionMatch[1], id: sessionMatch[2] };
  }
  const directMatch = ATTACHMENT_DIRECT_RE.exec(candidate);
  if (directMatch) {
    return { sessionId: link.targetSessionId || link.sessionId, id: directMatch[1] };
  }
  return null;
}

export function matchesAssetFilter(kind: SessionAssetKind, filter: SessionAssetFilter): boolean {
  if (filter === 'all') return true;
  if (filter === 'files') return kind === 'File';
  if (filter === 'media') return kind === 'Image' || kind === 'Media';
  return kind === 'Web page';
}

export function filterSessionAssets(
  links: readonly SessionLink[],
  options: {
    filter: SessionAssetFilter;
    query: string;
    resolveKind?: (link: SessionLink) => SessionAssetKind;
  },
): SessionLink[] {
  const tokens = options.query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return links.filter((link) => {
    const kind = options.resolveKind ? options.resolveKind(link) : link.kind;
    if (!matchesAssetFilter(kind, options.filter)) return false;
    if (tokens.length === 0) return true;
    const haystack = [
      link.label,
      link.target,
      link.openTarget,
      link.copyTarget,
      kind,
      ...link.actors,
    ]
      .join(' ')
      .toLowerCase();
    return tokens.every((token) => haystack.includes(token));
  });
}

export function accessibleLinkNames(links: readonly SessionLink[]): Map<string, string> {
  const names = new Map<string, string>();
  const counts = new Map<string, number>();
  for (const { label } of links) counts.set(label, (counts.get(label) ?? 0) + 1);
  const spokenCounts = new Map<string, number>();
  for (const { key, label, target } of links) {
    let name = label;
    if (counts.get(label)! > 1) {
      const web = /^https?:\/\/([^/?#]+)([^?#]*)/i.exec(target);
      const host = web?.[1].split('@').pop();
      const path = (web ? web[2] : target.split(/[?#]/, 1)[0]).replace(/[\\/]+$/, '');
      const parts = path.split(/[\\/]/).filter(Boolean);
      if (parts.at(-1) === label) parts.pop();
      const context = [host !== label && host, ...parts].filter(Boolean).join('/');
      if (context) name += ' · ' + context;
    }
    names.set(key, name);
    spokenCounts.set(name, (spokenCounts.get(name) ?? 0) + 1);
  }
  const ordinals = new Map<string, number>();
  for (const [key, name] of names) {
    if (spokenCounts.get(name)! < 2) continue;
    const ordinal = (ordinals.get(name) ?? 0) + 1;
    ordinals.set(name, ordinal);
    names.set(key, name + ' · ' + ordinal);
  }
  return names;
}
