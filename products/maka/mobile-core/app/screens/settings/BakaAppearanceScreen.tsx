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
  computed,
  effect,
  Image,
  Picker,
  signal,
  Text,
  token,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { MenuButton } from 'nsh/base';
import type { BakaAvatar as Avatar } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import {
  avatarPalettes,
  maxBakaAvatarBytes,
  readBakaAvatarImage,
} from '../../../../../../packages/maka-ui/src/bakaAvatar';
import { defaultBakaAvatar } from '../../../../../../plugins/shared/ui/bakaAppearance';
import { readable } from '@maka-agent/ui/tokens';
import { tr } from '../../locale';
import { activeHostInfo, hostById, savedHosts } from '../../state/hostPool';
import {
  avatarChange,
  rebaseAvatar,
  saveAvatar,
  withPhoto,
  type AppearanceBasis,
  type PhotoSlot,
} from '../../state/settings/bakaAppearance';
import { LocalizedSettingsError, settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { Button, GroupRow, Icon, InsetGroup } from '../../ui';
import { BakaAvatar } from '../chats/BakaAvatar';
import { duplicateHostIds } from './hostDisplay';
import { SettingChoice, SettingsForm, type SettingsPageProps } from './SettingsForm';

const shapes = [
  ['classic', 'Classic'],
  ['cloud', 'Cloud'],
  ['ghost', 'Ghost'],
  ['cat', 'Cat'],
  ['sprout', 'Sprout'],
  ['pebble', 'Pebble'],
  ['flower', 'Flower'],
  ['robot', 'Robot'],
] as const;
const colors = [
  ['sky', 'Sky'],
  ['coral', 'Coral'],
  ['mint', 'Mint'],
  ['amber', 'Amber'],
  ['grape', 'Grape'],
  ['teal', 'Teal'],
  ['berry', 'Berry'],
  ['slate', 'Slate'],
] as const;
const slots = {
  defaultAsset: { state: 'idle', label: 'Idle' },
  workingAsset: { state: 'thinking', label: 'Working' },
  waitingAsset: { state: 'waiting-for-you', label: 'Your call' },
  errorAsset: { state: 'failed', label: 'Error' },
} as const;

export function BakaAppearanceScreen(props: SettingsPageProps) {
  const { rootId } = props;
  const work = settingsWork(rootId, props.active);
  const rpc = settingsRpc(rootId, work.writeGeneration, work.writeGeneration);
  const generation = computed(() => activeHostInfo(rootId)?.generation);
  const basis = signal<(AppearanceBasis & { generation: number }) | undefined>();
  const photos = signal<Extract<Avatar, { kind: 'custom' }>>();
  const selection = signal<'photos' | Extract<Avatar, { kind: 'preset' }>>();
  const draft = computed(() => {
    const original = basis()?.bakaAppearance.avatar;
    const selected = selection();
    return original && avatarChange(original, selected === 'photos' ? photos() : selected);
  });
  const conflict = signal(false);
  const slot = signal<PhotoSlot>('defaultAsset');
  const ready = () => !!basis() && generation() === basis()?.generation;
  const avatar = () => draft() ?? basis()!.bakaAppearance.avatar;
  const preset = () => {
    const value = avatar();
    return value.kind === 'preset' ? value : undefined;
  };
  const computer = () =>
    [hostById(rootId)?.hostName, duplicateHostIds(savedHosts()).get(rootId)]
      .filter(Boolean)
      .join(' · ');
  const load = () =>
    void work.run(async () => {
      const started = work.writeGeneration();
      if (started === undefined) return;
      if (!activeHostInfo(rootId)?.endpoints.includes('settings'))
        throw new LocalizedSettingsError('Unavailable');
      const { revision, bakaAppearance } = await rpc.query('settings', 'assistantPreferences', {});
      if (!work.canWrite()) return;
      const previous = basis()?.bakaAppearance.avatar;
      const edited = photos();
      if (!draft()) selection.set(undefined);
      if (previous && edited && avatarChange(previous, edited)) {
        photos.set(rebaseAvatar(previous, edited, bakaAppearance.avatar));
      } else {
        photos.set(undefined);
      }
      basis.set({ generation: started, revision, bakaAppearance });
      conflict.set(false);
    });
  effect(() => {
    if (
      props.active?.() !== false &&
      generation() !== undefined &&
      !ready() &&
      !work.busy() &&
      !work.error()
    )
      untracked(load);
  });
  const save = () => {
    const initial = basis();
    const value = draft();
    if (!initial || !value || !ready() || conflict()) return;
    void work.run(async () => {
      const result = await saveAvatar(rpc, initial, value);
      if (!work.canWrite()) return;
      if (result.kind === 'revision_conflict') {
        conflict.set(true);
        return;
      }
      if (result.kind !== 'committed')
        throw new LocalizedSettingsError('Could not read or update settings.');
      selection.set(undefined);
      photos.set(undefined);
      props.onBack();
    });
  };
  const pick = (original: boolean) =>
    void work.run(async () => {
      // Resizing in PHPicker's preparation path encodes just one frame.
      const [picked] = await Picker.pickImages(
        original
          ? { format: 'current' }
          : { maxDimension: 768, format: 'compatible', quality: 0.9 },
      );
      if (!picked || !work.canWrite()) return;
      if (picked.file.size > maxBakaAvatarBytes)
        throw new LocalizedSettingsError('Avatar image must be 1 MiB or smaller.');
      if (Math.max(picked.size.width, picked.size.height) > 2048)
        throw new LocalizedSettingsError('Avatar images must be at most 2048 × 2048 pixels.');
      const src = await readBakaAvatarImage({ file: picked.file, type: picked.file.type });
      await Image.getSize(src);
      if (!work.canWrite()) return;
      photos.set(withPhoto(photos() ?? basis()!.bakaAppearance.avatar, slot(), src));
      selection.set('photos');
    }, tr('Could not open the image.'));
  const choose = (next: Extract<Avatar, { kind: 'preset' }>) => {
    work.error.set('');
    slot.set('defaultAsset');
    selection.set(next);
  };
  return (
    <SettingsForm
      rootId={rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Baka appearance')}
      work={work}
      ready={ready()}
      dirty={!!draft()}
      reload={load}
      stale={conflict()}
      save={draft() ? save : undefined}
    >
      <View
        style={{
          alignItems: 'center',
          gap: 10,
          paddingHorizontal: spacing.pageX,
          marginBottom: spacing.sectionGap,
        }}
      >
        <BakaAvatar
          active={() => ready() && props.active?.() !== false}
          portrait={avatar()}
          size={104}
          state={slots[slot()].state}
        />
        <Text style={{ ...type.footnote, color: token('muted-foreground'), textAlign: 'center' }}>
          {tr('Saving also updates Baka on {name}.', { name: computer() })}
        </Text>
      </View>
      <InsetGroup header={tr('Shape')}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', padding: 8 }}>
          {shapes.map(([shape, label]) => (
            <Button
              accessibilityLabel={tr(label)}
              selected={preset()?.shape === shape}
              disabled={work.busy()}
              onPress={() => choose({ kind: 'preset', shape, color: preset()?.color ?? 'sky' })}
              style={{
                width: '25%',
                height: 58,
                alignItems: 'center',
                justifyContent: 'center',
                borderRadius: spacing.controlRadius,
                borderWidth: 2,
                borderColor: preset()?.shape === shape ? token('primary') : 'transparent',
              }}
            >
              <BakaAvatar
                size={38}
                state="idle"
                portrait={{ kind: 'preset', shape, color: preset()?.color ?? 'sky' }}
              />
            </Button>
          ))}
        </View>
      </InsetGroup>
      <If when={preset()}>
        <InsetGroup header={tr('Color')}>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              paddingVertical: 4,
              justifyContent: 'center',
            }}
          >
            {colors.map(([color, label]) => (
              <Button
                accessibilityLabel={tr(label)}
                selected={preset()?.color === color}
                disabled={work.busy()}
                onPress={() => choose({ ...preset()!, color })}
                style={{
                  width: windowSize().width - 2 * spacing.pageX >= 8 * 44 ? '12.5%' : '25%',
                  height: 48,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <View
                  style={{
                    width: 32,
                    height: 32,
                    borderRadius: 16,
                    alignItems: 'center',
                    justifyContent: 'center',
                    backgroundColor: avatarPalettes[color][1],
                  }}
                >
                  <If when={preset()?.color === color}>
                    <Icon
                      name="check"
                      color={readable(token('foreground'), avatarPalettes[color][1], 4.5)}
                      size={19}
                    />
                  </If>
                </View>
              </Button>
            ))}
          </View>
        </InsetGroup>
      </If>
      <InsetGroup>
        <SettingChoice
          title={tr('Preview')}
          value={slot()}
          options={(Object.keys(slots) as PhotoSlot[]).map((id) => ({
            id,
            label: tr(slots[id].label),
          }))}
          change={slot.set}
          disabled={work.busy()}
          divider
        />
        <MenuButton
          title={tr('Choose photo')}
          accessibilityLabel={tr('Choose photo')}
          disabled={work.busy()}
          items={[
            {
              id: 'original',
              label: tr('Choose original (keeps animation)'),
              icon: 'photo.on.rectangle.angled',
            },
            { id: 'still', label: tr('Choose still photo'), icon: 'photo' },
          ]}
          onSelect={({ id }) => pick(id === 'original')}
        >
          <GroupRow
            leading={<Icon name="photo" color={token('primary')} size={21} />}
            title={tr('Choose photo')}
            disabled={work.busy()}
            chevron
            divider
          />
        </MenuButton>
        <GroupRow
          leading={<Icon name="refresh" color={token('primary')} size={21} />}
          title={tr('Restore default avatar')}
          disabled={work.busy()}
          onPress={() => choose(defaultBakaAvatar)}
        />
      </InsetGroup>
    </SettingsForm>
  );
}
