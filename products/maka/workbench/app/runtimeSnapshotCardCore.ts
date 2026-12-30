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

export const runtimeSnapshotKey = 'maka.agent.Builtin@1/GetRuntimeSnapshot';

export function resolveToolPresentation(
  tool:
    | {
        name?: string;
        presentation?: string | null;
        origin?: string | null;
        source?: string | null;
      }
    | null
    | undefined,
): string | null | undefined {
  if (tool?.presentation) return tool.presentation;
  if (tool?.name !== 'GetRuntimeSnapshot') return tool?.presentation;
  if (tool.origin === 'executor' || tool.origin === 'imported' || tool.source === 'executor') {
    return tool.presentation;
  }
  return runtimeSnapshotKey;
}

export type RuntimeSnapshotWorkBucket = 'needs_you' | 'in_progress' | 'done';
export type RuntimeSnapshotWorkOverride = 'proposed' | 'blocked';
export type RuntimeSnapshotWorkStatus =
  | 'blocked'
  | 'failed'
  | 'proposed'
  | 'needs_you'
  | 'in_progress'
  | 'done';

export type RuntimeSnapshotWorkMember = {
  waiting: boolean;
  failed: boolean;
  detail?: string;
};

export type RuntimeSnapshotWorkItem = {
  id: string;
  title: string;
  bucket: RuntimeSnapshotWorkBucket;
  statusOverride?: RuntimeSnapshotWorkOverride;
  memberCount: number;
  members: RuntimeSnapshotWorkMember[];
  openChoiceIds: string[];
};

export type RuntimeSnapshotChoice = {
  id: string;
  prompt: string;
  mode: 'single' | 'multi';
  optionCount: number;
};

export type RuntimeSnapshotTaskStatus =
  | 'failed'
  | 'investigating'
  | 'delivering'
  | 'stopping'
  | 'pending'
  | 'recently_delivered'
  | 'paused'
  | 'active';

export type RuntimeSnapshotTask = {
  id: string;
  title: string;
  status: 'active' | 'paused' | 'completed' | 'expired';
  errored: boolean;
  pendingFire: boolean;
  recentlyDelivered: boolean;
  activePhase?: 'investigating' | 'delivering' | 'stopping';
  lastOutcome?: 'ok' | 'failed' | 'blocked';
  lastError?: string;
};

export type RuntimeSnapshotGoalStatus =
  | 'armed'
  | 'active'
  | 'paused'
  | 'achieved'
  | 'cancelled'
  | 'budget_limited'
  | 'blocked';

export type RuntimeSnapshotGoal = {
  status: RuntimeSnapshotGoalStatus;
  objective: string;
  iterations: number;
  tokenBudget?: number;
  consumedTokens: number;
  usageIncomplete: boolean;
  elapsedSeconds: number;
  note?: string;
};

export type RuntimeSnapshotTodo = {
  id: string;
  status: 'pending' | 'in_progress' | 'completed';
  content: string;
};

export type RuntimeSnapshotWorkCounts = {
  total: number;
  needsYou: number;
  failed: number;
  inProgress: number;
  recentlyDone: number;
  omitted: number;
};

export type RuntimeSnapshotChoiceCounts = {
  total: number;
  omitted: number;
};

export type RuntimeSnapshotTaskSectionCounts = {
  total: number;
  failed: number;
  omitted: number;
};

export type RuntimeSnapshotTodoCounts = {
  total: number;
  completed: number;
  inProgress: number;
  pending: number;
  omitted: number;
};

export type RuntimeSnapshotCounts = {
  workItems: RuntimeSnapshotWorkCounts;
  openChoices: RuntimeSnapshotChoiceCounts;
  schedules: RuntimeSnapshotTaskSectionCounts;
  discovery: RuntimeSnapshotTaskSectionCounts;
  hasActiveGoal: boolean;
  goalOmitted: boolean;
  todos: RuntimeSnapshotTodoCounts;
};

export type RuntimeSnapshotData = {
  isEmpty: boolean;
  truncated: boolean;
  budgetTruncated: boolean;
  counts: RuntimeSnapshotCounts;
  workItems: RuntimeSnapshotWorkItem[];
  openChoices: RuntimeSnapshotChoice[];
  schedules: RuntimeSnapshotTask[];
  discovery: RuntimeSnapshotTask[];
  goal: RuntimeSnapshotGoal | null;
  todos: RuntimeSnapshotTodo[];
};

