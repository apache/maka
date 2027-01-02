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

import type { TurnNavigationItem } from './turnNavigationCore';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  dropdownMotionConfig,
  layeredColor,
  resolveControlStyle,
  resolveFloatingElevation,
  resolveFocusRingStyle,
  resolveRichTooltipStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const TURN_EASE_OUT = [0.16, 1, 0.3, 1] as const;
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const tooltipTextOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.small,
  lineHeight: 16,
  color: t.surfaces.floating.foregrounds.text,
  numberOfLines: 4 as const,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};
import {
  Canvas,
  cleanup,
  keymap,
  computed,
  effect,
  List,
  PanResponder,
  reduceMotion,
  signal,
  Text,
  View,
} from 'nsh';
import type { ListRef, ViewRef } from 'nsh';
import { Popover, Presence } from 'nsh/base';
import { pixelRatio, platform, windowSize } from 'nsh';
import { host as nativeHost } from 'maka/host';

import { Icon } from './Icon';
import { SectionList, type TurnSections } from './MarkdownToc';
import { tr } from './locale';

// The pixel terminal uses a desktop renderer but still needs cell-sized targets.
const pixelTerminal = () => nativeHost.uiScaleSupported;
export const leftTurnRail = () => platform.idiom !== 'terminal' && !pixelTerminal();
const markPitch = computed(() => {
  if (platform.idiom === 'terminal') return 16;
  if (!pixelTerminal()) return 10;
  // Cell input rounds by half a 16 / scale row; include the two-point stroke.
  pixelRatio();
  windowSize();
  return Math.max(24, 16 / nativeHost.uiScaleFactor + 2);
});
const fadeHeight = 40;
export const railWidth = () =>
  platform.idiom === 'terminal' ? 24 : pixelTerminal() ? markPitch() : 36;
const markerScale = [1, 20 / 26, 14 / 26, 10 / 26];

function TurnMark(props: { active: boolean; important: boolean; busy: boolean; distance: number }) {
  const active = () => props.active;
  const ink = () =>
    props.important ? theme().surfaces.panel.foregrounds.accentText : theme().colors.text;
  if (platform.idiom === 'terminal')
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: railWidth(),
            height: markPitch(),
            lineHeight: markPitch(),
            textAlign: 'center',
            color: props.active || props.important ? ink() : theme().colors.pressed,
          },
          { pointerEvents: 'none' },
        ]}
      >
        {props.busy ? '◌' : props.important ? '★' : props.active ? '●' : '━'}
      </Text>
    );
  if (pixelTerminal())
    return (
      <Canvas
        accessibilityElementsHidden
        style={[{ width: railWidth(), height: markPitch() }, { pointerEvents: 'none' }]}
        draw={(cx) => {
          const end = railWidth() - 1;
          const y = markPitch() / 2;
          cx.strokeStyle = props.active || props.important ? ink() : theme().colors.pressed;
          cx.lineWidth = props.important ? 3 : 2;
          cx.lineCap = 'round';
          cx.beginPath();
          if (props.busy) cx.arc(end - 5, y, 3, 0, Math.PI * 2);
          else {
            cx.moveTo(end - (props.active ? 20 : 12), y);
            cx.lineTo(end, y);
          }
          cx.stroke();
        }}
      />
    );
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: railWidth(),
          height: markPitch(),
          alignItems: 'flex-start',
          justifyContent: 'center',
          paddingLeft: 6,
        },
        { pointerEvents: 'none' },
      ]}
    >
      <If
        when={props.busy}
        else={
          <View
            class={
              reduceMotion()
                ? undefined
                : `transition-transform duration-${150} ease-[cubic-bezier(${TURN_EASE_OUT.join(',')})]`
            }
            style={{
              width: 26,
              height: props.important ? 3 : 2,
              backgroundColor:
                props.important || props.distance === 0 || active()
                  ? ink()
                  : theme().colors.secondary,
              opacity:
                props.important || active() || props.distance === 0
                  ? 1
                  : props.distance <= 2
                    ? 0.5
                    : 0.24,
              transformOrigin: 'left',
              transform: [
                {
                  scaleX: Math.max(
                    markerScale[props.distance] ?? 0,
                    active() ? 14 / 26 : props.important ? 10 / 26 : 6 / 26,
                  ),
                },
              ],
            }}
          />
        }
      >
        <View
          style={{
            width: 6,
            height: 6,
            borderRadius: 3,
            borderWidth: 1,
            borderColor: ink(),
          }}
        />
      </If>
    </View>
  );
}

