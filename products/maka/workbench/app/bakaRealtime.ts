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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import { host } from 'maka/host';
import { batch, platform, signal, Storage } from 'nsh';
import {
  interceptGlobalShortcut,
  isRecordableShortcut,
  recordable,
  typingShortcut,
} from './quick-commands';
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
  typing: string | null;
  hold: string | null;
  call: string | null;
};

type TypingShortcutProblem = 'Taken by another app' | 'Could not register shortcut';

type TypingShortcutAdapter = {
  register(shortcut: string, onPress: () => void): Promise<boolean> | boolean;
  unregister(shortcut: string): void;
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
  typing: typingShortcut,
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

function parsePreferences(raw: string): { value: Preferences; migrated: boolean } {
  const value = JSON.parse(raw);
  const apple = platform.os === 'macos';
  const keys = recordable(apple);
  const hasTyping = value !== null && typeof value === 'object' && Object.hasOwn(value, 'typing');
  const typing = hasTyping ? value.typing : typingShortcut;
  if (
    typeof value?.enabled !== 'boolean' ||
    !backends.includes(value.backend) ||
    typeof value.url !== 'string' ||
    typeof value.screen !== 'boolean' ||
    (typing !== null &&
      (typeof typing !== 'string' || !isRecordableShortcut(typing, apple, keys))) ||
    (value.hold !== null && !keys.includes(value.hold)) ||
    (value.call !== null && !keys.includes(value.call))
  )
    throw new Error('Invalid Baka realtime preferences');
  return {
    value: {
      enabled: value.enabled,
      backend: value.backend,
      url: value.url,
      screen: value.screen,
      typing,
      hold: value.hold,
      call: value.call,
    },
    migrated: !hasTyping,
  };
}

const report = (reason: unknown) => {
  const message = reason instanceof Error ? reason.message : String(reason);
  toast.show({ tone: 'danger', message });
  return message;
};

export function desktopControl(screen: boolean, session: AgentSession | null) {
  const reason = !screen
    ? tr('Turn on screen access first.')
    : session?.permissions.access === 'read_only'
      ? tr('Desktop control is unavailable in read-only mode.')
      : session?.hostCapabilityCeiling?.desktop === false
        ? tr('This session does not allow desktop control.')
        : undefined;
  return {
    checked: session?.hostCapabilities?.desktop === true,
    disabled: !session || !!reason,
    reason,
  };
}

function createRealtime() {
  const preferences = signal(defaults);
  const ready = signal(false);
  const state = signal(idle);
  const muted = signal(false);
  const session = signal<'test' | 'call' | null>(null);
  const stopping = signal(false);
  const error = signal('');
  const typingProblem = signal<TypingShortcutProblem | null>(null);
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
      if (raw !== null) {
        const { value, migrated } = parsePreferences(raw);
        preferences.set(value);
        if (migrated) {
          const serialized = JSON.stringify(value);
          saving = saving
            .then(() => Storage.setItem(storageKey, serialized))
            .catch((reason) => {
              error.set(report(reason));
            });
        }
      }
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
    if (next.typing !== previous.typing) typingProblem.set(null);
    preferences.set(next);
    saving = saving
      .then(() => Storage.setItem(storageKey, JSON.stringify(next)))
      .catch((reason) => {
        error.set(report(reason));
      });
  };
  const bindTypingShortcut = (
    adapter: TypingShortcutAdapter,
    key: string | null,
    onPress: () => void,
  ): (() => void) => {
    if (!key) {
      typingProblem.set(null);
      return () => {};
    }
    let current = true;
    void Promise.resolve(
      adapter.register(key, () => {
        if (interceptGlobalShortcut(key)) return;
        onPress();
      }),
    ).then(
      (ok) => {
        if (!current) return;
        typingProblem.set(ok ? null : 'Taken by another app');
        if (!ok) console.warn('Quick reply shortcut unavailable', key);
      },
      (reason) => {
        if (!current) return;
        typingProblem.set('Could not register shortcut');
        console.warn('Quick reply shortcut unavailable', key, reason);
      },
    );
    return () => {
      current = false;
      adapter.unregister(key);
      typingProblem.set(null);
    };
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
    ensureSession: () => openBaka(),
    preferences,
    ready,
    state,
    muted,
    session,
    stopping,
    error,
    typingProblem,
    change,
    bindTypingShortcut,
    start,
    stop,
    toggle,
    mute,
  };
}

const globals = globalThis as Record<symbol, ReturnType<typeof createRealtime> | undefined>;
export const realtime = (globals[Symbol.for('maka.baka.realtime')] ??= createRealtime());