export type RuntimeSnapshotSummaryLabels = {
  empty: string;
  needsYou(count: number): string;
  inProgress(count: number): string;
  done(count: number): string;
  tasks(count: number): string;
  choices(count: number): string;
  automations(count: number): string;
  discovery(count: number): string;
  activeGoal: string;
  todos(count: number): string;
};

export type RuntimeSnapshotSectionLabels = RuntimeSnapshotSummaryLabels & {
  sectionTasks: string;
  sectionChoices: string;
  sectionAutomations: string;
  sectionDiscovery: string;
  sectionGoal: string;
  sectionTodos: string;
  sectionNote: string;
  statusBlocked: string;
  statusFailed: string;
  statusProposed: string;
  statusNeedsYou: string;
  statusInProgress: string;
  statusDone: string;
  statusActive: string;
  statusPaused: string;
  statusPendingRun: string;
  statusInvestigating: string;
  statusDelivering: string;
  statusStopping: string;
  statusRecentlyDelivered: string;
  statusRecentlyChecked: string;
  goalArmed: string;
  goalActive: string;
  goalPaused: string;
  goalBlocked: string;
  goalBudgetReached: string;
  goalAchieved: string;
  goalCancelled: string;
  goalOmitted: string;
  usageIncomplete: string;
  multiSelect: string;
  options(count: number): string;
  members(count: number): string;
  iterations(count: number): string;
  tokensUsed(used: string, budget: string): string;
  tokensConsumed(used: string): string;
  completedTodos(count: number): string;
  omitted(count: number): string;
  budgetTruncatedNote: string;
  truncatedNote: string;
  formatDuration?(ms: number): string;
};

export type RuntimeSnapshotStatusTone = 'warning' | 'danger' | 'accent' | 'secondary' | 'muted';

export type RuntimeSnapshotStatusBadge = {
  text: string;
  tone: RuntimeSnapshotStatusTone;
  emphasized: boolean;
};

export type RuntimeSnapshotTextSection = {
  label: string;
  text: string;
  tone?: 'warning' | 'error';
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function asNonEmptyString(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function asNonNegativeInt(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

function unwrapPayload(value: unknown): Record<string, unknown> | null {
  const root = asRecord(value);
  if (!root) return null;
  if (root.kind === 'failed' || root.kind === 'failure') return null;
  if (root.kind === 'completed') return asRecord(root.value);
  return root;
}

function parseWorkMember(value: unknown): RuntimeSnapshotWorkMember | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const progress = asRecord(rec.progress);
  const detail = asNonEmptyString(progress?.detail) ?? asNonEmptyString(rec.preview);
  const waiting = rec.waiting === true;
  const failed = rec.failed === true;
  if (!waiting && !failed && !detail) return null;
  return { waiting, failed, detail };
}

function parseWorkItem(value: unknown, index: number): RuntimeSnapshotWorkItem | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const title = asNonEmptyString(rec.title);
  if (!title) return null;
  const rawMembers = Array.isArray(rec.members) ? rec.members : [];
  const members = rawMembers
    .map(parseWorkMember)
    .filter((item): item is RuntimeSnapshotWorkMember => item !== null);
  const openChoiceIds = Array.isArray(rec.openChoiceIds)
    ? rec.openChoiceIds.filter((id): id is string => typeof id === 'string' && id.trim().length > 0)
    : [];
  const bucket: RuntimeSnapshotWorkBucket =
    rec.bucket === 'needs_you' || rec.bucket === 'in_progress' || rec.bucket === 'done'
      ? rec.bucket
      : 'in_progress';
  const statusOverride =
    rec.statusOverride === 'proposed' || rec.statusOverride === 'blocked'
      ? rec.statusOverride
      : undefined;
  return {
    id: asNonEmptyString(rec.id) ?? `work-${index}`,
    title,
    bucket,
    statusOverride,
    memberCount: asNonNegativeInt(rec.memberCount) ?? rawMembers.length,
    members,
    openChoiceIds,
  };
}

function parseChoice(value: unknown, index: number): RuntimeSnapshotChoice | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const prompt = asNonEmptyString(rec.prompt);
  if (!prompt) return null;
  return {
    id: asNonEmptyString(rec.id) ?? `choice-${index}`,
    prompt,
    mode: rec.mode === 'multi' ? 'multi' : 'single',
    optionCount: asNonNegativeInt(rec.optionCount) ?? 0,
  };
}

