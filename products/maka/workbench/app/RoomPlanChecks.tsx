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
import {
  Button,
  FONT_SIZES,
  dropdownMotionConfig,
  resolveControlStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSecondaryTextStyle,
  resolveSectionHeaderStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { AgentScheduledDetail } from '../../../../packages/plugin-sdk/src/index.js';
import { outcomeLabelKey } from './Automations';
import { discoveryOutcome } from './discoveryCore';
import { useOptionalHost } from './host';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { messageTime } from './localDayClock';
import { type MessageKey, tr } from './locale';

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
  const theme = () => useResolvedTheme();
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
    tone === 'failed'
      ? theme().colors.danger
      : tone === 'found' || tone === 'running'
        ? theme().colors.accent
        : theme().colors.muted;
  const floatingTone = (role: 'muted' | 'accentText' | 'danger') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const raw = role === 'danger' ? t.colors.danger : t.surfaces.floating.foregrounds[role];
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.surfaces.floating.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const triggerTone = (active: boolean) => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      active ? t.colors.accentText : t.colors.muted,
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(t.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const dropdown = () => dropdownMotionConfig(theme(), 'bottom', 'end');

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
        popupStartingStyle={dropdown().popupStartingStyle}
        popupEndingStyle={dropdown().popupEndingStyle}
        popupStyle={{
          ...resolveFloatingSurfaceStyle(theme()),
          ...dropdown().popupTransitionStyle,
          width: 280,
          gap: 4,
        }}
        trigger={
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Recent checks') + ' · ' + props.name}
            tooltip={tr('Recent checks')}
            style={{
              ...resolveControlStyle(theme()),
              flexShrink: 0,
              minHeight: 24,
              height: 24,
              width: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: open() ? theme().states.selected : 'transparent',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="activity" size={13} color={triggerTone(open())} />
          </Button>
        }
      >
        <Text
          style={{
            ...resolveSectionHeaderStyle(theme(), 'floating'),
            paddingHorizontal: 8,
            paddingTop: 4,
          }}
        >
          {tr('Recent checks')}
        </Text>
        <If when={failed()}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, padding: 8 }}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: floatingTone('muted'),
                flex: 1,
              }}
            >
              {tr('Could not load recent checks')}
            </Text>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Retry')}
              onPress={() => void load()}
              style={resolveControlStyle(theme())}
            >
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: floatingTone('accentText'),
                }}
              >
                {tr('Retry')}
              </Text>
            </Button>
          </View>
        </If>
        <If when={!failed() && checks() === null}>
          <View style={{ padding: 8 }}>
            <LoadingIndicator />
          </View>
        </If>
        <If when={!failed() && checks() !== null && list().length === 0}>
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: floatingTone('muted'),
              padding: 8,
            }}
          >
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
                    emphasis="bare"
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
                      justifyContent: 'flex-start',
                      gap: 8,
                      minHeight: 28,
                      paddingHorizontal: 8,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: current()
                        ? theme().surfaces.floating.states.selected
                        : 'transparent',
                    }}
                    hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                    activeStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                    focusStyle={resolveFocusRingStyle(theme())}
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
                        fontSize: FONT_SIZES.body,
                        lineHeight: theme().terminal ? 16 : 20,
                        color: theme().surfaces.floating.foregrounds.text,
                        flexShrink: 0,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      {time()}
                    </Text>
                    <Text
                      style={[
                        {
                          ...resolveSecondaryTextStyle(theme()),
                          color:
                            check().tone === 'failed'
                              ? floatingTone('danger')
                              : floatingTone('muted'),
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
