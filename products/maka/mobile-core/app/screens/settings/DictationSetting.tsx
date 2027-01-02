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

import { cleanup, computed, effect, platform, signal } from 'nsh';
import { AlertDialog, MenuButton } from 'nsh/base';
import { tr } from '../../locale';
import { choiceId, connections } from '../../state/dictation';
import { supportsCloudDictation } from '../../state/dictationPolicy';
import { activeHostInfo, hostById, saveDictation } from '../../state/hostPool';
import { GroupRow, InsetGroup } from '../../ui';

export function DictationSetting(props: { rootId: string; active?: () => boolean }) {
  const cloudSupported = supportsCloudDictation(platform.os);
  const generation = computed(() => {
    if (!cloudSupported) return undefined;
    const host = activeHostInfo(props.rootId);
    return host?.dictation === undefined ? undefined : host.generation;
  });
  const selected = computed(() => choiceId(activeHostInfo(props.rootId)?.dictation ?? null));
  const options = signal<Awaited<ReturnType<typeof connections>> | null>(null);
  const failed = signal(false);
  const loadError = computed(() => {
    if (failed()) return 'connections';
    const items = options();
    return items &&
      selected() !== 'local' &&
      !items.some((item) => choiceId(item.basis) === selected())
      ? 'missing'
      : null;
  });
  const saveError = signal('');
  const revision = signal(0);
  const saving = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  effect(() => {
    const id = generation();
    revision();
    let current = true;
    options.set(null);
    failed.set(false);
    saveError.set('');
    if (id !== undefined) {
      void connections(props.rootId, id).then(
        (items) => {
          if (current) options.set(items);
        },
        () => {
          if (current) failed.set(true);
        },
      );
    }
    return () => {
      current = false;
    };
  });

  const items = () => [
    { id: 'local', basis: null, label: tr('This iPhone · On-device Speech') },
    ...(options() ?? []).map((item) => ({
      id: choiceId(item.basis),
      basis: item.basis,
      label: 'DeepSeek API · ' + item.name,
    })),
  ];
  const currentLabel = () => {
    if (!loadError() && selected() !== 'local' && !options()) return tr('Loading…');
    return items().find((item) => item.id === selected())?.label ?? tr('Unavailable');
  };
  const notice = () =>
    tr(
      'When you finish, {computer} sends the recording to DeepSeek. Charges may apply. Record up to two minutes.',
      {
        computer: hostById(props.rootId)?.hostName ?? tr('Computer'),
      },
    );
  async function choose(id: string) {
    const owner = generation();
    const current = () => alive && owner === generation();
    if (owner === undefined || saving() || id === selected()) return;
    const option = items().find((item) => item.id === id);
    if (!option) return;
    saving.set(true);
    try {
      if (id !== 'local') {
        const { action } = await AlertDialog.show({
          title: option.label,
          description: notice(),
          actions: [
            { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
            { id: 'enable', label: tr('Enable') },
          ],
        });
        if (action !== 'enable') return;
      }
      if (!current() || props.active?.() === false) return;
      await saveDictation(props.rootId, owner, option.basis);
      if (current()) saveError.set('');
    } catch {
      if (current()) saveError.set(tr('Could not save dictation settings.'));
    } finally {
      saving.set(false);
    }
  }
  return (
    <If when={generation() !== undefined}>
      <InsetGroup
        footer={
          saveError() ||
          (loadError() === 'connections'
            ? tr('Could not load DeepSeek connections.')
            : loadError() === 'missing'
              ? tr('Connection is unavailable')
              : options()?.length === 0
                ? tr('Add a DeepSeek API connection on this computer to use cloud dictation.')
                : options() && selected() !== 'local'
                  ? notice()
                  : undefined)
        }
      >
        <MenuButton
          title={tr('Dictation')}
          accessibilityLabel={tr('Dictation') + ', ' + currentLabel()}
          disabled={(!options() && !loadError()) || saving()}
          items={items().map(({ id, label }) => ({
            id,
            label,
            checked: id === selected(),
            singleSelection: true,
          }))}
          onSelect={({ id }) => void choose(id)}
        >
          <GroupRow
            title={tr('Dictation')}
            subtitle={currentLabel()}
            divider={!!loadError()}
            chevron
            disabled={(!options() && !loadError()) || saving()}
          />
        </MenuButton>
        <If when={loadError()}>
          <GroupRow
            title={tr('Retry')}
            tone="primary"
            disabled={saving()}
            onPress={() => {
              if (!saving()) revision.update((value) => value + 1);
            }}
          />
        </If>
      </InsetGroup>
    </If>
  );
}