function parseTask(value: unknown, index: number): RuntimeSnapshotTask | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const title = asNonEmptyString(rec.title);
  if (!title) return null;
  const status =
    rec.status === 'active' ||
    rec.status === 'paused' ||
    rec.status === 'completed' ||
    rec.status === 'expired'
      ? rec.status
      : 'active';
  const activePhase =
    rec.activePhase === 'investigating' ||
    rec.activePhase === 'delivering' ||
    rec.activePhase === 'stopping'
      ? rec.activePhase
      : undefined;
  const lastOutcome =
    rec.lastOutcome === 'ok' || rec.lastOutcome === 'failed' || rec.lastOutcome === 'blocked'
      ? rec.lastOutcome
      : undefined;
  return {
    id: asNonEmptyString(rec.id) ?? `task-${index}`,
    title,
    status,
    errored: rec.errored === true,
    pendingFire: rec.pendingFire === true,
    recentlyDelivered: rec.recentlyDelivered === true,
    activePhase,
    lastOutcome,
    lastError: asNonEmptyString(rec.lastError),
  };
}

function parseGoal(value: unknown): RuntimeSnapshotGoal | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const objective = asNonEmptyString(rec.objective);
  if (!objective) return null;
  const status =
    rec.status === 'armed' ||
    rec.status === 'active' ||
    rec.status === 'paused' ||
    rec.status === 'achieved' ||
    rec.status === 'cancelled' ||
    rec.status === 'budget_limited' ||
    rec.status === 'blocked'
      ? rec.status
      : 'active';
  return {
    status,
    objective,
    iterations: asNonNegativeInt(rec.iterations) ?? 0,
    tokenBudget: asNonNegativeInt(rec.tokenBudget),
    consumedTokens: asNonNegativeInt(rec.consumedTokens) ?? 0,
    usageIncomplete: rec.usageIncomplete === true,
    elapsedSeconds: asNonNegativeInt(rec.elapsedSeconds) ?? 0,
    note: asNonEmptyString(rec.note),
  };
}

function parseTodo(value: unknown, index: number): RuntimeSnapshotTodo | null {
  const rec = asRecord(value);
  if (!rec) return null;
  const content = asNonEmptyString(rec.content);
  if (!content) return null;
  const status =
    rec.status === 'in_progress' || rec.status === 'completed' || rec.status === 'pending'
      ? rec.status
      : 'pending';
  return { id: `todo-${index}`, status, content };
}

function parseWorkCounts(
  raw: Record<string, unknown> | null,
  items: readonly RuntimeSnapshotWorkItem[],
): RuntimeSnapshotWorkCounts {
  const needsYou =
    asNonNegativeInt(raw?.needsYou) ?? items.filter((item) => item.bucket === 'needs_you').length;
  const inProgress =
    asNonNegativeInt(raw?.inProgress) ??
    items.filter((item) => item.bucket === 'in_progress').length;
  const recentlyDone =
    asNonNegativeInt(raw?.recentlyDone) ?? items.filter((item) => item.bucket === 'done').length;
  const failed =
    asNonNegativeInt(raw?.failed) ??
    items.filter((item) => workItemStatus(item) === 'failed').length;
  const returned = asNonNegativeInt(raw?.returned) ?? items.length;
  const rawOmitted = asNonNegativeInt(raw?.omitted);
  const total =
    asNonNegativeInt(raw?.total) ??
    Math.max(items.length, needsYou + inProgress + recentlyDone, returned + (rawOmitted ?? 0));
  return {
    total,
    needsYou,
    failed,
    inProgress,
    recentlyDone,
    omitted: rawOmitted ?? Math.max(0, total - returned),
  };
}

function parseChoiceCounts(
  raw: Record<string, unknown> | null,
  items: readonly RuntimeSnapshotChoice[],
): RuntimeSnapshotChoiceCounts {
  const returned = asNonNegativeInt(raw?.returned) ?? items.length;
  const rawOmitted = asNonNegativeInt(raw?.omitted);
  const total =
    asNonNegativeInt(raw?.total) ?? Math.max(items.length, returned + (rawOmitted ?? 0));
  return {
    total,
    omitted: rawOmitted ?? Math.max(0, total - returned),
  };
}

