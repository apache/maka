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

import { cleanup, Text, type JSX, type Point, type StyleProp, type ViewStyle } from 'nsh';
import { MenuItem } from 'nsh/base';
import { Menu, type MenuItem as NativeMenuItem } from 'nsh/desktop';
import {
  buildTextViewLinkMenuItems,
  COPY_LINK_URL_MENU_ID,
  createLinkContextMenuSession,
  isCopyableLinkUrl,
  performCopyLink,
  type LinkMenuItemSpec,
} from './linkContextMenuLogic';
import { tr } from './locale';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import type { MessageSelection } from './messageSelection';
import { toast } from './toastStore';
import { C, captionTextStyle, floatingStyle, menuRowHoverStyle, menuRowStyle } from './ui';
import { ContextMenu } from './Workbench';

export { isCopyableLinkUrl, type LinkMenuItemSpec };

export function notifyLinkCopied(): void {
  toast.show({
    id: 'link.copy',
    tone: 'info',
    message: tr('Link copied'),
  });
}

export function copyLinkToClipboard(
  url: string | null | undefined,
  options?: { onError?: (reason: unknown) => void },
): Promise<boolean> {
  return performCopyLink(url, {
    writeText: writeClipboardText,
    onCopied: notifyLinkCopied,
    onError: (reason) => {
      if (options?.onError) options.onError(reason);
      else reportClipboardError(reason);
    },
  });
}

export function textViewLinkContextMenu(options?: {
  canOpen?: boolean;
  selection?: MessageSelection;
}): LinkMenuItemSpec[] {
  const hasSelection = options?.selection ? options.selection.current() !== null : false;
  return buildTextViewLinkMenuItems({
    canOpen: options?.canOpen,
    openLabel: tr('Open link'),
    copyLabel: tr('Copy link'),
    hasSelection,
    copySelectionLabel: tr('Copy selection'),
  });
}

export function handleTextViewLinkContextMenuSelect(
  event: { id: string; url?: string },
  options?: {
    selection?: MessageSelection;
    onError?: (reason: unknown) => void;
  },
): void {
  if (event.id === COPY_LINK_URL_MENU_ID) {
    void copyLinkToClipboard(event.url, { onError: options?.onError });
    return;
  }
  if (event.id === 'copySelection') {
    const passage = options?.selection?.current();
    if (!passage) return;
    void writeClipboardText(passage).catch((reason) =>
      options?.onError ? options.onError(reason) : reportClipboardError(reason),
    );
  }
}

/**
 * Selection-latching TextView link context menu helper. Captures the live
 * selection when the native menu opens so selection clears or message updates
 * while the menu is open cannot cause "Copy selection" to silently no-op.
 */
export function createTextViewLinkContextMenu(options?: {
  canOpen?: boolean;
  selection?: MessageSelection;
  onError?: (reason: unknown) => void;
}) {
  const session = createLinkContextMenuSession({
    canOpen: options?.canOpen,
    openLabel: () => tr('Open link'),
    copyLabel: () => tr('Copy link'),
    copySelectionLabel: () => tr('Copy selection'),
    readSelection: options?.selection ? () => options.selection!.current() : undefined,
    writeText: writeClipboardText,
    onLinkCopied: notifyLinkCopied,
    onError: (reason) => {
      if (options?.onError) options.onError(reason);
      else reportClipboardError(reason);
    },
  });
  cleanup(session.clear);
  return session;
}

export function openInlineLinkContextMenu(
  at: Point,
  options: {
    url: string;
    onOpen?: () => void;
    selection?: MessageSelection;
    onError?: (reason: unknown) => void;
  },
): void {
  if (!isCopyableLinkUrl(options.url)) return;
  const items: NativeMenuItem[] = [];
  const passage = options.selection?.current();
  if (passage) {
    items.push({
      label: tr('Copy selection'),
      onSelect: () => {
        void writeClipboardText(passage).catch((reason) =>
          options.onError ? options.onError(reason) : reportClipboardError(reason),
        );
      },
    });
  }
  if (options.onOpen) {
    items.push({
      label: tr('Open link'),
      onSelect: options.onOpen,
    });
  }
  items.push({
    label: tr('Copy link'),
    onSelect: () => {
      void copyLinkToClipboard(options.url, { onError: options.onError });
    },
  });
  void Menu.popup(items, at);
}

/**
 * Right-click menu for non-TextView clickable links (citation chips, source
 * lists, spec links, inspector links). Disables itself when the URL is empty.
 */
export function LinkContextMenu(props: {
  url(): string | null | undefined;
  onOpen?(): void;
  onError?(reason: unknown): void;
  style?: StyleProp<ViewStyle>;
  trigger: JSX.Element;
}) {
  return (
    <ContextMenu
      offset={4}
      margin={8}
      style={props.style}
      popupStyle={floatingStyle()}
      disabled={!isCopyableLinkUrl(props.url())}
      trigger={props.trigger}
    >
      <If when={Boolean(props.onOpen)}>
        <MenuItem
          accessibilityLabel={tr('Open link')}
          onSelect={() => {
            if (isCopyableLinkUrl(props.url())) props.onOpen?.();
          }}
          style={{ ...menuRowStyle(), minWidth: 160 }}
          hoverStyle={menuRowHoverStyle()}
          focusStyle={menuRowHoverStyle()}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Open link')}</Text>
        </MenuItem>
      </If>
      <MenuItem
        accessibilityLabel={tr('Copy link')}
        onSelect={() => {
          void copyLinkToClipboard(props.url(), { onError: props.onError });
        }}
        style={{ ...menuRowStyle(), minWidth: 160 }}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
      >
        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Copy link')}</Text>
      </MenuItem>
    </ContextMenu>
  );
}
