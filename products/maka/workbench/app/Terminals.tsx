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

import { appUpdater } from './appUpdater';
import { tr } from './locale';
import { computed, inputAction, List, Scroll, signal, Text, View } from 'nsh';
import type { ResourceUpdate } from '../../../../packages/plugin-sdk/src/index.js';
import { terminalRunning, terminalStatus, type TerminalsModel } from './terminalState';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { SettingsButton } from './SettingsPage';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlStyle,
  controlHoverStyle,
  quietFocusStyle,
  radius,
  textTooltip,
} from './ui';

type TerminalRow = ReturnType<TerminalsModel['entries']>[number];

export function PersonalTerminals(props: {
  model: TerminalsModel;
  cwd?: string;
  open(entry: ResourceUpdate): void;
}) {
  const model = props.model;
  const hasShell = () => model.shells().length > 0;
  return (
    <View testID="shell-strip" style={{ gap: 4, flexShrink: 0 }}>
      <If
        when={hasShell()}
        else={
          <If
            when={!model.error() && !model.pending().length && model.opening()}
            else={
              <View style={{ gap: 8, paddingVertical: 16, alignItems: 'center' }}>
                <Icon name="terminal" size={20} color={C.muted} />
                <If when={props.cwd}>
                  <Directory path={props.cwd!} />
                </If>
                <StartTerminal model={model} iconOnly={false} />
              </View>
            }
          >
            <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Starting shell…')}</Text>
          </If>
        }
      >
        <View style={{ flexDirection: 'row', gap: 4, alignItems: 'center', flexShrink: 0 }}>
          <Scroll horizontal focusable={false} style={{ flex: 1, minWidth: 0 }}>
            <View style={{ flexDirection: 'row', gap: 4 }}>
              <Each of={model.shells()} key={(row) => row.value().result.ref}>
                {(row) => {
                  const entry = () => row().value();
                  const ref = entry().result.ref;
                  const name = () => tr('Shell {number}', { number: String(row().number) });
                  const selected = () => model.selectedShellRef() === ref;
                  const busy = () => model.closingAll() || model.closing().has(ref);
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        borderRadius: radius(6),
                        backgroundColor: selected() ? C.pressed : 'transparent',
                      }}
                    >
                      <Button
                        selected={selected()}
                        disabled={busy()}
                        accessibilityLabel={name()}
                        onPress={() => props.open(entry())}
                        style={{ paddingLeft: 8, paddingRight: 4, paddingVertical: 5 }}
                        focusStyle={quietFocusStyle()}
                      >
                        <Text
                          style={{ ...captionTextStyle, color: selected() ? C.text : C.secondary }}
                        >
                          {name()}
                        </Text>
                      </Button>
                      <Button
                        accessibilityLabel={tr('Close {name}', { name: name() })}
                        tooltip={textTooltip(() => tr('Close {name}', { name: name() }))}
                        disabled={busy()}
                        onPress={inputAction(model.closeShell, {
                          sessionId: entry().sessionId,
                          ref,
                        })}
                        style={{
                          width: 24,
                          height: 24,
                          alignItems: 'center',
                          justifyContent: 'center',
                          borderRadius: radius(4),
                        }}
                        hoverStyle={controlHoverStyle()}
                        activeStyle={{ backgroundColor: C.pressed }}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="close" size={12} color={C.muted} />
                      </Button>
                    </View>
                  );
                }}
              </Each>
            </View>
          </Scroll>
          <StartTerminal model={model} iconOnly />
        </View>
      </If>
      <If
        when={
          (!appUpdater.isInstalling() && Boolean(model.error())) ||
          (model.known() && model.pending().length > 0)
        }
      >
        <InlineCallout
          tone={!appUpdater.isInstalling() && model.error() ? 'danger' : 'info'}
          message={
            (!appUpdater.isInstalling() && model.error()) || tr('Checking terminal command status…')
          }
          action={
            !appUpdater.isInstalling() && model.error()
              ? { label: tr('Refresh'), onPress: inputAction(model.refresh, null) }
              : undefined
          }
        />
      </If>
    </View>
  );
}

