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

const BLOCKED_LINK_SCHEMES = new Set(['javascript', 'vbscript', 'data']);

export const COPY_LINK_URL_MENU_ID = 'copyLinkUrl';

export type LinkMenuItemSpec = {
  id: string;
  label: string;
  linkOnly?: boolean;
};

/**
 * Returns true when `url` is a non-empty, actionable link destination safe to
 * expose in a link context menu. Rejects empty/whitespace strings and
 * executable/inline pseudo-protocols (`javascript:`, `vbscript:`, `data:`),
 * matching HTML URL parsing rules for leading/trailing ASCII control/whitespace
 * and embedded ASCII tab/CR/LF inside the scheme prefix.
 */
export function isCopyableLinkUrl(url: string | null | undefined): url is string {
  if (typeof url !== 'string') return false;
  const trimmed = url.replace(/^[\x00-\x20\x7f]+|[\x00-\x20\x7f]+$/g, '');
  if (!trimmed) return false;
  let scheme = '';
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i]!;
    if (ch === '\t' || ch === '\r' || ch === '\n') continue;
    if (ch === ':') {
      if (scheme && BLOCKED_LINK_SCHEMES.has(scheme.toLowerCase())) return false;
      break;
    }
    const isAlpha = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z');
    const isDigit = ch >= '0' && ch <= '9';
    if (
      (scheme.length === 0 && isAlpha) ||
      (scheme.length > 0 && (isAlpha || isDigit || ch === '+' || ch === '-' || ch === '.'))
    ) {
      scheme += ch;
    } else {
      break;
    }
  }
  return true;
}

export function buildTextViewLinkMenuItems(options: {
  canOpen?: boolean;
  openLabel: string;
  copyLabel: string;
  hasSelection?: boolean;
  copySelectionLabel?: string;
  nativeCopyLabel?: string;
}): LinkMenuItemSpec[] {
  const items: LinkMenuItemSpec[] = [];
  if (options.hasSelection && options.copySelectionLabel) {
    items.push({ id: 'copySelection', label: options.copySelectionLabel, linkOnly: true });
  } else if (options.nativeCopyLabel) {
    items.push({ id: 'copy', label: options.nativeCopyLabel, linkOnly: true });
  }
  if (options.canOpen !== false) {
    items.push({ id: 'openLink', label: options.openLabel });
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
