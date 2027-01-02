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

import { Scroll, split, type JSX, type ScrollProps } from 'nsh';
import { useResolvedTheme } from '../runtime/context.tsx';
import {
  resolveScrollFadeEdgeLength,
  type ScrollFadeAxis,
  type ScrollFadeEdges,
} from './recipes.ts';

export type ScrollFadeProps = Omit<ScrollProps, 'horizontal' | 'fadingEdgeLength'> & {
  /** Scroll axis (default `'horizontal'`). */
  axis?: ScrollFadeAxis;
  /** Fade distance in points at clipped edges (default `24`). */
  fadeSize?: number;
  /** Edge fade selection: `'auto' | 'both'`, `'start'`, `'end'`, or `'none'` (default `'auto'`). */
  edges?: ScrollFadeEdges;
};

/**
 * Lightweight scrollable container backed directly by NSH native `<Scroll fadingEdgeLength>`.
 * Preserves native scrollbars, handles initial overflow and resizes without JS scroll listeners,
 * and disables fading in terminal mode.
 */
export function ScrollFade(props: ScrollFadeProps): JSX.Element {
  const [own, rest] = split(props, ['axis', 'fadeSize', 'edges']);
  const theme = () => useResolvedTheme();
  const axis = (): ScrollFadeAxis => own.axis ?? 'horizontal';

  return (
    <Scroll
      {...rest}
      horizontal={axis() === 'horizontal'}
      fadingEdgeLength={resolveScrollFadeEdgeLength(theme(), {
        fadeSize: own.fadeSize,
        edges: own.edges,
      })}
    />
  );
}