function RailFade(props: { bottom: boolean; height: number }) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        {
          position: 'absolute',
          left: 0,
          top: props.bottom ? undefined : 0,
          bottom: props.bottom ? 0 : undefined,
          width: railWidth(),
          height: props.height,
        },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        const fade = cx.createLinearGradient(0, 0, 0, props.height);
        fade.addColorStop(
          0,
          props.bottom
            ? `${theme().surfaces.panel.background}00`
            : theme().surfaces.panel.background,
        );
        fade.addColorStop(
          1,
          props.bottom
            ? theme().surfaces.panel.background
            : `${theme().surfaces.panel.background}00`,
        );
        cx.fillStyle = fade;
        cx.fillRect(0, 0, railWidth(), props.height);
      }}
    />
  );
}

export type { TurnNavigationItem };

type StarredTarget = 'reply' | 'turn';

function NavigationMark(props: {
  item(): TurnNavigationItem;
  active: boolean;
  starredTarget: StarredTarget | undefined;
  busy: boolean;
  distance: number;
  select(item: TurnNavigationItem): void;
  hover(key: string | null): void;
  owner(): string | null;
  own(key: string | null): void;
  sections?: TurnSections;
  reply?(item: TurnNavigationItem): string | undefined;
  preview?(item: TurnNavigationItem): Promise<string>;
}) {
  const tooltipOpen = signal(false);
  const opened = () => (props.sections ? props.owner() === props.item().turnKey : tooltipOpen());
  const previewText = signal('');
  const reply = computed(() =>
    opened() ? props.reply?.(props.item())?.replace(/\s+/g, ' ').trim().slice(0, 140) : undefined,
  );
  const cardWidth = () => Math.min(300, Math.max(0, windowSize().width - 32));
  effect(() => {
    const item = props.item();
    previewText.set('');
    if (!opened() || !props.preview || props.busy) return;
    let current = true;
    void props.preview(item).then(
      (text) => {
        if (current) previewText.set(text.trim());
      },
      (error) => console.warn('Could not load the anchor preview:', error),
    );
    return () => {
      current = false;
    };
  });
  let trigger: ViewRef | undefined;
  let firstHeading: ViewRef | undefined;
  let keyboard = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const keep = () => clearTimeout(timer);
  const close = () => {
    keep();
    firstHeading = undefined;
    if (props.owner() === props.item().turnKey) props.own(null);
    tooltipOpen.set(false);
    keyboard = false;
  };
  const popup = signal<ViewRef | null>(null);
  const popupFocused = signal(false);
  effect(() => {
    if (popupFocused() && opened())
      return keymap.bind(
        'escape',
        () => {
          close();
          trigger?.focus();
        },
        { when: 'always' },
      );
  });
  const showPreview = () => {
    keep();
    props.own(props.item().turnKey);
  };
  effect(() => {
    if (!opened()) keyboard = false;
  });
  const leave = () => {
    keep();
    if (opened() && !keyboard) timer = setTimeout(close, 220);
  };
  cleanup(keep);
  const content = () => (
    <View>
      <Text
        style={[
          { ...tooltipTextOf(theme()), fontWeight: FONT_WEIGHTS.medium },
          { numberOfLines: 3 },
        ]}
      >
        {previewText() || props.item().label || tr('Recorded turn')}
      </Text>
      <If when={reply()}>
        <Text
          style={[{ ...tooltipTextOf(theme()), color: theme().colors.muted }, { numberOfLines: 2 }]}
        >
          {reply()}
        </Text>
      </If>
      <If when={props.busy}>
        <Text style={{ ...tooltipTextOf(theme()), color: theme().colors.muted }}>
          {tr('Navigating…')}
        </Text>
      </If>
    </View>
  );
  const tooltip = () => (
    <Tooltip
      placement={leftTurnRail() ? 'right' : 'left'}
      delay={150}
      offset={8}
      margin={16}
      onOpenChange={({ open }) => tooltipOpen.set(open)}
      style={{
        ...resolveRichTooltipStyle(theme()),
        width: cardWidth(),
        maxWidth: cardWidth(),
        maxHeight: 140,
        pointerEvents: 'none',
      }}
      content={content()}
    />
  );
  const button = () => (
    <Button
      emphasis="quiet"
      ref={(node) => {
        trigger = node;
      }}
      accessibilityLabel={tr(
        props.starredTarget === 'reply'
          ? 'Jump to important reply: {label}'
          : 'Jump to turn: {label}',
        {
          label: props.item().label || tr('Recorded turn'),
        },
      )}
      tooltip={props.sections ? undefined : tooltip()}
      selected={props.active}
      onPress={() => {
        close();
        props.select(props.item());
      }}
      style={{
        minHeight: markPitch(),
        height: markPitch(),
        width: railWidth(),
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), 4),
        alignItems: 'center',
        justifyContent: 'center',
      }}
      focusVisibleStyle={resolveFocusRingStyle(theme())}
    >
      <TurnMark
        active={props.active}
        important={props.starredTarget !== undefined}
        busy={props.busy}
        distance={props.distance}
      />
    </Button>
  );
  return (
    <View
      onKeyDown={(event) => {
        if (event.key === 'ArrowRight' && props.sections) {
          keyboard = true;
          showPreview();
          if (props.sections.items(props.item().turnKey).length) firstHeading?.focus();
          else popup()?.focus();
        }
      }}
      onMouseEnter={() => {
        props.hover(props.item().turnKey);
        if (props.sections) {
          keep();
          timer = setTimeout(showPreview, 180);
        }
      }}
      onMouseLeave={() => {
        props.hover(null);
        if (props.sections) leave();
      }}
      style={{ height: markPitch(), width: railWidth() }}
    >
      <If when={!!props.sections} else={button()}>
        <Popover
          open={opened()}
          placement="right"
          align="center"
          offset={6}
          margin={12}
          popupStartingStyle={dropdownMotionConfig(theme(), 'right', 'center').popupStartingStyle}
          popupEndingStyle={dropdownMotionConfig(theme(), 'right', 'center').popupEndingStyle}
          onOpenChange={({ open, reason }) => {
            if (!open && reason !== 'triggerPress') {
              close();
              if (reason === 'cancel') trigger?.focus();
            }
          }}
          trigger={button()}
          popupStyle={{ ...resolveRichTooltipStyle(theme()), width: cardWidth() }}
        >
          <View
            onMouseEnter={keep}
            onMouseLeave={leave}
            focusable={!!props.sections && !props.sections.items(props.item().turnKey).length}
            onFocusIn={() => popupFocused.set(true)}
            onFocusOut={() => popupFocused.set(false)}
            ref={(node) => {
              popup.set(node);
              if (keyboard && !props.sections?.items(props.item().turnKey).length) {
                popupFocused.set(true);
                node.focus();
              }
              cleanup(() => popupFocused.set(false));
            }}
            style={{ gap: 6 }}
          >
            {content()}
            <If when={opened() && !!props.sections?.items(props.item().turnKey).length}>
              <SectionList
                turnKey={() => props.item().turnKey}
                sections={props.sections!}
                close={() => {
                  if (keyboard || !props.sections?.active(props.item().turnKey)) close();
                }}
                firstRef={(node) => {
                  firstHeading = node;
                  if (keyboard) {
                    popupFocused.set(true);
                    node.focus();
                  }
                }}
              />
            </If>
          </View>
        </Popover>
      </If>
    </View>
  );
}

