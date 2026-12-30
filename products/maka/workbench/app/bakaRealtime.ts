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

import { host } from 'maka/host';
import { batch, platform, signal, Storage } from 'nsh';
import { recordable } from './quick-commands';
import { tr } from './locale';
import { toast } from './toastStore';

export const supportsRealtime = () =>
  platform.desktop &&
  platform.idiom !== 'terminal' &&
  (platform.os === 'macos' || platform.os === 'windows');

export const backends = ['mini', 'openai', 'gemini'] as const;
export type Backend = (typeof backends)[number];
type Capabilities = Record<Backend, { vision: boolean; tools: boolean }>;
export const capabilities = () => host.realtimeCapabilities() as Capabilities;

type Preferences = {
  enabled: boolean;
  backend: Backend;
  url: string;
  screen: boolean;
  hold: string | null;
  call: string | null;
};

type Snapshot = {
  phase: 'connecting' | 'listening' | 'thinking' | 'speaking' | 'idle' | 'error';
  level: number;
  latencyMs: number | null;
  screen: boolean;
  caption: string;
  error: string | null;
};

const storageKey = 'maka.baka.realtime';
export const miniUrl = 'http://127.0.0.1:19095';
const defaults: Preferences = {
  enabled: false,
  backend: 'mini',
  url: miniUrl,
  screen: false,
  hold: null,
  call: null,
};
const idle: Snapshot = {
  phase: 'idle',
  level: 0,
  latencyMs: null,
  screen: false,
  caption: '',
  error: null,
};

function parsePreferences(raw: string): Preferences {
  const value = JSON.parse(raw);
  const keys = recordable(platform.os === 'macos');
  if (
    typeof value?.enabled !== 'boolean' ||
    !backends.includes(value.backend) ||
    typeof value.url !== 'string' ||
    typeof value.screen !== 'boolean' ||
    (value.hold !== null && !keys.includes(value.hold)) ||
    (value.call !== null && !keys.includes(value.call))
  )
    throw new Error('Invalid Baka realtime preferences');
  return value;
}

const report = (reason: unknown) => {
  const message = reason instanceof Error ? reason.message : String(reason);
  toast.show({ tone: 'danger', message });
  return message;
};

function createRealtime() {
  const preferences = signal(defaults);
  const ready = signal(false);
  const state = signal(idle);
  const muted = signal(false);
  const session = signal<'test' | 'call' | null>(null);
  const stopping = signal(false);
  const error = signal('');
  let running: Promise<void> | undefined;
  let started = false;
  let restart = false;
  let closing: Promise<void> | undefined;
  let saving = Promise.resolve();
  let openBaka: () => Promise<string | null>;
  const initialize = async (ensureSession: typeof openBaka) => {
    openBaka = ensureSession;
    try {
      const raw = await Storage.getItem(storageKey);
      if (raw !== null) preferences.set(parsePreferences(raw));
      ready.set(true);
    } catch (reason) {
      error.set(report(reason));
    }
  };
  const input = (test: boolean) => {
    const { backend, url, screen } = preferences();
    return {
      backend,
      url: backend === 'mini' ? url : '',
      screen: screen && capabilities()[backend].vision,
      test,
    };
  };
  const run = async (test: boolean, silent: boolean) => {
    try {
      const config = input(test);
      if (!test && !(await openBaka())) throw new Error(tr('Baka could not be opened'));
      if (stopping()) return;
      await host.startRealtime({ config, muted: silent });
      started = true;
      if (stopping()) await host.stopRealtime();
      for (;;) {
        const next = (await host.nextRealtime()) as Snapshot;
        state.set(next);
        if (next.phase === 'error') {
          error.set(report(next.error ?? next.phase));
          break;
        }
        if (next.phase === 'idle') break;
      }
    } catch (reason) {
      error.set(report(reason));
      if (started) {
        try {
          await host.stopRealtime();
        } catch (stopError) {
          error.set(report(stopError));
        }
      }
      state.set(idle);
    } finally {
      started = false;
      batch(() => {
        if (stopping()) state.set(idle);
        session.set(null);
        muted.set(false);
      });
    }
  };
  const start = (test: boolean, silent = false) => {
    if (!preferences().enabled || session() || stopping()) return;
    batch(() => {
      error.set('');
      session.set(test ? 'test' : 'call');
      muted.set(silent);
      state.set({ ...idle, phase: 'connecting' });
    });
    running = run(test, silent);
  };
  const finish = async () => {
    const silent = muted();
    stopping.set(true);
    try {
      if (started) await host.stopRealtime();
      await running;
    } catch (reason) {
      error.set(report(reason));
      return;
    } finally {
      stopping.set(false);
    }
    if (restart && !error()) start(false, silent);
  };
  const stop = (reconnect = false) => {
    restart = reconnect;
    if (!stopping() && session()) closing = finish();
    return closing;
  };
  const change = (patch: Partial<Preferences>) => {
    if (!ready()) return;
    const previous = preferences();
    const next = { ...previous, ...patch };
    const disconnect =
      !next.enabled || next.backend !== previous.backend || next.url !== previous.url;
    if (disconnect || next.screen !== previous.screen) {
      if (session() || stopping()) void stop(!disconnect && session() === 'call' && !stopping());
      else state.set(idle);
      error.set('');
    }
    preferences.set(next);
    saving = saving
      .then(() => Storage.setItem(storageKey, JSON.stringify(next)))
      .catch((reason) => {
        error.set(report(reason));
      });
  };
  const toggle = () => {
    if (session()) void stop();
    else start(false);
  };
  const mute = () => {
    try {
      host.muteRealtime(!muted());
      muted.set(!muted());
    } catch (reason) {
      error.set(report(reason));
    }
  };
  return {
    initialize,
    preferences,
    ready,
    state,
    muted,
    session,
    stopping,
    error,
    change,
    start,
    stop,
    toggle,
    mute,
  };
}

const globals = globalThis as Record<symbol, ReturnType<typeof createRealtime> | undefined>;
export const realtime = (globals[Symbol.for('maka.baka.realtime')] ??= createRealtime());
