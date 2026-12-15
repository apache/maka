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

import { cleanup, computed, effect, signal } from 'nsh';
import { AlertDialog, MenuButton } from 'nsh/base';
import { tr } from '../../locale';
import { choiceId, connections, preferenceKey } from '../../state/dictation';
import { activeHostInfo, hostById } from '../../state/hostPool';
import { dictationPreferences } from '../../state/preferences';
import { GroupRow, InsetGroup } from '../../ui';

export function DictationSetting(props: { rootId: string; active?: () => boolean }) {
  const key = computed(() => preferenceKey(props.rootId));
  const generation = computed(() => activeHostInfo(props.rootId)?.generation);
  const selected = signal<string | null>(null);
  const options = signal<Awaited<ReturnType<typeof connections>> | null>(null);
  const loadError = signal<'storage' | 'connections' | 'missing' | null>(null);
  const saveError = signal('');
  const revision = signal(0);
  const saving = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  cleanup(
    dictationPreferences.onClear((cleared) => {
      if (cleared === key()) revision.update((value) => value + 1);
    }),
  );
  effect(() => {
    const storage = key();
    const id = generation();
    revision();
    let current = true;
    options.set(null);
    selected.set(null);
    loadError.set(null);
    saveError.set('');
    if (storage && id !== undefined) {
      void dictationPreferences.read(storage).then(
        (saved) => {
          if (!current) return;
          selected.set(saved ?? 'local');
          return connections(props.rootId, id).then(
            (items) => {
              if (!current) return;
              options.set(items);
              if (selected() !== 'local' && !items.some((item) => choiceId(item) === selected())) {
                loadError.set('missing');
              }
            },
            () => {
              if (current) loadError.set('connections');
            },
          );
        },
        () => {
          if (current) loadError.set('storage');
        },
      );
    }
    return () => {
      current = false;
    };
  });

  const items = () => [
    { id: 'local', label: tr('This iPhone · On-device Speech') },
    ...(options() ?? []).map((item) => ({
      id: choiceId(item),
      label: 'DeepSeek API · ' + item.name,
    })),
  ];
  const currentLabel = () => {
    if (!loadError() && (!selected() || (selected() !== 'local' && !options())))
      return tr('Loading…');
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
    const storage = key();
    const owner = generation();
    const version = revision();
    const current = () =>
      alive && storage === key() && owner === generation() && version === revision();
    if (!storage || saving() || id === selected()) return;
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
      await dictationPreferences.save(storage, id === 'local' ? null : id);
      if (current()) {
        selected.set(id);
        if (id === 'local' && loadError() === 'missing') loadError.set(null);
        saveError.set('');
      }
    } catch {
      if (current()) saveError.set(tr('Could not save dictation settings.'));
    } finally {
      saving.set(false);
    }
  }
  return (
    <If when={key()}>
      <InsetGroup
        footer={
          saveError() ||
          (loadError() === 'storage'
            ? tr('Could not read or update settings.')
            : loadError() === 'connections'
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
          disabled={!selected() || (!options() && !loadError()) || saving()}
          items={items().map((item) => ({
            ...item,
            checked: item.id === selected(),
            singleSelection: true,
          }))}
          onSelect={({ id }) => void choose(id)}
        >
          <GroupRow
            title={tr('Dictation')}
            subtitle={currentLabel()}
            chevron
            disabled={!selected() || (!options() && !loadError()) || saving()}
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
