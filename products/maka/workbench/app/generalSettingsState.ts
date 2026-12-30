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

import { host as nativeHost } from 'maka/host';
import { batch, cleanup, platform, signal } from 'nsh';
import type { Host } from './host';
import { applyLanguagePreference, currentLocale, localeAuthorityRoot, tr } from './locale';
import { errorText, isObservationCancelled, message, UiError } from './text';
import { SUPPORTED_LOCALES } from '../../../../packages/plugin-sdk/src/index.js';
import type {
  AgentGlobalInstructionsView,
  BakaChoiceAutoExpire,
  BakaWorkerPillsMode,
  LanguagePreference,
  MessagePredictionSettings,
  ModelSelection,
  ProfileAvatar,
  PromptTemplate,
  SettingsAssistantPreferences,
  SettingsModelChoice,
  SettingsPreferencesMutation,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { SettingsOperations } from './settingsOperations';
import { sameValue } from '../../../../plugins/shared/value';
import { invalidatePredictionPreferences, observePredictionPreferences } from './messagePrediction';
import { promptTemplates } from './promptTemplates';
import { readSettingsModels } from './settingsModels';
import { createSettingsDiscard } from './settingsDiscard';

type PreferencesEditor =
  | {
      kind: 'personalization';
      id: number;
      basis: SettingsAssistantPreferences;
      displayName: string;
      avatar: ProfileAvatar | null;
    }
  | {
      kind: 'shell';
      id: number;
      basis: SettingsAssistantPreferences;
      preference: 'auto' | 'git_bash';
      executable: string;
    }
  | {
      kind: 'compaction';
      id: number;
      basis: SettingsAssistantPreferences;
      prompt: string;
      useDefault: boolean;
    }
  | {
      kind: 'predictions';
      id: number;
      basis: SettingsAssistantPreferences;
      enabled: boolean;
      ordinarySessionsOnly: boolean;
      liveSamplePercent: string;
      catchUpSamplePercent: string;
      prompt: string;
      useDefault: boolean;
      fallbackModel: ModelSelection | null;
    };
export type PredictionEditor = Extract<PreferencesEditor, { kind: 'predictions' }>;
export type PredictionEdit =
  | { field: 'enabled' | 'ordinarySessionsOnly'; value: boolean }
  | { field: 'liveSamplePercent' | 'catchUpSamplePercent' | 'prompt'; value: string }
  | { field: 'fallbackModel'; value: ModelSelection | null };
type GlobalInstructions = Extract<AgentGlobalInstructionsView, { kind: 'available' }>;
type GlobalEditor = {
  kind: 'globalInstructions';
  id: number;
  document: { basis: GlobalInstructions; content: string; conflict: boolean } | null;
};
type LocalEditor =
  | { kind: 'theme'; id: number }
  | { kind: 'appIcon'; id: number }
  | { kind: 'trayMenu'; id: number }
  | { kind: 'promptTemplates'; id: number };
type Editor = PreferencesEditor | GlobalEditor | LocalEditor;
export type GeneralSettingsSnapshot = {
  facts: SettingsAssistantPreferences | null;
  editor: Editor | null;
  view: number;
};
type PreferencesAction = {
  view: number;
  policyRevision: number | null;
  kind: 'root' | PreferencesEditor['kind'] | LocalEditor['kind'];
};
export type GeneralAction =
  | PreferencesAction
  | {
      view: number;
      kind: 'globalInstructions';
      fileBasis: Pick<GlobalInstructions, 'source' | 'revision'> | null;
    };
export const assistantLanguages = (): { value: LanguagePreference; label: string }[] => [
  { value: 'auto', label: tr('Automatic') },
  ...SUPPORTED_LOCALES.map((entry) => ({
    value: entry.tag as LanguagePreference,
    label: entry.autonym,
  })),
];

const WATCH_INITIAL_DELAY_MS = 250;
const WATCH_MAX_DELAY_MS = 10_000;
const WATCH_STABLE_MS = 5_000;
const WATCH_MAX_RECONNECTS = 5;

function ownsWindowLocale(host: Host): boolean {
  const localRootId = (nativeHost as { rootId?: unknown }).rootId;
  if (localRootId === '__web__') {
    const authority =
      localeAuthorityRoot() ??
      (nativeHost as { preferredRootId?: () => string | null }).preferredRootId?.() ??
      null;
    return !authority || host.rootId === authority;
  }
  if (typeof localRootId === 'string' && localRootId.length > 0) {
    return host.rootId === localRootId;
  }
  return true;
}

export function createGeneralSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  restored?: GeneralSettingsSnapshot,
  languageChanged?: (locale: string) => void,
  preferencesObserved?: (preferences: SettingsAssistantPreferences) => void,
) {
  const facts = signal<SettingsAssistantPreferences | null>(restored?.facts ?? null);
  const editor = signal<Editor | null>(restored?.editor ?? null);
  const predictionModels = signal<SettingsModelChoice[]>([]);
  const predictionModelsLoading = signal(restored?.editor?.kind === 'predictions');
  const loading = signal(false);
  const loadError = signal<unknown>(null);
  const view = signal(restored?.view ?? 0);
  let alive = true;
  let enabled = false;
  let read = 0;
  let modelsRead = 0;
  const loadPredictionModels = async () => {
    const generation = ++modelsRead;
    predictionModelsLoading.set(true);
    try {
      const result = await readSettingsModels(host, () => alive && generation === modelsRead);
      if (alive && generation === modelsRead && result) predictionModels.set(result.choices);
    } catch {
      // Optional model catalog refresh should not block editing prediction preferences.
    } finally {
      if (alive && generation === modelsRead) predictionModelsLoading.set(false);
    }
  };
  let watchStarted = false;
  let watchStream:
    | { next(): Promise<SettingsAssistantPreferences | null>; close(): Promise<void> }
    | undefined;
  let watchTimer: ReturnType<typeof setTimeout> | undefined;
  let watchDelay = WATCH_INITIAL_DELAY_MS;
  let watchReconnects = 0;
  const visible = () => alive && enabled && active();
  const action = (): GeneralAction => {
    const form = editor();
    if (form?.kind === 'globalInstructions')
      return {
        view: view(),
        kind: form.kind,
        fileBasis: form.document
          ? { source: form.document.basis.source, revision: form.document.basis.revision }
          : null,
      };
    if (
      form?.kind === 'theme' ||
      form?.kind === 'appIcon' ||
      form?.kind === 'trayMenu' ||
      form?.kind === 'promptTemplates'
    )
      return { view: view(), policyRevision: facts()?.revision ?? null, kind: form.kind };
    return {
      view: view(),
      policyRevision: form?.basis.revision ?? facts()?.revision ?? null,
      kind: form?.kind ?? 'root',
    };
  };
  const current = (request: GeneralAction) => {
    const selected = action();
    if (!visible() || request.view !== selected.view || request.kind !== selected.kind)
      return false;
    return request.kind === 'globalInstructions'
      ? selected.kind === 'globalInstructions' &&
          request.fileBasis?.source === selected.fileBasis?.source &&
          request.fileBasis?.revision === selected.fileBasis?.revision
      : selected.kind !== 'globalInstructions' &&
          request.policyRevision === selected.policyRevision;
  };
  const blocked = () =>
    !visible() ||
    loading() ||
    operations.busy() ||
    !operations.pendingKnown() ||
    operations.pending().length > 0;
  const globalDocument = () => {
    const form = editor();
    return form?.kind === 'globalInstructions' ? form.document : null;
  };
  const disabled = () =>
    blocked() ||
    (editor()?.kind === 'globalInstructions' ? globalDocument() === null : facts() === null);
  const cancelRead = () => {
    read += 1;
    modelsRead += 1;
    view.set(view() + 1);
    loading.set(false);
    predictionModelsLoading.set(false);
  };
  const load = async () => {
    const form = editor();
    if (!visible() || (form && form.kind !== 'promptTemplates')) return;
    const generation = ++read;
    const capturedView = view();
    const owns = () => {
      const currentForm = editor();
      return (
        visible() &&
        generation === read &&
        capturedView === view() &&
        (!currentForm || currentForm.kind === 'promptTemplates')
      );
    };
    batch(() => {
      loadError.set(null);
      loading.set(true);
    });
    try {
      const result: SettingsAssistantPreferences = await host.query(
        'settings',
        'assistantPreferences',
        {},
      );
      observePredictionPreferences(result, host.rootId);
      promptTemplates.observe(result, host.rootId);
      if (ownsWindowLocale(host)) {
        applyLanguagePreference(
          result.language ?? 'auto',
          result.revision,
          result.resolvedLanguage,
          host.rootId,
        );
        languageChanged?.(currentLocale());
      }
      const currentFacts = facts();
      if (owns() && (currentFacts === null || result.revision >= currentFacts.revision)) {
        facts.set(result);
      }
    } catch (reason) {
      if (owns()) {
        loadError.set(reason);
        operations.report(reason);
      }
    } finally {
      if (owns()) loading.set(false);
    }
  };
  const mutate = (
    request: PreferencesAction,
    mutation: SettingsPreferencesMutation,
    submitted: PreferencesEditor | null = null,
  ) => {
    if (!current(request) || disabled() || request.policyRevision === null) return;
    const expectedRevision = request.policyRevision;
    return operations.run(async () => {
      if (!current(request)) return;
      const result: SettingsPreferencesUpdated = await operations.mutate(
        'settings',
        'updateAssistantPreferences',
        { expectedRevision, mutation },
      );
      if (!alive) return;
      switch (result.kind) {
        case 'committed':
          invalidatePredictionPreferences(result.revision, host.rootId);
          if (mutation.kind === 'language' && ownsWindowLocale(host)) {
            applyLanguagePreference(mutation.preference, result.revision, undefined, host.rootId);
            languageChanged?.(currentLocale());
          }
          // Retire the submitted editor before reading new facts. A failed read
          // cannot leave a committed draft available to submit a second time.
          batch(() => {
            facts.set(null);
            if (submitted && editor()?.id === submitted.id) editor.set(null);
            cancelRead();
          });
          if (visible()) await load();
          operations.notice.set(message('Preferences saved.'));
          break;
        case 'revision_conflict':
          facts.set(null);
          throw new UiError(
            'Preferences changed elsewhere. Cancel this edit and refresh before saving again.',
          );
        case 'rejected':
          throw new UiError(
            mutation.kind === 'shell'
              ? 'Git Bash must be an existing GNU Bash executable on this Windows Runtime Host.'
              : 'The Host rejected these preferences. Check the values before saving.',
          );
      }
    });
  };
  const loadGlobal = async (id: number) => {
    const form = editor();
    if (!visible() || form?.kind !== 'globalInstructions' || form.id !== id) return;
    const generation = ++read;
    const capturedView = view();
    const owns = () =>
      visible() &&
      generation === read &&
      capturedView === view() &&
      editor()?.kind === 'globalInstructions' &&
      editor()?.id === id;
    loading.set(true);
    try {
      const result = await host.query('agent', 'globalInstructions', {});
      if (!owns()) return;
      if (result.kind !== 'available')
        throw new UiError('Source unavailable. Reload to try again.');
      editor.set({
        kind: 'globalInstructions',
        id,
        document: { basis: result, content: result.content, conflict: false },
      });
    } catch (reason) {
      if (owns()) operations.report(reason);
    } finally {
      if (owns()) loading.set(false);
    }
  };
  const settleGlobal = async (value: unknown, submittedId: number | null) => {
    if (!alive) return;
    const kind = value !== null && typeof value === 'object' && 'kind' in value ? value.kind : null;
    const form = editor();
    switch (kind) {
      case 'saved':
        if (
          form?.kind === 'globalInstructions' &&
          (submittedId === null ? form.document === null : form.id === submittedId)
        ) {
          // The committed draft cannot be submitted again, even if this read fails.
          batch(() => {
            cancelRead();
            editor.set({ kind: form.kind, id: form.id, document: null });
          });
          if (visible()) await loadGlobal(form.id);
        }
        if (alive) operations.notice.set(message('Global instructions saved.'));
        return;
      case 'changed':
        if (form?.kind === 'globalInstructions' && form.document) {
          const document = form.document;
          batch(() => {
            cancelRead();
            editor.set({ ...form, document: { ...document, conflict: true } });
          });
        }
        throw new UiError(
          'Source changed. Your draft is preserved. Reload the source before saving again.',
        );
      case 'unavailable':
        throw new UiError('Source unavailable. Reload to try again.');
      default:
        throw new UiError('The Host returned an invalid global instructions result.');
    }
  };
  const recovered = async (value: unknown) => {
    if (!alive) return;
    const kind = value !== null && typeof value === 'object' && 'kind' in value ? value.kind : null;
    const form = editor();
    if (kind !== 'saved' || form?.kind !== 'globalInstructions' || !form.document)
      return settleGlobal(value, null);
    // The journal can contain another shell's action. Its saved receipt does
    // not grant ownership of this editor's unsaved draft.
    const document = form.document;
    cancelRead();
    const generation = ++read;
    const capturedView = view();
    const owns = () =>
      alive &&
      generation === read &&
      capturedView === view() &&
      editor()?.kind === 'globalInstructions' &&
      editor()?.id === form.id;
    loading.set(true);
    let current: AgentGlobalInstructionsView;
    try {
      current = await host.query('agent', 'globalInstructions', {});
    } catch (reason) {
      if (!owns()) return;
      editor.set({ ...form, document: { ...document, conflict: true } });
      throw new UiError(
        'The original action completed, but the source could not be read. Your draft is preserved. Reload before saving again. ({reason})',
        { reason: errorText(reason, 'Source unavailable. Reload to try again.') },
      );
    } finally {
      if (owns()) loading.set(false);
    }
    if (!owns()) return;
    if (
      current.kind === 'available' &&
      current.source === document.basis.source &&
      current.path === document.basis.path &&
      current.exists &&
      current.content === document.content
    ) {
      editor.set({
        ...form,
        document: { basis: current, content: document.content, conflict: false },
      });
      operations.notice.set(message('Global instructions saved.'));
      return;
    }
    editor.set({ ...form, document: { ...document, conflict: true } });
    throw new UiError(
      current.kind === 'unavailable'
        ? 'The original action completed, but the source could not be read. Your draft is preserved. Reload before saving again.'
        : 'Source changed. Your draft is preserved. Reload the source before saving again.',
    );
  };
  const predictionDraft = (
    basis: SettingsAssistantPreferences,
  ): Omit<PredictionEditor, 'kind' | 'id' | 'basis'> => ({
    enabled: basis.predictions.enabled,
    ordinarySessionsOnly: basis.predictions.ordinarySessionsOnly,
    liveSamplePercent: String(basis.predictions.liveSamplePercent),
    catchUpSamplePercent: String(basis.predictions.catchUpSamplePercent),
    prompt: basis.predictions.prompt ?? basis.defaultPredictionPrompt,
    useDefault: basis.predictions.prompt === null,
    fallbackModel: basis.predictions.fallbackModel ?? null,
  });
  const samplePercent = (text: string) => {
    const trimmed = text.trim();
    const value = Number(trimmed);
    if (!trimmed || !Number.isFinite(value) || value < 0 || value > 100)
      throw new UiError('Enter a percentage from 0 to 100.');
    return value;
  };
  const predictionSettings = (form: PredictionEditor): MessagePredictionSettings => {
    return {
      enabled: form.enabled,
      ordinarySessionsOnly: form.ordinarySessionsOnly,
      liveSamplePercent: samplePercent(form.liveSamplePercent),
      catchUpSamplePercent: samplePercent(form.catchUpSamplePercent),
      prompt: form.useDefault || !form.prompt.trim() ? null : form.prompt,
      fallbackModel: form.fallbackModel ?? null,
    };
  };
  const open = (request: GeneralAction, kind: PreferencesEditor['kind']) => {
    const basis = facts();
    if (!basis || request.kind !== 'root' || !current(request) || disabled()) return;
    cancelRead();
    editor.set(
      kind === 'shell'
        ? {
            kind,
            id: view(),
            basis,
            preference: basis.shell.preference,
            executable:
              basis.shell.executable ||
              (basis.shell.preference === 'git_bash'
                ? ((basis.gitBashCandidates ?? [])[0] ?? '')
                : ''),
          }
        : kind === 'personalization'
          ? {
              kind,
              id: view(),
              basis,
              displayName: basis.displayName,
              avatar: basis.avatar ?? null,
            }
          : kind === 'compaction'
            ? { kind, id: view(), basis, prompt: basis.compactionPrompt, useDefault: false }
            : { kind, id: view(), basis, ...predictionDraft(basis) },
    );
    if (kind === 'predictions') void loadPredictionModels();
  };
  const dirty = () => {
    const form = editor();
    return form?.kind === 'personalization'
      ? form.displayName !== form.basis.displayName || form.avatar !== (form.basis.avatar ?? null)
      : form?.kind === 'compaction'
        ? form.useDefault || form.prompt !== form.basis.compactionPrompt
        : form?.kind === 'shell'
          ? form.preference !== form.basis.shell.preference ||
            (form.preference === 'git_bash' && form.executable !== form.basis.shell.executable)
          : form?.kind === 'predictions'
            ? !sameValue(
                {
                  enabled: form.enabled,
                  ordinarySessionsOnly: form.ordinarySessionsOnly,
                  liveSamplePercent: form.liveSamplePercent,
                  catchUpSamplePercent: form.catchUpSamplePercent,
                  prompt: form.useDefault ? null : form.prompt,
                  fallbackModel: form.fallbackModel ?? null,
                },
                {
                  enabled: form.basis.predictions.enabled,
                  ordinarySessionsOnly: form.basis.predictions.ordinarySessionsOnly,
                  liveSamplePercent: String(form.basis.predictions.liveSamplePercent),
                  catchUpSamplePercent: String(form.basis.predictions.catchUpSamplePercent),
                  prompt: form.basis.predictions.prompt ?? null,
                  fallbackModel: form.basis.predictions.fallbackModel ?? null,
                },
              )
            : form?.kind === 'globalInstructions' &&
              !!form.document &&
              (!form.document.basis.exists ||
                form.document.content !== form.document.basis.content);
  };
  // A missing AGENTS.md can be saved as is, but leaving it untouched loses nothing.
  const unsaved = () => {
    const form = editor();
    return form?.kind === 'globalInstructions'
      ? !!form.document && form.document.content !== form.document.basis.content
      : dirty();
  };
  const closeEditor = () => {
    cancelRead();
    editor.set(null);
    if (visible()) void load();
  };
  const discarding = createSettingsDiscard(unsaved, closeEditor);
  const back = () => {
    if (operations.busy() || discarding.back()) return false;
    if (!editor()) return true;
    closeEditor();
    return false;
  };
  const applyObservedPreferences = (result: SettingsAssistantPreferences) => {
    if (!alive) return;
    observePredictionPreferences(result, host.rootId);
    promptTemplates.observe(result, host.rootId);
    if (ownsWindowLocale(host)) {
      applyLanguagePreference(
        result.language ?? 'auto',
        result.revision,
        result.resolvedLanguage,
        host.rootId,
      );
      languageChanged?.(currentLocale());
    }
    preferencesObserved?.(result);
    const previous = facts();
    if (
      !editor() &&
      (visible() || previous !== null) &&
      (previous === null || result.revision >= previous.revision)
    ) {
      batch(() => {
        facts.set(result);
        if (visible() && loading()) loading.set(false);
      });
    }
  };
  cleanup(() => {
    alive = false;
    enabled = false;
    clearTimeout(watchTimer);
    watchTimer = undefined;
    const opened = watchStream;
    watchStream = undefined;
    if (opened) void opened.close().catch(() => {});
    cancelRead();
  });
  return {
    rootId: host.rootId,
    async initializeLanguage() {
      if (!alive || watchStarted) return;
      if (typeof host.subscribe !== 'function') {
        const result = await host.query('settings', 'assistantPreferences', {});
        applyObservedPreferences(result);
        return;
      }
      watchStarted = true;
      let initialSettled = false;
      let resolveInitial!: () => void;
      let rejectInitial!: (reason: unknown) => void;
      const initialReady = new Promise<void>((resolve, reject) => {
        resolveInitial = resolve;
        rejectInitial = reject;
      });
      const settleInitial = () => {
        if (initialSettled) return;
        initialSettled = true;
        resolveInitial();
      };
      const connect = async () => {
        let openedAt: number | null = null;
        let receivedFrames = 0;
        let shouldRetry = false;
        try {
          try {
            const opened = await host.subscribe('settings', 'watchAssistantPreferences', {});
            if (!alive) return void (await opened.close().catch(() => {}));
            openedAt = Date.now();
            watchStream = opened;
            for (;;) {
              const next = await opened.next();
              if (!alive) break;
              if (!next) {
                shouldRetry = true;
                break;
              }
              receivedFrames += 1;
              if (receivedFrames > 1 || Date.now() - openedAt >= WATCH_STABLE_MS) {
                watchDelay = WATCH_INITIAL_DELAY_MS;
                watchReconnects = 0;
              }
              applyObservedPreferences(next);
              settleInitial();
            }
          } catch (reason) {
            shouldRetry = isObservationCancelled(reason);
            if (initialSettled && alive && !shouldRetry) {
              console.warn('Could not observe assistant preferences:', reason);
            }
          }
          if (!initialSettled && alive) {
            try {
              const fallback = await host.query('settings', 'assistantPreferences', {});
              applyObservedPreferences(fallback);
              settleInitial();
            } catch (fallbackError) {
              initialSettled = true;
              shouldRetry = false;
              rejectInitial(fallbackError);
            }
          }
        } finally {
          const opened = watchStream;
          watchStream = undefined;
          if (opened) await opened.close().catch(() => {});
          if (
            openedAt !== null &&
            (receivedFrames > 1 || Date.now() - openedAt >= WATCH_STABLE_MS)
          ) {
            watchDelay = WATCH_INITIAL_DELAY_MS;
            watchReconnects = 0;
          }
          if (!initialSettled) {
            settleInitial();
          }
          if (alive && shouldRetry && watchReconnects < WATCH_MAX_RECONNECTS) {
            watchReconnects += 1;
            const delay = watchDelay;
            watchDelay = Math.min(watchDelay * 2, WATCH_MAX_DELAY_MS);
            watchTimer = setTimeout(() => {
              watchTimer = undefined;
              void connect();
            }, delay);
          }
        }
      };
      void connect();
      return initialReady;
    },
    snapshot: (): GeneralSettingsSnapshot => ({
      facts: facts(),
      editor: editor(),
      view: view(),
    }),
    facts,
    editor,
    loading,
    loadError,
    busy: operations.busy,
    action,
    navigation: () => JSON.stringify(action()),
    disabled,
    blocked,
    globalDocument,
    predictionEditor: () => {
      const form = editor();
      return form?.kind === 'predictions' ? form : null;
    },
    predictionModels,
    predictionModelsLoading,
    loadPredictionModels,
    saveDisabled: () => disabled() || !dirty() || !!globalDocument()?.conflict,
    dirty,
    discarding,
    leave: discarding.leave,
    activate() {
      if (!alive || enabled) return;
      enabled = true;
      cancelRead();
      const form = editor();
      if (form?.kind === 'globalInstructions' && !form.document) void loadGlobal(form.id);
      else if (form?.kind === 'predictions') void loadPredictionModels();
      else if (!form || (form.kind === 'promptTemplates' && !facts())) void load();
    },
    deactivate() {
      const preserveDraft = dirty();
      enabled = false;
      cancelRead();
      discarding.clear();
      if (!preserveDraft) editor.set(null);
    },
    reset() {
      cancelRead();
      discarding.clear();
      editor.set(null);
      facts.set(null);
      if (visible()) void load();
    },
    back,
    title: () =>
      editor()?.kind === 'appIcon'
        ? tr('appIcon.title')
        : editor()?.kind === 'trayMenu'
          ? platform.os === 'macos'
            ? tr('Menu bar menu')
            : tr('System tray menu')
          : editor()?.kind === 'theme'
            ? tr('Theme')
            : editor()?.kind === 'promptTemplates'
              ? tr('Prompt templates')
              : editor()?.kind === 'personalization'
                ? tr('Personalization')
                : editor()?.kind === 'shell'
                  ? tr('Bash tool shell')
                  : editor()?.kind === 'globalInstructions'
                    ? tr('Global instructions')
                    : editor()?.kind === 'compaction'
                      ? tr('Compaction prompt')
                      : editor()?.kind === 'predictions'
                        ? tr('Message predictions')
                        : tr('General'),
    open: ({ request, kind }: { request: GeneralAction; kind: PreferencesEditor['kind'] }) =>
      open(request, kind),
    openLocalEditor({ request, kind }: { request: GeneralAction; kind: LocalEditor['kind'] }) {
      if (request.kind !== 'root' || !current(request)) return;
      cancelRead();
      editor.set({ kind, id: view() });
      if (kind === 'promptTemplates' && facts() === null && visible()) void load();
    },
    reloadPromptTemplates() {
      if (!visible() || operations.busy() || loading()) return;
      operations.error.set('');
      void load();
    },
    async savePromptTemplates(
      nextTemplates: PromptTemplate[],
    ): Promise<{ ok: true } | { ok: false; reason: unknown }> {
      const currentFacts = facts();
      if (!currentFacts || blocked()) {
        return {
          ok: false,
          reason: new UiError('Could not load or save prompt templates.'),
        };
      }
      const expectedRevision = currentFacts.revision;
      let outcome: { ok: true } | { ok: false; reason: unknown } = {
        ok: false,
        reason: new UiError('Could not load or save prompt templates.'),
      };
      await operations.run(async () => {
        try {
          const result: SettingsPreferencesUpdated = await operations.mutate(
            'settings',
            'updateAssistantPreferences',
            {
              expectedRevision,
              mutation: { kind: 'prompt_templates', templates: nextTemplates },
            },
          );
          if (!alive) return;
          switch (result.kind) {
            case 'committed': {
              invalidatePredictionPreferences(result.revision, host.rootId);
              const updated: SettingsAssistantPreferences = {
                ...currentFacts,
                revision: result.revision,
                promptTemplates: nextTemplates,
              };
              promptTemplates.observe(updated, host.rootId);
              facts.set(updated);
              operations.notice.set(message('Preferences saved.'));
              outcome = { ok: true };
              break;
            }
            case 'revision_conflict':
              outcome = {
                ok: false,
                reason: new UiError(
                  'These settings changed elsewhere. Reload before saving again.',
                ),
              };
              void load();
              break;
            case 'rejected':
              outcome = {
                ok: false,
                reason: new UiError(
                  'The Host rejected these preferences. Check the values before saving.',
                ),
              };
              break;
          }
        } catch (reason) {
          outcome = { ok: false, reason };
        }
      });
      return outcome;
    },
    openGlobal(request: GeneralAction) {
      if (request.kind !== 'root' || !current(request) || blocked()) return;
      batch(() => {
        cancelRead();
        editor.set({ kind: 'globalInstructions', id: view(), document: null });
      });
      void loadGlobal(view());
    },
    reloadGlobal(request: GeneralAction) {
      const form = editor();
      if (
        request.kind !== 'globalInstructions' ||
        !current(request) ||
        blocked() ||
        form?.kind !== 'globalInstructions'
      )
        return;
      operations.error.set('');
      cancelRead();
      void loadGlobal(form.id);
    },
    editGlobal(request: GeneralAction, content: string) {
      const form = editor();
      if (
        request.kind !== 'globalInstructions' ||
        !current(request) ||
        disabled() ||
        form?.kind !== 'globalInstructions' ||
        !form.document
      )
        return;
      editor.set({ ...form, document: { ...form.document, content } });
    },
    recovered,
    refresh() {
      if (!visible() || editor() || operations.busy() || loading()) return;
      operations.error.set('');
      void load();
    },
    cancel(request: GeneralAction) {
      if (current(request) && !operations.busy()) closeEditor();
    },
    toggle({
      request,
      kind,
    }: {
      request: GeneralAction;
      kind: 'instructions' | 'titles' | 'predictions';
    }) {
      const saved = facts();
      if (!saved || request.kind !== 'root') return;
      return mutate(
        request,
        kind === 'instructions'
          ? { kind: 'workspace_instructions', enabled: !saved.workspaceInstructions }
          : kind === 'titles'
            ? { kind: 'shell', value: { ...saved.shell, titles: !saved.shell.titles } }
            : {
                kind: 'message_predictions',
                settings: { ...saved.predictions, enabled: !saved.predictions.enabled },
              },
      );
    },
    language({ request, preference }: { request: GeneralAction; preference: LanguagePreference }) {
      if (request.kind !== 'root' || facts()?.language === preference) return;
      return mutate(request, { kind: 'language', preference });
    },
    sandboxMode({
      request,
      mode,
    }: {
      request: GeneralAction;
      mode: SettingsAssistantPreferences['defaultSandboxMode'];
    }) {
      if (request.kind !== 'root' || facts()?.defaultSandboxMode === mode) return;
      return mutate(request, { kind: 'default_sandbox', mode });
    },
    bakaChoiceAutoExpire({
      request,
      value,
    }: {
      request: GeneralAction;
      value: BakaChoiceAutoExpire;
    }) {
      if (request.kind !== 'root' || (facts()?.bakaChoiceAutoExpire ?? 'off') === value) return;
      return mutate(request, { kind: 'baka_choice_auto_expire', value });
    },
    bakaWorkerPillsMode({ request, mode }: { request: GeneralAction; mode: BakaWorkerPillsMode }) {
      const saved = facts();
      if (!saved || request.kind !== 'root') return;
      if ((saved.bakaAppearance.workerPillsMode ?? 'off') === mode) return;
      return mutate(request, {
        kind: 'baka_appearance',
        bakaAppearance: {
          ...saved.bakaAppearance,
          workerPillsMode: mode,
        },
      });
    },
    editShell({
      request,
      change,
    }: {
      request: GeneralAction;
      change: { preference?: 'auto' | 'git_bash'; executable?: string };
    }) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'shell') return;
      const next = { ...form, ...change };
      if (change.preference === 'auto' && change.executable === undefined) {
        next.executable = form.basis.shell.executable;
      } else if (
        change.preference === 'git_bash' &&
        change.executable === undefined &&
        !form.executable.trim()
      ) {
        next.executable = (form.basis.gitBashCandidates ?? [])[0] ?? '';
      }
      editor.set(next);
    },
    useGitBashCandidate({ request, executable }: { request: GeneralAction; executable: string }) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'shell') return;
      if (
        form.preference !== 'git_bash' ||
        !(form.basis.gitBashCandidates ?? []).includes(executable)
      )
        return;
      editor.set({ ...form, executable });
    },
    editName(request: GeneralAction, displayName: string) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'personalization') return;
      editor.set({ ...form, displayName });
    },
    editAvatar(request: GeneralAction, avatar: ProfileAvatar | null) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'personalization') return;
      editor.set({ ...form, avatar });
    },
    editPrompt(request: GeneralAction, prompt: string) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'compaction') return;
      editor.set({ ...form, prompt, useDefault: false });
    },
    useDefault(request: GeneralAction) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'compaction') return;
      editor.set({ ...form, prompt: form.basis.defaultCompactionPrompt, useDefault: true });
    },
    editPrediction(request: GeneralAction, change: PredictionEdit) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'predictions') return;
      editor.set({
        ...form,
        [change.field]: change.value,
        ...(change.field === 'prompt' ? { useDefault: false } : {}),
      });
    },
    restorePredictionPrompt(request: GeneralAction) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'predictions') return;
      editor.set({ ...form, prompt: form.basis.defaultPredictionPrompt, useDefault: true });
    },
    restorePredictions(request: GeneralAction) {
      const form = editor();
      if (!current(request) || disabled() || form?.kind !== 'predictions') return;
      editor.set({
        ...form,
        enabled: true,
        ordinarySessionsOnly: false,
        liveSamplePercent: '100',
        catchUpSamplePercent: '50',
        prompt: form.basis.defaultPredictionPrompt,
        useDefault: true,
        fallbackModel: null,
      });
    },
    save(request: GeneralAction) {
      const form = editor();
      if (!form || !current(request) || disabled() || !dirty()) return;
      if (request.kind === 'globalInstructions') {
        if (form.kind !== 'globalInstructions' || !form.document || form.document.conflict) return;
        const document = form.document;
        return operations.run(async () => {
          if (!current(request)) return;
          const result = await operations.mutate('agent', 'updateGlobalInstructions', {
            source: document.basis.source,
            revision: document.basis.revision,
            content: document.content,
          });
          await settleGlobal(result, form.id);
        });
      }
      if (
        form.kind === 'globalInstructions' ||
        form.kind === 'theme' ||
        form.kind === 'appIcon' ||
        form.kind === 'trayMenu' ||
        form.kind === 'promptTemplates'
      )
        return;
      if (form.kind === 'shell') {
        if (form.preference === 'git_bash' && !form.executable.trim()) {
          operations.report(new UiError('Select a Git Bash executable.'));
          return;
        }
        return mutate(
          request,
          {
            kind: 'shell',
            value: {
              ...form.basis.shell,
              preference: form.preference,
              executable: form.preference === 'git_bash' ? form.executable.trim() : '',
            },
          },
          form,
        );
      }
      if (form.kind === 'personalization') {
        return mutate(
          request,
          {
            kind: 'personalization',
            displayName: form.displayName,
            avatar: form.avatar,
          },
          form,
        );
      }
      if (form.kind === 'predictions') {
        let settings: MessagePredictionSettings;
        try {
          settings = predictionSettings(form);
        } catch (reason) {
          operations.report(reason);
          return;
        }
        return mutate(request, { kind: 'message_predictions', settings }, form);
      }
      if (!form.useDefault && !form.prompt.trim()) {
        operations.report(new UiError('Enter a compaction prompt or choose the Host default.'));
        return;
      }
      return mutate(
        request,
        { kind: 'compaction_prompt', prompt: form.useDefault ? null : form.prompt },
        form,
      );
    },
  };
}

export type GeneralSettingsOwner = ReturnType<typeof createGeneralSettings>;
