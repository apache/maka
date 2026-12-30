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

import {
  createDelayedLoadingController,
  type ButtonEmphasis,
  type ButtonSize,
  type ButtonTone,
  type CalloutTone,
  type DelayedLoadingTimerHandle,
} from '../components/recipes.ts';
import { STATUS_DOT_RADIUS, STATUS_DOT_SIZE, type StatusDotTone } from '../tokens/index.ts';

/** Standard action item rendered inside a Task Pattern action bar. */
export type TaskAction = {
  readonly id?: string;
  readonly label: string;
  readonly onPress: () => void;
  readonly emphasis?: ButtonEmphasis;
  readonly tone?: ButtonTone;
  readonly size?: ButtonSize;
  readonly icon?: string;
  readonly trailingIcon?: string;
  readonly disabled?: boolean;
  readonly loading?: boolean;
  readonly autoFocus?: boolean;
  readonly tooltip?: string;
  readonly testID?: string;
  readonly accessibilityLabel?: string;
};

/**
 * Policy when a Task Pattern container encounters more than one `emphasis="primary"` action.
 * - `'demote'` (default): guarantees at most one primary button renders by demoting extras to
 *   `emphasis="default"` and reporting a structured `SinglePrimaryCtaViolation`.
 * - `'throw'`: throws `SinglePrimaryCtaError` immediately (recommended in tests & dev harnesses).
 */
export type SinglePrimaryCtaPolicy = 'demote' | 'throw';

export type SinglePrimaryCtaViolation = {
  readonly pattern: string;
  readonly primaryCount: number;
  readonly primaryLabels: readonly string[];
  readonly duplicateLabel: string;
  readonly message: string;
};

export class SinglePrimaryCtaError extends Error {
  readonly violation: SinglePrimaryCtaViolation;

  constructor(violation: SinglePrimaryCtaViolation) {
    super(violation.message);
    this.name = 'SinglePrimaryCtaError';
    this.violation = violation;
  }
}

export type SinglePrimaryValidationResult = {
  readonly ok: boolean;
  readonly primaryCount: number;
  readonly primaryLabels: readonly string[];
  readonly violation: SinglePrimaryCtaViolation | null;
};

/** Validates that a Task Pattern action list contains at most one `emphasis="primary"` CTA. */
export function validateSinglePrimaryActions(
  actions: readonly Pick<TaskAction, 'label' | 'emphasis'>[],
  pattern: string,
): SinglePrimaryValidationResult {
  const primaryLabels: string[] = [];
  for (const action of actions) {
    if (action.emphasis === 'primary') {
      primaryLabels.push(action.label);
    }
  }
  if (primaryLabels.length <= 1) {
    return {
      ok: true,
      primaryCount: primaryLabels.length,
      primaryLabels,
      violation: null,
    };
  }
  const duplicateLabel = primaryLabels[1]!;
  const violation: SinglePrimaryCtaViolation = {
    pattern,
    primaryCount: primaryLabels.length,
    primaryLabels,
    duplicateLabel,
    message: `Single Primary CTA violation in ${pattern}: found ${primaryLabels.length} primary actions (${primaryLabels.map((l) => `"${l}"`).join(', ')}). A task container may contain at most one emphasis="primary" action.`,
  };
  return {
    ok: false,
    primaryCount: primaryLabels.length,
    primaryLabels,
    violation,
  };
}

/** Asserts the Single Primary CTA invariant and throws `SinglePrimaryCtaError` on violation. */
export function assertSinglePrimaryActions(
  actions: readonly Pick<TaskAction, 'label' | 'emphasis'>[],
  pattern: string,
): void {
  const result = validateSinglePrimaryActions(actions, pattern);
  if (!result.ok && result.violation) {
    throw new SinglePrimaryCtaError(result.violation);
  }
}

export type ResolvePatternActionsOptions = {
  readonly pattern: string;
  readonly policy?: SinglePrimaryCtaPolicy;
  readonly onViolation?: (violation: SinglePrimaryCtaViolation) => void;
  /** True when another region inside the same Task Pattern scope already owns the primary slot. */
  readonly hasExistingPrimary?: boolean;
  readonly existingPrimaryLabel?: string;
};

/**
 * Enforces the Single Primary CTA invariant for an action array inside a Task Pattern container.
 * Never mutates the caller's input objects.
 */
