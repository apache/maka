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

export function buildTextViewLinkMenuItems(options: {
  canOpen?: boolean;
  openLabel: string;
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

/**
 * Stateful session for a TextView's link context menu. Latches the live text
 * selection at menu-open time (`items()`) so clearing or updating selection
 * while the native popup is open never drops "Copy selection".
 */
export function createLinkContextMenuSession(deps: {
  canOpen?: boolean;
  openLabel: () => string;
  copyLabel: () => string;
  copySelectionLabel?: () => string;
  readSelection?: () => string | null;
  writeText: (text: string) => Promise<void>;
  onLinkCopied: () => void;
  onError: (reason: unknown) => void;
}) {
  let latchedSelection: string | null = null;
  return {
    items(): LinkMenuItemSpec[] {
      const passage = deps.readSelection?.() ?? null;
      latchedSelection = passage;
      return buildTextViewLinkMenuItems({
        canOpen: deps.canOpen,
        openLabel: deps.openLabel(),
        copyLabel: deps.copyLabel(),
        hasSelection: passage !== null,
        copySelectionLabel: deps.copySelectionLabel?.(),
      });
    },
    onSelect(event: { id: string; url?: string }): void {
      const passage = latchedSelection ?? deps.readSelection?.() ?? null;
      latchedSelection = null;
      if (event.id === COPY_LINK_URL_MENU_ID) {
        void performCopyLink(event.url, {
          writeText: deps.writeText,
          onCopied: deps.onLinkCopied,
          onError: deps.onError,
        });
        return;
      }
      if (event.id === 'copySelection' && passage) {
        void deps.writeText(passage).catch(deps.onError);
      }
    },
    clear(): void {
      latchedSelection = null;
    },
  };
}
