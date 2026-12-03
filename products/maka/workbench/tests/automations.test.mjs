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

import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import {
  applyDraftTimeZoneChange,
  BUNDLED_TIME_ZONES,
  calendarAnchorMs,
  countAutomations,
  createEditorDraft,
  deriveAutomationTitle,
  filterAutomations,
  intervalToUnit,
  msToWallClock,
  unitToSeconds,
  validateAndBuildInput,
  wallClockToMs,
} from '../app/automationsCore.ts';

const modelSession = {
  id: 's-1',
  title: 'Refactor API',
  archived: false,
  workspace: { kind: 'directory', path: '/Users/dev/maka' },
  permissions: { access: 'workspace_write', requestPermissions: false },
  boundaryRevision: 2,
  binding: {},
  backend: {
    kind: 'model',
    connectionId: 'main',
    modelId: 'gpt-5',
    thinkingLevel: null,
  },
};

test('wall-clock conversion honors the selected IANA timezone rather than ambient local offset', () => {
  // 2026-07-15 09:30 in America/New_York (EDT = UTC-4) must be 13:30 UTC.
  const nyMs = wallClockToMs(
    { year: 2026, month: 7, day: 15, hour: 9, minute: 30 },
    'America/New_York',
  );
  assert.equal(nyMs, Date.UTC(2026, 6, 15, 13, 30));
  const roundTrip = msToWallClock(nyMs, 'America/New_York');
  assert.deepEqual(roundTrip, {
    year: 2026,
    month: 7,
    day: 15,
    hour: 9,
    minute: 30,
    weekday: 3, // Wednesday
  });

  // Same wall clock in Asia/Shanghai (UTC+8) must be 01:30 UTC.
  const shMs = wallClockToMs(
    { year: 2026, month: 7, day: 15, hour: 9, minute: 30 },
    'Asia/Shanghai',
  );
  assert.equal(shMs, Date.UTC(2026, 6, 15, 1, 30));
  assert.equal(
    wallClockToMs({ year: 2026, month: 7, day: 15, hour: 9, minute: 30 }, 'Bad/Zone'),
    null,
  );
});

test('calendar anchors preserve weekday, month-end day 31, and existing anchors when unchanged', () => {
  const wedAnchor = calendarAnchorMs(
    'weekly',
    { hour: 14, minute: 15, weekday: 3, dayOfMonth: 1 },
    'Asia/Shanghai',
  );
  assert.ok(wedAnchor !== null);
  const wedClock = msToWallClock(wedAnchor, 'Asia/Shanghai');
  assert.equal(wedClock.weekday, 3);
  assert.equal(wedClock.hour, 14);
  assert.equal(wedClock.minute, 15);

  const monthEnd = calendarAnchorMs(
    'monthly',
    { hour: 9, minute: 0, weekday: 1, dayOfMonth: 31 },
    'UTC',
  );
  assert.ok(monthEnd !== null);
  const endClock = msToWallClock(monthEnd, 'UTC');
  assert.equal(endClock.day, 31);
  assert.equal(endClock.hour, 9);

  // Unchanged calendar edit preserves an existing future anchor timestamp.
  const futureAnchor = Date.UTC(2027, 4, 10, 9, 0);
  const preserved = calendarAnchorMs(
    'daily',
    { hour: 9, minute: 0, weekday: 1, dayOfMonth: 10 },
    'UTC',
    {
      schedule: { kind: 'calendar', recurrence: 'daily', anchorAt: futureAnchor },
      timezone: 'UTC',
    },
  );
  assert.equal(preserved, futureAnchor);
});

test('interval unit decomposition and bounds checking', () => {
  assert.deepEqual(intervalToUnit(86400), { amount: 1, unit: 'days' });
  assert.deepEqual(intervalToUnit(7200), { amount: 2, unit: 'hours' });
  assert.deepEqual(intervalToUnit(1800), { amount: 30, unit: 'minutes' });
  assert.deepEqual(intervalToUnit(45), { amount: 45, unit: 'seconds' });
  assert.equal(unitToSeconds(2, 'hours'), 7200);
  assert.equal(unitToSeconds(0, 'minutes'), null);
  assert.equal(unitToSeconds(1.5, 'hours'), null);
  assert.equal(unitToSeconds(1_000_000, 'days'), null);
});

