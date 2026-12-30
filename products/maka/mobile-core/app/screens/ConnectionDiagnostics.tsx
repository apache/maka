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
import { showToast } from '../state/hostPool';
import { platform, Text, computed, effect, List, safeAreaInsets, signal, token, View } from 'nsh';
import { AlertDialog, NavPage } from 'nsh/base';
import { createTextCopy } from '../copyText';
import { tr } from '../locale';
import { recentSteps, clearConnectionLog } from '../state/connectionDiagnostics';
import {
  closed,
  failed,
  hostCode,
  copyLog,
  diagnosticFile,
  timeLabel,
  matchesStep,
  type ConnectionStep,
  type ConnectionEntry,
  type ConnectionFilter,
} from '../state/connectionHistory';
import { GroupHeader, GroupRow, Icon, InsetGroup, ScreenHeader, useLiquidGlass } from '../ui';
import { spacing, type } from '../theme/tokens';

function sourceName(source: ConnectionStep['source']) {
  switch (source) {
    case 'scan':
      return tr('Scan QR Code');
    case 'pair':
      return tr('Pairing request');
    case 'server':
      return tr('Maka Server');
    case 'serverManual':
      return tr('Maka Server') + ' · ' + tr('Reconnect');
    case 'saved':
      return tr('Reconnect');
    case 'automatic':
      return tr('Automatic reconnect');
    case 'catalog':
      return tr('First chat list subscription delivery');
    case 'host':
      return tr('Host');
    case 'background':
      return tr('Background refresh');
    case 'websocket':
      return tr('WebSocket');
  }
}

function stageName(stage: ConnectionStep['stage']) {
  switch (stage) {
    case 'channel':
      return tr('Host channel');
    case 'sendConnect':
      return tr('Send Connect');
    case 'waitConnected':
      return tr('Wait for Connected');
    case 'validate':
      return tr('Validate Connected');
    case 'directory':
      return tr('Computer directory');
    case 'route':
      return tr('Route selection');
    case 'install':
      return tr('Register connection');
    case 'enroll':
      return tr('Join Maka Server');
    case 'ticket':
      return tr('Pairing link');
    case 'firstWatchDelivery':
      return tr('First chat list subscription delivery');
    case 'probe':
      return tr('Check connection');
    case 'path':
      return tr('Path changed');
    case 'disconnect':
      return tr('Manual disconnect');
    case 'lost':
      return tr('Connection ended');
    case 'unpair':
      return tr('Unpair');
    case 'retired':
      return tr('Connection retired');
    case 'webSocket':
      return tr('WebSocket');
    case 'save':
      return tr('Save');
    case 'qr':
      return tr('Scan QR Code');
    case 'camera':
      return tr('Camera');
    case 'redeem':
      return tr('Pairing request');
    case 'pairInfo':
      return tr('Connection details');
    case 'endpoint':
      return tr('Local endpoint');
    case 'mirror':
      return tr('Server mirror');
  }
}

function result(step: ConnectionStep) {
  switch (step.outcome) {
    case 'timedOut':
      return tr('Connection timed out');
    case 'accessDenied':
      return tr('Access denied');
    case 'localAccessBlocked':
      return tr('Blocked by computer');
    case 'serverRevoked':
      return tr('Server access revoked');
    case 'serverNotAuthorized':
      return tr('Not authorized by Server');
    case 'transport':
      return tr('Connection error');
    case 'pairing':
      return tr('Pairing failed');
    case 'protocol':
      return tr('Protocol error');
    case 'io':
      return tr('I/O error');
    case 'tls':
      return tr('TLS error');
    case 'storage':
      return tr('Storage error');
    case 'invalid':
      return tr('Invalid QR code');
    case 'failed':
    case 'unknown':
      return tr('Failed');
  }
  if (closed(step)) return tr('Connection ended');
  return step.stage === 'install' ? tr('Connected') : tr('Completed');
}

function heading(step: ConnectionEntry) {
  const stage = stageName(step.stage);
  const title =
    !failed(step) && (closed(step) || step.stage === 'path') ? stage : result(step) + ' · ' + stage;
  return step.alias === undefined ? title : title + ' · ' + hostCode(step.alias);
}

function summary(step: ConnectionEntry) {
  const route =
    step.route === 'direct'
      ? tr('Direct')
      : step.route === 'relay'
        ? tr('Relay')
        : step.route === 'websocket'
          ? tr('WebSocket')
          : undefined;
  const source = sourceName(step.source);
  const elapsed =
    closed(step) || step.stage === 'path'
      ? tr('Connection age: {ms} ms', { ms: step.ms })
      : step.ms + ' ms';
  return [
    timeLabel(step.at),
    source === stageName(step.stage) || source === route || step.source === 'host'
      ? undefined
      : source,
    route,
    elapsed,
  ]
    .filter(Boolean)
    .join(' · ');
}

