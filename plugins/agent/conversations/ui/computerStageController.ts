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

import { cleanup, computed, effect, signal, untracked } from 'nsh';
import type { UiSubscription } from '../../../../packages/plugin-sdk/src/workbench.js';

import type {
  ComputerStageSnapshot,
  ComputerStageTarget,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import { clamp01, type ComputerCorner } from './computerStageGeometry';

export type { ComputerCorner };
export type ComputerTarget = ComputerStageTarget;
export type ComputerSnapshot = Omit<Required<ComputerStageSnapshot>, 'targets' | 'phase' | 'mode'> &
  Pick<ComputerStageSnapshot, 'phase' | 'mode'> & {
    targets: Readonly<ComputerStageSnapshot['targets']>;
  };

/** Identity includes the source, Host and binding; never reuse it across owners. */
export interface ComputerStageSource {
  sessionId: string;
  subscribe(): Promise<UiSubscription<ComputerSnapshot>>;
}

export function createComputerStage(props: {
  source(): ComputerStageSource | null;
  visible(): boolean;
  report(reason: unknown): void;
}) {
  const retry = signal(0);
  let lastBinding: string | null | undefined;
  const snapshot = signal<ComputerSnapshot | null>(null);
  const chosen = signal<string | null>(null);
  const pinned = signal(false);
  const display = signal<'auto' | 'hidden' | 'review'>('auto');
  const currentStage = computed(() => {
    const value = snapshot();
    if (
      !value?.bindingId ||
      !value.targets.length ||
      value.phase === 'idle' ||
      value.phase === 'stopped'
    )
      return null;
    return value;
  });
  const finished = computed(() => currentStage()?.phase === 'finished');
  const hidden = computed(
    () => display() === 'hidden' || (finished() && display() === 'auto' && !pinned()),
  );
  const corner = signal<ComputerCorner>('top right');
  const tuckYRatio = signal<number | null>(null);
  const fault = signal<unknown | null>(null);
  const selected = computed(() => {
    const value = currentStage();
    if (!value) return null;
    const has = (id: string | null) => value.targets.some((target) => target.id === id);
    if (has(chosen())) return chosen();
    if (has(value.activeTargetId)) return value.activeTargetId;
    return value.targets[0]?.id ?? null;
  });
  // Keep existing slots stable. Active and pinned targets are retained at the cap.
  const slots = signal<readonly string[]>([]);
  const targets = computed(() => {
    const value = currentStage();
    if (!value) return [];
    const byId = new Map(value.targets.map((target) => [target.id, target]));
    return slots().flatMap((id) => {
      const target = byId.get(id);
      return target ? [target] : [];
    });
  });
  effect(() => {
    props.source();
    untracked(() => {
      lastBinding = undefined;
      chosen.set(null);
      pinned.set(false);
      display.set('auto');
      corner.set('top right');
      tuckYRatio.set(null);
      snapshot.set(null);
      slots.set([]);
      fault.set(null);
    });
  });
  effect(() => {
    const source = props.source();
    const visible = props.visible();
    retry();
    snapshot.set(null);
    slots.set([]);
    fault.set(null);
    if (!source || !visible) return;
    let current = true;
    let stream: UiSubscription<ComputerSnapshot> | null = null;
    const close = () => {
      const owned = stream;
      stream = null;
      if (owned) void owned.close().catch(props.report);
    };
    cleanup(() => {
      current = false;
      close();
      snapshot.set(null);
      slots.set([]);
    });
    void (async () => {
      const opened = await source.subscribe();
      if (!current) {
        await opened.close();
        return;
      }
      stream = opened;
      for (;;) {
        const next = await opened.next();
        if (!current) return;
        if (next === null) {
          snapshot.set(null);
          slots.set([]);
          fault.set(null);
          close();
          return;
        }
        if (next.sessionId !== source.sessionId) throw new Error('Computer stage owner mismatch');
        untracked(() => {
          const previous = snapshot();
          if (
            previous &&
            previous.bindingId === next.bindingId &&
            next.revision < previous.revision
          )
            return;
          if (lastBinding !== undefined && lastBinding !== next.bindingId) {
            chosen.set(null);
            pinned.set(false);
            slots.set([]);
            if (display() === 'review') display.set('auto');
            fault.set(null);
          }
          lastBinding = next.bindingId;
          if (!next.targets.some((target) => target.id === chosen())) {
            chosen.set(null);
            pinned.set(false);
          }
          snapshot.set(next);
          if (next.targets.length === 0) fault.set(null);
          const available = new Set(next.targets.map((target) => target.id));
          const stable = [...slots().filter((id) => available.has(id))];
          for (const target of next.targets)
            if (!stable.includes(target.id)) stable.push(target.id);
          const keep = new Set([selected(), next.activeTargetId]);
          while (stable.length > 5) {
            let index = stable.length - 1;
            while (index >= 0 && keep.has(stable[index]!)) index--;
            stable.splice(index, 1);
          }
          slots.set(stable);
        });
      }
    })().catch((reason) => {
      close();
      if (!current) return;
      snapshot.set(null);
      slots.set([]);
      fault.set(reason);
      props.report(reason);
    });
  });
  const tuck = (options?: { corner?: ComputerCorner; yRatio?: number }) => {
    if (options?.corner !== undefined) corner.set(options.corner);
    if (options?.yRatio !== undefined) tuckYRatio.set(clamp01(options.yRatio));
    if (finished()) {
      pinned.set(false);
      display.set('auto');
    } else display.set('hidden');
  };
  const untuck = (nextCorner?: ComputerCorner) => {
    if (nextCorner !== undefined) corner.set(nextCorner);
    display.set(finished() ? 'review' : 'auto');
  };
  return {
    retry() {
      retry.set(retry() + 1);
    },
    snapshot,
    selected,
    targets,
    pinned,
    hidden,
    finished,
    live: computed(() => currentStage() !== null && !finished()),
    following: computed(() => chosen() === null),
    tuck,
    untuck,
    setTuckYRatio(ratio: number) {
      tuckYRatio.set(clamp01(ratio));
    },
    toggleHidden() {
      if (hidden()) untuck();
      else tuck();
    },
    corner,
    tuckYRatio,
    fault,
    select(id: string) {
      chosen.set(id);
    },
    togglePin() {
      if (pinned()) {
        pinned.set(false);
        chosen.set(null);
      } else {
        chosen.set(selected());
        pinned.set(true);
      }
    },
    follow() {
      pinned.set(false);
      chosen.set(null);
    },
  };
}
export type ComputerStageController = ReturnType<typeof createComputerStage>;
