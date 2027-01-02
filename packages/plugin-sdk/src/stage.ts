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

import type { QuoteRef, UiTarget, WorkspacePath } from './generated/runtime.js';
import type { UiContext, UiHost, UiRuntime } from './workbench.js';

export interface StageOpenOptions {
  readonly tabKey?: string;
  readonly params?: unknown;
  readonly sessionId?: string | null;
}

export interface StageRoute {
  readonly target: UiTarget;
  readonly tabKey: string;
  readonly params?: unknown;
}

/** Standard params passed when a Stage plugin claims a workspace file extension via `extensions`. */
export interface StageFileRouteParams {
  readonly kind: 'file';
  readonly fileTarget: unknown;
}

export interface StageTabMeta {
  readonly title: string;
  readonly workspaceFile?: { readonly sessionId: string; readonly path: WorkspacePath };
  readonly icon?: string;
  readonly dirty?: boolean;
  readonly badge?: string;
}

/** Lightweight pointer exposed by the active Stage tab so the Session Agent knows what is open without dumping full content. */
export interface StageActiveContext {
  readonly kind: string;
  readonly id: string;
  readonly title: string;
  readonly scope?: string;
  readonly revision?: string | number;
  readonly uri?: string;
  readonly selection?: string;
}

export interface StageSearchItem {
  readonly id: string;
  readonly title: string;
  readonly detail?: string;
  readonly icon?: string;
  readonly route: StageRoute;
}

export interface StagePromptFile {
  readonly name: string;
  readonly mime: string;
  readonly data: Uint8Array;
}

export interface StageFileSourceRef {
  readonly path: string;
  readonly line?: number;
  readonly endLine?: number;
  readonly column?: number;
  readonly title?: string;
  readonly sessionId?: string;
}

export interface StageDiffSourceRef {
  readonly path: string;
  readonly line?: number;
  readonly endLine?: number;
  readonly side?: 'old' | 'new';
  readonly title?: string;
  readonly sessionId?: string;
}

export interface StageHandle<Element = unknown> {
  setTabMeta(meta: StageTabMeta): void;
  open(target: StageRoute | string): boolean;
  openRawFile?(fileTarget: unknown): boolean;
  openFile?(target: StageFileSourceRef): boolean;
  openDiff?(target: StageDiffSourceRef): boolean;
  openBesideSession?(sessionId: string): boolean;
  close(): void;
  prompt(input: {
    text?: string;
    quotes?: QuoteRef[];
    files?: readonly StagePromptFile[];
    mode: 'insert' | 'send';
  }): boolean;
  openOverlay(render: (close: () => void) => Element): () => void;
  publishActiveContext(ctx: StageActiveContext | null): void;
}

export interface StageViewProps<Params = unknown, Element = unknown> {
  readonly context: UiContext<UiHost, Element>;
  readonly runtime: UiRuntime<Element>;
  readonly sessionId: string | null;
  readonly workspaceDirectory: () => string | undefined;
  readonly workspaceAvailable?: () => boolean;
  readonly tabKey: string;
  readonly params: () => Params;
  readonly active: () => boolean;
  readonly docked: () => boolean;
  readonly fullscreen: () => boolean;
  readonly stage: StageHandle<Element>;
}

export interface StageSearchContext {
  readonly sessionId: string | null;
  readonly workspaceDirectory?: string;
  readonly workspaceAvailable?: boolean;
}

export interface UiStageImplementation<Params = unknown, Element = unknown> {
  readonly kind: 'stage';
  render(props: StageViewProps<Params, Element>): Element;
  search?(query: string, ctx: StageSearchContext): Promise<readonly StageSearchItem[]>;
}
