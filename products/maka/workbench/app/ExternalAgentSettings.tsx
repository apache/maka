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
import { BrandIcon } from './BrandIcon';
import { computed, inputAction, platform, Text, View } from 'nsh';
import type { AgentExternalRuntime } from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  filterAcpCandidates,
  formatConnectedAcpSummary,
  needsAcpExecutionConsent,
  needsAcpSaveConsent,
  resolveConfiguredAcpCandidateId,
} from './externalAgentCore';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import { InlineSkeletonLine, SettingsSkeleton } from './Loading';
import { tr } from './locale';
import {
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { UsageLimits } from './UsageLimits';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsConsentCheck,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSwitch,
  SettingsTextArea,
} from './SettingsPage';

/** What an enabled agent needs before it can be used, or null when it is ready. */
function attention(value: AgentExternalRuntime) {
  if (value.installation.kind === 'not_found') return tr('Not installed');
  if (value.installation.kind === 'unsupported') return tr('Not supported on this device');
  if (value.installation.kind === 'error') return tr('Could not check installation');
  if (value.authentication.kind === 'unauthenticated') return tr('Sign in required');
  if (value.models.kind === 'ready') return null;
  if (
    value.models.kind === 'unsupported' &&
    value.installation.kind === 'available' &&
    (value.authentication.kind === 'authenticated' || value.authentication.kind === 'unsupported')
  )
    return null;
  if (value.authentication.kind === 'error' || value.authentication.kind === 'unknown')
    return tr('Could not verify sign-in');
  if (value.models.kind === 'unauthenticated') return tr('Sign in required');
  return tr('Models unavailable');
}

function runtimeDescription(owner: ExternalAgentSettingsOwner, id: string, enabled: boolean) {
  if (!enabled) return tr('Disabled');
  const status = owner.status(id);
  if (!status) {
    return owner.catalog()?.state.kind === 'workspace_required'
      ? tr('Choose a workspace to check status')
      : undefined;
  }
  if (status.installation.kind === 'not_found')
    return tr('Install and sign in using the native CLI.');
  if (status.installation.kind === 'unsupported' || status.installation.kind === 'error')
    return status.installation.detail;
  if (status.authentication.kind === 'unauthenticated')
    return (
      status.authentication.detail ||
      tr('Sign in using the agent’s native login. Maka does not manage these credentials.')
    );
  const version = status.installation.version || status.protocolVersion;
  if (status.models.kind === 'ready')
    return [version, tr('{count} models available', { count: status.models.count })]
      .filter(Boolean)
      .join(' · ');
  if (status.authentication.kind === 'error' || status.authentication.kind === 'unknown')
    return status.authentication.detail || version || undefined;
  if (status.models.kind === 'unauthenticated')
    return (
      status.models.detail ||
      tr('Sign in using the agent’s native login. Maka does not manage these credentials.')
    );
  if (status.models.kind === 'unsupported') return version || status.models.detail;
  if (status.models.kind === 'error') return status.models.detail;
  return version || undefined;
}

