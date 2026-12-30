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

export function elapsedDictationSeconds(began: number, now: number): number {
  return Math.floor((now - began) / 1000);
}

export type DictationVadBackend = 'silero_v5' | 'energy_fallback' | 'custom' | null;

export type DictationStreamEvent =
  | {
      seq: number;
      type: 'session_started';
      engineId: string;
      tier: string;
      vadBackend: DictationVadBackend;
      vadFallbackReason: string | null;
    }
  | {
      seq: number;
      type: 'speech_started';
      startMs: number;
    }
  | {
      seq: number;
      type: 'vad_endpoint';
      startMs: number;
      endMs: number;
      reason: string;
    }
  | {
      seq: number;
      type: 'partial';
      stablePrefix: string;
      unstableTail: string;
      partialSeq: number;
    }
  | {
      seq: number;
      type: 'endpoint';
      utteranceId: number;
      text: string;
      refined: boolean;
      startMs: number;
      endMs: number;
    }
  | {
      seq: number;
      type: 'final';
      text: string;
      refined: boolean;
    }
  | {
      seq: number;
      type: 'cancelled';
    }
  | {
      seq: number;
      type: 'failed';
      code: string;
      message: string;
    };

export interface LiveDictationPreview {
  streaming: boolean;
  vadBackend: DictationVadBackend;
  stableText: string;
  unstableTail: string;
  fullText: string;
  hasText: boolean;
  truncated: boolean;
  utteranceCount: number;
  finalized: boolean;
  cancelled: boolean;
  errorMessage: string | null;
}

export const DEFAULT_MAX_PREVIEW_CHARS = 4000;

export function emptyLiveDictationPreview(): LiveDictationPreview {
  return {
    streaming: false,
    vadBackend: null,
    stableText: '',
    unstableTail: '',
    fullText: '',
    hasText: false,
    truncated: false,
    utteranceCount: 0,
    finalized: false,
    cancelled: false,
    errorMessage: null,
  };
}

function isCjkOrIdeograph(ch: string): boolean {
  if (!ch) return false;
  const code = ch.codePointAt(0);
  if (code === undefined) return false;
  return (
    (code >= 0x3000 && code <= 0x303f) ||
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x3400 && code <= 0x4dbf) ||
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0xac00 && code <= 0xd7af) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xff00 && code <= 0xffef)
  );
}

const ATTACHING_PUNCTUATION = new Set([
  ',',
  '.',
  '!',
  '?',
  ';',
  ':',
  ')',
  ']',
  '}',
  '，',
  '。',
  '！',
  '？',
  '；',
  '：',
  '、',
  '）',
  '】',
  '》',
  '”',
  '’',
]);

function lastChar(text: string): string {
  if (!text) return '';
  const chars = Array.from(text);
  return chars[chars.length - 1] ?? '';
}

function firstChar(text: string): string {
  if (!text) return '';
  const cp = text.codePointAt(0);
  return cp === undefined ? '' : String.fromCodePoint(cp);
}

function needsSpaceBetween(left: string, right: string): boolean {
  if (!left || !right) return false;
  const prev = lastChar(left);
  const next = firstChar(right);
  if (!prev || !next) return false;
  if (/\s/.test(prev) || /\s/.test(next)) return false;
  if (ATTACHING_PUNCTUATION.has(next)) return false;
  if (isCjkOrIdeograph(prev) && isCjkOrIdeograph(next)) return false;
  return true;
}

/** Join multiple finalized utterances with CJK- and punctuation-aware spacing. */
export function joinDictationSegments(segments: readonly string[]): string {
  let out = '';
  for (const raw of segments) {
    const piece = raw.trim();
    if (!piece) continue;
    if (needsSpaceBetween(out, piece)) out += ' ';
    out += piece;
  }
  return out;
}

function parseVadBackend(value: unknown): DictationVadBackend {
  if (value === 'silero_v5' || value === 'energy_fallback' || value === 'custom') {
    return value;
  }
  return null;
}

