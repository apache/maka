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

import { cleanup, effect, signal, split, View, type JSX, type ViewStyle } from 'nsh';
import { Sheet as BaseSheet, type SheetProps as BaseSheetProps } from 'nsh/base';
import {
  resolveWellSurfaceLevel,
  type CornerRadiusRole,
  type SurfaceLevel,
  type SurfaceVariant,
} from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { useResolvedTheme, useUiOverlays } from '../runtime/context.tsx';
import { resolveSurfaceStyle } from './recipes.ts';

export type SurfaceProps = {
  /** Semantic surface tier from the 7-level hierarchy (defaults via `resolveWellSurfaceLevel` for `well`, otherwise `'sheet'`). */
  level?: SurfaceLevel;
  /** Lit surface variant: `'default'`, recessed `'well'`, or top-lit `'tile'` card. */
  variant?: SurfaceVariant;
  /** Optional level-1 lift on `level="sheet"`. */
  lifted?: boolean;
  /** Draw hairline border using the surface tier's semantic border color. */
  bordered?: boolean;
  /** Corner radius role or explicit nominal radius (scaled by active Look or legacy host). */
  radius?: CornerRadiusRole | number;
  testID?: string;
  accessibilityLabel?: string;
  style?: ViewStyle;
  children?: JSX.Element;
};

/**
 * Semantic surface container bound directly to the 7-level `SurfaceHierarchy`
 * (`canvas | panel | group | sheet | inline | floating | modal`), lit `well`/`tile` variants,
 * and concentric radius recipes.
 */
export function Surface(props: SurfaceProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surfaceStyle = (): ViewStyle => {
    const t = theme();
    const variant = props.variant ?? 'default';
    const resolved = resolveSurfaceStyle(t, {
      level: props.level ?? (variant === 'well' ? resolveWellSurfaceLevel(t) : 'sheet'),
      variant,
      lifted: props.lifted,
      bordered: props.bordered,
      radius: props.radius,
    });
    return {
      backgroundColor: resolved.backgroundColor,
      borderRadius: resolved.borderRadius,
      ...(resolved.borderWidth > 0 && resolved.borderColor
        ? { borderWidth: resolved.borderWidth, borderColor: resolved.borderColor }
        : {}),
      ...(resolved.boxShadow ? { boxShadow: resolved.boxShadow } : {}),
    };
  };

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      style={[surfaceStyle(), props.style]}
    >
      {props.children}
    </View>
  );
}

export type SheetProps = BaseSheetProps & {
  /** Optional override for the sheet surface tier (default `'modal'` for overlay sheets). */
  surface?: 'sheet' | 'floating' | 'modal';
};

/**
 * Adaptive slide-in sheet over `nsh/base` `Sheet` (reusing NSH's native swipe-to-dismiss,
 * detents, keyboard avoidance, and mobile/desktop presentation) wired to `ResolvedTheme`
 * and host modal-surface tracking via `UiContext.ui.overlays`.
 */
export function Sheet(props: SheetProps): JSX.Element {
  const [own, rest] = split(props, ['surface', 'popupStyle', 'backdropStyle', 'onOpenChange']);
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const internalOpen = signal(Boolean(rest.defaultOpen));
  const isOpen = () => (rest.open !== undefined && rest.open !== null ? rest.open : internalOpen());

  effect(() => {
    if (!isOpen()) return;
    const release = overlays.trackModalSurface();
    cleanup(release);
  });

  const popupBaseStyle = (): ViewStyle => {
    const t = theme();
    const level = own.surface ?? 'modal';
    const recipe = t.surfaces[level];
    const side = rest.side ?? 'bottom';
    const corner = t.terminal ? 0 : resolveThemeCornerRadius(t, { kind: 'sheet' });
    return {
      backgroundColor: recipe.background,
      borderColor: recipe.border,
      borderWidth: recipe.borderWidth,
      ...(side === 'bottom'
        ? { borderTopLeftRadius: corner, borderTopRightRadius: corner }
        : side === 'top'
          ? { borderBottomLeftRadius: corner, borderBottomRightRadius: corner }
          : { borderRadius: corner }),
      ...(recipe.boxShadow ? { boxShadow: recipe.boxShadow } : {}),
    };
  };

  return (
    <BaseSheet
      {...rest}
      backdropStyle={[{ backgroundColor: theme().colors.scrim }, own.backdropStyle]}
      popupStyle={[popupBaseStyle(), own.popupStyle]}
      onOpenChange={(event) => {
        internalOpen.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}
