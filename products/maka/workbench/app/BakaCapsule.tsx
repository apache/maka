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

import { computed, platform, Scroll, signal, Text, View, windowSize } from 'nsh';
import { Popover, Presence } from 'nsh/base';
import { type BakaSessionSnapshot, visualState, workbenchAvatar } from './bakaAvatarState';
import { bakaCapsuleColors, bakaCapsuleLayout } from './bakaCapsuleLayout';
import { resolveBakaDisplayName } from './bakaAppearance';
import { BakaAppearancePanel } from './BakaAppearancePanel';
import { BakaRestartDialog } from './BakaRestart';
import { BakaAvatarView } from './BakaSidebarAvatar';
import type { BakaWorkbench } from './bakaWorkbench';
import { standbyWsl, WslComputerRow, type WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import { DialogHeader, ModalDialog } from './ModalDialog';
import { headerInsets } from './chrome';
import { formatCount } from './numberFormat';
import {
  Button,
  C,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  headerControlStyle,
  isDark,
  lineWidth,
  menuRowStyle,
  motion,
  selectedRowStyle,
  readingMotion,
  singleLineText,
  textTooltip,
  useBakaNavigation,
} from './ui';

export { bakaCapsuleLayout };

export type BakaChatActions = {
  empty(): boolean;
  reading(): 'chat' | 'trajectory';
  trajectory(): void;
  backToChat(): void;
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

function Divider() {
  return <View style={{ height: lineWidth(), backgroundColor: C.lineSoft, marginVertical: 4 }} />;
}

function Shortcut(props: { icon: IconName; label: string; disabled?: boolean; onPress(): void }) {
  return (
    <Button
      accessibilityLabel={props.label}
      disabled={props.disabled}
      style={menuRowStyle()}
      onPress={props.onPress}
    >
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
  sidebarDocked?: boolean;
  chat: BakaChatActions;
  memory(): void;
  notes?: () => void;
  restart(): Promise<void>;
}) {
  const { work, rootId } = props;
  const navigation = useBakaNavigation()!;
  const panel = signal<'menu' | 'appearance' | 'restart' | null>(null);
  const popoverOpen = () => panel() === 'menu';
  const hovered = signal(false);
  const pressed = signal(false);
  const active = () => pressed() || popoverOpen();
  const glassTransition = () =>
    platform.idiom === 'terminal'
      ? undefined
      : `colors ${active() ? motion.press : hovered() ? motion.hoverIn : motion.hoverOut}ms ${motion.easeOut}`;
  const close = () => panel.set(null);
  const run = (action: () => void) => {
    close();
    action();
  };
  const boardWidth = signal(0);
  const width = signal(0);
  const insets = computed(() => headerInsets(props.sidebarDocked === false, false, 12, 12));
  const startOffset = () => insets().marginLeft ?? insets().marginRight ?? 0;
  const backLabelWidth = 120;
  const backSpace = (capsule: number) => (width() - capsule) / 2 - 16 - startOffset();
  const capsuleWidth = () => {
    const back = Math.max(32, Math.min(backLabelWidth, backSpace(80)));
    const side = Math.max(boardWidth(), startOffset() + back);
    return Math.min(224, Math.max(0, width() - 2 * (side + 16)));
  };
  const backWidth = () => Math.max(0, backSpace(capsuleWidth()));
  const colors = computed(() => bakaCapsuleColors(isDark()));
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
  const name = () => resolveBakaDisplayName(work.appearance(rootId).displayName, tr('Baka'));
  const backLabel = () => tr('Back to {name}', { name: name() });
  const backParts = computed(() => {
    const [prefix, suffix] = tr('Back to {name}', { name: '{name}' }).split('{name}');
    return { prefix: prefix!.trimEnd(), gap: prefix!.endsWith(' ') ? 4 : 0, suffix };
  });
  const backText = () => ({ fontSize: fontSizes.secondary, color: C.text, flexShrink: 0 });
  const label = () =>
    multi()
      ? tr('{title} on {computer}', { title: name(), computer: work.computerName(rootId) })
      : activity()
        ? `${name()} · ${activity()!.label}`
        : name();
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
        <If when={multi()}>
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
                  <If when={!computer().online}>
                    <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>
                      {tr('Offline')}
                    </Text>
                  </If>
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
          <Divider />
        </If>
        <Shortcut
          icon="queue"
          label={tr('Trajectory')}
          disabled={props.chat.empty() || props.chat.reading() === 'trajectory'}
          onPress={() => run(props.chat.trajectory)}
        />
        <Divider />
        <Shortcut icon="thinking" label={tr('Memory')} onPress={() => run(props.memory)} />
        <If when={props.notes}>
          <Shortcut icon="note" label={tr('Notes')} onPress={() => run(props.notes!)} />
        </If>
        <Shortcut icon="edit" label={tr('Appearance…')} onPress={() => panel.set('appearance')} />
        <Divider />
        <Shortcut icon="refresh" label={tr('Start over…')} onPress={() => panel.set('restart')} />
      </Scroll>
    );
  };
  return (
    <View
      onLayout={({ bounds }) => width.set(bounds.size.width)}
      style={{
        position: 'absolute',
        top: props.layout.top,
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
          start: 12,
          end: 12,
          ...insets(),
          height: props.layout.bodyHeight,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          pointerEvents: 'box-none',
        }}
      >
        <View
          style={{
            maxWidth: backWidth(),
            pointerEvents: 'box-none',
          }}
        >
          <Presence when={props.chat.reading() === 'trajectory'} {...readingMotion}>
            <Button
              accessibilityLabel={backLabel()}
              tooltip={textTooltip(backLabel, 'bottom')}
              onPress={props.chat.backToChat}
              style={{
                ...headerControlStyle(),
                maxWidth: '100%',
                flexDirection: 'row',
                alignItems: 'center',
              }}
            >
              <Text style={backText()}>←</Text>
              <View style={{ flexDirection: 'row', flexShrink: 1, minWidth: 0, marginStart: 4 }}>
                <If when={backParts().prefix}>
                  <Text style={{ ...backText(), marginEnd: backParts().gap }}>
                    {backParts().prefix}
                  </Text>
                </If>
                <Text style={{ ...backText(), ...singleLineText, flexShrink: 1, minWidth: 0 }}>
                  {name()}
                </Text>
                <If when={backParts().suffix}>
                  <Text style={backText()}>{backParts().suffix}</Text>
                </If>
              </View>
            </Button>
          </Presence>
        </View>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', pointerEvents: 'box-none' }}
          onLayout={({ bounds }) => boardWidth.set(bounds.size.width)}
        >
          {navigation.board()}
        </View>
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
          maxWidth: capsuleWidth(),
        }}
        popupStyle={{
          ...floatingStyle(),
          width: multi() ? 300 : 216,
          maxHeight: Math.min(496, windowSize().height - 96),
        }}
        trigger={
          <Button
            testID="baka-capsule"
            accessibilityLabel={label()}
            surface="bare"
            selected={popoverOpen()}
            onMouseEnter={() => hovered.set(true)}
            onMouseLeave={() => {
              hovered.set(false);
              pressed.set(false);
            }}
            onPressDown={() => pressed.set(true)}
            onPressUp={() => pressed.set(false)}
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
                  size={props.layout.avatarSize}
                  hideBadge
                />
              </View>
            </If>
            <View
              testID="baka-capsule-body"
              style={{
                position: 'relative',
                maxWidth: '100%',
                height: props.layout.bodyHeight,
                flexDirection: 'row',
                borderRadius: props.layout.bodyHeight / 2,
                boxShadow: isDark() ? '0 4px 14px #00000038' : '0 3px 12px #0c121c14',
                paddingHorizontal: capsuleWidth() < 96 ? 8 : 12,
                justifyContent: 'center',
                alignItems: 'center',
                pointerEvents: 'none',
              }}
            >
              <View
                testID="baka-capsule-glass"
                style={{
                  position: 'absolute',
                  top: 0,
                  bottom: 0,
                  left: 0,
                  right: 0,
                  borderRadius: props.layout.bodyHeight / 2,
                  overflow: 'hidden',
                  // A mask selects radius-exact PlainBlur instead of the system material on macOS.
                  maskImage: 'linear-gradient(to bottom, black 0%, black 100%)',
                  backdropFilter: 'blur(4px)',
                  backgroundColor: active()
                    ? colors().activeTint
                    : hovered()
                      ? colors().hoverTint
                      : colors().tint,
                  borderWidth: lineWidth(),
                  borderColor: active()
                    ? colors().activeBorder
                    : hovered()
                      ? colors().hoverBorder
                      : colors().border,
                  boxShadow: `inset 0 1px 0 ${colors().highlight}`,
                  transition: glassTransition(),
                }}
              />
              <View
                style={{
                  flexShrink: 1,
                  minWidth: 0,
                  alignItems: 'center',
                  gap: 1,
                }}
              >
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
                      color: colors().text,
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
                          flexShrink: 0,
                        }}
                      >
                        <View
                          style={{
                            width: 5,
                            height: 5,
                            flexShrink: 0,
                            borderRadius: 3,
                            backgroundColor: active().color,
                          }}
                        />
                        <Text
                          style={{
                            flexShrink: 0,
                            fontSize: fontSizes.small,
                            color: colors().text,
                          }}
                        >
                          {active().label}
                        </Text>
                      </View>
                    )}
                  </If>
                  <Icon name="down" color={colors().text} size={13} />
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
                        color: colors().text,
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
      <BakaRestartDialog open={panel() === 'restart'} close={close} restart={props.restart} />
    </View>
  );
}
