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
import type { TextViewDocument, TextViewInline } from 'nsh/base';
import { bakaChatHidesRow } from './bakaTranscriptCore.ts';
import { visitDocumentLinks } from './documentLinks.ts';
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
  positionField?: 'body' | 'thinking';
  messageId?: string;
  through?: number;
  turnId?: string;
  sourceKind: 'row' | 'baka';
  at: number;
  order: number;
  historyOrder?: HistoryOrder;
  bakaSequence?: number;
  bakaIndex?: number;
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
const WINDOWS_DRIVE_RE = /^[A-Za-z]:(?:\\|\/(?!\/))/;
const PREVIEWABLE_HISTORY_IMAGE_MIMES = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/avif',
]);
const FORBIDDEN_URI_SCHEMES = new Set([
  'about',
  'archive',
  'attachment',
  'blob',
  'chrome',
  'data',
  'edge',
  'file',
  'filesystem',
  'ftp',
  'ftps',
  'http',
  'https',
  'javascript',
  'mailto',
  'maka',
  'obsidian',
  'session',
  'sftp',
  'slack',
  'sms',
  'ssh',
  'tel',
  'urn',
  'vbscript',
  'view-source',
  'vscode',
  'ws',
  'wss',
]);
const KNOWN_EXTENSIONLESS_FILES = new Set([
  'authors',
  'brewfile',
  'changelog',
  'cmakelists',
  'codeowners',
  'contributors',
  'copying',
  'dockerfile',
  'gemfile',
  'justfile',
  'license',
  'makefile',
  'notice',
  'podfile',
  'procfile',
  'rakefile',
  'readme',
  'vagrantfile',
]);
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

const HEX_PAIR_RE = /^[0-9a-fA-F]{2}$/;

function safePercentDecode(value: string): string {
  let out = '';
  let i = 0;
  while (i < value.length) {
    if (value[i] === '%' && i + 2 < value.length && HEX_PAIR_RE.test(value.slice(i + 1, i + 3))) {
      const start = i;
      while (
        i + 2 < value.length &&
        value[i] === '%' &&
        HEX_PAIR_RE.test(value.slice(i + 1, i + 3))
      ) {
        i += 3;
      }
      const chunk = value.slice(start, i);
      try {
        out += decodeURIComponent(chunk);
      } catch {
        out += chunk;
      }
      continue;
    }
    out += value[i];
    i += 1;
  }
  return out;
}

function decodePercentPath(value: string): string | null {
  if (hasControlChar(value)) return null;
  let out = '';
  let i = 0;
  while (i < value.length) {
    if (value[i] === '%' && i + 2 < value.length && HEX_PAIR_RE.test(value.slice(i + 1, i + 3))) {
      const start = i;
      let prevByte = -1;
      while (
        i + 2 < value.length &&
        value[i] === '%' &&
        HEX_PAIR_RE.test(value.slice(i + 1, i + 3))
      ) {
        const byte = Number.parseInt(value.slice(i + 1, i + 3), 16);
        if (byte <= 0x1f || byte === 0x7f) return null;
        if (prevByte === 0xc2 && byte >= 0x80 && byte <= 0x9f) return null;
        prevByte = byte;
        i += 3;
      }
      const chunk = value.slice(start, i);
      try {
        const decoded = decodeURIComponent(chunk);
        if (hasControlChar(decoded)) return null;
        out += decoded;
      } catch {
        out += chunk;
      }
      continue;
    }
    out += value[i];
    i += 1;
  }
  return hasControlChar(out) ? null : out;
}

const COLON_RANGE_SUFFIX_RE = /^(.+?):([1-9]\d*)(?::([1-9]\d*))?-([1-9]\d*)(?::[1-9]\d*)?$/;
const LOWERCASE_EXTENSIONLESS_LINE_RE = /^([a-z][a-z0-9+.-]*):([1-9]\d*)(?::([1-9]\d*))?$/;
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

function toHostCompatibleRangeTarget(raw: string): string {
  const normalized = stripWindowsVerbatimPrefix(raw);
  if (normalized.includes('#')) return normalized;
  const qIdx = normalized.indexOf('?');
  const beforeQuery = qIdx >= 0 ? normalized.slice(0, qIdx) : normalized;
  const queryRest = qIdx >= 0 ? normalized.slice(qIdx) : '';
  const rangeMatch = COLON_RANGE_SUFFIX_RE.exec(beforeQuery);
  if (rangeMatch && !/^[A-Za-z]$/.test(rangeMatch[1]!)) {
    const [, prefix, startLine, startCol, endLine] = rangeMatch;
    const startFrag = startCol ? `L${startLine}C${startCol}` : `L${startLine}`;
    return `${prefix}${queryRest}#${startFrag}-L${endLine}`;
  }
  const lowerMatch = LOWERCASE_EXTENSIONLESS_LINE_RE.exec(beforeQuery);
  if (
    lowerMatch &&
    !lowerMatch[1]!.includes('.') &&
    KNOWN_EXTENSIONLESS_FILES.has(lowerMatch[1]!)
  ) {
    const [, prefix, line, col] = lowerMatch;
    const frag = col ? `L${line}C${col}` : `L${line}`;
    return `${prefix}${queryRest}#${frag}`;
  }
  return normalized;
}

