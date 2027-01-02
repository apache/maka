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
  capsuleRadius,
  concentricRadius,
  contrast,
  darkBackground,
  isSharpCornerLook,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  withAlpha,
  type ResolvedTheme,
  type SurfaceLevel,
} from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import {
  resolveOnSolidColor,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveStatusDotColor,
  resolveSurfaceStyle,
  type ControlSurface,
} from '../components/recipes.ts';
import {
  INSPECTOR_CONTROL_SIZE,
  INSPECTOR_HEADER_HEIGHT,
  resolveAgentActivityMeta,
  type AgentActivityStatus,
  type AsyncActionStatus,
  type InspectorPropertyItem,
} from './logic.ts';

/** Backing surfaces supported by Layer 4 Task Pattern containers. */
export type PatternSurface = Extract<SurfaceLevel, 'panel' | 'group' | 'sheet' | 'canvas'>;

/** Maps a pattern backing surface to the matching Layer 3 Button control surface. */
export function toControlSurface(surface: PatternSurface): ControlSurface {
  if (surface === 'canvas') return 'canvas';
  if (surface === 'group') return 'group';
  return 'panel';
}

/** Maps a pattern backing surface to Callout/EmptyState surface (`'panel' | 'canvas'`). */
export function toFeedbackSurface(surface: PatternSurface): 'panel' | 'canvas' {
  return surface === 'canvas' ? 'canvas' : 'panel';
}

export type PatternSurfacePalette = {
  readonly surface: PatternSurface;
  readonly backgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly textColor: string;
  readonly secondaryColor: string;
  readonly mutedColor: string;
  readonly accentColor: string;
  readonly dark: boolean;
  readonly minTextContrast: number;
  readonly minUiContrast: number;
};

function solveInk(
  candidate: string,
  backgrounds: readonly string[],
  highContrast: boolean,
  minRatio: number,
): string {
  const effectiveDark = darkBackground(backgrounds[0]!);
  return resolveReadableToneAcross(
    candidate,
    backgrounds,
    { dark: effectiveDark, highContrast },
    minRatio,
  );
}

/**
 * Resolves surface-scoped foregrounds and borders for any Task Pattern container, ensuring
 * mixed-polarity dark sidebars (`surface="canvas"`, e.g. `#333333` / `#101010`) always solve
 * text and UI contrast against their actual backing surface.
 */
export function resolvePatternSurfacePalette(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
): PatternSurfacePalette {
  const recipe = theme.surfaces[surface];
  const bg = recipe.background;
  const dark = darkBackground(bg);
  const minTextContrast = theme.highContrast ? 7.0 : 4.5;
  const minUiContrast = theme.highContrast ? 4.5 : 3.0;

  const textColor = solveInk(recipe.foregrounds.text, [bg], theme.highContrast, minTextContrast);
  const secondaryColor = solveInk(
    recipe.foregrounds.secondary,
    [bg],
    theme.highContrast,
    minTextContrast,
  );
  const mutedColor = solveInk(recipe.foregrounds.muted, [bg], theme.highContrast, minTextContrast);
  const accentColor = solveInk(
    recipe.foregrounds.accentText,
    [bg],
    theme.highContrast,
    minTextContrast,
  );

  const borderCandidate =
    surface === 'canvas' ? withAlpha(textColor, dark ? 0.22 : 0.16) : recipe.border;

  return {
    surface,
    backgroundColor: bg,
    borderColor: resolveOpaqueLayer(borderCandidate, bg),
    borderWidth: recipe.borderWidth,
    textColor,
    secondaryColor,
    mutedColor,
    accentColor,
    dark,
    minTextContrast,
    minUiContrast,
  };
}

// ---------------------------------------------------------------------------
// 1. SettingsPattern Dirty Save Bar Recipe
// ---------------------------------------------------------------------------

export type SettingsDirtyBarRecipe = {
  readonly backgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly borderRadius: number;
  readonly dotColor: string;
  readonly titleColor: string;
  readonly detailColor: string;
  readonly boxShadow: string | undefined;
};