function detail(step: ConnectionEntry) {
  const lines = [summary(step)];
  if (step.stage === 'directory' && step.outcome === 'timedOut')
    lines.push(
      tr(
        'Directory refresh includes both the directory and health checks. This timeout does not identify which request failed.',
      ),
    );
  if (step.timings && step.timings.length > 1)
    for (const [phase, ms] of step.timings) lines.push(stageName(phase) + ' · ' + ms + ' ms');
  return lines.join('\n');
}

// Failure pages show only a short preview. Full history stays on one virtualized page.
export function ConnectionDiagnostics() {
  if (platform.os !== 'ios') return null;
  const open = signal(false);
  const preview = computed(() => recentSteps().slice(0, 4));
  return (
    <InsetGroup>
      <GroupRow
        title={tr('Diagnostics')}
        value={open() ? tr('Hide') : tr('Show')}
        divider={open()}
        onPress={() => open.update((v) => !v)}
      />
      <If when={open()}>
        <If when={!recentSteps().length}>
          <GroupRow title={tr('No connection attempts yet')} />
        </If>
        <Each of={preview()} key={(step) => step.sequence}>
          {(step, index) => (
            <GroupRow
              tabular
              title={heading(step())}
              subtitle={detail(step())}
              multiline
              divider={index() < preview().length - 1}
            />
          )}
        </Each>
      </If>
    </InsetGroup>
  );
}

const all: ConnectionFilter = { minutes: 0, status: 'all', kind: 'all' };

function choices<K extends keyof ConnectionFilter>(
  key: K,
  title: string,
  options: [ConnectionFilter[K], string][],
  filter: ConnectionFilter,
  select: (next: ConnectionFilter) => void,
) {
  const label = options.find(([value]) => value === filter[key])![1];
  return {
    active: filter[key] === all[key] ? null : label,
    menu: {
      label: title + ' · ' + label,
      submenu: options.map(([value, label]) => ({
        label,
        checked: filter[key] === value,
        onSelect: () => select({ ...filter, [key]: value }),
      })),
    },
  };
}

function RecordRow(props: {
  step: ConnectionEntry;
  open: boolean;
  toggle: () => void;
  divider?: boolean;
}) {
  const expandable = () =>
    (props.step.timings?.length ?? 0) > 1 ||
    (props.step.stage === 'directory' && props.step.outcome === 'timedOut');
  return (
    <GroupRow
      tabular
      title={heading(props.step)}
      multiline
      divider={props.divider}
      subtitle={props.open ? detail(props.step) : summary(props.step)}
      leading={
        <Icon
          name={failed(props.step) ? 'warning' : closed(props.step) ? 'clock' : 'checkCircle'}
          size={18}
          color={token(failed(props.step) ? 'destructive' : 'muted-foreground')}
        />
      }
      trailing={
        <If when={expandable()}>
          <Icon
            name={props.open ? 'chevronDown' : 'chevronRight'}
            size={16}
            color={token('muted-foreground')}
          />
        </If>
      }
      onPress={expandable() ? props.toggle : undefined}
    />
  );
}

