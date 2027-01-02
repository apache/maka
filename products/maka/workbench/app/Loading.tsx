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
  Canvas,
  cleanup,
  createAnimatedValue,
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type ViewRef,
  Easing,
} from 'nsh';
import { Presence } from 'nsh/base';
import { appearance } from './appearance';
import { tr } from './locale';
import {
  createAgentLoaderDriver,
  drawAgentLoader,
  LOADER_TOKENS,
  type AgentLoaderState,
} from './agentLoader';
import { STREAM_TOKENS, subscribeStreamFrame } from './streamPacing';
import { StreamText } from './StreamText';
import {
  FONT_SIZES,
  MOTION_TOKENS,
  proportionalLineHeight,
  resolveThemeNominalRadius,
  useDelayedLoading,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const easeCurve = () => untracked(() => theme().motion.easeCurve);
const DISCLOSURE_LEADING_SLOT = 16;
const DISCLOSURE_GAP = 8;
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: proportionalLineHeight(FONT_SIZES.secondary, t.terminal),
});
import { Icon } from './Icon';

export function LoadingIndicator(props: { label?: string; size?: number; color?: string }) {
  const size = props.size ?? 16;
  return (
    <View
      role="progressbar"
      accessibilityLabel={props.label ?? tr('Loading…')}
      style={{
        width: size,
        height: size,
        flexShrink: 0,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <If when={platform.idiom === 'terminal'}>
        <Text
          accessibilityElementsHidden
          style={{ color: props.color ?? theme().colors.muted, lineHeight: size }}
        >
          ◌
        </Text>
      </If>
      <If when={platform.idiom !== 'terminal'}>
        <View
          accessibilityElementsHidden
          style={{
            width: size,
            height: size,
            animationName: 'spin',
            animationDuration: theme().motion.spin,
            animationTimingFunction: 'linear',
            animationIterationCount: 'infinite',
            animationFrameRate: 30,
          }}
        >
          <Icon name="loader" size={size} color={props.color ?? theme().colors.muted} />
        </View>
      </If>
    </View>
  );
}

export const LOADING_DELAY_MS = MOTION_TOKENS.feedbackDelay;

function useDelayedVisibility(
  active: () => boolean,
  delay: number | undefined,
  minHold: number | undefined,
): () => boolean {
  const ms = delay ?? LOADING_DELAY_MS;
  return useDelayedLoading(active, { delay: ms, minHold: minHold ?? theme().motion.feedbackMin });
}

/**
 * Coordinates a skeleton/spinner with real content: waits `delay` (300ms) before showing
 * the placeholder so fast loads never flash, holds it for at least `minHold` (500ms) once
 * visible, and cross-fades cleanly into the loaded content.
 */
export function LoadingReveal(props: {
  loading: boolean;
  delay?: number;
  minHold?: number;
  fallback: JSX.Element;
  children: JSX.Element;
  style?: object;
}) {
  const isTerminal = () => theme().terminal;
  const showPlaceholder = useDelayedVisibility(() => props.loading, props.delay, props.minHold);
  const revealedFromPlaceholder = signal(false);
  effect(() => {
    if (showPlaceholder()) revealedFromPlaceholder.set(true);
  });
  const showContent = () => !props.loading && !showPlaceholder();
  return (
    <View style={[{ position: 'relative', flex: 1, minHeight: 0 }, props.style]}>
      <Presence
        when={showPlaceholder()}
        class={
          isTerminal()
            ? undefined
            : `transition-opacity duration-${theme().motion.collapse} ease-in-out motion-reduce:transition-none`
        }
        startingClass={isTerminal() ? undefined : 'opacity-0'}
        endingClass={isTerminal() ? undefined : `opacity-0 duration-${theme().motion.indicatorOut}`}
        style={{
          position: 'absolute',
          left: 0,
          right: 0,
          top: 0,
          bottom: 0,
          pointerEvents: showPlaceholder() ? 'auto' : 'none',
        }}
      >
        {props.fallback}
      </Presence>
      <Presence
        when={showContent()}
        class={
          isTerminal()
            ? undefined
            : `transition-opacity duration-${theme().motion.collapse} ease-in-out motion-reduce:transition-none`
        }
        startingClass={isTerminal() || !revealedFromPlaceholder() ? undefined : 'opacity-0'}
        endingClass={isTerminal() ? undefined : `opacity-0 duration-${theme().motion.indicatorOut}`}
        style={{ flex: 1, minHeight: 0 }}
      >
        {props.children}
      </Presence>
    </View>
  );
}

export function LoadingState(props: {
  label?: string;
  delay?: number;
  active?: boolean;
  minHold?: number;
}) {
  const isTerminal = () => theme().terminal;
  const shown = useDelayedVisibility(() => props.active !== false, props.delay, props.minHold);
  return (
    <View
      style={{
        flex: 1,
        minHeight: 48,
        paddingVertical: 16,
        alignItems: 'center',
        justifyContent: 'center',
        gap: 8,
      }}
    >
      <Presence
        when={shown()}
        class={
          isTerminal()
            ? undefined
            : `transition-opacity duration-${theme().motion.indicatorIn} ease-in-out motion-reduce:transition-none`
        }
        startingClass={isTerminal() ? undefined : 'opacity-0'}
        endingClass={isTerminal() ? undefined : `opacity-0 duration-${theme().motion.indicatorOut}`}
        style={{ alignItems: 'center', justifyContent: 'center', gap: 8 }}
      >
        <LoadingIndicator size={24} label={props.label} />
        <If when={isTerminal()}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {props.label ?? tr('Loading…')}
          </Text>
        </If>
      </Presence>
    </View>
  );
}

/**
 * Shared pulse container for skeleton placeholders: one native `glow` loop on
 * the root animates every nested block together without layout measurement.
 */
export function SkeletonGroup(props: {
  children: JSX.Element;
  label?: string;
  delay?: number;
  active?: boolean;
  minHold?: number;
  style?: object;
}) {
  const shown = useDelayedVisibility(() => props.active !== false, props.delay, props.minHold);
  const isTerminal = () => theme().terminal;
  return (
    <If
      when={!isTerminal()}
      else={
        <If when={shown()}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {props.label ?? tr('Loading…')}
          </Text>
        </If>
      }
    >
      <Presence
        when={shown()}
        class={`transition-opacity duration-${theme().motion.indicatorIn} ease-in-out motion-reduce:transition-none`}
        startingClass="opacity-0"
        endingClass={`opacity-0 duration-${theme().motion.indicatorOut}`}
        style={{ flex: 1, minHeight: 0 }}
      >
        <View
          role="progressbar"
          accessibilityLabel={props.label ?? tr('Loading…')}
          style={[
            {
              animationName: reduceMotion() ? 'none' : 'pulse',
              animationDuration: theme().motion.pulse,
              animationTimingFunction: 'ease-in-out',
              animationIterationCount: 'infinite',
              animationFrameRate: 24,
            },
            props.style,
          ]}
        >
          {props.children}
        </View>
      </Presence>
    </If>
  );
}

export function SkeletonBlock(props: {
  width?: number | string;
  height: number;
  radius?: number;
  flex?: number;
  style?: object;
}) {
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: props.width,
          height: props.height,
          flex: props.flex,
          borderRadius: props.radius ?? 4,
          backgroundColor: theme().colors.pressed,
        },
        props.style,
      ]}
    />
  );
}