export function resolveSettingsDirtyBarRecipe(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
): SettingsDirtyBarRecipe {
  const palette = resolvePatternSurfacePalette(theme, surface);
  const barSurface =
    surface === 'canvas'
      ? {
          backgroundColor: resolveOpaqueLayer(
            withAlpha(palette.textColor, palette.dark ? 0.1 : 0.06),
            palette.backgroundColor,
          ),
          borderColor: palette.borderColor,
          borderWidth: theme.geometry.lineWidth,
          borderRadius: resolveThemeCornerRadius(theme, { kind: 'group' }),
          boxShadow: undefined,
        }
      : resolveSurfaceStyle(theme, {
          level: 'sheet',
          bordered: true,
          radius: { kind: 'group' },
        });

  const bg = barSurface.backgroundColor;
  const titleColor = solveInk(
    surface === 'canvas' ? palette.textColor : theme.colors.text,
    [bg],
    theme.highContrast,
    palette.minTextContrast,
  );
  const detailColor = solveInk(
    surface === 'canvas' ? palette.mutedColor : theme.colors.muted,
    [bg],
    theme.highContrast,
    palette.minTextContrast,
  );
  const dotColor = solveInk(theme.colors.warning, [bg], theme.highContrast, palette.minUiContrast);

  return {
    backgroundColor: bg,
    borderColor: barSurface.borderColor ?? palette.borderColor,
    borderWidth: barSurface.borderWidth,
    borderRadius: barSurface.borderRadius,
    dotColor,
    titleColor,
    detailColor,
    boxShadow: barSurface.boxShadow,
  };
}

// ---------------------------------------------------------------------------
// 2. ChoiceApprovalPattern Option Card Recipe
// ---------------------------------------------------------------------------

export type ChoiceOptionRecipe = {
  readonly backgroundColor: string;
  readonly hoverBackgroundColor: string;
  readonly pressBackgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly borderRadius: number;
  readonly titleColor: string;
  readonly descriptionColor: string;
  readonly indicatorBackgroundColor: string;
  readonly indicatorBorderColor: string;
  readonly indicatorMarkColor: string;
  readonly indicatorRadius: number;
  readonly indicatorDotRadius: number;
  readonly focusRingColor: string;
};

/** Resolves the actual container surface tier rendered by `ChoiceApprovalPattern`. */
export function resolveChoiceContainerSurface(surface: PatternSurface = 'panel'): PatternSurface {
  return surface === 'panel' ? 'group' : surface;
}

export function resolveChoiceOptionRecipe(
  theme: ResolvedTheme,
  options: {
    readonly surface?: PatternSurface;
    readonly selected?: boolean;
    readonly disabled?: boolean;
    readonly selectionMode?: 'single' | 'multiple';
  } = {},
): ChoiceOptionRecipe {
  const containerSurface = resolveChoiceContainerSurface(options.surface ?? 'panel');
  const selected = Boolean(options.selected);
  const palette = resolvePatternSurfacePalette(theme, containerSurface);
  const surfaceRecipe = theme.surfaces[containerSurface];
  const backdrop = palette.backgroundColor;

  // Step unselected options off the container fill (sheet on light group, inline on dark group,
  // translucent lift on canvas) to avoid identical-fill box-in-box nesting.
  const restLayer = selected
    ? theme.terminal
      ? surfaceRecipe.states.selected
      : containerSurface === 'canvas'
        ? withAlpha(palette.textColor, palette.dark ? 0.16 : 0.11)
        : withAlpha(theme.colors.accent, palette.dark ? 0.16 : 0.1)
    : containerSurface === 'canvas'
      ? withAlpha(palette.textColor, palette.dark ? 0.06 : 0.04)
      : containerSurface === 'group'
        ? palette.dark
          ? theme.surfaces.inline.background
          : theme.surfaces.sheet.background
        : theme.surfaces.group.background;

  const backgroundColor = resolveOpaqueLayer(restLayer, backdrop);
  const hoverBackgroundColor = resolveOpaqueLayer(surfaceRecipe.states.hover, backgroundColor);
  const pressBackgroundColor = resolveOpaqueLayer(surfaceRecipe.states.press, backgroundColor);
  const states = [backgroundColor, hoverBackgroundColor, pressBackgroundColor];

  const titleColor = solveInk(
    palette.textColor,
    states,
    theme.highContrast,
    palette.minTextContrast,
  );
  const descriptionColor = solveInk(
    palette.mutedColor,
    states,
    theme.highContrast,
    palette.minTextContrast,
  );

  const accentBorder = solveInk(
    theme.colors.accent,
    [backdrop, backgroundColor],
    theme.highContrast,
    palette.minUiContrast,
  );

  const selectedSolid = selected ? resolveOnSolidColor(theme.colors.accent, theme) : null;
  const indicatorBackgroundColor = selectedSolid ? selectedSolid.fill : 'transparent';
  const indicatorBorderColor = selected
    ? accentBorder
    : solveInk(palette.mutedColor, [backgroundColor], theme.highContrast, palette.minUiContrast);
  const indicatorMarkColor = selectedSolid ? selectedSolid.foreground : titleColor;

  const containerRadius = resolveThemeCornerRadius(theme, { kind: 'group' });
  const containerPadding = theme.terminal ? 10 : 12;
  const minOptionRadius = Math.min(Math.max(0, containerRadius - 1), 6);
  const optionRadius = theme.terminal
    ? 0
    : Math.min(
        containerRadius,
        concentricRadius(containerRadius, containerPadding, minOptionRadius),
      );

  const sharp = theme.terminal || isSharpCornerLook(theme.look);
  const isSingle = (options.selectionMode ?? 'single') === 'single';
  const indicatorRadius = sharp ? 0 : isSingle ? 8 : Math.min(4, Math.max(0, optionRadius));
  const indicatorDotRadius = sharp ? 0 : 3;

  return {
    backgroundColor,
    hoverBackgroundColor,
    pressBackgroundColor,
    borderColor: selected ? accentBorder : palette.borderColor,
    borderWidth: theme.geometry.lineWidth,
    borderRadius: optionRadius,
    titleColor,
    descriptionColor,
    indicatorBackgroundColor,
    indicatorBorderColor,
    indicatorMarkColor,
    indicatorRadius,
    indicatorDotRadius,
    focusRingColor: theme.states.focusRing,
  };
}

