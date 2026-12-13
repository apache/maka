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
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
  SettingsTextArea,
  settingsInset,
} from './SettingsPage';
import { tr } from './locale';
import type { MemoryGroup, MemorySettingsOwner } from './memorySettingsState';
import { C, bodyTextStyle, captionTextStyle } from './ui';

type SectionProps = { owner: MemorySettingsOwner; group: MemoryGroup };
const terminal = platform.idiom === 'terminal';
const actions = {
  flexDirection: 'row',
  flexWrap: 'wrap',
  alignItems: 'center',
  gap: 8,
  paddingHorizontal: settingsInset,
  paddingVertical: terminal ? 0 : 8,
} as const;

function MemoryEditor(props: SectionProps) {
  const owner = props.owner;
  const group = props.group;
  const edit = () => group.editing()!;
  const changed = () => edit().body.trim() !== (edit().original?.body ?? '');
  return (
    <>
      <If when={'latest' in edit()}>
        <If when={edit().latest}>
          <SettingsRow
            label={tr('This memory changed elsewhere. Review the latest version before saving.')}
          />
        </If>
        <SettingsRow
          label={tr('Latest version')}
          description={edit().latest?.body ?? tr('This memory is no longer available.')}
          trailing={
            <If when={edit().latest}>
              <SettingsButton label={tr('Keep editing')} onPress={owner.review} />
            </If>
          }
        />
      </If>
      <SettingsTextArea
        label={tr('Memory content')}
        placeholder={tr('What should Maka remember?')}
        value={edit().body}
        change={owner.changeBody}
        lines={4}
        autoFocus
        disabled={owner.busy()}
      />
      <View style={{ ...actions, justifyContent: 'flex-end' }}>
        <SettingsFormFooter
          saveLabel={tr('Save memory')}
          busy={owner.busy()}
          canSave={
            !owner.busy() &&
            !owner.loading() &&
            !group.problem() &&
            changed() &&
            !!edit().body.trim() &&
            !('latest' in edit())
          }
          save={group.save}
          cancel={owner.cancel}
        />
      </View>
    </>
  );
}

function MemoryDetails(props: SectionProps) {
  const owner = props.owner;
  const group = props.group;
  const item = () => group.selected()!;
  const busy = () => owner.busy() || group.fetching() || !!owner.draft();
  const pinned = group.kind === 'always';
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
        <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Memory details')}</Text>
        <Text style={{ ...bodyTextStyle, color: C.text }}>{item().body}</Text>
      </View>
      <View style={actions}>
        <SettingsButton label={tr('Edit memory')} disabled={busy()} onPress={group.edit} />
        <SettingsButton
          label={pinned ? tr('Unpin memory') : tr('Pin memory')}
          disabled={busy()}
          onPress={() => void group.togglePin()}
        />
        <View style={{ flex: 1 }} />
        <SettingsButton
          label={tr('Delete memory')}
          tone="danger"
          disabled={busy()}
          onPress={group.requestDelete}
        />
      </View>
      <If when={group.detailError()}>
        <SettingsProblem message={group.detailError()} retry={group.retryDetail} />
      </If>
      <If when={group.loadingDetail()}>
        <SettingsSkeleton padded={false} rows={1} />
      </If>
      <If when={group.evidence()}>
        <SettingsRow
          label={tr('Source')}
          strongLabel
          description={!group.evidence()?.evidence.length ? tr('No source available.') : undefined}
          trailing={
            <If when={group.evidence()?.next != null}>
              <SettingsButton
                tone="quiet"
                label={tr('Show more sources')}
                disabled={group.loadingDetail()}
                onPress={group.moreEvidence}
              />
            </If>
          }
        />
        <Each of={group.evidence()?.evidence ?? []} key={(entry) => entry.id}>
          {(entry) => {
            const source = () => entry().source;
            const quote = () => {
              const origin = source();
              return origin.kind === 'conversation' ? origin.reference.quote : undefined;
            };
            return (
              <SettingsRow
                line={false}
                tone="muted"
                label={
                  source().kind === 'conversation'
                    ? tr('From a conversation')
                    : tr('Manually entered')
                }
                description={quote()}
              />
            );
          }}
        </Each>
      </If>
      <SettingsRow
        label={tr('Version history')}
        strongLabel
        disabled={group.loadingDetail()}
        trailing={<Icon name={group.versions() ? 'down' : 'right'} color={C.muted} />}
        onPress={() => (group.versions() ? group.versions.set(null) : group.history())}
      />
      <If when={group.versions()}>
        <Each of={group.versions()?.versions ?? []} key={(version) => version.revision}>
          {(version) => (
            <SettingsRow
              label={tr('Version {version}', { version: version().revision })}
              description={version().body}
              detail={
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {version().source.kind === 'user_operation'
                    ? tr('Manually entered')
                    : tr('From a conversation')}
                </Text>
              }
            />
          )}
        </Each>
        <If when={group.versions()?.next != null}>
          <View style={actions}>
            <SettingsButton
              label={tr('More versions')}
              disabled={group.loadingDetail()}
              onPress={group.history}
            />
          </View>
        </If>
      </If>
    </>
  );
}

