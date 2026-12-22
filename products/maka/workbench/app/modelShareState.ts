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

import { batch, cleanup, Clipboard, computed, signal } from 'nsh';
import type { Host, Input } from './host';
import { tr } from './locale';
import {
  buildShareScope,
  createShareDraft,
  editShareDraft,
  extractUriDelivery,
  isPlausibleModelShareUri,
  isShareDraftValid,
  normalizeModelShareUri,
  partitionProviderShares,
  resolveGrantExpiresAtMs,
  resolveTokenLimit,
  type ModelSharePreview,
  type ModelShareSourceSummary,
  type ModelSharesSnapshot,
  type ModelShareSummary,
  type ModelShareUriDelivery,
  type ShareDraft,
} from './modelShareCore';
import { settingsValue, type SettingsOperations } from './settingsOperations';
import { ActionPending, errorMessage, errorText, renderText } from './text';
import { toast } from './toastStore';

export type ShareDialogState =
  | {
      kind: 'form';
      draft: ShareDraft;
      submitting: boolean;
      error: string | null;
    }
  | {
      kind: 'link';
      delivery: ModelShareUriDelivery;
      reissued: boolean;
    }
  | {
      kind: 'link-missing';
      summary: ModelShareSummary;
      reissued: boolean;
    };

export interface ConnectDialogState {
  targetSourceId: string | null;
  expectedShareId: string | null;
  providerName: string | null;
  uri: string;
  previewing: boolean;
  preview: ModelSharePreview | null;
  previewError: string | null;
  connecting: boolean;
  connectError: string | null;
}

export type ShareRemovalTarget =
  | { kind: 'revoke-share'; share: ModelShareSummary }
  | { kind: 'remove-source'; source: ModelShareSourceSummary };

const INITIAL_RECONNECT_MS = 1_000;
const MAX_RECONNECT_MS = 15_000;
const PREVIEW_DEBOUNCE_MS = 220;

