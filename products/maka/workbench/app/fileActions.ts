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

import type { TreeEntry } from 'nsh/base';
import type { Host } from './host';
import { pathBasename } from './pathUtils.ts';
import type { FileReadPath } from './workspaceFileState';

export type FileActions = {
  reveal?: () => Promise<void>;
  openInDefaultApp?: () => Promise<void>;
};

export type ImageActions = FileActions & {
  copyImage?: () => Promise<void>;
};

function currentOs(): string | undefined {
  const platform = (globalThis as { process?: { platform?: string } }).process?.platform;
  if (platform === 'darwin') return 'macos';
  if (platform === 'win32') return 'windows';
  return platform;
}

export function isMacOsAppBundlePath(path: string, os = currentOs()): boolean {
  if (os !== 'macos') return false;
  const trimmed = path.replace(/[\\/]+$/, '');
  return /(?:^|[\\/])[^\\/]+\.app$/i.test(trimmed);
}

export function externalBasename(absolute: string): string {
  return pathBasename(absolute);
}

export function localDesktop(host: Host, idiom: string) {
  return idiom === 'desktop' && host.localFolderPicker;
}

export function diskFileActions(
  host: Host,
  idiom: string,
  sessionId: string,
  path: FileReadPath,
  target: 'file' | 'directory' | { imageVersion: string } = 'file',
): ImageActions {
  if (!sessionId || !localDesktop(host, idiom) || 'attachment' in path) return {};
  const open = host.openWorkspaceFile;
  const copy = host.copyWorkspaceImage;
  const version = typeof target === 'object' && target.imageVersion;
  return {
    reveal: () => host.revealWorkspaceFile(sessionId, path),
    openInDefaultApp: target !== 'directory' && open ? () => open(sessionId, path) : undefined,
    copyImage: version && copy ? () => copy(sessionId, path, version) : undefined,
  };
}

export function treeFileActions(
  host: Host,
  idiom: string,
  activeSession: () => string | null,
  entry: TreeEntry,
): FileActions {
  const sessionId = activeSession();
  if (!sessionId || entry.disabled || entry.id.startsWith('more:')) return {};
  const bytesBase64 = entry.folder ? entry.id.replace(/^dir:/, '') : entry.id;
  const actions = diskFileActions(
    host,
    idiom,
    sessionId,
    { bytesBase64 },
    entry.folder ? 'directory' : 'file',
  );
  for (const key of ['reveal', 'openInDefaultApp'] as const) {
    const action = actions[key];
    if (action)
      actions[key] = async () => {
        if (activeSession() === sessionId) await action();
      };
  }
  return actions;
}
