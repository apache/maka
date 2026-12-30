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

import { contrast, layeredColor, resolveFilledAccentText } from './color.ts';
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

const STATIC_SURFACE_STATES: readonly ContrastSurfaceState[] = ['rest'];

function defaultStatesForRole(role: ContrastForegroundRole): readonly ContrastSurfaceState[] {
  return role === 'text' || role === 'secondary' ? CONTRAST_SURFACE_STATES : STATIC_SURFACE_STATES;
}

export type ContrastAuditOptions = {
  foregrounds?: readonly ContrastForegroundRole[];
  surfaces?: readonly SurfaceLevel[];
  /**
   * Override states audited per foreground role. When omitted, `text` and `secondary` are audited
   * across all 5 states (`rest`/`quiet`/`hover`/`selected`/`press`), while `muted` and `accentText`
   * are audited at static `rest` (interactive accent controls are covered in `auxiliary`).
   */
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
 * Evaluates foreground tokens against every semantic surface using each surface's own foreground
 * polarity (so mixed-polarity custom chrome never poisons panel checks), plus production-matching
 * OKLab filled-button hover/press states (including light-mode `C.raised`) and `actionPress`.
 *
 * By default (when `options.states` is omitted), `text` and `secondary` are checked across all 5
 * surface states while `muted` and `accentText` are checked at static `rest`.
 */
export function auditThemeContrast(
  theme: ResolvedTheme,
  options: ContrastAuditOptions = {},
): ContrastAuditReport {
  const foregrounds = options.foregrounds ?? CONTRAST_FOREGROUND_ROLES;
  const surfaces = options.surfaces ?? SURFACE_LEVELS;
  const minimum = options.minimum ?? (theme.highContrast ? 7 : 4.5);
  const tolerance = options.tolerance ?? 0.005;

  const entries: ContrastAuditEntry[] = [];
  for (const foregroundRole of foregrounds) {
    const roleStates = options.states ?? defaultStatesForRole(foregroundRole);
    for (const surfaceLevel of surfaces) {
      const recipe = theme.surfaces[surfaceLevel];
      const foreground = recipe.foregrounds[foregroundRole];
      for (const state of roleStates) {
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
  const { colors, dark, highContrast } = theme;
  const checkAux = (
    label: string,
    foreground: string,
    background: string,
    min: number,
  ): ContrastAuxiliaryEntry => {
    const ratio = contrast(foreground, background);
    return {
      label,
      foreground,
      background,
      ratio,
      minimum: min,
      pass: ratio + tolerance >= min,
    };
  };

  const auxiliary: ContrastAuxiliaryEntry[] = [
    checkAux('onAccent/accent', colors.onAccent, colors.accent, actionMin),
    checkAux('onAction/action', colors.onAction, colors.action, actionMin),
    checkAux('onAction/actionHover', colors.onAction, colors.actionHover, actionMin),
    checkAux('onAction/actionPress', colors.onAction, colors.actionPress, actionMin),
  ];

  // Audit static muted/text/secondary on raised in both light and dark modes (light inline uses surface).
  for (const role of ['text', 'secondary', 'muted'] as const) {
    auxiliary.push(checkAux(`${role}/raised(rest)`, colors[role], colors.raised, minimum));
  }

  // Audit production OKLab filled-button hover/press (Feedback.tsx / ui.tsx filledHoverStyle & filledActiveStyle)
  // across both surface (C.card light) and raised (C.raised / C.card dark).
  for (const [fillName, fillHex] of [
    ['surface', colors.surface],
    ['raised', colors.raised],
  ] as const) {
    const filledAccent = resolveFilledAccentText(
      colors.accentText,
      fillHex,
      colors.text,
      dark,
      highContrast,
      minimum,
    );
    for (const state of ['rest', 'hover', 'press'] as const) {
      const bg = layeredColor(fillHex, colors.text, state, dark, highContrast);
      auxiliary.push(checkAux(`filledText/${fillName}.${state}`, colors.text, bg, minimum));
      auxiliary.push(
        checkAux(`filledSecondary/${fillName}.${state}`, colors.secondary, bg, minimum),
      );
      auxiliary.push(checkAux(`filledAccent/${fillName}.${state}`, filledAccent, bg, minimum));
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