export function NetworkLogScreen(props: { onBack: () => void }) {
  const copy = createTextCopy();
  const filter = signal(all);
  const expanded = signal<number | null>(null);
  const sharing = signal(false);
  const now = signal(Date.now());
  effect(() => {
    if (!filter().minutes) return;
    now.set(Date.now());
    const timer = setInterval(() => now.set(Date.now()), 10000);
    return () => clearInterval(timer);
  });
  const filters = computed(() => [
    choices(
      'minutes',
      tr('Time range'),
      [
        [0, tr('All')],
        [5, tr('Last 5 minutes')],
        [60, tr('Last hour')],
      ],
      filter(),
      filter.set,
    ),
    choices(
      'status',
      tr('Status'),
      [
        ['all', tr('All')],
        ['failed', tr('Failed')],
        ['ok', tr('Completed')],
        ['closed', tr('Connection ended')],
      ],
      filter(),
      filter.set,
    ),
    choices(
      'kind',
      tr('Connection'),
      [
        ['all', tr('All')],
        ['scan', tr('Pairing request')],
        ['server', tr('Maka Server')],
        ['reconnect', tr('Reconnect')],
        ['quic', tr('QUIC')],
        ['direct', tr('Direct')],
        ['relay', tr('Relay')],
        ['websocket', tr('WebSocket')],
        ['catalog', tr('First chat list subscription delivery')],
        ['background', tr('Background refresh')],
      ],
      filter(),
      filter.set,
    ),
  ]);
  const scope = () =>
    filters()
      .map((item) => item.active)
      .filter(Boolean)
      .join(' · ');
  const visible = computed(() =>
    recentSteps().filter((step) => matchesStep(step, filter(), now())),
  );
  const latest = computed(() => visible().find(failed));
  const remaining = computed(() => visible().filter((step) => step !== latest()));
  const exportLabel = () =>
    tr('Export: {scope} ({count})', { scope: scope() || tr('All'), count: visible().length });
  const share = async () => {
    if (sharing() || !visible().length) return;
    sharing.set(true);
    try {
      await iosAttachments.exportText('diagnostics', diagnosticFile(visible(), filter()));
    } catch {
      showToast(tr('Could not export diagnostics.'));
    } finally {
      sharing.set(false);
    }
  };
  const clear = async () => {
    const { action } = await AlertDialog.show({
      title: tr('Clear all diagnostic records?'),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'clear', label: tr('Clear'), role: 'destructive' },
      ],
    });
    if (action === 'clear') {
      expanded.set(null);
      clearConnectionLog();
    }
  };
  const toggle = (step: ConnectionEntry) =>
    expanded.update((id) => (id === step.sequence ? null : step.sequence));
  return (
    <NavPage
      title={tr('Diagnostics')}
      hidesBottomBarWhenPushed
      headerTransparent={useLiquidGlass()}
      headerBackgroundOnScroll={useLiquidGlass()}
      headerShadowVisible={false}
      ios={{
        headerRightItems: [
          {
            key: 'share',
            systemItem: 'share',
            label: exportLabel(),
            disabled: sharing() || !visible().length,
            onPress: () => void share(),
          },
          {
            key: 'more',
            symbol: 'ellipsis.circle',
            label: tr('More'),
            menu: [
              {
                label: tr('Copy'),
                symbol: 'doc.on.doc',
                disabled: !visible().length,
                onSelect: () => void copy(copyLog(visible()), tr('Copied')),
              },
              {
                label: tr('Clear'),
                symbol: 'trash',
                destructive: true,
                disabled: !recentSteps().length,
                onSelect: () => void clear(),
              },
            ],
          },
          {
            key: 'filter',
            symbol: scope()
              ? 'line.3.horizontal.decrease.circle.fill'
              : 'line.3.horizontal.decrease.circle',
            label: tr('Filter'),
            menu: [
              ...filters().map((item) => item.menu),
              {
                label: tr('Clear filters'),
                symbol: 'xmark.circle',
                disabled: !scope(),
                onSelect: () => filter.set(all),
              },
            ],
          },
        ],
      }}
      header={
        <ScreenHeader title={tr('Diagnostics')} backLabel={tr('Back')} onBack={props.onBack} />
      }
      style={{ flex: 1 }}
    >
      <Timeline />
    </NavPage>
  );
  function Timeline() {
    const insets = safeAreaInsets();
    return (
      <List
        each={remaining()}
        keyExtractor={(step) => String(step.sequence)}
        estimatedItemSize={68}
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        header={
          <View style={{ paddingTop: insets().top + spacing.pageX }}>
            <If when={scope()}>
              <Text
                style={{
                  ...type.footnote,
                  fontWeight: '600',
                  color: token('primary'),
                  marginHorizontal: spacing.pageX + 16,
                  marginBottom: spacing.pageX,
                }}
              >
                {exportLabel()}
              </Text>
            </If>
            <If when={latest()}>
              {(step) => (
                <InsetGroup header={tr('Latest failure')}>
                  <RecordRow
                    step={step()}
                    open={expanded() === step().sequence}
                    toggle={() => toggle(step())}
                  />
                </InsetGroup>
              )}
            </If>
            <If when={remaining().length}>
              <GroupHeader title={tr('Recent')} />
            </If>
            <If when={!visible().length}>
              <InsetGroup>
                <GroupRow
                  multiline
                  title={recentSteps().length ? tr('No matches') : tr('No connection attempts yet')}
                />
              </InsetGroup>
            </If>
          </View>
        }
        footer={<View style={{ height: insets().bottom + spacing.pageX }} />}
      >
        {(step, index) => {
          const top = () => (index() === 0 ? spacing.groupRadius : 0);
          const bottom = () => (index() === remaining().length - 1 ? spacing.groupRadius : 0);
          return (
            <View
              style={{
                marginHorizontal: spacing.pageX,
                backgroundColor: token('surface'),
                overflow: 'hidden',
                borderCurve: 'continuous',
                borderTopLeftRadius: top(),
                borderTopRightRadius: top(),
                borderBottomLeftRadius: bottom(),
                borderBottomRightRadius: bottom(),
              }}
            >
              <RecordRow
                step={step()}
                open={expanded() === step().sequence}
                toggle={() => toggle(step())}
                divider={!bottom()}
              />
            </View>
          );
        }}
      </List>
    );
  }
}
