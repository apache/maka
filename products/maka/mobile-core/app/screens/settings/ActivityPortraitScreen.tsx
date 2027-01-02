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

import { Buffer } from 'buffer';
import {
  cleanup,
  Image,
  OffscreenCanvas,
  Picker,
  safeAreaInsets,
  Scroll,
  signal,
  token,
  View,
} from 'nsh';
import { NavPage } from 'nsh/base';
import {
  defaultBakaAppearance,
  type BakaAvatar as Avatar,
} from '../../../../workbench/app/bakaAppearance';
import { drawAvatarStill } from '../../../../workbench/app/BakaAvatarArt';
import { readBakaAvatarImage } from '../../../../workbench/app/bakaAvatarImage';
import { tr } from '../../locale';
import {
  activityPortrait,
  loadActivityPortrait,
  portraitReadFailed,
  saveActivityPortrait,
} from '../../state/activityPortrait';
import {
  islandDetailsEnabled,
  setIslandDetails,
  savingIslandDetails,
} from '../../state/liveActivity';
import { spacing } from '../../theme/tokens';
import { BannerNotice, GroupRow, Icon, InsetGroup } from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';
import { BakaAvatar } from '../chats/BakaAvatar';
import { AvatarPresets } from './AvatarPresets';
import { SettingChoice, SettingSwitch } from './SettingsForm';

async function localPhoto(): Promise<Avatar | undefined> {
  const [photo] = await Picker.pickImages({
    maxDimension: 256,
    format: 'compatible',
    quality: 0.9,
  });
  if (!photo) return;
  const src = await readBakaAvatarImage({ file: photo.file, type: photo.file.type });
  const canvas = new OffscreenCanvas(128, 128);
  drawAvatarStill(canvas.getContext('2d'), src, 128, await Image.getSize(src));
  const blob = await canvas.convertToBlob({ scale: 1 });
  return {
    kind: 'custom',
    defaultAsset:
      'data:image/png;base64,' + Buffer.from(await blob.arrayBuffer()).toString('base64'),
  };
}

export function ActivityPortraitScreen(props: { onBack: () => void }) {
  const insets = safeAreaInsets();
  const draft = signal<Avatar | null>();
  const busy = signal(false);
  const error = signal('');
  const preview = signal<'thinking' | 'waiting-for-you'>('thinking');
  const current = () => (draft() === undefined ? activityPortrait() : draft());
  const dirty = () => {
    const saved = activityPortrait();
    const next = current();
    if (next?.kind === 'preset' && saved?.kind === 'preset')
      return next.shape !== saved.shape || next.color !== saved.color;
    return next !== saved;
  };
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const save = async () => {
    const value = draft();
    if (busy() || value === undefined) return;
    busy.set(true);
    error.set('');
    try {
      await saveActivityPortrait(value);
      if (alive) props.onBack();
    } catch {
      if (alive) error.set(tr('Could not read or update settings.'));
    } finally {
      if (alive) busy.set(false);
    }
  };
  const pick = async () => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    try {
      const selected = await localPhoto();
      if (selected && alive) draft.set(selected);
    } catch {
      if (alive) error.set(tr('Could not open the image.'));
    } finally {
      if (alive) busy.set(false);
    }
  };
  const back = async () => {
    if (!busy() && (await confirmDiscard()) && alive) props.onBack();
  };
  return (
    <NavPage
      title={tr('Notifications & Dynamic Island')}
      headerBackTitle={tr('Settings')}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      popOnBack={!dirty() && !busy()}
      onBackPress={() => {
        if (dirty()) void back();
      }}
      ios={{
        headerRightItems: dirty()
          ? [{ key: 'save', label: tr('Save'), disabled: busy(), onPress: () => void save() }]
          : [],
      }}
      style={{ flex: 1 }}
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{ paddingTop: 16, paddingBottom: insets().bottom + 24 }}
      >
        <If when={portraitReadFailed()}>
          <BannerNotice
            title={tr('Could not read or update settings.')}
            tone="destructive"
            actionLabel={tr('Retry')}
            onAction={() => void loadActivityPortrait()}
          />
        </If>
        <If when={error()}>
          <BannerNotice tone="destructive" title={error()} />
        </If>
        <InsetGroup
          header={tr('Expanded Dynamic Island')}
          footer={tr(
            'Only shown when expanded. Lock Screen and compact views stay count-only. Saved on this iPhone.',
          )}
        >
          <SettingSwitch
            title={tr('Show task & computer names')}
            checked={islandDetailsEnabled()}
            disabled={savingIslandDetails()}
            change={setIslandDetails}
          />
        </InsetGroup>
        <InsetGroup
          header={tr('Notification & Island avatar')}
          footer={
            current()
              ? tr(
                  'Shown in notifications and Live Activities. Saved only on this iPhone, never uploaded.',
                )
              : tr(
                  'Live Activities use the active computer’s avatar when safe. Otherwise, they show the default Baka.',
                )
          }
        >
          <SettingSwitch
            title={tr('Automatic')}
            checked={current() === null}
            disabled={busy() || activityPortrait() === undefined}
            change={(auto) =>
              draft.set(auto ? null : (activityPortrait() ?? defaultBakaAppearance.avatar))
            }
          />
        </InsetGroup>
        <If when={current()}>
          {(avatar) => (
            <>
              <View style={{ alignItems: 'center', marginBottom: spacing.sectionGap }}>
                <BakaAvatar portrait={avatar()} size={104} state={preview()} />
              </View>
              <AvatarPresets avatar={avatar()} disabled={busy()} choose={draft.set} />
              <InsetGroup>
                <SettingChoice
                  title={tr('Preview')}
                  value={preview()}
                  options={[
                    { id: 'thinking', label: tr('Working') },
                    { id: 'waiting-for-you', label: tr('Your call') },
                  ]}
                  change={preview.set}
                  disabled={busy()}
                  divider
                />
                <GroupRow
                  title={tr('Choose photo')}
                  leading={<Icon name="photo" color={token('primary')} size={21} />}
                  disabled={busy()}
                  onPress={() => void pick()}
                />
              </InsetGroup>
            </>
          )}
        </If>
      </Scroll>
    </NavPage>
  );
}