export function ExternalAgentSection(props: {
  owner: ExternalAgentSettingsOwner;
  query: string;
  runtimeId?: string;
}) {
  const owner = props.owner;
  const unavailable = () => {
    const state = owner.catalog()?.state;
    return owner.failure() ?? (state?.kind === 'unavailable' ? state.message : null);
  };
  const filtered = () => {
    if (props.runtimeId) return owner.runtimes().filter((item) => item.id === props.runtimeId);
    const visible = owner.runtimes().filter((item) => item.enabled || item.kind === 'acp');
    const query = props.query.trim().toLowerCase();
    return query
      ? visible.filter(
          (item) =>
            item.name.toLowerCase().includes(query) ||
            item.id.toLowerCase().includes(query) ||
            (item.kind === 'acp' && 'acp'.includes(query)),
        )
      : visible;
  };
  const showRefresh = computed(
    () => !props.runtimeId && owner.runtimes().some((runtime) => runtime.enabled),
  );
  const showSection = computed(
    () =>
      filtered().length > 0 || (!props.runtimeId && !props.query.trim() && owner.basis() !== null),
  );
  return (
    <>
      <If when={showSection()}>
        <SettingsAnchor
          id={props.runtimeId ? `external-agent-${props.runtimeId}` : 'external-agents'}
        >
          <SettingsSection
            title={props.runtimeId ? undefined : tr('External agents')}
            trailing={
              !props.runtimeId ? (
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <If when={showRefresh()}>
                    <SettingsButton
                      label={tr('Refresh')}
                      tone="quiet"
                      disabled={owner.disabled() || owner.checking()}
                      onPress={inputAction(owner.reload, owner.action())}
                    />
                  </If>
                  <SettingsButton
                    label={tr('Add ACP agent')}
                    tone="quiet"
                    disabled={owner.disabled()}
                    onPress={inputAction(owner.openAddAcp, owner.action())}
                  />
                </View>
              ) : undefined
            }
          >
            <Each of={filtered()} key={(runtime) => runtime.id}>
              {(runtime) => {
                const supportsUsage = () =>
                  runtime().enabled &&
                  (runtime().usageLimits || !!owner.status(runtime().id)?.usageLimits);
                return (
                  <SettingsSwitch
                    label={runtime().name}
                    tone={runtime().enabled ? undefined : 'muted'}
                    leading={<BrandIcon agent id={runtime().id} muted={!runtime().enabled} />}
                    description={runtimeDescription(owner, runtime().id, runtime().enabled)}
                    status={
                      runtime().enabled && owner.status(runtime().id)
                        ? (attention(owner.status(runtime().id)!) ?? undefined)
                        : undefined
                    }
                    detail={
                      <If
                        when={runtime().enabled && owner.checking() && !owner.status(runtime().id)}
                      >
                        <InlineSkeletonLine width={148} label={tr('Checking external agents…')} />
                      </If>
                    }
                    trailing={
                      <If when={runtime().kind === 'acp'}>
                        <SettingsButton
                          label={tr('Edit')}
                          tone="quiet"
                          disabled={owner.disabled()}
                          onPress={inputAction(owner.openEditAcp, {
                            ...owner.action(),
                            runtime: runtime().id,
                          })}
                        />
                      </If>
                    }
                    below={
                      <If when={supportsUsage()}>
                        <UsageLimits
                          target={() => ({
                            kind: 'external',
                            runtime: runtime().id,
                            sourceName: runtime().name,
                          })}
                        />
                      </If>
                    }
                    checked={runtime().enabled}
                    disabled={owner.disabled()}
                    onPress={
                      runtime().enabled
                        ? inputAction(owner.disable, { ...owner.action(), runtime: runtime().id })
                        : inputAction(owner.requestEnable, {
                            ...owner.action(),
                            runtime: runtime().id,
                          })
                    }
                  />
                );
              }}
            </Each>
            <If when={!props.runtimeId && filtered().length === 0}>
              <SettingsRow label={tr('No external ACP agents configured.')} tone="muted" />
            </If>
          </SettingsSection>
        </SettingsAnchor>
      </If>
      <If when={owner.loading() && !owner.basis()}>
        <SettingsSkeleton
          padded={false}
          rows={props.runtimeId ? 1 : 2}
          label={tr('Checking external agents…')}
        />
      </If>
      <If when={unavailable()}>
        <SettingsProblem
          message={unavailable()!}
          retry={
            owner.loading() || owner.writeBlocked()
              ? undefined
              : inputAction(owner.reload, owner.action())
          }
        />
      </If>
    </>
  );
}

