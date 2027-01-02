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

import {
  cleanup,
  computed,
  createAnimatedValue,
  effect,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Storage,
  Text,
  untracked,
  View,
  type ViewRef,
  windowSize,
} from 'nsh';
import { realtime as live, capabilities } from './bakaRealtime';
import { subscribeStreamFrame } from './streamPacing';
import { headerHeight } from './floating/FloatingOverlayController';
import { Popover, Presence } from 'nsh/base';
import { type BakaSessionSnapshot, visualState, workbenchAvatar } from './bakaAvatarState';
import {
  bakaCapsuleColors,
  bakaCapsuleLayout,
  type CapsulePlace,
  capsuleLanding,
  capsuleRest,
  parseCapsulePlace,
} from './bakaCapsuleLayout';
import { BakaAppearancePanel } from './BakaAppearancePanel';
import { BakaRestartDialog } from './BakaRestart';
import { BakaAvatarView, BakaSidebarAvatar } from './BakaSidebarAvatar';
import type { BakaWorkbench } from './bakaWorkbench';
import { standbyWsl, WslComputerRow, type WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import { DialogHeader, ModalDialog } from './ModalDialog';
import { headerInsets } from './chrome';
import { formatCount } from './numberFormat';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  dropdownMotionConfig,
  resolveButtonRecipe,
  resolveFloatingSurfaceStyle,
  resolveHeaderControlStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSelectedRowStyle,
  resolveStatusDotColor,
  useResolvedTheme,
} from '@maka-agent/ui';
import { useBakaNavigation } from './bakaNavigation';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

export { bakaCapsuleLayout };

export function desktopGlass(active: boolean) {
  const t = useResolvedTheme();
  const colors = bakaCapsuleColors(t.dark);
  return {
    borderWidth: t.geometry.lineWidth,
    borderColor: active ? colors.hoverBorder : colors.border,
    boxShadow: `inset 0 1px 0 ${colors.highlight}`,
    overflow: 'hidden' as const,
    maskImage: 'linear-gradient(to bottom, black 0%, black 100%)',
    backgroundColor: active ? colors.desktopActiveTint : colors.desktopTint,
    transition: `colors ${active ? 180 : 120}ms ${t.motion.easeOut}`,
  };
}

