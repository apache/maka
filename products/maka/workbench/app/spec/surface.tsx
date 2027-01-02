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
  context,
  createAnimatedValue,
  Easing,
  effect,
  Text,
  View,
  type JSX,
  type TextStyle,
  type ViewStyle,
} from 'nsh';
import {
  Button,
  FONT_WEIGHTS,
  StatusDot,
  UiIcon,
  capsuleRadius,
  compositeOver,
  concentricRadius,
  parseHex,
  proportionalLineHeight,
  readable,
  resolveFocusRingStyle,
  resolveThemeCornerRadius,
  toHex,
  useResolvedTheme,
  withAlpha,
  type ResolvedTheme,
  type StatusDotTone,
} from '@maka-agent/ui';
import { formatSpecSourceRefLabel, type SpecSourceRef } from './sourceRefCore.ts';

export const TABULAR_NUMS: TextStyle = { fontVariant: ['tabular-nums'] };

export const SINGLE_LINE_ELLIPSIS: TextStyle = {
  numberOfLines: 1,
  textOverflow: 'ellipsis',
};

export const SPEC_SPRING = {
  stiffness: 504,
  damping: 38,
  mass: 1,
} as const;

export type SpecSurfaceDepth = {
  readonly depth: number;
  readonly outerRadius: number;
};

const SpecSurfaceDepthCtx = context<SpecSurfaceDepth>({ depth: 0, outerRadius: 16 });

export function useSpecSurfaceDepth(): SpecSurfaceDepth {
  return SpecSurfaceDepthCtx();
}

export function SpecSurfaceScope(props: {
  inset?: number;
  radius?: number;
  children: JSX.Element;
}) {
  const parent = useSpecSurfaceDepth();
  const nextOuter =
    props.radius !== undefined
      ? props.radius
      : concentricRadius(parent.outerRadius, props.inset ?? 4);
  return (
    <SpecSurfaceDepthCtx.Provider
      value={{
        depth: parent.depth + 1,
        outerRadius: nextOuter,
      }}
    >
      {props.children}
    </SpecSurfaceDepthCtx.Provider>
  );
}

/**
 * Returns theme-aware continuous corner styles. Preserves sharp 0px corners for
 * terminal and brutalist looks where nominal radius resolves to 0.
 */
export function continuousCorner(theme: ResolvedTheme, radius: number): ViewStyle {
  if (theme.terminal || radius <= 0) return { borderRadius: 0 };
  return { borderRadius: radius, borderCurve: 'continuous' };
}

/**
 * Resolves the root card radius from the active Look (0 for brutalist/terminal,
 * 18 for morandi, ~14 for default) and derives concentric inner radii via r = R - inset.
 */
export function resolveSpecRadius(
  theme: ResolvedTheme,
  surface: SpecSurfaceDepth,
  inset = 4,
): number {
  if (theme.terminal) return 0;
  const rootNominal = resolveThemeCornerRadius(theme, { kind: 'sheet' });
  if (rootNominal <= 0) return 0;
  if (surface.depth === 0) return rootNominal;
  const base = surface.outerRadius > 0 ? Math.min(surface.outerRadius, rootNominal) : rootNominal;
  return concentricRadius(base, inset);
}

/** Shifts a hex color lightly in OKLCH lightness for recessed wells or raised tiles. */
export function shiftOklchLightness(hex: string, deltaL: number): string {
  const parsed = parseHex(hex);
  if (!parsed) return hex;
  const [l, c, h] = parsed;
  const nextL = Math.max(0.06, Math.min(0.995, l + deltaL));
  return toHex([nextL, c, h]);
}

export type SpecSurfaceVariant = 'card' | 'well' | 'tile' | 'floating';

export type ResolvedSpecSurface = {
  readonly radius: number;
  readonly backgroundHex: string;
  readonly style: ViewStyle;
};

/**
 * Resolves tactile, lit-material surface recipes grounded in theme.surfaces and OKLab:
 * - card: top-level framed sheet with 1px specular rim, subtle top sheen, and dual shadow
 * - well: recessed inset cavity (code blocks, chart plots, tab tracks) with inner top shadow
 * - tile: subtly elevated inner card (KPIs, flow nodes, compare panels) with permanent 1px rim
 * - floating: elevated transient chrome (tooltips) with native glass effect when supported
 */
