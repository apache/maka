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
  let previous: { scope: string; height: number; viewport: number; y: number } | undefined;
  return {
    start({ offset }: Pick<ScrollSample, 'offset'>) {
      drag = { scope: scope(), y: offset.y };
    },
    end() {
      drag = undefined;
    },
    scroll({ offset, delta, size, contentSize }: ScrollSample) {
      const key = scope();
      const height = contentSize.height;
      const viewport = size.height;
      const distance = height - viewport - offset.y;
      const last = previous;
      previous = { scope: key, height, viewport, y: offset.y };
      if (delta.y <= 0 || distance > edge) return;

      if (drag) {
        // Short lists bounce even without a scroll range. Ignore the return from pull-to-refresh.
        if (drag === 'consumed' || drag.scope !== key || offset.y <= drag.y) return;
        drag = 'consumed';
      } else {
        // Wheel and accessibility scrolling need not begin with a touch drag.
        if (last && (last.scope !== key || offset.y <= last.y)) return;
        if (height <= viewport + 1) {
          if (offset.y > 0 && (last?.y ?? 0) <= 0 && canLoad()) load();
          return;
        }
        if (!last) return;
        const crossed =
          last.height === height && last.viewport === viewport && height - viewport - last.y > edge;
        const bottom = distance <= 1 && distance + delta.y > 1;
        if (!crossed && !bottom) return;
      }
      if (canLoad()) load();
    },
  };
}