export function parseDictationStreamEvent(raw: unknown): DictationStreamEvent | null {
  if (!raw || typeof raw !== 'object') return null;
  const obj = raw as Record<string, unknown>;
  const seq = typeof obj.seq === 'number' && Number.isFinite(obj.seq) ? obj.seq : -1;
  if (seq < 1 || typeof obj.type !== 'string') return null;

  switch (obj.type) {
    case 'session_started':
      return {
        seq,
        type: 'session_started',
        engineId: typeof obj.engineId === 'string' ? obj.engineId : '',
        tier: typeof obj.tier === 'string' ? obj.tier : '',
        vadBackend: parseVadBackend(obj.vadBackend),
        vadFallbackReason: typeof obj.vadFallbackReason === 'string' ? obj.vadFallbackReason : null,
      };
    case 'speech_started':
      return {
        seq,
        type: 'speech_started',
        startMs: typeof obj.startMs === 'number' && Number.isFinite(obj.startMs) ? obj.startMs : 0,
      };
    case 'vad_endpoint':
      return {
        seq,
        type: 'vad_endpoint',
        startMs: typeof obj.startMs === 'number' && Number.isFinite(obj.startMs) ? obj.startMs : 0,
        endMs: typeof obj.endMs === 'number' && Number.isFinite(obj.endMs) ? obj.endMs : 0,
        reason: typeof obj.reason === 'string' ? obj.reason : '',
      };
    case 'partial':
      return {
        seq,
        type: 'partial',
        stablePrefix: typeof obj.stablePrefix === 'string' ? obj.stablePrefix : '',
        unstableTail: typeof obj.unstableTail === 'string' ? obj.unstableTail : '',
        partialSeq:
          typeof obj.partialSeq === 'number' && Number.isFinite(obj.partialSeq)
            ? obj.partialSeq
            : 0,
      };
    case 'endpoint':
      return {
        seq,
        type: 'endpoint',
        utteranceId:
          typeof obj.utteranceId === 'number' && Number.isFinite(obj.utteranceId)
            ? obj.utteranceId
            : 0,
        text: typeof obj.text === 'string' ? obj.text : '',
        refined: Boolean(obj.refined),
        startMs: typeof obj.startMs === 'number' && Number.isFinite(obj.startMs) ? obj.startMs : 0,
        endMs: typeof obj.endMs === 'number' && Number.isFinite(obj.endMs) ? obj.endMs : 0,
      };
    case 'final':
      return {
        seq,
        type: 'final',
        text: typeof obj.text === 'string' ? obj.text : '',
        refined: Boolean(obj.refined),
      };
    case 'cancelled':
      return { seq, type: 'cancelled' };
    case 'failed':
      return {
        seq,
        type: 'failed',
        code: typeof obj.code === 'string' ? obj.code : 'dictation_failed',
        message: typeof obj.message === 'string' ? obj.message : '',
      };
    default:
      return null;
  }
}

function clampPreviewParts(
  stableText: string,
  unstableTail: string,
  maxChars: number,
): { stableText: string; unstableTail: string; truncated: boolean } {
  const safeMax = Math.max(16, maxChars);
  const stableChars = Array.from(stableText);
  const unstableChars = Array.from(unstableTail);
  const total = stableChars.length + unstableChars.length;
  if (total <= safeMax) {
    return { stableText, unstableTail, truncated: false };
  }

  // Always prioritize keeping the live trailing text visible by trimming from the oldest prefix.
  const keepBudget = safeMax - 1; // reserve 1 char for leading ellipsis '…'
  if (unstableChars.length >= keepBudget) {
    return {
      stableText: '',
      unstableTail: '…' + unstableChars.slice(unstableChars.length - keepBudget).join(''),
      truncated: true,
    };
  }
  const stableKeep = keepBudget - unstableChars.length;
  const trimmedStable =
    stableKeep > 0 ? '…' + stableChars.slice(stableChars.length - stableKeep).join('') : '…';
  return {
    stableText: trimmedStable,
    unstableTail,
    truncated: true,
  };
}

export interface StreamingDictationTracker {
  snapshot(): LiveDictationPreview;
  apply(event: DictationStreamEvent): LiveDictationPreview;
  applyRaw(raw: unknown): LiveDictationPreview | null;
  rollback(): LiveDictationPreview;
  reset(): LiveDictationPreview;
}

/**
 * Pure, framework-independent state machine for live streaming dictation events.
 *
 * Guarantees:
 * - Strictly monotonic `seq` ordering (duplicate / out-of-order events are ignored)
 * - Clean separation of `stableText` (committed utterances + monotonic stable prefix)
 *   and `unstableTail` (tentative active utterance tail)
 * - Automatic multi-utterance stitching on `endpoint` events
 * - Authoritative replacement on `final` and zero-residue rollback on `cancelled`
 * - Bounded preview length via `maxChars` so long sessions never bloat the UI
 */
