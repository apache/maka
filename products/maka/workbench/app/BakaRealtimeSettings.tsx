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
  cleanup,
  computed,
  effect,
  platform,
  reduceMotion,
  resource,
  signal,
  Text,
  View,
  type Signal,
} from 'nsh';
import type { SettingsModelChoice } from '../../../../packages/plugin-sdk/src/index.js';
import type { SettingsPageInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import {
  protocols,
  capabilities,
  desktopControl,
  listSystemTtsVoices,
  previewRealtimeEndpoint,
  realtime as live,
  supportsCascade,
  type Backend,
  type CallMode,
} from './bakaRealtime';
import { dictationPreferences } from './dictationPreferences';
import { formatModelBytes } from './builtinLocalModelsCore';
import { getSharedVoiceAssetsController } from './DictationSettings';
import {
  hasQwen3AsrAssets,
  QWEN3_ASR_BUNDLE_IDS,
  QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
  summarizeVoiceAssetGroup,
  type SummarizedAssetGroup,
} from './dictationSettingsCore';
import { createHost, uiHost } from './host';
import { Icon } from './Icon';
import { createSessionPermissions, type SessionPermissions } from './sessionPermissions';
import { readSettingsModels, settingsModelKey } from './settingsModels';
import { createSettingsOperations } from './settingsOperations';
import { settingsValue } from './settingsReply';
import { errorText, renderText, UiError } from './text';
import { tr } from './locale';
import { LauncherShortcutRow, realtimeFieldTitle, ShortcutRecorder } from './QuickCommands';
import {
  canonicalTypingShortcut,
  findShortcutConflict,
  sameShortcut,
  typingShortcut,
  type RealtimeShortcutField,
} from './quick-commands';
import type { QuickTools } from './QuickTools';
import { SettingsAnchor } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsInlineInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';
import { capsuleRadius, resolveSurfaceStatusForeground, useResolvedTheme } from '@maka-agent/ui';

const prefs = live.preferences;
const apple = platform.os === 'macos' || platform.os === 'ios';
const SYSTEM_DEFAULT_VOICE = '__system_default__';

export const realtimeSearch = () => [
  {
    id: 'mode',
    title: tr('Live interaction'),
    keywords: [
      ...Object.values(protocols).map((p) => p.title),
      ...(supportsCascade()
        ? [
            tr('Voice mode'),
            tr('Realtime voice model'),
            tr('Local voice pipeline'),
            tr('Text model'),
            tr('Local speech recognition'),
            tr('Voice'),
          ]
        : []),
      tr('Protocol'),
      tr('Model ID'),
      tr('Realtime endpoint'),
      tr('Connection'),
      tr('Test connection and microphone'),
      tr('See screen'),
      tr('Allow desktop control during live calls'),
    ],
  },
  {
    id: 'shortcuts',
    title: tr('Quick typing'),
    keywords: [tr('Hold to talk'), tr('Toggle live call'), 'hotkey', '快捷键'],
  },
];

function RealtimeShortcut(props: {
  field: RealtimeShortcutField;
  label: string;
  description?: string;
  quick: QuickTools;
  recording: Signal<string | null>;
}) {
  const { field, quick, recording } = props;
  const problem = signal('');
  const shortcut = () => prefs()[field] ?? undefined;
  const conflictMessage = (key: string, includeReserved: boolean) => {
    const { commands } = quick;
    const hit = findShortcutConflict(key, {
      apple,
      launcher: commands.launcher(),
      realtime: prefs(),
      commands: commands.boundShortcuts(),
      reserved: includeReserved ? (value) => commands.reserved('shortcut', value) : undefined,
      excludeRealtime: field,
    });
    if (!hit) return undefined;
    if (hit.kind === 'launcher') return tr('Used by {title}', { title: tr('Quick launcher') });
    if (hit.kind === 'realtime')
      return tr('Used by {title}', { title: realtimeFieldTitle(hit.field) });
    if (hit.kind === 'command') {
      const title = quick.entries().find((item) => item.key === hit.key)?.entry.title ?? hit.key;
      return tr('Used by {title}', { title });
    }
    return tr('Used by a disabled tool');
  };
  function record(key: string | null) {
    recording.set(null);
    problem.set('');
    if (key) {
      if (field === 'hold' && !/(^|\+)f\d+$/.test(key))
        return problem.set(tr('Use F1 to F12 in a text field.'));
      const message = conflictMessage(key, true);
      if (message) return problem.set(message);
    }
    const next = field === 'typing' ? canonicalTypingShortcut(key, apple) : key;
    live.change({ [field]: next });
  }
  const status = () => {
    if (problem()) return problem();
    const key = shortcut();
    if (!key) return undefined;
    const message = conflictMessage(key, false);
    if (message) return message;
    if (field === 'typing') {
      const typingError = live.typingProblem();
      return typingError ? tr(typingError) : undefined;
    }
    return quick.commands.shortcutProblem(key);
  };
  return (
    <SettingsRow
      label={props.label}
      description={props.description}
      status={status()}
      trailing={
        <ShortcutRecorder
          shortcut={shortcut()}
          recording={recording() === field}
          start={() => {
            problem.set('');
            recording.set(field);
          }}
          record={record}
          reset={
            field === 'typing' && !sameShortcut(shortcut(), typingShortcut, apple)
              ? () => record(typingShortcut)
              : undefined
          }
          clear={() => record(null)}
        />
      }
    />
  );
}

function DesktopControl() {
  const local = createHost(uiHost);
  const owner = signal<SessionPermissions | null>(null);
  const screen = computed(() => prefs().screen);
  const sessionId = resource(
    () => live.ready() && (screen() ? 'open' : 'read'),
    async (mode) => {
      // Viewing a disabled switch must not create a Baka conversation.
      if (mode === 'read')
        return (await local.query('agent', 'bakaOutbox', { limit: 0 })).activeSessionId;
      const id = await live.ensureSession();
      if (!id) throw new UiError('Baka could not be opened');
      return id;
    },
  );
  effect(() => {
    const id = sessionId.state() === 'ready' && sessionId();
    if (!id) return;
    const permissions = createSessionPermissions(local, id, async (method, input) =>
      settingsValue((await local.control(method, input)).reply),
    );
    owner.set(permissions);
    cleanup(() => owner.set(null));
    void local.query('agent', 'observe', { sessionId: id }).then(
      ({ session }) => permissions.observe(session),
      (reason) => permissions.error.set(errorText(reason, 'Could not update permissions.')),
    );
  });
  const state = computed(() => desktopControl(screen(), owner()?.snapshot() ?? null));
  const toggle = async () => {
    const permissions = owner();
    const session = permissions?.snapshot();
    if (!permissions || !session || state().disabled) return;
    const value = !state().checked;
    await permissions.select({
      session,
      settings: session.permissions,
      capability: { name: 'desktop', value },
    });
    if (
      permissions.snapshot()?.hostCapabilities?.desktop === value &&
      !permissions.error() &&
      live.session() === 'call' &&
      !live.stopping()
    )
      await live.stop(true);
  };
  return (
    <SettingsSwitch
      label={tr('Allow desktop control during live calls')}
      description={state().reason ?? tr('Press Esc to interrupt an action.')}
      checked={state().checked}
      disabled={
        state().disabled || owner()?.pending() || live.stopping() || live.session() === 'test'
      }
      status={
        sessionId.state() === 'errored'
          ? renderText(errorText(sessionId.error(), 'Could not update permissions.'))
          : owner()?.error()
      }
      onPress={() => void toggle()}
    />
  );
}

function ConnectionTest(props: {
  openConnections: (mode: 'list' | 'new', backend: Backend) => void;
}) {
  const theme = () => useResolvedTheme();
  const active = computed(() => live.session() !== null);
  const backend = computed(() => prefs().backend);
  const caps = capabilities();
  const choices = Object.entries(protocols).map(([value, protocol]) => ({ value, ...protocol }));
  const connections = resource(backend, live.connections);
  const options = computed(() =>
    connections.state() === 'ready'
      ? connections()!.map((row) => ({ value: row.connectionId, title: row.name }))
      : [],
  );
  const selected = () => options().find((o) => o.value === prefs().connectionId)?.value ?? null;
  const selectedRow = () =>
    connections.state() === 'ready'
      ? (connections()!.find((row) => row.connectionId === selected()) ?? null)
      : null;
  const endpointPreview = computed(() => {
    const row = selectedRow();
    if (!row) return null;
    const baseUrl = row.baseUrl?.trim() ?? '';
    const endpoint = prefs().endpoint?.trim() ?? '';
    if (!baseUrl && !endpoint) return null;
    return previewRealtimeEndpoint({
      baseUrl,
      backend: backend(),
      model: prefs().model,
      screen: prefs().screen && caps[backend()].vision,
      endpoint,
    });
  });
  const endpointUrl = () => {
    const preview = endpointPreview();
    return preview?.kind === 'ok' ? preview.url : null;
  };
  const endpointError = () => {
    const preview = endpointPreview();
    return preview?.kind === 'error' ? preview.message : undefined;
  };
  const latency = () => (live.error() ? null : live.state().latencyMs);
  const level = () => (active() && !live.muted() ? live.state().level : 0);
  const status = () => {
    if (active() && live.state().phase === 'connecting') return tr('Connecting…');
    if (live.error()) return tr('Offline');
    return latency() != null ? tr('Online') : tr('Not tested');
  };
  return (
    <>
      <SettingsSelect
        label={tr('Protocol')}
        detailBelowLabel
        value={backend()}
        choices={choices}
        disabled={live.stopping()}
        change={(value) => live.change({ backend: value as Backend })}
      />
      <If when={connections.state() === 'errored'}>
        <SettingsProblem message={String(connections.error())} surface="group" />
      </If>
      <If
        when={connections.state() === 'ready' && !options().length}
        else={
          <SettingsSelect
            label={tr('Connection')}
            choices={options()}
            value={selected()}
            placeholder={tr('Choose a model connection')}
            disabled={live.stopping() || !options().length}
            change={(connectionId) => live.change({ connectionId })}
            trailing={
              <SettingsButton
                label={tr('Manage connections')}
                tone="quiet"
                onPress={() => props.openConnections('list', backend())}
              />
            }
          />
        }
      >
        <SettingsRow
          label={tr('No matching connections.')}
          description={
            backend() === 'openai_live'
              ? 'OpenAI · OpenAI Responses'
              : backend() === 'gemini_live'
                ? 'Google Gemini'
                : backend() === 'minicpm'
                  ? 'ModelBest / MiniCPM-o · Chat Completions'
                  : 'OpenAI · LocalAI · Chat Completions'
          }
          trailing={
            <SettingsButton
              label={tr('Add a connection')}
              onPress={() => props.openConnections('new', backend())}
            />
          }
        />
      </If>
      <SettingsRow
        label={tr('Model ID')}
        trailing={
          <View style={{ width: 240, flexDirection: 'row' }}>
            <SettingsInlineInput
              label={tr('Model ID')}
              value={prefs().model ?? ''}
              placeholder={caps[backend()].defaultModel}
              change={(model) => live.change({ model })}
              disabled={active()}
            />
          </View>
        }
      />
      <SettingsRow
        label={tr('Realtime endpoint')}
        description={tr('Optional path or WebSocket URL')}
        status={endpointError()}
        trailing={
          <View style={{ width: 240, flexDirection: 'row' }}>
            <SettingsInlineInput
              label={tr('Realtime endpoint')}
              value={prefs().endpoint ?? ''}
              placeholder={tr('Auto')}
              change={(endpoint) => live.change({ endpoint })}
              disabled={active()}
            />
          </View>
        }
        below={
          <If when={!!endpointUrl()}>
            <Text
              style={{
                fontFamily: 'monospace',
                fontSize: theme().typography.fontSizes.secondary,
                lineHeight: theme().terminal ? 16 : 18,
                color: theme().surfaces.group.foregrounds.secondary,
                marginTop: theme().terminal ? 2 : 6,
              }}
            >
              {endpointUrl()!}
            </Text>
          </If>
        }
      />
      <SettingsRow
        label={status()}
        detail={
          <If when={latency() != null}>
            <Text
              style={{
                color: theme().surfaces.group.foregrounds.text,
                fontSize: theme().typography.fontSizes.secondary,
                fontVariant: ['tabular-nums'],
              }}
            >
              {`${Math.round(latency()!)} ms`}
            </Text>
          </If>
        }
        trailing={
          <SettingsButton
            label={active() ? tr('Stop') : tr('Test connection and microphone')}
            disabled={
              live.stopping() || (!active() && (!selected() || endpointPreview()?.kind === 'error'))
            }
            onPress={() => {
              if (active()) return void live.stop();
              live.start(true);
            }}
          />
        }
        below={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, marginTop: 8 }}>
            <Icon name="mic" size={16} color={theme().surfaces.group.foregrounds.text} />
            <View
              style={{
                flex: 1,
                height: 8,
                borderRadius: theme().terminal ? 0 : capsuleRadius(8),
                backgroundColor: theme().colors.line,
                overflow: 'hidden',
              }}
            >
              <View
                style={{
                  flex: 1,
                  backgroundColor: theme().surfaces.group.foregrounds.accentText,
                  borderRadius: theme().terminal ? 0 : capsuleRadius(8),
                  transformOrigin: 'left',
                  transform: [{ scaleX: level() }],
                  transition:
                    reduceMotion() || theme().reducedMotion
                      ? undefined
                      : `transform 100ms ${theme().motion.easeOut}`,
                }}
              />
            </View>
            <Text
              style={{
                width: 48,
                textAlign: 'right',
                color: theme().surfaces.group.foregrounds.text,
                fontSize: theme().typography.fontSizes.secondary,
                fontVariant: ['tabular-nums'],
              }}
            >
              {`${Math.round(level() * 100)}%`}
            </Text>
          </View>
        }
      />
    </>
  );
}

