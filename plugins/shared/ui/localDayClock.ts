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

import { cleanup, effect, localeSettings, signal, untracked, wakeCount, type Signal } from 'nsh';
import { currentLocale } from './locale';
import {
  calendarDayKey,
  formatMessageDateTime,
  formatMessageTime,
  nextDayTickDelay,
  type MessageHourCycle,
} from '../messageTimeCore.ts';

const DAY_ROLLOVER_CUSHION_MS = 50;
const DAY_CLOCK_KEY = Symbol.for('maka.workbench.localDayClock.v1');

interface LocalDayClockState {
  readonly now: Signal<number>;
  nowZone: string | undefined;
  lastRawTimeZone: string | undefined;
  lastSupportedTimeZone: string | undefined;
  subscribers: number;
  timer: ReturnType<typeof setTimeout> | null;
}

export interface LocalDaySnapshot {
  readonly now: number;
  readonly timeZone: string | undefined;
  readonly hourCycle: MessageHourCycle | undefined;
}

const globals = globalThis as Record<symbol, LocalDayClockState | undefined>;
const clock: LocalDayClockState =
  globals[DAY_CLOCK_KEY] ??
  (globals[DAY_CLOCK_KEY] = {
    now: signal(Date.now()),
    nowZone: undefined,
    lastRawTimeZone: undefined,
    lastSupportedTimeZone: undefined,
    subscribers: 0,
    timer: null,
  });

function resolveSupportedTimeZone(raw?: string): string | undefined {
  if (!raw) return undefined;
  if (raw === clock.lastRawTimeZone) return clock.lastSupportedTimeZone;
  clock.lastRawTimeZone = raw;
  try {
    // nsh-js only accepts the device zone, UTC, fixed offsets, and zones listed in nsh.json.
    new Intl.DateTimeFormat('en-US', { timeZone: raw });
    clock.lastSupportedTimeZone = raw;
  } catch {
    clock.lastSupportedTimeZone = undefined;
  }
  return clock.lastSupportedTimeZone;
}

function readSettings(): { timeZone: string | undefined; hourCycle: MessageHourCycle | undefined } {
  const settings = localeSettings();
  return {
    timeZone: resolveSupportedTimeZone(settings?.timeZone),
    hourCycle: settings?.hourCycle,
  };
}

function clearTimer(): void {
  if (clock.timer !== null) {
    clearTimeout(clock.timer);
    clock.timer = null;
  }
}

function syncDay(now: number, timeZone?: string): void {
  const prevNow = untracked(clock.now);
  const zoneChanged = clock.nowZone !== timeZone;
  clock.nowZone = timeZone;
  if (zoneChanged || calendarDayKey(prevNow, timeZone) !== calendarDayKey(now, timeZone)) {
    clock.now.set(now);
  }
}

function scheduleTimer(now: number, timeZone?: string): void {
  clearTimer();
  // Cushion past 00:00:00 so OS timer jitter does not wake a millisecond early and re-arm twice.
  clock.timer = setTimeout(() => {
    clock.timer = null;
    if (clock.subscribers <= 0) return;
    const current = Date.now();
    const activeZone = untracked(currentTimeZone);
    syncDay(current, activeZone);
    scheduleTimer(current, activeZone);
  }, nextDayTickDelay(now, timeZone) + DAY_ROLLOVER_CUSHION_MS);
}

export function currentTimeZone(): string | undefined {
  return readSettings().timeZone;
}

export function currentDaySnapshot(): LocalDaySnapshot {
  const trackedNow = clock.now();
  const { timeZone, hourCycle } = readSettings();
  const liveNow = clock.subscribers > 0 && clock.nowZone === timeZone ? trackedNow : Date.now();
  return { now: liveNow, timeZone, hourCycle };
}

export function messageTime(at: number): string {
  const snapshot = currentDaySnapshot();
  return formatMessageTime(at, snapshot.now, {
    locale: currentLocale(),
    timeZone: snapshot.timeZone,
    hourCycle: snapshot.hourCycle,
  });
}

export function messageDateTime(at: number): string {
  const { timeZone, hourCycle } = readSettings();
  return formatMessageDateTime(at, {
    locale: currentLocale(),
    timeZone,
    hourCycle,
  });
}

export function useLocalDayClock(active: () => boolean): void {
  effect(() => {
    if (!active()) return;
    const timeZone = currentTimeZone();
    void wakeCount();
    const now = Date.now();
    syncDay(now, timeZone);
    clock.subscribers += 1;
    scheduleTimer(now, timeZone);
    cleanup(() => {
      clock.subscribers = Math.max(0, clock.subscribers - 1);
      if (clock.subscribers === 0) {
        clearTimer();
      }
    });
  });
}
