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

export interface ConversationHeaderWorkspaceInput<Files, FilesOpener, Stage> {
  isBakaHeader: boolean;
  isTerminal: boolean;
  empty: boolean;
  workspace: string;
  files: Files | undefined;
  filesOpener: FilesOpener | undefined;
  stage: Stage | undefined;
}

export function resolveConversationHeaderWorkspace<Files, FilesOpener, Stage>(
  input: ConversationHeaderWorkspaceInput<Files, FilesOpener, Stage>,
): {
  workspace: string | undefined;
  files: Files | undefined;
  filesOpener: FilesOpener | undefined;
  stage: Stage | undefined;
} {
  if (input.isBakaHeader) {
    return {
      workspace: undefined,
      files: undefined,
      filesOpener: undefined,
      stage: input.isTerminal ? undefined : input.stage,
    };
  }
  return {
    workspace: input.workspace,
    files: input.files,
    filesOpener: input.filesOpener,
    stage: input.isTerminal || input.empty ? undefined : input.stage,
  };
}

export function resolveSessionWorkspaceCommands(input: {
  isBakaSession: boolean;
  hasHandle: boolean;
  hasWorkspace: boolean;
  workspaceUnavailable: boolean;
}): {
  hideComposerWorkspace: boolean;
  showWorkspaceUnavailableBanner: boolean;
  allowWorkspaceCommand: boolean;
  allowFilesCommand: boolean;
} {
  return {
    hideComposerWorkspace: input.isBakaSession,
    showWorkspaceUnavailableBanner: !input.isBakaSession && input.workspaceUnavailable,
    allowWorkspaceCommand: !input.isBakaSession,
    allowFilesCommand: !input.isBakaSession && input.hasHandle && input.hasWorkspace,
  };
}

export function shouldShowCurrentWorkspaceScope(
  selectedSessionId: string | null,
  bakaSelected: boolean,
): boolean {
  return Boolean(selectedSessionId) && !bakaSelected;
}
