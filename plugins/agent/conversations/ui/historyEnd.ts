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

import type { ScrollEvent, Size } from 'nsh';
import { historyEndZone } from '../../../../products/maka/workbench/app/turnNavigationCore.ts';

export const historyEndTolerance = 1;
const reboundTolerance = 0.5;

export function historyScrollMovement(offset: number, delta: number, maxOffset: number) {
  // UIKit and Safari report elastic offsets. A pull from the edge can be the
  // only direction signal, but its rebound isn't a new gesture.
  const previous = offset - delta;
  if (previous < 0) return offset <= reboundTolerance ? 0 : offset;
  if (previous > maxOffset) return offset >= maxOffset - reboundTolerance ? 0 : offset - maxOffset;
  return delta;
}

export function historyJumpDirection(
  beforeOffset: number,
  afterOffset: number,
): 'before' | 'after' | null {
  const delta = afterOffset - beforeOffset;
  if (Math.abs(delta) <= reboundTolerance) return null;
  return delta > 0 ? 'after' : 'before';
}

export function createHistoryPagingJump() {
  let originOffset: number | null = null;
  let token = 0;
  return {
    begin(offset: number): number {
      token += 1;
      originOffset = offset;
      return token;
    },
    clear(expectedToken?: number) {
      if (expectedToken !== undefined && expectedToken !== token) return;
      originOffset = null;
    },
    resolve(offset: number): 'before' | 'after' | null {
      if (originOffset === null) return null;
      const direction = historyJumpDirection(originOffset, offset);
      if (direction !== null) originOffset = null;
      return direction;
    },
    active() {
      return originOffset !== null;
    },
  };
}

export function createHistoryEnd({
  signal,
  untracked,
}: Pick<typeof import('nsh'), 'signal' | 'untracked'>) {
  const readingSize = signal({ width: 640, height: 192 });
  const readingSizeMeasured = signal(false);
  const historyBelow = signal(false);
  const historyZone = signal(historyEndZone(0));
  let historyContentHeight: number | null = null;

  const measureEnd = (contentHeight: number, viewportHeight: number) => {
    historyEnd.maxOffset = Math.max(0, contentHeight - viewportHeight);
    return historyEnd.maxOffset - historyEnd.offset;
  };

  // Layout can reach the end without a scroll. Streaming growth arrives before
  // the native follow scroll, so only a scroll may show the indicators.
  const settleHistoryEnd = () => {
    if (!untracked(readingSizeMeasured) || historyContentHeight === null) return;
    const distance = measureEnd(historyContentHeight, untracked(readingSize).height);
    if (distance <= historyEndTolerance) historyBelow.set(false);
    const zone = historyEndZone(distance);
    if (zone === 'near' || untracked(historyZone) === 'showLatest') historyZone.set(zone);
  };

  const historyEnd = {
    readingSize,
    readingSizeMeasured,
    historyBelow,
    historyZone,
    historyAwayFromEnd: () => historyZone() !== 'near',
    fillEdge(hasNewer: boolean) {
      if (!untracked(readingSizeMeasured) || historyContentHeight === null) return null;
      const height = untracked(readingSize).height;
      if (height <= 0 || historyContentHeight > height) return null;
      return hasNewer ? 'after' : 'before';
    },
    offset: 0,
    maxOffset: 0,
    onLayout(size: Size) {
      if (untracked(readingSizeMeasured) && untracked(readingSize).width !== size.width)
        historyContentHeight = null;
      readingSize.set(size);
      readingSizeMeasured.set(true);
      settleHistoryEnd();
    },
    onContentSizeChange(height: number) {
      historyContentHeight = height;
      settleHistoryEnd();
    },
    onScroll(event: ScrollEvent) {
      historyEnd.offset = event.offset.y;
      historyContentHeight = event.contentSize.height;
      const distance = measureEnd(historyContentHeight, event.size.height);
      historyBelow.set(distance > historyEndTolerance);
      historyZone.set(historyEndZone(distance));
      return distance;
    },
  };
  return historyEnd;
}
