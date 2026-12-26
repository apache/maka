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

import { signal, Storage } from 'nsh';
import type { BakaAvatarState } from './bakaAvatarState';

export type BakaAvatarPresetId = 'orange-cat' | 'pixel-bot' | 'moon-spirit' | 'leaf-sprout';

export type BakaAvatarSource =
  | { readonly kind: 'default' }
  | { readonly kind: 'preset'; readonly presetId: BakaAvatarPresetId }
  | {
      readonly kind: 'image';
      readonly dataUri: string;
      readonly label?: string;
    };

export type BakaMotionStyle = 'default' | 'still' | 'breathe' | 'nod' | 'hop' | 'shake';

export type BakaStateMotionConfig = {
  readonly enabled: boolean;
  readonly style: BakaMotionStyle;
  /** Multiplier in [0.25, 1.5]; 1.0 is the built-in baseline intensity. */
  readonly intensity: number;
};

export type BakaAppearanceState = {
  readonly source: BakaAvatarSource;
  readonly motions: Readonly<Record<BakaAvatarState, BakaStateMotionConfig>>;
  readonly allowAutoCustomize: boolean;
};

export const BAKA_AVATAR_STATES: readonly BakaAvatarState[] = [
  'idle',
  'thinking',
  'waiting-for-you',
  'has-news',
  'failed',
];

export const BAKA_MOTION_STYLES: readonly BakaMotionStyle[] = [
  'default',
  'still',
  'breathe',
  'nod',
  'hop',
  'shake',
];

export const BAKA_AVATAR_PRESETS: readonly {
  readonly id: BakaAvatarPresetId;
  readonly nameZh: string;
  readonly nameEn: string;
  readonly recommendedThinking: BakaMotionStyle;
}[] = [
  {
    id: 'orange-cat',
    nameZh: '橘猫',
    nameEn: 'Orange Cat',
    recommendedThinking: 'nod',
  },
  {
    id: 'pixel-bot',
    nameZh: '像素机',
    nameEn: 'Pixel Bot',
    recommendedThinking: 'breathe',
  },
  {
    id: 'moon-spirit',
    nameZh: '月牙灵',
    nameEn: 'Moon Spirit',
    recommendedThinking: 'breathe',
  },
  {
    id: 'leaf-sprout',
    nameZh: '嫩芽',
    nameEn: 'Sprout',
    recommendedThinking: 'hop',
  },
];

export function defaultBakaMotions(): Record<BakaAvatarState, BakaStateMotionConfig> {
  return {
    idle: { enabled: true, style: 'default', intensity: 1 },
    thinking: { enabled: true, style: 'default', intensity: 1 },
    'waiting-for-you': { enabled: true, style: 'default', intensity: 1 },
    'has-news': { enabled: true, style: 'default', intensity: 1 },
    failed: { enabled: true, style: 'default', intensity: 1 },
  };
}

export function defaultBakaAppearance(): BakaAppearanceState {
  return {
    source: { kind: 'default' },
    motions: defaultBakaMotions(),
    allowAutoCustomize: false,
  };
}

const VALID_PRESETS = new Set<string>(BAKA_AVATAR_PRESETS.map((p) => p.id));
const VALID_STYLES = new Set<string>(BAKA_MOTION_STYLES);

function clampIntensity(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 1;
  return Math.max(0.25, Math.min(1.5, Math.round(value * 20) / 20));
}

export function parseBakaAppearance(raw: unknown): BakaAppearanceState {
  const base = defaultBakaAppearance();
  if (!raw || typeof raw !== 'object') return base;
  const obj = raw as Record<string, unknown>;

  let source: BakaAvatarSource = base.source;
  const rawSource = obj.source as Record<string, unknown> | undefined;
  if (rawSource && typeof rawSource === 'object') {
    if (
      rawSource.kind === 'preset' &&
      typeof rawSource.presetId === 'string' &&
      VALID_PRESETS.has(rawSource.presetId)
    ) {
      source = { kind: 'preset', presetId: rawSource.presetId as BakaAvatarPresetId };
    } else if (
      rawSource.kind === 'image' &&
      typeof rawSource.dataUri === 'string' &&
      rawSource.dataUri.startsWith('data:image/')
    ) {
      source = {
        kind: 'image',
        dataUri: rawSource.dataUri,
        ...(typeof rawSource.label === 'string' && rawSource.label.trim()
          ? { label: rawSource.label.trim() }
          : {}),
      };
    }
  }

  const motions = defaultBakaMotions();
  const rawMotions = obj.motions as Record<string, unknown> | undefined;
  if (rawMotions && typeof rawMotions === 'object') {
    for (const state of BAKA_AVATAR_STATES) {
      const entry = rawMotions[state] as Record<string, unknown> | undefined;
      if (!entry || typeof entry !== 'object') continue;
      motions[state] = {
        enabled: typeof entry.enabled === 'boolean' ? entry.enabled : true,
        style:
          typeof entry.style === 'string' && VALID_STYLES.has(entry.style)
            ? (entry.style as BakaMotionStyle)
            : 'default',
        intensity: clampIntensity(entry.intensity),
      };
    }
  }

  const allowAutoCustomize =
    typeof obj.allowAutoCustomize === 'boolean' ? obj.allowAutoCustomize : false;

  return { source, motions, allowAutoCustomize };
}

