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

import { cleanup, windowSize, type GestureResponderEvent, type ScrollRef, type ViewRef } from 'nsh';
import { spacing } from '../../theme/tokens';
import { nearbyRows, selectionStroke, type StrokeViewport } from './selectionStroke';

export function fileStroke(enabled: () => boolean, select: (paths: string[]) => void) {
  const rows = new Map<number, { view: ViewRef; path?: string }>();
  let stroke: ReturnType<typeof selectionStroke>;
  let viewport: StrokeViewport | undefined;
  let offset = 0;
  let firstDown: number | undefined;
  let suppressPress = false;
  const cancel = () => {
    stroke?.cancel();
    stroke = undefined;
  };
  cleanup(cancel);

  return {
    attach(ref: ScrollRef, insets: StrokeViewport['insets']) {
      viewport = { ref, offset: () => offset, insets };
      offset = 0;
    },
    scroll(y: number) {
      offset = y;
      stroke?.scroll();
    },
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
      const start = rows.get(index);
      if (!enabled() || !start?.path || !viewport) return false;
      const radius = Math.ceil(size.height / spacing.rowMinHeight) + 1;
      stroke = selectionStroke(
        touches,
        size.width,
        viewport,
        nearbyRows(index, radius, (i) => {
          const row = rows.get(i);
          if (row) return { key: row.path, view: row.view };
        }),
        enabled,
        select,
      );
      return !!stroke;
    },
    move({ touches }: GestureResponderEvent) {
      stroke?.move(touches);
    },
  };
}
