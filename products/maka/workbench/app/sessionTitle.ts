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

export type SessionTitleLabels = {
  untitled: string;
  command: string;
  context: string;
  instructions: string;
  skills: string;
  forkPrefix: string;
};

const ZERO_WIDTH = /[\u200b\u2060-\u2064\ufeff]/g;
const CONTROL_OR_BIDI = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u206f]/g;
const PROMPT_WRAPPER_TAGS =
  /<\/?(?:command-name|command-message|command-args|skills_instructions|environment_context|app-context|user_instructions|user_shell_command|turn_aborted|collaboration_mode|goal_context)\b[^>]*>/gi;
const SUMMARY_LIMIT = 80;
const PROMPT_SUFFIX_PREFIXES = [
  '若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>',
];

function normalizeRaw(raw: string): string {
  return raw
    .normalize('NFC')
    .replace(ZERO_WIDTH, '')
    .replace(CONTROL_OR_BIDI, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function matchesPromptSuffix(content: string, unclosed: boolean, truncated = false): boolean {
  const trimmed = content.trim();
  if (!trimmed) return truncated && unclosed;
  if (!unclosed) return PROMPT_SUFFIX_PREFIXES.some((prefix) => trimmed.startsWith(prefix));
  if (!truncated && Array.from(trimmed).length < 4) return false;
  return PROMPT_SUFFIX_PREFIXES.some(
    (prefix) => trimmed.startsWith(prefix) || prefix.startsWith(trimmed),
  );
}

function stripPromptSuffix(text: string, truncated: boolean): string {
  let value = text;
  for (;;) {
    const match = /\s*【([^【】]*)】\s*$/u.exec(value);
    if (!match || !matchesPromptSuffix(match[1], false)) break;
    value = value.slice(0, match.index).trim();
  }
  // Stored titles are cut to a fixed budget, so an appended bracketed
  // instruction can arrive without its closing bracket.
  const open = value.lastIndexOf('【');
  if (
    open >= 0 &&
    !value.includes('】', open) &&
    matchesPromptSuffix(value.slice(open + 1), true, truncated)
  ) {
    value = value.slice(0, open).trim();
  }
  return value;
}

function stripMarkup(text: string): string {
  return text.replace(PROMPT_WRAPPER_TAGS, ' ').replace(/\s+/g, ' ').trim();
}

type GraphemeSegmenter = {
  segment(text: string): Iterable<{ segment: string }>;
};

const REGIONAL_INDICATOR = /\p{Regional_Indicator}/u;
const LETTER = /\p{L}/u;
const COMBINING_MARK = /\p{M}/u;
const EMOJI_MODIFIER = /\p{Emoji_Modifier}/u;
const EMOJI_TAG = /[\u{E0020}-\u{E007F}]/u;

type HangulSyllableType = 'L' | 'V' | 'T' | 'LV' | 'LVT';

function hangulSyllableType(char: string): HangulSyllableType | null {
  const codePoint = char.codePointAt(0);
  if (codePoint === undefined) return null;
  if (
    (codePoint >= 0x1100 && codePoint <= 0x115f) ||
    (codePoint >= 0xa960 && codePoint <= 0xa97c)
  ) {
    return 'L';
  }
  if (
    (codePoint >= 0x1160 && codePoint <= 0x11a7) ||
    (codePoint >= 0xd7b0 && codePoint <= 0xd7c6)
  ) {
    return 'V';
  }
  if (
    (codePoint >= 0x11a8 && codePoint <= 0x11ff) ||
    (codePoint >= 0xd7cb && codePoint <= 0xd7fb)
  ) {
    return 'T';
  }
  if (codePoint >= 0xac00 && codePoint <= 0xd7a3) {
    return (codePoint - 0xac00) % 28 === 0 ? 'LV' : 'LVT';
  }
  return null;
}

function joinsHangul(
  previous: HangulSyllableType | null,
  next: HangulSyllableType | null,
): boolean {
  if (!previous || !next) return false;
  switch (previous) {
    case 'L':
      return next === 'L' || next === 'V' || next === 'LV' || next === 'LVT';
    case 'V':
    case 'LV':
      return next === 'V' || next === 'T';
    case 'T':
    case 'LVT':
      return next === 'T';
    default:
      return false;
  }
}

// QuickJS lacks Intl.Segmenter; these linkers keep Indic conjuncts together.
const INDIC_LINKERS = new Set([
  '\u094d',
  '\u09cd',
  '\u0a4d',
  '\u0acd',
  '\u0b4d',
  '\u0bcd',
  '\u0c4d',
  '\u0ccd',
  '\u0d3b',
  '\u0d3c',
  '\u0d4d',
  '\u0dca',
  '\u0f84',
  '\u1039',
  '\u103a',
  '\u17d2',
  '\u1a60',
  '\u1b44',
  '\u1baa',
  '\u1bf2',
  '\u1bf3',
  '\ua806',
  '\ua82c',
  '\ua8c4',
  '\ua953',
  '\ua9c0',
  '\uaaf6',
  '\uabed',
  '\u10a3f',
  '\u11046',
  '\u11070',
  '\u1107f',
  '\u110b9',
  '\u11133',
  '\u11134',
  '\u111c0',
  '\u11235',
  '\u112ea',
  '\u1134d',
  '\u113ce',
  '\u11442',
  '\u11446',
  '\u114c2',
  '\u115bf',
  '\u1163f',
  '\u116b6',
  '\u1172b',
  '\u11839',
  '\u1193d',
  '\u1193e',
  '\u119e0',
  '\u11a34',
  '\u11a47',
  '\u11a99',
  '\u11c3f',
  '\u11d44',
  '\u11d45',
  '\u11d97',
  '\u11f41',
  '\u11f42',
]);
let graphemeSegmenter: GraphemeSegmenter | null | undefined;

function fallbackGraphemes(text: string): string[] {
  const chars = Array.from(text);
  const clusters: string[] = [];
  for (let index = 0; index < chars.length; ) {
    let cluster = chars[index++];
    if (REGIONAL_INDICATOR.test(cluster)) {
      if (index < chars.length && REGIONAL_INDICATOR.test(chars[index])) cluster += chars[index++];
      clusters.push(cluster);
      continue;
    }
    let linked = false;
    while (index < chars.length) {
      const next = chars[index];
      if (joinsHangul(hangulSyllableType(chars[index - 1]), hangulSyllableType(next))) {
        cluster += next;
        index++;
        continue;
      }
      if (next === '\u200d') {
        cluster += next;
        index++;
        if (index < chars.length) cluster += chars[index++];
        linked = false;
        continue;
      }
      if (
        next === '\u200c' ||
        COMBINING_MARK.test(next) ||
        EMOJI_MODIFIER.test(next) ||
        EMOJI_TAG.test(next)
      ) {
        cluster += next;
        index++;
        linked = INDIC_LINKERS.has(next);
        continue;
      }
      if (linked && LETTER.test(next)) {
        cluster += next;
        index++;
        linked = false;
        continue;
      }
      break;
    }
    clusters.push(cluster);
  }
  return clusters;
}

function graphemeClusters(text: string): string[] {
  if (graphemeSegmenter === undefined) {
    const Segmenter = (
      Intl as unknown as {
        Segmenter?: new (
          locales?: string | string[],
          options?: { granularity: 'grapheme' },
        ) => GraphemeSegmenter;
      }
    ).Segmenter;
    graphemeSegmenter =
      typeof Segmenter === 'function'
        ? new Segmenter(undefined, { granularity: 'grapheme' })
        : null;
  }
  return graphemeSegmenter
    ? Array.from(graphemeSegmenter.segment(text), (part) => part.segment)
    : fallbackGraphemes(text);
}

function truncateSummary(text: string): string {
  if (Array.from(text).length <= SUMMARY_LIMIT) return text;
  const budget = SUMMARY_LIMIT - 1;
  let used = 0;
  let kept = '';
  for (const cluster of graphemeClusters(text)) {
    const length = Array.from(cluster).length;
    if (used + length > budget) break;
    kept += cluster;
    used += length;
  }
  return `${kept}…`;
}

// Persisted titles may keep the fork marker from the locale active at fork time.
const KNOWN_FORK_PREFIXES = [
  'Fork · ',
  '分支 · ',
  'Bifurcação · ',
  'Bifurcación · ',
  '분기 · ',
  'フォーク · ',
  'Abzweigung · ',
  'Ветка · ',
];

function forkPrefixOf(normalized: string, labels: SessionTitleLabels): string | null {
  const prefixes = [labels.forkPrefix, ...KNOWN_FORK_PREFIXES];
  return prefixes.find((prefix) => prefix && normalized.startsWith(prefix)) ?? null;
}

function cleanSessionTitle(raw: string, labels: SessionTitleLabels): string {
  const normalized = normalizeRaw(raw);
  if (!normalized) return labels.untitled;
  const forkPrefix = forkPrefixOf(normalized, labels);
  if (forkPrefix) {
    const rest = normalized.slice(forkPrefix.length);
    if (!rest.trim()) return labels.untitled;
    const cleaned = cleanSessionTitle(rest, labels);
    return cleaned === labels.untitled ? cleaned : `${forkPrefix}${cleaned}`;
  }
  const command = /^<command-name>\s*([^<]*?)\s*<\/command-name>/i.exec(normalized);
  const partialCommand = /^<command-name>\s*([^<]*)$/i.exec(normalized);
  if (command || partialCommand)
    return (command?.[1] ?? partialCommand?.[1] ?? '').trim() || labels.command;
  if (/^<skills_instructions\b/i.test(normalized)) return labels.skills;
  if (/^<(?:environment_context|app-context)\b/i.test(normalized)) return labels.context;
  if (/^<user_instructions\b/i.test(normalized)) return labels.instructions;
  const truncated = Array.from(normalized).length >= SUMMARY_LIMIT;
  return stripPromptSuffix(stripMarkup(normalized), truncated) || labels.untitled;
}

export function sessionTitleSummary(raw: string, labels: SessionTitleLabels): string {
  return truncateSummary(cleanSessionTitle(raw, labels));
}

export function sessionTitleFull(raw: string, labels: SessionTitleLabels): string {
  return cleanSessionTitle(raw, labels);
}
