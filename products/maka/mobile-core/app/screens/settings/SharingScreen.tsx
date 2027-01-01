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

import { iosAttachments } from 'maka/host';
import { effect, signal, untracked, lifecycle, platform } from 'nsh';
import { AlertDialog } from 'nsh/base';
import { showToast } from '../../state/hostPool';
import { Share } from 'nsh-extra';
import { tr, formatCount } from '../../locale';
import { GroupRow, InsetGroup } from '../../ui';
import { settingsRpc, settingsWork, LocalizedSettingsError } from '../../state/settings/rpc';
import { savePreference } from '../../state/settings/general';
import { CodeScanner } from '../../CodeScanner';
import { LinkPaste } from '../../ui/LinkPaste';
import {
  invite,
  acceptInvite,
  type Preview,
  type Grant,
  type Source,
} from '../../state/settings/shares';
import {
  SettingsForm,
  SettingSwitch,
  confirmSettingAction,
  type SettingsPageProps,
} from './SettingsForm';

export async function presentInvite(text: string | null, current: () => boolean) {
  if (!text) throw new LocalizedSettingsError('Invite unavailable. Refresh before reissuing.');
  const { action } = await AlertDialog.show({
    presentation: 'actionSheet',
    title: tr('Model sharing'),
    description: tr('Anyone with access can use the selected resources on this computer.'),
    actions: [
      ...(platform.os === 'ios' ? [{ id: 'copy', label: tr('Copy link') }] : []),
      { id: 'share', label: tr('Share link…') },
      { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
    ],
  });
  if (!current() || lifecycle() !== 'active') return;
  if (action === 'copy') {
    try {
      await iosAttachments.copyModelInvite(text);
    } catch (cause) {
      throw new LocalizedSettingsError('Copy failed', { cause });
    }
    if (current()) showToast(tr('Copied'));
  } else if (action === 'share') await Share.show({ text });
}

const states = {
  pending: 'Pending',
  active: 'Active',
  expired: 'Expired',
  exhausted: 'Quota reached',
  revoked: 'Revoked',
  online: 'Connected',
  offline: 'Offline',
  connecting: 'Connecting…',
  routeExpired: 'Reconnect required',
} as const;
function summary(item: Grant | Source | Preview) {
  const s = item.scopeSummary;
  const models =
    s.modelsMode === 'selected'
      ? tr('{count} connections · {models} models', {
          count: formatCount(s.connectionCount),
          models: formatCount(s.modelCount),
        })
      : tr(s.modelsMode === 'all' ? 'All models' : 'No models');
  const agents =
    s.externalMode === 'selected'
      ? tr('{count} external agents', { count: formatCount(s.externalCount) })
      : tr(s.externalMode === 'all' ? 'All external agents' : 'No external agents');
  const expires =
    'isSelf' in item
      ? item.grantExpiresAtMs
      : 'status' in item
        ? item.status === 'pending'
          ? item.inviteExpiresAtMs
          : item.grantExpiresAtMs
        : item.expiresAtMs;
  return [
    item.note,
    models,
    agents,
    'Tokens: ' +
      formatCount(item.tokensUsed) +
      ' / ' +
      (item.tokenLimit == null ? '∞' : formatCount(item.tokenLimit)),
    expires ? tr('Expires: {date}', { date: new Date(expires).toLocaleString() }) : '',
  ]
    .filter(Boolean)
    .join('\n');
}
export function SharingScreen(props: SettingsPageProps & { open: (shareId?: string) => void }) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration, work.writeGeneration);
  const read = () =>
    Promise.all([
      rpc.query('settings', 'assistantPreferences', {}),
      rpc.query('settings', 'listModelShares', {}),
    ]);
  const data = signal<Awaited<ReturnType<typeof read>> | null>(null);
  const load = async () => {
    const next = await read();
    if (work.canWrite()) data.set(next);
  };
  const run = (fn: () => Promise<void>) =>
    void work.run(fn, tr('Could not read or update settings.'));
  const reload = () => run(load);
  effect(() => {
    if (props.active?.() !== false) untracked(reload);
  });
  const pasted = signal('');
  const scanning = signal(false);
  const accept = (uri: string) => {
    scanning.set(false);
    if (props.active?.() === false || work.busy()) return;
    run(async () => {
      const applied = await acceptInvite(
        rpc,
        uri,
        () => work.canWrite() && lifecycle() === 'active',
        (preview) =>
          confirmSettingAction(
            tr('Confirm & Connect'),
            tr(preview.existingSourceId ? 'Reconnect' : 'Connect'),
            false,
            [
              preview.providerName.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, ''),
              preview.providerRootId,
              preview.shareId,
              summary(preview),
            ].join('\n'),
          ),
      );
      if (applied && work.canWrite()) await load();
    });
  };
  effect(() => {
    if (props.active?.() === false || lifecycle() !== 'active') {
      scanning.set(false);
      pasted.set('');
      return;
    }
    const raw = pasted();
    if (raw) {
      pasted.set('');
      untracked(() => accept(raw));
    }
  });
  const policy = [
    ['enabled', 'Share models with peer computers'],
    ['shareExternalAgents', 'Share external agents'],
    ['allowCoLocated', 'Share with local peers (WSL)'],
  ] as const;
  const change = (item: Grant | Source, reissue = false) =>
    run(async () => {
      const action = tr(
        reissue ? 'Reissue invite' : 'sourceId' in item ? 'Remove source' : 'Revoke access',
      );
      if (
        !(await confirmSettingAction(
          action,
          action,
          true,
          ('sourceId' in item ? item.providerName : item.consumerName) +
            '\n' +
            item.shareId +
            '\n' +
            summary(item),
        )) ||
        !work.canWrite()
      )
        return;
      if (reissue) {
        const text = await invite(rpc, { shareId: item.shareId });
        if (work.canWrite()) await presentInvite(text, work.canWrite);
      } else {
        const ok =
          'sourceId' in item
            ? (await rpc.mutate('settings', 'removeModelShareSource', { sourceId: item.sourceId }))
                .removed
            : (await rpc.mutate('settings', 'revokeModelShare', { shareId: item.shareId })).revoked;
        if (!ok) throw new LocalizedSettingsError('Refresh and try again.');
      }
      if (work.canWrite()) await load();
    });
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Model sharing')}
      ready={!!data()}
      work={work}
      reload={reload}
    >
      <InsetGroup>
        <Each of={policy} key={(p) => p[0]}>
          {(p) => (
            <SettingSwitch
              title={tr(p()[1])}
              divider
              checked={data()![0].remoteModelSharing[p()[0]]}
              disabled={work.busy()}
              change={(checked) =>
                run(async () => {
                  const current = data()![0];
                  const next = await savePreference(rpc, current.revision, {
                    kind: 'remote_model_sharing',
                    value: { ...current.remoteModelSharing, [p()[0]]: checked },
                  });
                  if (work.canWrite()) data.set([next.preferences, data()![1]]);
                })
              }
            />
          )}
        </Each>
        <GroupRow title={tr('Refresh')} onPress={reload} disabled={work.busy()} />
      </InsetGroup>
      <InsetGroup header={tr('Shared by this computer')}>
        <GroupRow
          title={tr('Create invite')}
          tone="primary"
          chevron
          onPress={() => props.open()}
          disabled={work.busy()}
        />
      </InsetGroup>
      <Each of={data()![1].shares.filter((g) => g.status !== 'revoked')} key={(g) => g.shareId}>
        {(g) => (
          <InsetGroup>
            <GroupRow
              title={(g().consumerName || g().shareId) + ' · ' + tr(states[g().status])}
              multiline
              subtitle={summary(g())}
              chevron
              disabled={work.busy()}
              onPress={() => props.open(g().shareId)}
              divider
            />
            <If when={g().status === 'pending'}>
              <GroupRow
                title={tr('Reissue invite')}
                disabled={work.busy()}
                onPress={() => change(g(), true)}
                divider
              />
            </If>
            <GroupRow
              title={tr('Revoke access')}
              tone="destructive"
              disabled={work.busy()}
              onPress={() => change(g())}
            />
          </InsetGroup>
        )}
      </Each>
      <InsetGroup header={tr('Shared with this computer')}>
        <If when={platform.os === 'ios'}>
          <LinkPaste link={pasted} disabled={work.busy() || props.active?.() === false} />
          <GroupRow
            title={tr(scanning() ? 'Cancel' : 'Scan QR Code')}
            tone="primary"
            disabled={work.busy()}
            onPress={() => scanning.set(!scanning())}
          />
          <If when={scanning() && lifecycle() === 'active'}>
            <CodeScanner
              active={scanning() && !work.busy()}
              style={{ height: 240 }}
              onScan={({ value }) => {
                if (scanning()) accept(value);
              }}
              onError={() => {
                scanning.set(false);
                work.error.set(tr('Camera could not start.'));
              }}
            />
          </If>
        </If>
        <Each of={data()![1].sources} key={(s) => s.sourceId}>
          {(s) => (
            <>
              <GroupRow
                title={
                  s().providerName +
                  ' · ' +
                  tr(states[s().state === 'active' ? s().connectionStatus : s().state])
                }
                subtitle={summary(s())}
                multiline
                divider
              />
              <GroupRow
                title={tr('Remove source')}
                tone="destructive"
                disabled={work.busy()}
                onPress={() => change(s())}
              />
            </>
          )}
        </Each>
      </InsetGroup>
    </SettingsForm>
  );
}
