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

import type {
  AgentAttachmentImageRead,
  AgentToolImageRead,
  QuoteRef,
  WorkspacePath,
} from './generated/runtime.js';
import type { ComposerDropBounds } from './composer-view.js';
import type { StageActiveContext } from './stage.js';
import { defineUiViewContract } from './workbench.js';

export interface WorkspaceFocusTarget {
  focus(): void;
}

export interface WorkspaceGalleryImage {
  readonly id?: string;
  readonly uri?: string;
  readonly version?: string;
  readonly title: string;
  readonly width?: number;
  readonly height?: number;
}

export interface WorkspaceImageGallerySession {
  readonly start: string;
  readonly images: () => readonly WorkspaceGalleryImage[];
  release(): void;
}

export interface WorkspaceImagePreview {
  readonly source:
    | { kind: 'tool-image'; read: AgentToolImageRead }
    | { kind: 'attachment-image'; read: AgentAttachmentImageRead };
  readonly uri: string;
  readonly width: number;
  readonly height: number;
  readonly title?: string;
  restoreFocus?(): boolean;
  resolveGallery?(): WorkspaceImageGallerySession | null;
}

export interface WorkspaceAttachmentPreview {
  readonly sessionId: string;
  readonly source: AgentAttachmentImageRead['source'];
  readonly name: string;
  restoreFocus?(): boolean;
}

export interface WorkspaceResolvedFileTarget {
  readonly sessionId: string;
  readonly path:
    | WorkspacePath
    | { readonly absolute: string }
    | { readonly attachment: AgentAttachmentImageRead['source'] };
  readonly title?: string;
  readonly line?: number;
  readonly endLine?: number;
  readonly column?: number;
  readonly sourceSessionId?: string;
}

/** Session actions address the workspace owner's resources without retaining its models. */
export interface WorkspacePullRequestTarget {
  readonly sessionId: string;
  readonly repo?: { readonly host: string; readonly owner: string; readonly repo: string };
  readonly number: number;
  readonly title?: string;
}

export interface WorkspaceSourceItem {
  readonly id: string;
  readonly title: string;
  readonly detail?: string;
  readonly kind: 'file' | 'diff' | 'pr' | 'image';
  select(): void;
}

export interface WorkspaceActions {
  openFiles(target: { sessionId: string }): void;
  toggleFiles?(target: { sessionId: string }): void;
  openChanges?(target: { sessionId: string; worktreePath?: string | null }): void;
  toggleStage?(target: { sessionId: string }): void;
  openLaunchpad?(target: { sessionId: string }): void;
  openPullRequest?(target: WorkspacePullRequestTarget): void;
  activeWorktree?(sessionId: string): string | null;
  selectWorktree?(target: { sessionId: string; worktreePath: string | null }): void;
  sources?(sessionId: string): readonly WorkspaceSourceItem[];
  openAgentTerminal(
    target: { sessionId: string; ref: string },
    restoreFocus: () => boolean,
  ): Promise<void>;
  openImage(image: WorkspaceImagePreview, focus?: boolean): void;
  openAttachment?(attachment: WorkspaceAttachmentPreview, focus?: boolean): void;
  openLink(
    sessionId: string,
    target: string,
    restoreFocus: () => boolean,
    sourceSessionId?: string,
  ): Promise<void>;
  openResolvedFile?(
    target: WorkspaceResolvedFileTarget,
    restoreFocus?: () => boolean,
    focus?: boolean,
  ): void;
  attachOpener(sessionId: string, node: WorkspaceFocusTarget): void;
}

export interface SelectionConversation {
  readonly sessionId: string;
  dismiss(): void;
}

export interface WorkspaceViewHandle extends WorkspaceActions {
  shown(): boolean;
  filesOpen?(sessionId: string): boolean;
  fullscreen?(): boolean;
  stageSessionId?(): string | null;
  selectionConversation?(): SelectionConversation | null;
  confirmLeaveSession?(sessionId: string, current?: () => boolean): Promise<boolean>;
  editingSelection?(): boolean;
  setFullscreen?(value: boolean): void;
  hide(): void;
  close(): void;
  focused(): boolean;
  modalSuppressed(): boolean;
  activeContext?(sessionId?: string): StageActiveContext | null;
}

export type SelectionAskMode = 'send' | 'draft' | 'roomDraft' | 'needsModel' | 'unavailable';

export interface WorkspaceFileDropTarget {
  measure(): Promise<ComposerDropBounds | null>;
  insert(path: WorkspacePath): void;
}

export interface WorkspaceViewInput {
  readonly stagePanel?: {
    hidden(): boolean;
    reveal(): void;
    close(): void;
    run(action: () => void): void;
  };
  fileDropTarget?(sessionId: string): WorkspaceFileDropTarget | null;
  selectionAskMode?(sessionId: string): SelectionAskMode;
  /** Mounted conversation identities; each resource request carries its own source. */
  sessions(): readonly string[];
  blocked(): boolean;
  directory(sessionId: string): string | undefined;
  /** Active Baka session ID on the current Host, used to back root-scoped human-only Quick terminal. */
  bakaSession?(): string | null;
  /** When true for a session (e.g. Baka), hide workspace/files/changes/terminals tools in StageLaunchpad. */
  hideWorkspaceTools?(sessionId: string): boolean;
  prompt?(
    sessionId: string,
    input: { text?: string; quotes?: QuoteRef[]; mode: 'insert' | 'send' },
  ): boolean;
  readonly surface: 'pane' | 'overlays';
  readonly docked: boolean;
  readonly sidebarDocked?: boolean;
  report(reason: unknown): void;
  attach(handle: WorkspaceViewHandle): void;
}

export const workspaceViewContract =
  defineUiViewContract<WorkspaceViewInput>('maka.workspace.preview');
