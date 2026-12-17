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
import { selectionStroke } from './chatRowGestures';

export function fileStroke(enabled: () => boolean, select: (paths: string[]) => void) {
  const rows = new Map<number, { view: ViewRef; path: string }>();
  let stroke: ReturnType<typeof selectionStroke>;
  let firstDown: number | undefined;
  let suppressPress = false;
  const cancel = () => {
    stroke = undefined;
  };
  cleanup(cancel);

  function apply() {
    const paths = stroke?.crossed();
    if (paths?.length && enabled()) select(paths);
  }

  return {
    rows,
    cancel,
    suppressPress: () => suppressPress,
    capture(index: number, { touches, timestamp, changedTouches }: GestureResponderEvent) {
      cancel();
      suppressPress = touches.length > 1;
      if (touches.length === 1) {
        firstDown = timestamp;
        return false;
      }
      if (changedTouches.length !== 2 && (firstDown === undefined || timestamp - firstDown > 180))
        return false;
      firstDown = undefined;
      const size = windowSize();
      const next = selectionStroke(touches, size.width);
      if (!next || !enabled() || !rows.has(index)) return false;
      stroke = next;
      const radius = Math.ceil(size.height / spacing.rowMinHeight) + 1;
      const nearby = [];
      for (let i = Math.max(0, index - radius); i <= index + radius; i++) {
        const row = rows.get(i);
        if (row) nearby.push(row);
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
        apply();
      });
      return true;
    },
    move({ touches }: GestureResponderEvent) {
      stroke?.move(touches);
      apply();
    },
  };
}
