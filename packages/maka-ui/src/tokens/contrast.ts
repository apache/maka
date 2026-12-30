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

import { compositeOver, contrast, withAlpha } from './color.ts';
import type { Look } from './look.ts';
import { SURFACE_LEVELS, type SurfaceLevel } from './recipes.ts';
import {
  resolveTheme,
  type ResolvedTheme,
  type ThemeAccessibility,
  type ThemeAppearance,
} from './theme.ts';

export const CONTRAST_FOREGROUND_ROLES = ['text', 'secondary', 'muted', 'accentText'] as const;
export type ContrastForegroundRole = (typeof CONTRAST_FOREGROUND_ROLES)[number];

export const CONTRAST_SURFACE_STATES = ['rest', 'quiet', 'hover', 'selected', 'press'] as const;
export type ContrastSurfaceState = (typeof CONTRAST_SURFACE_STATES)[number];

export type ContrastAuditEntry = {
  foregroundRole: ContrastForegroundRole;
  foreground: string;
  surfaceLevel: SurfaceLevel;
  state: ContrastSurfaceState;
  baseSurface: string;
  effectiveSurface: string;
  ratio: number;
  minimum: number;
  pass: boolean;
};

export type ContrastAuxiliaryEntry = {
  label: string;
  foreground: string;
  background: string;
  ratio: number;
  minimum: number;
  pass: boolean;
};

export type ContrastAuditOptions = {
  foregrounds?: readonly ContrastForegroundRole[];
  surfaces?: readonly SurfaceLevel[];
  states?: readonly ContrastSurfaceState[];
  /** Override minimum WCAG contrast ratio; defaults to 7 in high contrast and 4.5 otherwise. */
  minimum?: number;
  /** Floating-point rounding slack for 8-bit hex quantization (default 0.005). */
  tolerance?: number;
};

export type ContrastAuditReport = {
  pass: boolean;
  minimum: number;
  entries: ContrastAuditEntry[];
  auxiliary: ContrastAuxiliaryEntry[];
  failures: ContrastAuditEntry[];
  auxiliaryFailures: ContrastAuxiliaryEntry[];
  worst: ContrastAuditEntry | null;
};

/**
 * Evaluates foreground tokens against every actual semantic surface and state overlay in a
 * `ResolvedTheme`, plus action/accent fills and translucent glass capsule overlays.
 */
export function auditThemeContrast(
  theme: ResolvedTheme,
  options: ContrastAuditOptions = {},
): ContrastAuditReport {
  const foregrounds = options.foregrounds ?? CONTRAST_FOREGROUND_ROLES;
  const surfaces = options.surfaces ?? SURFACE_LEVELS;
  const states = options.states ?? CONTRAST_SURFACE_STATES;
  const minimum = options.minimum ?? (theme.highContrast ? 7 : 4.5);
  const tolerance = options.tolerance ?? 0.005;

  const entries: ContrastAuditEntry[] = [];
  for (const foregroundRole of foregrounds) {
    const foreground = theme.colors[foregroundRole];
    for (const surfaceLevel of surfaces) {
      const recipe = theme.surfaces[surfaceLevel];
      for (const state of states) {
        const effectiveSurface = recipe.states[state];
        const ratio = contrast(foreground, effectiveSurface);
        entries.push({
          foregroundRole,
          foreground,
          surfaceLevel,
          state,
          baseSurface: recipe.background,
          effectiveSurface,
          ratio,
          minimum,
          pass: ratio + tolerance >= minimum,
        });
      }
    }
  }

  const actionMin = 4.5;
  const capsuleMin = minimum;
  const { colors, geometry } = theme;
  const auxiliary: ContrastAuxiliaryEntry[] = [
    {
      label: 'onAccent/accent',
      foreground: colors.onAccent,
      background: colors.accent,
      ratio: contrast(colors.onAccent, colors.accent),
      minimum: actionMin,
      pass: contrast(colors.onAccent, colors.accent) + tolerance >= actionMin,
    },
    {
      label: 'onAction/action',
      foreground: colors.onAction,
      background: colors.action,
      ratio: contrast(colors.onAction, colors.action),
      minimum: actionMin,
      pass: contrast(colors.onAction, colors.action) + tolerance >= actionMin,
    },
    {
      label: 'onAction/actionHover',
      foreground: colors.onAction,
      background: colors.actionHover,
      ratio: contrast(colors.onAction, colors.actionHover),
      minimum: actionMin,
      pass: contrast(colors.onAction, colors.actionHover) + tolerance >= actionMin,
    },
  ];

  const capsuleBackdrops: readonly [string, string][] = [
    ['panel', colors.background],
    ['group', colors.surface],
    ['blurredInk', compositeOver(withAlpha(colors.text, 0.5), colors.background)],
    ['ink', colors.text],
    ['extreme', theme.dark ? '#ffffff' : '#000000'],
  ];
  const capsuleStates: readonly [string, string][] = [
    ['rest', geometry.capsule.tint],
    ['hover', geometry.capsule.hoverTint],
    ['active', geometry.capsule.activeTint],
  ];
  for (const [stateName, tint] of capsuleStates) {
    for (const [backdropName, backdrop] of capsuleBackdrops) {
      const glass = compositeOver(tint, backdrop);
      const ratio = contrast(geometry.capsule.text, glass);
      auxiliary.push({
        label: `capsule(${stateName})/${backdropName}`,
        foreground: geometry.capsule.text,
        background: glass,
        ratio,
        minimum: capsuleMin,
        pass: ratio + tolerance >= capsuleMin,
      });
    }
  }

  const failures = entries.filter((entry) => !entry.pass);
  const auxiliaryFailures = auxiliary.filter((entry) => !entry.pass);
  const worst = entries.reduce<ContrastAuditEntry | null>(
    (current, entry) => (!current || entry.ratio < current.ratio ? entry : current),
    null,
  );

  return {
    pass: failures.length === 0 && auxiliaryFailures.length === 0,
    minimum,
    entries,
    auxiliary,
    failures,
    auxiliaryFailures,
    worst,
  };
}

export function auditLookContrast(
  look: Look | null,
  appearance: ThemeAppearance,
  accessibility?: ThemeAccessibility,
  options?: ContrastAuditOptions,
): ContrastAuditReport {
  const theme = resolveTheme({
    look,
    environment: { systemColorScheme: appearance },
    accessibility,
  });
  return auditThemeContrast(theme, options);
}
