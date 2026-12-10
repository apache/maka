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

export type UpdateChannel = 'dev' | 'nightly' | 'release';

export type UpdateStatus =
  | 'idle'
  | 'upToDate'
  | 'checking'
  | 'available'
  | 'downloading'
  | 'ready'
  | 'installing'
  | 'error';

export type AvailableUpdate = {
  version: string;
  notes?: string | null;
  url: string;
  sha256?: string | null;
  size?: number | null;
};

export type UpdateProgress = {
  received: number;
  total?: number | null;
};

export type UpdaterPreferences = {
  autoCheckAndDownload: boolean;
  scheduledRestartEnabled: boolean;
  scheduledRestartTime: string;
};

export type UpdaterPreferencesPatch = Partial<UpdaterPreferences>;

export type ScheduledCountdown = {
  version: string;
  endsAtMs: number;
};

export type UpdaterSnapshot = {
  channel: UpdateChannel;
  currentVersion: string;
  canInstall: boolean;
  status: UpdateStatus;
  available?: AvailableUpdate | null;
  progress?: UpdateProgress | null;
  error?: string | null;
  preferences?: UpdaterPreferences;
  countdown?: ScheduledCountdown | null;
};

export const DEFAULT_SCHEDULED_RESTART_TIME = '04:00';

export const DEFAULT_UPDATER_PREFERENCES: UpdaterPreferences = {
  autoCheckAndDownload: true,
  scheduledRestartEnabled: false,
  scheduledRestartTime: DEFAULT_SCHEDULED_RESTART_TIME,
};

const HH_MM_PATTERN = /^(?:[01]\d|2[0-3]):[0-5]\d$/;

export function isValidRestartTime(value: string): boolean {
  return HH_MM_PATTERN.test(value);
}

export function splitRestartTime(value: string | undefined): { hour: string; minute: string } {
  const valid = value && isValidRestartTime(value) ? value : DEFAULT_SCHEDULED_RESTART_TIME;
  const [hour, minute] = valid.split(':');
  return { hour, minute };
}

export function formatRestartTime(hour: string, minute: string): string {
  const candidate = `${hour}:${minute}`;
  return isValidRestartTime(candidate) ? candidate : DEFAULT_SCHEDULED_RESTART_TIME;
}

export const RESTART_HOUR_CHOICES = Array.from({ length: 24 }, (_, index) => {
  const value = String(index).padStart(2, '0');
  return { value, title: value };
});

export const RESTART_MINUTE_CHOICES = ['00', '15', '30', '45'].map((value) => ({
  value,
  title: value,
}));

export function restartMinuteChoices(currentMinute: string): { value: string; title: string }[] {
  if (
    !/^[0-5]\d$/.test(currentMinute) ||
    RESTART_MINUTE_CHOICES.some((choice) => choice.value === currentMinute)
  ) {
    return RESTART_MINUTE_CHOICES;
  }
  return [...RESTART_MINUTE_CHOICES, { value: currentMinute, title: currentMinute }].sort((a, b) =>
    a.value.localeCompare(b.value),
  );
}

export function normalizePreferences(value: unknown): UpdaterPreferences {
  if (!value || typeof value !== 'object') {
    return { ...DEFAULT_UPDATER_PREFERENCES };
  }
  const raw = value as Record<string, unknown>;
  const time =
    typeof raw.scheduledRestartTime === 'string' && isValidRestartTime(raw.scheduledRestartTime)
      ? raw.scheduledRestartTime
      : DEFAULT_SCHEDULED_RESTART_TIME;
  return {
    autoCheckAndDownload:
      typeof raw.autoCheckAndDownload === 'boolean'
        ? raw.autoCheckAndDownload
        : DEFAULT_UPDATER_PREFERENCES.autoCheckAndDownload,
    scheduledRestartEnabled:
      typeof raw.scheduledRestartEnabled === 'boolean'
        ? raw.scheduledRestartEnabled
        : DEFAULT_UPDATER_PREFERENCES.scheduledRestartEnabled,
    scheduledRestartTime: time,
  };
}

export function isScheduledCountdown(value: unknown): value is ScheduledCountdown {
  if (!value || typeof value !== 'object') return false;
  const raw = value as Record<string, unknown>;
  return (
    typeof raw.version === 'string' &&
    typeof raw.endsAtMs === 'number' &&
    Number.isFinite(raw.endsAtMs)
  );
}

export function isUpdaterSnapshot(value: unknown): value is UpdaterSnapshot {
  if (!value || typeof value !== 'object') return false;
  const candidate = value as Record<string, unknown>;
  return (
    (candidate.channel === 'dev' ||
      candidate.channel === 'nightly' ||
      candidate.channel === 'release') &&
    typeof candidate.currentVersion === 'string' &&
    typeof candidate.canInstall === 'boolean' &&
    typeof candidate.status === 'string'
  );
}

export function normalizeSnapshot(value: UpdaterSnapshot): UpdaterSnapshot {
  return {
    ...value,
    preferences: normalizePreferences(value.preferences),
    countdown: isScheduledCountdown(value.countdown) ? value.countdown : null,
  };
}