// ---------------------------------------------------------------------------
// 3. AsyncActionPattern Progress & Status Recipe
// ---------------------------------------------------------------------------

export type AsyncProgressRecipe = {
  readonly trackColor: string;
  readonly fillColor: string;
  readonly trackHeight: number;
  readonly trackRadius: number;
  readonly statusColor: string;
  readonly percentColor: string;
};

export function resolveAsyncProgressRecipe(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
  status: AsyncActionStatus = 'running',
): AsyncProgressRecipe {
  const palette = resolvePatternSurfacePalette(theme, surface);
  const backdrop = palette.backgroundColor;
  const trackHeight = theme.terminal ? 2 : 6;
  const trackRadius =
    theme.terminal || isSharpCornerLook(theme.look) ? 0 : capsuleRadius(trackHeight);

  const trackColor = resolveOpaqueLayer(
    withAlpha(palette.textColor, palette.dark ? 0.16 : 0.12),
    backdrop,
  );

  const rawFill =
    status === 'failed'
      ? theme.colors.danger
      : status === 'succeeded'
        ? theme.colors.success
        : theme.colors.accent;

  const fillColor = solveInk(
    rawFill,
    [trackColor, backdrop],
    theme.highContrast,
    palette.minUiContrast,
  );

  const statusColor =
    status === 'failed'
      ? solveInk(theme.colors.danger, [backdrop], theme.highContrast, palette.minTextContrast)
      : status === 'succeeded'
        ? solveInk(theme.colors.success, [backdrop], theme.highContrast, palette.minTextContrast)
        : palette.secondaryColor;

  return {
    trackColor,
    fillColor,
    trackHeight,
    trackRadius,
    statusColor,
    percentColor: palette.mutedColor,
  };
}

// ---------------------------------------------------------------------------
// 4. DestructiveActionPattern Undo Recovery Bar Recipe
// ---------------------------------------------------------------------------

export type UndoBarRecipe = {
  readonly backgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly borderRadius: number;
  readonly iconColor: string;
  readonly messageColor: string;
  readonly detailColor: string;
};

export function resolveUndoBarRecipe(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
): UndoBarRecipe {
  const palette = resolvePatternSurfacePalette(theme, surface);
  const barBg =
    surface === 'canvas'
      ? resolveOpaqueLayer(
          withAlpha(palette.textColor, palette.dark ? 0.12 : 0.08),
          palette.backgroundColor,
        )
      : theme.surfaces.sheet.background;

  const messageColor = solveInk(
    surface === 'canvas' ? palette.textColor : theme.colors.text,
    [barBg],
    theme.highContrast,
    palette.minTextContrast,
  );
  const detailColor = solveInk(
    surface === 'canvas' ? palette.mutedColor : theme.colors.muted,
    [barBg],
    theme.highContrast,
    palette.minTextContrast,
  );
  const iconColor = solveInk(
    theme.colors.warning,
    [barBg],
    theme.highContrast,
    palette.minUiContrast,
  );

  return {
    backgroundColor: barBg,
    borderColor: surface === 'canvas' ? palette.borderColor : theme.surfaces.sheet.border,
    borderWidth: theme.geometry.lineWidth,
    borderRadius: resolveThemeCornerRadius(theme, { kind: 'group' }),
    iconColor,
    messageColor,
    detailColor,
  };
}