function parseTaskSectionCounts(
  raw: Record<string, unknown> | null,
  items: readonly RuntimeSnapshotTask[],
): RuntimeSnapshotTaskSectionCounts {
  const returned = asNonNegativeInt(raw?.returned) ?? items.length;
  const rawOmitted = asNonNegativeInt(raw?.omitted);
  const failed = asNonNegativeInt(raw?.failed) ?? items.filter((item) => item.errored).length;
  const active = asNonNegativeInt(raw?.active) ?? 0;
  const investigating = asNonNegativeInt(raw?.investigating) ?? 0;
  const recentlyDelivered = asNonNegativeInt(raw?.recentlyDelivered) ?? 0;
  const total =
    asNonNegativeInt(raw?.total) ??
    Math.max(
      items.length,
      active,
      investigating,
      failed,
      recentlyDelivered,
      returned + (rawOmitted ?? 0),
    );
  return {
    total,
    failed,
    omitted: rawOmitted ?? Math.max(0, total - returned),
  };
}

function parseTodoCounts(
  raw: Record<string, unknown> | null,
  items: readonly RuntimeSnapshotTodo[],
): RuntimeSnapshotTodoCounts {
  const inProgress =
    asNonNegativeInt(raw?.inProgress) ??
    items.filter((item) => item.status === 'in_progress').length;
  const pending =
    asNonNegativeInt(raw?.pending) ?? items.filter((item) => item.status === 'pending').length;
  const completed =
    asNonNegativeInt(raw?.completed) ?? items.filter((item) => item.status === 'completed').length;
  const returned = asNonNegativeInt(raw?.returned) ?? items.length;
  const rawOmitted = asNonNegativeInt(raw?.omitted);
  const unfinished = inProgress + pending;
  const total =
    asNonNegativeInt(raw?.total) ??
    Math.max(items.length, completed + unfinished, returned + (rawOmitted ?? 0));
  return {
    total,
    completed,
    inProgress,
    pending,
    omitted: rawOmitted ?? Math.max(0, unfinished - returned),
  };
}

function hasCountsShape(rec: Record<string, unknown>): boolean {
  return (
    asRecord(rec.workItems) !== null ||
    asRecord(rec.openChoices) !== null ||
    asRecord(rec.schedules) !== null ||
    asRecord(rec.discovery) !== null ||
    typeof rec.hasActiveGoal === 'boolean' ||
    asRecord(rec.todos) !== null
  );
}

export function isCountsEmpty(counts: RuntimeSnapshotCounts): boolean {
  return (
    counts.workItems.total === 0 &&
    counts.workItems.needsYou === 0 &&
    counts.workItems.inProgress === 0 &&
    counts.workItems.recentlyDone === 0 &&
    counts.openChoices.total === 0 &&
    counts.schedules.total === 0 &&
    counts.discovery.total === 0 &&
    !counts.hasActiveGoal &&
    counts.todos.inProgress + counts.todos.pending === 0
  );
}

export function parseRuntimeSnapshotCounts(value: unknown): RuntimeSnapshotCounts | null {
  const raw = unwrapPayload(value);
  if (!raw) return null;
  const nested = asRecord(raw.counts);
  const countsRec = nested && hasCountsShape(nested) ? nested : hasCountsShape(raw) ? raw : null;
  if (!countsRec) return null;
  return {
    workItems: parseWorkCounts(asRecord(countsRec.workItems), []),
    openChoices: parseChoiceCounts(asRecord(countsRec.openChoices), []),
    schedules: parseTaskSectionCounts(asRecord(countsRec.schedules), []),
    discovery: parseTaskSectionCounts(asRecord(countsRec.discovery), []),
    hasActiveGoal: countsRec.hasActiveGoal === true,
    goalOmitted: countsRec.goalOmitted === true,
    todos: parseTodoCounts(asRecord(countsRec.todos), []),
  };
}

