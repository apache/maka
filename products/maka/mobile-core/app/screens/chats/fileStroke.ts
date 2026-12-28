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

import { cleanup, windowSize, type GestureResponderEvent, type ViewRef } from 'nsh';
import { spacing } from '../../theme/tokens';
import { selectionStroke } from './selectionStroke';

export function fileStroke(
  enabled: () => boolean,
  editing: () => boolean,
  select: (paths: string[]) => void,
) {
  const rows = new Map<number, { view: ViewRef; path: string }>();
  let stroke: ReturnType<typeof selectionStroke>;
  let firstDown: number | undefined;
  let suppressPress = false;
  let stroking = false;
  const cancel = () => {
    firstDown = undefined;
    suppressPress = false;
    stroking = false;
    stroke = undefined;
  };
  cleanup(cancel);

  function apply() {
    if (!enabled()) return cancel();
    const paths = stroke?.crossed();
    if (paths?.length) select(paths);
  }

  function move({ touches }: GestureResponderEvent) {
    if (!stroke) return false;
    const vertical = stroke.move(touches);
    if (stroke.cancelled || !enabled()) {
      cancel();
      return false;
    }
    return !!vertical;
  }

  return {
    rows,
    cancel,
    suppressPress: () => suppressPress,
    prepare(index: number, { touches, timestamp, changedTouches }: GestureResponderEvent) {
      if (touches.length === 1) {
        cancel();
        firstDown = timestamp;
        return;
      }
      if (touches.length !== 2) return cancel();
      suppressPress = true;
      if (changedTouches.length !== 2 && (firstDown === undefined || timestamp - firstDown > 180))
        return;
      firstDown = undefined;
      const size = windowSize();
      const next = selectionStroke(touches, size.width);
      const start = rows.get(index);
      if (!next || !enabled() || !start) return;
      stroke = next;
      const radius = Math.ceil(size.height / spacing.rowMinHeight) + 1;
      // Spend limited quote slots from the origin out, even if layout arrives after several moves.
      const nearby = [start];
      for (let distance = 1; distance <= radius; distance++) {
        const above = rows.get(index - distance);
        const below = rows.get(index + distance);
        if (above) nearby.push(above);
        if (below) nearby.push(below);
      }
      void Promise.all(
        nearby.map(async ({ view, path }) => {
          const frame = await view.measure();
          return (
            frame && {
              key: path,
              top: frame.pagePosition.y,
              bottom: frame.pagePosition.y + frame.bounds.size.height,
            }
          );
        }),
      ).then((frames) => {
        if (stroke !== next) return;
        next.layout(frames.filter((frame) => !!frame));
        if (next.cancelled || !enabled()) cancel();
      });
    },
    move,
    grant() {
      stroking = true;
      return true;
    },
    canTerminate: () => !stroking,
    touchEnd() {
      if (!stroking) cancel();
    },
    extend(event: GestureResponderEvent) {
      if (move(event) && editing()) apply();
    },
    finish() {
      // Entering selection shrinks the scroll view; keep the measured layout until lift.
      if (stroke) apply();
      cancel();
    },
  };
}