// ---------------------------------------------------------------------------
// 5. CollectionPattern Skeleton & Header Recipe
// ---------------------------------------------------------------------------

export type CollectionRecipe = {
  readonly titleColor: string;
  readonly countColor: string;
  readonly skeletonRowBackgroundColor: string;
  readonly skeletonBarColor: string;
  readonly skeletonSubtleBarColor: string;
  readonly skeletonRowRadius: number;
  readonly skeletonBarRadius: number;
  readonly borderColor: string;
};

export function resolveCollectionRecipe(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
): CollectionRecipe {
  const palette = resolvePatternSurfacePalette(theme, surface);
  const rowBg =
    surface === 'panel'
      ? theme.surfaces.group.background
      : resolveOpaqueLayer(
          withAlpha(palette.textColor, palette.dark ? 0.06 : 0.04),
          palette.backgroundColor,
        );
  const rowDark = darkBackground(rowBg);
  const barInk = rowDark ? '#ffffff' : '#000000';
  const outerRadius = resolveThemeCornerRadius(theme, { kind: 'row' });

  return {
    titleColor: palette.textColor,
    countColor: palette.mutedColor,
    skeletonRowBackgroundColor: rowBg,
    skeletonBarColor: resolveOpaqueLayer(withAlpha(barInk, rowDark ? 0.16 : 0.12), rowBg),
    skeletonSubtleBarColor: resolveOpaqueLayer(withAlpha(barInk, rowDark ? 0.1 : 0.07), rowBg),
    skeletonRowRadius: outerRadius,
    skeletonBarRadius: theme.terminal ? 0 : concentricRadius(outerRadius, 4, 3),
    borderColor: palette.borderColor,
  };
}

// ---------------------------------------------------------------------------
// 6. InspectorPattern Header Ruler & Property Recipe
// ---------------------------------------------------------------------------

/** Resolves the inner `Section` surface tier paired with `InspectorPattern`. */
export function resolveInspectorSectionSurface(
  surface: PatternSurface = 'panel',
): Extract<SurfaceLevel, 'group' | 'sheet' | 'panel'> {
  if (surface === 'group') return 'sheet';
  if (surface === 'canvas') return 'panel';
  return 'group';
}

export type InspectorRecipe = {
  readonly headerHeight: number;
  readonly controlSize: number;
  readonly sectionSurface: Extract<SurfaceLevel, 'group' | 'sheet' | 'panel'>;
  readonly backgroundColor: string;
  readonly cardBackgroundColor: string;
  readonly borderColor: string;
  readonly titleColor: string;
  readonly subtitleColor: string;
  readonly propertyLabelColor: string;
  readonly propertyValueColors: Record<NonNullable<InspectorPropertyItem['tone']>, string>;
};

export function resolveInspectorRecipe(
  theme: ResolvedTheme,
  surface: PatternSurface = 'panel',
): InspectorRecipe {
  const palette = resolvePatternSurfacePalette(theme, surface);
  const sectionSurface = resolveInspectorSectionSurface(surface);
  const cardBg =
    surface === 'canvas'
      ? resolveOpaqueLayer(
          withAlpha(palette.textColor, palette.dark ? 0.07 : 0.04),
          palette.backgroundColor,
        )
      : theme.surfaces[sectionSurface].background;
  const targets = [cardBg, palette.backgroundColor];

  const valueDefault = solveInk(
    surface === 'canvas' ? palette.textColor : theme.colors.text,
    targets,
    theme.highContrast,
    palette.minTextContrast,
  );
  const valueMuted = solveInk(
    surface === 'canvas' ? palette.mutedColor : theme.colors.muted,
    targets,
    theme.highContrast,
    palette.minTextContrast,
  );

  const solveTone = (candidate: string) =>
    solveInk(candidate, targets, theme.highContrast, palette.minTextContrast);

  return {
    headerHeight: INSPECTOR_HEADER_HEIGHT,
    controlSize: INSPECTOR_CONTROL_SIZE,
    sectionSurface,
    backgroundColor: palette.backgroundColor,
    cardBackgroundColor: cardBg,
    borderColor: palette.borderColor,
    titleColor: palette.textColor,
    subtitleColor: palette.mutedColor,
    propertyLabelColor: valueMuted,
    propertyValueColors: {
      default: valueDefault,
      muted: valueMuted,
      accent: solveTone(surface === 'canvas' ? palette.accentColor : theme.colors.accentText),
      success: solveTone(theme.colors.success),
      warning: solveTone(theme.colors.warning),
      danger: solveTone(theme.colors.danger),
    },
  };
}

