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
import type {
  CatalogMutationResult,
  RealtimeProtocol,
  SettingsConnectionsPage,
  SettingsConnectionsRead,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { createHost, uiHost } from './host';
import { settingsValue } from './settingsReply';
import { currentLocale, tr } from './locale';
import { toast } from './toastStore';

export const supportsRealtime = () =>
  platform.desktop &&
  platform.idiom !== 'terminal' &&
  (platform.os === 'macos' || platform.os === 'windows');

export type Backend = RealtimeProtocol;
export type CallMode = 'realtime' | 'cascade';

export const supportsCascade = (): boolean => {
  if (!supportsRealtime()) return false;
  const nativeSupported = (host as { realtimeCascadeSupported?: () => boolean })
    .realtimeCascadeSupported;
  if (typeof nativeSupported === 'function') {
    try {
      return Boolean(nativeSupported.call(host));
    } catch {
      return false;
    }
  }
  return platform.os === 'macos';
};

export const effectiveCallMode = (mode: CallMode): CallMode =>
  mode === 'cascade' && supportsCascade() ? 'cascade' : 'realtime';

export type SystemTtsVoice = {
  id: string;
  name: string;
  language: string;
};

export function listSystemTtsVoices(): SystemTtsVoice[] {
  const nativeList = (host as { realtimeTtsVoices?: () => unknown[] }).realtimeTtsVoices;
  if (typeof nativeList !== 'function') return [];
  try {
    const raw = nativeList.call(host);
    if (!Array.isArray(raw)) return [];
    const seen = new Set<string>();
    const voices: SystemTtsVoice[] = [];
    for (const item of raw) {
      if (!item || typeof item !== 'object') continue;
      const record = item as Record<string, unknown>;
      const id = typeof record.id === 'string' ? record.id.trim() : '';
      const name = typeof record.name === 'string' ? record.name.trim() : '';
      const language = typeof record.language === 'string' ? record.language.trim() : '';
      if (!id || !name || seen.has(id)) continue;
      seen.add(id);
      voices.push({ id, name, language });
    }
    return voices;
  } catch {
    return [];
  }
}

export type RealtimeEndpointPreviewInput = {
  baseUrl: string;
  backend: Backend;
  model?: string;
  screen: boolean;
  endpoint?: string;
};

export type RealtimeEndpointPreview =
  | { kind: 'ok'; url: string }
  | { kind: 'error'; message: string };

export function previewRealtimeEndpoint(
  input: RealtimeEndpointPreviewInput,
): RealtimeEndpointPreview | null {
  const nativeResolve = (host as { resolveRealtimeEndpoint?: (arg: unknown) => string })
    .resolveRealtimeEndpoint;
  if (typeof nativeResolve !== 'function') return null;
  const payload = {
    baseUrl: input.baseUrl,
    backend: input.backend,
    model: input.model?.trim() || undefined,
    screen: input.screen,
    endpoint: input.endpoint?.trim() || undefined,
  };
  try {
    return { kind: 'ok', url: nativeResolve.call(host, payload) };
  } catch (reason) {
    return {
      kind: 'error',
      message: reason instanceof Error ? reason.message : String(reason),
    };
  }
}
export const protocols = {
  openai_live: { title: 'OpenAI Live', detail: 'OpenAI gpt-live-1 / 1.2 · Azure Foundry Live' },
  openai_realtime: {
    title: 'OpenAI Realtime',
    get detail() {
      return tr('gpt-realtime · OpenAI Realtime-compatible servers');
    },
  },
  gemini_live: { title: 'Gemini Live', detail: 'Google Gemini Live · Vertex AI' },
  minicpm: { title: 'MiniCPM-o', detail: 'ModelBest API · llama-omni-server / minicpmo-serve' },
} satisfies Record<Backend, { title: string; detail: string }>;
type Capabilities = Record<
  Backend,
  { vision: boolean; tools: boolean; userText: boolean; defaultModel: string }
>;
export const capabilities = () => host.realtimeCapabilities() as Capabilities;

type Preferences = {
  enabled: boolean;
  callMode: CallMode;
  backend: Backend;
  connectionId?: string | null;
  model?: string;
  endpoint?: string;
  cascadeConnectionId?: string | null;
  cascadeModel?: string | null;
  cascadeVoice?: string | null;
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
  userText: boolean;
  caption: string;
  error: string | null;
};

export function isCallTextActive(
  session: 'test' | 'call' | null,
  state: Pick<Snapshot, 'userText'>,
) {
  return session === 'call' && state.userText;
}

const storageKey = 'maka.baka.realtime';
const defaults: Preferences = {
  enabled: false,
  callMode: 'realtime',
  backend: 'minicpm',
  cascadeConnectionId: null,
  cascadeModel: null,
  cascadeVoice: null,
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
  userText: false,
  caption: '',
  error: null,
};

async function migrateConnection(provider: 'openai' | 'google' | 'modelbest', baseUrl: string) {
  const local = createHost(uiHost);
  let request: SettingsConnectionsRead = { kind: 'start' };
  let official: string | null = null;
  const slugs = new Set<string>();
  for (;;) {
    const page: SettingsConnectionsPage = await local.query('settings', 'connections', request);
    if (page.kind !== 'ready')
      throw new Error(tr('These settings changed elsewhere. Reload before saving again.'));
    for (const row of page.connections) {
      if (provider === 'modelbest') slugs.add(row.slug);
      if (
        !row.enabled ||
        row.provider.packageId !== 'maka.providers' ||
        row.provider.name !== provider
      )
        continue;
      const detail = await local.query('settings', 'connection', row.basis);
      if (detail.kind !== 'ready') continue;
      const url = detail.target.configuration.baseUrl;
      if (typeof url !== 'string') continue;
      const normalized = new URL(url).toString();
      const { connectionId } = row.basis;
      if (provider === 'modelbest') {
        if (normalized === baseUrl) return connectionId;
        continue;
      }
      if (normalized.replace(/\/+$/, '') !== baseUrl) continue;
      const credential = await local.query('settings', 'credentialStatus', {
        locator: { scope: 'connection', kind: 'provider', connectionId },
      });
      if (credential.kind !== 'status' || !credential.status.configured) continue;
      if (connectionId === page.defaultTarget?.connectionId) return connectionId;
      official ??= connectionId;
    }
    if (page.next === null) {
      if (provider !== 'modelbest') return official;
      let slug = 'minicpm';
      for (let n = 2; slugs.has(slug); n++) slug = 'minicpm-' + n;
      const attempt = await local.settingsMutation(
        'settings',
        'create',
        {
          expectedCatalogRevision: page.revision,
          connection: {
            slug,
            name: 'MiniCPM-o',
            enabled: true,
            enabledModelIds: [],
            provider: {
              packageId: 'maka.providers',
              entryId: 'maka.providers',
              scope: 'profile',
              name: 'modelbest',
            },
            configuration: { baseUrl },
          },
        },
        null,
      );
      const result = settingsValue(attempt.reply) as CatalogMutationResult;
      if (result.kind !== 'committed' || !result.connection)
        throw new Error(
          tr(
            'Could not import the MiniCPM connection ({reason}). Choose a connection in Settings.',
            { reason: result.kind },
          ),
        );
      return result.connection.connectionId;
    }
    request = { kind: 'continue', revision: page.revision, offset: page.next };
  }
}

function parsePreferences(raw: string) {
  const value = JSON.parse(raw);
  const apple = platform.os === 'macos';
  const keys = recordable(apple);
  const backend: Backend =
    value?.backend === 'mini'
      ? 'minicpm'
      : value?.backend === 'openai'
        ? 'openai_live'
        : value?.backend === 'gemini'
          ? 'gemini_live'
          : value?.backend;
  const callMode: CallMode =
    value?.callMode === undefined
      ? 'realtime'
      : value.callMode === 'realtime' || value.callMode === 'cascade'
        ? value.callMode
        : (undefined as unknown as CallMode);
  const hasTyping = value !== null && typeof value === 'object' && Object.hasOwn(value, 'typing');
  const typing = hasTyping ? value.typing : typingShortcut;
  if (
    typeof value?.enabled !== 'boolean' ||
    (callMode !== 'realtime' && callMode !== 'cascade') ||
    !Object.hasOwn(protocols, backend) ||
    (value.connectionId != null && typeof value.connectionId !== 'string') ||
    (value.model != null && typeof value.model !== 'string') ||
    (value.endpoint != null && typeof value.endpoint !== 'string') ||
    (value.cascadeConnectionId != null && typeof value.cascadeConnectionId !== 'string') ||
    (value.cascadeModel != null && typeof value.cascadeModel !== 'string') ||
    (value.cascadeVoice != null && typeof value.cascadeVoice !== 'string') ||
    typeof value.screen !== 'boolean' ||
    (typing !== null &&
      (typeof typing !== 'string' || !isRecordableShortcut(typing, apple, keys))) ||
    (value.hold !== null && !keys.includes(value.hold)) ||
    (value.call !== null && !keys.includes(value.call))
  )
    throw new Error('Invalid Baka realtime preferences');
  const legacyCloud = value.backend === 'openai' || value.backend === 'gemini';
  const legacyMini =
    typeof value.url === 'string' &&
    value.url.trim() &&
    (value.url !== 'http://127.0.0.1:19095' || (value.enabled && backend === 'minicpm'));
  return {
    value: {
      enabled: value.enabled,
      callMode,
      backend,
      connectionId: value.connectionId,
      model: value.model ?? undefined,
      endpoint: value.endpoint ?? undefined,
      cascadeConnectionId: value.cascadeConnectionId ?? null,
      cascadeModel: value.cascadeModel ?? null,
      cascadeVoice: value.cascadeVoice ?? null,
      screen: value.screen,
      typing,
      hold: value.hold,
      call: value.call,
    },
    legacyCloud,
    miniAddress: legacyMini ? (value.url as string) : undefined,
    migrated: !hasTyping || backend !== value.backend || Object.hasOwn(value, 'url'),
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
  const callMode = () => effectiveCallMode(preferences().callMode);
  const pendingCascadeConnection = signal<string | null>(null);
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
  const save = (value: Preferences) => {
    preferences.set(value);
    saving = saving
      .then(() => Storage.setItem(storageKey, JSON.stringify(value)))
      .catch((reason) => {
        error.set(report(reason));
      });
  };
  const connections = async (backend: Backend) => {
    const rows = await createHost(uiHost).query('agent', 'realtimeConnections', { backend });
    const current = preferences();
    if (
      current.enabled &&
      current.backend === backend &&
      current.connectionId === undefined &&
      rows.length === 1
    ) {
      save({ ...current, connectionId: rows[0]!.connectionId });
    }
    return rows;
  };
  const initialize = async (ensureSession: typeof openBaka) => {
    openBaka = ensureSession;
    try {
      const raw = await Storage.getItem(storageKey);
      if (raw !== null) {
        const { value, migrated, legacyCloud, miniAddress } = parsePreferences(raw);
        if (!value.connectionId && (legacyCloud || miniAddress)) {
          // null requires an explicit choice. Only a new destination may use an automatic match.
          value.connectionId = null;
          try {
            if (legacyCloud) {
              value.connectionId =
                value.backend === 'openai_live'
                  ? await migrateConnection('openai', 'https://api.openai.com/v1')
                  : await migrateConnection(
                      'google',
                      'https://generativelanguage.googleapis.com/v1beta',
                    );
            }
            if (miniAddress) {
              const baseUrl = new URL(
                miniAddress.trim().replace(/^ws(s?):/i, 'http$1:'),
              ).toString();
              const imported = await migrateConnection('modelbest', baseUrl);
              if (value.backend === 'minicpm') value.connectionId = imported;
            }
          } catch (reason) {
            error.set(report(reason));
          }
        }
        if (migrated) save(value);
        else preferences.set(value);
      }
      ready.set(true);
    } catch (reason) {
      error.set(report(reason));
    }
  };
  const input = (test: boolean) => {
    const {
      backend,
      connectionId,
      model,
      endpoint,
      cascadeConnectionId,
      cascadeModel,
      cascadeVoice,
      screen,
    } = preferences();
    if (callMode() === 'cascade') {
      const trimmedVoice = cascadeVoice?.trim();
      const trimmedLocale = currentLocale().trim();
      return {
        mode: 'cascade' as const,
        connectionId: cascadeConnectionId?.trim() || null,
        model: cascadeModel?.trim() || undefined,
        ...(trimmedVoice ? { voice: trimmedVoice } : {}),
        ...(trimmedLocale ? { locale: trimmedLocale } : {}),
        screen: false,
        test,
      };
    }
    const trimmedEndpoint = endpoint?.trim();
    return {
      backend,
      connectionId,
      model: model?.trim() || undefined,
      ...(trimmedEndpoint ? { endpoint: trimmedEndpoint } : {}),
      screen: screen && capabilities()[backend].vision,
      test,
    };
  };
  const run = async (test: boolean, silent: boolean) => {
    try {
      const mode = callMode();
      if (mode === 'realtime' && preferences().connectionId === undefined) {
        await connections(preferences().backend);
        if (stopping()) return;
        await saving;
        if (stopping() || error()) return;
      }
      const config = input(test);
      if (mode === 'cascade') {
        if (!config.connectionId || !config.model) throw new Error(tr('Choose a text model'));
      } else if (!config.connectionId) {
        throw new Error(tr('Choose a model connection'));
      }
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
    const current = preferences();
    if (!current.enabled || session() || stopping()) return;
    if (callMode() === 'cascade') {
      if (!current.cascadeConnectionId?.trim() || !current.cascadeModel?.trim()) {
        error.set(report(tr('Choose a text model')));
        return;
      }
    } else if (current.connectionId === null) {
      error.set(report(tr('Choose a model connection')));
      return;
    }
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
    const connectionChanged =
      patch.connectionId !== undefined && patch.connectionId !== previous.connectionId;
    const next =
      patch.backend && patch.backend !== previous.backend
        ? {
            ...previous,
            connectionId: undefined,
            model: undefined,
            endpoint: undefined,
            screen: false,
            ...patch,
          }
        : connectionChanged && !Object.hasOwn(patch, 'endpoint')
          ? { ...previous, endpoint: undefined, ...patch }
          : { ...previous, ...patch };
    const previousMode = effectiveCallMode(previous.callMode);
    const nextMode = effectiveCallMode(next.callMode);
    const disconnect =
      !next.enabled ||
      nextMode !== previousMode ||
      (nextMode === 'realtime'
        ? next.backend !== previous.backend ||
          next.connectionId !== previous.connectionId ||
          next.model !== previous.model ||
          next.endpoint !== previous.endpoint
        : next.cascadeConnectionId !== previous.cascadeConnectionId ||
          next.cascadeModel !== previous.cascadeModel ||
          next.cascadeVoice !== previous.cascadeVoice);
    const screenChangedInRealtime = nextMode === 'realtime' && next.screen !== previous.screen;
    if (disconnect || screenChangedInRealtime) {
      if (session() || stopping()) void stop(!disconnect && session() === 'call' && !stopping());
      else state.set(idle);
      error.set('');
    }
    if (next.typing !== previous.typing) typingProblem.set(null);
    save(next);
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
  const sendText = async (text: string) => {
    const trimmed = text.trim();
    if (!trimmed || !isCallTextActive(session(), state())) return false;
    try {
      await host.sendRealtimeText(trimmed);
      return true;
    } catch (reason) {
      error.set(report(reason));
      return false;
    }
  };
  return {
    initialize,
    ensureSession: () => openBaka(),
    preferences,
    callMode,
    pendingCascadeConnection: () => pendingCascadeConnection(),
    setPendingCascadeConnection: (connectionId: string | null) =>
      pendingCascadeConnection.set(connectionId),
    connections,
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
    sendText,
  };
}

const globals = globalThis as Record<symbol, ReturnType<typeof createRealtime> | undefined>;
export const realtime = (globals[Symbol.for('maka.baka.realtime')] ??= createRealtime());