export function createStreamingDictationTracker(options?: {
  maxChars?: number;
}): StreamingDictationTracker {
  const maxChars = options?.maxChars ?? DEFAULT_MAX_PREVIEW_CHARS;
  let streaming = false;
  let vadBackend: DictationVadBackend = null;
  let lastSeq = 0;
  let lastPartialSeq = 0;
  let committed: string[] = [];
  let activeStable = '';
  let activeUnstable = '';
  let finalizedText: string | null = null;
  let finalized = false;
  let cancelled = false;
  let errorMessage: string | null = null;

  const buildSnapshot = (): LiveDictationPreview => {
    if (cancelled) {
      return {
        streaming,
        vadBackend,
        stableText: '',
        unstableTail: '',
        fullText: '',
        hasText: false,
        truncated: false,
        utteranceCount: 0,
        finalized: false,
        cancelled: true,
        errorMessage: null,
      };
    }

    if (finalized) {
      const cleanFinal = (finalizedText ?? '').trim();
      const clamped = clampPreviewParts(cleanFinal, '', maxChars);
      return {
        streaming,
        vadBackend,
        stableText: clamped.stableText,
        unstableTail: '',
        fullText: clamped.stableText,
        hasText: cleanFinal.length > 0,
        truncated: clamped.truncated,
        utteranceCount: committed.length,
        finalized: true,
        cancelled: false,
        errorMessage,
      };
    }

    const committedText = joinDictationSegments(committed);
    const trimmedActiveStableStart = activeStable.trimStart();
    let stableText = committedText;
    if (trimmedActiveStableStart) {
      if (needsSpaceBetween(stableText, trimmedActiveStableStart)) {
        stableText += ' ';
      }
      stableText += trimmedActiveStableStart;
    }

    let unstableTail = activeUnstable;
    if (!stableText) {
      unstableTail = unstableTail.trimStart();
    } else if (unstableTail && needsSpaceBetween(stableText, unstableTail)) {
      unstableTail = ' ' + unstableTail;
    }

    // Never surface whitespace-only preview noise from empty silence frames.
    if (!stableText.trim() && !unstableTail.trim()) {
      stableText = '';
      unstableTail = '';
    }

    const clamped = clampPreviewParts(stableText, unstableTail, maxChars);
    const fullText = (clamped.stableText + clamped.unstableTail).trim();
    return {
      streaming,
      vadBackend,
      stableText: clamped.stableText,
      unstableTail: clamped.unstableTail,
      fullText,
      hasText: fullText.length > 0,
      truncated: clamped.truncated,
      utteranceCount: committed.length,
      finalized: false,
      cancelled: false,
      errorMessage,
    };
  };

  let current = buildSnapshot();

  const apply = (event: DictationStreamEvent): LiveDictationPreview => {
    if (finalized || cancelled) return current;
    if (event.seq <= lastSeq) return current;
    lastSeq = event.seq;

    switch (event.type) {
      case 'session_started':
        streaming = true;
        vadBackend = event.vadBackend;
        break;
      case 'speech_started':
      case 'vad_endpoint':
        break;
      case 'partial':
        if (event.partialSeq > 0 && event.partialSeq < lastPartialSeq) {
          return current;
        }
        if (event.partialSeq > 0) {
          lastPartialSeq = event.partialSeq;
        }
        if (!event.stablePrefix.trim() && !event.unstableTail.trim()) {
          return current;
        }
        activeStable = event.stablePrefix;
        activeUnstable = event.unstableTail;
        break;
      case 'endpoint': {
        const text = event.text.trim();
        if (text) {
          committed.push(text);
        }
        activeStable = '';
        activeUnstable = '';
        lastPartialSeq = 0;
        break;
      }
      case 'final':
        finalized = true;
        finalizedText = event.text.trim();
        activeStable = '';
        activeUnstable = '';
        lastPartialSeq = 0;
        break;
      case 'cancelled':
        cancelled = true;
        committed = [];
        activeStable = '';
        activeUnstable = '';
        finalizedText = null;
        lastPartialSeq = 0;
        errorMessage = null;
        break;
      case 'failed':
        activeUnstable = '';
        errorMessage = event.message || event.code;
        break;
    }

    current = buildSnapshot();
    return current;
  };

  const rollback = (): LiveDictationPreview => {
    cancelled = true;
    committed = [];
    activeStable = '';
    activeUnstable = '';
    finalizedText = null;
    finalized = false;
    lastPartialSeq = 0;
    errorMessage = null;
    current = buildSnapshot();
    return current;
  };

  const reset = (): LiveDictationPreview => {
    streaming = false;
    vadBackend = null;
    lastSeq = 0;
    lastPartialSeq = 0;
    committed = [];
    activeStable = '';
    activeUnstable = '';
    finalizedText = null;
    finalized = false;
    cancelled = false;
    errorMessage = null;
    current = buildSnapshot();
    return current;
  };

  return {
    snapshot: () => current,
    apply,
    applyRaw(raw: unknown) {
      const parsed = parseDictationStreamEvent(raw);
      return parsed ? apply(parsed) : null;
    },
    rollback,
    reset,
  };
}

