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

import { cleanup, computed, Image, Picker, signal, Text, View } from 'nsh';
import {
  Button,
  FONT_SIZES,
  IconButton,
  SegmentedControl,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSectionHeaderStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  type BakaAppearance,
  type BakaAvatar,
  type BakaVisualState,
  defaultBakaAppearance,
} from './bakaAppearance';
import {
  avatarPalettes,
  maxBakaAvatarBytes,
  readBakaAvatarImage,
} from '../../../../packages/maka-ui/src/bakaAvatar';
import { AvatarStillImage } from './BakaAvatarArt';
import { BakaAvatarView } from './BakaSidebarAvatar';
import type { BakaWorkbench } from './bakaWorkbench';
import { Icon } from './Icon';
import { tr } from './locale';
import { modalInputStyle } from './SettingsField';
import { SettingsSwitchControl } from './SettingsPage';
import { createText, errorText, UiError } from './text';
import { WorkbenchInput as Input } from './WorkbenchInput';

type Preset = Extract<BakaAvatar, { kind: 'preset' }>;
type Custom = Extract<BakaAvatar, { kind: 'custom' }>;

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

const slots = [
  { state: 'idle', key: 'defaultAsset', label: () => tr('Idle') },
  { state: 'working', key: 'workingAsset', label: () => tr('Working') },
  { state: 'waiting', key: 'waitingAsset', label: () => tr('Your call') },
  { state: 'error', key: 'errorAsset', label: () => tr('Error') },
] as const;
type Slot = (typeof slots)[number];

const shapes = [
  { shape: 'classic', label: () => tr('Classic') },
  { shape: 'cloud', label: () => tr('Cloud') },
  { shape: 'ghost', label: () => tr('Ghost') },
  { shape: 'cat', label: () => tr('Cat') },
  { shape: 'sprout', label: () => tr('Sprout') },
  { shape: 'pebble', label: () => tr('Pebble') },
  { shape: 'flower', label: () => tr('Flower') },
  { shape: 'robot', label: () => tr('Robot') },
] as const;
const colors = [
  { color: 'sky', label: () => tr('Sky') },
  { color: 'coral', label: () => tr('Coral') },
  { color: 'mint', label: () => tr('Mint') },
  { color: 'amber', label: () => tr('Amber') },
  { color: 'grape', label: () => tr('Grape') },
  { color: 'teal', label: () => tr('Teal') },
  { color: 'berry', label: () => tr('Berry') },
  { color: 'slate', label: () => tr('Slate') },
] as const;
const segment = { flex: 1, minWidth: 0, height: 24, alignItems: 'center' } as const;

function PresetPicker(props: { preset: Preset; change(value: Preset): void; disabled: boolean }) {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ gap: 8 }}>
      <View accessibilityLabel={tr('Shape')} style={{ flexDirection: 'row', flexWrap: 'wrap' }}>
        <Each of={shapes} key={(item) => item.shape}>
          {(item) => {
            const selected = () => props.preset.shape === item().shape;
            const avatar = computed<Preset>(() => ({
              kind: 'preset',
              shape: item().shape,
              color: props.preset.color,
            }));
            return (
              <Button
                emphasis="quiet"
                accessibilityLabel={item().label()}
                tooltip={item().label()}
                selected={selected()}
                disabled={props.disabled}
                onPress={() => props.change(avatar())}
                style={{
                  width: '25%',
                  height: 44,
                  minHeight: 44,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  alignItems: 'center',
                  justifyContent: 'center',
                  ...(selected() ? resolveSelectedRowStyle(theme()) : {}),
                }}
              >
                <BakaAvatarView appearance={{ avatar: avatar() }} state="idle" size={32} />
              </Button>
            );
          }}
        </Each>
      </View>
      <View accessibilityLabel={tr('Color')} style={{ flexDirection: 'row' }}>
        <Each of={colors} key={(item) => item.color}>
          {(item) => {
            const selected = () => props.preset.color === item().color;
            return (
              <Button
                emphasis="quiet"
                accessibilityLabel={item().label()}
                tooltip={item().label()}
                selected={selected()}
                disabled={props.disabled}
                onPress={() => props.change({ ...props.preset, color: item().color })}
                style={{
                  flex: 1,
                  height: 32,
                  minHeight: 32,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <View
                  style={{
                    padding: 2,
                    borderRadius: 14,
                    borderWidth: 2,
                    borderColor: selected() ? theme().colors.text : 'transparent',
                  }}
                >
                  <View
                    style={{
                      width: 20,
                      height: 20,
                      borderRadius: 10,
                      backgroundColor: avatarPalettes[item().color][1],
                      borderColor: theme().colors.line,
                      borderWidth: 1,
                    }}
                  />
                </View>
              </Button>
            );
          }}
        </Each>
      </View>
    </View>
  );
}