export function resolvePatternActions(
  actions: readonly TaskAction[],
  options: ResolvePatternActionsOptions,
): readonly TaskAction[] {
  const policy = options.policy ?? 'demote';
  const primaryLabels: string[] = [];
  if (options.hasExistingPrimary) {
    primaryLabels.push(options.existingPrimaryLabel ?? '<primary>');
  }

  const resolved: TaskAction[] = [];
  for (const action of actions) {
    if (action.emphasis === 'primary') {
      primaryLabels.push(action.label);
      if (primaryLabels.length > 1) {
        const violation: SinglePrimaryCtaViolation = {
          pattern: options.pattern,
          primaryCount: primaryLabels.length,
          primaryLabels: [...primaryLabels],
          duplicateLabel: action.label,
          message: `Single Primary CTA violation in ${options.pattern}: found ${primaryLabels.length} primary actions (${primaryLabels.map((l) => `"${l}"`).join(', ')}). A task container may contain at most one emphasis="primary" action.`,
        };
        options.onViolation?.(violation);
        if (policy === 'throw') {
          throw new SinglePrimaryCtaError(violation);
        }
        resolved.push({ ...action, emphasis: 'default' });
        continue;
      }
    }
    resolved.push(action);
  }

  return resolved;
}

export type PrimaryCtaSlotClaim = {
  readonly allowed: boolean;
  readonly effectiveEmphasis: ButtonEmphasis;
  readonly violation: SinglePrimaryCtaViolation | null;
  readonly release: () => void;
};

export type PrimaryCtaTracker = {
  readonly pattern: string;
  readonly policy: SinglePrimaryCtaPolicy;
  readonly claim: (
    slotId: string,
    label: string,
    emphasis: ButtonEmphasis,
    policyOverride?: SinglePrimaryCtaPolicy,
  ) => PrimaryCtaSlotClaim;
  readonly reportViolation: (
    violation: SinglePrimaryCtaViolation,
    policyOverride?: SinglePrimaryCtaPolicy,
  ) => void;
  readonly release: (slotId: string) => void;
  readonly owner: () => { readonly slotId: string; readonly label: string } | null;
  readonly violations: () => readonly SinglePrimaryCtaViolation[];
};

/**
 * Container-scoped Single Primary CTA tracker shared across multiple action regions inside one
 * Task Pattern (e.g. header action bar + footer action bar).
 */
export function createPrimaryCtaTracker(options: {
  readonly pattern: string;
  readonly policy?: SinglePrimaryCtaPolicy;
  readonly onViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly onOwnerChange?: () => void;
}): PrimaryCtaTracker {
  const policy = options.policy ?? 'demote';
  let ownerSlot: { readonly slotId: string; readonly label: string } | null = null;
  const recordedViolations: SinglePrimaryCtaViolation[] = [];

  const release = (slotId: string) => {
    if (ownerSlot?.slotId === slotId) {
      ownerSlot = null;
      options.onOwnerChange?.();
    }
  };

  const reportViolation = (
    violation: SinglePrimaryCtaViolation,
    policyOverride?: SinglePrimaryCtaPolicy,
  ) => {
    const effectivePolicy = policyOverride ?? policy;
    recordedViolations.push(violation);
    options.onViolation?.(violation);
    if (effectivePolicy === 'throw') {
      throw new SinglePrimaryCtaError(violation);
    }
  };

  const claim = (
    slotId: string,
    label: string,
    emphasis: ButtonEmphasis,
    policyOverride?: SinglePrimaryCtaPolicy,
  ): PrimaryCtaSlotClaim => {
    if (emphasis !== 'primary') {
      release(slotId);
      return {
        allowed: true,
        effectiveEmphasis: emphasis,
        violation: null,
        release: () => release(slotId),
      };
    }

    if (ownerSlot === null || ownerSlot.slotId === slotId) {
      ownerSlot = { slotId, label };
      return {
        allowed: true,
        effectiveEmphasis: 'primary',
        violation: null,
        release: () => release(slotId),
      };
    }

    const primaryLabels = [ownerSlot.label, label];
    const violation: SinglePrimaryCtaViolation = {
      pattern: options.pattern,
      primaryCount: 2,
      primaryLabels,
      duplicateLabel: label,
      message: `Single Primary CTA violation in ${options.pattern}: primary slot already owned by "${ownerSlot.label}", cannot also promote "${label}" to emphasis="primary".`,
    };
    reportViolation(violation, policyOverride);
    return {
      allowed: false,
      effectiveEmphasis: 'default',
      violation,
      release: () => release(slotId),
    };
  };

  return {
    pattern: options.pattern,
    policy,
    claim,
    reportViolation,
    release,
    owner: () => ownerSlot,
    violations: () => recordedViolations,
  };
}

function formatError(reason: unknown, fallback: string): string {
  if (reason instanceof Error && reason.message.trim()) return reason.message.trim();
  if (typeof reason === 'string' && reason.trim()) return reason.trim();
  return fallback;
}