export function parseRuntimeSnapshotResult(value: unknown): RuntimeSnapshotData | null {
  const raw = unwrapPayload(value);
  if (!raw) return null;
  const countsRec = asRecord(raw.counts);
  const hasKnownShape =
    (countsRec !== null && hasCountsShape(countsRec)) ||
    Array.isArray(raw.workItems) ||
    Array.isArray(raw.openChoices) ||
    Array.isArray(raw.schedules) ||
    Array.isArray(raw.discovery) ||
    Array.isArray(raw.todos) ||
    asRecord(raw.goal) !== null ||
    typeof raw.isEmpty === 'boolean';
  if (!hasKnownShape) return null;

  const workItems = Array.isArray(raw.workItems)
    ? raw.workItems
        .map((item, idx) => parseWorkItem(item, idx))
        .filter((item): item is RuntimeSnapshotWorkItem => item !== null)
    : [];
  const openChoices = Array.isArray(raw.openChoices)
    ? raw.openChoices
        .map((item, idx) => parseChoice(item, idx))
        .filter((item): item is RuntimeSnapshotChoice => item !== null)
    : [];
  const schedules = Array.isArray(raw.schedules)
    ? raw.schedules
        .map((item, idx) => parseTask(item, idx))
        .filter((item): item is RuntimeSnapshotTask => item !== null)
    : [];
  const discovery = Array.isArray(raw.discovery)
    ? raw.discovery
        .map((item, idx) => parseTask(item, idx))
        .filter((item): item is RuntimeSnapshotTask => item !== null)
    : [];
  const goal = parseGoal(raw.goal);
  const todos = Array.isArray(raw.todos)
    ? raw.todos
        .map((item, idx) => parseTodo(item, idx))
        .filter((item): item is RuntimeSnapshotTodo => item !== null)
    : [];

  const counts: RuntimeSnapshotCounts = {
    workItems: parseWorkCounts(asRecord(countsRec?.workItems), workItems),
    openChoices: parseChoiceCounts(asRecord(countsRec?.openChoices), openChoices),
    schedules: parseTaskSectionCounts(asRecord(countsRec?.schedules), schedules),
    discovery: parseTaskSectionCounts(asRecord(countsRec?.discovery), discovery),
    hasActiveGoal:
      typeof countsRec?.hasActiveGoal === 'boolean' ? countsRec.hasActiveGoal : goal !== null,
    goalOmitted: countsRec?.goalOmitted === true,
    todos: parseTodoCounts(asRecord(countsRec?.todos), todos),
  };

  const budgetTruncated = raw.budgetTruncated === true;
  const anyOmitted =
    counts.workItems.omitted > 0 ||
    counts.openChoices.omitted > 0 ||
    counts.schedules.omitted > 0 ||
    counts.discovery.omitted > 0 ||
    counts.goalOmitted ||
    counts.todos.omitted > 0;
  const truncated = raw.truncated === true || budgetTruncated || anyOmitted;
  const isEmpty = typeof raw.isEmpty === 'boolean' ? raw.isEmpty : isCountsEmpty(counts);

  return {
    isEmpty,
    truncated,
    budgetTruncated,
    counts,
    workItems,
    openChoices,
    schedules,
    discovery,
    goal,
    todos,
  };
}

export function extractRuntimeSnapshotError(value: unknown): string | null {
  if (typeof value === 'string') return asNonEmptyString(value) ?? null;
  const rec = asRecord(value);
  if (!rec) return null;
  if (rec.kind === 'failed') return asNonEmptyString(rec.message) ?? null;
  if (rec.kind === 'failure') return asNonEmptyString(rec.diagnostic) ?? null;
  if (rec.kind === 'text') return asNonEmptyString(rec.text) ?? null;
  const receipt = asRecord(rec.receipt);
  const outcome = receipt?.kind === 'recorded' ? asRecord(receipt.outcome) : null;
  const returned = outcome?.kind === 'returned' ? asRecord(outcome.result) : null;
  if (returned?.kind === 'failure') return asNonEmptyString(returned.diagnostic) ?? null;
  return (
    asNonEmptyString(rec.diagnostic) ??
    asNonEmptyString(rec.error) ??
    asNonEmptyString(rec.message) ??
    null
  );
}

export function workItemStatus(item: RuntimeSnapshotWorkItem): RuntimeSnapshotWorkStatus {
  if (item.bucket === 'done') return 'done';
  if (item.bucket === 'in_progress') return 'in_progress';
  if (item.statusOverride === 'proposed') return 'proposed';
  if (
    item.statusOverride === 'blocked' ||
    item.openChoiceIds.length > 0 ||
    item.members.some((m) => m.waiting)
  ) {
    return 'blocked';
  }
  if (item.members.some((m) => m.failed)) return 'failed';
  return 'needs_you';
}