export function resolveSpecSurface(
  theme: ResolvedTheme,
  surface: SpecSurfaceDepth,
  variant: SpecSurfaceVariant,
  options: { inset?: number } = {},
): ResolvedSpecSurface {
  const inset = options.inset ?? 4;
  const rootNominal = theme.terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'sheet' });
  const isSharpLook = theme.terminal || rootNominal <= 0;
  const radius =
    variant === 'floating'
      ? isSharpLook
        ? 0
        : resolveThemeCornerRadius(theme, { kind: 'floating' })
      : resolveSpecRadius(theme, surface, inset);

  if (theme.terminal) {
    const bg =
      variant === 'floating'
        ? theme.surfaces.floating.background
        : variant === 'well'
          ? theme.surfaces.inline.background
          : theme.surfaces.sheet.background;
    return {
      radius: 0,
      backgroundHex: bg,
      style: {
        backgroundColor: bg,
        borderWidth: theme.geometry.lineWidth,
        borderColor: theme.colors.line,
        borderRadius: 0,
      },
    };
  }

  if (variant === 'floating') {
    const bg = theme.surfaces.floating.background;
    const useGlass = !theme.highContrast && !isSharpLook;
    return {
      radius,
      backgroundHex: bg,
      style: {
        backgroundColor: useGlass ? withAlpha(bg, theme.dark ? 0.82 : 0.86) : bg,
        ...(useGlass ? { glassEffect: 'regular' as const } : {}),
        borderWidth: theme.highContrast ? 1.5 : 1,
        borderColor: theme.highContrast
          ? theme.colors.text
          : withAlpha(theme.colors.line, theme.dark ? 0.72 : 0.86),
        ...(theme.highContrast
          ? {}
          : {
              boxShadow: theme.dark
                ? 'inset 0 1px 0 rgba(255,255,255,0.12), 0 10px 28px -6px rgba(0,0,0,0.48), 0 2px 6px rgba(0,0,0,0.28)'
                : 'inset 0 1px 0 rgba(255,255,255,0.92), 0 10px 26px -8px rgba(15,23,42,0.14), 0 2px 6px rgba(15,23,42,0.06)',
            }),
        ...continuousCorner(theme, radius),
      },
    };
  }

  const isHardBorderLook = theme.highContrast || isSharpLook || theme.geometry.lineWidth > 1;

  if (variant === 'card') {
    const baseBg = theme.surfaces.sheet.background;
    if (isHardBorderLook) {
      return {
        radius,
        backgroundHex: baseBg,
        style: {
          backgroundColor: baseBg,
          borderWidth: Math.max(theme.highContrast ? 1.5 : 1, theme.geometry.lineWidth),
          borderColor: theme.highContrast ? theme.colors.text : theme.surfaces.sheet.border,
          ...(theme.surfaces.sheet.boxShadow ? { boxShadow: theme.surfaces.sheet.boxShadow } : {}),
          ...continuousCorner(theme, radius),
        },
      };
    }

    const nested = surface.depth > 0;
    const bg = nested ? theme.surfaces.group.background : baseBg;
    return {
      radius,
      backgroundHex: bg,
      style: {
        backgroundColor: bg,
        borderWidth: 1,
        borderColor: withAlpha(
          theme.colors.line,
          nested ? (theme.dark ? 0.24 : 0.26) : theme.dark ? 0.36 : 0.38,
        ),
        ...(!nested
          ? {
              backgroundImage: theme.dark
                ? 'linear-gradient(180deg, rgba(255,255,255,0.042) 0%, rgba(255,255,255,0) 40%)'
                : 'linear-gradient(180deg, rgba(255,255,255,0.78) 0%, rgba(255,255,255,0) 36%)',
              boxShadow: theme.dark
                ? 'inset 0 1px 0 rgba(255,255,255,0.09), 0 1px 2px rgba(0,0,0,0.34), 0 12px 28px -10px rgba(0,0,0,0.42)'
                : 'inset 0 1px 0 rgba(255,255,255,0.95), 0 1px 2px rgba(15,23,42,0.04), 0 12px 28px -12px rgba(15,23,42,0.09)',
            }
          : {}),
        ...continuousCorner(theme, radius),
      },
    };
  }

  if (variant === 'well') {
    const rawWell = shiftOklchLightness(
      theme.surfaces.group.background,
      theme.dark ? -0.022 : -0.016,
    );
    return {
      radius,
      backgroundHex: rawWell,
      style: {
        backgroundColor: rawWell,
        borderWidth: isHardBorderLook ? theme.geometry.lineWidth : 1,
        borderColor: isHardBorderLook
          ? theme.colors.line
          : withAlpha(theme.colors.line, theme.dark ? 0.22 : 0.26),
        ...(isHardBorderLook
          ? {}
          : {
              boxShadow: theme.dark
                ? 'inset 0 1px 3px rgba(0,0,0,0.36)'
                : 'inset 0 1px 2px rgba(15,23,42,0.045)',
            }),
        ...continuousCorner(theme, radius),
      },
    };
  }

  const tileBg = shiftOklchLightness(theme.surfaces.sheet.background, theme.dark ? 0.024 : 0.008);
  return {
    radius,
    backgroundHex: tileBg,
    style: {
      backgroundColor: tileBg,
      borderWidth: isHardBorderLook ? theme.geometry.lineWidth : 1,
      borderColor: isHardBorderLook
        ? theme.colors.line
        : withAlpha(theme.colors.line, theme.dark ? 0.3 : 0.34),
      ...(isHardBorderLook
        ? {}
        : {
            boxShadow: theme.dark
              ? 'inset 0 1px 0 rgba(255,255,255,0.075), 0 1px 3px rgba(0,0,0,0.24)'
              : 'inset 0 1px 0 rgba(255,255,255,0.95), 0 1px 3px rgba(15,23,42,0.045)',
          }),
      ...continuousCorner(theme, radius),
    },
  };
}

