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

export const BOOT_REVEAL_TIMEOUT_MS = 1200;

export type BootRevealReason = 'ready' | 'error' | 'timeout';

export type BootRevealInput = {
  readonly workbenchReady: boolean;
  readonly bootError: boolean;
};

export type BootRevealState = {
  readonly revealed: boolean;
  readonly reason: BootRevealReason | null;
};

export type BootRevealTimers = {
  setTimeout(fn: () => void, ms: number): ReturnType<typeof setTimeout>;
  clearTimeout(handle: ReturnType<typeof setTimeout>): void;
};

export type BootRevealController = {
  readonly state: () => BootRevealState;
  update(input: BootRevealInput): void;
  dispose(): void;
};

export function createBootRevealCore(options: {
  timeoutMs?: number;
  onReveal: (reason: BootRevealReason) => void;
  timers?: BootRevealTimers;
}): BootRevealController {
  const timeoutMs = options.timeoutMs ?? BOOT_REVEAL_TIMEOUT_MS;
  const timers: BootRevealTimers = options.timers ?? {
    setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
    clearTimeout: (handle) => globalThis.clearTimeout(handle),
  };

  let state: BootRevealState = { revealed: false, reason: null };
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const clearTimer = () => {
    if (timer !== null) {
      timers.clearTimeout(timer);
      timer = null;
    }
  };

  const reveal = (reason: BootRevealReason) => {
    if (disposed || state.revealed) return;
    clearTimer();
    state = { revealed: true, reason };
    options.onReveal(reason);
  };

  if (timeoutMs <= 0) {
    reveal('timeout');
  } else {
    timer = timers.setTimeout(() => {
      timer = null;
      reveal('timeout');
    }, timeoutMs);
  }

  return {
    state: () => state,
    update(input: BootRevealInput) {
      if (disposed || state.revealed) return;
      if (input.bootError) {
        reveal('error');
        return;
      }
      if (input.workbenchReady) {
        reveal('ready');
      }
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      clearTimer();
    },
  };
}

// Bootstrap and App are built into separate JS bundles in one QuickJS isolate;
// share the first-paint readiness channel via Symbol.for so App can release the boot overlay.
const BOOT_READY_CHANNEL = Symbol.for('maka.workbench.bootReady');

type BootReadyChannel = {
  ready: boolean;
  listeners: Set<(ready: boolean) => void>;
};

type GlobalWithBootReady = typeof globalThis & {
  [BOOT_READY_CHANNEL]?: BootReadyChannel;
};

function bootReadyChannel(): BootReadyChannel {
  const host = globalThis as GlobalWithBootReady;
  return (host[BOOT_READY_CHANNEL] ??= {
    ready: false,
    listeners: new Set(),
  });
}

export function isWorkbenchBootReady(): boolean {
  return bootReadyChannel().ready;
}

export function setWorkbenchBootReady(ready: boolean): void {
  const channel = bootReadyChannel();
  if (channel.ready === ready) return;
  channel.ready = ready;
  for (const listener of [...channel.listeners]) {
    listener(ready);
  }
}

export function subscribeWorkbenchBootReady(listener: (ready: boolean) => void): () => void {
  const channel = bootReadyChannel();
  channel.listeners.add(listener);
  return () => {
    channel.listeners.delete(listener);
  };
}
