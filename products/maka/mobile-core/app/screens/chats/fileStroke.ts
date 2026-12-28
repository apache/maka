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
import {
  nearbyRows,
  scrollingSelectionStroke,
  scrollViewport,
  type StrokeSelection,
  type StrokeViewport,
} from './selectionStroke';

export function fileStroke(enabled: () => boolean, select: StrokeSelection) {
  const rows = new Map<number, { view: ViewRef; path?: string }>();
  let stroke: ReturnType<typeof scrollingSelectionStroke>;
  let viewport: StrokeViewport | undefined;
  let offset = 0;
  let firstDown: number | undefined;
  let suppressPress = false;
  const cancel = () => {
    firstDown = undefined;
    suppressPress = false;
    stroke?.cancel();
    stroke = undefined;
  };
  cleanup(cancel);

  return {
    attach(ref: ScrollRef, insets: StrokeViewport['insets']) {
      viewport = scrollViewport(ref, () => offset, insets);
      offset = 0;
    },
    scroll(y: number) {
      offset = y;
      stroke?.scroll(y);
    },
    layout: () => stroke?.layout(),
    rows,
    cancel,
    suppressPress: () => suppressPress,
    capture(index: number, { touches, timestamp, changedTouches }: GestureResponderEvent) {
      if (touches.length === 1) {
        cancel();
        firstDown = timestamp;
        return false;
      }
      suppressPress = true;
      if (
        touches.length !== 2 ||
        (changedTouches.length !== 2 && (firstDown === undefined || timestamp - firstDown > 180))
      )
        return false;
      firstDown = undefined;
      if (!enabled() || !rows.get(index)?.path || !viewport) return false;
      const size = windowSize();
      const radius = Math.ceil(size.height / spacing.rowMinHeight) + 1;
      stroke = scrollingSelectionStroke(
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
    finish() {
      stroke?.finish();
      cancel();
    },
  };
}