export function sameSnapshot(a: UpdaterSnapshot | null, b: UpdaterSnapshot): boolean {
  if (a === null) return false;
  const ap = normalizePreferences(a.preferences);
  const bp = normalizePreferences(b.preferences);
  return (
    a.channel === b.channel &&
    a.currentVersion === b.currentVersion &&
    a.canInstall === b.canInstall &&
    a.status === b.status &&
    (a.error ?? null) === (b.error ?? null) &&
    (a.available?.version ?? null) === (b.available?.version ?? null) &&
    (a.available?.url ?? null) === (b.available?.url ?? null) &&
    (a.available?.size ?? null) === (b.available?.size ?? null) &&
    (a.progress?.received ?? null) === (b.progress?.received ?? null) &&
    (a.progress?.total ?? null) === (b.progress?.total ?? null) &&
    ap.autoCheckAndDownload === bp.autoCheckAndDownload &&
    ap.scheduledRestartEnabled === bp.scheduledRestartEnabled &&
    ap.scheduledRestartTime === bp.scheduledRestartTime &&
    (a.countdown?.version ?? null) === (b.countdown?.version ?? null) &&
    (a.countdown?.endsAtMs ?? null) === (b.countdown?.endsAtMs ?? null)
  );
}

export function remainingCountdownSeconds(
  countdown: ScheduledCountdown | null | undefined,
  nowMs: number = Date.now(),
): number {
  if (!countdown) return 0;
  const diffMs = countdown.endsAtMs - nowMs;
  return Number.isFinite(diffMs) ? Math.max(0, Math.ceil(diffMs / 1000)) : 0;
}

export function canConfigureScheduledRestart(snapshot: UpdaterSnapshot | null): boolean {
  if (!snapshot || snapshot.channel === 'dev' || !snapshot.canInstall) return false;
  return normalizePreferences(snapshot.preferences).autoCheckAndDownload;
}

export type UpdaterBridge = {
  call: (method: string, payload?: unknown) => Promise<unknown>;
  on: (event: string, listener: (payload: unknown) => void) => () => void;
  openUrl: (url: string) => Promise<unknown>;
};

export type SignalBox<T> = {
  (): T;
  set(next: T): void;
};

export function createAppUpdaterWithSignal(
  bridge: UpdaterBridge,
  supported: boolean,
  createSignal: <T>(initial: T) => SignalBox<T>,
) {
  const snapshot = createSignal<UpdaterSnapshot | null>(null);
  const preferencesError = createSignal<string | null>(null);

  const apply = (value: unknown) => {
    if (!isUpdaterSnapshot(value)) return;
    const normalized = normalizeSnapshot(value);
    if (sameSnapshot(snapshot(), normalized)) return;
    snapshot.set(normalized);
  };

  // NSH ties host.on() cleanup to the active reactive owner, so each mounted
  // consumer registers its own subscription instead of sharing a one-shot flag.
  const init = () => {
    if (!supported) return () => {};
    const off = bridge.on('updater.state', apply);
    void bridge
      .call('updater.state')
      .then(apply)
      .catch(() => undefined);
    return off;
  };

  const check = async () => {
    if (!supported) return;
    try {
      apply(await bridge.call('updater.check'));
    } catch (error) {
      const current = snapshot();
      if (current) {
        snapshot.set({
          ...current,
          status: 'error',
          error: error instanceof Error ? error.message : String(error),
        });
      }
    }
  };

  /** Quietly asks the desktop controller to recheck while Ready without letting RPC failures hide the ready action. */
  const refreshReady = () => {
    if (!supported || snapshot()?.status !== 'ready') return;
    void bridge.call('updater.check').catch(() => undefined);
  };

  const download = async () => {
    if (!supported) return;
    try {
      apply(await bridge.call('updater.download'));
    } catch (error) {
      const current = snapshot();
      if (current) {
        snapshot.set({
          ...current,
          status: 'error',
          error: error instanceof Error ? error.message : String(error),
        });
      }
    }
  };

  const installAndRestart = async () => {
    if (!supported) return;
    try {
      await bridge.call('updater.installAndRestart');
    } catch (error) {
      const current = snapshot();
      const message = error instanceof Error ? error.message : String(error);
      if (current && (current.status === 'installing' || current.error !== message)) {
        snapshot.set({
          ...current,
          status: current.status === 'ready' ? 'ready' : 'error',
          error: message,
        });
      }
    }
  };

  const setPreferences = async (patch: UpdaterPreferencesPatch) => {
    if (!supported) return false;
    preferencesError.set(null);
    try {
      apply(await bridge.call('updater.setPreferences', patch));
      return true;
    } catch (error) {
      preferencesError.set(error instanceof Error ? error.message : String(error));
      return false;
    }
  };

  const cancelScheduledRestart = async () => {
    if (!supported) return;
    try {
      apply(await bridge.call('updater.cancelScheduledRestart'));
    } catch (error) {
      const current = snapshot();
      const message = error instanceof Error ? error.message : String(error);
      if (current && current.error !== message) {
        snapshot.set({
          ...current,
          error: message,
        });
      }
    }
  };

  const openDownload = async () => {
    const url = snapshot()?.available?.url;
    if (!url) return;
    await bridge.openUrl(url).catch(() => undefined);
  };

  /** Sidebar stays silent during discovery and download; only ready/installing surface an action. */
  const sidebarVisible = () => {
    const current = snapshot();
    if (!current || current.channel === 'dev') return false;
    return current.status === 'ready' || current.status === 'installing';
  };

  const preferences = () => normalizePreferences(snapshot()?.preferences);

  const countdown = () => {
    const current = snapshot();
    if (!current || current.channel === 'dev' || current.status !== 'ready') return null;
    return current.countdown ?? null;
  };

  const isInstalling = () => snapshot()?.status === 'installing';

  const progressPercent = () => {
    const progress = snapshot()?.progress;
    if (!progress || !progress.total || progress.total <= 0) return null;
    return Math.min(100, Math.max(0, Math.round((progress.received / progress.total) * 100)));
  };

  return {
    supported,
    snapshot,
    preferences,
    preferencesError,
    countdown,
    init,
    check,
    refreshReady,
    download,
    installAndRestart,
    setPreferences,
    cancelScheduledRestart,
    openDownload,
    sidebarVisible,
    isInstalling,
    progressPercent,
  };
}