/** Host landmarks and the loaded window retain one native, independently scrolling rail. */
export function TurnNavigation(props: {
  items(): readonly TurnNavigationItem[];
  starredTarget?(turnKey: string): StarredTarget | undefined;
  active(): string | null;
  visible?(): ReadonlySet<string>;
  busy(): string | null;
  sections?: TurnSections;
  reply?(item: TurnNavigationItem): string | undefined;
  preview?(item: TurnNavigationItem): Promise<string>;
  navigate(item: TurnNavigationItem, mode: 'select' | 'scrub'): void;
  cancel(): void;
}) {
  const height = signal(0);
  const edgeFade = signal({ top: 0, bottom: 0 });
  const previewOwner = signal<string | null>(null);
  const hovered = signal<string | null>(null);
  const scrubbed = signal<string | null>(null);
  let offset = 0;
  let pageY = 0;
  const contentHeight = computed(() => props.items().length * markPitch());
  const frameHeight = computed(() => {
    if (platform.idiom === 'terminal') {
      const available = Math.min(640, height() * 0.7);
      return Math.min(contentHeight(), Math.floor(available / markPitch()) * markPitch());
    }
    // The reference uses 70vh, measured against the whole window.
    // Leave room below the rail for its cancel button.
    return Math.min(
      contentHeight(),
      640,
      windowSize().height * 0.7,
      Math.max(0, height() - 2 * (markPitch() + 8)),
    );
  });
  const activeIndex = computed(() => {
    const active = props.active();
    const visible = props.visible?.();
    return props.items().findIndex((item) => item.turnKey === active || visible?.has(item.turnKey));
  });
  const hoveredIndex = computed(() => {
    const key = scrubbed() ?? hovered();
    return key === null ? -1 : props.items().findIndex((item) => item.turnKey === key);
  });
  let rail: ListRef | undefined;
  effect(() => {
    const index = activeIndex();
    const frame = frameHeight();
    const pitch = markPitch();
    if (!rail || index < 0 || frame < pitch || scrubbed() !== null) return;
    const start = index * pitch;
    const current = offset;
    if (start < current || start + pitch > current + frame)
      rail.scrollToIndex({
        index,
        viewPosition: start < current ? 0 : 1,
        animated: false,
        automatic: true,
      });
  });
  const scrubItem = (y: number) => {
    const local = Math.max(0, Math.min(frameHeight() - 1, y - pageY));
    const index = Math.floor((offset + local) / markPitch());
    return props.items()[Math.max(0, Math.min(index, props.items().length - 1))];
  };
  const scrub = (y: number) => {
    const item = scrubItem(y);
    if (!item || scrubbed() === item.turnKey) return;
    scrubbed.set(item.turnKey);
    props.navigate(item, 'scrub');
  };
  const pan = PanResponder.create({
    onMoveShouldSetPanResponderCapture: (_, { dx, dy }) =>
      Math.abs(dy) >= 4 && Math.abs(dy) >= Math.abs(dx),
    onPanResponderGrant: ({ pageY }) => {
      props.cancel();
      scrub(pageY);
    },
    onPanResponderMove: ({ pageY }) => scrub(pageY),
    onPanResponderRelease: (event) => {
      const item = scrubItem(event.pageY);
      if (item) props.navigate(item, 'select');
      scrubbed.set(null);
    },
    onPanResponderTerminate: () => scrubbed.set(null),
  });
  return (
    <View
      onLayout={({ bounds: frame }) => height.set(frame.size.height)}
      style={{ width: railWidth(), minHeight: 0, justifyContent: 'center' }}
    >
      <View
        style={{ width: railWidth(), height: frameHeight() }}
        {...(platform.idiom !== 'terminal' && !pixelTerminal() ? pan.panHandlers : {})}
      >
        <List
          ref={(node) => {
            rail = node;
          }}
          testID="turn-navigation"
          accessibilityLabel={tr('Turn navigation')}
          each={props.items()}
          keyExtractor={(item) => item.turnKey}
          estimatedItemSize={markPitch()}
          scrollbar={false}
          onLayout={async () => {
            const measured = await rail?.measure();
            if (measured) pageY = measured.pagePosition.y;
          }}
          onScroll={(event) => {
            offset = event.offset.y;
            edgeFade.set({
              top: Math.min(fadeHeight, Math.max(0, offset)),
              bottom: Math.min(
                fadeHeight,
                Math.max(0, event.contentSize.height - event.size.height - offset),
              ),
            });
          }}
          style={{ flex: 1, minHeight: 0 }}
        >
          {(item, index) => (
            <NavigationMark
              item={item}
              owner={previewOwner}
              own={(key) => previewOwner.set(key)}
              active={(props.visible?.().has(item().turnKey) ?? false) || activeIndex() === index()}
              starredTarget={props.starredTarget?.(item().turnKey)}
              busy={props.busy() === item().turnKey}
              sections={props.sections}
              reply={props.reply}
              preview={props.preview}
              distance={hoveredIndex() < 0 ? Infinity : Math.abs(hoveredIndex() - index())}
              hover={(key) => hovered.set(key)}
              select={(item) => props.navigate(item, 'select')}
            />
          )}
        </List>
        <If when={platform.idiom !== 'terminal' && edgeFade().top > 0}>
          <RailFade bottom={false} height={edgeFade().top} />
        </If>
        <If when={platform.idiom !== 'terminal' && edgeFade().bottom > 0}>
          <RailFade bottom height={edgeFade().bottom} />
        </If>
        <If when={props.busy()}>
          <Button
            accessibilityLabel={tr('Cancel turn navigation')}
            tooltip={renderTip(() => tr('Cancel navigation'))}
            onPress={props.cancel}
            style={{
              position: 'absolute',
              right: 0,
              top: '100%',
              marginTop: platform.idiom === 'terminal' ? 0 : 8,
              width: railWidth(),
              minHeight: platform.idiom === 'terminal' ? 32 : markPitch(),
              height: platform.idiom === 'terminal' ? 32 : markPitch(),
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: theme().surfaces.group.background,
            }}
            emphasis="default"
            fill={theme().surfaces.group.background}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="close" color={theme().colors.secondary} />
          </Button>
        </If>
      </View>
    </View>
  );
}

