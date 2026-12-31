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
import {
  cleanup,
  computed,
  effect,
  platform,
  reduceMotion,
  resource,
  signal,
  Text,
  untracked,
  View,
  type Signal,
} from 'nsh';
import type { SettingsPageInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import {
  backends,
  capabilities,
  desktopControl,
  miniUrl,
  realtime as live,
  type Backend,
} from './bakaRealtime';
import { dictationPreferences } from './dictationPreferences';
import { createHost, uiHost } from './host';
import { Icon } from './Icon';
import { createSessionPermissions, type SessionPermissions } from './sessionPermissions';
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
  SettingsSwitch,
} from './SettingsPage';
import { capsuleRadius, useResolvedTheme } from '@maka-agent/ui';

const prefs = live.preferences;
const apple = platform.os === 'macos' || platform.os === 'ios';

export const realtimeSearch = () => [
  {
    id: 'mode',
    title: tr('Full duplex'),
    keywords: [
      'MiniCPM-o',
      'OpenAI Realtime',
      'Gemini Live',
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

function ConnectionTest() {
  const theme = () => useResolvedTheme();
  const local = () => prefs().backend === 'mini';
  const draft = signal(prefs().url);
  const commit = () => {
    const url = draft().trim() || miniUrl;
    draft.set(url);
    if (url !== prefs().url) live.change({ url });
  };
  const probe = signal<{ latencyMs: number; vision: boolean } | null>(null);
  const problem = signal('');
  const url = computed(() => (local() ? prefs().url : null));
  const vision = computed(() => prefs().screen);
  const active = computed(() => live.session() !== null);
  effect(() => {
    const address = url();
    const screen = vision();
    probe.set(null);
    problem.set('');
    if (!address || active() || untracked(live.state).latencyMs !== null || untracked(live.error))
      return;
    let current = true;
    void host.probeRealtime({ backend: 'mini', url: address, screen, test: true }).then(
      (result) => {
        if (current) probe.set(result as { latencyMs: number; vision: boolean });
      },
      (reason) => {
        if (current) problem.set(String(reason));
      },
    );
    cleanup(() => {
      current = false;
    });
  });
  const latency = () =>
    problem() || live.error() ? null : (live.state().latencyMs ?? probe()?.latencyMs);
  const level = () => (active() && !live.muted() ? live.state().level : 0);
  const status = () => {
    if (active() && live.state().phase === 'connecting') return tr('Connecting…');
    if (problem() || live.error()) return tr('Offline');
    if (latency() != null) {
      if (!local()) return tr('Online');
      const omni = probe()?.vision ?? vision();
      return [tr('Online'), tr('Warmed up'), omni ? 'omni' : 'audio'].join(' · ');
    }
    return local() ? tr('Connecting…') : tr('Connection');
  };
  return (
    <>
      <If
        when={local()}
        else={
          <SettingsRow
            label={tr('Connections')}
            description={tr(
              'Uses a saved {provider} connection. Add one in Connections if needed.',
              { provider: prefs().backend === 'openai' ? 'OpenAI' : 'Gemini' },
            )}
          />
        }
      >
        <SettingsRow
          label={tr('Server URL')}
          below={
            <View style={{ flexDirection: 'row', paddingTop: 4 }}>
              <SettingsInlineInput
                label={tr('Server URL')}
                value={draft()}
                placeholder={miniUrl}
                change={draft.set}
                onBlur={commit}
                disabled={active()}
              />
            </View>
          }
        />
      </If>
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
            disabled={live.stopping()}
            onPress={() => {
              if (active()) return void live.stop();
              if (local()) commit();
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
      <If when={problem()}>
        <SettingsProblem message={problem()} />
      </If>
    </>
  );
}

export function BakaRealtimeSettings(props: {
  quick: QuickTools;
  input: SettingsPageInput | undefined;
}) {
  const { quick } = props;
  const theme = () => useResolvedTheme();
  const recording = signal<string | null>(null);
  const caps = capabilities();
  const name = (id: Backend) =>
    id === 'mini' ? tr('Local MiniCPM-o 5.5') : id === 'openai' ? 'OpenAI Realtime' : 'Gemini Live';
  const features = (id: Backend) =>
    [tr('Voice'), caps[id].vision && tr('See screen'), caps[id].tools && tr('Use tools')]
      .filter(Boolean)
      .join(' · ');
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
              { value: 'live', title: tr('Full duplex') },
            ]}
            disabled={!live.ready() || live.stopping()}
            change={(value) => {
              if (prefs().enabled !== (value === 'live'))
                live.change({ enabled: value === 'live' });
            }}
          />
        </SettingsAnchor>
        <If when={prefs().enabled}>
          <Each of={backends} key={(id) => id}>
            {(id) => (
              <SettingsRow
                label={name(id())}
                accessibilityLabel={name(id()) + ' · ' + features(id())}
                selected={prefs().backend === id()}
                disabled={live.stopping()}
                onPress={() => {
                  if (prefs().backend !== id()) live.change({ backend: id(), screen: false });
                }}
                trailing={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12 }}>
                    <Text
                      style={{
                        fontSize: theme().typography.fontSizes.secondary,
                        color: theme().surfaces.group.foregrounds.text,
                      }}
                    >
                      {features(id())}
                    </Text>
                    <View style={{ width: 16 }}>
                      <If when={prefs().backend === id()}>
                        <Icon
                          name="check"
                          color={theme().surfaces.group.foregrounds.accentText}
                          size={16}
                        />
                      </If>
                    </View>
                  </View>
                }
              />
            )}
          </Each>
          <ConnectionTest />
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
            description={prefs().enabled ? undefined : tr('Full duplex')}
          />
        </If>
        <If when={error()}>
          <SettingsProblem message={error()} surface="group" />
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}
