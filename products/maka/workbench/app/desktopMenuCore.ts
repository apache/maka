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

const ROOT_CREATION = Symbol.for('maka.workbench.rootCreation');
const windowActions = globalThis as typeof globalThis & { [ROOT_CREATION]?: () => boolean };

export function routeRootCreation(route: () => boolean) {
  windowActions[ROOT_CREATION] = route;
  return () => {
    if (windowActions[ROOT_CREATION] === route) delete windowActions[ROOT_CREATION];
  };
}

export function tryRouteRootCreation(): boolean {
  return windowActions[ROOT_CREATION]?.() ?? false;
}
