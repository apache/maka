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

import { openUrl, platform, signal, untracked } from 'nsh';
import { appUpdater, type WhatsNewSnapshot } from './appUpdater';
import { currentLocale, tr } from './locale';
import { errorText, renderText } from './text';
import { toast } from './toastStore';
import { openSafeWhatsNewUrl, resolveWhatsNewNotes, summarizeReleaseNotes } from './whatsNewCore';

const AUTO_BANNER_SETTLE_MS = 1800;

export function createWhatsNewController(options?: {
  updater?: Pick<
    typeof appUpdater,
    'supported' | 'init' | 'whatsNew' | 'isInstalling' | 'dismissWhatsNew' | 'loadReleaseNotes'
  >;
  isTerminal?: () => boolean;
  getLocale?: () => string;
  settleMs?: number;
}) {
  const updater = options?.updater ?? appUpdater;
  const isTerminal = options?.isTerminal ?? (() => platform.idiom === 'terminal');
  const getLocale = options?.getLocale ?? currentLocale;
  const settleMs = options?.settleMs ?? AUTO_BANNER_SETTLE_MS;

  const panelOpen = signal(false);
  const loadingNotes = signal(false);
  const dismissedLocally = signal(false);
  const settled = signal(settleMs <= 0);
  const docks = signal<readonly { id: symbol; eligible: () => boolean }[]>([]);
  let settleTimer: ReturnType<typeof setTimeout> | null = null;
  let activeConsumers = 0;

  const init = () => {
    const off = updater.init();
    activeConsumers++;
    if (!settled() && settleTimer === null) {
      settleTimer = setTimeout(() => {
        settleTimer = null;
        settled.set(true);
      }, settleMs);
    }
    return () => {
      off();
      activeConsumers = Math.max(0, activeConsumers - 1);
      if (activeConsumers === 0 && settleTimer !== null) {
        clearTimeout(settleTimer);
        settleTimer = null;
      }
    };
  };

  const snapshot = (): WhatsNewSnapshot | null => updater.whatsNew();

  const notes = (): string => resolveWhatsNewNotes(snapshot(), getLocale()) ?? '';

  const highlights = (maxItems = 2): string[] => summarizeReleaseNotes(notes(), maxItems);

  const bannerVisible = (): boolean => {
    if (isTerminal() || !updater.supported) return false;
    if (!settled() || panelOpen() || dismissedLocally() || updater.isInstalling()) return false;
    return snapshot()?.shouldPresent === true && Boolean(notes());
  };

  const ensureNotesLoaded = () => {
    const current = snapshot();
    if (!current || current.notes || current.highlightsLocalized || loadingNotes()) return;
    loadingNotes.set(true);
    void updater.loadReleaseNotes().finally(() => {
      loadingNotes.set(false);
    });
  };

  const openPanel = () => {
    if (!snapshot()) return;
    panelOpen.set(true);
    ensureNotesLoaded();
  };

  const dismiss = () => {
    dismissedLocally.set(true);
    panelOpen.set(false);
    void updater.dismissWhatsNew();
  };

  const closePanel = () => {
    panelOpen.set(false);
    if (snapshot()?.shouldPresent) {
      dismissedLocally.set(true);
      void updater.dismissWhatsNew();
    }
  };

  const activeDockId = () => docks().find((entry) => entry.eligible())?.id ?? null;

  const registerDock = (eligible: () => boolean) => {
    const id = Symbol('whatsNewDock');
    docks.set([...untracked(docks), { id, eligible }]);
    return {
      claimed: () => activeDockId() === id,
      dispose: () => {
        docks.set(untracked(docks).filter((entry) => entry.id !== id));
      },
    };
  };

  return {
    init,
    snapshot,
    notes,
    highlights,
    bannerVisible,
    panelOpen,
    loadingNotes,
    hasDockedSlot: () => activeDockId() !== null,
    registerDock,
    openManual: openPanel,
    openFromBanner: openPanel,
    dismiss,
    closePanel,
  };
}

// Independent UI bundles (main shell + Settings plugin) share one What's New presenter controller.
const WHATS_NEW_KEY = Symbol.for('maka.whatsNew');
const shared = globalThis as {
  [WHATS_NEW_KEY]?: ReturnType<typeof createWhatsNewController>;
};

export const whatsNew = (shared[WHATS_NEW_KEY] ??= createWhatsNewController());

export function openReleaseNotesUrl(url: string | null | undefined): Promise<boolean> {
  return openSafeWhatsNewUrl(url, {
    open: openUrl,
    onFailure: (reason) => {
      const detail =
        reason !== undefined
          ? renderText(errorText(reason, 'Could not open link in browser.'))
          : '';
      toast.show({
        id: 'updater.release-notes',
        tone: 'danger',
        message: detail || tr('Could not open link in browser.'),
      });
    },
  });
}