export function createModelShareSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  onConnected?: () => void,
) {
  const snapshot = signal<ModelSharesSnapshot>({ shares: [], sources: [] });
  const loaded = signal(false);
  const shareDialog = signal<ShareDialogState | null>(null);
  const connectDialog = signal<ConnectDialogState | null>(null);
  const removalTarget = signal<ShareRemovalTarget | null>(null);
  const copiedUri = signal(false);

  let alive = true;
  let isActive = false;
  let activationGeneration = 0;
  let watchGeneration = 0;
  let activeStream: { close(): Promise<void> } | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let previewTimer: ReturnType<typeof setTimeout> | null = null;
  let previewGeneration = 0;
  let copyResetTimer: ReturnType<typeof setTimeout> | null = null;

  const isCurrentActivation = (gen: number) =>
    alive && isActive && active() && gen === activationGeneration;

  const operationBlocked = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const clearPreviewTimer = () => {
    if (previewTimer !== null) {
      clearTimeout(previewTimer);
      previewTimer = null;
    }
  };

  const clearCopyResetTimer = () => {
    if (copyResetTimer !== null) {
      clearTimeout(copyResetTimer);
      copyResetTimer = null;
    }
  };

  const stopWatch = () => {
    watchGeneration += 1;
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    const stream = activeStream;
    activeStream = null;
    if (stream) {
      void stream.close().catch(() => {});
    }
  };

  const startWatch = (actGen: number, backoffMs = INITIAL_RECONNECT_MS) => {
    const generation = ++watchGeneration;
    void (async () => {
      try {
        const stream = await host.subscribe('settings', 'watchModelShares', {});
        if (!isCurrentActivation(actGen) || generation !== watchGeneration) {
          await stream.close().catch(() => {});
          return;
        }
        activeStream = stream;
        let nextBackoff = INITIAL_RECONNECT_MS;
        for (;;) {
          const item = await stream.next();
          if (!isCurrentActivation(actGen) || generation !== watchGeneration) break;
          if (item === null) break;
          nextBackoff = INITIAL_RECONNECT_MS;
          batch(() => {
            snapshot.set(item as ModelSharesSnapshot);
            loaded.set(true);
          });
        }
        if (activeStream === stream) activeStream = null;
        await stream.close().catch(() => {});
        if (isCurrentActivation(actGen) && generation === watchGeneration) {
          reconnectTimer = setTimeout(() => {
            reconnectTimer = null;
            if (isCurrentActivation(actGen) && generation === watchGeneration) {
              startWatch(actGen, Math.min(nextBackoff * 2, MAX_RECONNECT_MS));
            }
          }, nextBackoff);
        }
      } catch {
        if (isCurrentActivation(actGen) && generation === watchGeneration) {
          reconnectTimer = setTimeout(() => {
            reconnectTimer = null;
            if (isCurrentActivation(actGen) && generation === watchGeneration) {
              startWatch(actGen, Math.min(backoffMs * 2, MAX_RECONNECT_MS));
            }
          }, backoffMs);
        }
      }
    })();
  };

  const activate = () => {
    if (!alive || isActive) return;
    isActive = true;
    activationGeneration += 1;
    startWatch(activationGeneration);
  };

  const deactivate = () => {
    isActive = false;
    activationGeneration += 1;
    previewGeneration += 1;
    stopWatch();
    clearPreviewTimer();
    clearCopyResetTimer();
    batch(() => {
      shareDialog.set(null);
      connectDialog.set(null);
      removalTarget.set(null);
      copiedUri.set(false);
      snapshot.set({ shares: [], sources: [] });
      loaded.set(false);
    });
  };

  const refresh = () => {
    if (!alive || !isActive || !active()) return;
    stopWatch();
    startWatch(activationGeneration);
  };

  cleanup(() => {
    deactivate();
    alive = false;
  });

  const shares = computed(() => snapshot().shares);
  const sources = computed(() => snapshot().sources);
  const partitioned = computed(() => partitionProviderShares(shares()));
  const pendingInvites = computed(() => partitioned().pending);
  const connectedGrants = computed(() => partitioned().connected);
  const hasProviderShares = computed(
    () => pendingInvites().length > 0 || connectedGrants().length > 0,
  );

  const openCreate = (initialConnectionId: string | null, hasConnections = true) => {
    clearCopyResetTimer();
    copiedUri.set(false);
    shareDialog.set({
      kind: 'form',
      draft: createShareDraft(initialConnectionId, hasConnections),
      submitting: false,
      error: null,
    });
  };

  const openEdit = (share: ModelShareSummary) => {
    clearCopyResetTimer();
    copiedUri.set(false);
    shareDialog.set({
      kind: 'form',
      draft: editShareDraft(share),
      submitting: false,
      error: null,
    });
  };

  const updateDraft = (updater: (draft: ShareDraft) => ShareDraft) => {
    const current = shareDialog();
    if (!current || current.kind !== 'form' || current.submitting) return;
    shareDialog.set({
      ...current,
      draft: updater(current.draft),
      error: null,
    });
  };

  const closeShareDialog = () => {
    const current = shareDialog();
    if (current?.kind === 'form' && current.submitting) return;
    clearCopyResetTimer();
    copiedUri.set(false);
    shareDialog.set(null);
  };

  const runInviteWithProgress = async <
    M extends 'createModelShareInvite' | 'reissueModelShareInvite',
  >(
    method: M,
    input: Input<'settings', M>,
  ): Promise<{ summary: ModelShareSummary; delivery: ModelShareUriDelivery | null }> => {
    const mutation = await host.beginSetting('settings', method, input, null);
    let delivery: ModelShareUriDelivery | null = null;
    for (;;) {
      const event = await mutation.next();
      if (!event) throw new ActionPending();
      if (event.kind === 'not_dispatched') {
        throw new Error(tr('The share request was cancelled before it started.'));
      }
      if (event.kind === 'progress') {
        const parsed = extractUriDelivery(event.value);
        if (parsed) delivery = parsed;
        continue;
      }
      const summary = settingsValue(event.reply) as ModelShareSummary;
      return { summary, delivery };
    }
  };

  const submitShareDialog = async () => {
    const current = shareDialog();
    if (!current || current.kind !== 'form' || current.submitting || operationBlocked()) return;
    const { draft } = current;
    const tokenLimit = resolveTokenLimit(draft);
    if (draft.tokenPreset === 'custom' && tokenLimit === null) return;
    if (!isShareDraftValid(draft)) {
      shareDialog.set({
        ...current,
        error: tr('Select at least one model or external agent to share.'),
      });
      return;
    }
    const gen = activationGeneration;
    const scope = buildShareScope(draft);
    const trimmedNote = draft.note.trim();
    const grantExpiresAtMs = resolveGrantExpiresAtMs(draft.expiryPreset, Date.now());
    shareDialog.set({ ...current, submitting: true, error: null });

    let executed = false;
    let pendingOutcome = false;
    let failure: string | null = null;
    let createdSummary: ModelShareSummary | null = null;
    let createdDelivery: ModelShareUriDelivery | null = null;

    await operations.run(async () => {
      executed = true;
      try {
        if (draft.mode === 'create') {
          const input = {
            scope,
            ...(tokenLimit != null ? { tokenLimit } : {}),
            ...(trimmedNote ? { note: trimmedNote } : {}),
            ...(grantExpiresAtMs !== undefined && grantExpiresAtMs !== null
              ? { grantExpiresAtMs }
              : {}),
          };
          const { summary, delivery } = await runInviteWithProgress(
            'createModelShareInvite',
            input,
          );
          createdSummary = summary;
          createdDelivery = delivery;
        } else if (draft.shareId) {
          const input: Record<string, unknown> = {
            shareId: draft.shareId,
            scope,
            note: trimmedNote,
          };
          if (tokenLimit !== undefined) input.tokenLimit = tokenLimit;
          if (grantExpiresAtMs !== undefined) {
            input.grantExpiresAtMs = grantExpiresAtMs;
          }
          await operations.mutate('settings', 'updateModelShare', input);
        }
      } catch (reason) {
        if (reason instanceof ActionPending) {
          pendingOutcome = true;
          throw reason;
        }
        failure = errorMessage(reason);
      }
    });

    if (!isCurrentActivation(gen)) return;
    if (!executed) {
      const latest = shareDialog();
      if (latest?.kind === 'form') {
        shareDialog.set({ ...latest, submitting: false });
      }
      return;
    }
    if (pendingOutcome) {
      shareDialog.set(null);
      return;
    }
    if (failure) {
      shareDialog.set({
        kind: 'form',
        draft,
        submitting: false,
        error: failure,
      });
      return;
    }
    if (draft.mode === 'create' && createdSummary) {
      clearCopyResetTimer();
      copiedUri.set(false);
      if (createdDelivery) {
        shareDialog.set({
          kind: 'link',
          delivery: createdDelivery,
          reissued: false,
        });
      } else {
        shareDialog.set({
          kind: 'link-missing',
          summary: createdSummary,
          reissued: false,
        });
      }
      return;
    }
    shareDialog.set(null);
  };

  const reissueInvite = async (share: ModelShareSummary) => {
    if (operationBlocked()) return;
    const gen = activationGeneration;
    let executed = false;
    let pendingOutcome = false;
    let reissuedSummary: ModelShareSummary | null = null;
    let delivery: ModelShareUriDelivery | null = null;
    await operations.run(async () => {
      executed = true;
      try {
        const result = await runInviteWithProgress('reissueModelShareInvite', {
          shareId: share.shareId,
        });
        reissuedSummary = result.summary;
        delivery = result.delivery;
      } catch (reason) {
        if (reason instanceof ActionPending) {
          pendingOutcome = true;
        }
        throw reason;
      }
    });
    if (!isCurrentActivation(gen) || !executed) return;
    if (pendingOutcome) {
      if (shareDialog()?.kind === 'link-missing') shareDialog.set(null);
      return;
    }
    if (!reissuedSummary) return;
    clearCopyResetTimer();
    copiedUri.set(false);
    if (delivery) {
      shareDialog.set({
        kind: 'link',
        delivery,
        reissued: true,
      });
    } else {
      shareDialog.set({
        kind: 'link-missing',
        summary: reissuedSummary,
        reissued: true,
      });
    }
  };

  const copyShareUri = async (uri: string) => {
    const gen = activationGeneration;
    try {
      const outcome = await Clipboard.writeText(uri);
      if (!isCurrentActivation(gen)) return;
      if (outcome === 'failed') {
        toast.show({
          id: 'model-share.copy',
          tone: 'danger',
          message: tr('Could not copy to the clipboard.'),
        });
        return;
      }
      copiedUri.set(true);
      clearCopyResetTimer();
      copyResetTimer = setTimeout(() => {
        copyResetTimer = null;
        if (isCurrentActivation(gen)) copiedUri.set(false);
      }, 2_000);
    } catch (reason) {
      if (!isCurrentActivation(gen)) return;
      toast.show({
        id: 'model-share.copy',
        tone: 'danger',
        message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
      });
    }
  };

  const openConnect = (targetSource?: ModelShareSourceSummary | null) => {
    clearPreviewTimer();
    previewGeneration += 1;
    connectDialog.set({
      targetSourceId: targetSource?.sourceId ?? null,
      expectedShareId: targetSource?.shareId ?? null,
      providerName: targetSource?.providerName ?? null,
      uri: '',
      previewing: false,
      preview: null,
      previewError: null,
      connecting: false,
      connectError: null,
    });
  };

  const closeConnect = () => {
    const current = connectDialog();
    if (current?.connecting) return;
    clearPreviewTimer();
    previewGeneration += 1;
    connectDialog.set(null);
  };

  const runPreview = (rawUri: string) => {
    const normalized = normalizeModelShareUri(rawUri);
    const current = connectDialog();
    if (!current || current.connecting) return;
    if (!normalized) {
      previewGeneration += 1;
      connectDialog.set({
        ...current,
        previewing: false,
        preview: null,
        previewError: null,
        connectError: null,
      });
      return;
    }
    if (!isPlausibleModelShareUri(normalized)) {
      previewGeneration += 1;
      connectDialog.set({
        ...current,
        previewing: false,
        preview: null,
        previewError: tr('Paste a valid maka://model/… link.'),
        connectError: null,
      });
      return;
    }
    const actGen = activationGeneration;
    const gen = ++previewGeneration;
    connectDialog.set({
      ...current,
      previewing: true,
      previewError: null,
      connectError: null,
    });
    void (async () => {
      try {
        const preview = (await host.query('settings', 'previewModelShare', {
          uri: normalized,
        })) as ModelSharePreview;
        if (!isCurrentActivation(actGen) || gen !== previewGeneration) return;
        const latest = connectDialog();
        if (!latest || latest.connecting) return;
        connectDialog.set({
          ...latest,
          previewing: false,
          preview,
          previewError: null,
        });
      } catch (reason) {
        if (!isCurrentActivation(actGen) || gen !== previewGeneration) return;
        const latest = connectDialog();
        if (!latest || latest.connecting) return;
        connectDialog.set({
          ...latest,
          previewing: false,
          preview: null,
          previewError: errorMessage(reason),
        });
      }
    })();
  };

  const setConnectUri = (uri: string) => {
    const current = connectDialog();
    if (!current || current.connecting) return;
    clearPreviewTimer();
    previewGeneration += 1;
    connectDialog.set({
      ...current,
      uri,
      previewing: false,
      preview: null,
      previewError: null,
      connectError: null,
    });
    if (!uri.trim()) return;
    const actGen = activationGeneration;
    previewTimer = setTimeout(() => {
      previewTimer = null;
      if (isCurrentActivation(actGen)) runPreview(uri);
    }, PREVIEW_DEBOUNCE_MS);
  };

  const submitConnect = async () => {
    const current = connectDialog();
    if (!current || current.connecting || operationBlocked()) return;
    clearPreviewTimer();
    previewGeneration += 1;
    const normalized = normalizeModelShareUri(current.uri);
    if (!isPlausibleModelShareUri(normalized)) {
      connectDialog.set({
        ...current,
        previewing: false,
        connectError: tr('Paste a valid maka://model/… link.'),
      });
      return;
    }
    if (current.preview?.isSelf) {
      connectDialog.set({
        ...current,
        previewing: false,
        connectError: tr('This link was created on this server.'),
      });
      return;
    }
    if (current.preview?.expired) {
      connectDialog.set({
        ...current,
        previewing: false,
        connectError: tr('This share link has expired. Ask the owner to reissue a new link.'),
      });
      return;
    }
    if (
      current.expectedShareId &&
      current.preview &&
      current.preview.shareId !== current.expectedShareId
    ) {
      connectDialog.set({
        ...current,
        previewing: false,
        connectError: tr('This link belongs to a different share.'),
      });
      return;
    }

    const gen = activationGeneration;
    connectDialog.set({ ...current, previewing: false, connecting: true, connectError: null });
    let executed = false;
    let failure: string | null = null;
    await operations.run(async () => {
      executed = true;
      try {
        const input = current.expectedShareId ? { expectedShareId: current.expectedShareId } : {};
        await operations.mutate('settings', 'connectModelShare', input, normalized);
      } catch (reason) {
        failure = errorMessage(reason);
      }
    });
    if (!isCurrentActivation(gen)) return;
    if (!executed) {
      const latest = connectDialog();
      if (latest) {
        connectDialog.set({ ...latest, connecting: false });
      }
      return;
    }
    if (failure) {
      const latest = connectDialog();
      if (latest) {
        connectDialog.set({
          ...latest,
          connecting: false,
          connectError: failure,
        });
      }
      return;
    }
    connectDialog.set(null);
    onConnected?.();
  };

  const confirmRemove = (target: ShareRemovalTarget) => {
    if (operationBlocked()) return;
    removalTarget.set(target);
  };

  const cancelRemove = () => {
    if (operations.busy()) return;
    removalTarget.set(null);
  };

  const executeRemove = async () => {
    const target = removalTarget();
    if (!target || operationBlocked()) return;
    const gen = activationGeneration;
    let executed = false;
    await operations.run(async () => {
      executed = true;
      if (target.kind === 'revoke-share') {
        await operations.mutate('settings', 'revokeModelShare', {
          shareId: target.share.shareId,
        });
      } else {
        await operations.mutate('settings', 'removeModelShareSource', {
          sourceId: target.source.sourceId,
        });
      }
    });
    if (!isCurrentActivation(gen) || !executed) return;
    if (removalTarget() === target) removalTarget.set(null);
  };

  return {
    loaded,
    shares,
    sources,
    pendingInvites,
    connectedGrants,
    hasProviderShares,
    shareDialog,
    connectDialog,
    removalTarget,
    copiedUri,
    operationBlocked,
    activate,
    deactivate,
    refresh,
    openCreate,
    openEdit,
    updateDraft,
    closeShareDialog,
    submitShareDialog,
    reissueInvite,
    copyShareUri,
    openConnect,
    closeConnect,
    setConnectUri,
    previewConnectNow: () => {
      clearPreviewTimer();
      const current = connectDialog();
      if (current) runPreview(current.uri);
    },
    submitConnect,
    confirmRemove,
    cancelRemove,
    executeRemove,
  };
}

export type ModelShareSettingsOwner = ReturnType<typeof createModelShareSettings>;