test('new drafts default to steering delivery, derive titles from message, and duplicate bumps past once-times', () => {
  const now = Date.UTC(2026, 11, 3, 4, 0, 0);
  const created = createEditorDraft(null, 's-1', 'Asia/Shanghai', now, 'create');
  assert.equal(created.deliveryMode, 'same_session');
  assert.equal(created.busyBehavior, 'steering');
  assert.equal(created.timezone, 'Asia/Shanghai');

  const built = validateAndBuildInput(
    { ...created, title: '', intentBody: 'Check CI status\nSummarize failures' },
    modelSession,
    null,
    now,
  );
  assert.ok(built.input !== null);
  assert.equal(built.input.task.title, 'Check CI status');
  assert.equal(built.input.task.effect.kind, 'session');
  assert.equal(built.input.task.effect.delivery, 'steering');
  assert.equal(deriveAutomationTitle('', '  '), '');

  // Duplicating a completed past once-task shifts the scheduled time into the future.
  const pastDetail = {
    revision: 2,
    timezone: 'UTC',
    misfire: 'skip',
    approved: true,
    task: {
      id: 't-old',
      title: 'One-off check',
      intent: { kind: 'text', body: 'Run once' },
      schedule: { kind: 'once', runAt: now - 60_000 },
      effect: {
        kind: 'session',
        delivery: 'followup',
        target: {
          sessionId: 's-1',
          workspace: modelSession.workspace,
          permissions: modelSession.permissions,
          boundaryRevision: 2,
          binding: {},
        },
        model: { connectionId: 'main', modelId: 'gpt-5' },
        thinkingLevel: null,
      },
      status: 'completed',
      fireCount: 1,
      createdBy: { kind: 'user' },
      createdAt: now - 120_000,
      updatedAt: now - 60_000,
      runs: [],
    },
  };
  const dup = createEditorDraft(pastDetail, 's-1', 'UTC', now, 'duplicate');
  assert.equal(dup.triggerKind, 'once');
  const dupBuilt = validateAndBuildInput(dup, modelSession, null, now);
  assert.ok(dupBuilt.input !== null);
  assert.equal(dupBuilt.input.task.schedule.kind, 'once');
  assert.ok(dupBuilt.input.task.schedule.runAt > now);
});

test('counts and filters distinguish active, finished, clearable finished, and session scope', () => {
  const base = {
    revision: 1,
    workspacePath: '/Users/dev/maka',
    schedule: { kind: 'cron', expression: '0 9 * * 1-5' },
    timezone: 'UTC',
    startsNewSession: false,
    script: false,
    approved: true,
    fireCount: 1,
    createdAt: 1,
    updatedAt: 2,
  };
  const tasks = [
    {
      ...base,
      id: '1',
      title: 'Daily standup',
      sessionId: 's1',
      sessionTitle: 'Core',
      status: 'active',
    },
    {
      ...base,
      id: '2',
      title: 'Paused check',
      sessionId: 's1',
      sessionTitle: 'Core',
      status: 'paused',
    },
    {
      ...base,
      id: '3',
      title: 'Done task',
      sessionId: 's1',
      sessionTitle: 'Core',
      status: 'completed',
    },
    {
      ...base,
      id: '4',
      title: 'Expired task',
      sessionId: 's2',
      sessionTitle: 'Docs',
      status: 'expired',
    },
    {
      ...base,
      id: '5',
      title: 'Delivering done',
      sessionId: 's1',
      sessionTitle: 'Core',
      status: 'completed',
      pendingFire: 'f1',
    },
  ];

  assert.deepEqual(countAutomations(tasks, null), {
    active: 2,
    finished: 3,
    clearableFinished: 2,
    all: 5,
  });
  assert.deepEqual(countAutomations(tasks, 's1'), {
    active: 2,
    finished: 2,
    clearableFinished: 1,
    all: 4,
  });
  assert.deepEqual(
    filterAutomations(tasks, { tab: 'finished', query: 'docs', sessionId: null }).map((t) => t.id),
    ['4'],
  );
  assert.deepEqual(
    filterAutomations(tasks, { tab: 'active', query: '', sessionId: 's1' }).map((t) => t.id),
    ['1', '2'],
  );
});

