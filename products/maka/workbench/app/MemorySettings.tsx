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

import { platform, Text, View, windowSize } from 'nsh';
import { Icon } from './Icon';
import { SettingsSkeleton } from './Loading';
import { SettingsAnchor } from './SettingsAnchor';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
  SettingsTextArea,
  settingsInset,
} from './SettingsPage';
import { tr } from './locale';
import {
  formatExpiryDate,
  parseExpiryDate,
  type MemoryRecord,
  type MemorySettingsOwner,
} from './memorySettingsState';
import { proportionalLineHeight, useResolvedTheme } from '@maka-agent/ui';

const terminal = platform.idiom === 'terminal';
const actions = {
  flexDirection: 'row',
  flexWrap: 'wrap',
  alignItems: 'center',
  gap: 8,
  paddingHorizontal: settingsInset,
  paddingVertical: terminal ? 0 : 8,
} as const;

function memoryMeta(record: MemoryRecord): string {
  const parts: string[] = [];
  if (record.pinned) parts.push(tr('Pinned'));
  parts.push(record.source === 'user' ? tr('Added by you') : tr('Saved by Baka'));
  if (record.expiresAt != null) {
    const label = formatExpiryDate(record.expiresAt);
    if (record.expiresAt <= Date.now()) {
      parts.push(tr('Expired ({date})', { date: label }));
    } else {
      parts.push(tr('Expires {date}', { date: label }));
    }
  }
  return parts.join(' · ');
}

function pinCounts(owner: MemorySettingsOwner) {
  const page = owner.page();
  return page ? { count: page.pinnedCount ?? 0, max: page.maxPinned || 20 } : null;
}

function MemoryEditor(props: { owner: MemorySettingsOwner }) {
  const owner = props.owner;
  const edit = () => owner.draft()!;
  const expiryValid = () => parseExpiryDate(edit().expiresDate).ok;
  const pinDescription = () => {
    const counts = pinCounts(owner);
    return counts
      ? tr('Keep this memory pinned at the top of Baka conversations ({count}/{max}).', counts)
      : undefined;
  };
  return (
    <>
      <SettingsTextArea
        label={tr('Memory content')}
        placeholder={tr('What should Baka remember?')}
        value={edit().content}
        change={owner.changeContent}
        lines={4}
        autoFocus
        disabled={owner.busy()}
      />
      <SettingsSwitch
        label={tr('Pin memory')}
        description={pinDescription()}
        checked={edit().pinned}
        onPress={() => owner.changePinned(!edit().pinned)}
        disabled={owner.busy()}
      />
      <SettingsInput
        label={tr('Expiration date')}
        description={tr('Optional. Leave blank to keep this memory indefinitely.')}
        placeholder="YYYY-MM-DD"
        value={edit().expiresDate}
        change={owner.changeExpiresDate}
        error={
          edit().expiresDate.trim() && !expiryValid()
            ? tr('Use YYYY-MM-DD for the expiration date, or leave it blank.')
            : undefined
        }
        disabled={owner.busy()}
      />
      <View style={{ ...actions, justifyContent: 'flex-end' }}>
        <SettingsFormFooter
          saveLabel={tr('Save memory')}
          busy={owner.busy()}
          canSave={
            !owner.busy() &&
            !owner.loading() &&
            owner.isDirty() &&
            !!edit().content.trim() &&
            expiryValid()
          }
          save={owner.save}
          cancel={owner.cancel}
        />
      </View>
    </>
  );
}

function MemoryDetails(props: { owner: MemorySettingsOwner; item: MemoryRecord }) {
  const owner = props.owner;
  const theme = () => useResolvedTheme();
  const item = () => props.item;
  const busy = () => owner.busy() || owner.fetching() || !!owner.draft();
  return (
    <>
      <View
        style={{
          paddingHorizontal: settingsInset,
          paddingVertical: terminal ? 0 : 12,
          gap: terminal ? 0 : 6,
        }}
      >
        <RowLine />
        <Text
          style={{
            fontSize: theme().typography.fontSizes.secondary,
            lineHeight: proportionalLineHeight(
              theme().typography.fontSizes.secondary,
              theme().terminal,
            ),
            color: theme().surfaces.group.foregrounds.muted,
          }}
        >
          {memoryMeta(item())}
        </Text>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.body,
            lineHeight: theme().terminal ? 16 : 24,
            color: theme().surfaces.group.foregrounds.text,
          }}
        >
          {item().content}
        </Text>
      </View>
      <View style={actions}>
        <SettingsButton
          label={tr('Edit memory')}
          disabled={busy()}
          onPress={() => owner.startEdit(item())}
        />
        <SettingsButton
          label={item().pinned ? tr('Unpin memory') : tr('Pin memory')}
          disabled={busy()}
          onPress={() => void owner.togglePin(item())}
        />
        <View style={{ flex: 1 }} />
        <SettingsButton
          label={tr('Delete memory')}
          tone="danger"
          disabled={busy()}
          onPress={() => owner.requestDelete(item())}
        />
      </View>
    </>
  );
}

