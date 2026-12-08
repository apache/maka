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

import { SettingsAnchor } from './SettingsAnchor';
import { inputAction, List, platform, Text, View } from 'nsh';
import { currentLocale, tr } from './locale';
import type {
  DesktopCapability,
  ManagedInstance,
  SettingField,
  SettingValue,
} from '../../../../packages/plugin-sdk/src/index.js';
import { capabilityDescriptionKey, capabilityTitleKey } from './DesktopLeaseDialog';
import { desktopLeaseHost } from './desktopLeaseHost';
import { C, captionTextStyle, fontWeights, ink, PILL, radius } from './ui';
import { sameValue } from '../../../../plugins/shared/value';
import { entryLabel, groupEnabledState } from './pluginGrouping';
import {
  formatVersionLabel,
  groupInstalledVersion,
  isRemovablePluginGroup,
} from './pluginLifecycle';
import { pluginDescription, pluginTitle, settingCaption } from './pluginSettingsState.ts';
import type {
  MemberFields,
  PluginAction,
  PluginEntryGroup,
  PluginSettingsOwner,
  PluginSettingsTab,
} from './pluginSettingsState.ts';
import { CommunityPlugins } from './CommunityPlugins';
import { PluginIcon } from './PluginIcon';
import { ChoiceIndicator } from './ChoiceIndicator';
import { LoadingIndicator, SettingsSkeleton } from './Loading';
import { RootUiSettings } from './RootUiSettings';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsLede,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSegmented,
  SettingsSelect,
  SettingsSwitch,
  SettingsTextArea,
  settingsColumnStyle,
  settingsInset,
} from './SettingsPage';

const terminal = platform.idiom === 'terminal';

/** Whether a plugin is a quick tool, living in the quick launcher rather than in Maka itself. */
export type QuickToolCheck = (instance: ManagedInstance) => boolean;

function PluginsLoadingOrProblem(props: { owner: PluginSettingsOwner }) {
  const owner = props.owner;
  return (
    <SettingsBody>
      <If
        when={owner.loading()}
        else={<SettingsProblem retry={inputAction(owner.reload, owner.action())} />}
      >
        <SettingsSkeleton padded={false} sections={2} rows={3} label={tr('Reading plugins…')} />
      </If>
    </SettingsBody>
  );
}

export function PluginSettings(props: { owner: PluginSettingsOwner; quickTool: QuickToolCheck }) {
  const owner = props.owner;
  return (
    <>
      <If
        when={owner.selected()}
        else={
          <View style={{ flex: 1, minHeight: 0 }}>
            <View
              style={{
                ...settingsColumnStyle(),
                paddingBottom: terminal ? 16 : 4,
              }}
            >
              <View style={{ paddingHorizontal: settingsInset, alignItems: 'flex-start' }}>
                <View
                  style={{
                    flexDirection: 'row',
                    gap: terminal ? 4 : 2,
                    ...(terminal
                      ? {}
                      : { padding: 2, borderRadius: radius(PILL), backgroundColor: ink(0.055) }),
                  }}
                >
                  <Each<readonly [PluginSettingsTab, string]>
                    of={[
                      ['installed', tr('Installed')],
                      ['marketplace', tr('Marketplace')],
                    ]}
                    key={([id]) => id}
                  >
                    {(item) => {
                      const active = () => owner.tab() === item()[0];
                      return (
                        <SettingsButton
                          label={item()[1]}
                          selected={active()}
                          tone={active() ? undefined : 'quiet'}
                          onPress={() => owner.setTab(item()[0])}
                        />
                      );
                    }}
                  </Each>
                </View>
              </View>
            </View>
            <If
              when={owner.tab() === 'marketplace'}
              else={
                <If when={owner.inventory()} else={<PluginsLoadingOrProblem owner={owner} />}>
                  <Each of={[owner.navigation()]} key={(identity) => identity}>
                    {() => (
                      <PluginList
                        owner={owner}
                        request={owner.action()}
                        quickTool={props.quickTool}
                      />
                    )}
                  </Each>
                </If>
              }
            >
              <CommunityPlugins owner={owner} />
            </If>
          </View>
        }
      >
        <If when={owner.inventory()} else={<PluginsLoadingOrProblem owner={owner} />}>
          <Each of={[owner.navigation()]} key={(identity) => identity}>
            {() => {
              const request = owner.action();
              return (
                <If when={owner.editor()} else={<PluginDetail owner={owner} request={request} />}>
                  <PluginField owner={owner} request={request} />
                </If>
              );
            }}
          </Each>
        </If>
      </If>
      <If when={owner.discarding.asking()}>
        <SettingsDiscard
          name={owner.editor()?.field.label}
          onDiscard={owner.discarding.discard}
          onKeep={owner.discarding.keep}
        />
      </If>
      <If when={owner.confirmingRemove()}>
        <SettingsConfirm
          title={tr('Remove {name}?', {
            name: pluginTitle(owner.confirmingRemove()!.primary),
          })}
          body={tr(
            'This removes the plugin and all of its instances from this Host. Your other settings stay intact.',
          )}
          confirm={owner.removingGroup() ? tr('Removing…') : tr('Remove')}
          cancel={tr('Cancel')}
          destructive
          disabled={owner.disabled() || owner.removingGroup() !== null}
          error={owner.removeError() || undefined}
          onConfirm={() => void owner.confirmRemove()}
          onCancel={owner.cancelRemove}
        />
      </If>
    </>
  );
}