function looksLikeUnsupportedScheme(target: string): boolean {
  const colon = target.indexOf(':');
  if (colon <= 0) return false;
  const head = target.slice(0, colon);
  if (!/^[A-Za-z][A-Za-z0-9+.-]*$/.test(head)) return false;
  const lowerHead = head.toLowerCase();
  if (FORBIDDEN_URI_SCHEMES.has(lowerHead)) return true;
  const tail = target.slice(colon + 1);
  const beforeFrag = tail.split(/[?#]/, 1)[0];
  const numericLineTail = beforeFrag.length > 0 && NUMERIC_LINE_TAIL_RE.test(beforeFrag);
  if (!numericLineTail) return true;
  if (head.includes('.')) return false;
  return !KNOWN_EXTENSIONLESS_FILES.has(lowerHead);
}

function normalizeDriveLetter(path: string): string {
  return /^[a-z]:(?:\/|$)/.test(path) ? path[0]!.toUpperCase() + path.slice(1) : path;
}

function stripWindowsVerbatimPrefix(raw: string): string {
  if (/^\\\\\?\\UNC\\/i.test(raw)) {
    return `\\\\${raw.slice(8)}`;
  }
  if (/^\\\\\?\\[A-Za-z]:(?:\\|$)/.test(raw)) {
    return raw.slice(4);
  }
  return raw;
}

function isWindowsAbsoluteSlashPath(path: string): boolean {
  return /^[A-Za-z]:(?:\/|$)/.test(path) || /^\/\/[^/]+\/[^/]+/.test(path);
}

function collapseSlashPath(raw: string): string {
  const normalized = stripWindowsVerbatimPrefix(raw);
  const isUnc = /^(?:\\\\|\/\/)[^\\/]+[\\/][^\\/]+/.test(normalized);
  const slashed = normalized.replace(/\\/g, '/');
  if (isUnc) {
    const tail = slashed.slice(2).replace(/\/+/g, '/').replace(/\/+$/, '');
    return tail ? `//${tail}` : '//';
  }
  return normalizeDriveLetter(slashed.replace(/\/+/g, '/').replace(/\/+$/, '') || slashed);
}

function normalizeWorkspacePrefix(workspacePath: string | undefined): string | null {
  if (!workspacePath) return null;
  const normalized = collapseSlashPath(workspacePath);
  if (!normalized || /^\/+$/.test(normalized)) return null;
  return normalized;
}

function normalizeDiskCanonicalPath(raw: string, workspacePath?: string): string {
  const withoutVerbatim = stripWindowsVerbatimPrefix(raw);
  const beforeQuery = withoutVerbatim.split(/[?#]/, 1)[0];
  const withoutLine = stripColonLineSuffix(beforeQuery);
  const decoded = decodePercentPath(withoutLine);
  if (decoded === null) return '';
  const collapsed = collapseSlashPath(decoded);
  const strippedDot = collapsed.replace(/^(?:\.\/)+/, '');
  const ws = normalizeWorkspacePrefix(workspacePath);
  if (ws) {
    const prefix = `${ws}/`;
    if (isWindowsAbsoluteSlashPath(ws)) {
      if (
        strippedDot.length > prefix.length &&
        strippedDot.slice(0, prefix.length).toLowerCase() === prefix.toLowerCase()
      ) {
        return strippedDot.slice(prefix.length);
      }
    } else if (strippedDot.startsWith(prefix)) {
      return strippedDot.slice(prefix.length);
    }
  }
  return strippedDot;
}

export function isPreviewableHistoryImageMime(mimeType: string): boolean {
  return PREVIEWABLE_HISTORY_IMAGE_MIMES.has(mimeType.trim().toLowerCase());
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
  const path = web
    ? web[2]
    : stripColonLineSuffix(stripWindowsVerbatimPrefix(target).split(/[?#]/, 1)[0]);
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

const EMPTY_DOCUMENT_TARGETS: readonly DocumentTarget[] = Object.freeze([]);
const MARKDOWN_TARGET_HINT_RE = /\][(:]|https?:\/\/|www\.|<(?:[a-z][a-z0-9+.-]*:|a\s|img\s)/i;
const DEFAULT_DOCUMENT_TARGETS_CACHE_LIMIT = 512;
const DEFAULT_DOCUMENT_TARGETS_CACHE_MAX_CHARS = 512 * 1024;
const DEFAULT_DOCUMENT_TARGETS_CACHE_MAX_ENTRY_CHARS = 64 * 1024;

export function mayContainMarkdownTarget(text: string): boolean {
  return text.length > 0 && MARKDOWN_TARGET_HINT_RE.test(text);
}

export function documentTargets(document: TextViewDocument): DocumentTarget[] {
  const targets: DocumentTarget[] = [];
  visitDocumentLinks(document, (node) => {
    if (node.type === 'link')
      targets.push(describeTarget(node.url, inlineLabel(node.content), node.title, false));
    else targets.push(describeTarget(node.src, node.alt ?? '', node.title, true));
  });
  return targets;
}

export function createDocumentTargetsCache(
  options:
    | number
    | {
        maxEntries?: number;
        maxChars?: number;
        maxEntryChars?: number;
      } = DEFAULT_DOCUMENT_TARGETS_CACHE_LIMIT,
) {
  const resolved = typeof options === 'number' ? { maxEntries: options } : options;
  const limit = Math.max(1, resolved.maxEntries ?? DEFAULT_DOCUMENT_TARGETS_CACHE_LIMIT);
  const maxChars = Math.max(1, resolved.maxChars ?? DEFAULT_DOCUMENT_TARGETS_CACHE_MAX_CHARS);
  const maxEntryChars = Math.max(
    1,
    Math.min(maxChars, resolved.maxEntryChars ?? DEFAULT_DOCUMENT_TARGETS_CACHE_MAX_ENTRY_CHARS),
  );
  const cache = new Map<string, readonly DocumentTarget[]>();
  let totalChars = 0;
  return {
    get(text: string, parse: (source: string) => TextViewDocument): readonly DocumentTarget[] {
      if (!mayContainMarkdownTarget(text)) return EMPTY_DOCUMENT_TARGETS;
      if (text.length > maxEntryChars) {
        return documentTargets(parse(text));
      }
      const hit = cache.get(text);
      if (hit !== undefined) {
        cache.delete(text);
        cache.set(text, hit);
        return hit;
      }
      const parsed = documentTargets(parse(text));
      while (cache.size >= limit || (cache.size > 0 && totalChars + text.length > maxChars)) {
        const oldest = cache.keys().next().value;
        if (oldest === undefined) break;
        cache.delete(oldest);
        totalChars -= oldest.length;
      }
      cache.set(text, parsed);
      totalChars += text.length;
      return parsed;
    },
    clear() {
      cache.clear();
      totalChars = 0;
    },
  };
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
    const hadLocalhost = /^localhost\//i.test(rest);
    const localPath = hadLocalhost ? rest.slice('localhost'.length) : rest;
    if (!localPath.startsWith('/') || localPath.startsWith('//')) return null;
    const isWindowsFileUrl = /^\/[A-Za-z](?::|%3[Aa])[\\/]/.test(localPath);
    const diskInput = isWindowsFileUrl ? localPath.slice(1) : localPath;
    const canonicalPath = normalizeDiskCanonicalPath(diskInput, options.workspacePath);
    if (!canonicalPath) return null;
    const openBase = isWindowsFileUrl
      ? normalizeDriveLetter(diskInput.replace(/^([A-Za-z])%3[Aa]/, '$1:').replace(/\\/g, '/'))
      : `file://${hadLocalhost ? 'localhost' : ''}${localPath}`;
    return {
      key: `file:${options.defaultTargetSessionId}:${canonicalPath}`,
      target,
      openTarget: toHostCompatibleRangeTarget(openBase),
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
      openTarget: toHostCompatibleRangeTarget(target),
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
    openTarget: toHostCompatibleRangeTarget(target),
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
  options: { bakaChat: boolean },
): boolean {
  if ((row.role !== 'user' && row.role !== 'assistant') || row.field !== 'body') return false;
  if (row.tool != null || row.work != null || row.sourceCitation === true) return false;
  if (options.bakaChat) return !bakaChatHidesRow(row);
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
    finalOutput?: boolean;
    metadataThrough?: number | null;
    attachments?: readonly unknown[];
  },
>(current: T | undefined, candidate: T): T {
  if (!current) return candidate;
  const cur = rowTextCoverage(current);
  const next = rowTextCoverage(candidate);
  if (cur.complete !== next.complete) return next.complete ? candidate : current;
  if (cur.hasPrefix !== next.hasPrefix) return next.hasPrefix ? candidate : current;
  if (cur.coveredBytes !== next.coveredBytes) {
    return next.coveredBytes > cur.coveredBytes ? candidate : current;
  }
  const curFinal = current.finalOutput === true;
  const nextFinal = candidate.finalOutput === true;
  if (curFinal !== nextFinal) return nextFinal ? candidate : current;
  const curThrough = current.metadataThrough ?? -1;
  const nextThrough = candidate.metadataThrough ?? -1;
  if (curThrough !== nextThrough) return nextThrough > curThrough ? candidate : current;
  if (candidate.attachments !== undefined && current.attachments === undefined) return candidate;
  return current;
}

export type RowCoverageSummary = {
  hasPrefix: boolean;
  complete: boolean;
  coveredBytes: number;
  finalOutput: boolean;
  metadataThrough: number;
  hasAttachments: boolean;
};

export function toRowCoverageSummary(
  row: {
    text: string;
    fragments?: readonly { offset: number; text: string }[];
    totalBytes?: number;
    prefix?: boolean;
    finalOutput?: boolean;
    metadataThrough?: number | null;
    attachments?: readonly unknown[];
  },
  coverage?: RowTextCoverage,
): RowCoverageSummary {
  const cov = coverage ?? rowTextCoverage(row);
  return {
    hasPrefix: cov.hasPrefix,
    complete: cov.complete,
    coveredBytes: cov.coveredBytes,
    finalOutput: row.finalOutput === true,
    metadataThrough: row.metadataThrough ?? -1,
    hasAttachments: row.attachments !== undefined,
  };
}

export function isMoreCompleteCoverage(
  current: RowCoverageSummary | undefined,
  candidate: RowCoverageSummary,
): boolean {
  if (!current) return true;
  if (current.complete !== candidate.complete) return candidate.complete;
  if (current.hasPrefix !== candidate.hasPrefix) return candidate.hasPrefix;
  if (current.coveredBytes !== candidate.coveredBytes) {
    return candidate.coveredBytes > current.coveredBytes;
  }
  if (current.finalOutput !== candidate.finalOutput) return candidate.finalOutput;
  if (current.metadataThrough !== candidate.metadataThrough) {
    return candidate.metadataThrough > current.metadataThrough;
  }
  if (candidate.hasAttachments && !current.hasAttachments) return true;
  return false;
}

const REPORT_ATTACHMENT_REF_RE = /(?:maka:\/\/runtime\/attachments\/|attachment:)([A-Za-z0-9_-]+)/g;
const EXACT_ATTACHMENT_TARGET_RE =
  /^(?:maka:\/\/runtime\/attachments\/|attachment:)([A-Za-z0-9_-]+)$/;

export type WorkerReportSummary = {
  key: string;
  senderSessionId: string;
  originKind: string;
  metadataThrough: number;
  attachmentCount: number;
  textLength: number;
  attachmentIds: readonly string[];
  coverage: RowCoverageSummary;
};

export function workerReportSenderSession(
  origin: MessageOrigin | null | undefined,
): string | undefined {
  if (!origin) return undefined;
  if (origin.kind === 'session') return origin.execution.sessionId;
  if (
    origin.kind === 'session_completion' ||
    origin.kind === 'discovery_report' ||
    origin.kind === 'baka_worker'
  ) {
    return origin.sessionId;
  }
  return undefined;
}

export function extractWorkerReportSummary(
  row: {
    key: string;
    role: string;
    field: string;
    text: string;
    fragments?: readonly { offset: number; text: string }[];
    totalBytes?: number;
    prefix?: boolean;
    finalOutput?: boolean;
    metadataThrough?: number | null;
    attachments?: readonly unknown[];
    origin?: MessageOrigin | null;
  },
  coverage?: RowTextCoverage,
): WorkerReportSummary | null {
  if (row.role !== 'user' || row.field !== 'body' || !row.origin) return null;
  const senderSessionId = workerReportSenderSession(row.origin);
  if (!senderSessionId) return null;
  const idSet = new Set<string>();
  for (const match of row.text.matchAll(REPORT_ATTACHMENT_REF_RE)) {
    idSet.add(match[1]!);
  }
  return {
    key: row.key,
    senderSessionId,
    originKind: row.origin.kind,
    metadataThrough: row.metadataThrough ?? -1,
    attachmentCount: row.attachments?.length ?? 0,
    textLength: row.text.length,
    attachmentIds: [...idSet],
    coverage: toRowCoverageSummary(row, coverage),
  };
}

export function extractFoldedWorkerReportSummaries(row: {
  key: string;
  metadataThrough?: number | null;
  work?: { reportedAttachments?: readonly { attachmentId: string; sessionId: string }[] } | null;
  foldedWork?: {
    reportedAttachments?: readonly { attachmentId: string; sessionId: string }[];
  } | null;
}): WorkerReportSummary[] {
  const entries = [
    ...(row.work?.reportedAttachments ?? []),
    ...(row.foldedWork?.reportedAttachments ?? []),
  ];
  if (entries.length === 0) return [];
  const bySender = new Map<string, Set<string>>();
  for (const entry of entries) {
    let ids = bySender.get(entry.sessionId);
    if (!ids) {
      ids = new Set();
      bySender.set(entry.sessionId, ids);
    }
    ids.add(entry.attachmentId);
  }
  const summaries: WorkerReportSummary[] = [];
  for (const [senderSessionId, ids] of bySender) {
    summaries.push({
      key: `${row.key}/reported/${senderSessionId}`,
      senderSessionId,
      originKind: 'baka_worker',
      metadataThrough: row.metadataThrough ?? -1,
      attachmentCount: ids.size,
      textLength: 0,
      attachmentIds: [...ids],
      coverage: {
        hasPrefix: true,
        complete: true,
        coveredBytes: 0,
        finalOutput: true,
        metadataThrough: row.metadataThrough ?? -1,
        hasAttachments: ids.size > 0,
      },
    });
  }
  return summaries;
}

export function reportedImageSessionFromSummaries(
  summaries: Iterable<WorkerReportSummary>,
  target: string,
): string | undefined {
  const address = EXACT_ATTACHMENT_TARGET_RE.exec(target);
  if (!address) return undefined;
  const wanted = address[1]!;
  let source: string | undefined;
  for (const summary of summaries) {
    if (!summary.attachmentIds.includes(wanted)) continue;
    if (source !== undefined && source !== summary.senderSessionId) return undefined;
    source = summary.senderSessionId;
  }
  return source;
}

function startsAtZero(row: {
  fragments?: readonly { offset: number }[];
  prefix?: boolean;
}): boolean {
  if (row.fragments) return row.fragments.length > 0 && row.fragments[0]!.offset === 0;
  return row.prefix !== false;
}

export function preferNewerStreamingRow<
  T extends {
    metadataThrough?: number | null;
    totalBytes?: number;
    text: string;
    fragments?: readonly { offset: number }[];
    prefix?: boolean;
    finalOutput?: boolean;
  },
>(existing: T | undefined, candidate: T): T {
  if (!existing) return candidate;
  const curThrough = existing.metadataThrough ?? -1;
  const nextThrough = candidate.metadataThrough ?? -1;
  if (curThrough !== nextThrough) return nextThrough > curThrough ? candidate : existing;
  const curBytes = existing.totalBytes ?? -1;
  const nextBytes = candidate.totalBytes ?? -1;
  if (curBytes !== nextBytes) return nextBytes > curBytes ? candidate : existing;
  const curStartsAtZero = startsAtZero(existing);
  const nextStartsAtZero = startsAtZero(candidate);
  if (curStartsAtZero !== nextStartsAtZero) return nextStartsAtZero ? candidate : existing;
  if (existing.text.length !== candidate.text.length) {
    return candidate.text.length > existing.text.length ? candidate : existing;
  }
  const curFinal = existing.finalOutput === true;
  const nextFinal = candidate.finalOutput === true;
  if (curFinal !== nextFinal) return nextFinal ? candidate : existing;
  return candidate;
}

export type TurnWindowBounds = {
  length: number;
  firstDefinedIdx: number;
  lastDefinedIdx: number;
  turns: Map<string, { first: number; last: number }>;
};

export function buildTurnWindowBounds(
  orderedTurns: readonly (string | undefined)[],
): TurnWindowBounds {
  const turns = new Map<string, { first: number; last: number }>();
  let firstDefinedIdx = -1;
  let lastDefinedIdx = -1;
  for (let i = 0; i < orderedTurns.length; i++) {
    const t = orderedTurns[i];
    if (t === undefined) continue;
    if (firstDefinedIdx === -1) firstDefinedIdx = i;
    lastDefinedIdx = i;
    const existing = turns.get(t);
    if (!existing) turns.set(t, { first: i, last: i });
    else existing.last = i;
  }
  return { length: orderedTurns.length, firstDefinedIdx, lastDefinedIdx, turns };
}

export function isBakaTurnReportsReady(options: {
  turn: string;
  olderScanComplete: boolean;
  windowBefore: unknown | null | undefined;
  windowAfter: unknown | null | undefined;
  knownHasTurn: boolean;
  turnBounds?: TurnWindowBounds | null;
  knownOrderedTurns?: readonly (string | undefined)[] | null;
}): boolean {
  if (options.olderScanComplete) return true;
  if (options.windowBefore === null && options.windowAfter === null) return true;
  if (!options.knownHasTurn) return false;
  const bounds =
    options.turnBounds ??
    (options.knownOrderedTurns ? buildTurnWindowBounds(options.knownOrderedTurns) : null);
  if (!bounds) return false;
  const span = bounds.turns.get(options.turn);
  if (!span) return false;
  const startCovered =
    options.windowBefore === null ||
    (bounds.firstDefinedIdx !== -1 && bounds.firstDefinedIdx < span.first);
  if (!startCovered) return false;
  return (
    options.windowAfter === null ||
    (bounds.lastDefinedIdx !== -1 && bounds.lastDefinedIdx > span.last)
  );
}

export type BakaTurnFallbackPosition = {
  position: HistoryRowAddress;
  through: number;
  field: 'body' | 'thinking';
};

export function preferBakaTurnFallback(
  current: BakaTurnFallbackPosition | undefined,
  candidate: BakaTurnFallbackPosition,
): BakaTurnFallbackPosition {
  if (!current) return candidate;
  if (current.field !== candidate.field) {
    return candidate.field === 'body' ? candidate : current;
  }
  return candidate.through > current.through ? candidate : current;
}

export type BakaTurnJumpResolution =
  | { kind: 'loaded'; entryKey: string }
  | { kind: 'landmark'; turnId: string; entryKey: string }
  | { kind: 'fallback'; turnId: string; entryKey: string; fallback: BakaTurnFallbackPosition }
  | { kind: 'unavailable' };

export function resolveBakaTurnJumpTarget(options: {
  anchor: SessionAssetAnchor;
  loadedEntryKeys: readonly string[];
  hasLandmark: boolean;
  turnFallback?: BakaTurnFallbackPosition;
  defaultThrough: number;
}): BakaTurnJumpResolution {
  if (options.loadedEntryKeys.includes(options.anchor.entryKey)) {
    return { kind: 'loaded', entryKey: options.anchor.entryKey };
  }
  const turnId = options.anchor.turnId;
  if (!turnId) return { kind: 'unavailable' };
  if (options.hasLandmark) {
    return { kind: 'landmark', turnId, entryKey: options.anchor.entryKey };
  }
  const anchorFallback: BakaTurnFallbackPosition | undefined = options.anchor.position
    ? {
        position: options.anchor.position,
        through: options.anchor.through ?? options.defaultThrough,
        field: options.anchor.positionField ?? 'body',
      }
    : undefined;
  const fallback =
    anchorFallback && options.turnFallback
      ? preferBakaTurnFallback(anchorFallback, options.turnFallback)
      : (anchorFallback ?? options.turnFallback);
  if (fallback) {
    return { kind: 'fallback', turnId, entryKey: options.anchor.entryKey, fallback };
  }
  return { kind: 'unavailable' };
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
    formatFallbackLabel?: (number: number) => string;
  },
): SessionAssetMention[] {
  if (!attachments?.length || !options.position) return [];
  const positionKey = historyRowKey(options.position);
  const mentions: SessionAssetMention[] = [];
  for (let attachmentIndex = 0; attachmentIndex < attachments.length; attachmentIndex++) {
    const att = attachments[attachmentIndex]!;
    const label =
      att.name.trim() ||
      (options.formatFallbackLabel
        ? options.formatFallbackLabel(attachmentIndex + 1)
        : `Attachment ${attachmentIndex + 1}`);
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

function compareStrings(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

export function compareAnchors(a: SessionAssetAnchor, b: SessionAssetAnchor): number {
  if (a.at !== b.at) return a.at - b.at;
  const aHasHistoryOrder = a.historyOrder !== undefined ? 1 : 0;
  const bHasHistoryOrder = b.historyOrder !== undefined ? 1 : 0;
  if (aHasHistoryOrder !== bHasHistoryOrder) return aHasHistoryOrder - bHasHistoryOrder;
  if (a.historyOrder && b.historyOrder) {
    const ordered = compareHistoryOrder(a.historyOrder, b.historyOrder);
    if (ordered !== 0) return ordered;
  }
  const aHasBakaSeq = a.bakaSequence !== undefined ? 1 : 0;
  const bHasBakaSeq = b.bakaSequence !== undefined ? 1 : 0;
  if (aHasBakaSeq !== bHasBakaSeq) return aHasBakaSeq - bHasBakaSeq;
  if (a.bakaSequence !== undefined && b.bakaSequence !== undefined) {
    if (a.bakaSequence !== b.bakaSequence) return a.bakaSequence - b.bakaSequence;
  }
  const aHasBakaIdx = a.bakaIndex !== undefined ? 1 : 0;
  const bHasBakaIdx = b.bakaIndex !== undefined ? 1 : 0;
  if (aHasBakaIdx !== bHasBakaIdx) return aHasBakaIdx - bHasBakaIdx;
  if (a.bakaIndex !== undefined && b.bakaIndex !== undefined) {
    if (a.bakaIndex !== b.bakaIndex) return a.bakaIndex - b.bakaIndex;
  }
  const entryCmp = compareStrings(a.entryKey, b.entryKey);
  if (entryCmp !== 0) return entryCmp;
  const sourceCmp = compareStrings(a.sourceKey, b.sourceKey);
  if (sourceCmp !== 0) return sourceCmp;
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

type AssetAccumulator = {
  first: SessionAssetMention;
  latest: SessionAssetMention;
  bestKind: SessionAssetKind;
  bestLabel: string;
  bestLabelDescriptive: boolean;
  bestLabelAt: SessionAssetAnchor;
  historyAttachment: SessionAssetHistoryAttachment | undefined;
  historyAttachmentAt: SessionAssetAnchor | null;
  actorMask: number;
  occurrenceCount: number;
};

function actorBit(actor: SessionAssetActor): number {
  if (actor === 'user') return 1;
  if (actor === 'assistant') return 2;
  return 4;
}

function createAssetAccumulator(firstItem: SessionAssetMention): AssetAccumulator {
  return {
    first: firstItem,
    latest: firstItem,
    bestKind: firstItem.kind,
    bestLabel: firstItem.label,
    bestLabelDescriptive: isDescriptiveLabel(firstItem.label, firstItem),
    bestLabelAt: firstItem.anchor,
    historyAttachment: firstItem.historyAttachment,
    historyAttachmentAt: firstItem.historyAttachment ? firstItem.anchor : null,
    actorMask: actorBit(firstItem.actor),
    occurrenceCount: 1,
  };
}

function mergeMentionIntoAccumulator(acc: AssetAccumulator, item: SessionAssetMention): void {
  acc.occurrenceCount += 1;
  acc.actorMask |= actorBit(item.actor);
  if (compareAnchors(item.anchor, acc.first.anchor) < 0) acc.first = item;
  if (compareAnchors(item.anchor, acc.latest.anchor) >= 0) acc.latest = item;
  if (KIND_PRIORITY[item.kind] > KIND_PRIORITY[acc.bestKind]) acc.bestKind = item.kind;
  if (
    item.historyAttachment &&
    (acc.historyAttachmentAt === null || compareAnchors(item.anchor, acc.historyAttachmentAt) >= 0)
  ) {
    acc.historyAttachment = item.historyAttachment;
    acc.historyAttachmentAt = item.anchor;
  }
  const descriptive = isDescriptiveLabel(item.label, item);
  if (
    (descriptive && !acc.bestLabelDescriptive) ||
    (descriptive === acc.bestLabelDescriptive && compareAnchors(item.anchor, acc.bestLabelAt) >= 0)
  ) {
    acc.bestLabel = item.label;
    acc.bestLabelDescriptive = descriptive;
    acc.bestLabelAt = item.anchor;
  }
}

function mergeMentionsIntoAccumulator(
  acc: AssetAccumulator | null,
  mentions: readonly SessionAssetMention[],
): AssetAccumulator | null {
  let next = acc;
  for (let i = 0; i < mentions.length; i++) {
    const item = mentions[i]!;
    if (!next) next = createAssetAccumulator(item);
    else mergeMentionIntoAccumulator(next, item);
  }
  return next;
}

function accumulatorToSessionLink(acc: AssetAccumulator): SessionLink {
  const actors = ACTOR_ORDER.filter((actor) => (acc.actorMask & actorBit(actor)) !== 0);
  return {
    key: acc.latest.key,
    target: acc.latest.target,
    openTarget: acc.latest.openTarget,
    copyTarget: acc.latest.copyTarget,
    label: acc.bestLabel,
    kind: acc.bestKind,
    targetSessionId: acc.latest.targetSessionId,
    sessionId: acc.latest.targetSessionId,
    at: acc.latest.anchor.at,
    occurrenceCount: acc.occurrenceCount,
    firstAnchor: acc.first.anchor,
    latestAnchor: acc.latest.anchor,
    anchorSessionId: acc.latest.anchor.anchorSessionId,
    actors,
    ...(acc.historyAttachment ? { historyAttachment: acc.historyAttachment } : {}),
  };
}

function materializeAsset(occurrences: readonly SessionAssetMention[]): SessionLink {
  return accumulatorToSessionLink(mergeMentionsIntoAccumulator(null, occurrences)!);
}

function sameAnchor(a: SessionAssetAnchor, b: SessionAssetAnchor): boolean {
  if (a === b) return true;
  if (
    a.anchorSessionId !== b.anchorSessionId ||
    a.entryKey !== b.entryKey ||
    a.rowId !== b.rowId ||
    a.sourceKey !== b.sourceKey ||
    a.messageId !== b.messageId ||
    a.through !== b.through ||
    a.turnId !== b.turnId ||
    a.sourceKind !== b.sourceKind ||
    a.at !== b.at ||
    a.order !== b.order ||
    a.positionField !== b.positionField ||
    a.bakaSequence !== b.bakaSequence ||
    a.bakaIndex !== b.bakaIndex
  ) {
    return false;
  }
  const aPos = a.position ? historyRowKey(a.position) : null;
  const bPos = b.position ? historyRowKey(b.position) : null;
  if (aPos !== bPos) return false;
  if (a.historyOrder !== b.historyOrder) {
    if (!a.historyOrder || !b.historyOrder) return false;
    if (compareHistoryOrder(a.historyOrder, b.historyOrder) !== 0) return false;
  }
  return true;
}

function sameHistoryAttachment(
  a: SessionAssetHistoryAttachment | undefined,
  b: SessionAssetHistoryAttachment | undefined,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.through === b.through &&
    a.attachmentIndex === b.attachmentIndex &&
    a.name === b.name &&
    a.mimeType === b.mimeType &&
    a.bytes === b.bytes &&
    a.attachmentKind === b.attachmentKind &&
    historyRowKey(a.position) === historyRowKey(b.position)
  );
}

function sameMention(a: SessionAssetMention, b: SessionAssetMention): boolean {
  if (a === b) return true;
  return (
    a.key === b.key &&
    a.target === b.target &&
    a.label === b.label &&
    a.kind === b.kind &&
    a.targetSessionId === b.targetSessionId &&
    a.openTarget === b.openTarget &&
    a.copyTarget === b.copyTarget &&
    a.actor === b.actor &&
    a.attachmentId === b.attachmentId &&
    sameAnchor(a.anchor, b.anchor) &&
    sameHistoryAttachment(a.historyAttachment, b.historyAttachment)
  );
}

function sameMentionList(
  a: readonly SessionAssetMention[] | undefined,
  b: readonly SessionAssetMention[],
): boolean {
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (!sameMention(a[i]!, b[i]!)) return false;
  }
  return true;
}

function sameSessionLink(a: SessionLink, b: SessionLink): boolean {
  if (a === b) return true;
  if (
    a.key !== b.key ||
    a.kind !== b.kind ||
    a.label !== b.label ||
    a.target !== b.target ||
    a.openTarget !== b.openTarget ||
    a.copyTarget !== b.copyTarget ||
    a.targetSessionId !== b.targetSessionId ||
    a.anchorSessionId !== b.anchorSessionId ||
    a.at !== b.at ||
    a.occurrenceCount !== b.occurrenceCount ||
    a.actors.length !== b.actors.length
  ) {
    return false;
  }
  for (let i = 0; i < a.actors.length; i++) {
    if (a.actors[i] !== b.actors[i]) return false;
  }
  return (
    sameAnchor(a.firstAnchor, b.firstAnchor) &&
    sameAnchor(a.latestAnchor, b.latestAnchor) &&
    sameHistoryAttachment(a.historyAttachment, b.historyAttachment)
  );
}

function compareAssetsDesc(a: SessionLink, b: SessionLink): number {
  const ordered = compareAnchors(b.latestAnchor, a.latestAnchor);
  if (ordered !== 0) return ordered;
  return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
}

export function aggregateSessionAssetMentions(
  mentions: readonly SessionAssetMention[],
  options?: { maxAssets?: number },
): SessionLink[] {
  const maxAssets = options?.maxAssets ?? Number.POSITIVE_INFINITY;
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
  return Number.isFinite(maxAssets) && maxAssets > 0 && result.length > maxAssets
    ? result.slice(0, maxAssets)
    : result;
}

export function recentLinks(
  mentions: SessionLink[],
  options?: { maxAssets?: number },
): SessionLink[] {
  const maxAssets = options?.maxAssets ?? Number.POSITIVE_INFINITY;
  const links = new Map<string, SessionLink>();
  for (const mention of [...mentions].reverse().sort((a, b) => b.at - a.at)) {
    if (!links.has(mention.key)) links.set(mention.key, mention);
  }
  const values = [...links.values()];
  return Number.isFinite(maxAssets) && maxAssets > 0 && values.length > maxAssets
    ? values.slice(0, maxAssets)
    : values;
}

type AssetRecord = {
  bySource: Map<string, SessionAssetMention[]>;
  acc: AssetAccumulator | null;
  needsRebuild: boolean;
  asset: SessionLink | null;
};

type SourceRecord = {
  ref: object;
  assetKeys: Set<string>;
};

export class SessionAssetIndex {
  readonly #maxAssets: number;
  readonly #assets = new Map<string, AssetRecord>();
  readonly #sources = new Map<string, SourceRecord>();
  #emptyRefs = new WeakSet<object>();
  #publishedList: SessionLink[] = [];
  #visibleKeys = new Set<string>();
  #visibleCutoff: SessionLink | null = null;
  #batchDepth = 0;
  #batchMutated = false;
  #publishDirty = false;
  readonly #dirtyAssets = new Set<string>();

  constructor(options?: { maxAssets?: number }) {
    this.#maxAssets =
      options?.maxAssets === undefined ? Number.POSITIVE_INFINITY : Math.max(1, options.maxAssets);
  }

  size(): number {
    return this.#publishedList.length;
  }

  storedSize(): number {
    if (this.#dirtyAssets.size === 0) return this.#assets.size;
    let count = 0;
    for (const record of this.#assets.values()) {
      if (record.bySource.size > 0) count += 1;
    }
    return count;
  }

  hasPendingPublish(): boolean {
    return this.#publishDirty || this.#dirtyAssets.size > 0;
  }

  pendingDirtyCount(): number {
    return this.#dirtyAssets.size;
  }

  clear(): void {
    this.#assets.clear();
    this.#sources.clear();
    this.#emptyRefs = new WeakSet<object>();
    this.#publishedList = [];
    this.#visibleKeys.clear();
    this.#visibleCutoff = null;
    this.#dirtyAssets.clear();
    this.#batchMutated = false;
    this.#publishDirty = false;
  }

  batch(fn: () => void, options?: { deferPublish?: boolean }): boolean {
    if (this.#batchDepth === 0) this.#batchMutated = false;
    this.#batchDepth += 1;
    let flushed = false;
    try {
      fn();
    } finally {
      this.#batchDepth -= 1;
      if (this.#batchDepth === 0) {
        const mutated = this.#batchMutated;
        this.#batchMutated = false;
        if (options?.deferPublish) {
          if (mutated && this.#dirtyAssets.size > 0) this.#publishDirty = true;
        } else if (mutated) {
          flushed = this.flushPublish();
        }
      }
    }
    return flushed;
  }

  flushPublish(): boolean {
    if (this.#batchDepth > 0) return false;
    if (!this.#publishDirty && this.#dirtyAssets.size === 0) return false;
    const dirty = [...this.#dirtyAssets];
    this.#dirtyAssets.clear();
    const wasPublishDirty = this.#publishDirty;
    this.#publishDirty = false;
    if (dirty.length === 0) {
      return wasPublishDirty ? this.#syncPublishedList() : false;
    }
    return this.#flushDirtyAssets(dirty);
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

    // Extract and group before mutating index state so throwing extractors leave prior entries intact.
    const mentions = extract();
    const grouped = new Map<string, SessionAssetMention[]>();
    for (const mention of mentions) {
      let bucket = grouped.get(mention.key);
      if (!bucket) {
        bucket = [];
        grouped.set(mention.key, bucket);
      }
      bucket.push(mention);
    }

    if (!existing && grouped.size === 0) {
      this.#emptyRefs.add(ref);
      return false;
    }

    if (existing && existing.assetKeys.size === grouped.size) {
      let unchanged = true;
      for (const [assetKey, nextList] of grouped) {
        if (
          !existing.assetKeys.has(assetKey) ||
          !sameMentionList(this.#assets.get(assetKey)?.bySource.get(sourceKey), nextList)
        ) {
          unchanged = false;
          break;
        }
      }
      if (unchanged) {
        existing.ref = ref;
        return false;
      }
    }

    const touched = new Set<string>();
    if (existing) {
      for (const assetKey of existing.assetKeys) {
        const record = this.#assets.get(assetKey);
        if (!record) continue;
        record.bySource.delete(sourceKey);
        record.acc = null;
        record.needsRebuild = true;
        touched.add(assetKey);
      }
      this.#sources.delete(sourceKey);
    }

    if (grouped.size === 0) {
      this.#emptyRefs.add(ref);
    } else {
      const assetKeys = new Set<string>();
      for (const [assetKey, list] of grouped) {
        let record = this.#assets.get(assetKey);
        if (!record) {
          record = {
            bySource: new Map<string, SessionAssetMention[]>([[sourceKey, list]]),
            acc: mergeMentionsIntoAccumulator(null, list),
            needsRebuild: false,
            asset: null,
          };
          this.#assets.set(assetKey, record);
        } else {
          const hadSource = record.bySource.has(sourceKey);
          record.bySource.set(sourceKey, list);
          if (hadSource || record.needsRebuild) {
            record.acc = null;
            record.needsRebuild = true;
          } else {
            record.acc = mergeMentionsIntoAccumulator(record.acc, list);
          }
        }
        assetKeys.add(assetKey);
        touched.add(assetKey);
      }
      this.#sources.set(sourceKey, { ref, assetKeys });
    }

    if (touched.size === 0) return false;
    for (const assetKey of touched) this.#dirtyAssets.add(assetKey);
    if (this.#batchDepth > 0) {
      this.#batchMutated = true;
      return true;
    }
    return this.flushPublish();
  }

  removeSource(sourceKey: string): boolean {
    const existing = this.#sources.get(sourceKey);
    if (!existing) return false;
    this.#sources.delete(sourceKey);
    for (const assetKey of existing.assetKeys) {
      const record = this.#assets.get(assetKey);
      if (!record) continue;
      record.bySource.delete(sourceKey);
      record.acc = null;
      record.needsRebuild = true;
      this.#dirtyAssets.add(assetKey);
    }
    if (this.#batchDepth > 0) {
      this.#batchMutated = true;
      return true;
    }
    return this.flushPublish();
  }

  pruneSources(activeSourceKeys: ReadonlySet<string>, prefix?: string): boolean {
    return this.batch(() => {
      for (const key of [...this.#sources.keys()]) {
        if (prefix && !key.startsWith(prefix)) continue;
        if (!activeSourceKeys.has(key)) {
          this.removeSource(key);
        }
      }
    });
  }

  list(): readonly SessionLink[] {
    return this.#publishedList;
  }

  #materializeRecord(record: AssetRecord): boolean {
    if (record.needsRebuild || record.acc === null) {
      let acc: AssetAccumulator | null = null;
      for (const list of record.bySource.values()) {
        acc = mergeMentionsIntoAccumulator(acc, list);
      }
      record.acc = acc;
      record.needsRebuild = false;
    }
    const nextAsset = accumulatorToSessionLink(record.acc!);
    if (record.asset !== null && sameSessionLink(record.asset, nextAsset)) {
      return false;
    }
    record.asset = nextAsset;
    return true;
  }

  #flushDirtyAssets(dirtyKeys: readonly string[]): boolean {
    let mayAffectVisible = false;
    for (const assetKey of dirtyKeys) {
      const record = this.#assets.get(assetKey);
      if (!record) {
        if (this.#visibleKeys.has(assetKey)) mayAffectVisible = true;
        continue;
      }
      if (record.bySource.size === 0) {
        this.#assets.delete(assetKey);
        if (this.#visibleKeys.has(assetKey)) mayAffectVisible = true;
        continue;
      }
      const recordChanged = this.#materializeRecord(record);
      if (!recordChanged) continue;
      if (
        dirtyKeys.length === 1 &&
        this.#maxAssets === Number.POSITIVE_INFINITY &&
        !this.#visibleKeys.has(assetKey) &&
        this.#publishedList.length > 0 &&
        compareAssetsDesc(record.asset!, this.#publishedList[0]!) < 0
      ) {
        this.#publishedList = [record.asset!].concat(this.#publishedList);
        this.#visibleKeys.add(assetKey);
        return true;
      }
      if (
        this.#publishedList.length < this.#maxAssets ||
        this.#visibleKeys.has(assetKey) ||
        this.#visibleCutoff === null ||
        compareAssetsDesc(record.asset!, this.#visibleCutoff) < 0
      ) {
        mayAffectVisible = true;
      }
    }
    return mayAffectVisible ? this.#syncPublishedList() : false;
  }

  #syncPublishedList(): boolean {
    const ranked: SessionLink[] = [];
    for (const record of this.#assets.values()) {
      if (record.asset) ranked.push(record.asset);
    }
    ranked.sort(compareAssetsDesc);
    const bounded = Number.isFinite(this.#maxAssets);
    const nextTop =
      bounded && ranked.length > this.#maxAssets ? ranked.slice(0, this.#maxAssets) : ranked;
    if (
      nextTop.length === this.#publishedList.length &&
      nextTop.every((item, idx) => item === this.#publishedList[idx])
    ) {
      return false;
    }
    this.#publishedList = nextTop;
    this.#visibleKeys = new Set(nextTop.map((item) => item.key));
    this.#visibleCutoff =
      bounded && nextTop.length >= this.#maxAssets ? (nextTop[this.#maxAssets - 1] ?? null) : null;
    return true;
  }
}

export function createScanPublishScheduler(
  index: SessionAssetIndex,
  options: {
    throttleMs: number;
    minBatchAssets?: number;
    now?: () => number;
    onPublish: (links: readonly SessionLink[]) => void;
    isActive: () => boolean;
  },
) {
  const now = options.now ?? (() => Date.now());
  const minBatchAssets = Math.max(1, options.minBatchAssets ?? 32);
  let publishedInitial = index.size() > 0;
  let lastPublishAt = now();
  let lastPublishedSize = index.size();

  const flush = (force: boolean): boolean => {
    if (!options.isActive() || !index.hasPendingPublish()) return false;
    const ts = now();
    if (!force && publishedInitial) {
      const baselineSize = Math.max(lastPublishedSize, index.size());
      const minDelta = Math.max(minBatchAssets, Math.floor(baselineSize / 2));
      if (ts - lastPublishAt < options.throttleMs || index.pendingDirtyCount() < minDelta) {
        return false;
      }
    }
    const prev = index.list();
    const published = index.flushPublish();
    const next = index.list();
    lastPublishAt = ts;
    lastPublishedSize = index.size();
    if (lastPublishedSize > 0) publishedInitial = true;
    if (published || next !== prev) {
      options.onPublish(next);
      return true;
    }
    return false;
  };

  return {
    afterPage: () => flush(!publishedInitial),
    finish: () => flush(true),
  };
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
  if (options.filter === 'all' && tokens.length === 0) return links.slice();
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
      const path = (web ? web[2] : stripWindowsVerbatimPrefix(target).split(/[?#]/, 1)[0]).replace(
        /[\\/]+$/,
        '',
      );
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
