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
import { resolveBakaDisplayName } from './bakaAppearance';
import { Icon } from './Icon';
import type { BakaWorkbench, WorkItem } from './bakaWorkbench';
import { canHandOff, sameSession, workRef } from './bakaWorkbenchCore';
import { sessionKey } from './scopedRoots';
import { tr } from './locale';
import {
  Button,
  C,
  fontSizes,
  fontWeights,
  headerControlStyle,
  radius,
  selectedRowStyle,
  singleLineText,
  textTooltip,
} from './ui';

type TaskProps = { work: BakaWorkbench; item(): WorkItem };

const labelStyle = () => ({
  ...singleLineText,
  minWidth: 0,
  flexShrink: 1,
  fontSize: fontSizes.small,
  lineHeight: 16,
});

export function BakaComputer(props: { work: BakaWorkbench; rootId: string }) {
  const online = () => props.work.online(props.rootId);
  const label = () => {
    const computer = props.work.computerName(props.rootId);
    return online() ? computer : tr('{computer} is offline', { computer });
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
        tooltip={textTooltip(label)}
        style={{
          ...labelStyle(),
          maxWidth: 116,
          fontSize: fontSizes.caption,
          color: online() ? C.secondary : C.warning,
        }}
      >
        {label()}
      </Text>
    </If>
  );
}

export function handoffLabel(work: BakaWorkbench, item: WorkItem) {
  return item.mode === 'direct'
    ? tr('Hand back to {name}', {
        name: resolveBakaDisplayName(work.appearance().displayName, tr('Baka')),
      })
    : tr('Take over');
}

function TaskAction(props: { label: string; disabled: boolean; onPress(): void }) {
  return (
    <Button
      accessibilityLabel={props.label}
      tooltip={textTooltip(() => props.label, 'bottom')}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{ ...headerControlStyle(), flexShrink: 1, minWidth: 0 }}
    >
      <Text style={{ ...labelStyle(), color: C.text, fontWeight: fontWeights.medium }}>
        {props.label}
      </Text>
    </Button>
  );
}

export function BakaTaskActions({ work, item }: TaskProps) {
  const direct = () => item().mode === 'direct';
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
        <Icon name="conversation" size={15} color={C.muted} />
        <If when={item().members.length === 1}>
          <BakaComputer work={work} rootId={item().members[0]!.rootId} />
        </If>
        <If when={direct()}>
          <Text style={{ ...labelStyle(), fontSize: fontSizes.caption, color: C.secondary }}>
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
  return (
    <If when={item().members.length > 1}>
      <Scroll horizontal scrollbar={false} focusable={false} style={{ flexShrink: 0 }}>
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
                if (!online()) return { color: C.warning, label: tr('Offline') };
                if (member().failed) return { color: C.danger, label: tr('Failed') };
                if (member().waiting) return { color: C.warning, label: tr('Waiting') };
                if (member().working) return { color: C.accent, label: tr('Working') };
                return { color: C.muted, label: tr('Idle') };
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
              return (
                <Button
                  ref={(node) =>
                    effect(() => {
                      if (selected()) node.reveal({ horizontal: 'nearest' });
                    })
                  }
                  selected={selected()}
                  disabled={!online()}
                  surface={selected() ? 'bare' : 'quiet'}
                  accessibilityLabel={label()}
                  tooltip={textTooltip(label, 'bottom')}
                  onPress={() => work.openMember(ref())}
                  style={{
                    height: 24,
                    maxWidth: 268,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    paddingHorizontal: 8,
                    borderRadius: radius(8),
                    ...(selected() ? selectedRowStyle() : {}),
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
                      color: selected() ? C.text : C.secondary,
                      fontWeight: selected() ? fontWeights.medium : fontWeights.regular,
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