// ---------------------------------------------------------------------------
// 7. AgentActivityPattern Semantic Status & Card Recipe
// ---------------------------------------------------------------------------

export type AgentActivityRecipe = {
  readonly status: AgentActivityStatus;
  readonly dotTone: ReturnType<typeof resolveAgentActivityMeta>['dotTone'];
  readonly dotColor: string;
  readonly dotSize: number;
  readonly dotRadius: number;
  readonly dotRing: boolean;
  readonly pulse: boolean;
  readonly backgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly borderRadius: number;
  readonly iconColor: string;
  readonly titleColor: string;
  readonly detailColor: string;
  readonly statusLabelColor: string;
  readonly role: 'status' | 'alert';
};

export function resolveAgentActivityRecipe(
  theme: ResolvedTheme,
  options: {
    readonly status: AgentActivityStatus;
    readonly surface?: PatternSurface;
  },
): AgentActivityRecipe {
  const surface = options.surface ?? 'sheet';
  const meta = resolveAgentActivityMeta(options.status);
  const palette = resolvePatternSurfacePalette(theme, surface);
  const backdrop = palette.backgroundColor;

  const tintedBg =
    options.status === 'failed'
      ? resolveOpaqueLayer(withAlpha(theme.colors.danger, palette.dark ? 0.14 : 0.08), backdrop)
      : options.status === 'needsDecision'
        ? resolveOpaqueLayer(withAlpha(theme.colors.warning, palette.dark ? 0.14 : 0.08), backdrop)
        : backdrop;

  const bgDark = darkBackground(tintedBg);

  const neutralTitle = solveInk(
    palette.textColor,
    [tintedBg],
    theme.highContrast,
    palette.minTextContrast,
  );
  const detailColor = solveInk(
    palette.mutedColor,
    [tintedBg],
    theme.highContrast,
    palette.minTextContrast,
  );

  const semanticCandidate =
    options.status === 'failed'
      ? theme.colors.danger
      : options.status === 'needsDecision'
        ? theme.colors.warning
        : options.status === 'completed'
          ? theme.colors.success
          : options.status === 'running'
            ? palette.accentColor
            : palette.mutedColor;

  const statusLabelColor = solveInk(
    semanticCandidate,
    [tintedBg],
    theme.highContrast,
    palette.minTextContrast,
  );

  const titleColor = options.status === 'failed' ? statusLabelColor : neutralTitle;

  const iconColor = solveInk(
    options.status === 'completed' ? palette.accentColor : semanticCandidate,
    [tintedBg],
    theme.highContrast,
    palette.minUiContrast,
  );

  const borderColor =
    options.status === 'failed'
      ? resolveOpaqueLayer(withAlpha(theme.colors.danger, bgDark ? 0.35 : 0.28), backdrop)
      : options.status === 'needsDecision'
        ? resolveOpaqueLayer(withAlpha(theme.colors.warning, bgDark ? 0.35 : 0.28), backdrop)
        : palette.borderColor;

  const dotColor = resolveStatusDotColor(theme, meta.dotTone, surface, tintedBg);

  return {
    status: options.status,
    dotTone: meta.dotTone,
    dotColor,
    dotSize: STATUS_DOT_SIZE,
    dotRadius: STATUS_DOT_RADIUS,
    dotRing: meta.dotRing,
    pulse: meta.pulse && !theme.reducedMotion && !theme.terminal,
    backgroundColor: tintedBg,
    borderColor,
    borderWidth: theme.geometry.lineWidth,
    borderRadius: resolveThemeCornerRadius(theme, { kind: 'group' }),
    iconColor,
    titleColor,
    detailColor,
    statusLabelColor,
    role: meta.role,
  };
}

/** Re-export contrast helper so pattern tests can verify every surface directly. */
export { contrast };