test('editing title only preserves exact once runAt and expiresAt across DST folds and sub-minute precision', () => {
  // 2027-11-07 01:30 in America/New_York occurs twice; 06:30:45.300Z is the SECOND (EST) 01:30.
  const exactRunAt = Date.parse('2027-11-07T06:30:45.300Z');
  const exactExpiresAt = Date.parse('2027-11-07T06:45:12.750Z');
  const now = Date.parse('2027-01-01T00:00:00.000Z');
  const detail = {
    revision: 4,
    timezone: 'America/New_York',
    misfire: 'skip',
    approved: true,
    task: {
      id: 't-fold',
      title: 'Original title',
      intent: { kind: 'text', body: 'Check rollout' },
      schedule: { kind: 'once', runAt: exactRunAt },
      effect: {
        kind: 'session',
        delivery: 'steering',
        target: {
          sessionId: 's-1',
          workspace: modelSession.workspace,
          permissions: modelSession.permissions,
          boundaryRevision: 2,
          binding: {},
        },
        model: { connectionId: 'main', modelId: 'gpt-5' },
        thinkingLevel: null,
      },
      status: 'active',
      expiresAt: exactExpiresAt,
      fireCount: 0,
      createdBy: { kind: 'user' },
      createdAt: now,
      updatedAt: now,
      runs: [],
    },
  };

  const draft = createEditorDraft(detail, 's-1', 'UTC', now, 'edit');
  assert.equal(draft.onceDate, '2027-11-07');
  assert.equal(draft.onceTime, '01:30');
  draft.title = 'Renamed title only';

  const built = validateAndBuildInput(draft, modelSession, detail, now);
  assert.ok(built.input !== null, JSON.stringify(built.errors));
  assert.equal(built.input.task.title, 'Renamed title only');
  assert.equal(built.input.task.schedule.kind, 'once');
  assert.equal(built.input.task.schedule.runAt, exactRunAt);
  assert.equal(built.input.task.expiresAt, exactExpiresAt);
});

test('nonexistent DST spring-forward wall-clock is rejected and new fall-back fold picks earliest occurrence', () => {
  // Europe/Berlin jumps from 01:59 CET (+1) to 03:00 CEST (+2) on 2027-03-28: 02:30 does not exist.
  assert.equal(
    wallClockToMs({ year: 2027, month: 3, day: 28, hour: 2, minute: 30 }, 'Europe/Berlin'),
    null,
  );
  const now = Date.parse('2027-01-01T00:00:00.000Z');
  const gapDraft = createEditorDraft(null, 's-1', 'Europe/Berlin', now, 'create');
  gapDraft.intentBody = 'Spring gap check';
  gapDraft.triggerKind = 'once';
  gapDraft.onceDate = '2027-03-28';
  gapDraft.onceTime = '02:30';
  const gapBuilt = validateAndBuildInput(gapDraft, modelSession, null, now);
  assert.equal(gapBuilt.input, null);
  assert.equal(gapBuilt.errors.onceTime, 'Enter a valid time');

  // New user entry in America/New_York fall-back fold 2027-11-07 01:30 resolves deterministically
  // to the earlier occurrence (05:30Z, matching Rust jiff Disambiguation::Compatible).
  assert.equal(
    wallClockToMs({ year: 2027, month: 11, day: 7, hour: 1, minute: 30 }, 'America/New_York'),
    Date.parse('2027-11-07T05:30:00.000Z'),
  );
});

test('msToWallClock returns null for unsupported timezones and BUNDLED_TIME_ZONES matches app/nsh.json', () => {
  assert.equal(msToWallClock(Date.UTC(2026, 6, 15, 12, 0), 'Not/A_Zone'), null);
  const nshJson = JSON.parse(fs.readFileSync(new URL('../app/nsh.json', import.meta.url), 'utf8'));
  assert.deepEqual(nshJson.timeZones, [...BUNDLED_TIME_ZONES]);
});