export function taskItemStatus(task: RuntimeSnapshotTask): RuntimeSnapshotTaskStatus {
  if (task.activePhase === 'investigating') return 'investigating';
  if (task.activePhase === 'delivering') return 'delivering';
  if (task.activePhase === 'stopping') return 'stopping';
  if (task.pendingFire) return 'pending';
  if (task.errored || task.lastOutcome === 'failed' || task.lastOutcome === 'blocked') {
    return 'failed';
  }
  if (task.recentlyDelivered) return 'recently_delivered';
  if (task.status === 'paused') return 'paused';
  return 'active';
}

export function primaryWorkDetail(item: RuntimeSnapshotWorkItem): string | null {
  for (const member of item.members) {
    if (member.detail) return member.detail;
  }
  return null;
}

export function formatCompactNumber(
  value: number,
  rounding: 'nearest' | 'floor' = 'nearest',
): string {
  if (!Number.isFinite(value)) return '0';
  const formatScaled = (scaled: number, intThreshold: number, suffix: string) => {
    if (rounding === 'floor') {
      const num = scaled >= intThreshold ? Math.floor(scaled) : Math.floor(scaled * 10) / 10;
      return `${num}${suffix}`;
    }
    const num = scaled >= intThreshold ? Math.round(scaled) : Number(scaled.toFixed(1));
    return `${num}${suffix}`;
  };
  if (value >= 1_000_000) return formatScaled(value / 1_000_000, 10, 'M');
  if (value >= 1_000) return formatScaled(value / 1_000, 100, 'k');
  return String(rounding === 'floor' ? Math.floor(value) : Math.round(value));
}

export function formatRuntimeSnapshotHeaderSummary(
  counts: RuntimeSnapshotCounts,
  labels: RuntimeSnapshotSummaryLabels,
): string {
  if (isCountsEmpty(counts)) return labels.empty;
  const parts: string[] = [];
  const { workItems, openChoices, schedules, discovery, hasActiveGoal, todos } = counts;
  if (workItems.needsYou > 0) parts.push(labels.needsYou(workItems.needsYou));
  if (workItems.inProgress > 0) parts.push(labels.inProgress(workItems.inProgress));
  if (workItems.recentlyDone > 0) parts.push(labels.done(workItems.recentlyDone));
  if (
    workItems.total > 0 &&
    workItems.needsYou === 0 &&
    workItems.inProgress === 0 &&
    workItems.recentlyDone === 0
  ) {
    parts.push(labels.tasks(workItems.total));
  }
  if (openChoices.total > 0) parts.push(labels.choices(openChoices.total));
  if (schedules.total > 0) parts.push(labels.automations(schedules.total));
  if (discovery.total > 0) parts.push(labels.discovery(discovery.total));
  if (hasActiveGoal) parts.push(labels.activeGoal);
  const unfinishedTodos = todos.inProgress + todos.pending;
  if (unfinishedTodos > 0) parts.push(labels.todos(unfinishedTodos));
  return parts.length > 0 ? parts.join(' · ') : labels.empty;
}

export function workStatusBadge(
  status: RuntimeSnapshotWorkStatus,
  labels: RuntimeSnapshotSectionLabels,
): RuntimeSnapshotStatusBadge {
  switch (status) {
    case 'blocked':
      return { text: labels.statusBlocked, tone: 'warning', emphasized: true };
    case 'failed':
      return { text: labels.statusFailed, tone: 'danger', emphasized: true };
    case 'proposed':
      return { text: labels.statusProposed, tone: 'accent', emphasized: true };
    case 'needs_you':
      return { text: labels.statusNeedsYou, tone: 'warning', emphasized: true };
    case 'in_progress':
      return { text: labels.statusInProgress, tone: 'accent', emphasized: false };
    case 'done':
      return { text: labels.statusDone, tone: 'muted', emphasized: false };
  }
}

export type RuntimeSnapshotTaskKind = 'schedules' | 'discovery';