function Directory(props: { path: string }) {
  return (
    <Text
      tooltip={textTooltip(() => props.path)}
      style={[
        { ...codeTextStyle, maxWidth: '100%', color: C.muted },
        { numberOfLines: 1, textOverflow: 'ellipsis' },
      ]}
    >
      {props.path}
    </Text>
  );
}

function StartTerminal(props: { model: TerminalsModel; iconOnly: boolean }) {
  const model = props.model;
  return (
    <SettingsButton
      onPress={inputAction(model.start, null)}
      disabled={
        model.closingAll() || model.starting() || !model.known() || !!model.pending().length
      }
      accessibilityLabel={tr('New terminal')}
      label={model.starting() ? tr('Starting shell…') : tr('New terminal')}
      tone={props.iconOnly ? 'quiet' : 'primary'}
      icon="plus"
      iconOnly={props.iconOnly}
    />
  );
}

export function AgentTerminals(props: {
  model: TerminalsModel;
  running: readonly TerminalRow[];
  finished: readonly TerminalRow[];
  open(entry: ResourceUpdate): void;
}) {
  const expanded = signal(false);
  type Item = { kind: 'finished' } | { kind: 'entry'; row: TerminalRow };
  const items = computed<Item[]>(() => [
    ...props.running.map((row) => ({ kind: 'entry' as const, row })),
    ...(props.finished.length > 0 ? [{ kind: 'finished' as const }] : []),
    ...(expanded() ? props.finished.map((row) => ({ kind: 'entry' as const, row })) : []),
  ]);
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 4 }}>
      <If when={!appUpdater.isInstalling() && Boolean(props.model.error()) && items().length > 0}>
        <InlineCallout
          tone="danger"
          message={props.model.error()}
          action={{ label: tr('Refresh'), onPress: inputAction(props.model.refresh, null) }}
        />
      </If>
      <If
        when={!appUpdater.isInstalling() && Boolean(props.model.error()) && items().length === 0}
        else={
          <>
            <If when={items().length === 0 && !props.model.error()}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {props.model.loading() ? tr('Reading terminals…') : tr('No commands')}
              </Text>
            </If>
            <List
              each={items()}
              keyExtractor={(item) =>
                item.kind === 'entry' ? item.row.value().result.ref : item.kind
              }
              estimatedItemSize={48}
              accessibilityLabel={tr('Agent commands')}
              style={{ flex: 1, minHeight: 0 }}
            >
              {(item) => {
                const current = item();
                if (current.kind === 'finished')
                  return (
                    <Button
                      accessibilityLabel={tr('Finished commands')}
                      onPress={() => expanded.set(!expanded())}
                      style={{
                        ...controlStyle(),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                      }}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon name={expanded() ? 'down' : 'right'} size={14} color={C.secondary} />
                      <Text style={{ ...captionTextStyle, color: C.text }}>
                        {tr('Finished commands')}
                      </Text>
                    </Button>
                  );
                return <AgentTerminalRow entry={current.row.value()} open={props.open} />;
              }}
            </List>
          </>
        }
      >
        <RegionEmptyError
          compact
          tone="danger"
          icon="terminal"
          title={props.model.error()}
          retry={inputAction(props.model.refresh, null)}
        />
      </If>
    </View>
  );
}

function AgentTerminalRow(props: { entry: ResourceUpdate; open(entry: ResourceUpdate): void }) {
  const result = () => props.entry.result;
  const title = () => result().cmd || tr('Terminal');
  return (
    <Button
      onPress={inputAction(props.open, props.entry)}
      accessibilityLabel={tr('Open terminal {name}', { name: title() })}
      tooltip={textTooltip(title)}
      style={{
        ...controlStyle(),
        borderRadius: radius(8),
        minHeight: 48,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
      }}
      focusStyle={quietFocusStyle()}
    >
      <Icon name="terminal" size={16} color={C.secondary} />
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text style={[{ ...codeTextStyle, color: C.text }, { numberOfLines: 1 }]}>{title()}</Text>
        <Text
          style={{ ...captionTextStyle, color: terminalRunning(props.entry) ? C.text : C.muted }}
        >
          {terminalStatus(result().status)}
        </Text>
      </View>
      <Icon name="right" size={14} color={C.muted} />
    </Button>
  );
}