function CallStatus() {
  const theme = () => useResolvedTheme();
  const phase = computed(() => (live.muted() ? 'muted' : live.state().phase));
  const caption = computed(() => live.state().caption);
  const label = () => {
    switch (phase()) {
      case 'muted':
        return tr('Muted');
      case 'listening':
        return tr('Listening');
      case 'speaking':
        return tr('Speaking');
      case 'thinking':
        return tr('Thinking');
      default:
        return tr('Connecting…');
    }
  };
  const bars = signal([0, 0, 0, 0, 0]);
  effect(() => {
    if (phase() !== 'listening') return;
    const level = live.state().level;
    bars.set([...untracked(bars).slice(1), level]);
  });
  return (
    <View style={{ flex: 1, minWidth: 0, pointerEvents: 'none' }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, height: 20 }}>
        <If
          when={phase() === 'listening'}
          else={
            <Icon
              name={
                phase() === 'speaking' ? 'speaker' : phase() === 'muted' ? 'micOff' : 'thinking'
              }
              color={theme().colors.text}
              size={16}
            />
          }
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Each of={[0, 1, 2, 3, 4]} key={(i) => i}>
              {(i) => (
                <View
                  style={{
                    height: 20,
                    width: 2,
                    borderRadius: 1,
                    backgroundColor: theme().colors.text,
                    transform: [{ scaleY: 0.2 + 0.8 * bars()[i()]! }],
                    transition: reduceMotion()
                      ? undefined
                      : `transform 100ms ${theme().motion.easeOut}`,
                  }}
                />
              )}
            </Each>
          </View>
        </If>
        <Text
          style={{
            ...SINGLE_LINE_TEXT,
            flex: 1,
            fontSize: FONT_SIZES.secondary,
            color: theme().colors.text,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          {label()}
        </Text>
      </View>
      <If when={caption()}>
        <Text
          style={{
            ...SINGLE_LINE_TEXT,
            textOverflow: 'ellipsis-start',
            color: theme().colors.secondary,
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
          }}
        >
          {caption()}
        </Text>
      </If>
    </View>
  );
}

function CallButton(props: { label: string; icon: IconName; disabled?: boolean; onPress(): void }) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      emphasis="bare"
      size="sm"
      surface="panel"
      desktop={{ windowDrag: false }}
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      disabled={live.stopping() || props.disabled}
      onPress={props.onPress}
      style={{
        width: 32,
        height: 32,
        minHeight: 32,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: 16,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon name={props.icon} color={theme().colors.text} size={18} />
    </Button>
  );
}

function CallControls(props: { onType?: (() => void) | undefined }) {
  const calling = () => live.session() === 'call';
  const isCascade = () => live.callMode() === 'cascade';
  const caps = capabilities();
  const sharing = computed(() => live.state().screen);
  const showScreen = computed(() => !isCascade() && caps[live.preferences().backend].vision);
  const showType = computed(
    () =>
      calling() &&
      !!props.onType &&
      (live.state().userText ||
        (live.state().phase === 'connecting' &&
          (isCascade() || caps[live.preferences().backend].userText))),
  );
  return (
    <View focusable={false} style={{ flexDirection: 'row', gap: 4 }}>
      <If when={calling()}>
        <CallButton
          label={live.muted() ? tr('Unmute microphone') : tr('Mute microphone')}
          icon={live.muted() ? 'micOff' : 'mic'}
          disabled={live.state().phase === 'connecting'}
          onPress={live.mute}
        />
        <If when={showScreen()}>
          <CallButton
            label={sharing() ? tr('Stop sharing screen') : tr('Share screen')}
            icon={sharing() ? 'eye' : 'eyeOff'}
            disabled={live.state().phase === 'connecting'}
            onPress={() => live.change({ screen: !sharing() })}
          />
        </If>
        <If when={showType()}>
          <CallButton
            label={tr('Type in live call')}
            icon="keyboard"
            disabled={live.state().phase === 'connecting' || !live.state().userText}
            onPress={() => props.onType?.()}
          />
        </If>
      </If>
      <CallButton
        label={calling() ? tr('End live call') : tr('Start live call')}
        icon={calling() ? 'stop' : 'mic'}
        disabled={live.session() === 'test'}
        onPress={live.toggle}
      />
    </View>
  );
}

export function DesktopCapsule(props: {
  work: BakaWorkbench;
  rootId: string;
  expanded: boolean;
  progress: number;
  notice: object | null;
  toggle?: (() => void) | undefined;
  onType?: (() => void) | undefined;
  hide?: (() => void) | undefined;
  onContextMenu?: (() => void) | undefined;
  open(): void;
}) {
  const appearance = () => props.work.appearance(props.rootId);
  const name = () => appearance().displayName || tr('Baka');
  const calling = computed(() => live.session() === 'call');
  const tilt = signal(0);
  effect(() => {
    tilt.set(0);
    if (!props.notice || reduceMotion()) return;
    let start: number | undefined;
    cleanup(
      subscribeStreamFrame((now) => {
        start ??= now;
        const t = Math.min(1, (now - start) / 680);
        tilt.set(t === 1 ? 0 : 9 * Math.sin(4 * Math.PI * t) * (1 - t));
        return t < 1;
      }),
    );
  });
  return (
    <View
      desktop={{ windowDrag: true }}
      onContextMenu={props.onContextMenu}
      style={{
        height: headerHeight - 2 * useResolvedTheme().geometry.lineWidth,
        flexDirection: 'row',
        alignItems: 'center',
        paddingHorizontal: 12,
        gap: 8,
      }}
    >
      <View
        style={{
          width: 36,
          alignItems: 'center',
          pointerEvents: 'none',
          transform: [{ rotate: `${tilt()}deg` }],
        }}
      >
        <If
          when={appearance().showCapsuleAvatar}
          else={<Icon name="baka" size={24} color={useResolvedTheme().colors.text} />}
        >
          <BakaSidebarAvatar
            appearance={appearance()}
            state={() => (calling() && live.state().phase === 'thinking' ? 'thinking' : 'idle')}
            size={() => 36}
            selected={() => false}
            cutoutColor={() => useResolvedTheme().colors.background}
            hideBadge
          />
        </If>
      </View>
      <If
        when={calling()}
        else={
          <Text
            style={{
              ...SINGLE_LINE_TEXT,
              flex: 1,
              color: useResolvedTheme().colors.text,
              fontSize: FONT_SIZES.body,
              fontWeight: FONT_WEIGHTS.semibold,
              pointerEvents: 'none',
            }}
          >
            {name()}
          </Text>
        }
      >
        <CallStatus />
      </If>
      <View focusable={false} style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        <If when={live.preferences().enabled || calling()}>
          <CallControls onType={props.onType} />
        </If>
        <If when={props.toggle && props.progress > 0.35}>
          <Button
            emphasis="bare"
            size="sm"
            surface="panel"
            desktop={{ windowDrag: false }}
            accessibilityLabel={tr('Open Baka')}
            tooltip={<Tooltip content={tr('Open Baka')} />}
            onPress={props.open}
            style={{
              opacity: props.progress,
              width: 32,
              height: 32,
              minHeight: 32,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: 12,
            }}
          >
            <Icon name="expand" size={15} color={useResolvedTheme().colors.secondary} />
          </Button>
        </If>
        <Button
          emphasis="bare"
          size="sm"
          surface="panel"
          desktop={{ windowDrag: false }}
          accessibilityLabel={props.toggle ? name() : tr('Open Baka')}
          tooltip={props.toggle ? undefined : <Tooltip content={tr('Open Baka')} />}
          onPress={props.toggle ?? props.open}
          style={{
            width: 32,
            height: 32,
            minHeight: 32,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
            justifyContent: 'center',
            borderRadius: 16,
          }}
        >
          <Icon
            name={!props.toggle ? 'expand' : props.expanded ? 'up' : 'down'}
            color={useResolvedTheme().colors.text}
            size={16}
          />
        </Button>
        <If when={props.hide}>
          <Button
            emphasis="bare"
            size="sm"
            surface="panel"
            desktop={{ windowDrag: false }}
            accessibilityLabel={tr('Hide floating Baka')}
            tooltip={<Tooltip content={tr('Hide floating Baka')} />}
            onPress={props.hide}
            style={{
              width: 32,
              height: 32,
              minHeight: 32,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: 16,
            }}
          >
            <Icon name="minus" size={15} color={useResolvedTheme().colors.secondary} />
          </Button>
        </If>
      </View>
    </View>
  );
}

export type BakaChatActions = {
  empty(): boolean;
  reading(): 'chat' | 'trajectory';
  trajectory(): void;
  backToChat(): void;
};

const PLACE_KEY = 'maka.baka.capsule-place';
// Every conversation kept alive draws its own capsule; the person moved the one Baka.
const place = signal<CapsulePlace>(null);
let placeRead = false;
const readPlace = async () => {
  if (placeRead) return;
  placeRead = true;
  const saved = parseCapsulePlace(await Storage.getItem(PLACE_KEY));
  if (saved && untracked(place) === null) place.set(saved);
};
const savePlace = async (next: CapsulePlace) => {
  place.set(next);
  if (next) await Storage.setItem(PLACE_KEY, `${next.side} ${Math.round(next.y * 1000) / 1000}`);
  else await Storage.removeItem(PLACE_KEY);
};
const reportPlace = (reason: unknown) => console.warn('Baka capsule place:', reason);
/** The composer's height at rest: a capsule at a side stops above it. */
const COMPOSER_CLEARANCE = 132;

function OnlineDot(props: { online: boolean }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        width: 6,
        height: 6,
        borderRadius: 3,
        backgroundColor: props.online
          ? resolveStatusDotColor(theme(), 'success', 'floating')
          : theme().surfaces.floating.foregrounds.muted,
      }}
    />
  );
}