export function resolveSpecContainerStyle(
  theme: ResolvedTheme,
  surface: SpecSurfaceDepth,
  options: { radius?: number; inset?: number; lifted?: boolean } = {},
): { style: ViewStyle; radius: number; backgroundHex: string } {
  const variant: SpecSurfaceVariant =
    surface.depth === 0 ? 'card' : options.lifted ? 'tile' : 'well';
  return resolveSpecSurface(theme, surface, variant, { inset: options.inset ?? 4 });
}

export function resolveSpecFloatingCardStyle(theme: ResolvedTheme): ViewStyle {
  return resolveSpecSurface(theme, { depth: 0, outerRadius: 12 }, 'floating').style;
}

export type SpecTonePalette = {
  readonly solid: string;
  readonly solidSoft: string;
  readonly fill: string;
  readonly ink: string;
  readonly border: string;
  readonly gloss: string;
  readonly dotTone: StatusDotTone;
  readonly isDim: boolean;
};

function capChroma(hex: string, maxChroma: number, targetL?: number): string {
  const parsed = parseHex(hex);
  if (!parsed) return hex;
  const [l, c, h] = parsed;
  return toHex([targetL ?? l, Math.min(c, maxChroma), h]);
}

/**
 * Derives low-chroma printed-glaze semantic tones in OKLCH with WCAG contrast solving
 * (>= 4.5:1 normal, >= 7.0:1 highContrast) against the actual backing surface.
 * Never dims colored text with arbitrary opacity.
 */
