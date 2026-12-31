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

import { cleanup, Scroll, signal, Text, View } from 'nsh';
import { Popover } from 'nsh/base';
import type { AgentScheduledDetail } from '../../../../packages/plugin-sdk/src/index.js';
import { outcomeLabelKey } from './Automations';
import { discoveryOutcome } from './discoveryCore';
import { useOptionalHost } from './host';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { messageTime } from './localDayClock';
import { type MessageKey, tr } from './locale';
import {
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  controlStyle,
  dropdownMotionProps,
  floatingStyle,
  menuRowHoverStyle,
  quietFocusStyle,
  radius,
  sectionHeaderTextStyle,
  stateLayer,
  textTooltip,
} from './ui';

const SHOWN_CHECKS = 50;

type Check = {
  key: string;
  at: number | null;
  label: string;
  tone: 'quiet' | 'found' | 'failed' | 'running';
  sessionId: string | null;
};

function planChecks(detail: AgentScheduledDetail): Check[] {
  const discovery = detail.task.effect.kind === 'discovery';
  const running = detail.investigation;
  const checks: Check[] = running
    ? [
        {
          key: running.sessionId,
          at: null,
          label: tr(discovery ? 'Discovery investigating' : 'Running'),
          tone: 'running',
          sessionId: running.sessionId,
        },
      ]
    : [];
  for (const run of detail.task.runs.slice(0, SHOWN_CHECKS)) {
    if (running && run.sessionId === running.sessionId) continue;
    const outcome = discovery ? discoveryOutcome(run) : outcomeLabelKey(run.outcome);
    checks.push({
      key: run.id,
      at: run.at,
      label: tr(outcome),
      tone: run.outcome !== 'ok' ? 'failed' : outcome === 'Discovery no report' ? 'quiet' : 'found',
      sessionId: run.sessionId ?? null,
    });
  }
  return checks;
}

/** Every check of a scheduled plan, including the ones that had nothing to say in the Room. */
export function RoomPlanChecks(props: {
  planId: string;
  name: string;
  inspecting?(): string | null;
  onOpen(sessionId: string): void;
}) {
  const host = useOptionalHost();
  const open = signal(false);
  const checks = signal<{ rows: Check[]; empty: MessageKey } | null>(null);
  const list = () => checks()?.rows ?? [];
  const failed = signal(false);
  let request = 0;
  cleanup(() => {
    request++;
  });

  const load = async () => {
    const ticket = ++request;
    failed.set(false);
    try {
      const value = await host!.query('agent', 'schedules', { kind: 'get', taskId: props.planId });
      if (ticket !== request) return;
      const detail = value.kind === 'task' ? value.detail : null;
      checks.set(
        detail
          ? {
              rows: planChecks(detail),
              empty:
                detail.task.effect.kind === 'discovery'
                  ? 'Discovery no history'
                  : 'No runs recorded yet',
            }
          : { rows: [], empty: 'The plan was deleted' },
      );
    } catch {
      if (ticket === request) failed.set(true);
    }
  };
  const toneColor = (tone: Check['tone']) =>
    tone === 'failed' ? C.danger : tone === 'found' || tone === 'running' ? C.accent : C.muted;

  return (
    <If when={host !== null}>
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => {
          open.set(next);
          if (next) void load();
          else request++;
        }}
        placement="bottom"
        align="end"
        offset={4}
        margin={8}
        {...dropdownMotionProps('bottom', 'end')}
        popupStyle={{ ...floatingStyle(), width: 280, gap: 4 }}
        trigger={
          <Button
            accessibilityLabel={tr('Recent checks') + ' · ' + props.name}
            tooltip={textTooltip(() => tr('Recent checks'))}
            style={{
              ...controlStyle(),
              flexShrink: 0,
              minHeight: 24,
              height: 24,
              width: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: open() ? stateLayer('selected') : 'transparent',
            }}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="activity" size={13} color={open() ? C.accentText : C.muted} />
          </Button>
        }
      >
        <Text style={{ ...sectionHeaderTextStyle(), paddingHorizontal: 8, paddingTop: 4 }}>
          {tr('Recent checks')}
        </Text>
        <If when={failed()}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, padding: 8 }}>
            <Text style={{ ...captionTextStyle, color: C.muted, flex: 1 }}>
              {tr('Could not load recent checks')}
            </Text>
            <Button
              accessibilityLabel={tr('Retry')}
              onPress={() => void load()}
              style={controlStyle()}
            >
              <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
            </Button>
          </View>
        </If>
        <If when={!failed() && checks() === null}>
          <View style={{ padding: 8 }}>
            <LoadingIndicator />
          </View>
        </If>
        <If when={!failed() && checks() !== null && list().length === 0}>
          <Text style={{ ...captionTextStyle, color: C.muted, padding: 8 }}>
            {tr(checks()!.empty)}
          </Text>
        </If>
        <If when={!failed() && list().length > 0}>
          <Scroll style={{ maxHeight: 296 }} contentStyle={{ gap: 1 }}>
            <Each of={list()} key={(check) => check.key}>
              {(check) => {
                const time = () => {
                  const at = check().at;
                  return at === null ? check().label : messageTime(at);
                };
                const label = () => (check().at === null ? '' : check().label);
                const current = () =>
                  check().sessionId !== null && props.inspecting?.() === check().sessionId;
                return (
                  <Button
                    accessibilityLabel={[time(), label()].filter(Boolean).join(' · ')}
                    disabled={check().sessionId === null}
                    onPress={() => {
                      const id = check().sessionId;
                      if (id === null) return;
                      open.set(false);
                      props.onOpen(id);
                    }}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      minHeight: 28,
                      paddingHorizontal: 8,
                      borderRadius: radius(8),
                      backgroundColor: current() ? stateLayer('selected') : 'transparent',
                    }}
                    hoverStyle={menuRowHoverStyle()}
                    activeStyle={menuRowHoverStyle()}
                    focusStyle={quietFocusStyle()}
                  >
                    <View
                      accessibilityElementsHidden
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        flexShrink: 0,
                        backgroundColor: toneColor(check().tone),
                      }}
                    />
                    <Text
                      style={{
                        ...bodyTextStyle,
                        color: C.text,
                        flexShrink: 0,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      {time()}
                    </Text>
                    <Text
                      style={[
                        {
                          ...captionTextStyle,
                          color: check().tone === 'failed' ? C.danger : C.muted,
                          flex: 1,
                          minWidth: 0,
                          textAlign: 'right',
                        },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {label()}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </Scroll>
        </If>
      </Popover>
    </If>
  );
}