test('foreign unsupported timezone calendar edit preserves anchor on title-only edit and rejects weekday/day changes', () => {
  const now = Date.UTC(2026, 11, 3, 4, 0, 0);
  const anchorAt = Date.UTC(2024, 0, 3, 19, 0);
  const weeklyDetail = {
    revision: 2,
    timezone: 'Foreign/Unsupported',
    misfire: 'skip',
    approved: true,
    task: {
      id: 't-foreign',
      title: 'Weekly foreign',
      intent: { kind: 'text', body: 'Run weekly check' },
      schedule: { kind: 'calendar', recurrence: 'weekly', anchorAt },
      effect: {
        kind: 'session',
        delivery: 'steering',
        target: {
          sessionId: 's-1',
          workspace: modelSession.workspace,
          permissions: modelSession.permissions,
          boundaryRevision: 2,
          binding: {},
        },
        model: { connectionId: 'main', modelId: 'gpt-5' },
        thinkingLevel: null,
      },
      status: 'active',
      fireCount: 0,
      createdBy: { kind: 'user' },
      createdAt: now,
      updatedAt: now,
      runs: [],
    },
  };

  const draft = createEditorDraft(weeklyDetail, 's-1', 'UTC', now, 'edit');
  assert.equal(draft.repeatTime, '');
  assert.equal(draft.repeatWeekday, 0);
  assert.equal(draft.repeatDayOfMonth, 0);

  // Title-only edit preserves original anchor and foreign timezone verbatim.
  const titleOnly = { ...draft, title: 'Renamed weekly foreign' };
  const kept = validateAndBuildInput(titleOnly, modelSession, weeklyDetail, now);
  assert.ok(kept.input !== null, JSON.stringify(kept.errors));
  assert.equal(kept.input.timezone, 'Foreign/Unsupported');
  assert.equal(kept.input.task.schedule.kind, 'calendar');
  assert.equal(kept.input.task.schedule.anchorAt, anchorAt);

  // Changing weekday while timezone is still unsupported MUST fail instead of silently dropping the edit.
  const changedDay = { ...draft, repeatWeekday: 7 };
  const rejected = validateAndBuildInput(changedDay, modelSession, weeklyDetail, now);
  assert.equal(rejected.input, null);
  assert.equal(rejected.errors.timezone, 'Enter a valid time zone');
});

