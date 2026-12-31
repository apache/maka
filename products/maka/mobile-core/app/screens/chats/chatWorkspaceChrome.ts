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
  const path = input.workspacePath;
  const separator = path && /^(?:[A-Za-z]:[\\/]|\\\\)/.test(path) ? /[\\/]/ : '/';
  const workspace = path?.split(separator).filter(Boolean).pop() || input.labels.defaultWorkspace;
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
