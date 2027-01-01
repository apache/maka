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

import {
  effect,
  platform,
  signal,
  split,
  Text,
  untracked,
  type JSX,
  type Point,
  type StyleProp,
  type ViewStyle,
} from 'nsh';
import { MenuItem, TextView } from 'nsh/base';
import { FileMenuItems, revealLabel, runFileAction } from './FileActionMenu';
import { useOptionalHost } from './host';
import { Menu, type MenuItem as NativeMenuItem } from 'nsh/desktop';
import {
  buildTextViewLinkMenuItems,
  COPY_LINK_URL_MENU_ID,
  linkFileActions,
  textViewDiskFileMenuItems,
  isCopyableLinkUrl,
  performCopyLink,
  type LinkMenuItemSpec,
} from './linkContextMenuLogic';
import { tr } from './locale';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import type { MessageSelection } from './messageSelection';
import { toast } from './toastStore';
import {
  resolveFloatingSurfaceStyle,
  resolveMenuRowStyle,
  resolveSecondaryTextStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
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
  fileItems?: LinkMenuItemSpec[];
  selection?: MessageSelection;
}): LinkMenuItemSpec[] {
  const hasSelection = options?.selection ? options.selection.current() !== null : false;
  return buildTextViewLinkMenuItems({
    canOpen: options?.canOpen,
    fileItems: options?.fileItems,
    openLabel: tr('Open link'),
    copyLabel: tr('Copy link'),
    hasSelection,
    copySelectionLabel: tr('Copy selection'),
  });
}

export function handleTextViewLinkContextMenuSelect(
  event: { id: string; url?: string | null },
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

export function MessageTextView(
  props: Parameters<typeof TextView>[0] & {
    sessionId?: string;
    selection?: MessageSelection;
    streaming?: boolean;
    canOpen?: boolean;
  },
) {
  const host = useOptionalHost();
  const [own, rest] = split(props, ['sessionId', 'selection', 'streaming', 'canOpen']);
  const menu = () =>
    textViewLinkContextMenu({
      canOpen: own.canOpen,
      selection: own.selection,
      fileItems: textViewDiskFileMenuItems({
        host,
        idiom: platform.idiom,
        sessionId: own.sessionId,
        canOpen: own.canOpen,
        streaming: own.streaming,
        openInDefaultAppLabel: tr('Open in default app'),
        revealLabel: revealLabel(),
      }),
    });
  const select = (event: { id: string; url?: string | null }) => {
    if (event.id === 'reveal' || event.id === 'openInDefaultApp') {
      if (own.canOpen === false || own.streaming) return;
      const action = linkFileActions(host, platform.idiom, own.sessionId, event.url, platform.os)[
        event.id
      ];
      if (action) void runFileAction(event.id, action);
      return;
    }
    handleTextViewLinkContextMenuSelect(event, { selection: own.selection });
  };
  return <TextView {...rest} contextMenu={menu()} onContextMenuSelect={select} />;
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
  openUrl?(): string | null | undefined;
  targetKey?(): string | null | undefined;
  sessionId?: string;
  onOpen?(): void;
  onJump?(): void;
  onError?(reason: unknown): void;
  style?: StyleProp<ViewStyle>;
  trigger: JSX.Element;
}) {
  const host = useOptionalHost();
  const theme = () => useResolvedTheme();
  const hoverStyle = () => ({ backgroundColor: theme().surfaces.floating.states.hover });
  const itemTextStyle = () => ({
    ...resolveSecondaryTextStyle(theme()),
    color: theme().surfaces.floating.foregrounds.text,
  });
  const open = signal(false);
  const itemsMounted = signal(false);
  const hasTarget = () => (props.targetKey ? props.targetKey() != null : true);
  const isDisabled = () =>
    !hasTarget() || (!isCopyableLinkUrl(props.url()) && !props.onOpen && !props.onJump);
  const targetIdentity = () =>
    props.targetKey ? props.targetKey() : (props.openUrl?.() ?? props.url());
  let openedIdentity: string | null | undefined = undefined;
  effect(() => {
    if (!open()) return;
    const currentIdentity = targetIdentity();
    if (isDisabled() || currentIdentity !== openedIdentity) {
      open.set(false);
      itemsMounted.set(false);
    }
  });
  return (
    <ContextMenu
      offset={4}
      margin={8}
      style={props.style}
      popupStyle={resolveFloatingSurfaceStyle(theme())}
      open={open()}
      onOpenChange={(event) => {
        if (event.open) {
          openedIdentity = untracked(targetIdentity);
          itemsMounted.set(true);
        }
        open.set(event.open);
      }}
      onClose={() => {
        if (!open()) itemsMounted.set(false);
      }}
      disabled={isDisabled()}
      trigger={props.trigger}
    >
      <If when={itemsMounted()}>
        <If when={Boolean(props.onOpen)}>
          <MenuItem
            accessibilityLabel={tr('Open link')}
            onSelect={() => {
              props.onOpen?.();
            }}
            style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
            hoverStyle={hoverStyle()}
            focusStyle={hoverStyle()}
          >
            <Text style={itemTextStyle()}>{tr('Open link')}</Text>
          </MenuItem>
        </If>
        <If when={Boolean(props.onOpen) && Boolean(props.sessionId)}>
          <FileMenuItems
            actions={linkFileActions(
              host,
              platform.idiom,
              props.sessionId,
              props.openUrl ? props.openUrl() : props.url(),
              platform.os,
            )}
          />
        </If>
        <If when={isCopyableLinkUrl(props.url())}>
          <MenuItem
            accessibilityLabel={tr('Copy link')}
            onSelect={() => {
              void copyLinkToClipboard(props.url(), { onError: props.onError });
            }}
            style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
            hoverStyle={hoverStyle()}
            focusStyle={hoverStyle()}
          >
            <Text style={itemTextStyle()}>{tr('Copy link')}</Text>
          </MenuItem>
        </If>
        <If when={Boolean(props.onJump)}>
          <MenuItem
            accessibilityLabel={tr('Jump to message')}
            onSelect={() => {
              props.onJump?.();
            }}
            style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
            hoverStyle={hoverStyle()}
            focusStyle={hoverStyle()}
          >
            <Text style={itemTextStyle()}>{tr('Jump to message')}</Text>
          </MenuItem>
        </If>
      </If>
    </ContextMenu>
  );
}
