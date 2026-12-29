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

import { computed, type JSX, Scroll, signal, Text, View, windowSize } from 'nsh';
import { Popover } from 'nsh/base';
import { type BakaSessionSnapshot, visualState, workbenchAvatar } from './bakaAvatarState';
import { BakaAppearancePanel } from './BakaAppearancePanel';
import { BakaRestartDialog } from './BakaRestart';
import { BakaAvatarView } from './BakaSidebarAvatar';
import type { BakaWorkbench } from './bakaWorkbench';
import { standbyWsl, WslComputerRow, type WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import { DialogHeader, ModalDialog } from './ModalDialog';
import { formatCount } from './numberFormat';
import {
  Button,
  C,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  isDark,
  lineWidth,
  menuRowStyle,
  selectedRowStyle,
  singleLineText,
  textTooltip,
  useBakaNavigation,
} from './ui';

const capsuleTop = 12;
const avatarSize = 38;

export function bakaCapsuleLayout(work: BakaWorkbench, rootId: string) {
  const computers = work.computers();
  const multi = computers.length > 1;
  const showAvatar = work.appearance(rootId).showCapsuleAvatar;
  const bodyHeight = multi ? 42 : 32;
  const overlap = multi ? 8 : 6;
  const height = bodyHeight + (showAvatar ? avatarSize - overlap : 0);
  return {
    computers,
    multi,
    showAvatar,
    bodyHeight,
    overlap,
    height,
    inset: capsuleTop + height + 6,
  };
}

export type BakaChatActions = {
  empty(): boolean;
  model(): string;
  chooseModel(): void;
  discovery(close: () => void): JSX.Element;
  trajectory(): void;
  toggleInspector(): void;
  role(): { name: string; open(): void } | undefined;
};

function OnlineDot(props: { online: boolean }) {
  return (
    <View
      style={{
        width: 6,
        height: 6,
        borderRadius: 3,
        backgroundColor: props.online ? C.success : C.muted,
      }}
    />
  );
}

function Shortcut(props: { icon: IconName; label: string; onPress(): void }) {
  return (
    <Button accessibilityLabel={props.label} style={menuRowStyle()} onPress={props.onPress}>
      <Icon name={props.icon} size={16} color={C.secondary} />
      <Text
        style={{ ...singleLineText, flexShrink: 1, color: C.text, fontSize: fontSizes.secondary }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

export function BakaCapsule(props: {
  work: BakaWorkbench;
  layout: ReturnType<typeof bakaCapsuleLayout>;
  selfSession: BakaSessionSnapshot | null;
  openChoiceCount: number;
  fleet: WorkspaceBrowserFleet;
  rootId: string;
  inspectorInset?: number;
  chat: BakaChatActions;
  memory(): void;
  notes?: () => void;
  restart(): Promise<void>;
}) {
  const { work, rootId } = props;
  const navigation = useBakaNavigation()!;
  const panel = signal<'menu' | 'appearance' | 'discovery' | 'restart' | null>(null);
  const popoverOpen = () => panel() === 'menu';
  const close = () => panel.set(null);
  const run = (action: () => void) => {
    close();
    action();
  };
  const boardWidth = signal(0);
  const width = signal(0);
  const centeredWidth = () => width() - 2 * (boardWidth() + 16);
  const minimumWidth = () =>
    Math.min(activity() ? 176 : 68, Math.max(0, width() - boardWidth() - 24));
  const multi = () => props.layout.multi;
  const state = computed(() =>
    multi()
      ? work.visualState(rootId)
      : visualState(workbenchAvatar(work.items(), props.selfSession, false, props.openChoiceCount)),
  );
  const activity = computed(() => {
    if (multi() || !work.online(rootId)) return null;
    if (state() === 'working') return { label: tr('Working'), color: C.accent };
    if (state() === 'waiting' || (state() === 'idle' && work.pendingCount(rootId) > 0))
      return { label: tr('Waiting on you'), color: C.warning };
    return null;
  });
  const name = () => work.appearance(rootId).displayName || tr('Baka');
  const label = () =>
    multi()
      ? tr('{title} on {computer}', { title: name(), computer: work.computerName(rootId) })
      : activity()
        ? `${name()} · ${activity()!.label}`
        : name();
  const status = () => {
    if (!work.online(rootId)) return tr('Offline');
    switch (state()) {
      case 'idle':
        return tr('Idle');
      case 'working':
        return tr('Working');
      case 'waiting':
        return tr('Your call');
      case 'error':
        return tr('Error');
    }
  };
  const menu = () => {
    const standby = () => standbyWsl(props.fleet.roots(), props.fleet.wslEnvs());
    const wsl = computed(
      () =>
        new Map(
          props.fleet
            .roots()
            .filter((root) => root.kind === 'wsl')
            .map((root) => [root.rootId, root]),
        ),
    );
    const start = (distro: string) => run(() => props.fleet.activateWslForBaka!(distro));
    return (
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} fadingEdgeLength={10}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 8,
            paddingVertical: 4,
            gap: 6,
          }}
        >
          <Text
            style={{
              ...singleLineText,
              flex: 1,
              fontSize: fontSizes.body,
              fontWeight: fontWeights.semibold,
              color: C.text,
            }}
          >
            {name()}
          </Text>
          <Text
            style={{
              fontSize: fontSizes.small,
              color: state() === 'error' ? C.danger : C.secondary,
            }}
          >
            {status()}
          </Text>
        </View>
        <Button
          style={menuRowStyle()}
          accessibilityLabel={props.chat.model()}
          tooltip={textTooltip(props.chat.model)}
          onPress={() => run(props.chat.chooseModel)}
        >
          <Icon name="cpu" size={16} color={C.secondary} />
          <Text
            style={{
              ...singleLineText,
              flex: 1,
              color: C.secondary,
              fontSize: fontSizes.small,
            }}
          >
            {props.chat.model()}
          </Text>
          <Icon name="right" size={14} color={C.muted} />
        </Button>
        <View
          style={{
            borderTopWidth: lineWidth(),
            borderTopColor: C.lineSoft,
            paddingVertical: 4,
          }}
        >
          <Each of={props.layout.computers} key={(computer) => computer.rootId}>
            {(computer) => {
              const id = computer().rootId;
              const current = id === rootId;
              const pending = computed(() => work.pendingCount(id));
              const distro = () => {
                const root = wsl().get(id);
                return !root?.connecting &&
                  root?.state !== 'reconnecting' &&
                  root?.wslDistro !== props.fleet.activatingBakaWsl?.()
                  ? root?.wslDistro
                  : undefined;
              };
              const title = () =>
                [
                  computer().name,
                  computer().online ? tr('Online') : tr('Offline'),
                  pending() ? tr('{count} waiting on you', { count: pending() }) : null,
                ]
                  .filter(Boolean)
                  .join(' · ');
              return (
                <Button
                  accessibilityLabel={title()}
                  tooltip={textTooltip(title)}
                  selected={current}
                  disabled={!computer().online && !distro()}
                  onPress={() => {
                    if (!computer().online) return start(distro()!);
                    close();
                    if (!current) void work.openBakaOn(id);
                  }}
                  style={{
                    ...menuRowStyle(),
                    paddingVertical: 4,
                    ...(current ? selectedRowStyle() : {}),
                  }}
                >
                  <BakaAvatarView
                    appearance={work.appearance(id)}
                    state={current ? state() : work.visualState(id)}
                    size={28}
                  />
                  <Text
                    style={{
                      ...singleLineText,
                      flex: 1,
                      fontSize: fontSizes.secondary,
                      color: C.text,
                    }}
                  >
                    {computer().name}
                  </Text>
                  <OnlineDot online={computer().online} />
                  <If when={pending() > 0}>
                    <Text
                      style={{
                        fontSize: fontSizes.small,
                        color: C.accentText,
                        fontWeight: fontWeights.medium,
                      }}
                    >
                      {formatCount(pending())}
                    </Text>
                  </If>
                  <If when={current}>
                    <Icon name="check" size={14} color={C.secondary} />
                  </If>
                </Button>
              );
            }}
          </Each>
          <Each of={standby()} key={(env) => env.distro}>
            {(env) => (
              <WslComputerRow
                env={env()}
                activating={props.fleet.activatingBakaWsl?.() === env().distro}
                disabled={
                  env().wslVersion === 1 || props.fleet.activatingBakaWsl?.() === env().distro
                }
                onPress={() => start(env().distro)}
              />
            )}
          </Each>
        </View>
        <View style={{ borderTopWidth: lineWidth(), borderTopColor: C.lineSoft, paddingTop: 4 }}>
          <Shortcut icon="edit" label={tr('Appearance')} onPress={() => panel.set('appearance')} />
          <Shortcut icon="thinking" label={tr('Memory')} onPress={() => run(props.memory)} />
          <If when={props.notes}>
            <Shortcut icon="note" label={tr('Notes')} onPress={() => run(props.notes!)} />
          </If>
          <Shortcut
            icon="activity"
            label={tr('Proactive discovery')}
            onPress={() => panel.set('discovery')}
          />
          <If when={props.chat.role()}>
            <Shortcut
              icon="user"
              label={props.chat.role()!.name}
              onPress={() => run(props.chat.role()!.open)}
            />
          </If>
          <If when={!props.chat.empty()}>
            <Shortcut
              icon="queue"
              label={tr('Trajectory')}
              onPress={() => run(props.chat.trajectory)}
            />
            <Shortcut
              icon="inspector"
              label={tr('Toggle session details')}
              onPress={() => run(props.chat.toggleInspector)}
            />
          </If>
          <Shortcut
            icon="refresh"
            label={tr('Start Baka over')}
            onPress={() => panel.set('restart')}
          />
        </View>
      </Scroll>
    );
  };
  return (
    <View
      onLayout={({ bounds }) => width.set(bounds.size.width)}
      style={{
        position: 'absolute',
        top: capsuleTop,
        left: 0,
        right: props.inspectorInset ?? 0,
        height: props.layout.height,
        zIndex: 5,
        pointerEvents: 'box-none',
        alignItems: 'center',
      }}
    >
      <View
        style={{
          position: 'absolute',
          end: 12,
          top: (props.layout.bodyHeight - 28) / 2,
          pointerEvents: 'box-none',
        }}
        onLayout={({ bounds }) => boardWidth.set(bounds.size.width)}
      >
        {navigation.board()}
      </View>
      <Popover
        open={popoverOpen()}
        onOpenChange={({ open }) => panel.set(open ? 'menu' : null)}
        placement="bottom"
        align="center"
        offset={6}
        margin={8}
        {...dropdownMotionProps('bottom', 'center')}
        style={{
          maxWidth: Math.min(224, Math.max(minimumWidth(), centeredWidth())),
          marginEnd: Math.max(0, minimumWidth() - centeredWidth()),
        }}
        popupStyle={{
          ...floatingStyle(),
          width: 336,
          maxHeight: Math.min(496, windowSize().height - 96),
        }}
        trigger={
          <Button
            testID="baka-capsule"
            accessibilityLabel={label()}
            selected={popoverOpen()}
            style={{
              maxWidth: '100%',
              alignItems: 'center',
              borderRadius: props.layout.bodyHeight / 2,
            }}
          >
            <If when={props.layout.showAvatar}>
              <View
                testID="baka-capsule-avatar"
                style={{ pointerEvents: 'none', marginBottom: -props.layout.overlap }}
              >
                <BakaAvatarView
                  appearance={work.appearance(rootId)}
                  state={state()}
                  size={avatarSize}
                />
              </View>
            </If>
            <View
              testID="baka-capsule-body"
              macos={{
                backdrop: {
                  material: isDark() ? 'hudWindow' : 'headerView',
                  blending: 'withinWindow',
                },
              }}
              ios={{ backdropMaterial: isDark() ? 'thin' : 'ultraThin' }}
              style={{
                maxWidth: '100%',
                height: props.layout.bodyHeight,
                flexDirection: 'row',
                borderRadius: props.layout.bodyHeight / 2,
                borderWidth: lineWidth(),
                borderColor: isDark() ? '#ffffff1f' : '#14182014',
                backdropFilter: isDark()
                  ? 'blur(20px) saturate(160%) brightness(0.92)'
                  : 'blur(20px) saturate(180%) brightness(1.06)',
                backgroundColor: isDark() ? '#1418204d' : '#ffffff30',
                boxShadow: isDark()
                  ? 'inset 0 1px 0 #ffffff24, 0 6px 20px #00000059'
                  : 'inset 0 1px 0 #ffffffb3, 0 4px 16px #0c121c14',
                paddingHorizontal: centeredWidth() < 96 ? 8 : 14,
                justifyContent: 'center',
                alignItems: 'center',
                pointerEvents: 'none',
              }}
            >
              <View style={{ flexShrink: 1, minWidth: 0, alignItems: 'center', gap: 1 }}>
                <View
                  style={{ flexDirection: 'row', alignItems: 'center', maxWidth: '100%', gap: 3 }}
                >
                  <Text
                    style={{
                      ...singleLineText,
                      flexShrink: 1,
                      fontSize: fontSizes.secondary,
                      lineHeight: 16,
                      fontWeight: fontWeights.semibold,
                      color: C.text,
                    }}
                  >
                    {name()}
                  </Text>
                  <If when={activity()}>
                    {(active) => (
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 4,
                          marginStart: 3,
                          flexShrink: 1,
                          minWidth: 0,
                        }}
                      >
                        <View
                          style={{
                            width: 5,
                            height: 5,
                            borderRadius: 3,
                            backgroundColor: active().color,
                          }}
                        />
                        <Text
                          style={{
                            ...singleLineText,
                            flexShrink: 1,
                            fontSize: fontSizes.small,
                            color: C.secondary,
                          }}
                        >
                          {active().label}
                        </Text>
                      </View>
                    )}
                  </If>
                  <Icon name="down" color={C.secondary} size={13} />
                </View>
                <If when={multi()}>
                  <View
                    style={{ flexDirection: 'row', alignItems: 'center', maxWidth: '100%', gap: 4 }}
                  >
                    <OnlineDot online={work.online(rootId)} />
                    <Text
                      style={{
                        ...singleLineText,
                        flexShrink: 1,
                        fontSize: fontSizes.micro,
                        lineHeight: 12,
                        color: C.secondary,
                      }}
                    >
                      {work.computerName(rootId)}
                    </Text>
                  </View>
                </If>
              </View>
            </View>
          </Button>
        }
      >
        {menu()}
      </Popover>
      <If when={panel() === 'appearance'}>
        <ModalDialog size="alert" onCancel={close} accessibilityLabel={tr('Appearance')}>
          <DialogHeader title={tr('Appearance')} detail={work.computerName(rootId)} />
          <Scroll style={{ flexShrink: 1, minHeight: 0 }} fadingEdgeLength={10}>
            <BakaAppearancePanel work={work} rootId={rootId} initialState={state()} close={close} />
          </Scroll>
        </ModalDialog>
      </If>
      <If when={panel() === 'discovery'}>{props.chat.discovery(close)}</If>
      <BakaRestartDialog open={panel() === 'restart'} close={close} restart={props.restart} />
    </View>
  );
}