export function resolveSpecTone(
  status: string | undefined,
  theme: ResolvedTheme,
  backingHex?: string,
): SpecTonePalette {
  const bg = backingHex ?? theme.surfaces.sheet.background;
  const minRatio = theme.highContrast ? 7.0 : 4.5;
  const maxC = theme.highContrast ? 0.165 : theme.dark ? 0.118 : 0.128;

  const build = (
    rawBase: string,
    dotTone: StatusDotTone,
    tintAlphaDark: number,
    tintAlphaLight: number,
  ): SpecTonePalette => {
    const glazed = capChroma(rawBase, maxC);
    const fillAlpha = theme.highContrast
      ? theme.dark
        ? 0.24
        : 0.16
      : theme.dark
        ? tintAlphaDark
        : tintAlphaLight;
    const fill = withAlpha(glazed, fillAlpha);
    const compositedFill = compositeOver(fill, bg);
    const ink = readable(glazed, compositedFill, minRatio);
    const solidSoft = shiftOklchLightness(glazed, theme.dark ? 0.06 : -0.05);
    const border = withAlpha(glazed, theme.highContrast ? 0.85 : theme.dark ? 0.42 : 0.34);
    const gloss = theme.dark
      ? `linear-gradient(180deg, ${withAlpha(solidSoft, 0.96)} 0%, ${withAlpha(glazed, 0.86)} 100%)`
      : `linear-gradient(180deg, ${withAlpha(glazed, 0.94)} 0%, ${withAlpha(solidSoft, 0.98)} 100%)`;
    return { solid: glazed, solidSoft, fill, ink, border, gloss, dotTone, isDim: false };
  };

  switch (status) {
    case 'doing':
    case 'active':
    case 'changed':
    case 'accent':
    case 'info':
      return build(theme.colors.accent, 'accent', 0.14, 0.085);
    case 'done':
    case 'ok':
    case 'improved':
    case 'success':
      return build(theme.colors.success, 'success', 0.14, 0.08);
    case 'failed':
    case 'error':
    case 'danger':
      return build(theme.colors.danger, 'danger', 0.15, 0.085);
    case 'slow':
    case 'warning':
      return build(theme.colors.warning, 'warning', 0.15, 0.09);
    case 'dim': {
      const fill = withAlpha(theme.colors.text, theme.dark ? 0.025 : 0.02);
      const compositedFill = compositeOver(fill, bg);
      const ink = readable(theme.colors.muted, compositedFill, minRatio);
      return {
        solid: theme.colors.muted,
        solidSoft: theme.colors.muted,
        fill,
        ink,
        border: withAlpha(theme.colors.line, theme.dark ? 0.42 : 0.55),
        gloss: theme.colors.muted,
        dotTone: 'muted',
        isDim: true,
      };
    }
    default: {
      const fill = withAlpha(theme.colors.text, theme.dark ? 0.045 : 0.032);
      const compositedFill = compositeOver(fill, bg);
      const ink = readable(theme.colors.secondary, compositedFill, minRatio);
      return {
        solid: theme.colors.muted,
        solidSoft: theme.colors.secondary,
        fill,
        ink,
        border: withAlpha(theme.colors.line, theme.dark ? 0.56 : 0.7),
        gloss: theme.colors.secondary,
        dotTone: 'muted',
        isDim: false,
      };
    }
  }
}

/**
 * Resolves theme-aware motion transition strings. Under reducedMotion, retains gentle
 * opacity fades while disabling translation/scale/spring motion.
 */
export function specTransition(
  theme: ResolvedTheme,
  props: string,
  durationMs?: number,
  easing?: string,
): ViewStyle {
  if (theme.terminal) return {};
  if (theme.reducedMotion) {
    return { transition: `opacity ${theme.motion.hoverOut}ms ${theme.motion.easeOut}` };
  }
  return {
    transition: `${props} ${durationMs ?? theme.motion.hoverIn}ms ${easing ?? theme.motion.easeOut}`,
  };
}

/**
 * Subtle one-shot entrance stagger (28ms step, capped at 6 items) using native AnimatedValue.
 * Under reducedMotion, animates opacity only with zero vertical shift.
 */
export function SpecReveal(props: {
  index?: number;
  style?: ViewStyle;
  onLayout?: (event: {
    bounds: { origin: { x: number; y: number }; size: { width: number; height: number } };
  }) => void;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const idx = Math.max(0, Math.min(5, props.index ?? 0));
  const opacity = createAnimatedValue(theme().terminal ? 1 : 0);
  const translateY = createAnimatedValue(theme().terminal || theme().reducedMotion ? 0 : 6);

  effect(() => {
    const t = theme();
    if (t.terminal) {
      opacity.set(1);
      translateY.set(0);
      return;
    }
    const delay = idx * 28;
    const timer = setTimeout(() => {
      void opacity.timing(1, { duration: t.motion.collapse, easing: Easing.out(Easing.cubic) });
      if (!t.reducedMotion) {
        void translateY.timing(0, {
          duration: t.motion.collapse,
          easing: Easing.out(Easing.cubic),
        });
      }
    }, delay);
    cleanup(() => {
      clearTimeout(timer);
      opacity.stop();
      translateY.stop();
    });
  });

  return (
    <View
      onLayout={props.onLayout}
      style={[
        props.style,
        theme().terminal
          ? {}
          : theme().reducedMotion
            ? { opacity }
            : { opacity, transform: [{ translateY }] },
      ]}
    >
      {props.children}
    </View>
  );
}

/**
 * Middle-truncates file/diff sourceRef labels while preserving the filename and :line suffix
 * so critical line numbers are never clipped off the right edge.
 */
export function formatSpecSourceRefMiddle(ref: SpecSourceRef, maxChars = 28): string {
  const raw = formatSpecSourceRefLabel(ref);
  if (raw.length <= maxChars) return raw;

  if (ref.kind === 'file' || ref.kind === 'diff') {
    const prefix = ref.kind === 'diff' ? 'diff ' : '';
    const lineSuffix = ref.line ? `:${ref.line}` : '';
    const core = raw.startsWith(prefix) ? raw.slice(prefix.length) : raw;
    const withoutLine =
      lineSuffix && core.endsWith(lineSuffix) ? core.slice(0, -lineSuffix.length) : core;
    const budget = Math.max(8, maxChars - prefix.length - lineSuffix.length - 1);
    if (withoutLine.length <= budget) return `${prefix}${withoutLine}${lineSuffix}`;
    const head = Math.max(3, Math.floor(budget * 0.42));
    const tail = Math.max(4, budget - head);
    return `${prefix}${withoutLine.slice(0, head)}…${withoutLine.slice(-tail)}${lineSuffix}`;
  }

  const head = Math.max(4, Math.floor((maxChars - 1) * 0.55));
  const tail = Math.max(4, maxChars - 1 - head);
  return `${raw.slice(0, head)}…${raw.slice(-tail)}`;
}

export function SpecEmptyState(props: { message: string }) {
  const theme = () => useResolvedTheme();
  const sz = () => theme().typography.fontSizes.secondary;
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingVertical: 8,
        paddingHorizontal: 12,
      }}
    >
      <StatusDot tone="muted" surface="group" ring />
      <Text
        style={{
          fontSize: sz(),
          lineHeight: proportionalLineHeight(sz(), theme().terminal),
          color: theme().colors.muted,
        }}
      >
        {props.message}
      </Text>
    </View>
  );
}