/** Compact single-line placeholder rendered immediately to keep row height steady. */
export function InlineSkeletonLine(props: {
  width?: number | string;
  height?: number;
  label?: string;
}) {
  const height = props.height ?? 12;
  return (
    <SkeletonGroup
      delay={0}
      label={props.label}
      style={{ paddingVertical: 2, alignSelf: 'flex-start' }}
    >
      <SkeletonBlock width={props.width ?? 148} height={height} radius={4} />
    </SkeletonGroup>
  );
}

const SIDEBAR_TITLE_WIDTHS = ['74%', '58%', '82%', '64%', '70%'] as const;
const SIDEBAR_META_WIDTHS = ['42%', '36%', '48%', '38%', '44%'] as const;

export function SidebarListSkeleton(props?: { rows?: number; delay?: number; label?: string }) {
  const count = props?.rows ?? 5;
  const rows = Array.from({ length: count }, (_, index) => index);
  return (
    <SkeletonGroup
      delay={props?.delay}
      label={props?.label ?? tr('Loading…')}
      style={{ flex: 1, paddingHorizontal: 12, paddingVertical: 10, gap: 14 }}
    >
      {rows.map((index) => (
        <View style={{ gap: 6, paddingVertical: 2 }}>
          <SkeletonBlock
            width={SIDEBAR_TITLE_WIDTHS[index % SIDEBAR_TITLE_WIDTHS.length]}
            height={12}
            radius={4}
          />
          <SkeletonBlock
            width={SIDEBAR_META_WIDTHS[index % SIDEBAR_META_WIDTHS.length]}
            height={10}
            radius={3}
          />
        </View>
      ))}
    </SkeletonGroup>
  );
}

