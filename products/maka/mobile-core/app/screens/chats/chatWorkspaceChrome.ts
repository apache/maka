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

import type { MenuButtonItem } from 'nsh/base';
import type { MenuItem } from 'nsh/desktop';
import { workspaceLeaf } from '../../state/filePath.ts';

export interface ChatSubtitleInput {
  forking: boolean;
  pendingMainTitle?: string;
  mainChatTitle?: string;
  side: boolean;
  isBaka: boolean;
  manualLabel?: string;
  hostName: string;
  workspacePath?: string;
  multiHost: boolean;
  labels: {
    creatingFork: string;
    sideQuestion: string;
    sideQuestionWithTitle: (title: string) => string;
    defaultWorkspace: string;
  };
}

export function resolveChatSubtitleLine(input: ChatSubtitleInput): string {
  if (input.forking) return input.labels.creatingFork;
  if (input.pendingMainTitle !== undefined) return input.pendingMainTitle;
  if (input.mainChatTitle !== undefined)
    return input.labels.sideQuestionWithTitle(input.mainChatTitle);
  if (input.side) return input.labels.sideQuestion;
  if (input.isBaka) return input.multiHost ? input.hostName : '';
  const workspace = workspaceLeaf(input.workspacePath) || input.labels.defaultWorkspace;
  return [input.manualLabel, input.multiHost ? input.hostName : '', workspace]
    .filter(Boolean)
    .join(' · ');
}

export function isActiveBakaOutboxHead(
  head: { readonly sessionId?: string | null },
  sessionId: string,
): boolean {
  return head.sessionId === sessionId;
}

export function showChatFilesEntry(input: { isRoom: boolean; isBaka: boolean }): {
  headerButton: boolean;
  menuItem: boolean;
  composerCommand: boolean;
  keyboardAccessory: boolean;
} {
  return {
    headerButton: !input.isRoom && !input.isBaka,
    menuItem: !input.isBaka,
    composerCommand: !input.isBaka,
    keyboardAccessory: !input.isBaka,
  };
}

export function contextPinFolded(
  id: string | undefined,
  readingFolded: boolean,
  availableWidth: number,
  scale: number,
) {
  return id === 'baka-work' ? availableWidth >= 320 * scale : readingFolded;
}

export function chatHeaderMenu(
  actions: readonly MenuButtonItem[],
  scope: 'agent' | 'baka' | 'room',
  primaryKey: string | undefined,
  select: (id: string) => void,
  tr: (key: 'Manage conversation' | 'View') => string,
): MenuItem[] {
  const quick: MenuItem[] = [];
  const work: MenuItem[] = [];
  const conversation: MenuItem[] = [];
  const view: MenuItem[] = [];
  const stop: MenuItem[] = [];
  for (const action of actions) {
    const { id, label, icon } = action;
    if (id === 'files' && primaryKey === 'files') continue;
    const item = {
      label,
      symbol: icon ?? undefined,
      disabled: action.disabled,
      checked: action.checked ?? undefined,
      destructive: action.destructive,
      onSelect: () => select(id),
    };
    const [kind] = id.split(':', 1);
    if (kind === 'stop') stop.push(item);
    else if (['new-chat', 'search', 'select-messages', 'files', 'bring-main'].includes(kind))
      quick.push(item);
    else if (
      (kind === 'automations' && scope === 'agent') ||
      ['baka-work', 'room-spaces', 'invite-room', 'pending', 'queue'].includes(kind)
    )
      work.push(item);
    else if (
      [
        'preview',
        'hide',
        'turns',
        'sides',
        'thinking',
        'usage',
        'message-details',
        'refresh',
      ].includes(kind)
    )
      view.push(item);
    else conversation.push(item);
  }
  const nested = (items: MenuItem[], label: string, symbol: string) =>
    items.length > 1 ? [{ label, symbol, submenu: items }] : items;
  const more = [
    ...nested(conversation, tr('Manage conversation'), 'bubble.left.and.bubble.right'),
    ...nested(view, tr('View'), 'slider.horizontal.3'),
  ];
  return [quick, work, more, stop].flatMap((submenu) =>
    submenu.length ? [{ label: '', inline: true, submenu }] : [],
  );
}
