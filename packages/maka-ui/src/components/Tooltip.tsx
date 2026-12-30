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
import { resolveCornerRadius } from '../tokens/index.ts';
import { useResolvedTheme } from '../runtime/context.tsx';

const TOOLTIP_MAX_WIDTH = 280;

export type TooltipPlacement = Placement;

export type TooltipProps = Omit<BaseTooltipProps, 'children'> & {
  /** Plain text or custom rich content rendered inside the tooltip bubble. */
  content?: string | JSX.Element;
  children?: JSX.Element;
  /** Uses larger padding/radius for structured multi-line tooltip content. */
  rich?: boolean;
  textStyle?: TextStyle;
};

/**
 * Adaptive tooltip bubble over `nsh/base` `Tooltip`.
 * Styled from the active `ResolvedTheme` floating surface and motion tokens.
 */
export function Tooltip(props: TooltipProps): JSX.Element {
  const [own, rest] = split(props, [
    'content',
    'children',
    'rich',
    'style',
    'textStyle',
    'disabled',
    'delay',
  ]);
  const theme = () => useResolvedTheme();
  const isEmpty = () =>
    own.children === undefined &&
    (own.content === undefined || (typeof own.content === 'string' && own.content.length === 0));

  const bubbleStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    return {
      borderRadius: t.terminal
        ? 0
        : own.rich
          ? resolveCornerRadius(t.look, { kind: 'row' })
          : resolveCornerRadius(t.look, { kind: 'tooltip' }),
      paddingHorizontal: own.rich ? 10 : 8,
      paddingVertical: own.rich ? 8 : 4,
      gap: own.rich ? 6 : 0,
      backgroundColor: floating.background,
      borderWidth: floating.borderWidth,
      borderColor: floating.border,
      ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
      maxWidth: TOOLTIP_MAX_WIDTH,
    };
  };

  const labelStyle = (): TextStyle => {
    const t = theme();
    return {
      fontSize: t.typography.fontSizes.small,
      lineHeight: 16,
      color: t.surfaces.floating.foregrounds.text,
      numberOfLines: 4,
      ...own.textStyle,
    };
  };

  const motionProps = () => {
    const t = theme();
    if (t.terminal || t.reducedMotion) return {};
    return {
      startingStyle: { opacity: 0, scale: t.motion.scaleTooltip },
      endingStyle: { opacity: 0, scale: t.motion.scaleTooltip },
    };
  };

  return (
    <BaseTooltip
      {...motionProps()}
      {...rest}
      disabled={own.disabled ?? isEmpty()}
      delay={own.delay ?? theme().motion.tooltipDelay}
      style={[bubbleStyle(), own.style]}
    >
      {own.children !== undefined ? (
        own.children
      ) : typeof own.content === 'string' ? (
        <Text style={labelStyle()}>{own.content}</Text>
      ) : (
        own.content
      )}
    </BaseTooltip>
  );
}