function MemorySection(props: SectionProps) {
  const owner = props.owner;
  const group = props.group;
  const pinned = group.kind === 'always';
  const disabled = () => owner.busy() || owner.loading();
  const waiting = () => disabled() || group.fetching();
  return (
    <SettingsAnchor id={pinned ? 'pinned-memories' : 'automatic-memories'}>
      <SettingsSection>
        <SettingsRow
          label={pinned ? tr('Pinned memories') : tr('Automatic memories')}
          description={
            pinned
              ? tr(
                  'The model refers to these memories in every conversation. Use them for lasting preferences and standing rules.',
                )
              : tr(
                  'The model automatically extracts and saves important information from conversations, then looks it up and uses it when needed.',
                )
          }
          line={false}
          strongLabel
          disabled={disabled()}
          onPress={group.toggle}
          leading={
            <Icon name={pinned ? 'pin' : 'thinking'} color={disabled() ? C.muted : C.secondary} />
          }
          trailing={<Icon name={group.expanded() ? 'down' : 'right'} color={C.muted} />}
        />
        <If when={group.expanded()}>
          <SettingsSelect
            label={windowSize().width < 360 ? tr('Scope') : tr('Memory scope')}
            choices={owner.choices()}
            value={group.projectId()}
            change={group.chooseProject}
            disabled={waiting()}
            trailing={
              <SettingsButton
                icon="plus"
                iconOnly={windowSize().width < 540}
                label={tr('Add memory')}
                onPress={group.add}
                disabled={waiting() || !!group.editing() || !!group.problem()}
              />
            }
          />
          <If when={owner.projectsError()}>
            <SettingsProblem message={owner.projectsError()} retry={owner.refresh} />
          </If>
          <If when={group.problem()}>
            <SettingsProblem message={group.problem()} retry={owner.refresh} />
          </If>
          <If when={group.fetching() && !group.page()}>
            <SettingsSkeleton padded={false} rows={2} />
          </If>
          <If when={group.page()}>
            <If when={group.page()?.records.length === 0}>
              <SettingsRow
                tone="muted"
                label={pinned ? tr('No pinned memories yet.') : tr('No automatic memories yet.')}
              />
            </If>
            <Each of={group.page()?.records ?? []} key={(row) => row.id}>
              {(row) => {
                const selected = () => group.selected()?.id === row().id;
                return (
                  <SettingsRow
                    label={row().body}
                    selected={selected()}
                    strongLabel={selected()}
                    disabled={waiting()}
                    description={
                      pinned
                        ? undefined
                        : row().mode === 'auto_recall'
                          ? tr('Automatically maintained')
                          : tr('Manually maintained')
                    }
                    onPress={() => group.choose(row())}
                    trailing={
                      <If when={selected()}>
                        <Icon name="check" color={C.text} />
                      </If>
                    }
                  />
                );
              }}
            </Each>
            <If when={group.pageNumber() > 1 || !!group.page()?.next}>
              <View style={{ ...actions, justifyContent: 'center' }}>
                <RowLine />
                <SettingsButton
                  icon="back"
                  iconOnly
                  label={tr('Previous page')}
                  tone="quiet"
                  disabled={waiting() || group.pageNumber() === 1}
                  onPress={() => group.step(false)}
                />
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {tr('Page {page}', { page: group.pageNumber() })}
                </Text>
                <SettingsButton
                  icon="right"
                  iconOnly
                  label={tr('Next page')}
                  tone="quiet"
                  disabled={waiting() || !group.page()?.next}
                  onPress={() => group.step(true)}
                />
              </View>
            </If>
          </If>
          <If
            when={group.editing()}
            else={
              <If when={group.selected()}>
                <MemoryDetails owner={owner} group={group} />
              </If>
            }
          >
            <MemoryEditor owner={owner} group={group} />
          </If>
        </If>
      </SettingsSection>
    </SettingsAnchor>
  );
}

export function MemorySettings(props: { owner: MemorySettingsOwner }) {
  const owner = props.owner;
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
              label={tr('Enable memory')}
              description={tr(
                'Use saved memories in replies and save new memories from conversations.',
              )}
              checked={owner.enabled()}
              onPress={owner.toggle}
              disabled={owner.busy() || owner.loading()}
            />
          </SettingsSection>
          <MemorySection owner={owner} group={owner.always} />
          <MemorySection owner={owner} group={owner.automatic} />
        </If>
      </SettingsBody>
      <If when={owner.deleting()}>
        <SettingsConfirm
          title={tr('Delete this memory?')}
          body={tr(
            'Maka will stop using this memory and keep a matching record to prevent it from being saved again automatically.',
          )}
          confirm={tr('Delete memory')}
          destructive
          disabled={owner.busy()}
          onCancel={() => owner.deleting.set(null)}
          onConfirm={() =>
            void (owner.deleting()?.section === 'always' ? owner.always : owner.automatic).remove()
          }
        />
      </If>
      <If when={owner.discard.asking()}>
        <SettingsDiscard onKeep={owner.discard.keep} onDiscard={owner.discard.discard} />
      </If>
    </>
  );
}
