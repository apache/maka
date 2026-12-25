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

export type DesktopRestartMenuItem = {
  readonly label: string;
  readonly disabled?: boolean;
  readonly onSelect?: () => void;
};

export function canRestartFromParams(params: unknown): boolean {
  return Boolean(
    params &&
      typeof params === 'object' &&
      (params as { canRestart?: unknown }).canRestart === true,
  );
}

export function buildRestartMenuItem(options: {
  readonly canRestart: boolean;
  readonly installing: boolean;
  readonly label: string;
  readonly onRestart: () => void;
}): DesktopRestartMenuItem | false {
  if (!options.canRestart) return false;
  if (options.installing) {
    return { label: options.label, disabled: true };
  }
  return {
    label: options.label,
    onSelect: options.onRestart,
  };
}

export function buildDockMenuItems(options: {
  readonly canRestart: boolean;
  readonly installing: boolean;
  readonly restartLabel: string;
  readonly onRestart: () => void;
}): DesktopRestartMenuItem[] | null {
  const restart = buildRestartMenuItem({
    canRestart: options.canRestart,
    installing: options.installing,
    label: options.restartLabel,
    onRestart: options.onRestart,
  });
  return restart ? [restart] : null;
}

export function buildAppAndFileMenuSections<TItem>(options: {
  readonly mac: boolean;
  readonly appLabel: string;
  readonly fileLabel: string;
  readonly newConversationLabel: string;
  readonly chooseWorkspaceLabel: string;
  readonly browseSessionsLabel: string;
  readonly settings: TItem;
  readonly update: TItem | false;
  readonly restart: TItem | false;
  readonly quit: TItem;
  readonly onNewConversation: () => void;
  readonly onChooseWorkspace: () => void;
  readonly onBrowseSessions: () => void;
}): readonly (
  | false
  | {
      readonly label: string;
      readonly submenu: readonly (
        | TItem
        | false
        | { readonly type: 'separator' }
        | { readonly role: 'about' | 'hide' | 'hideOthers' | 'showAll' | 'quit' | 'close' }
        | { readonly label: string; readonly shortcut?: string; readonly onSelect: () => void }
      )[];
    }
)[] {
  const { mac } = options;
  return [
    mac && {
      label: options.appLabel,
      submenu: [
        { role: 'about' },
        options.update,
        { type: 'separator' },
        options.settings,
        { type: 'separator' },
        { role: 'hide' },
        { role: 'hideOthers' },
        { role: 'showAll' },
        { type: 'separator' },
        options.restart,
        { role: 'quit' },
      ],
    },
    {
      label: options.fileLabel,
      submenu: [
        {
          label: options.newConversationLabel,
          shortcut: 'mod+n',
          onSelect: options.onNewConversation,
        },
        { label: options.chooseWorkspaceLabel, onSelect: options.onChooseWorkspace },
        { label: options.browseSessionsLabel, onSelect: options.onBrowseSessions },
        { type: 'separator' },
        { role: 'close' },
        !mac && options.settings,
        !mac && options.update,
        !mac && { type: 'separator' },
        !mac && options.restart,
        !mac && options.quit,
      ],
    },
  ];
}
