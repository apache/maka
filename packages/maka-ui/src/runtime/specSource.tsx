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

import { context, type Context, type JSX } from 'nsh';
import { resolveSharedContextSlot } from './contract.ts';

export type SpecSourceFileTarget = {
  readonly path: string;
  readonly line?: number;
  readonly endLine?: number;
  readonly column?: number;
  readonly title?: string;
  readonly sessionId?: string;
};

export type SpecSourceDiffTarget = {
  readonly path: string;
  readonly line?: number;
  readonly endLine?: number;
  readonly side?: 'old' | 'new';
  readonly sessionId?: string;
};

export type SpecSourceActions<Element = JSX.Element> = {
  openFile?(target: SpecSourceFileTarget): boolean | void | Promise<boolean | void>;
  openDiff?(target: SpecSourceDiffTarget): boolean | void | Promise<boolean | void>;
  openBesideSession?(sessionId: string): boolean | void | Promise<boolean | void>;
  openOverlay?(render: (close: () => void) => Element): () => void;
  openLink?(target: string, restoreFocus: () => boolean): Promise<void>;
};

const MAKA_UI_SPEC_SOURCE_CONTEXTS_KEY = Symbol.for('maka.ui.specSourceActionsContexts');

type SpecSourceCtx = Context<(() => SpecSourceActions<JSX.Element> | null) | null>;

function getSharedSpecSourceContext(): SpecSourceCtx {
  return resolveSharedContextSlot(
    globalThis as unknown as Record<symbol, unknown>,
    MAKA_UI_SPEC_SOURCE_CONTEXTS_KEY,
    context,
    () => context<(() => SpecSourceActions<JSX.Element> | null) | null>(null),
  );
}

/**
 * Provides in-place SpecView provenance navigation handlers (Stage file/diff, beside session,
 * tool overlay) across plugin and workbench boundaries without private workbench imports.
 */
export function SpecSourceActionsProvider(props: {
  value: () => SpecSourceActions<JSX.Element> | null;
  children?: JSX.Element;
}): JSX.Element {
  const Ctx = getSharedSpecSourceContext();
  return <Ctx.Provider value={props.value}>{props.children}</Ctx.Provider>;
}

/**
 * Captures the active SpecSourceActions accessor synchronously during component setup so
 * returned getters remain valid inside async or event-handler callbacks outside the render owner.
 */
export function useSpecSourceActions(): () => SpecSourceActions<JSX.Element> | null {
  const getter = getSharedSpecSourceContext()();
  return () => getter?.() ?? null;
}
