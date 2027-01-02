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

// List deltas exclude anchor corrections, but animated jumps and momentum still emit them.
export function createReadingDrag() {
  let travel: number | undefined;
  let content = 0;
  let viewport = 0;
  const canScroll = () => content - viewport > 1;
  const restore = () => {
    if (travel !== undefined) travel = 0;
    return false;
  };
  return {
    canScroll,
    contentHeight(folded: boolean, height: number) {
      content = height;
      return canScroll() ? folded : restore();
    },
    viewportHeight(folded: boolean, height: number) {
      viewport = height;
      return canScroll() ? folded : restore();
    },
    start() {
      travel = 0;
    },
    end() {
      travel = undefined;
    },
    move(
      folded: boolean,
      delta: number,
      offset: number,
      contentHeight: number,
      viewportHeight: number,
    ) {
      content = contentHeight;
      viewport = viewportHeight;
      if (offset <= 1 || !canScroll()) return restore();
      if (travel === undefined || !delta) return folded;
      const end = content - viewport;
      const clamp = (y: number) => Math.max(0, Math.min(y, end));
      const dy = clamp(offset) - clamp(offset - delta);
      travel = folded ? Math.min(0, travel + dy) : Math.max(0, travel + dy);
      if (folded ? travel <= -16 : travel >= 44) {
        travel = 0;
        return !folded;
      }
      return folded;
    },
  };
}

export const nearTranscriptEnd = (offset: number, end: number) => end - offset <= 64;

export function createPromptReveal(show: (visible: boolean) => void) {
  let travel: number | undefined;
  let phase: 'hidden' | 'scrolling' | 'idle' | 'scrubbing' = 'hidden';
  let timer: ReturnType<typeof setTimeout> | undefined;
  const reset = () => {
    clearTimeout(timer);
    travel = undefined;
    phase = 'hidden';
    show(false);
  };
  const linger = () => {
    phase = 'idle';
    timer = setTimeout(reset, 1800);
  };
  return {
    reset,
    start() {
      if (phase === 'scrubbing') return;
      clearTimeout(timer);
      if (phase === 'idle') phase = 'scrolling';
      travel = 0;
    },
    move(delta: number, offset: number, end: number) {
      if (phase === 'scrubbing') return;
      if (phase !== 'hidden') {
        if (nearTranscriptEnd(offset, end)) reset();
        return;
      }
      if (travel === undefined || end <= 0) return;
      const clamp = (y: number) => Math.max(0, Math.min(y, end));
      travel = Math.max(0, travel + clamp(offset - delta) - clamp(offset));
      if (travel < 44 || nearTranscriptEnd(offset, end)) return;
      phase = 'scrolling';
      show(true);
    },
    release() {
      travel = undefined;
    },
    stop() {
      if (phase === 'scrolling') linger();
    },
    scrub(active: boolean) {
      if (active) {
        clearTimeout(timer);
        phase = 'scrubbing';
      } else if (phase === 'scrubbing') linger();
    },
  };
}

export function firstVisibleReplyKey(
  turns: readonly { key: string; role: 'user' | 'assistant' }[],
  range: readonly [number, number] | undefined,
) {
  if (!range) return;
  for (let i = range[0]; i <= range[1] && i < turns.length; i++) {
    if (turns[i].role === 'assistant') return turns[i].key;
  }
}

export function outlineBodyKey(
  turn: { key: string; bodies: readonly { key: string; first: { sourceCitation?: boolean } }[] },
  topReplyKey: string | undefined,
) {
  if (turn.key !== topReplyKey) return;
  let body: string | undefined;
  for (const row of turn.bodies) {
    if (row.first.sourceCitation) continue;
    if (body !== undefined) return;
    body = row.key;
  }
  return body;
}

export function outlineTurnIndex(turns: readonly { key: string }[], key: string) {
  return turns.findIndex((turn) => turn.key === key);
}