export function MemorySettings(props: { owner: MemorySettingsOwner }) {
  const owner = props.owner;
  const theme = () => useResolvedTheme();
  const disabled = () => owner.busy() || owner.loading();
  const waiting = () => disabled() || owner.fetching();
  const filterChoices = () => {
    const counts = pinCounts(owner);
    return [
      { value: 'all', title: tr('All') },
      {
        value: 'pinned',
        title: counts ? tr('Pinned ({count}/{max})', counts) : tr('Pinned'),
      },
    ];
  };
  return (
    <>
      <SettingsBody>
        <If
          when={owner.loaded()}
          else={
            <If when={owner.loading()} else={<SettingsProblem retry={owner.refresh} />}>
              <SettingsSkeleton padded={false} rows={3} />
            </If>
          }
        >
          <SettingsSection>
            <SettingsSwitch
              label={tr('Enable Baka memory')}
              description={tr(
                'Baka keeps active personal memories at the start of conversations and maintains them directly.',
              )}
              checked={owner.enabled()}
              onPress={owner.toggle}
              disabled={disabled()}
            />
          </SettingsSection>
          <SettingsAnchor id="baka-memories">
            <SettingsSection>
              <SettingsRow
                label={tr('Baka memories')}
                line={false}
                strongLabel
                leading={
                  <Icon
                    name="pin"
                    color={
                      disabled()
                        ? theme().surfaces.group.foregrounds.muted
                        : theme().surfaces.group.foregrounds.secondary
                    }
                  />
                }
                trailing={
                  <SettingsButton
                    icon="plus"
                    iconOnly={windowSize().width < 540}
                    label={tr('Add memory')}
                    onPress={owner.startAdd}
                    disabled={waiting() || !!owner.draft()}
                  />
                }
              />
              <View style={{ paddingHorizontal: settingsInset, paddingBottom: terminal ? 0 : 8 }}>
                <SettingsSearch
                  label={tr('Search memories')}
                  value={owner.query()}
                  change={owner.setQuery}
                  onSubmit={owner.submitSearch}
                  contained
                />
              </View>
              <SettingsSegmented
                label={tr('Filter')}
                value={owner.filter()}
                choices={filterChoices()}
                change={owner.setFilter}
                disabled={waiting()}
              />
              <If when={owner.problem()}>
                <SettingsProblem message={owner.problem()} retry={owner.refresh} surface="group" />
              </If>
              <If when={owner.draft()}>
                <MemoryEditor owner={owner} />
              </If>
              <If when={owner.fetching() && !owner.page()}>
                <SettingsSkeleton padded={false} rows={2} />
              </If>
              <If when={owner.page()}>
                <If when={(owner.page()?.entries.length ?? 0) === 0}>
                  <SettingsRow
                    tone="muted"
                    label={
                      owner.query().trim()
                        ? tr('No matching memories found.')
                        : tr('No Baka memories yet.')
                    }
                  />
                </If>
                <Each of={owner.page()?.entries ?? []} key={(row) => row.id}>
                  {(row) => {
                    const isSelected = () => owner.selected()?.id === row().id;
                    return (
                      <SettingsRow
                        label={row().content}
                        description={memoryMeta(row())}
                        selected={isSelected()}
                        strongLabel={isSelected()}
                        disabled={waiting()}
                        onPress={() => owner.select(row())}
                        trailing={
                          <If when={isSelected()}>
                            <Icon name="check" color={theme().surfaces.group.foregrounds.text} />
                          </If>
                        }
                      />
                    );
                  }}
                </Each>
                <If when={owner.pageNumber() > 1 || owner.page()?.nextOffset != null}>
                  <View style={{ ...actions, justifyContent: 'center' }}>
                    <RowLine />
                    <SettingsButton
                      icon="back"
                      iconOnly
                      label={tr('Previous page')}
                      tone="quiet"
                      disabled={waiting() || owner.pageNumber() === 1}
                      onPress={() => owner.stepPage(false)}
                    />
                    <Text
                      style={{
                        fontSize: theme().typography.fontSizes.secondary,
                        lineHeight: proportionalLineHeight(
                          theme().typography.fontSizes.secondary,
                          theme().terminal,
                        ),
                        color: theme().surfaces.group.foregrounds.muted,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      {tr('Page {page}', { page: owner.pageNumber() })}
                    </Text>
                    <SettingsButton
                      icon="right"
                      iconOnly
                      label={tr('Next page')}
                      tone="quiet"
                      disabled={waiting() || owner.page()?.nextOffset == null}
                      onPress={() => owner.stepPage(true)}
                    />
                  </View>
                </If>
                <If when={!owner.draft() && owner.selected()}>
                  <MemoryDetails owner={owner} item={owner.selected()!} />
                </If>
              </If>
            </SettingsSection>
          </SettingsAnchor>
        </If>
      </SettingsBody>
      <If when={owner.deleting()}>
        <SettingsConfirm
          title={tr('Delete this memory?')}
          body={tr('This memory will be permanently deleted.')}
          confirm={tr('Delete memory')}
          destructive
          disabled={owner.busy()}
          onCancel={() => owner.deleting.set(null)}
          onConfirm={() => void owner.remove()}
        />
      </If>
      <If when={owner.discard.asking()}>
        <SettingsDiscard onKeep={owner.discard.keep} onDiscard={owner.discard.discard} />
      </If>
    </>
  );
}
