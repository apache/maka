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
