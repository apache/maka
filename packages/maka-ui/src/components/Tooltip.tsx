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

import { split, Text, type JSX, type TextStyle, type ViewStyle } from 'nsh';
import {
  Tooltip as BaseTooltip,
  type Placement,
  type TooltipProps as BaseTooltipProps,
} from 'nsh/base';
import { proportionalLineHeight } from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { useResolvedTheme } from '../runtime/context.tsx';
import { resolveTooltipBody, resolveTooltipDelay } from './recipes.ts';

const TOOLTIP_MAX_WIDTH = 280;

export type TooltipPlacement = Placement;

export type TooltipProps = Omit<BaseTooltipProps, 'children'> & {
  /** Plain text or custom rich content rendered inside the tooltip bubble. */
  content?: string | JSX.Element;
  children?: string | JSX.Element;
  /** Uses larger padding/radius for structured multi-line tooltip content. */
  rich?: boolean;
  /**
   * Warm-group hint: when true, opens immediately (0ms) as part of an active hover sweep.
   * NSH native Tooltip also automatically applies a 300ms warm-group grace window across triggers.
   */
  warm?: boolean;
  textStyle?: TextStyle;
};

function tooltipTransformOrigin(placement: Placement = 'top'): string {
  switch (placement) {
    case 'bottom':
      return '50% 0%';
    case 'left':
      return '100% 50%';
    case 'right':
      return '0% 50%';
    default:
      return '50% 100%';
  }
}

/**
 * Adaptive tooltip bubble over `nsh/base` `Tooltip`.
 * Enters smoothly with theme motion tokens and closes immediately (no endingStyle)
 * to prevent ghosting while sweeping across adjacent controls.
 */
export function Tooltip(props: TooltipProps): JSX.Element {
  const [own, rest] = split(props, [
    'content',
    'children',
    'rich',
    'warm',
    'style',
    'textStyle',
    'disabled',
    'delay',
  ]);
  const theme = () => useResolvedTheme();
  const resolvedBody = () => resolveTooltipBody({ content: own.content, children: own.children });
  const isEmpty = () => resolvedBody().kind === 'empty';

  const bubbleStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    const animated = !t.terminal && !t.reducedMotion;
    return {
      borderRadius: t.terminal
        ? 0
        : own.rich
          ? resolveThemeCornerRadius(t, { kind: 'row' })
          : resolveThemeCornerRadius(t, { kind: 'tooltip' }),
      paddingHorizontal: own.rich ? 10 : 8,
      paddingVertical: own.rich ? 8 : 4,
      gap: own.rich ? 6 : 0,
      backgroundColor: floating.background,
      borderWidth: floating.borderWidth,
      borderColor: floating.border,
      maxWidth: TOOLTIP_MAX_WIDTH,
      ...(animated
        ? {
            transformOrigin: tooltipTransformOrigin(rest.placement),
            transition: `opacity ${t.motion.tooltipEnter}ms ${t.motion.ease}, transform ${t.motion.tooltipEnter}ms ${t.motion.ease}`,
          }
        : {}),
    };
  };

  const labelStyle = (): TextStyle => {
    const t = theme();
    const fontSize = t.typography.fontSizes.small;
    return {
      fontSize,
      lineHeight: proportionalLineHeight(fontSize, t.terminal),
      color: t.surfaces.floating.foregrounds.text,
      numberOfLines: 4,
      ...own.textStyle,
    };
  };

  const enterProps = () => {
    const t = theme();
    if (t.terminal || t.reducedMotion) return {};
    return {
      startingStyle: { opacity: 0, scale: t.motion.scaleTooltip },
    };
  };

  return (
    <BaseTooltip
      {...enterProps()}
      {...rest}
      disabled={own.disabled ?? isEmpty()}
      delay={resolveTooltipDelay(theme(), { delay: own.delay, warm: own.warm })}
      style={[bubbleStyle(), own.style]}
    >
      {resolvedBody().kind === 'text' ? (
        <Text style={labelStyle()}>{resolvedBody().text}</Text>
      ) : resolvedBody().kind === 'element' ? (
        (own.children ?? own.content)
      ) : null}
    </BaseTooltip>
  );
}
