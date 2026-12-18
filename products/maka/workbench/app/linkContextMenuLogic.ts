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
import type { TextViewDocument } from 'nsh/base';
import { visitDocumentLinks } from './documentLinks.ts';
import { isMacOsAppBundlePath, localDesktop, type FileActions } from './fileActions.ts';
import type { Host } from './host';

export const COPY_LINK_URL_MENU_ID = 'copyLinkUrl';

export type LinkMenuItemSpec = {
  id: string;
  label: string;
  linkOnly?: boolean;
};

/**
 * Returns true when `url` is a non-empty, non-whitespace link target. Scheme
 * restrictions belong to link opening (`openUrl` / host routing), whereas
 * copying a link only writes plain text to the clipboard.
 */
export function isCopyableLinkUrl(url: string | null | undefined): url is string {
  return typeof url === 'string' && url.trim().length > 0;
}

function diskLink(host: Host, url: string | null | undefined, os?: string) {
  if (!isCopyableLinkUrl(url)) return;
  try {
    const link = host.markdownLink(url);
    if (link.kind !== 'disk') return;
    const path = Buffer.from(link.pathBytes, 'base64').toString('utf8');
    const directory = /(?:^|[\\/])\.{1,2}$|[\\/]$/.test(path) || isMacOsAppBundlePath(path, os);
    return { pathBytes: link.pathBytes, directory };
  } catch {
    // The native parser rejects unsupported schemes and non-local file authorities.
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
  const link = diskLink(host, url, os);
  if (!link) return {};
  const { pathBytes, directory } = link;
  const resolve = () => host.query('agent', 'resolveFileLink', { sessionId, pathBytes });
  const open = host.openWorkspaceFile;
  return {
    reveal: async () => host.revealWorkspaceFile(sessionId, await resolve()),
    openInDefaultApp: !directory && open ? async () => open(sessionId, await resolve()) : undefined,
  };
}

// NSH shares one context menu across all links in a TextView and reports the URL only on selection.
export function markdownFileMenu(
  host: Host,
  markdown: string | null | undefined,
  parse: (text: string) => TextViewDocument,
  os?: string,
): 'none' | 'reveal' | 'openAndReveal' {
  if (!markdown || !/\][(:]|<(?:file:\/\/|a\s)/i.test(markdown)) return 'none';
  let hasDisk = false;
  let hasOther = false;
  let canOpen = Boolean(host.openWorkspaceFile);
  visitDocumentLinks(parse(markdown), (node) => {
    if (hasOther || node.type !== 'link' || !isCopyableLinkUrl(node.url)) return;
    const link = diskLink(host, node.url, os);
    if (!link) {
      hasOther = true;
      return;
    }
    hasDisk = true;
    if (link.directory) canOpen = false;
  });
  if (hasOther || !hasDisk) return 'none';
  return canOpen ? 'openAndReveal' : 'reveal';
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
    for (const { id, label } of options.fileItems ?? []) items.push({ id, label, linkOnly: true });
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
