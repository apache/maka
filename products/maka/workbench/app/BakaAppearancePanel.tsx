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
  type BakaAppearance,
  type BakaAvatar,
  type BakaVisualState,
  defaultBakaAppearance,
} from './bakaAppearance';
import { maxBakaAvatarBytes, readBakaAvatarImage } from './bakaAvatarImage';
import { AvatarStillImage, BakaAvatarView, avatarPalettes } from './BakaSidebarAvatar';
import type { BakaWorkbench } from './bakaWorkbench';
import { Icon } from './Icon';
import { tr } from './locale';
import { modalInputStyle } from './SettingsField';
import { SettingsSwitchControl } from './SettingsPage';
import { createText, errorText } from './text';
import {
  ActionButton,
  Button,
  C,
  fontSizes,
  IconButton,
  radius,
  sectionHeaderTextStyle,
  selectedRowStyle,
  singleLineText,
  textTooltip,
  ViewSegment,
  ViewSegmentGroup,
} from './ui';
import { WorkbenchInput as Input } from './WorkbenchInput';

type Preset = Extract<BakaAvatar, { kind: 'preset' }>;
type Custom = Extract<BakaAvatar, { kind: 'custom' }>;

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
                accessibilityLabel={item().label()}
                tooltip={textTooltip(item().label)}
                selected={selected()}
                disabled={props.disabled}
                onPress={() => props.change(avatar())}
                style={{
                  width: '25%',
                  height: 44,
                  borderRadius: radius(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                  ...(selected() ? selectedRowStyle() : {}),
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
                accessibilityLabel={item().label()}
                tooltip={textTooltip(item().label)}
                selected={selected()}
                disabled={props.disabled}
                onPress={() => props.change({ ...props.preset, color: item().color })}
                style={{
                  flex: 1,
                  height: 32,
                  borderRadius: radius(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <View
                  style={{
                    padding: 2,
                    borderRadius: 14,
                    borderWidth: 2,
                    borderColor: selected() ? C.text : 'transparent',
                  }}
                >
                  <View
                    style={{
                      width: 20,
                      height: 20,
                      borderRadius: 10,
                      backgroundColor: avatarPalettes[item().color][1],
                      borderColor: C.line,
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
    const current = work.appearance(rootId);
    return (
      avatar && {
        avatar,
        displayName: name().trim() || null,
        showCapsuleAvatar: current.showCapsuleAvatar,
        ...(current.workerPillsMode ? { workerPillsMode: current.workerPillsMode } : {}),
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
      const uri = await readBakaAvatarImage(picked);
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
                backgroundColor: C.card,
                borderRadius: radius(12),
              }}
            >
              <Icon name="image" size={24} color={C.muted} />
            </View>
          }
        >
          {(appearance) => <BakaAvatarView appearance={appearance()} state={state()} size={56} />}
        </If>
        <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
          <Text style={sectionHeaderTextStyle()}>{tr('Display name')}</Text>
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
            focusStyle={{ borderColor: C.accent }}
          />
        </View>
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12, paddingEnd: 4 }}>
        <Text style={{ flex: 1, fontSize: fontSizes.secondary, color: C.text }}>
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
            return (
              <Button
                accessibilityLabel={slot().label()}
                selected={selected()}
                surface="subtle"
                disabled={!preview()}
                onPress={() => state.set(slot().state)}
                style={{ ...segment, justifyContent: 'center', borderRadius: radius(12) }}
                selectedStyle={{ backgroundColor: C.raised }}
              >
                <Text
                  style={{
                    ...singleLineText,
                    fontSize: fontSizes.small,
                    color: selected() ? C.text : C.secondary,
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
        <ViewSegmentGroup accessibilityLabel={tr('Appearance')}>
          <ViewSegment
            label={tr('Presets')}
            selected={mode() === 'preset'}
            disabled={!!pending()}
            onPress={() => {
              mode.set('preset');
              error.set('');
            }}
            style={segment}
          />
          <ViewSegment
            label={tr('Custom')}
            selected={mode() === 'custom'}
            disabled={!!pending()}
            onPress={() => {
              mode.set('custom');
              error.set('');
            }}
            style={segment}
          />
        </ViewSegmentGroup>

        <If
          when={mode() === 'preset'}
          else={
            <View style={{ gap: 2 }}>
              <Text style={{ fontSize: fontSizes.caption, color: C.secondary }}>
                {tr('PNG, JPG, GIF or WebP up to 1 MiB')}
              </Text>
              <Each of={slots} key={(slot) => slot.state}>
                {(slot) => {
                  const key = slot().key;
                  const image = () => custom()?.[key];
                  const label = () => (key === 'defaultAsset' ? tr('Default') : slot().label());
                  const action = () => (image() ? tr('Replace') : tr('Add'));
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        height: 36,
                        borderTopWidth: key === 'defaultAsset' ? 0 : 1,
                        borderTopColor: C.lineSoft,
                      }}
                    >
                      <Button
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
                          paddingHorizontal: 8,
                          gap: 8,
                          alignItems: 'center',
                          borderRadius: radius(8),
                        }}
                      >
                        <View
                          style={{
                            width: 24,
                            height: 24,
                            borderRadius: radius(6),
                            overflow: 'hidden',
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <If when={image()} else={<Icon name="plus" color={C.muted} />}>
                            {(src) => <AvatarStillImage src={src()} size={24} />}
                          </If>
                        </View>
                        <Text style={{ flex: 1, color: C.text, fontSize: fontSizes.secondary }}>
                          {label()}
                        </Text>
                        <Text style={{ color: C.secondary, fontSize: fontSizes.small }}>
                          {action()}
                        </Text>
                      </Button>
                      <View style={{ width: 24 }}>
                        <If when={key !== 'defaultAsset' && !!image()}>
                          <IconButton
                            compact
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
        <Text style={{ color: C.danger, fontSize: fontSizes.small, userSelect: 'text' }}>
          {error()}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
        <ActionButton label={tr('Cancel')} tone="quiet" disabled={!!pending()} onPress={close} />
        <ActionButton
          label={tr('Save')}
          tone="primary"
          disabled={!preview() || !!pending()}
          loading={pending() === 'save'}
          onPress={() => void save()}
        />
      </View>
    </View>
  );
}