export function taskStatusBadge(
  status: RuntimeSnapshotTaskStatus,
  labels: RuntimeSnapshotSectionLabels,
  kind: RuntimeSnapshotTaskKind = 'schedules',
): RuntimeSnapshotStatusBadge {
  switch (status) {
    case 'failed':
      return { text: labels.statusFailed, tone: 'danger', emphasized: true };
    case 'investigating':
      return { text: labels.statusInvestigating, tone: 'accent', emphasized: true };
    case 'delivering':
      return { text: labels.statusDelivering, tone: 'accent', emphasized: true };
    case 'stopping':
      return { text: labels.statusStopping, tone: 'warning', emphasized: false };
    case 'pending':
      return { text: labels.statusPendingRun, tone: 'warning', emphasized: false };
    case 'recently_delivered':
      return {
        text: kind === 'discovery' ? labels.statusRecentlyChecked : labels.statusRecentlyDelivered,
        tone: 'secondary',
        emphasized: false,
      };
    case 'paused':
      return { text: labels.statusPaused, tone: 'muted', emphasized: false };
    case 'active':
      return { text: labels.statusActive, tone: 'muted', emphasized: false };
  }
}

function isUnconfirmedBudgetLimit(
  goal: Pick<RuntimeSnapshotGoal, 'status' | 'usageIncomplete' | 'consumedTokens' | 'tokenBudget'>,
): boolean {
  return (
    goal.status === 'budget_limited' &&
    goal.usageIncomplete &&
    (goal.tokenBudget === undefined || goal.consumedTokens < goal.tokenBudget)
  );
}

export function goalStatusBadge(
  goal: Pick<RuntimeSnapshotGoal, 'status' | 'usageIncomplete' | 'consumedTokens' | 'tokenBudget'>,
  labels: RuntimeSnapshotSectionLabels,
): RuntimeSnapshotStatusBadge {
  switch (goal.status) {
    case 'blocked':
      return { text: labels.goalBlocked, tone: 'warning', emphasized: true };
    case 'budget_limited':
      return {
        text: isUnconfirmedBudgetLimit(goal) ? labels.usageIncomplete : labels.goalBudgetReached,
        tone: 'warning',
        emphasized: true,
      };
    case 'active':
      return { text: labels.goalActive, tone: 'accent', emphasized: true };
    case 'armed':
      return { text: labels.goalArmed, tone: 'muted', emphasized: false };
    case 'paused':
      return { text: labels.goalPaused, tone: 'muted', emphasized: false };
    case 'achieved':
      return { text: labels.goalAchieved, tone: 'secondary', emphasized: false };
    case 'cancelled':
      return { text: labels.goalCancelled, tone: 'muted', emphasized: false };
  }
}

export function formatGoalMeta(
  goal: RuntimeSnapshotGoal,
  labels: RuntimeSnapshotSectionLabels,
): string {
  const parts: string[] = [];
  if (goal.iterations > 0) parts.push(labels.iterations(goal.iterations));
  const usedPrefix = goal.usageIncomplete ? '≥' : '';
  const usedText = `${usedPrefix}${formatCompactNumber(goal.consumedTokens, goal.usageIncomplete ? 'floor' : 'nearest')}`;
  if (goal.tokenBudget !== undefined) {
    parts.push(labels.tokensUsed(usedText, formatCompactNumber(goal.tokenBudget)));
  } else if (goal.consumedTokens > 0 || goal.usageIncomplete) {
    parts.push(labels.tokensConsumed(usedText));
  }
  if (goal.usageIncomplete && !isUnconfirmedBudgetLimit(goal)) parts.push(labels.usageIncomplete);
  if (goal.elapsedSeconds > 0 && labels.formatDuration) {
    parts.push(labels.formatDuration(goal.elapsedSeconds * 1000));
  }
  return parts.join(' · ');
}

export function formatEmptySnapshotText(
  completedTodos: number,
  labels: Pick<RuntimeSnapshotSectionLabels, 'empty' | 'completedTodos'>,
): string {
  return completedTodos > 0
    ? `${labels.empty} · ${labels.completedTodos(completedTodos)}`
    : labels.empty;
}

