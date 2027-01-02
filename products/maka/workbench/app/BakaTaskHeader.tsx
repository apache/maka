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

import { computed, effect, Scroll, Text, View } from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  resolveHeaderControlStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Icon } from './Icon';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import { canHandOff, sameSession, workRef } from './bakaWorkbenchCore';
import { sessionKey } from './scopedRoots';
import { tr } from './locale';

type TaskProps = { work: BakaWorkbench; item(): WorkItem };

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

const labelStyle = () => ({
  ...SINGLE_LINE_TEXT,
  minWidth: 0,
  flexShrink: 1,
  fontSize: FONT_SIZES.small,
  lineHeight: 16,
});

export function BakaComputer(props: { work: BakaWorkbench; rootId: string }) {
  const theme = () => useResolvedTheme();
  const online = () => props.work.online(props.rootId);
  const label = () => {
    const computer = props.work.computerName(props.rootId);
    return online() ? computer : tr('{computer} is offline', { computer });
  };
  const color = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const raw = online() ? t.colors.secondary : t.colors.warning;
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(t.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <If
      when={
        props.rootId !== props.work.managerRootId() ||
        !online() ||
        props.work.computers().length > 1
      }
    >
      <Text
        tooltip={<Tooltip content={label()} />}
        style={{
          ...labelStyle(),
          maxWidth: 116,
          fontSize: FONT_SIZES.caption,
          color: color(),
        }}
      >
        {label()}
      </Text>
    </If>
  );
}

export function handoffLabel(work: BakaWorkbench, item: WorkItem) {
  return item.mode === 'direct'
    ? tr('Hand back to {name}', { name: work.appearance().displayName || tr('Baka') })
    : tr('Take over');
}

function TaskAction(props: { label: string; disabled: boolean; onPress(): void }) {
  const theme = () => useResolvedTheme();
  const textColor = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors.text,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <Button
      emphasis="quiet"
      accessibilityLabel={props.label}
      tooltip={props.label}
      tooltipPlacement="bottom"
      disabled={props.disabled}
      onPress={props.onPress}
      style={{ ...resolveHeaderControlStyle(theme()), flexShrink: 1, minWidth: 0 }}
    >
      <Text style={{ ...labelStyle(), color: textColor(), fontWeight: FONT_WEIGHTS.medium }}>
        {props.label}
      </Text>
    </Button>
  );
}

export function BakaTaskActions({ work, item }: TaskProps) {
  const theme = () => useResolvedTheme();
  const direct = () => item().mode === 'direct';
  const mutedColor = () =>
    resolveReadableToneForeground(theme().colors.muted, theme().surfaces.panel.background, theme());
  const secondaryColor = () =>
    resolveReadableToneForeground(
      theme().colors.secondary,
      theme().surfaces.panel.background,
      theme(),
    );
  return (
    <If when={item().members.some((member) => !member.archived)}>
      <View
        style={{
          minWidth: 0,
          flexShrink: 1,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          gap: 4,
        }}
      >
        <Icon name="conversation" size={15} color={mutedColor()} />
        <If when={item().members.length === 1}>
          <BakaComputer work={work} rootId={item().members[0]!.rootId} />
        </If>
        <If when={direct()}>
          <Text style={{ ...labelStyle(), fontSize: FONT_SIZES.caption, color: secondaryColor() }}>
            {tr('Manual')}
          </Text>
        </If>
        <TaskAction
          disabled={!work.enabled() || !canHandOff(item(), work.online)}
          label={handoffLabel(work, item())}
          onPress={() => work.setMode(item(), direct() ? 'delegated' : 'direct')}
        />
      </View>
    </If>
  );
}

export function BakaMemberStrip({ work, item }: TaskProps) {
  const theme = () => useResolvedTheme();
  return (
    <If when={item().members.length > 1}>
      <Scroll
        horizontal
        scrollbar={false}
        focusable={false}
        fadingEdgeLength={12}
        style={{ flexShrink: 0 }}
      >
        <View
          style={{
            flexDirection: 'row',
            gap: 4,
            paddingHorizontal: 8,
            paddingVertical: 4,
          }}
        >
          <Each of={item().members} key={sessionKey}>
            {(member) => {
              const ref = computed(() => workRef(member()));
              const selected = computed(() => sameSession(work.selected(), ref()));
              const online = () => work.online(ref().rootId);
              const status = computed(() => {
                const c = theme().colors;
                if (!online()) return { color: c.warning, label: tr('Offline') };
                if (member().failed) return { color: c.danger, label: tr('Failed') };
                if (member().waiting) return { color: c.warning, label: tr('Waiting') };
                if (member().working) return { color: c.accent, label: tr('Working') };
                return { color: c.muted, label: tr('Idle') };
              });
              const label = () => {
                const title =
                  ref().rootId === work.managerRootId()
                    ? member().title
                    : tr('{title} on {computer}', {
                        title: member().title,
                        computer: work.computerName(ref().rootId),
                      });
                return `${title} · ${status().label}`;
              };
              const titleColor = () => {
                const t = theme();
                const bg = t.surfaces.panel.background;
                const selBg = resolveOpaqueLayer(resolveSelectedRowStyle(t).backgroundColor, bg);
                return resolveReadableToneAcross(
                  selected() ? t.colors.text : t.colors.secondary,
                  selected()
                    ? [selBg]
                    : [
                        bg,
                        resolveOpaqueLayer(t.states.hover, bg),
                        resolveOpaqueLayer(t.states.press, bg),
                      ],
                  { dark: t.dark, highContrast: t.highContrast },
                );
              };
              return (
                <Button
                  ref={(node) =>
                    effect(() => {
                      if (selected()) node.reveal({ horizontal: 'nearest' });
                    })
                  }
                  selected={selected()}
                  disabled={!online()}
                  emphasis={selected() ? 'bare' : 'quiet'}
                  accessibilityLabel={label()}
                  tooltip={label()}
                  tooltipPlacement="bottom"
                  onPress={() => work.openMember(ref())}
                  style={{
                    height: 24,
                    minHeight: 24,
                    maxWidth: 268,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    ...(selected() ? resolveSelectedRowStyle(theme()) : {}),
                  }}
                >
                  <View
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: 3,
                      flexShrink: 0,
                      backgroundColor: status().color,
                    }}
                  />
                  <Text
                    style={{
                      ...labelStyle(),
                      color: titleColor(),
                      fontWeight: selected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    }}
                  >
                    {member().title}
                  </Text>
                  <BakaComputer work={work} rootId={ref().rootId} />
                </Button>
              );
            }}
          </Each>
        </View>
      </Scroll>
    </If>
  );
}