function decodeModelKey(value: string): { connectionId: string; modelId: string } | null {
  try {
    const parsed = JSON.parse(value);
    if (
      Array.isArray(parsed) &&
      parsed.length === 2 &&
      typeof parsed[0] === 'string' &&
      typeof parsed[1] === 'string' &&
      parsed[0].trim() &&
      parsed[1].trim()
    ) {
      return { connectionId: parsed[0], modelId: parsed[1] };
    }
  } catch {
    // Ignore malformed model keys.
  }
  return null;
}

function CascadePipelineSettings(props: { openConnections: (mode: 'list' | 'new') => void }) {
  const theme = () => useResolvedTheme();
  const availableModels = signal<SettingsModelChoice[]>([]);
  const modelsLoaded = signal(false);
  const modelsError = signal('');
  let mounted = true;
  let modelsLoadGeneration = 0;

  const loadAvailableModels = async () => {
    const generation = ++modelsLoadGeneration;
    try {
      const catalog = await readSettingsModels(createHost(uiHost), () => mounted);
      if (!mounted || !catalog || generation !== modelsLoadGeneration) return;
      modelsError.set('');
      availableModels.set(catalog.choices);
      modelsLoaded.set(true);
      const preferConnectionId = live.pendingCascadeConnection();
      if (preferConnectionId) {
        live.setPendingCascadeConnection(null);
        const currentConn = prefs().cascadeConnectionId?.trim();
        const currentModel = prefs().cascadeModel?.trim();
        const currentStillValid =
          currentConn === preferConnectionId &&
          !!currentModel &&
          catalog.choices.some(
            (choice) =>
              choice.selection.connectionId === currentConn &&
              choice.selection.modelId === currentModel,
          );
        if (!currentStillValid) {
          const match = catalog.choices.find(
            (choice) => choice.selection.connectionId === preferConnectionId,
          );
          if (match) {
            live.change({
              cascadeConnectionId: match.selection.connectionId,
              cascadeModel: match.selection.modelId,
            });
          }
        }
      }
    } catch (reason) {
      if (!mounted || generation !== modelsLoadGeneration) return;
      modelsLoaded.set(true);
      modelsError.set(renderText(errorText(reason, 'Could not load text models.')));
    }
  };

  let lastTriggerPending = live.pendingCascadeConnection();
  void loadAvailableModels();
  effect(() => {
    const pending = live.pendingCascadeConnection();
    if (pending && pending !== lastTriggerPending) {
      lastTriggerPending = pending;
      void loadAvailableModels();
    } else if (!pending) {
      lastTriggerPending = null;
    }
  });

  const operations = createSettingsOperations(createHost(uiHost));
  const assetsController = getSharedVoiceAssetsController();
  let pollTimer: ReturnType<typeof setInterval> | null = null;
  const stopPolling = () => {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };
  const detachAssets = assetsController.attach({
    operations,
    externalBusy: () => live.stopping(),
    onDownloadingChange: (downloading) => {
      if (downloading) {
        if (pollTimer === null) {
          pollTimer = setInterval(() => {
            void assetsController.refresh({ verify: false });
          }, 1200);
        }
      } else {
        stopPolling();
      }
    },
  });
  void assetsController.refresh({ verify: false });

  cleanup(() => {
    mounted = false;
    stopPolling();
    detachAssets();
  });

  const modelChoices = computed(() => {
    const items = availableModels().map((choice) => ({
      value: settingsModelKey(choice.selection),
      title: choice.label,
      detail: choice.connectionName,
    }));
    const savedConn = prefs().cascadeConnectionId?.trim();
    const savedModel = prefs().cascadeModel?.trim();
    if (savedConn && savedModel) {
      const savedKey = settingsModelKey({ connectionId: savedConn, modelId: savedModel });
      if (!items.some((item) => item.value === savedKey)) {
        items.push({
          value: savedKey,
          title: savedModel,
          detail: tr('Unavailable'),
        });
      }
    }
    return items;
  });

  const selectedModelValue = () => {
    const conn = prefs().cascadeConnectionId?.trim();
    const model = prefs().cascadeModel?.trim();
    if (!conn || !model) return null;
    return settingsModelKey({ connectionId: conn, modelId: model });
  };

  const voiceAssets = assetsController.status;
  const qwen3Supported = () => hasQwen3AsrAssets(voiceAssets());
  const qwen3Group = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (QWEN3_ASR_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };
  const qwen3Downloading = () =>
    qwen3Group().state === 'downloading' ||
    assetsController.installingId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID;
  const asrDescription = () => {
    if (voiceAssets() === null) return tr('Checking local speech model…');
    if (!qwen3Supported()) return tr('Not available on this device.');
    const group = qwen3Group();
    if (qwen3Downloading()) return tr('Downloading · {percent}%', { percent: group.percent });
    if (group.state === 'installed') {
      return group.verified
        ? tr('Verified · {size}', { size: formatModelBytes(group.installedBytes) })
        : tr('Installed · {size}', { size: formatModelBytes(group.installedBytes) });
    }
    if (group.state === 'partial') {
      return tr('Partially installed · {size}', { size: formatModelBytes(group.installedBytes) });
    }
    return group.expectedBytes > 0
      ? tr('Download required ({size})', { size: formatModelBytes(group.expectedBytes) })
      : tr('Not installed');
  };

  const systemVoices = listSystemTtsVoices();
  const voiceChoices = computed(() => {
    const items: Array<{ value: string; title: string; detail?: string }> = [
      { value: SYSTEM_DEFAULT_VOICE, title: tr('System default') },
      ...systemVoices.map((voice) => ({
        value: voice.id,
        title: voice.name,
        ...(voice.language ? { detail: voice.language } : {}),
      })),
    ];
    const savedVoice = prefs().cascadeVoice?.trim();
    if (savedVoice && !items.some((item) => item.value === savedVoice)) {
      items.push({
        value: savedVoice,
        title: savedVoice,
        detail: tr('Unavailable'),
      });
    }
    return items;
  });

  const selectedVoiceValue = () => prefs().cascadeVoice?.trim() || SYSTEM_DEFAULT_VOICE;

  return (
    <>
      <If when={!!modelsError()}>
        <SettingsProblem message={modelsError()} surface="group" />
      </If>
      <If
        when={modelsLoaded() && modelChoices().length === 0}
        else={
          <SettingsSelect
            label={tr('Text model')}
            detailBelowLabel
            value={selectedModelValue()}
            choices={modelChoices()}
            placeholder={tr('Choose a text model')}
            disabled={live.stopping() || modelChoices().length === 0}
            change={(value) => {
              const decoded = decodeModelKey(value);
              if (!decoded) return;
              live.change({
                cascadeConnectionId: decoded.connectionId,
                cascadeModel: decoded.modelId,
              });
            }}
            trailing={
              <SettingsButton
                label={tr('Manage connections')}
                tone="quiet"
                onPress={() => props.openConnections('list')}
              />
            }
          />
        }
      >
        <SettingsRow
          label={tr('No text models available.')}
          description={tr('Add a connection with an enabled text model.')}
          trailing={
            <SettingsButton
              label={tr('Add a connection')}
              onPress={() => props.openConnections('new')}
            />
          }
        />
      </If>
      <SettingsRow
        label={tr('Local speech recognition')}
        description={asrDescription()}
        trailing={
          <If
            when={qwen3Downloading()}
            else={
              <If
                when={qwen3Supported() && qwen3Group().state === 'installed'}
                else={
                  <If when={qwen3Supported()}>
                    <SettingsButton
                      label={tr('Download')}
                      disabled={live.stopping() || assetsController.mutating()}
                      onPress={() => void assetsController.install(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)}
                    />
                  </If>
                }
              >
                <Text
                  style={{
                    color: resolveSurfaceStatusForeground(theme(), 'group', 'success'),
                    fontSize: theme().typography.fontSizes.secondary,
                  }}
                >
                  {tr('Ready')}
                </Text>
              </If>
            }
          >
            <SettingsButton
              label={tr('Cancel')}
              tone="quiet"
              disabled={
                !assetsController.canCancel(QWEN3_ASR_LOCAL_VOICE_MODEL_ID) ||
                assetsController.cancellingId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
              }
              onPress={() => void assetsController.cancel(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)}
            />
          </If>
        }
      />
      <If when={!!assetsController.displayError()}>
        <SettingsProblem message={assetsController.displayError()!} surface="group" />
      </If>
      <SettingsSelect
        label={tr('Voice')}
        detailBelowLabel
        value={selectedVoiceValue()}
        choices={voiceChoices()}
        disabled={live.stopping()}
        change={(value) =>
          live.change({ cascadeVoice: value === SYSTEM_DEFAULT_VOICE ? null : value })
        }
      />
    </>
  );
}