export function sameBakaAppearance(a: BakaAppearanceState, b: BakaAppearanceState): boolean {
  if (a.allowAutoCustomize !== b.allowAutoCustomize) return false;
  if (a.source.kind !== b.source.kind) return false;
  if (a.source.kind === 'preset' && b.source.kind === 'preset') {
    if (a.source.presetId !== b.source.presetId) return false;
  } else if (a.source.kind === 'image' && b.source.kind === 'image') {
    if (a.source.dataUri !== b.source.dataUri || a.source.label !== b.source.label) return false;
  }
  for (const state of BAKA_AVATAR_STATES) {
    const ma = a.motions[state];
    const mb = b.motions[state];
    if (ma.enabled !== mb.enabled || ma.style !== mb.style || ma.intensity !== mb.intensity) {
      return false;
    }
  }
  return true;
}

const STORAGE_KEY = 'baka-appearance-v1';
const UNDO_LIMIT = 30;

function createBakaAppearanceOwner() {
  const current = signal<BakaAppearanceState>(defaultBakaAppearance());
  const history = signal<BakaAppearanceState[]>([]);
  let loaded = false;
  let userMutated = false;

  const persist = (state: BakaAppearanceState) => {
    void Storage.setItem(STORAGE_KEY, JSON.stringify(state)).catch(() => undefined);
  };

  const commit = (next: BakaAppearanceState) => {
    const prev = current();
    if (sameBakaAppearance(prev, next)) return;
    userMutated = true;
    history.set([...history(), prev].slice(-UNDO_LIMIT));
    current.set(next);
    persist(next);
  };

  return {
    state: current,
    source: () => current().source,
    motionFor: (state: BakaAvatarState): BakaStateMotionConfig => current().motions[state],
    allowAutoCustomize: () => current().allowAutoCustomize,
    canUndo: () => history().length > 0,
    isDefault: () => sameBakaAppearance(current(), defaultBakaAppearance()),
    setSource(source: BakaAvatarSource) {
      commit({ ...current(), source });
    },
    setStateMotion(state: BakaAvatarState, patch: Partial<BakaStateMotionConfig>) {
      const prev = current();
      const prevMotion = prev.motions[state];
      const nextMotion: BakaStateMotionConfig = {
        enabled: patch.enabled ?? prevMotion.enabled,
        style: patch.style ?? prevMotion.style,
        intensity:
          patch.intensity !== undefined ? clampIntensity(patch.intensity) : prevMotion.intensity,
      };
      commit({
        ...prev,
        motions: {
          ...prev.motions,
          [state]: nextMotion,
        },
      });
    },
    applyDesignBundle(source: BakaAvatarSource, thinkingStyle: BakaMotionStyle) {
      const prev = current();
      commit({
        ...prev,
        source,
        motions: {
          ...prev.motions,
          thinking: {
            ...prev.motions.thinking,
            enabled: thinkingStyle !== 'still',
            style: thinkingStyle,
          },
        },
      });
    },
    setAllowAutoCustomize(value: boolean) {
      commit({ ...current(), allowAutoCustomize: value });
    },
    undo() {
      const list = history();
      if (list.length === 0) return;
      const previous = list[list.length - 1]!;
      history.set(list.slice(0, -1));
      current.set(previous);
      persist(previous);
    },
    resetToDefault() {
      commit(defaultBakaAppearance());
    },
    async initialize() {
      if (loaded) return;
      loaded = true;
      try {
        const raw = await Storage.getItem(STORAGE_KEY);
        if (!raw || userMutated) return;
        current.set(parseBakaAppearance(JSON.parse(raw)));
      } catch {
        // Ignore corrupt or unavailable storage; keep default silhouette.
      }
    },
  };
}

// Share one owner across bundled plugin UI VMs (Workbench + Settings).
const ownerSlot = Symbol.for('maka.baka.appearance-owner');
const shared = globalThis as typeof globalThis & {
  [ownerSlot]?: ReturnType<typeof createBakaAppearanceOwner>;
};
export const bakaAppearance = (shared[ownerSlot] ??= createBakaAppearanceOwner());
export const initializeBakaAppearance = () => bakaAppearance.initialize();