function PluginList(props: {
  owner: PluginSettingsOwner;
  request: PluginAction;
  quickTool: QuickToolCheck;
}) {
  const owner = props.owner;
  return (
    <SettingsBody>
      <SettingsSection>
        <RootUiSettings owner={owner.rootUi} />
      </SettingsSection>
      <If when={(owner.inventory()?.instances.length ?? 0) > 8 || owner.query()}>
        <SettingsSearch
          label={tr('Search Host plugins')}
          value={owner.query()}
          change={(value) => owner.query.set(value)}
        />
      </If>
      <SettingsAnchor id="maka-plugins">
        <PluginGroup
          owner={owner}
          request={props.request}
          title={tr('Maka plugins')}
          note={tr('Manage plugins for this connection. Your conversation and draft stay open.')}
          groups={owner.filteredGroups().filter((group) => !group.members.some(props.quickTool))}
        />
      </SettingsAnchor>
      <SettingsAnchor id="quick-tools">
        <PluginGroup
          owner={owner}
          request={props.request}
          title={tr('Quick tools')}
          note={tr(
            'Tools in the quick launcher. Their commands and settings are under Quick tools.',
          )}
          groups={owner.filteredGroups().filter((group) => group.members.some(props.quickTool))}
        />
      </SettingsAnchor>
      <If when={!owner.filteredGroups().length}>
        <SettingsSection>
          <SettingsRow label={tr('No matching plugins.')} tone="muted" />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function PluginGroup(props: {
  owner: PluginSettingsOwner;
  request: PluginAction;
  title: string;
  note: string;
  groups: PluginEntryGroup[];
}) {
  const owner = props.owner;
  return (
    <If when={props.groups.length > 0}>
      <SettingsSection title={props.title} note={props.note}>
        <Each<PluginEntryGroup> of={props.groups} key={(group) => group.id}>
          {(row) => {
            const primary = () => row().primary;
            const state = () => groupEnabledState(row().members);
            const updateInfo = () => owner.updateAvailableForGroup(row());
            return (
              <SettingsRow
                label={pluginTitle(primary())}
                leading={
                  <PluginIcon
                    icon={primary().presentation?.icon}
                    muted={state().allDisabled || state().allParentDisabled}
                  />
                }
                description={
                  pluginDescription(primary()) ||
                  (row().members.length > 1 ? row().baseName : primary().path.join(' / '))
                }
                tone={state().allDisabled ? 'muted' : undefined}
                status={
                  state().allParentDisabled
                    ? tr('Parent disabled')
                    : state().partial
                      ? tr('Partially enabled')
                      : updateInfo()
                        ? (updateInfo()!.transition ?? tr('Update available'))
                        : undefined
                }
                accessibilityLabel={tr('Open plugin {name}', { name: pluginTitle(primary()) })}
                opens
                disabled={owner.disabled()}
                onPress={inputAction(owner.open, {
                  request: props.request,
                  instance: primary().instance,
                })}
              />
            );
          }}
        </Each>
      </SettingsSection>
    </If>
  );
}

function PluginDetail(props: { owner: PluginSettingsOwner; request: PluginAction }) {
  const owner = props.owner;
  const request = props.request;
  const group = () => owner.selectedGroup()!;
  const plugin = () => group().primary;
  const members = () => group().members;
  const state = () => groupEnabledState(members());
  const locked = () => owner.disabled() || (!state().allEnabled && state().allParentDisabled);
  const allStructural = () => members().every((member) => member.structural);
  const installedVersion = () => groupInstalledVersion(group());
  const communityRepo = () => owner.communityRepoForGroup(group());
  const communitySlug = () => owner.communitySlugForGroup(group());
  const updateInfo = () => owner.updateAvailableForGroup(group());
  const feedback = () => {
    const current = owner.updateFeedback();
    return current?.groupId === group().id ? current : null;
  };
  const checking = () => owner.checkingUpdate() === group().id;
  const updating = () => {
    const slug = communitySlug();
    const active = owner.updatingCommunity();
    return !!slug && !!active && active.toLowerCase() === slug.toLowerCase();
  };
  const canInstallUpdate = () =>
    Boolean(updateInfo() || (feedback()?.kind === 'verify' && communityRepo()?.installable));
  const removable = () => isRemovablePluginGroup(group());
  const locationText = () =>
    members().length > 1
      ? `${group().baseName} (${members().map(entryLabel).join(' · ')})`
      : plugin().path.join(' / ');
  const packageText = () => {
    const revisions = new Set(members().map((member) => member.package.revision));
    if (revisions.size <= 1) return `${plugin().package.id} · ${plugin().package.revision}`;
    return `${plugin().package.id} · ${members()
      .map((member) => `${entryLabel(member)}:${member.package.revision.slice(0, 14)}`)
      .join(', ')}`;
  };
  const capabilities = () => {
    const items: { instance: ManagedInstance; cap: DesktopCapability; key: string }[] = [];
    for (const member of members()) {
      for (const cap of member.desktopCapabilities ?? []) {
        items.push({
          instance: member,
          cap,
          key: `${JSON.stringify(member.instance)}:${cap}`,
        });
      }
    }
    return items;
  };
  const visibleSections = (): MemberFields[] => {
    const detail = owner.detailFields();
    if (!detail) return [];
    if (detail.kind === 'nested') {
      return [{ instance: detail.instance, page: detail.page }];
    }
    if (detail.pages.length <= 1) return detail.pages;
    const nonEmpty = detail.pages.filter((entry) => entry.page.fields.length > 0);
    return nonEmpty.length > 0 ? nonEmpty : [detail.pages[0]];
  };
  return (
    <SettingsBody>
      <If when={pluginDescription(plugin())}>
        <SettingsLede>{pluginDescription(plugin())!}</SettingsLede>
      </If>
      <SettingsSection
        note={tr(
          'Saved configuration · revision {revision}. Enabled shows the saved setting. Changes may take a moment to apply.',
          { revision: String(owner.inventory()!.source.revision) },
        )}
      >
        <SettingsSwitch
          label={tr('Enabled')}
          status={
            state().allParentDisabled
              ? tr('Enable the parent plugin before enabling this child.')
              : state().partial
                ? tr('Partially enabled')
                : undefined
          }
          checked={state().allEnabled}
          disabled={locked()}
          onPress={inputAction(owner.toggle, { request, enabled: !state().allEnabled })}
        />
        <SettingsRow label={tr('Location')} description={locationText()} />
        <If when={installedVersion()}>
          <SettingsRow
            label={tr('Version')}
            description={formatVersionLabel(installedVersion())!}
          />
        </If>
        <SettingsRow label={tr('Package')} description={packageText()} />
      </SettingsSection>
      <If when={communitySlug()}>
        <SettingsSection title={tr('Updates')}>
          <SettingsRow
            label={updateInfo() ? tr('Update available') : tr('Updates')}
            description={
              updating()
                ? tr('Updating…')
                : checking()
                  ? tr('Checking…')
                  : updateInfo()
                    ? (updateInfo()!.transition ?? tr('Update available'))
                    : feedback()
                      ? feedback()!.text
                      : installedVersion()
                        ? formatVersionLabel(installedVersion())!
                        : communitySlug()!
            }
            tone={feedback()?.kind === 'error' ? 'danger' : undefined}
            trailing={
              <If
                when={updating()}
                else={
                  <If
                    when={checking()}
                    else={
                      <If
                        when={canInstallUpdate()}
                        else={
                          <SettingsButton
                            label={tr('Check for updates')}
                            disabled={owner.disabled()}
                            onPress={() => void owner.checkGroupUpdate(group(), currentLocale())}
                          />
                        }
                      >
                        <SettingsButton
                          label={tr('Update')}
                          tone="primary"
                          disabled={owner.disabled()}
                          onPress={() => {
                            const slug = communitySlug();
                            if (slug) void owner.updateCommunity(slug, group());
                          }}
                        />
                      </If>
                    }
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <LoadingIndicator size={14} label={tr('Checking…')} />
                      <Text style={{ ...captionTextStyle, color: C.secondary }}>
                        {tr('Checking…')}
                      </Text>
                    </View>
                  </If>
                }
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <LoadingIndicator size={14} label={tr('Updating…')} />
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Updating…')}</Text>
                </View>
              </If>
            }
          />
        </SettingsSection>
      </If>
      <If when={capabilities().length > 0}>
        <SettingsSection title={tr('Desktop capabilities')}>
          <Each<{ instance: ManagedInstance; cap: DesktopCapability; key: string }>
            of={capabilities()}
            key={(entry) => entry.key}
          >
            {(entry) => {
              const activeLease = () =>
                desktopLeaseHost.activeForInstance(entry().instance.instance, entry().cap);
              return (
                <SettingsRow
                  strongLabel
                  label={tr(capabilityTitleKey(entry().cap))}
                  description={tr(capabilityDescriptionKey(entry().cap))}
                  detail={
                    <If when={activeLease()}>
                      <Text style={{ ...captionTextStyle, color: C.secondary }}>
                        {activeLease()!.summary}
                      </Text>
                    </If>
                  }
                  trailing={
                    <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontWeight: fontWeights.medium,
                          color: activeLease() ? C.success : C.muted,
                        }}
                      >
                        {activeLease() ? tr('Active') : tr('desktopLeases.inactive')}
                      </Text>
                      <If when={activeLease()}>
                        <SettingsButton
                          label={tr('Revoke')}
                          tone="danger"
                          onPress={() => void desktopLeaseHost.revoke(activeLease()!.leaseId)}
                        />
                      </If>
                    </View>
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>
      <If when={allStructural()}>
        <SettingsLede>{tr('Open a plugin in this group to edit its settings.')}</SettingsLede>
      </If>
      <Each<MemberFields>
        of={visibleSections()}
        key={(entry) => `${JSON.stringify(entry.instance.instance)}:${entry.page.path.join('/')}`}
      >
        {(section) => {
          const page = () => section().page;
          const targetInstance = () => section().instance;
          const title = () => {
            if (page().path.length) {
              return `${tr('Configuration')} / ${page().path.join(' / ')}`;
            }
            return visibleSections().length > 1
              ? `${tr('Configuration')} · ${entryLabel(targetInstance())}`
              : tr('Configuration');
          };
          return (
            <SettingsSection title={title()}>
              <List
                viewport="parent"
                each={page().fields}
                keyExtractor={(field) => field.key}
                estimatedItemSize={52}
                onLoadMore={() => void owner.loadMore(request, targetInstance().instance)}
              >
                {(item) => (
                  <Each<SettingField> of={[item()]} key={(field) => field.key}>
                    {(row) => {
                      const field = row();
                      const isGroup = ['object', 'array'].includes(field.kind);
                      return (
                        <SettingsRow
                          label={field.label}
                          description={
                            isGroup
                              ? field.kind === 'array'
                                ? tr('List')
                                : tr('Group')
                              : field.editable
                                ? settingCaption(field.value)
                                : tr('Read only or private')
                          }
                          accessibilityLabel={
                            isGroup
                              ? tr('Open plugin group {name}', { name: field.label })
                              : tr('Edit plugin setting {name}', { name: field.label })
                          }
                          opens
                          disabled={owner.disabled() || !field.editable}
                          onPress={
                            isGroup
                              ? inputAction(owner.group, {
                                  request,
                                  key: field.key,
                                  instance: targetInstance().instance,
                                })
                              : inputAction(owner.edit, {
                                  request,
                                  key: field.key,
                                  instance: targetInstance().instance,
                                })
                          }
                        />
                      );
                    }}
                  </Each>
                )}
              </List>
              <If when={!page().fields.length}>
                <SettingsRow label={tr('No editable fields in this group.')} tone="muted" />
              </If>
            </SettingsSection>
          );
        }}
      </Each>
      <If when={!allStructural() && visibleSections().length === 0 && !owner.loading()}>
        <SettingsProblem retry={inputAction(owner.reload, request)} />
      </If>
      <If when={removable()}>
        <SettingsSection>
          <SettingsRow
            label={tr('Remove plugin')}
            description={tr(
              'This removes the plugin and all of its instances from this Host. Your other settings stay intact.',
            )}
            trailing={
              <SettingsButton
                label={tr('Remove')}
                tone="danger"
                disabled={
                  owner.disabled() ||
                  owner.removingGroup() !== null ||
                  owner.checkingUpdate() !== null
                }
                onPress={() => owner.requestRemove(group())}
              />
            }
          />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function PluginField(props: { owner: PluginSettingsOwner; request: PluginAction }) {
  const owner = props.owner,
    request = props.request;
  const field = owner.editor()!.field;
  const value = () => owner.editor()?.value ?? null;
  const change = (next: SettingValue | null) => owner.change({ request, value: next });
  const typed = () =>
    value()?.kind === 'text' || value()?.kind === 'number'
      ? (value() as { text: string }).text
      : '';
  const special = (choice: SettingValue | null, label: string) => (
    <SettingsRow
      label={label}
      leading={
        <ChoiceIndicator
          kind="radio"
          checked={sameValue(value(), choice)}
          disabled={owner.disabled()}
        />
      }
      selected={sameValue(value(), choice)}
      disabled={owner.disabled()}
      onPress={() => change(choice)}
    />
  );
  return (
    <SettingsBody
      footer={
        <SettingsFormFooter
          saveLabel={tr('Save Host plugin setting')}
          canSave={!owner.disabled()}
          busy={owner.busy()}
          save={inputAction(owner.save, { request, value: value() })}
          cancel={owner.cancel}
        />
      }
    >
      <If when={field.description}>
        <SettingsLede>{field.description!}</SettingsLede>
      </If>
      <SettingsSection title={field.label}>
        <If when={field.options.length > 0}>
          <SettingsSelect
            label={tr('Value')}
            value={value() === null ? null : JSON.stringify(value())}
            disabled={owner.disabled()}
            choices={field.options.map((choice) => ({
              value: JSON.stringify(choice),
              title: settingCaption(choice),
            }))}
            change={(text) => change(JSON.parse(text) as SettingValue)}
          />
        </If>
        <If when={field.options.length === 0 && field.kind === 'text'}>
          <SettingsTextArea
            label={tr('Plugin value {name}', { name: field.label })}
            value={typed()}
            lines={4}
            autoFocus
            disabled={owner.disabled()}
            change={(text) => change({ kind: 'text', text })}
          />
        </If>
        <If when={field.options.length === 0 && field.kind === 'number'}>
          <SettingsInput
            label={tr('Plugin value {name}', { name: field.label })}
            description={tr('Enter a number. Decimal text is kept exactly.')}
            value={typed()}
            autoFocus
            disabled={owner.disabled()}
            change={(text) => change({ kind: 'number', text })}
          />
        </If>
        <If when={field.options.length === 0 && field.kind === 'boolean'}>
          <SettingsSegmented
            label={tr('Value')}
            value={
              value()?.kind === 'boolean' ? String((value() as { value: boolean }).value) : null
            }
            disabled={owner.disabled()}
            choices={[
              { value: 'false', title: tr('Off') },
              { value: 'true', title: tr('On') },
            ]}
            change={(choice) => change({ kind: 'boolean', value: choice === 'true' })}
          />
        </If>
        <If when={field.nullable}>{special({ kind: 'null' }, tr('Set null'))}</If>
        <If when={!field.required}>{special(null, tr('Remove explicit value'))}</If>
      </SettingsSection>
    </SettingsBody>
  );
}