/**
 * `paused`: the view is already at the end but stopped following live output
 * (an expanded tool is being read), so the button resumes rather than descends.
 */
export function ReturnToLatest(props: {
  visible: boolean;
  paused?: boolean;
  activate(): void;
  returnPrevious?: {
    result?: boolean;
    visible: boolean;
    label: string;
    activate(): void;
  };
}) {
  const isTerminal = () => theme().terminal;
  const motionClass = () =>
    isTerminal()
      ? undefined
      : `transition-[opacity,transform] duration-${theme().motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`;
  const startingClass = () =>
    isTerminal() ? undefined : 'opacity-0 translate-y-[8px] scale-[0.96]';
  const endingClass = () =>
    isTerminal()
      ? undefined
      : `opacity-0 translate-y-[6px] scale-[0.96] duration-${theme().motion.overlayExit}`;
  const anyVisible = () => props.visible || Boolean(props.returnPrevious?.visible);
  return (
    <View
      style={[
        {
          position: 'absolute',
          left: 12,
          right: 12,
          bottom: 8,
          flexDirection: 'row',
          flexWrap: 'wrap',
          justifyContent: 'center',
          alignItems: 'center',
          gap: 8,
          zIndex: 25,
        },
        { pointerEvents: anyVisible() ? 'box-none' : 'none' },
      ]}
    >
      <Presence
        when={props.visible}
        class={motionClass()}
        startingClass={startingClass()}
        endingClass={endingClass()}
        style={{ pointerEvents: props.visible ? 'box-none' : 'none' }}
      >
        <Button
          accessibilityLabel={props.paused ? tr('Resume following') : tr('Return to latest')}
          disabled={!props.visible}
          onPress={() => {
            if (props.visible) props.activate();
          }}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            backgroundColor: theme().colors.raised,
            ...(isTerminal()
              ? {}
              : {
                  borderWidth: 1,
                  borderColor: theme().colors.line,
                  boxShadow: resolveFloatingElevation(theme()) ?? '',
                }),
          }}
          emphasis="default"
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <If when={!props.paused}>
            <Icon name="latest" color={theme().colors.secondary} />
          </If>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
            {props.paused ? tr('Resume following') : tr('Latest')}
          </Text>
        </Button>
      </Presence>
      <If when={props.returnPrevious !== undefined}>
        <Presence
          when={Boolean(props.returnPrevious?.visible)}
          class={motionClass()}
          startingClass={startingClass()}
          endingClass={endingClass()}
          style={{ pointerEvents: props.returnPrevious?.visible ? 'box-none' : 'none' }}
        >
          <Button
            accessibilityLabel={props.returnPrevious?.label ?? tr('Return to previous position')}
            disabled={!props.returnPrevious?.visible}
            onPress={() => {
              if (props.returnPrevious?.visible) props.returnPrevious.activate();
            }}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              backgroundColor: theme().colors.raised,
            }}
            emphasis="default"
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon
              name={props.returnPrevious?.result ? 'conversation' : 'undo'}
              size={13}
              color={theme().colors.secondary}
            />
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
              {props.returnPrevious?.label ?? tr('Return to previous position')}
            </Text>
          </Button>
        </Presence>
      </If>
    </View>
  );
}