test('switching from unsupported timezone to supported timezone projects existing runAt, anchorAt, and expiresAt', () => {
  const now = Date.UTC(2026, 11, 3, 4, 0, 0);
  const runAt = Date.UTC(2031, 0, 7, 19, 0, 0);
  const expiresAt = Date.UTC(2031, 1, 1, 0, 0, 0);
  const baseEffect = {
    kind: 'session',
    delivery: 'steering',
    target: {
      sessionId: 's-1',
      workspace: modelSession.workspace,
      permissions: modelSession.permissions,
      boundaryRevision: 2,
      binding: {},
    },
    model: { connectionId: 'main', modelId: 'gpt-5' },
    thinkingLevel: null,
  };
  const onceDetail = {
    revision: 3,
    timezone: 'Foreign/Unsupported',
    misfire: 'skip',
    approved: true,
    task: {
      id: 't-once-foreign',
      title: 'Once foreign',
      intent: { kind: 'text', body: 'Deploy release' },
      schedule: { kind: 'once', runAt },
      effect: baseEffect,
      status: 'active',
      expiresAt,
      fireCount: 0,
      createdBy: { kind: 'user' },
      createdAt: now,
      updatedAt: now,
      runs: [],
    },
  };

  const onceDraft = createEditorDraft(onceDetail, 's-1', 'UTC', now, 'edit');
  assert.equal(onceDraft.onceDate, '');
  assert.equal(onceDraft.expiresDate, '');

  const toUtc = applyDraftTimeZoneChange(onceDraft, 'UTC', onceDetail, 'edit', now);
  assert.equal(toUtc.onceDate, '2031-01-07');
  assert.equal(toUtc.onceTime, '19:00');
  assert.equal(toUtc.expiresDate, '2031-02-01');
  assert.equal(toUtc.expiresTime, '00:00');
  const builtUtc = validateAndBuildInput(toUtc, modelSession, onceDetail, now);
  assert.ok(builtUtc.input !== null, JSON.stringify(builtUtc.errors));
  assert.equal(builtUtc.input.task.schedule.kind, 'once');
  assert.equal(builtUtc.input.task.schedule.runAt, runAt);
  assert.equal(builtUtc.input.task.expiresAt, expiresAt);

  const toNy = applyDraftTimeZoneChange(onceDraft, 'America/New_York', onceDetail, 'edit', now);
  assert.equal(toNy.onceDate, '2031-01-07');
  assert.equal(toNy.onceTime, '14:00');
  assert.equal(toNy.expiresDate, '2031-01-31');
  assert.equal(toNy.expiresTime, '19:00');
  const builtNy = validateAndBuildInput(toNy, modelSession, onceDetail, now);
  assert.ok(builtNy.input !== null, JSON.stringify(builtNy.errors));
  assert.equal(builtNy.input.task.schedule.runAt, runAt);
  assert.equal(builtNy.input.task.expiresAt, expiresAt);

  // Weekly calendar and interval tasks with expiresAt also project accurately.
  const weeklyDetail = {
    ...onceDetail,
    task: {
      ...onceDetail.task,
      id: 't-weekly-foreign',
      schedule: { kind: 'calendar', recurrence: 'weekly', anchorAt: runAt },
    },
  };
  const weeklyDraft = createEditorDraft(weeklyDetail, 's-1', 'UTC', now, 'edit');
  const weeklyUtc = applyDraftTimeZoneChange(weeklyDraft, 'UTC', weeklyDetail, 'edit', now);
  assert.equal(weeklyUtc.repeatWeekday, 2); // 2031-01-07 is Tuesday
  assert.equal(weeklyUtc.repeatTime, '19:00');
  assert.equal(weeklyUtc.expiresDate, '2031-02-01');
  assert.equal(weeklyUtc.expiresTime, '00:00');
  const builtWeekly = validateAndBuildInput(weeklyUtc, modelSession, weeklyDetail, now);
  assert.ok(builtWeekly.input !== null, JSON.stringify(builtWeekly.errors));
  assert.equal(builtWeekly.input.task.schedule.kind, 'calendar');
  assert.equal(builtWeekly.input.task.schedule.anchorAt, runAt);
  assert.equal(builtWeekly.input.task.expiresAt, expiresAt);

  // Editing weekday after switching to a supported timezone recomputes anchorAt for the new day.
  const builtWeeklyEdited = validateAndBuildInput(
    { ...weeklyUtc, repeatWeekday: 5 },
    modelSession,
    weeklyDetail,
    now,
  );
  assert.ok(builtWeeklyEdited.input !== null, JSON.stringify(builtWeeklyEdited.errors));
  assert.equal(builtWeeklyEdited.input.task.schedule.kind, 'calendar');
  assert.notEqual(builtWeeklyEdited.input.task.schedule.anchorAt, runAt);
  assert.equal(msToWallClock(builtWeeklyEdited.input.task.schedule.anchorAt, 'UTC')?.weekday, 5);

  // Once + expiry landing on the SECOND DST fall-back fold with sub-minute precision preserve exact instants.
  const foldRunAt = Date.parse('2027-11-07T06:30:45.300Z');
  const foldExpiresAt = Date.parse('2027-11-07T06:45:12.800Z');
  const foldDetail = {
    ...onceDetail,
    task: {
      ...onceDetail.task,
      id: 't-fold-foreign',
      schedule: { kind: 'once', runAt: foldRunAt },
      expiresAt: foldExpiresAt,
    },
  };
  const foldDraft = createEditorDraft(foldDetail, 's-1', 'UTC', now, 'edit');
  const foldToNy = applyDraftTimeZoneChange(foldDraft, 'America/New_York', foldDetail, 'edit', now);
  assert.equal(foldToNy.onceDate, '2027-11-07');
  assert.equal(foldToNy.onceTime, '01:30');
  assert.equal(foldToNy.expiresDate, '2027-11-07');
  assert.equal(foldToNy.expiresTime, '01:45');
  const builtFoldNy = validateAndBuildInput(foldToNy, modelSession, foldDetail, now);
  assert.ok(builtFoldNy.input !== null, JSON.stringify(builtFoldNy.errors));
  assert.equal(builtFoldNy.input.task.schedule.kind, 'once');
  assert.equal(builtFoldNy.input.task.schedule.runAt, foldRunAt);
  assert.equal(builtFoldNy.input.task.expiresAt, foldExpiresAt);

  const intervalDetail = {
    ...onceDetail,
    task: {
      ...onceDetail.task,
      id: 't-interval-foreign',
      schedule: { kind: 'interval', everySeconds: 900, startAt: now },
    },
  };
  const intervalDraft = createEditorDraft(intervalDetail, 's-1', 'UTC', now, 'edit');
  const intervalUtc = applyDraftTimeZoneChange(intervalDraft, 'UTC', intervalDetail, 'edit', now);
  const builtInterval = validateAndBuildInput(intervalUtc, modelSession, intervalDetail, now);
  assert.ok(builtInterval.input !== null, JSON.stringify(builtInterval.errors));
  assert.equal(builtInterval.input.task.expiresAt, expiresAt);
});