function Divider() {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        height: theme().geometry.lineWidth,
        backgroundColor: theme().colors.lineSoft,
        marginVertical: 4,
      }}
    />
  );
}

function Shortcut(props: { icon: IconName; label: string; disabled?: boolean; onPress(): void }) {
  const theme = () => useResolvedTheme();
  const rowFg = (role: 'text' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'floating' });
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  return (
    <Button
      emphasis="quiet"
      size="sm"
      surface="floating"
      accessibilityLabel={props.label}
      disabled={props.disabled}
      style={resolveMenuRowStyle(theme())}
      onPress={props.onPress}
    >
      <Icon name={props.icon} size={16} color={rowFg('secondary')} />
      <Text
        style={{
          ...SINGLE_LINE_TEXT,
          flexShrink: 1,
          color: rowFg('text'),
          fontSize: FONT_SIZES.secondary,
        }}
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
  const theme = () => useResolvedTheme();
  const { work, rootId } = props;
  const navigation = useBakaNavigation()!;
  const panel = signal<'menu' | 'appearance' | 'restart' | null>(null);
  const desktop = () => work.desktopCapsule();
  const popoverOpen = () => panel() === 'menu';
  const hovered = signal(false);
  const pressed = signal(false);
  const active = () => pressed() || popoverOpen();
  const glassTransition = () =>
    theme().terminal
      ? undefined
      : `colors ${active() ? theme().motion.press : hovered() ? theme().motion.hoverIn : theme().motion.hoverOut}ms ${theme().motion.easeOut}`;
  const close = () => panel.set(null);
  const run = (action: () => void) => {
    close();
    action();
  };
  const boardWidth = signal(0);
  const pane = signal({ width: 0, height: 0 });
  const width = () => pane().width;
  const home = signal({ x: 0, y: 0, width: 0, height: 0 });
  const room = computed(() => {
    const top = props.layout.bodyHeight + 8;
    return {
      side: Math.max(0, (pane().width - home().width) / 2 - 12),
      top,
      bottom: Math.max(top, pane().height - home().height - COMPOSER_CLEARANCE),
    };
  });
  const x = createAnimatedValue(0);
  const y = createAnimatedValue(0);
  const lean = createAnimatedValue(0);
  const lifted = signal(false);
  const rest = signal({ x: 0, y: 0 });
  // The menu is placed against layout, which does not see the capsule's translation.
  const menuAnchor = signal<ViewRef | undefined>(undefined);
  if (platform.idiom !== 'terminal') void readPlace().catch(reportPlace);
  effect(() => {
    const next = capsuleRest(place(), room());
    const last = untracked(rest);
    if (next.x === last.x && next.y === last.y) return;
    rest.set(next);
    if (untracked(lifted)) return;
    x.set(next.x);
    y.set(next.y);
  });
  const drop = (event: {
    value?: { x?: number; y?: number };
    velocity: { x: number; y: number };
  }) => {
    lifted.set(false);
    const from = { x: event.value?.x ?? rest().x, y: event.value?.y ?? rest().y };
    const next = capsuleLanding(from, event.velocity, room());
    const to = capsuleRest(next, room());
    rest.set(to);
    if (reduceMotion()) {
      x.set(to.x);
      y.set(to.y);
    } else {
      x.spring(to.x, { ...theme().motion.toss, velocity: event.velocity.x });
      y.spring(to.y, { ...theme().motion.toss, velocity: event.velocity.y });
      lean.spring(0, { stiffness: 180, damping: 14, velocity: event.velocity.x / 8 });
    }
    void savePlace(next).catch(reportPlace);
  };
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
  const colors = computed(() => bakaCapsuleColors(theme().dark));
  const multi = () => props.layout.multi;
  const state = computed(() =>
    multi()
      ? work.visualState(rootId)
      : visualState(workbenchAvatar(work.items(), props.selfSession, false, props.openChoiceCount)),
  );
  const activity = computed(() => {
    if (multi() || !work.online(rootId)) return null;
    if (state() === 'working') {
      return { label: tr('Working'), color: resolveStatusDotColor(theme(), 'accent', 'panel') };
    }
    if (state() === 'waiting' || (state() === 'idle' && work.pendingCount(rootId) > 0)) {
      return {
        label: tr('Waiting on you'),
        color: resolveStatusDotColor(theme(), 'warning', 'panel'),
      };
    }
    return null;
  });
  const name = () => work.appearance(rootId).displayName || tr('Baka');
  const backLabel = () => tr('Back to {name}', { name: name() });
  const backParts = computed(() => {
    const [prefix, suffix] = tr('Back to {name}', { name: '{name}' }).split('{name}');
    return { prefix: prefix!.trimEnd(), gap: prefix!.endsWith(' ') ? 4 : 0, suffix };
  });
  const headerButtonFg = (role: 'text' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const menuRowFg = (role: 'text' | 'secondary' | 'accentText', selected: boolean) => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const btn = resolveButtonRecipe(t, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'floating',
      selected,
    });
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      [
        resolveOpaqueLayer(btn.backgroundColor, bg),
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const backText = () => ({
    fontSize: FONT_SIZES.secondary,
    color: headerButtonFg('text'),
    flexShrink: 0,
  });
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
                  emphasis="quiet"
                  size="sm"
                  surface="floating"
                  accessibilityLabel={title()}
                  tooltip={<Tooltip content={title()} />}
                  selected={current}
                  disabled={!computer().online && !distro()}
                  onPress={() => {
                    if (!computer().online) return start(distro()!);
                    close();
                    if (!current) void work.openBakaOn(id);
                  }}
                  style={{
                    ...resolveMenuRowStyle(theme()),
                    paddingVertical: 4,
                    ...(current ? resolveSelectedRowStyle(theme(), 'floating') : {}),
                  }}
                >
                  <BakaAvatarView
                    appearance={work.appearance(id)}
                    state={current ? state() : work.visualState(id)}
                    size={28}
                  />
                  <Text
                    style={{
                      ...SINGLE_LINE_TEXT,
                      flex: 1,
                      fontSize: FONT_SIZES.secondary,
                      color: menuRowFg('text', current),
                    }}
                  >
                    {computer().name}
                  </Text>
                  <OnlineDot online={computer().online} />
                  <If when={!computer().online}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        color: menuRowFg('secondary', current),
                      }}
                    >
                      {tr('Offline')}
                    </Text>
                  </If>
                  <If when={pending() > 0}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        fontVariant: ['tabular-nums'],
                        color: menuRowFg('accentText', current),
                        fontWeight: FONT_WEIGHTS.medium,
                      }}
                    >
                      {formatCount(pending())}
                    </Text>
                  </If>
                  <If when={current}>
                    <Icon name="check" size={14} color={menuRowFg('secondary', current)} />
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
        <If when={live.preferences().enabled && props.fleet.localRootId === rootId}>
          <Shortcut
            icon={live.session() ? 'stop' : 'mic'}
            label={live.session() ? tr('End live call') : tr('Start live call')}
            disabled={live.stopping() || live.session() === 'test'}
            onPress={() => run(live.toggle)}
          />
        </If>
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
      onLayout={({ bounds }) => pane.set(bounds.size)}
      style={{
        position: 'absolute',
        top: props.layout.top,
        bottom: 0,
        left: 0,
        right: props.inspectorInset ?? 0,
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
          <Presence
            when={props.chat.reading() === 'trajectory'}
            startingStyle={
              theme().terminal || theme().reducedMotion
                ? undefined
                : { opacity: 0, transform: [{ translateY: -4 }] }
            }
            endingStyle={theme().terminal || theme().reducedMotion ? undefined : { opacity: 0 }}
            style={
              theme().terminal || theme().reducedMotion
                ? undefined
                : {
                    transition: `opacity ${theme().motion.overlayEnter}ms ${theme().motion.ease}, transform ${theme().motion.overlayEnter}ms ${theme().motion.ease}`,
                  }
            }
          >
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              accessibilityLabel={backLabel()}
              tooltip={<Tooltip content={backLabel()} placement="bottom" />}
              onPress={props.chat.backToChat}
              style={{
                ...resolveHeaderControlStyle(theme()),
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
                <Text style={{ ...backText(), ...SINGLE_LINE_TEXT, flexShrink: 1, minWidth: 0 }}>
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
      <View
        ref={menuAnchor.set}
        accessibilityElementsHidden
        style={{
          position: 'absolute',
          left: home().x + rest().x,
          top: home().y + rest().y,
          width: home().width,
          height: home().height,
          pointerEvents: 'none',
        }}
      />
      <View
        onLayout={({ bounds }) =>
          home.set({
            x: bounds.origin.x,
            y: bounds.origin.y,
            width: bounds.size.width,
            height: bounds.size.height,
          })
        }
        pan={desktop() || platform.idiom === 'terminal' ? undefined : { x, y }}
        onPanStart={
          platform.idiom === 'terminal'
            ? undefined
            : () => {
                close();
                lifted.set(true);
              }
        }
        onPanEnd={platform.idiom === 'terminal' ? undefined : drop}
        style={{ maxWidth: '100%', translate: desktop() ? undefined : [x, y] }}
      >
        <Popover
          anchor={desktop() ? undefined : menuAnchor()}
          open={popoverOpen()}
          onOpenChange={({ open }) => panel.set(open ? 'menu' : null)}
          placement="bottom"
          align="center"
          offset={6}
          margin={8}
          {...dropdownMotionConfig(theme(), 'bottom', 'center')}
          style={{
            maxWidth: capsuleWidth(),
          }}
          popupStyle={{
            ...resolveFloatingSurfaceStyle(theme()),
            width: multi() ? 300 : 216,
            maxHeight: Math.min(496, windowSize().height - 96),
          }}
          trigger={
            desktop() ? (
              <Button
                emphasis="quiet"
                size="sm"
                surface="panel"
                accessibilityLabel={label()}
                tooltip={<Tooltip content={name()} />}
                style={resolveHeaderControlStyle(theme())}
              >
                <Icon name="more" size={16} color={headerButtonFg('secondary')} />
              </Button>
            ) : (
              <Button
                testID="baka-capsule"
                accessibilityLabel={label()}
                emphasis="bare"
                size="sm"
                surface="panel"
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
                  flexDirection: 'column',
                  alignItems: 'center',
                  gap: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: props.layout.bodyHeight / 2,
                }}
              >
                <If when={props.layout.showAvatar}>
                  <View
                    testID="baka-capsule-avatar"
                    style={{
                      pointerEvents: 'none',
                      marginBottom: -props.layout.overlap,
                      transformOrigin: 'bottom',
                      rotate: lean,
                    }}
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
                    boxShadow: lifted()
                      ? theme().dark
                        ? '0 12px 28px #00000066'
                        : '0 10px 26px #0c121c3d'
                      : theme().dark
                        ? '0 4px 14px #00000038'
                        : '0 3px 12px #0c121c14',
                    transition: `box-shadow ${theme().motion.release}ms ${theme().motion.easeOut}`,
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
                      borderWidth: theme().geometry.lineWidth,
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
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        maxWidth: '100%',
                        gap: 3,
                      }}
                    >
                      <Text
                        style={{
                          ...SINGLE_LINE_TEXT,
                          flexShrink: 1,
                          fontSize: FONT_SIZES.secondary,
                          lineHeight: 16,
                          fontWeight: FONT_WEIGHTS.semibold,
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
                                fontSize: FONT_SIZES.small,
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
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          maxWidth: '100%',
                          gap: 4,
                        }}
                      >
                        <OnlineDot online={work.online(rootId)} />
                        <Text
                          style={{
                            ...SINGLE_LINE_TEXT,
                            flexShrink: 1,
                            fontSize: FONT_SIZES.micro,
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
            )
          }
        >
          {menu()}
        </Popover>
      </View>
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
