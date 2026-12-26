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
import { nearbyRows, scrollingStroke, type StrokeViewport } from './selectionStroke';

export function fileStroke(
  enabled: () => boolean,
  editing: () => boolean,
  select: (paths: string[]) => void,
) {
  const rows = new Map<number, { view: ViewRef; path?: string }>();
  let stroke: ReturnType<typeof scrollingStroke>;
  let viewport: StrokeViewport | undefined;
  let offset = 0;
  let firstDown: number | undefined;
  let suppressPress = false;
  let stroking = false;
  const cancel = () => {
    firstDown = undefined;
    suppressPress = false;
    stroking = false;
    stroke?.cancel();
    stroke = undefined;
  };
  cleanup(cancel);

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
      if (!enabled() || !rows.get(index)?.path || !viewport) return;
      const radius = Math.ceil(size.height / spacing.rowMinHeight) + 1;
      stroke = scrollingStroke(
        touches,
        size.width,
        viewport,
        nearbyRows(index, radius, (i) => {
          const row = rows.get(i);
          if (row) return { key: row.path, view: row.view };
        }),
        enabled,
        editing,
        select,
      );
    },
    move,
    grant() {
      stroking = true;
      return stroke!.grant();
    },
    canTerminate: () => !stroking,
    touchEnd() {
      if (!stroking) cancel();
    },
    finish() {
      stroke?.finish();
      cancel();
    },
  };
}