export function CustomAcpAgentEditor(props: { owner: ExternalAgentSettingsOwner }) {
  const owner = props.owner;
  const theme = () => useResolvedTheme();
  const draft = () => owner.editor()!;
  const canSave = () =>
    !owner.writeBlocked() &&
    draft().name.trim().length > 0 &&
    draft().executable.trim().length > 0 &&
    !needsAcpSaveConsent(draft());
  const canTestConnection = () =>
    !owner.writeBlocked() &&
    owner.connectionTest().kind !== 'testing' &&
    draft().executable.trim().length > 0 &&
    !needsAcpExecutionConsent(draft());
  const filteredCandidates = () =>
    filterAcpCandidates(owner.discovery().candidates, owner.discovery().query);
  const showCandidateSearch = () =>
    draft().mode === 'add' &&
    !owner.discovery().loading &&
    (owner.discovery().candidates.length > 5 || owner.discovery().query.trim().length > 0);
  const connectedMessage = () => {
    const state = owner.connectionTest();
    return state.kind === 'connected'
      ? tr('Connected · {summary}', {
          summary: formatConnectedAcpSummary(state.protocolVersion, state.agent),
        })
      : '';
  };
  const failedMessage = () => {
    const state = owner.connectionTest();
    if (state.kind !== 'failed') return '';
    if (state.reason === 'not_found') return tr('Executable not found.');
    if (state.reason === 'unsupported') return tr('Unsupported ACP executable.');
    return tr('ACP connection failed.');
  };
  const failedDetail = () => {
    const state = owner.connectionTest();
    return state.kind === 'failed' ? (state.detail ?? undefined) : undefined;
  };
  return (
    <SettingsBody
      footerShown
      footer={
        <SettingsFormFooter
          section={draft().mode === 'add' ? tr('Add ACP agent') : tr('Edit ACP agent')}
          discard={owner.closeEditor}
          saveLabel={draft().mode === 'add' ? tr('Add ACP agent') : tr('Save')}
          save={inputAction(owner.saveAcp, owner.action())}
          canSave={canSave()}
          busy={owner.writeBlocked()}
          extra={
            <View
              style={{
                flex: 1,
                minWidth: 160,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 10,
              }}
            >
              <SettingsButton
                label={
                  owner.connectionTest().kind === 'testing' ? tr('Testing…') : tr('Test connection')
                }
                disabled={!canTestConnection()}
                onPress={inputAction(owner.testAcpConnection, owner.action())}
                style={platform.idiom === 'terminal' ? undefined : { minWidth: 126 }}
              />
              <If when={owner.connectionTest().kind === 'connected'}>
                <View
                  style={{
                    flex: 1,
                    minWidth: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <View style={{ flexShrink: 0 }}>
                    <Icon
                      name="statusSuccess"
                      size={14}
                      color={resolveSurfaceStatusForeground(theme(), 'group', 'success')}
                    />
                  </View>
                  <Text
                    style={[
                      {
                        fontSize: theme().typography.fontSizes.secondary,
                        lineHeight: proportionalLineHeight(
                          theme().typography.fontSizes.secondary,
                          theme().terminal,
                        ),
                        color: theme().surfaces.group.foregrounds.secondary,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, userSelect: 'text' },
                    ]}
                  >
                    {connectedMessage()}
                  </Text>
                </View>
              </If>
            </View>
          }
        />
      }
    >
      <If when={!!draft().error}>
        <InlineCallout tone="danger" message={draft().error!} />
      </If>
      <If when={showCandidateSearch()}>
        <SettingsSearch
          label={tr('Search ACP agents')}
          value={owner.discovery().query}
          change={(value) => owner.setAcpDiscoveryQuery({ ...owner.action(), value })}
        />
      </If>
      <If when={draft().mode === 'add'}>
        <SettingsSection
          title={tr('Detected ACP agents')}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <SettingsButton
                label={tr('Refresh')}
                tone="quiet"
                disabled={owner.disabled() || owner.discovery().loading}
                onPress={inputAction(owner.refreshAcpDiscovery, owner.action())}
              />
              <SettingsButton
                label={tr('Verify ACP support')}
                tone="quiet"
                disabled={
                  owner.disabled() ||
                  owner.discovery().loading ||
                  owner.discovery().candidates.length === 0
                }
                onPress={inputAction(owner.verifyAcpDiscovery, owner.action())}
              />
            </View>
          }
        >
          <If when={owner.discovery().loading}>
            <SettingsRow
              label={
                owner.discovery().verifying
                  ? tr('Verifying local ACP agents…')
                  : tr('Checking local ACP agents…')
              }
              tone="muted"
            />
          </If>
          <If when={!owner.discovery().loading && !!owner.discovery().error}>
            <InlineCallout tone="danger" message={owner.discovery().error!} />
          </If>
          <If
            when={
              !owner.discovery().loading &&
              !owner.discovery().error &&
              owner.discovery().candidates.length === 0
            }
          >
            <SettingsRow
              label={tr('No local ACP agents detected. Enter the command manually.')}
              tone="muted"
            />
          </If>
          <If
            when={
              !owner.discovery().loading &&
              !owner.discovery().verified &&
              owner.discovery().candidates.length > 0
            }
          >
            <SettingsRow
              label={tr(
                'Verification starts each detected agent locally to complete the ACP handshake.',
              )}
              tone="muted"
            />
          </If>
          <If
            when={
              !owner.discovery().loading &&
              !owner.discovery().error &&
              owner.discovery().candidates.length > 0 &&
              filteredCandidates().length === 0
            }
          >
            <SettingsRow label={tr('No matches.')} tone="muted" />
          </If>
          <Each
            of={filteredCandidates()}
            key={(candidate) => `${candidate.executable}\0${candidate.args.join('\0')}`}
          >
            {(candidate) => {
              const configuredId = () =>
                resolveConfiguredAcpCandidateId(candidate(), owner.runtimes());
              return (
                <SettingsRow
                  label={candidate().name}
                  description={[candidate().executable, ...candidate().args].join(' ')}
                  tone={configuredId() ? 'muted' : undefined}
                  trailing={
                    configuredId() ? (
                      <SettingsButton
                        label={tr('Edit')}
                        accessibilityLabel={tr('Edit {name}', { name: candidate().name })}
                        tone="quiet"
                        disabled={owner.disabled()}
                        onPress={inputAction(owner.openEditAcp, {
                          ...owner.action(),
                          runtime: configuredId()!,
                        })}
                      />
                    ) : (
                      <SettingsButton
                        label={tr('Use')}
                        accessibilityLabel={tr('Use {name}', { name: candidate().name })}
                        tone="quiet"
                        disabled={owner.disabled()}
                        onPress={inputAction(owner.useAcpCandidate, {
                          ...owner.action(),
                          candidate: candidate(),
                        })}
                      />
                    )
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>
      <SettingsSection title={tr('Agent command')}>
        <SettingsInput
          label={tr('Name')}
          value={draft().name}
          placeholder={tr('ACP agent')}
          autoFocus
          disabled={owner.writeBlocked()}
          change={(name) => owner.updateEditor({ name })}
        />
        <SettingsInput
          label={tr('Executable')}
          value={draft().executable}
          placeholder="/path/to/agent"
          disabled={owner.writeBlocked()}
          change={(executable) => owner.updateEditor({ executable })}
        />
        <SettingsInput
          label={tr('Arguments')}
          value={draft().argsText}
          placeholder="--acp"
          disabled={owner.writeBlocked()}
          change={(argsText) => owner.updateEditor({ argsText })}
        />
        <SettingsSwitch
          label={tr('Enabled')}
          checked={draft().enabled}
          disabled={owner.writeBlocked()}
          onPress={() => owner.updateEditor({ enabled: !draft().enabled })}
        />
      </SettingsSection>
      <SettingsSection title={tr('Environment variables')}>
        <SettingsTextArea
          label={tr('Environment variables')}
          value={draft().envText}
          placeholder="KEY=VALUE"
          lines={4}
          monospace
          disabled={owner.writeBlocked()}
          change={(envText) => owner.updateEditor({ envText })}
        />
      </SettingsSection>
      <If when={!draft().wasEnabled}>
        <SettingsSection title={tr('Permissions')}>
          <SettingsRow
            label={tr('Native full-access mode')}
            description={tr(
              'This agent runs in its native full-access mode. It can read and write files, run commands and access the network outside the Maka sandbox.',
            )}
            tone="muted"
          />
          <SettingsConsentCheck
            label={tr('I understand and accept these permissions')}
            accessibilityLabel={tr('I understand and accept the external agent permissions')}
            checked={draft().acknowledged}
            disabled={owner.writeBlocked()}
            onChange={() => owner.updateEditor({ acknowledged: !draft().acknowledged })}
          />
        </SettingsSection>
      </If>
      <If when={draft().mode === 'edit'}>
        <SettingsSection>
          <SettingsRow
            label={tr('Remove ACP agent')}
            description={tr('Delete this custom ACP agent configuration.')}
            trailing={
              <SettingsButton
                label={tr('Remove')}
                tone="danger"
                disabled={owner.writeBlocked()}
                onPress={inputAction(owner.requestRemoveAcp, {
                  ...owner.action(),
                  runtime: draft().id,
                })}
              />
            }
          />
        </SettingsSection>
      </If>
      <If when={owner.connectionTest().kind === 'failed'}>
        <InlineCallout tone="danger" message={failedMessage()} detail={failedDetail()} />
      </If>
    </SettingsBody>
  );
}

export function ExternalAgentConfirmation(props: { owner: ExternalAgentSettingsOwner }) {
  const owner = props.owner;
  const confirmation = () => owner.confirmation()!;
  return (
    <SettingsConfirm
      title={tr('Enable {name}', { name: confirmation().name })}
      titleIcon={<BrandIcon agent id={confirmation().runtime} />}
      body={tr(
        'This agent runs in its native full-access mode. It can read and write files, run commands and access the network outside the Maka sandbox.',
      )}
      note={tr('Other Maka permissions stay unchanged.')}
      confirm={tr('Confirm permissions and enable')}
      confirmDisabled={!confirmation().acknowledged}
      cancelAccessibilityLabel={tr('Cancel enabling external agents')}
      disabled={owner.disabled()}
      onConfirm={inputAction(owner.enable, owner.action())}
      onCancel={inputAction(owner.cancel, owner.action())}
    >
      <SettingsConsentCheck
        label={tr('I understand and accept these permissions')}
        accessibilityLabel={tr('I understand and accept the external agent permissions')}
        checked={confirmation().acknowledged}
        disabled={owner.disabled()}
        onChange={inputAction(owner.acknowledge, {
          ...owner.action(),
          value: !confirmation().acknowledged,
        })}
      />
    </SettingsConfirm>
  );
}

export function ExternalAgentRemoval(props: { owner: ExternalAgentSettingsOwner }) {
  const owner = props.owner;
  const target = () => owner.removeTarget()!;
  return (
    <SettingsConfirm
      title={tr('Remove {name}?', { name: target().name })}
      titleIcon={<BrandIcon agent id={target().id} />}
      body={tr(
        'Existing conversations will stay in history, but you will no longer be able to send new messages with this ACP agent.',
      )}
      confirm={tr('Remove')}
      destructive
      disabled={owner.writeBlocked()}
      onConfirm={inputAction(owner.confirmRemoveAcp, owner.action())}
      onCancel={inputAction(owner.cancelRemoveAcp, owner.action())}
    />
  );
}
