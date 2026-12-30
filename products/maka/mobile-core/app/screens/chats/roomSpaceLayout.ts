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

import {
  normalizeRoomLayout,
  type InstalledRoomSpaceOption,
  type RoomLayout,
} from '../../../../workbench/app/roomSpacesCore.ts';

export function roomSpaceBottomPadding(input: {
  fullscreen: boolean;
  keyboardHeight: number;
  bottomInset: number;
}): number {
  const keyboard = Math.max(0, input.keyboardHeight);
  const inset = Math.max(0, input.bottomInset);
  return input.fullscreen ? keyboard : Math.max(keyboard, inset);
}

export type RoomLayoutUpdateOutcome =
  | { updated: true; layout?: RoomLayout | null }
  | { updated: false };

export interface RoomSpaceLayoutSnapshot {
  layout?: RoomLayout | null;
}

export interface RoomSpaceLayoutControllerDeps {
  guest: boolean;
  generation: () => number | undefined;
  isEnabled: () => boolean;
  readState?: () => RoomSpaceLayoutSnapshot | null | undefined;
  readCore: () => Promise<RoomLayout | null | undefined>;
  readInstalled: () => Promise<InstalledRoomSpaceOption[]>;
  writeLayout: (next: RoomLayout) => Promise<RoomLayoutUpdateOutcome>;
  getLayout: () => RoomLayout;
  setLayout: (next: RoomLayout) => void;
  getLocalSpaceId: () => string | null;
  setLocalSpaceId: (spaceId: string | null) => void;
  setLocalEscapedToChat: (escaped: boolean) => void;
  setInstalledSpaces: (spaces: InstalledRoomSpaceOption[]) => void;
  setLayoutError: (error: string | null) => void;
  setCatalogError: (error: string | null) => void;
  getBusy: () => boolean;
  setBusy: (busy: boolean) => void;
  onUpdateError: (message: string) => void;
}

export function createRoomSpaceLayoutController(deps: RoomSpaceLayoutControllerDeps) {
  let alive = true;
  let layoutSeq = 0;
  let catalogSeq = 0;
  let initialSynced = false;

  const dispose = () => {
    alive = false;
  };

  const isAlive = () => alive;

  const applyNormalized = (raw: RoomLayout | null | undefined) => {
    deps.setLayoutError(null);
    const next = normalizeRoomLayout(raw);
    const prevPrimary = deps.getLayout().primary;
    deps.setLayout(next);
    const chosen = deps.getLocalSpaceId();
    if (chosen && !next.spaces.some((s) => s.id === chosen)) {
      deps.setLocalSpaceId(null);
    }
    if (next.primary !== prevPrimary) {
      deps.setLocalSpaceId(null);
      deps.setLocalEscapedToChat(false);
    }
  };

  const syncInitialLayout = () => {
    if (!alive || !deps.isEnabled() || deps.generation() === undefined) return;
    if (!initialSynced) {
      initialSynced = true;
      const initial = deps.readState?.()?.layout;
      if (initial) {
        ++layoutSeq;
        applyNormalized(initial);
        return;
      }
    }
    void loadLayout();
  };

  const loadLayout = async () => {
    const gen = deps.generation();
    if (!alive || !deps.isEnabled() || gen === undefined) return;
    const seq = ++layoutSeq;
    const current = () => alive && seq === layoutSeq && deps.generation() === gen;
    try {
      const raw = await deps.readCore();
      if (!current()) return;
      applyNormalized(raw);
    } catch (cause) {
      if (current()) {
        deps.setLayoutError(cause instanceof Error ? cause.message : String(cause));
      }
    }
  };

  const refreshInstalled = async () => {
    const gen = deps.generation();
    if (!alive || deps.guest || !deps.isEnabled() || gen === undefined) return;
    const seq = ++catalogSeq;
    const current = () => alive && seq === catalogSeq && deps.generation() === gen;
    try {
      const spaces = await deps.readInstalled();
      if (!current()) return;
      deps.setInstalledSpaces(spaces);
      deps.setCatalogError(null);
    } catch (cause) {
      if (current()) {
        deps.setCatalogError(cause instanceof Error ? cause.message : String(cause));
      }
    }
  };

  const updateLayout = async (next: RoomLayout): Promise<boolean> => {
    const gen = deps.generation();
    if (!alive || deps.guest || deps.getBusy() || gen === undefined) return false;
    deps.setBusy(true);
    try {
      const res = await deps.writeLayout(next);
      if (!alive || deps.generation() !== gen) return false;
      if (res.updated) {
        ++layoutSeq;
        deps.setLayoutError(null);
        deps.setLayout(normalizeRoomLayout(res.layout));
        deps.setLocalSpaceId(null);
        deps.setLocalEscapedToChat(false);
        return true;
      }
      return false;
    } catch (cause) {
      if (alive && deps.generation() === gen) {
        deps.onUpdateError(cause instanceof Error ? cause.message : String(cause));
      }
      return false;
    } finally {
      if (alive) deps.setBusy(false);
    }
  };

  return {
    dispose,
    isAlive,
    syncInitialLayout,
    loadLayout,
    refreshInstalled,
    updateLayout,
  };
}
