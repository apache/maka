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

import { Buffer } from 'buffer';
import { parseMarkdownLink } from './markdownLink.ts';
import { isMacOsAppBundlePath, localDesktop, type FileActions } from './fileActions.ts';
import type { Host } from './host';

export const COPY_LINK_URL_MENU_ID = 'copyLinkUrl';
export const DISK_LINK_SCHEMES = ['path', 'file'] as const;

export type LinkMenuItemSpec = {
  id: string;
  label: string;
  linkOnly?: boolean;
  linkSchemes?: string[];
};

/**
 * Returns true when `url` is a non-empty, non-whitespace link target. Scheme
 * restrictions belong to link opening (`openUrl` / host routing), whereas
 * copying a link only writes plain text to the clipboard.
 */
export function isCopyableLinkUrl(url: string | null | undefined): url is string {
  return typeof url === 'string' && url.trim().length > 0;
}

function diskLink(url: string | null | undefined, os?: string) {
  if (!isCopyableLinkUrl(url)) return;
  try {
    const link = parseMarkdownLink(url);
    if (link.kind !== 'disk') return;
    const path = Buffer.from(link.pathBytes, 'base64').toString('utf8');
    const directory = /(?:^|[\\/])\.{1,2}$|[\\/]$/.test(path) || isMacOsAppBundlePath(path, os);
    return { pathBytes: link.pathBytes, directory };
  } catch {
    return;
  }
}

export function linkFileActions(
  host: Host | null,
  idiom: string,
  sessionId: string | undefined,
  url: string | null | undefined,
  os?: string,
): FileActions {
  if (!host || !sessionId || !localDesktop(host, idiom)) return {};
  const link = diskLink(url, os);
  if (!link) return {};
  const { pathBytes, directory } = link;
  const resolve = () => host.query('agent', 'resolveFileLink', { sessionId, pathBytes });
  const open = host.openWorkspaceFile;
  return {
    reveal: async () => host.revealWorkspaceFile(sessionId, await resolve()),
    openInDefaultApp: !directory && open ? async () => open(sessionId, await resolve()) : undefined,
  };
}

export function textViewDiskFileMenuItems(options: {
  host: Host | null;
  idiom: string;
  sessionId?: string;
  canOpen?: boolean;
  streaming?: boolean;
  openInDefaultAppLabel: string;
  revealLabel: string;
}): LinkMenuItemSpec[] {
  if (
    !options.host ||
    !options.sessionId ||
    options.canOpen === false ||
    !localDesktop(options.host, options.idiom) ||
    options.streaming
  ) {
    return [];
  }
  const linkSchemes = [...DISK_LINK_SCHEMES];
  const items: LinkMenuItemSpec[] = [];
  if (options.host.openWorkspaceFile) {
    items.push({
      id: 'openInDefaultApp',
      label: options.openInDefaultAppLabel,
      linkOnly: true,
      linkSchemes,
    });
  }
  items.push({
    id: 'reveal',
    label: options.revealLabel,
    linkOnly: true,
    linkSchemes,
  });
  return items;
}

export function buildTextViewLinkMenuItems(options: {
  canOpen?: boolean;
  openLabel: string;
  fileItems?: readonly LinkMenuItemSpec[];
  copyLabel: string;
  hasSelection?: boolean;
  copySelectionLabel?: string;
}): LinkMenuItemSpec[] {
  const items: LinkMenuItemSpec[] = [];
  if (options.hasSelection && options.copySelectionLabel) {
    items.push({ id: 'copySelection', label: options.copySelectionLabel, linkOnly: true });
  }
  if (options.canOpen !== false) {
    items.push({ id: 'openLink', label: options.openLabel });
    for (const { id, label, linkSchemes } of options.fileItems ?? []) {
      items.push({
        id,
        label,
        linkOnly: true,
        ...(linkSchemes ? { linkSchemes: [...linkSchemes] } : {}),
      });
    }
  }
  items.push({ id: COPY_LINK_URL_MENU_ID, label: options.copyLabel, linkOnly: true });
  return items;
}

export async function performCopyLink(
  url: string | null | undefined,
  deps: {
    writeText: (text: string) => Promise<void>;
    onCopied: () => void;
    onError: (reason: unknown) => void;
  },
): Promise<boolean> {
  if (!isCopyableLinkUrl(url)) return false;
  try {
    await deps.writeText(url);
    deps.onCopied();
    return true;
  } catch (reason) {
    deps.onError(reason);
    return false;
  }
}