export function BakaRealtimeSettings(props: {
  quick: QuickTools;
  input: SettingsPageInput | undefined;
}) {
  const { quick } = props;
  const recording = signal<string | null>(null);
  const caps = capabilities();
  const parent = props.input?.settings;
  if (parent)
    cleanup(
      parent.attach({
        title: () => tr('Baka realtime'),
        nested: () => false,
        navigation: () => '',
        recording: () => recording() !== null,
        back() {
          if (!recording()) return true;
          recording.set(null);
          return false;
        },
      }),
    );
  cleanup(() => {
    if (live.session() === 'test') void live.stop();
  });
  const error = () =>
    live.error() || (quick.commands.failure() ? String(quick.commands.failure()) : '');
  return (
    <SettingsBody>
      <SettingsSection>
        <SettingsAnchor id="mode">
          <SettingsSegmented
            label={tr('Mode')}
            value={prefs().enabled ? 'live' : 'overlay'}
            choices={[
              { value: 'overlay', title: tr('Desktop overlay only') },
              { value: 'live', title: tr('Live interaction') },
            ]}
            disabled={!live.ready() || live.stopping()}
            change={(value) => {
              if (prefs().enabled !== (value === 'live'))
                live.change({ enabled: value === 'live' });
            }}
          />
        </SettingsAnchor>
        <If when={prefs().enabled}>
          <If when={supportsCascade()}>
            <SettingsSegmented
              label={tr('Voice mode')}
              value={live.callMode()}
              choices={[
                { value: 'realtime', title: tr('Realtime voice model') },
                { value: 'cascade', title: tr('Local voice pipeline') },
              ]}
              disabled={!live.ready() || live.stopping()}
              change={(value) => {
                const callMode: CallMode = value === 'cascade' ? 'cascade' : 'realtime';
                if (prefs().callMode !== callMode) live.change({ callMode });
              }}
            />
          </If>
          <If
            when={live.callMode() === 'cascade'}
            else={
              <>
                <ConnectionTest
                  openConnections={(mode, backend) =>
                    parent?.openConnections?.({
                      mode,
                      realtimeBackend: backend,
                      onConnectionSaved: (connectionId) => live.change({ connectionId }),
                    })
                  }
                />
                <If when={caps[prefs().backend].vision}>
                  <SettingsSwitch
                    label={tr('Allow screen access during live calls')}
                    description={tr('The Baka overlay is automatically excluded.')}
                    checked={prefs().screen}
                    disabled={live.stopping() || live.session() === 'test'}
                    onPress={() => live.change({ screen: !prefs().screen })}
                  />
                  <DesktopControl />
                </If>
              </>
            }
          >
            <CascadePipelineSettings
              openConnections={(mode) =>
                parent?.openConnections?.({
                  mode,
                  onConnectionSaved: (connectionId) =>
                    live.setPendingCascadeConnection(connectionId),
                })
              }
            />
          </If>
        </If>
        <If when={live.ready()}>
          <SettingsAnchor id="shortcuts">
            <RealtimeShortcut
              field="typing"
              label={tr('Quick typing')}
              quick={quick}
              recording={recording}
            />
          </SettingsAnchor>
          <LauncherShortcutRow
            label={tr('Quick launcher')}
            description={quick.enabled() ? undefined : tr('Turn on quick tools')}
            all={quick.entries()}
            commands={quick.commands}
            recording={recording}
          />
          <RealtimeShortcut
            field="hold"
            label={tr('Hold to talk')}
            quick={quick}
            recording={recording}
            description={
              dictationPreferences.enabled()
                ? tr('Use F1 to F12 in a text field.')
                : tr('Enable dictation')
            }
          />
          <RealtimeShortcut
            field="call"
            label={tr('Toggle live call')}
            quick={quick}
            recording={recording}
            description={prefs().enabled ? undefined : tr('Live interaction')}
          />
        </If>
        <If when={error()}>
          <SettingsProblem message={error()} surface="group" />
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}