export function BakaAppearancePanel(props: {
  work: BakaWorkbench;
  rootId: string;
  initialState: BakaVisualState;
  close: () => void;
}) {
  const theme = () => useResolvedTheme();
  const { work, rootId, close } = props;
  const initial = work.appearance(rootId);
  const name = signal(initial.displayName ?? '');
  const mode = signal(initial.avatar.kind);
  const preset = signal<Preset>(
    initial.avatar.kind === 'preset' ? initial.avatar : (defaultBakaAppearance.avatar as Preset),
  );
  const custom = signal<Custom | null>(initial.avatar.kind === 'custom' ? initial.avatar : null);
  const state = signal<BakaVisualState>(props.initialState);
  const preview = computed<BakaAppearance | null>(() => {
    const avatar = mode() === 'preset' ? preset() : custom();
    return (
      avatar && {
        avatar,
        displayName: name().trim() || null,
        showCapsuleAvatar: work.appearance(rootId).showCapsuleAvatar,
      }
    );
  });
  const pending = signal<BakaVisualState | 'save' | 'capsule' | null>(null);
  const error = createText();
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  async function pick(slot: Slot) {
    if (pending()) return;
    pending.set(slot.state);
    error.set('');
    try {
      const [picked] = await Picker.pickFiles({
        filters: [{ name: tr('Images'), extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }],
        maxSize: maxBakaAvatarBytes,
      });
      if (!picked || !alive) return;
      const uri = await readBakaAvatarImage(picked, UiError);
      await Image.getSize(uri);
      if (!alive) return;
      const current = custom();
      custom.set(current ? { ...current, [slot.key]: uri } : { kind: 'custom', defaultAsset: uri });
      state.set(slot.state);
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not open the image.'));
    } finally {
      if (alive) pending.set(null);
    }
  }

  async function save(target: 'save' | 'capsule' = 'save') {
    if (pending()) return;
    const current = work.appearance(rootId);
    const draft =
      target === 'capsule'
        ? { ...current, showCapsuleAvatar: !current.showCapsuleAvatar }
        : preview();
    if (!draft) return;
    pending.set(target);
    error.set('');
    try {
      await work.saveAppearance(rootId, draft);
      if (alive && target === 'save') close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not save the appearance.'));
    } finally {
      if (alive) pending.set(null);
    }
  }

  return (
    <View style={{ gap: 12 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12 }}>
        <If
          when={preview()}
          else={
            <View
              style={{
                width: 56,
                height: 56,
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: theme().surfaces.group.background,
                borderRadius: resolveThemeNominalRadius(theme(), 12),
              }}
            >
              <Icon
                name="image"
                size={24}
                color={resolveReadableToneForeground(
                  theme().colors.muted,
                  theme().surfaces.group.background,
                  theme(),
                )}
              />
            </View>
          }
        >
          {(appearance) => <BakaAvatarView appearance={appearance()} state={state()} size={56} />}
        </If>
        <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
          <Text style={resolveSectionHeaderStyle(theme(), 'sheet')}>{tr('Display name')}</Text>
          <Input
            accessibilityLabel={tr('Display name')}
            value={name()}
            placeholder={tr('Baka')}
            maxLength={64}
            readonly={!!pending()}
            onChange={({ value }) => {
              name.set(value);
              error.set('');
            }}
            onSubmit={() => void save()}
            style={modalInputStyle()}
            focusStyle={{ borderColor: theme().colors.accent }}
          />
        </View>
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12, paddingEnd: 4 }}>
        <Text style={{ flex: 1, fontSize: FONT_SIZES.secondary, color: theme().colors.text }}>
          {tr('Show avatar in capsule')}
        </Text>
        <SettingsSwitchControl
          accessibilityLabel={tr('Show avatar in capsule')}
          checked={work.appearance(rootId).showCapsuleAvatar}
          disabled={!!pending()}
          onChange={() => void save('capsule')}
        />
      </View>
      <View
        accessibilityLabel={tr('Preview')}
        style={{ flexDirection: 'row', gap: 4, marginBottom: 4 }}
      >
        <Each of={slots} key={(slot) => slot.state}>
          {(slot) => {
            const selected = () => state() === slot().state;
            const slotTextColor = () => {
              const t = theme();
              const bg = selected() ? t.colors.raised : t.surfaces.group.background;
              return resolveReadableToneAcross(
                selected() ? t.colors.text : t.colors.secondary,
                [
                  bg,
                  resolveOpaqueLayer(t.states.hover, bg),
                  resolveOpaqueLayer(t.states.press, bg),
                ],
                { dark: t.dark, highContrast: t.highContrast },
              );
            };
            return (
              <Button
                accessibilityLabel={slot().label()}
                selected={selected()}
                emphasis="subtle"
                disabled={!preview()}
                onPress={() => state.set(slot().state)}
                style={{
                  ...segment,
                  minHeight: 24,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  justifyContent: 'center',
                  borderRadius: resolveThemeNominalRadius(theme(), 12),
                  ...(selected() ? { backgroundColor: theme().colors.raised } : {}),
                }}
              >
                <Text
                  style={{
                    ...SINGLE_LINE_TEXT,
                    fontSize: FONT_SIZES.small,
                    color: slotTextColor(),
                  }}
                >
                  {slot().label()}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>
      <View style={{ gap: 8 }}>
        <SegmentedControl
          fullWidth
          size="sm"
          accessibilityLabel={tr('Appearance')}
          value={mode()}
          disabled={!!pending()}
          onChange={(next) => {
            mode.set(next);
            error.set('');
          }}
          options={[
            { value: 'preset', label: tr('Presets') },
            { value: 'custom', label: tr('Custom') },
          ]}
          segmentStyle={segment}
        />

        <If
          when={mode() === 'preset'}
          else={
            <View style={{ gap: 2 }}>
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  color: resolveReadableToneForeground(
                    theme().colors.secondary,
                    theme().surfaces.sheet.background,
                    theme(),
                  ),
                }}
              >
                {tr('PNG, JPG, GIF or WebP up to 1 MiB')}
              </Text>
              <Each of={slots} key={(slot) => slot.state}>
                {(slot) => {
                  const key = slot().key;
                  const image = () => custom()?.[key];
                  const label = () => (key === 'defaultAsset' ? tr('Default') : slot().label());
                  const action = () => (image() ? tr('Replace') : tr('Add'));
                  const secondaryColor = () => {
                    const t = theme();
                    const bg = t.surfaces.sheet.background;
                    return resolveReadableToneAcross(
                      t.colors.secondary,
                      [
                        bg,
                        resolveOpaqueLayer(t.states.hover, bg),
                        resolveOpaqueLayer(t.states.press, bg),
                      ],
                      { dark: t.dark, highContrast: t.highContrast },
                    );
                  };
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        height: 36,
                        borderTopWidth: key === 'defaultAsset' ? 0 : 1,
                        borderTopColor: theme().colors.lineSoft,
                      }}
                    >
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('{action} · {name}', {
                          action: action(),
                          name: label(),
                        })}
                        disabled={!!pending() || (!custom() && key !== 'defaultAsset')}
                        onPress={() => void pick(slot())}
                        style={{
                          flex: 1,
                          flexDirection: 'row',
                          height: 35,
                          minHeight: 35,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          gap: 8,
                          alignItems: 'center',
                          borderRadius: resolveThemeNominalRadius(theme(), 8),
                        }}
                      >
                        <View
                          style={{
                            width: 24,
                            height: 24,
                            borderRadius: resolveThemeNominalRadius(theme(), 6),
                            overflow: 'hidden',
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <If
                            when={image()}
                            else={
                              <Icon
                                name="plus"
                                color={resolveReadableToneForeground(
                                  theme().colors.muted,
                                  theme().surfaces.sheet.background,
                                  theme(),
                                )}
                              />
                            }
                          >
                            {(src) => <AvatarStillImage src={src()} size={24} />}
                          </If>
                        </View>
                        <Text
                          style={{
                            flex: 1,
                            color: theme().colors.text,
                            fontSize: FONT_SIZES.secondary,
                          }}
                        >
                          {label()}
                        </Text>
                        <Text style={{ color: secondaryColor(), fontSize: FONT_SIZES.small }}>
                          {action()}
                        </Text>
                      </Button>
                      <View style={{ width: 24 }}>
                        <If when={key !== 'defaultAsset' && !!image()}>
                          <IconButton
                            size="sm"
                            icon="close"
                            label={tr('Remove {name}', { name: label() })}
                            disabled={!!pending()}
                            onPress={() => {
                              custom.set({ ...custom()!, [key]: null });
                              state.set(slot().state);
                              error.set('');
                            }}
                          />
                        </If>
                      </View>
                    </View>
                  );
                }}
              </Each>
            </View>
          }
        >
          <PresetPicker
            preset={preset()}
            change={(value) => {
              preset.set(value);
              error.set('');
            }}
            disabled={!!pending()}
          />
        </If>
      </View>
      <If when={error()}>
        <Text
          style={{
            color: resolveReadableToneForeground(
              theme().colors.danger,
              theme().surfaces.sheet.background,
              theme(),
            ),
            fontSize: FONT_SIZES.small,
            userSelect: 'text',
          }}
        >
          {error()}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
        <Button label={tr('Cancel')} emphasis="quiet" disabled={!!pending()} onPress={close} />
        <Button
          label={tr('Save')}
          emphasis="primary"
          disabled={!preview() || !!pending()}
          loading={pending() === 'save'}
          onPress={() => void save()}
        />
      </View>
    </View>
  );
}