/** Lightweight non-spinner placeholder for lazy plugin panes and stage views. */
export function PaneSkeleton(props?: { delay?: number; label?: string }) {
  return (
    <SkeletonGroup
      delay={props?.delay}
      label={props?.label ?? tr('Loading…')}
      style={{
        flex: 1,
        width: '100%',
        paddingHorizontal: 20,
        paddingVertical: 18,
        gap: 14,
      }}
    >
      <SkeletonBlock width="42%" height={14} radius={4} />
      <View style={{ gap: 10 }}>
        <SkeletonBlock width="88%" height={12} radius={4} />
        <SkeletonBlock width="76%" height={12} radius={4} />
        <SkeletonBlock width="58%" height={12} radius={4} />
      </View>
    </SkeletonGroup>
  );
}

export function ConversationSkeleton(props?: { delay?: number; label?: string }) {
  return (
    <SkeletonGroup
      delay={props?.delay}
      label={props?.label ?? tr('Loading session history…')}
      style={{
        flex: 1,
        width: '100%',
        alignItems: 'center',
        paddingHorizontal: 24,
        paddingTop: 32,
      }}
    >
      <View style={{ width: '100%', maxWidth: 720, gap: 28 }}>
        <View style={{ alignItems: 'flex-end' }}>
          <SkeletonBlock width="38%" height={32} radius={12} />
        </View>
        <View style={{ gap: 10 }}>
          <SkeletonBlock width="90%" height={12} radius={4} />
          <SkeletonBlock width="82%" height={12} radius={4} />
          <SkeletonBlock width="54%" height={12} radius={4} />
        </View>
        <View style={{ alignItems: 'flex-end' }}>
          <SkeletonBlock width="28%" height={28} radius={12} />
        </View>
        <View style={{ gap: 10 }}>
          <SkeletonBlock width="86%" height={12} radius={4} />
          <SkeletonBlock width="66%" height={12} radius={4} />
        </View>
      </View>
    </SkeletonGroup>
  );
}

const SETTINGS_LABEL_WIDTHS = [132, 158, 118, 146] as const;
const SETTINGS_DESC_WIDTHS = ['58%', '46%', '64%', '50%'] as const;

export function SettingsSkeleton(props?: {
  rows?: number;
  sections?: number;
  delay?: number;
  padded?: boolean;
  label?: string;
}) {
  const sections = Array.from({ length: props?.sections ?? 1 }, (_, index) => index);
  const rows = Array.from({ length: props?.rows ?? 3 }, (_, index) => index);
  const padded = props?.padded ?? true;
  return (
    <SkeletonGroup
      delay={props?.delay}
      label={props?.label ?? tr('Loading settings…')}
      style={{
        gap: 24,
        paddingHorizontal: padded ? 24 : 0,
        paddingTop: padded ? 4 : 0,
        paddingBottom: padded ? 24 : 0,
      }}
    >
      {sections.map((sectionIndex) => (
        <View style={{ gap: 8 }}>
          <View style={{ paddingLeft: 12, minHeight: 20, justifyContent: 'center' }}>
            <SkeletonBlock width={sectionIndex === 0 ? 96 : 112} height={11} radius={3} />
          </View>
          <View
            style={{
              backgroundColor: theme().colors.surface,
              borderRadius: resolveThemeNominalRadius(theme(), 12),
              overflow: 'hidden',
            }}
          >
            {rows.map((rowIndex) => (
              <View
                style={{
                  minHeight: 44,
                  paddingHorizontal: 12,
                  paddingVertical: 10,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 12,
                  borderTopWidth: rowIndex === 0 ? 0 : 1,
                  borderTopColor: theme().colors.line,
                }}
              >
                <SkeletonBlock width={28} height={28} radius={8} />
                <View style={{ flex: 1, minWidth: 0, gap: 6 }}>
                  <SkeletonBlock
                    width={
                      SETTINGS_LABEL_WIDTHS[
                        (sectionIndex * 2 + rowIndex) % SETTINGS_LABEL_WIDTHS.length
                      ]
                    }
                    height={13}
                    radius={4}
                  />
                  <SkeletonBlock
                    width={
                      SETTINGS_DESC_WIDTHS[
                        (sectionIndex * 2 + rowIndex) % SETTINGS_DESC_WIDTHS.length
                      ]
                    }
                    height={10}
                    radius={3}
                  />
                </View>
                <SkeletonBlock width={34} height={20} radius={10} />
              </View>
            ))}
          </View>
        </View>
      ))}
    </SkeletonGroup>
  );
}