function defaultEquals<T>(a: T, b: T): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
  try {
    return JSON.stringify(a) === JSON.stringify(b);
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// 1. SettingsPattern state controller (instant apply vs draft + leave + rollback)
// ---------------------------------------------------------------------------

export type SettingsMode = 'instant' | 'draft';

export type SettingsSnapshot<T> = {
  readonly mode: SettingsMode;
  readonly committed: T;
  readonly value: T;
  readonly dirty: boolean;
  readonly saving: boolean;
  readonly error: string | null;
  readonly rolledBack: boolean;
  readonly leavePromptOpen: boolean;
};

export type SettingsControllerOptions<T> = {
  readonly mode: SettingsMode;
  readonly initialValue: T;
  readonly onApply?: (next: T, previous: T) => void | Promise<void>;
  readonly onSave?: (draft: T, committed: T) => void | Promise<void>;
  readonly isEqual?: (a: T, b: T) => boolean;
  /** Roll draft back to last committed value automatically when `save()` fails (default `false`). */
  readonly rollbackOnSaveFailure?: boolean;
  readonly onChange?: (snapshot: SettingsSnapshot<T>) => void;
};

export type SettingsController<T> = {
  readonly snapshot: () => SettingsSnapshot<T>;
  readonly update: (next: T) => Promise<boolean>;
  readonly save: () => Promise<boolean>;
  readonly discard: () => void;
  readonly rollback: () => void;
  readonly dismissError: () => void;
  readonly syncCommitted: (next: T) => void;
  /** Returns true when navigation proceeded immediately, false when leave confirmation opened. */
  readonly requestLeave: (onProceed: () => void) => boolean;
  readonly confirmLeave: () => void;
  readonly saveAndLeave: () => Promise<boolean>;
  readonly cancelLeave: () => void;
};

/**
 * Pure Settings state machine supporting both `instant` apply (optimistic update with automatic
 * failure rollback) and `draft` editing (dirty bar, explicit save/discard, failure rollback,
 * and unsaved-leave confirmation).
 */
export function createSettingsController<T>(
  options: SettingsControllerOptions<T>,
): SettingsController<T> {
  const equals = options.isEqual ?? defaultEquals;
  let committed = options.initialValue;
  let current = options.initialValue;
  let saving = false;
  let saveInFlight = false;
  let error: string | null = null;
  let rolledBack = false;
  let leavePromptOpen = false;
  let pendingLeaveProceed: (() => void) | null = null;
  let generation = 0;
  let invalidatedGen = 0;
  let draftVersion = 0;
  // Serialized per-setting write queue for instant mode: at most one onApply/onSave
  // runs at a time while intermediate updates coalesce onto pendingInstantValue.
  let flushEpoch = 0;
  let instantInFlight = false;
  let hasPendingInstant = false;
  let pendingInstantValue = options.initialValue;
  let pendingInstantResolvers: Array<(ok: boolean) => void> = [];

  const isDirty = () => options.mode === 'draft' && !equals(current, committed);

  const snapshot = (): SettingsSnapshot<T> => ({
    mode: options.mode,
    committed,
    value: current,
    dirty: isDirty(),
    saving,
    error,
    rolledBack,
    leavePromptOpen,
  });

  const emit = () => options.onChange?.(snapshot());

  const invalidateInstantQueue = () => {
    invalidatedGen = ++generation;
    flushEpoch++;
    instantInFlight = false;
    hasPendingInstant = false;
    const queued = pendingInstantResolvers;
    pendingInstantResolvers = [];
    for (const resolve of queued) resolve(false);
  };

  const runInstantWrite = (
    target: T,
    resolvers: readonly ((ok: boolean) => void)[],
    epoch: number,
  ): void => {
    const previous = committed;
    const opGen = ++generation;
    const handler = options.onApply ?? options.onSave;

    const finishIteration = (ok: boolean, reason?: unknown) => {
      if (epoch !== flushEpoch || opGen <= invalidatedGen) {
        for (const resolve of resolvers) resolve(false);
        return;
      }

      if (ok) {
        committed = target;
        if (hasPendingInstant) {
          const nextTarget = pendingInstantValue;
          const nextResolvers = pendingInstantResolvers;
          hasPendingInstant = false;
          pendingInstantResolvers = [];
          emit();
          for (const resolve of resolvers) resolve(true);
          runInstantWrite(nextTarget, nextResolvers, epoch);
          return;
        }
        instantInFlight = false;
        current = committed;
        saving = false;
        error = null;
        rolledBack = false;
        emit();
        for (const resolve of resolvers) resolve(true);
        return;
      }

      // If a newer value was queued while this write failed, flush the newer user intent next
      // (against the still-unchanged committed value) instead of clobbering it.
      if (hasPendingInstant) {
        const nextTarget = pendingInstantValue;
        const nextResolvers = pendingInstantResolvers;
        hasPendingInstant = false;
        pendingInstantResolvers = [];
        for (const resolve of resolvers) resolve(false);
        runInstantWrite(nextTarget, nextResolvers, epoch);
        return;
      }

      instantInFlight = false;
      current = committed;
      saving = false;
      rolledBack = true;
      error = formatError(reason, 'Could not apply setting. Previous value restored.');
      emit();
      for (const resolve of resolvers) resolve(false);
    };

    let pendingPromise: Promise<void>;
    try {
      pendingPromise = Promise.resolve(handler?.(target, previous));
    } catch (reason) {
      finishIteration(false, reason);
      return;
    }
    pendingPromise.then(
      () => finishIteration(true),
      (reason) => finishIteration(false, reason),
    );
  };

  const update = (next: T): Promise<boolean> => {
    rolledBack = false;
    error = null;
    if (options.mode === 'draft') {
      draftVersion++;
      current = next;
      emit();
      return Promise.resolve(true);
    }

    draftVersion++;
    current = next;
    saving = true;

    if (instantInFlight) {
      if (hasPendingInstant) {
        const superseded = pendingInstantResolvers;
        pendingInstantResolvers = [];
        for (const resolve of superseded) resolve(false);
      }
      hasPendingInstant = true;
      pendingInstantValue = next;
      emit();
      return new Promise<boolean>((resolve) => {
        pendingInstantResolvers.push(resolve);
      });
    }

    instantInFlight = true;
    const myEpoch = flushEpoch;
    emit();
    return new Promise<boolean>((resolve) => {
      runInstantWrite(next, [resolve], myEpoch);
    });
  };

  const save = async (): Promise<boolean> => {
    if (options.mode !== 'draft') return true;
    if (saveInFlight) return false;
    if (!isDirty()) return true;
    const savedDraft = current;
    const savedDraftVersion = draftVersion;
    const previous = committed;
    const opGen = ++generation;
    saveInFlight = true;
    saving = true;
    error = null;
    rolledBack = false;
    emit();

    try {
      const handler = options.onSave ?? options.onApply;
      await handler?.(savedDraft, previous);
      if (opGen !== generation) return false;
      saveInFlight = false;
      saving = false;
      committed = savedDraft;
      if (draftVersion === savedDraftVersion) {
        current = savedDraft;
      }
      error = null;
      rolledBack = false;
      emit();
      return true;
    } catch (reason) {
      if (opGen !== generation) return false;
      saveInFlight = false;
      saving = false;
      error = formatError(reason, 'Could not save changes.');
      if (options.rollbackOnSaveFailure && draftVersion === savedDraftVersion) {
        current = previous;
        rolledBack = true;
      }
      emit();
      return false;
    }
  };

  const discard = () => {
    invalidateInstantQueue();
    draftVersion++;
    saveInFlight = false;
    current = committed;
    saving = false;
    error = null;
    rolledBack = true;
    leavePromptOpen = false;
    pendingLeaveProceed = null;
    emit();
  };

  const rollback = () => {
    invalidateInstantQueue();
    draftVersion++;
    saveInFlight = false;
    current = committed;
    saving = false;
    rolledBack = true;
    emit();
  };

  const dismissError = () => {
    if (error === null && !rolledBack) return;
    error = null;
    rolledBack = false;
    emit();
  };

  const syncCommitted = (next: T) => {
    if (options.mode === 'instant') {
      invalidateInstantQueue();
      draftVersion++;
      committed = next;
      current = next;
      saving = false;
      error = null;
      rolledBack = false;
      emit();
      return;
    }
    const wasDirty = isDirty();
    committed = next;
    if (!wasDirty && !saveInFlight) {
      draftVersion++;
      current = next;
    }
    emit();
  };

  const requestLeave = (onProceed: () => void): boolean => {
    if (!isDirty()) {
      onProceed();
      return true;
    }
    pendingLeaveProceed = onProceed;
    leavePromptOpen = true;
    emit();
    return false;
  };

  const confirmLeave = () => {
    const proceed = pendingLeaveProceed;
    invalidateInstantQueue();
    draftVersion++;
    saveInFlight = false;
    saving = false;
    current = committed;
    error = null;
    rolledBack = false;
    leavePromptOpen = false;
    pendingLeaveProceed = null;
    emit();
    proceed?.();
  };

  const saveAndLeave = async (): Promise<boolean> => {
    const ok = await save();
    if (!ok) return false;
    if (isDirty() || !leavePromptOpen) return false;
    const proceed = pendingLeaveProceed;
    leavePromptOpen = false;
    pendingLeaveProceed = null;
    emit();
    proceed?.();
    return true;
  };

  const cancelLeave = () => {
    if (saving || saveInFlight) return;
    leavePromptOpen = false;
    pendingLeaveProceed = null;
    emit();
  };

  return {
    snapshot,
    update,
    save,
    discard,
    rollback,
    dismissError,
    syncCommitted,
    requestLeave,
    confirmLeave,
    saveAndLeave,
    cancelLeave,
  };
}

// ---------------------------------------------------------------------------
// 2. ChoiceApprovalPattern pure selection & keyboard navigation helpers
// ---------------------------------------------------------------------------

export type ChoiceSelectionMode = 'single' | 'multiple';

export type ChoiceOptionItem = {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
  readonly detail?: string;
  readonly badge?: string;
  readonly icon?: string;
  readonly disabled?: boolean;
};

/** Computes the next selected IDs after activating `optionId`. */
export function toggleChoiceSelection(
  current: readonly string[],
  optionId: string,
  mode: ChoiceSelectionMode,
): readonly string[] {
  if (mode === 'single') {
    return current.length === 1 && current[0] === optionId ? current : [optionId];
  }
  return current.includes(optionId)
    ? current.filter((id) => id !== optionId)
    : [...current, optionId];
}

/** Resolves keyboard focus movement across choice options, skipping disabled entries. */
export function resolveNextChoiceIndex(
  options: readonly Pick<ChoiceOptionItem, 'disabled'>[],
  currentIndex: number,
  key: string,
): number {
  const count = options.length;
  if (count === 0) return -1;

  const firstEnabled = () => options.findIndex((opt) => !opt.disabled);
  const lastEnabled = () => {
    for (let i = count - 1; i >= 0; i--) {
      if (!options[i]?.disabled) return i;
    }
    return -1;
  };

  if (key === 'Home') return firstEnabled();
  if (key === 'End') return lastEnabled();

  const step =
    key === 'ArrowDown' || key === 'ArrowRight'
      ? 1
      : key === 'ArrowUp' || key === 'ArrowLeft'
        ? -1
        : 0;
  if (step === 0) return currentIndex;

  if (currentIndex < 0 || currentIndex >= count) {
    return step > 0 ? firstEnabled() : lastEnabled();
  }

  let index = currentIndex;
  for (let tried = 0; tried < count; tried++) {
    index = (index + step + count) % count;
    if (!options[index]?.disabled) return index;
  }
  return currentIndex;
}

// ---------------------------------------------------------------------------
// 3. AsyncActionPattern state controller (300ms delay / 500ms min-hold / retry)
// ---------------------------------------------------------------------------

export type AsyncActionStatus = 'idle' | 'running' | 'succeeded' | 'failed';

export type AsyncActionSnapshot<TResult = unknown> = {
  readonly status: AsyncActionStatus;
  readonly loading: boolean;
  readonly spinnerVisible: boolean;
  readonly progress: number | null;
  readonly statusMessage: string | null;
  readonly error: string | null;
  readonly result: TResult | undefined;
  readonly attempt: number;
};

export type AsyncActionProgressReporter = {
  readonly setProgress: (value: number | null, message?: string) => void;
  readonly setMessage: (message: string | null) => void;
};

export type AsyncActionControllerOptions<TResult = unknown> = {
  readonly action: (reporter: AsyncActionProgressReporter) => Promise<TResult> | TResult;
  /** Disable internal delayed spinner timers when delegating spinner timing to Layer 3 `Button`. */
  readonly trackSpinner?: boolean;
  readonly delayMs?: number;
  readonly minHoldMs?: number;
  readonly now?: () => number;
  readonly schedule?: (fn: () => void, ms: number) => DelayedLoadingTimerHandle;
  readonly cancel?: (handle: DelayedLoadingTimerHandle) => void;
  readonly onChange?: (snapshot: AsyncActionSnapshot<TResult>) => void;
};

export type AsyncActionController<TResult = unknown> = {
  readonly snapshot: () => AsyncActionSnapshot<TResult>;
  readonly run: () => Promise<boolean>;
  readonly retry: () => Promise<boolean>;
  readonly dismissError: () => void;
  readonly reset: () => void;
  readonly dispose: () => void;
};

export function clampProgress(value: number | null | undefined): number | null {
  if (value === null || value === undefined || !Number.isFinite(value)) return null;
  return Math.max(0, Math.min(1, value));
}

/**
 * Pure async-action controller combining 300ms delayed / 500ms minimum-hold loading visibility,
 * determinate/indeterminate progress reporting, stale-run protection, and in-place error recovery.
 */
export function createAsyncActionController<TResult = unknown>(
  options: AsyncActionControllerOptions<TResult>,
): AsyncActionController<TResult> {
  let status: AsyncActionStatus = 'idle';
  let spinnerVisible = false;
  let progress: number | null = null;
  let statusMessage: string | null = null;
  let error: string | null = null;
  let result: TResult | undefined = undefined;
  let attempt = 0;
  let runToken = 0;

  const snapshot = (): AsyncActionSnapshot<TResult> => ({
    status,
    loading: status === 'running',
    spinnerVisible,
    progress,
    statusMessage,
    error,
    result,
    attempt,
  });

  const emit = () => options.onChange?.(snapshot());

  const delayed =
    options.trackSpinner === false
      ? null
      : createDelayedLoadingController({
          delay: options.delayMs ?? 300,
          minHold: options.minHoldMs ?? 500,
          now: options.now,
          schedule: options.schedule,
          cancel: options.cancel,
          onChange: (visible) => {
            spinnerVisible = visible;
            emit();
          },
        });

  const run = async (): Promise<boolean> => {
    if (status === 'running') return false;
    const token = ++runToken;
    attempt++;
    status = 'running';
    error = null;
    progress = null;
    statusMessage = null;
    delayed?.setLoading(true);
    emit();

    const reporter: AsyncActionProgressReporter = {
      setProgress: (value, message) => {
        if (token !== runToken || status !== 'running') return;
        progress = clampProgress(value);
        if (message !== undefined) statusMessage = message;
        emit();
      },
      setMessage: (message) => {
        if (token !== runToken || status !== 'running') return;
        statusMessage = message;
        emit();
      },
    };

    try {
      const value = await options.action(reporter);
      if (token !== runToken) return false;
      status = 'succeeded';
      result = value;
      error = null;
      if (progress !== null) progress = 1;
      delayed?.setLoading(false);
      emit();
      return true;
    } catch (reason) {
      if (token !== runToken) return false;
      status = 'failed';
      error = formatError(reason, 'Action failed. Try again.');
      delayed?.setLoading(false);
      emit();
      return false;
    }
  };

  const retry = () => run();

  const dismissError = () => {
    if (status !== 'failed' && error === null) return;
    error = null;
    progress = null;
    statusMessage = null;
    if (status === 'failed') status = 'idle';
    emit();
  };

  const reset = () => {
    runToken++;
    status = 'idle';
    progress = null;
    statusMessage = null;
    error = null;
    result = undefined;
    delayed?.setLoading(false);
    emit();
  };

  const dispose = () => {
    runToken++;
    delayed?.dispose();
  };

  return {
    snapshot,
    run,
    retry,
    dismissError,
    reset,
    dispose,
  };
}

// ---------------------------------------------------------------------------
// 4. DestructiveActionPattern dual-path controller (Undo vs Confirm modal)
// ---------------------------------------------------------------------------

export type DestructivePath = 'undo' | 'confirm';

const VAGUE_DESTRUCTIVE_LABELS = new Set([
  'ok',
  'yes',
  'confirm',
  'proceed',
  'continue',
  'submit',
  'done',
]);

/** Checks whether a destructive confirmation CTA uses a concrete verb rather than a vague label. */
export function isConcreteDestructiveVerb(label: string): boolean {
  const normalized = label.trim().toLowerCase();
  if (!normalized) return false;
  return !VAGUE_DESTRUCTIVE_LABELS.has(normalized);
}

export type DestructiveActionSnapshot = {
  readonly path: DestructivePath;
  readonly confirmOpen: boolean;
  readonly undoOpen: boolean;
  readonly executing: boolean;
  readonly undoing: boolean;
  readonly error: string | null;
};

export type DestructiveControllerOptions = {
  readonly path: DestructivePath;
  readonly onExecute: () => void | Promise<void>;
  readonly onUndo?: () => void | Promise<void>;
  readonly onCommit?: () => void;
  readonly undoDurationMs?: number;
  readonly schedule?: (fn: () => void, ms: number) => DelayedLoadingTimerHandle;
  readonly cancel?: (handle: DelayedLoadingTimerHandle) => void;
  readonly onChange?: (snapshot: DestructiveActionSnapshot) => void;
};

export type DestructiveActionController = {
  readonly snapshot: () => DestructiveActionSnapshot;
  /** Invoked when the user triggers the destructive action button. */
  readonly trigger: () => Promise<boolean>;
  /** Invoked when the user clicks the bottom-right concrete danger verb CTA in confirmation modal. */
  readonly confirm: () => Promise<boolean>;
  /** Invoked when the user clicks Cancel or presses Escape in confirmation modal. */
  readonly cancelConfirm: () => void;
  /** Invoked when the user clicks Undo inside the reversible recovery bar. */
  readonly undo: () => Promise<boolean>;
  /** Dismisses the Undo recovery bar and finalizes the reversible operation. */
  readonly dismissUndo: () => void;
  readonly dismissError: () => void;
  readonly dispose: () => void;
};

export function createDestructiveActionController(
  options: DestructiveControllerOptions,
): DestructiveActionController {
  const schedule = options.schedule ?? ((fn, ms) => setTimeout(fn, ms));
  const cancel =
    options.cancel ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  const undoDurationMs = options.undoDurationMs ?? 6000;

  let confirmOpen = false;
  let undoOpen = false;
  let executing = false;
  let undoing = false;
  let disposed = false;
  let error: string | null = null;
  let undoTimer: DelayedLoadingTimerHandle | null = null;

  const snapshot = (): DestructiveActionSnapshot => ({
    path: options.path,
    confirmOpen,
    undoOpen,
    executing,
    undoing,
    error,
  });

  const emit = () => {
    if (disposed) return;
    options.onChange?.(snapshot());
  };

  const clearUndoTimer = () => {
    if (undoTimer !== null) {
      cancel(undoTimer);
      undoTimer = null;
    }
  };

  const finalizeUndo = () => {
    clearUndoTimer();
    if (disposed || !undoOpen) return;
    undoOpen = false;
    emit();
    options.onCommit?.();
  };

  const execute = async (): Promise<boolean> => {
    if (disposed || executing) return false;
    executing = true;
    error = null;
    emit();
    try {
      await options.onExecute();
      if (disposed) return false;
      executing = false;
      confirmOpen = false;
      if (options.path === 'undo') {
        clearUndoTimer();
        undoOpen = true;
        if (undoDurationMs > 0) {
          undoTimer = schedule(() => {
            undoTimer = null;
            if (disposed) return;
            finalizeUndo();
          }, undoDurationMs);
        }
      }
      emit();
      return true;
    } catch (reason) {
      if (disposed) return false;
      executing = false;
      error = formatError(reason, 'Action could not be completed.');
      emit();
      return false;
    }
  };

  const trigger = async (): Promise<boolean> => {
    if (disposed || executing || undoing || undoOpen) return false;
    error = null;
    if (options.path === 'confirm') {
      confirmOpen = true;
      emit();
      return true;
    }
    return execute();
  };

  const confirm = async (): Promise<boolean> => {
    if (disposed || options.path !== 'confirm' || !confirmOpen) return false;
    return execute();
  };

  const cancelConfirm = () => {
    if (disposed || executing) return;
    confirmOpen = false;
    error = null;
    emit();
  };

  const undo = async (): Promise<boolean> => {
    if (disposed || options.path !== 'undo' || !undoOpen || undoing) return false;
    clearUndoTimer();
    undoing = true;
    error = null;
    emit();
    try {
      await options.onUndo?.();
      if (disposed) return false;
      undoing = false;
      undoOpen = false;
      emit();
      return true;
    } catch (reason) {
      if (disposed) return false;
      undoing = false;
      error = formatError(reason, 'Could not undo change.');
      emit();
      return false;
    }
  };

  const dismissUndo = () => finalizeUndo();

  const dismissError = () => {
    if (disposed || error === null) return;
    error = null;
    emit();
  };

  const dispose = () => {
    disposed = true;
    clearUndoTimer();
  };

  return {
    snapshot,
    trigger,
    confirm,
    cancelConfirm,
    undo,
    dismissUndo,
    dismissError,
    dispose,
  };
}

// ---------------------------------------------------------------------------
// 5. CollectionPattern filtering, count & skeleton state helpers
// ---------------------------------------------------------------------------

export type CollectionViewState = 'loading' | 'error' | 'empty' | 'filtered-empty' | 'ready';

export type CollectionStateInput = {
  readonly loading?: boolean;
  readonly error?: string | null;
  readonly totalCount: number;
  readonly filteredCount: number;
  readonly hasActiveFilter: boolean;
};

/** Resolves the deterministic rendering branch for `CollectionPattern`. */
export function resolveCollectionState(input: CollectionStateInput): CollectionViewState {
  if (input.loading && input.totalCount === 0) return 'loading';
  if (input.error && input.totalCount === 0) return 'error';
  if (input.totalCount === 0) return 'empty';
  if (input.filteredCount === 0 && input.hasActiveFilter) return 'filtered-empty';
  return 'ready';
}

/** Formats collection item counts for `tabular-nums` count badges. */
export function formatCollectionCount(filteredCount: number, totalCount: number): string {
  if (filteredCount === totalCount) return String(totalCount);
  return `${filteredCount} / ${totalCount}`;
}

export type CollectionSkeletonSpec = {
  readonly index: number;
  readonly titleWidthPercent: `${number}%`;
  readonly subtitleWidthPercent: `${number}%`;
};

const SKELETON_TITLE_WIDTHS = ['52%', '68%', '44%', '60%', '48%', '64%'] as const;
const SKELETON_SUBTITLE_WIDTHS = ['34%', '46%', '30%', '40%', '36%', '42%'] as const;

/** Builds deterministic skeleton row dimensions so loading placeholders stay balanced and stable. */
export function buildCollectionSkeletonSpecs(count = 4): readonly CollectionSkeletonSpec[] {
  const safeCount = Math.max(1, Math.min(12, Math.round(count)));
  const specs: CollectionSkeletonSpec[] = [];
  for (let i = 0; i < safeCount; i++) {
    specs.push({
      index: i,
      titleWidthPercent: SKELETON_TITLE_WIDTHS[i % SKELETON_TITLE_WIDTHS.length]!,
      subtitleWidthPercent: SKELETON_SUBTITLE_WIDTHS[i % SKELETON_SUBTITLE_WIDTHS.length]!,
    });
  }
  return specs;
}

// ---------------------------------------------------------------------------
// 6. InspectorPattern canonical ruler constants & property grouping helpers
// ---------------------------------------------------------------------------

/** Canonical 36 pt inspector header slot height aligned with Maka's desktop header ruler. */
export const INSPECTOR_HEADER_HEIGHT = 36;
/** Canonical 28x28 pt header control ruler for inspector toolbar actions. */
export const INSPECTOR_CONTROL_SIZE = 28;

export type InspectorPropertyItem = {
  readonly id?: string;
  readonly label: string;
  readonly value: string;
  readonly monospace?: boolean;
  readonly tabularNums?: boolean;
  readonly tone?: 'default' | 'muted' | 'accent' | 'success' | 'warning' | 'danger';
};

export type InspectorPropertyGroup = {
  readonly id: string;
  readonly title?: string;
  readonly description?: string;
  readonly items: readonly InspectorPropertyItem[];
};

export function filterVisibleInspectorGroups(
  groups: readonly InspectorPropertyGroup[],
): readonly InspectorPropertyGroup[] {
  return groups.filter((group) => group.items.length > 0);
}

// ---------------------------------------------------------------------------
// 7. AgentActivityPattern semantic status resolution (canonical 6 pt StatusDot)
// ---------------------------------------------------------------------------

export type AgentActivityStatus = 'queued' | 'running' | 'needsDecision' | 'failed' | 'completed';

export type AgentActivityMeta = {
  readonly status: AgentActivityStatus;
  readonly dotTone: StatusDotTone;
  readonly dotSize: number;
  readonly dotRadius: number;
  readonly dotRing: boolean;
  readonly pulse: boolean;
  readonly defaultStatusLabel: string;
  readonly calloutTone: CalloutTone;
  readonly role: 'status' | 'alert';
};

export function resolveAgentActivityMeta(status: AgentActivityStatus): AgentActivityMeta {
  switch (status) {
    case 'running':
      return {
        status,
        dotTone: 'accent',
        dotSize: STATUS_DOT_SIZE,
        dotRadius: STATUS_DOT_RADIUS,
        dotRing: false,
        pulse: true,
        defaultStatusLabel: 'Running',
        calloutTone: 'info',
        role: 'status',
      };
    case 'needsDecision':
      return {
        status,
        dotTone: 'warning',
        dotSize: STATUS_DOT_SIZE,
        dotRadius: STATUS_DOT_RADIUS,
        dotRing: false,
        pulse: false,
        defaultStatusLabel: 'Needs decision',
        calloutTone: 'warning',
        role: 'alert',
      };
    case 'failed':
      return {
        status,
        dotTone: 'danger',
        dotSize: STATUS_DOT_SIZE,
        dotRadius: STATUS_DOT_RADIUS,
        dotRing: false,
        pulse: false,
        defaultStatusLabel: 'Failed',
        calloutTone: 'danger',
        role: 'alert',
      };
    case 'completed':
      return {
        status,
        dotTone: 'success',
        dotSize: STATUS_DOT_SIZE,
        dotRadius: STATUS_DOT_RADIUS,
        dotRing: false,
        pulse: false,
        defaultStatusLabel: 'Completed',
        calloutTone: 'success',
        role: 'status',
      };
    case 'queued':
      return {
        status,
        dotTone: 'muted',
        dotSize: STATUS_DOT_SIZE,
        dotRadius: STATUS_DOT_RADIUS,
        dotRing: true,
        pulse: false,
        defaultStatusLabel: 'Queued',
        calloutTone: 'neutral',
        role: 'status',
      };
  }
}
