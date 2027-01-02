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
  parseScreenshotObject,
  editableScreenshotObject,
  restorePreference,
  runScreenshotPreferenceOp,
  screenshotPatch,
} from '../../shared/screenshotPreferences';
import { SettingsAnchor } from '../../shared/ui/SettingsAnchor';
import { cleanup, host, platform, signal, Storage, View, type JSX } from 'nsh';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from '../../shared/quickToolsSettingsBus';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
} from '../../shared/ui/SettingsKit';
import { tr } from '../../shared/ui/locale';
import { errorText, renderText } from '../../shared/ui/text';
import {
  Button,
  contrast,
  lookRadius,
  PILL,
  resolveFocusRingStyle,
  useResolvedTheme,
} from '@maka-agent/ui';

const KEY = 'maka.screenshot.preferences';

export const COLORS = ['#FF3B30', '#FFCC00', '#34C759', '#2A8FFF', '#FFFFFF', '#1C1C1E'] as const;
export const SIZES = [
  ['small', 'Thin', 6],
  ['medium', 'Medium', 9],
  ['large', 'Thick', 12],
] as const;
export type InkSize = (typeof SIZES)[number][0];

export type Preferences = {
  /** Where Save puts pictures; macOS's screenshot folder when null. */
  readonly folder: string | null;
  readonly color: string;
  readonly size: InkSize;
  /** Whether boxes seen in the picture are targets, besides windows and their controls. */
  readonly pictureBoxes: boolean;
};

const defaults: Preferences = {
  folder: null,
  color: COLORS[0],
  size: 'medium',
  pictureBoxes: true,
};

/** What was stored, each value kept only when it is one this version understands. */
function parse(value: Record<string, unknown>): Preferences {
  return {
    folder: typeof value.folder === 'string' ? value.folder : defaults.folder,
    color: COLORS.includes(value.color as never) ? (value.color as string) : defaults.color,
    size: SIZES.some(([name]) => name === value.size) ? (value.size as InkSize) : defaults.size,
    pictureBoxes:
      typeof value.pictureBoxes === 'boolean' ? value.pictureBoxes : defaults.pictureBoxes,
  };
}

export type ScreenshotSettings = {
  current(): Preferences;
  failure(): unknown;
  change(patch: Partial<Preferences>): void;
};

export function createSettings(): ScreenshotSettings {
  const current = signal(defaults);
  const failure = signal<unknown>(null);
  let committed = defaults;
  const pending: Partial<Preferences>[] = [];
  const refresh = () => current.set(Object.assign({}, committed, ...pending));
  let external: Partial<Preferences> = {};
  void runScreenshotPreferenceOp(() => Storage.getItem(KEY))
    .then((stored) => {
      committed = { ...parse(parseScreenshotObject(stored)), ...external };
      refresh();
    })
    .catch((reason) => {
      failure.set(reason);
    });
  cleanup(
    subscribeQuickToolsExternalApply((next, fields) => {
      const patch = screenshotPatch(next.screenshot, fields);
      if (!patch) return;
      external = { ...external, ...patch };
      committed = { ...committed, ...patch };
      refresh();
    }),
  );
  return {
    current,
    failure,
    change(patch) {
      pending.push(patch);
      refresh();
      void runScreenshotPreferenceOp(async () => {
        try {
          const before = await Storage.getItem(KEY);
          const stored = editableScreenshotObject(before);
          committed = parse(stored);
          const value = JSON.stringify({ ...stored, ...patch });
          try {
            await Storage.setItem(KEY, value);
          } catch (reason) {
            try {
              await restorePreference(Storage, KEY, value, before);
            } catch (rollback) {
              throw new AggregateError(
                [reason, rollback],
                'Screenshot preference write and rollback failed',
              );
            }
            throw reason;
          }
          committed = { ...committed, ...patch };
          failure.set(null);
          if (
            patch.color !== undefined ||
            patch.size !== undefined ||
            patch.pictureBoxes !== undefined
          ) {
            notifyQuickToolsLocalChange('screenshot');
          }
        } catch (reason) {
          failure.set(reason);
        } finally {
          pending.shift();
          refresh();
        }
      });
    },
  };
}