export interface PreviewViewportOptions {
  /** Available horizontal width for the preview text in logical points/pixels. */
  widthPx: number;
  /** Font size in logical points/pixels. */
  fontSizePx: number;
  /** Maximum number of visual lines to keep in view (default 2). */
  maxLines: number;
}

export interface SlicedPreviewTail {
  stableText: string;
  unstableTail: string;
  headTrimmed: boolean;
}

function glyphWidthUnits(ch: string): number {
  const code = ch.codePointAt(0);
  if (code === undefined) return 0;
  if (isCjkOrIdeograph(ch) || code >= 0x1f000) return 2;
  return 1;
}

function isAsciiWordChar(ch: string): boolean {
  return /^[A-Za-z0-9]$/.test(ch);
}

/**
 * Anchors a live dictation preview to its trailing edge so long multi-sentence speech
 * trims from the oldest head with a leading `…` instead of letting CoreText ellipsis
 * cut off the live `unstableTail` the user is actively speaking.
 */
export function slicePreviewTailForViewport(
  stableText: string,
  unstableTail: string,
  options: PreviewViewportOptions,
): SlicedPreviewTail {
  const safeWidth = Math.max(120, options.widthPx);
  const safeFont = Math.max(10, options.fontSizePx);
  const safeLines = Math.max(1, options.maxLines);

  // Conservative 0.56em half-width factor + 10% wrap slack keeps wrapped text within
  // maxLines without relying on tail-truncating numberOfLines/textOverflow ellipsis.
  const unitsPerLine = Math.max(16, Math.floor((safeWidth / (safeFont * 0.56)) * 0.9));
  const totalBudget = Math.max(16, unitsPerLine * safeLines);

  const stableChars = Array.from(stableText);
  const unstableChars = Array.from(unstableTail);

  let totalUnits = 0;
  for (const ch of stableChars) totalUnits += glyphWidthUnits(ch);
  for (const ch of unstableChars) totalUnits += glyphWidthUnits(ch);

  if (totalUnits <= totalBudget) {
    return { stableText, unstableTail, headTrimmed: false };
  }

  // Reserve 2 half-width units for the leading '…' glyph.
  const keepBudget = Math.max(8, totalBudget - 2);

  let unstableUnits = 0;
  for (const ch of unstableChars) unstableUnits += glyphWidthUnits(ch);

  if (unstableUnits >= keepBudget) {
    let used = 0;
    let start = unstableChars.length;
    while (start > 0) {
      const w = glyphWidthUnits(unstableChars[start - 1]!);
      if (used + w > keepBudget) break;
      used += w;
      start -= 1;
    }
    const kept = unstableChars.slice(start).join('').replace(/^…+/, '').trimStart();
    return {
      stableText: '',
      unstableTail: '…' + kept,
      headTrimmed: true,
    };
  }

  const stableBudget = keepBudget - unstableUnits;
  let used = 0;
  let start = stableChars.length;
  while (start > 0) {
    const w = glyphWidthUnits(stableChars[start - 1]!);
    if (used + w > stableBudget) break;
    used += w;
    start -= 1;
  }

  // Avoid chopping an ASCII word in half at the leading ellipsis when a nearby word
  // boundary exists.
  if (
    start > 0 &&
    start < stableChars.length &&
    isAsciiWordChar(stableChars[start - 1]!) &&
    isAsciiWordChar(stableChars[start]!)
  ) {
    const limit = Math.min(stableChars.length, start + 12);
    for (let i = start; i < limit; i++) {
      if (/\s/.test(stableChars[i]!)) {
        let nextWord = i + 1;
        while (nextWord < stableChars.length && /\s/.test(stableChars[nextWord]!)) {
          nextWord += 1;
        }
        start = nextWord;
        break;
      }
    }
  }

  const keptStable = stableChars.slice(start).join('').replace(/^…+/, '').trimStart();
  return {
    stableText: keptStable ? '…' + keptStable : '…',
    unstableTail,
    headTrimmed: true,
  };
}