/**
 * What is happening right now, with a band of light passing over it. The
 * text is drawn bright and a dimming veil of the panel's color slides across
 * it with a clear gap, so only the content's background may sit behind it.
 */
export function ShimmerText(props: { text: string; style: object }) {
  const width = signal(0);
  const sweep = createAnimatedValue(0);
  const still = () => platform.idiom === 'terminal' || reduceMotion();
  effect(() => {
    const span = width();
    if (still() || span === 0) return;
    sweep.set(-2 * span);
    void sweep.keyframes([-2 * span, 0], {
      duration: STREAM_TOKENS.wait.shimmerCycleMs,
      easing: 'linear',
      iterations: 'infinite',
      frameRate: 60,
    });
    cleanup(() => sweep.stop());
  });
  const veil = () => `${theme().surfaces.panel.background}66`;
  return (
    <View
      style={{ flexShrink: 1, minWidth: 0, overflow: 'hidden' }}
      onLayout={({ bounds }) => width.set(Math.round(bounds.size.width))}
    >
      <Text
        style={[
          { ...props.style, color: still() ? theme().colors.secondary : theme().colors.text },
          { numberOfLines: 1 },
        ]}
      >
        {props.text}
      </Text>
      <If when={!still() && width() > 0}>
        <View
          accessibilityElementsHidden
          style={[
            {
              position: 'absolute',
              top: 0,
              bottom: 0,
              left: 0,
              width: 3 * width(),
              backgroundImage: `linear-gradient(90deg, ${veil()} 0%, ${veil()} 38%, ${theme().surfaces.panel.background}00 50%, ${veil()} 62%, ${veil()} 100%)`,
              transform: [{ translateX: sweep }],
            },
            { pointerEvents: 'none' },
          ]}
        />
      </If>
    </View>
  );
}

/**
 * One line of text that changes: the text it had leaves upward as it fades and
 * the new one comes up into its place, so a row whose label follows the work
 * does not blink from one label to the next.
 */
