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

const edge = 160;

type ScrollSample = {
  offset: { y: number };
  delta: { y: number };
  size: { height: number };
  contentSize: { height: number };
};

export function catalogPager(scope: () => string, canLoad: () => boolean, load: () => void) {
  let drag: { scope: string; y: number } | 'consumed' | undefined;
  let restingY: number | undefined;
  let paged = false;
  let previous: { scope: string; height: number; viewport: number; y: number } | undefined;
  return {
    start({ offset }: Pick<ScrollSample, 'offset'>) {
      drag = { scope: scope(), y: offset.y };
    },
    end() {
      drag = undefined;
      restingY = undefined;
      paged = false;
    },
    scroll({ offset, delta, size, contentSize }: ScrollSample) {
      const key = scope();
      const height = contentSize.height;
      const viewport = size.height;
      const distance = height - viewport - offset.y;
      const last = previous;
      previous = { scope: key, height, viewport, y: offset.y };
      const sameLayout =
        last?.scope === key && last.height === height && last.viewport === viewport;
      if (!sameLayout || restingY === undefined) {
        restingY = sameLayout ? last.y : offset.y - Math.max(0, delta.y);
      }
      if (delta.y < 0 || last?.scope !== key) paged = false;
      if (delta.y <= 0 || distance > edge) return;

      if (drag) {
        // Short lists bounce even without a scroll range. Ignore the return from pull-to-refresh.
        if (drag === 'consumed' || drag.scope !== key || offset.y <= drag.y) return;
        drag = 'consumed';
      } else {
        // Wheel and accessibility scrolling need not begin with a touch drag.
        if (paged || (last && (last.scope !== key || offset.y <= last.y))) return;
        if (height <= viewport + 1) {
          // UIKit's resting offset includes the negative navigation inset.
          if (offset.y <= restingY || (last && last.y > restingY)) return;
        } else {
          if (!last) return;
          const crossed = sameLayout && height - viewport - last.y > edge;
          // A filtered page can add no rows, leaving the next scroll at the bottom.
          if (!crossed && distance > 1) return;
        }
        paged = true;
      }
      if (canLoad()) load();
    },
  };
}
