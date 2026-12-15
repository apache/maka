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

export interface QuickToolSurfaceHost {
  enabled(): boolean;
  opened(): boolean;
  conversing(): boolean;
  close(): Promise<boolean>;
  show(): void;
  clearSurface(): void;
  batch?(run: () => void): void;
}

export interface QuickToolSettingsHost<T> extends QuickToolSurfaceHost {
  hasPage(tool: T): boolean;
  setPage(tool: T): void;
}

/**
 * Transitions the launcher onto a quick tool surface, exiting any active
 * conversation first so its draft is saved before re-validating and opening.
 */
export function openQuickToolSurface(
  host: QuickToolSurfaceHost,
  canOpen: () => boolean,
  apply: () => void,
): boolean | Promise<boolean> {
  const ready = () => host.enabled() && canOpen();
  const commit = () => {
    if (!ready() || host.conversing()) return false;
    const run = () => {
      if (!host.opened()) host.show();
      else host.clearSurface();
      apply();
    };
    if (host.batch) host.batch(run);
    else run();
    return true;
  };
  if (!ready()) return false;
  if (host.conversing()) {
    return host.close().then(
      (closed) => (closed ? commit() : false),
      () => false,
    );
  }
  return commit();
}

/** Opens a quick tool's contributed settings inside the launcher, or no-ops if it has none. */
export function openQuickToolSettings<T>(
  tool: T,
  host: QuickToolSettingsHost<NoInfer<T>>,
): boolean | Promise<boolean> {
  return openQuickToolSurface(
    host,
    () => host.hasPage(tool),
    () => host.setPage(tool),
  );
}

export interface QuickPanelContributionLike {
  readonly id: string;
  readonly instance: { readonly path: readonly string[] };
  readonly declaration: { readonly kind: string; readonly contract?: string | undefined };
}

function samePath(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((segment, index) => segment === right[index]);
}

/** Checks whether the same instance contributes a view matching the quick panel contract. */
export function hasQuickPanelContribution(
  contributions: readonly QuickPanelContributionLike[],
  path: readonly string[],
  viewId: string,
  contract: string,
): boolean {
  const id = viewId.trim();
  if (!id) return false;
  return contributions.some(
    (item) =>
      item.id === id &&
      samePath(item.instance.path, path) &&
      item.declaration.kind === 'view' &&
      item.declaration.contract === contract,
  );
}

export interface QuickToolPanelOptions {
  readonly params?: unknown;
}

export interface QuickToolPanelHost<T> extends QuickToolSurfaceHost {
  canOpen?(tool: T, viewId: string): boolean;
  setPanel(panel: { tool: T; viewId: string; params?: unknown }): void;
}

/** Opens an instance-scoped panel inside the launcher, or no-ops if unavailable. */
export function openQuickToolPanel<T>(
  tool: T,
  viewId: string,
  host: QuickToolPanelHost<NoInfer<T>>,
  options?: QuickToolPanelOptions,
): boolean | Promise<boolean> {
  const id = viewId.trim();
  if (!id) return false;
  return openQuickToolSurface(
    host,
    () => host.canOpen?.(tool, id) !== false,
    () =>
      host.setPanel({
        tool,
        viewId: id,
        ...(options?.params !== undefined ? { params: options.params } : {}),
      }),
  );
}

/** Builds the instance-scoped view target for a quick tool panel. */
export function quickPanelTarget(path: readonly string[], viewId: string) {
  return { path: [...path], id: viewId };
}

export interface QuickToolSurfaceCleanupHost<
  T,
  P extends { readonly tool: T; readonly viewId: string },
> {
  enabled(): boolean;
  hasActiveTool(tool: T): boolean;
  hasPanel(tool: T, viewId: string): boolean;
  hasSettings(tool: T): boolean;
  panel(): P | null;
  clearPanel(): void;
  page(): T | null;
  clearPage(): void;
}

/** Clears open tool panels or settings pages whose tool or contribution disappeared. */
export function clearUnavailableQuickToolSurfaces<
  T,
  P extends { readonly tool: T; readonly viewId: string },
>(host: QuickToolSurfaceCleanupHost<T, P>): void {
  const activePanel = host.panel();
  if (
    activePanel !== null &&
    (!host.enabled() ||
      !host.hasActiveTool(activePanel.tool) ||
      !host.hasPanel(activePanel.tool, activePanel.viewId))
  ) {
    host.clearPanel();
  }
  const activePage = host.page();
  if (
    activePage !== null &&
    (!host.enabled() || !host.hasActiveTool(activePage) || !host.hasSettings(activePage))
  ) {
    host.clearPage();
  }
}