export function SourceRefChip(props: {
  sourceRef: () => SpecSourceRef | null;
  canOpen: () => boolean;
  onOpen: (ref: SpecSourceRef) => void;
  compact?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const ref = () => props.sourceRef();
  const interactive = () => Boolean(ref() && props.canOpen());
  const iconName = () => {
    switch (ref()?.kind) {
      case 'diff':
        return 'diff';
      case 'session':
        return 'conversation';
      case 'tool':
        return 'terminal';
      default:
        return 'file';
    }
  };
  const labelText = () => (ref() ? formatSpecSourceRefMiddle(ref()!, props.compact ? 24 : 32) : '');
  const chipRadius = () => {
    const t = theme();
    if (t.terminal || resolveThemeCornerRadius(t, { kind: 'sheet' }) <= 0) return 0;
    return capsuleRadius(20);
  };

  const chipContent = (color: () => string) => (
    <>
      <UiIcon name={iconName()} size={12} color={color} />
      <Text
        style={{
          fontSize: theme().typography.fontSizes.caption,
          lineHeight: proportionalLineHeight(
            theme().typography.fontSizes.caption,
            theme().terminal,
          ),
          fontWeight: FONT_WEIGHTS.medium,
          color: color(),
          ...TABULAR_NUMS,
          ...SINGLE_LINE_ELLIPSIS,
        }}
      >
        {labelText()}
      </Text>
    </>
  );

  return (
    <If when={Boolean(ref())}>
      <If
        when={interactive()}
        else={
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingHorizontal: 8,
              paddingVertical: 2,
              backgroundColor: withAlpha(theme().colors.text, theme().dark ? 0.05 : 0.04),
              borderWidth: 1,
              borderColor: 'transparent',
              ...continuousCorner(theme(), chipRadius()),
            }}
          >
            {chipContent(() => theme().colors.muted)}
          </View>
        }
      >
        {(() => {
          const tone = () => resolveSpecTone('accent', theme());
          return (
            <Button
              emphasis="bare"
              accessibilityLabel={ref() ? formatSpecSourceRefLabel(ref()!) : ''}
              onPress={() => {
                const current = ref();
                if (current) props.onOpen(current);
              }}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                minHeight: 0,
                paddingHorizontal: 8,
                paddingVertical: 2,
                backgroundColor: tone().fill,
                borderWidth: 1,
                borderColor: tone().border,
                ...continuousCorner(theme(), chipRadius()),
                ...specTransition(
                  theme(),
                  'background-color, border-color',
                  theme().motion.hoverIn,
                ),
              }}
              hoverStyle={{
                backgroundColor: withAlpha(tone().solid, theme().dark ? 0.24 : 0.16),
                borderColor: withAlpha(tone().solid, theme().dark ? 0.65 : 0.5),
              }}
              activeStyle={{
                backgroundColor: withAlpha(tone().solid, theme().dark ? 0.3 : 0.22),
              }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              {chipContent(() => tone().ink)}
            </Button>
          );
        })()}
      </If>
    </If>
  );
}