export function FadingText(props: {
  text: string;
  style: object;
  color: string;
  shimmer?: boolean;
}) {
  const still = () => platform.idiom === 'terminal' || reduceMotion();
  const shown = signal(props.text);
  const leaving = signal<string | null>(null);
  const leavingWidth = signal<number | undefined>(undefined);
  const mix = createAnimatedValue(1);
  let change = 0;
  let width = 0;
  let root: ViewRef | undefined;
  effect(() => {
    const next = props.text;
    const current = untracked(shown);
    if (next === current) return;
    shown.set(next);
    if (still()) return;
    leavingWidth.set(width > 0 ? width : undefined);
    leaving.set(current);
    // What follows the title glides to where the new one ends. Only that: an
    // animation of the whole turn would also delay the list following its end.
    root?.animateLayout({ type: 'bezier', bezier: [...easeCurve()], duration: 200 });
    const mine = ++change;
    mix.set(0);
    void mix.timing(1, { duration: 200, easing: Easing.bezier(...easeCurve()) }).then(() => {
      if (mine === change) leaving.set(null);
    });
  });
  cleanup(() => mix.stop());
  return (
    <View
      ref={(view) => {
        root = view;
      }}
      onLayout={({ bounds }) => {
        width = bounds.size.width;
      }}
      style={{ flexShrink: 1, minWidth: 0 }}
    >
      <View
        style={{
          opacity: mix,
          transform: [{ translateY: mix.interpolate({ inputRange: [0, 1], outputRange: [5, 0] }) }],
        }}
      >
        <If
          when={props.shimmer}
          else={
            <Text
              style={[
                { ...props.style, color: props.color },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {shown()}
            </Text>
          }
        >
          <ShimmerText text={shown()} style={props.style} />
        </If>
      </View>
      <If when={leaving() !== null}>
        <View
          accessibilityElementsHidden
          style={[
            {
              position: 'absolute',
              left: 0,
              top: 0,
              // Its own measured width, not the width of the title that took its place.
              width: leavingWidth(),
              opacity: mix.interpolate({ inputRange: [0, 0.6, 1], outputRange: [1, 0, 0] }),
              transform: [
                { translateY: mix.interpolate({ inputRange: [0, 1], outputRange: [0, -5] }) },
              ],
            },
            { pointerEvents: 'none' },
          ]}
        >
          <Text
            style={[
              { ...props.style, color: props.color },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {leaving() ?? ''}
          </Text>
        </View>
      </If>
    </View>
  );
}

export type { AgentLoaderState };

export function createRiseMotion(options: {
  distance: number;
  durationMs?: number;
  initialVisible?: boolean;
}) {
  const still = () => platform.idiom === 'terminal' || reduceMotion();
  const showNow = options.initialVisible || still();
  const opacity = createAnimatedValue(showNow ? 1 : 0);
  const translateY = createAnimatedValue(showNow ? 0 : options.distance);
  const duration = options.durationMs ?? STREAM_TOKENS.rise.durationMs;

  const play = () => {
    opacity.stop();
    translateY.stop();
    if (still()) {
      opacity.set(1);
      translateY.set(0);
      return;
    }
    opacity.set(0);
    translateY.set(options.distance);
    const timing = { duration, easing: Easing.bezier(...easeCurve()) };
    void opacity.timing(1, timing);
    void translateY.timing(0, timing);
  };

  cleanup(() => {
    opacity.stop();
    translateY.stop();
  });

  return { opacity, translateY, play };
}

export function AgentLoader(props: {
  state?: () => AgentLoaderState;
  size?: number;
  labelSize?: number;
  surface?: () => string;
  color?: () => string;
  nudgeY?: number;
  onSettled?: (state: 'done' | 'error') => void;
}) {
  const state = () => props.state?.() ?? 'thinking';
  const size = () => props.size ?? Math.round((props.labelSize ?? 13) * LOADER_TOKENS.sizeRatio);
  const still = () => platform.idiom === 'terminal' || reduceMotion();
  const tick = signal(0);
  const driver = createAgentLoaderDriver({
    initialState: untracked(state),
    isStill: still,
    subscribeFrame: subscribeStreamFrame,
    onFrame: (nowMs) => tick.set(nowMs),
    onSettled: props.onSettled,
  });

  effect(() => {
    driver.sync(state(), still());
    tick.set(untracked(tick) + 1);
  });

  cleanup(driver.stop);

  if (platform.idiom === 'terminal') {
    const icon = () => (state() === 'error' ? 'statusError' : 'thinking');
    const tone = () =>
      state() === 'error' ? theme().colors.danger : (props.color?.() ?? theme().colors.text);
    return <Icon name={icon()} color={tone()} />;
  }

  const nudge = props.nudgeY ?? 1;
  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        {
          width: size(),
          height: size(),
          flexShrink: 0,
          marginTop: nudge,
        },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        tick();
        drawAgentLoader(
          cx,
          size(),
          driver.engine,
          props.color?.() ?? theme().colors.text,
          props.surface?.() ?? theme().surfaces.panel.background,
          still(),
        );
      }}
    />
  );
}

function WaitIndicatorBody(props: {
  exiting: () => boolean;
  state: () => AgentLoaderState;
  label: () => string;
  labelSize: number;
  surface?: () => string;
  style?: object;
  onExited: () => void;
}) {
  const still = reduceMotion();
  const opacity = createAnimatedValue(still ? 1 : 0);
  const scale = createAnimatedValue(still ? 1 : STREAM_TOKENS.wait.enterScale);
  if (!still) {
    const timing = {
      duration: STREAM_TOKENS.wait.enterMs,
      easing: Easing.bezier(...untracked(() => theme().motion.easeCurve)),
    };
    void opacity.timing(1, timing);
    void scale.timing(1, timing);
  }
  effect(() => {
    if (!props.exiting()) {
      opacity.stop();
      scale.stop();
      if (reduceMotion()) {
        opacity.set(1);
        scale.set(1);
      } else {
        const timing = {
          duration: STREAM_TOKENS.wait.enterMs,
          easing: Easing.bezier(...untracked(() => theme().motion.easeCurve)),
        };
        void opacity.timing(1, timing);
        void scale.timing(1, timing);
      }
      return;
    }
    if (reduceMotion()) {
      props.onExited();
      return;
    }
    void opacity
      .timing(0, {
        duration: STREAM_TOKENS.wait.exitMs,
        easing: Easing.bezier(...untracked(() => theme().motion.easeCurve)),
      })
      .then(() => {
        if (untracked(props.exiting)) props.onExited();
      });
  });
  cleanup(() => {
    opacity.stop();
    scale.stop();
  });
  return (
    <View
      role="status"
      accessibilityLabel={props.label()}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: DISCLOSURE_GAP,
        ...(props.style ?? {}),
        opacity,
        transform: [{ scale }],
      }}
    >
      <If
        when={platform.idiom === 'terminal'}
        else={
          <>
            <View
              style={{
                width: DISCLOSURE_LEADING_SLOT,
                height: DISCLOSURE_LEADING_SLOT,
                flexShrink: 0,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <AgentLoader
                state={props.state}
                size={Math.min(
                  DISCLOSURE_LEADING_SLOT,
                  Math.round(props.labelSize * LOADER_TOKENS.sizeRatio),
                )}
                labelSize={props.labelSize}
                nudgeY={0}
                surface={props.surface}
              />
            </View>
            <If
              when={props.state() === 'thinking' || props.state() === 'working'}
              else={
                <Text
                  style={[
                    {
                      ...captionStyleOf(theme()),
                      color:
                        props.state() === 'error' ? theme().colors.danger : theme().colors.muted,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {props.label()}
                </Text>
              }
            >
              <ShimmerText text={props.label()} style={captionStyleOf(theme())} />
            </If>
          </>
        }
      >
        <Icon name="activity" color={theme().colors.accentText} />
        <Text
          style={[
            { ...captionStyleOf(theme()), color: theme().colors.muted },
            { numberOfLines: 1 },
          ]}
        >
          {props.label()}
        </Text>
      </If>
    </View>
  );
}

export function WaitIndicator(props: {
  active?: () => boolean;
  state?: () => AgentLoaderState;
  label?: () => string;
  labelSize?: number;
  surface?: () => string;
  skipDelayMs?: number;
  style?: object;
}) {
  const active = () => props.active?.() ?? true;
  const state = () => props.state?.() ?? 'thinking';
  const label = () => props.label?.() ?? tr('Thinking');
  const labelSize = props.labelSize ?? 13;
  const skipMs = props.skipDelayMs ?? STREAM_TOKENS.wait.skipThresholdMs;
  const visible = signal(skipMs <= 0 && active());
  const exiting = signal(false);
  let delayTimer: ReturnType<typeof setTimeout> | null = null;

  const clearDelay = () => {
    if (delayTimer !== null) {
      clearTimeout(delayTimer);
      delayTimer = null;
    }
  };

  effect(() => {
    const isActive = active();
    clearDelay();
    if (isActive) {
      exiting.set(false);
      if (!untracked(visible)) {
        if (skipMs > 0) {
          delayTimer = setTimeout(() => {
            delayTimer = null;
            if (untracked(active)) visible.set(true);
          }, skipMs);
        } else {
          visible.set(true);
        }
      }
    } else if (untracked(visible)) {
      exiting.set(true);
    }
  });

  cleanup(clearDelay);

  return (
    <If when={visible()}>
      <WaitIndicatorBody
        exiting={exiting}
        state={state}
        label={label}
        labelSize={labelSize}
        surface={props.surface}
        style={props.style}
        onExited={() => {
          if (!untracked(active)) visible.set(false);
        }}
      />
    </If>
  );
}

const PEEK_LINE = 20;
const PEEK_LINES = 3;
const PEEK_TAIL = 480;

function thoughtTail(thought: string) {
  const text = thought
    .trimEnd()
    .replace(/`([^`\n]*)`?|\*\*|^#{1,6} +|\*(?![\s\S])/gm, (_, code) => code ?? '')
    .replace(/\n\s*\n/g, '\n');
  if (text.length <= PEEK_TAIL) return text;
  const paragraph = text.lastIndexOf('\n', text.length - PEEK_TAIL);
  if (paragraph >= 0 && text.length - paragraph <= PEEK_TAIL * 1.5)
    return text.slice(paragraph + 1);
  const step = PEEK_TAIL / 2;
  const cut = text.slice(Math.floor((text.length - PEEK_TAIL) / step) * step);
  const space = cut.search(/\s/);
  return space >= 0 && space < 80 ? cut.slice(space + 1) : cut;
}

/**
 * The last lines of what a model is thinking, while it thinks: a window of
 * three lines that the text passes through, fading out at its top and bottom.
 * Only the content's background may sit behind it.
 */
export function ThinkingPeek(props: { text(): string; inset?: number; active?: () => boolean }) {
  const shown = createAnimatedValue(reduceMotion() ? 1 : 0);
  if (!reduceMotion())
    void shown.timing(1, { duration: 200, easing: Easing.bezier(...easeCurve()) });
  // New lines push the text up; it slides there instead of jumping.
  const pushed = createAnimatedValue(0);
  let height = 0;
  // The window grows with the text to three lines, the text starting under the
  // header; past that the text passes through it. It keeps the height it has
  // reached: a new, short thought does not shrink it.
  const reached = signal(0);
  const overflowing = signal(false);
  let frame: ViewRef | undefined;
  cleanup(() => {
    shown.stop();
    pushed.stop();
  });
  const tailText = () => thoughtTail(props.text());
  // Text grows with the window's text size, and the window with it.
  const line = () => PEEK_LINE * appearance.textSize();
  const fade = (from: string, to: string) => `linear-gradient(180deg, ${from} 0%, ${to} 100%)`;
  return (
    <View
      ref={(view) => {
        frame = view;
      }}
      style={{
        // The window is as high as the text has reached, up to three lines; the
        // text is measured apart from it, so the height can follow in a glide.
        height: reached() + 6,
        marginTop: 4,
        marginLeft: props.inset ?? 24,
        overflow: 'hidden',
        opacity: shown,
      }}
    >
      <View
        style={{
          position: 'absolute',
          left: 0,
          right: 0,
          // Past three lines the text passes through: its end stays in view.
          ...(overflowing() ? { bottom: 6 } : { top: 0 }),
          transform: [{ translateY: pushed }],
        }}
        onLayout={({ bounds }) => {
          const window = line() * PEEK_LINES;
          const before = Math.max(0, height - window);
          height = bounds.size.height;
          const over = Math.max(0, height - window);
          const reach = Math.max(reached(), Math.min(height, window));
          if (reach !== reached()) {
            // Only the window and what it pushes: the list keeps following at once.
            if (!reduceMotion())
              frame?.animateLayout({
                type: 'bezier',
                bezier: [...easeCurve()],
                duration: 200,
              });
            reached.set(reach);
          }
          overflowing.set(over > 0);
          if (over === 0) {
            if (before > 0) pushed.set(0);
            return;
          }
          // Only what is pushed out at the top moves the text in view.
          const moved = over - before;
          if (moved <= 0 || moved > window || reduceMotion()) return;
          pushed.set(moved);
          void pushed.timing(0, { duration: 300, easing: Easing.bezier(...easeCurve()) });
        }}
      >
        <StreamText
          text={tailText}
          active={() => props.active?.() ?? true}
          color={() => theme().colors.muted}
          style={{ ...captionStyleOf(theme()), lineHeight: PEEK_LINE, userSelect: 'none' }}
        />
      </View>
      <View
        accessibilityElementsHidden
        style={[
          {
            position: 'absolute',
            top: 0,
            left: 0,
            right: 0,
            height: line() * 1.5,
            opacity: overflowing() ? 1 : 0,
            backgroundImage: fade(
              theme().surfaces.panel.background,
              `${theme().surfaces.panel.background}00`,
            ),
          },
          { pointerEvents: 'none' },
        ]}
      />
      <View
        accessibilityElementsHidden
        style={[
          {
            position: 'absolute',
            bottom: 0,
            left: 0,
            right: 0,
            height: 6,
            backgroundImage: fade(
              `${theme().surfaces.panel.background}00`,
              theme().surfaces.panel.background,
            ),
          },
          { pointerEvents: 'none' },
        ]}
      />
    </View>
  );
}