function Swatches(props: { value: string; change(color: string): void }) {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ flexDirection: 'row', gap: 8 }}>
      <Each of={COLORS} key={(hex: string) => hex}>
        {(entry) => {
          const hex = entry();
          return (
            <Button
              emphasis="bare"
              surface="group"
              accessibilityLabel={hex}
              selected={props.value === hex}
              onPress={() => props.change(hex)}
              style={{
                width: 20,
                height: 20,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                borderWidth: 2,
                borderColor:
                  props.value === hex
                    ? theme().colors.text
                    : contrast(hex, theme().surfaces.group.background) < 1.6
                      ? theme().surfaces.group.foregrounds.muted
                      : theme().colors.line,
                backgroundColor: hex,
              }}
              hoverStyle={{ borderColor: theme().colors.text }}
              activeStyle={{ borderColor: theme().colors.text }}
              focusVisibleStyle={
                theme().terminal
                  ? { borderColor: theme().colors.accent }
                  : resolveFocusRingStyle(theme(), { offset: 2 })
              }
            />
          );
        }}
      </Each>
    </View>
  );
}

export function ScreenshotSettingsPage(props: { settings: ScreenshotSettings }): JSX.Element {
  const { settings } = props;
  const choosing = signal(false);
  const problem = signal<unknown>(null);
  const chooseFolder = async () => {
    choosing.set(true);
    problem.set(null);
    try {
      // The panel stays open as long as the user needs it.
      const path: string | null = await host.call(
        'screenshot.chooseFolder',
        { current: settings.current().folder },
        { timeout: 0 },
      );
      if (path !== null) settings.change({ folder: path });
    } catch (reason) {
      problem.set(reason);
    } finally {
      choosing.set(false);
    }
  };
  return (
    <SettingsBody>
      <SettingsAnchor id="saving">
        <SettingsSection title={tr('Saving')}>
          <SettingsAnchor id="save-to">
            <SettingsRow
              label={tr('Save to')}
              description={
                settings.current().folder ??
                (platform.os === 'windows'
                  ? tr('Choose when saving')
                  : tr('Where macOS saves its screenshots'))
              }
              trailing={
                <View style={{ flexDirection: 'row', gap: 4 }}>
                  <If when={settings.current().folder !== null}>
                    <SettingsButton
                      label={
                        platform.os === 'windows'
                          ? tr('Choose when saving')
                          : tr('Use macOS’s folder')
                      }
                      tone="quiet"
                      onPress={() => settings.change({ folder: null })}
                    />
                  </If>
                  <SettingsButton
                    label={tr('Choose…')}
                    disabled={choosing()}
                    onPress={() => void chooseFolder()}
                  />
                </View>
              }
            />
          </SettingsAnchor>
        </SettingsSection>
      </SettingsAnchor>
      <SettingsAnchor id="marks">
        <SettingsSection title={tr('Marks')} note={tr('Each screenshot starts with these.')}>
          <SettingsAnchor id="color">
            <SettingsRow
              label={tr('Color')}
              trailing={
                <Swatches
                  value={settings.current().color}
                  change={(color) => settings.change({ color })}
                />
              }
            />
          </SettingsAnchor>
          <SettingsAnchor id="line-width">
            <SettingsSegmented
              label={tr('Line width')}
              value={settings.current().size}
              choices={SIZES.map(([value, title]) => ({ value, title: tr(title) }))}
              change={(size) => settings.change({ size: size as InkSize })}
            />
          </SettingsAnchor>
        </SettingsSection>
      </SettingsAnchor>
      <SettingsAnchor id="snapping">
        <SettingsSection title={tr('Snapping')}>
          <SettingsAnchor id="snap-to-boxes-in-the-picture">
            <SettingsSwitch
              label={tr('Snap to boxes in the picture')}
              description={tr(
                platform.os === 'windows'
                  ? 'Besides top-level windows, snap to solid-color blocks and outlined rectangles in the screenshot.'
                  : 'Besides windows and their controls, blocks of one color and outlined boxes, such as buttons and fields in web pages and terminals.',
              )}
              checked={settings.current().pictureBoxes}
              onPress={() => settings.change({ pictureBoxes: !settings.current().pictureBoxes })}
            />
          </SettingsAnchor>
        </SettingsSection>
      </SettingsAnchor>
      <If when={settings.failure() !== null || problem() !== null}>
        <SettingsProblem
          message={renderText(
            errorText(problem() ?? settings.failure(), 'Could not update screenshot settings.'),
          )}
        />
      </If>
    </SettingsBody>
  );
}