export function formatRuntimeSnapshotSections(
  snapshot: RuntimeSnapshotData,
  labels: RuntimeSnapshotSectionLabels,
): RuntimeSnapshotTextSection[] {
  if (snapshot.isEmpty) {
    return [
      {
        label: labels.sectionTasks,
        text: formatEmptySnapshotText(snapshot.counts.todos.completed, labels),
      },
    ];
  }

  const sections: RuntimeSnapshotTextSection[] = [];

  if (snapshot.workItems.length > 0 || snapshot.counts.workItems.omitted > 0) {
    const lines = snapshot.workItems.map((item) => {
      const status = workStatusBadge(workItemStatus(item), labels).text;
      const detail = primaryWorkDetail(item);
      return detail ? `[${status}] ${item.title}: ${detail}` : `[${status}] ${item.title}`;
    });
    if (snapshot.counts.workItems.omitted > 0) {
      lines.push(labels.omitted(snapshot.counts.workItems.omitted));
    }
    sections.push({
      label: labels.sectionTasks,
      text: lines.join('\n'),
      ...(snapshot.counts.workItems.failed > 0
        ? { tone: 'error' as const }
        : snapshot.counts.workItems.needsYou > 0
          ? { tone: 'warning' as const }
          : {}),
    });
  }

  if (snapshot.openChoices.length > 0 || snapshot.counts.openChoices.omitted > 0) {
    const lines = snapshot.openChoices.map((choice) => {
      const meta = [
        choice.optionCount > 0 ? labels.options(choice.optionCount) : '',
        choice.mode === 'multi' ? labels.multiSelect : '',
      ]
        .filter(Boolean)
        .join(' · ');
      return meta ? `${choice.prompt} (${meta})` : choice.prompt;
    });
    if (snapshot.counts.openChoices.omitted > 0) {
      lines.push(labels.omitted(snapshot.counts.openChoices.omitted));
    }
    sections.push({ label: labels.sectionChoices, text: lines.join('\n') });
  }

  const pushTaskSection = (
    label: string,
    kind: RuntimeSnapshotTaskKind,
    items: readonly RuntimeSnapshotTask[],
    counts: RuntimeSnapshotTaskSectionCounts,
  ) => {
    if (items.length === 0 && counts.omitted === 0) return;
    const lines = items.map((task) => {
      const status = taskStatusBadge(taskItemStatus(task), labels, kind).text;
      return task.lastError
        ? `[${status}] ${task.title}: ${task.lastError}`
        : `[${status}] ${task.title}`;
    });
    if (counts.omitted > 0) lines.push(labels.omitted(counts.omitted));
    sections.push({
      label,
      text: lines.join('\n'),
      ...(counts.failed > 0 ? { tone: 'error' as const } : {}),
    });
  };

  pushTaskSection(
    labels.sectionAutomations,
    'schedules',
    snapshot.schedules,
    snapshot.counts.schedules,
  );
  pushTaskSection(
    labels.sectionDiscovery,
    'discovery',
    snapshot.discovery,
    snapshot.counts.discovery,
  );

  if (snapshot.goal) {
    const status = goalStatusBadge(snapshot.goal, labels).text;
    const meta = formatGoalMeta(snapshot.goal, labels);
    const lines = [`[${status}] ${snapshot.goal.objective}`];
    if (meta) lines.push(meta);
    if (snapshot.goal.note) lines.push(snapshot.goal.note);
    sections.push({
      label: labels.sectionGoal,
      text: lines.join('\n'),
      ...(snapshot.goal.status === 'blocked' || snapshot.goal.status === 'budget_limited'
        ? { tone: 'warning' as const }
        : {}),
    });
  } else if (snapshot.counts.hasActiveGoal && snapshot.counts.goalOmitted) {
    sections.push({ label: labels.sectionGoal, text: labels.goalOmitted });
  }

  if (snapshot.todos.length > 0 || snapshot.counts.todos.omitted > 0) {
    const lines = snapshot.todos.map((todo) => {
      const marker = todo.status === 'in_progress' ? '●' : '○';
      return `${marker} ${todo.content}`;
    });
    if (snapshot.counts.todos.omitted > 0) {
      lines.push(labels.omitted(snapshot.counts.todos.omitted));
    }
    sections.push({ label: labels.sectionTodos, text: lines.join('\n') });
  }

  if (snapshot.truncated) {
    sections.push({
      label: labels.sectionNote,
      text: snapshot.budgetTruncated ? labels.budgetTruncatedNote : labels.truncatedNote,
    });
  }

  return sections;
}
