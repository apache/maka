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

import { parseHex, readable, toHex, type ResolvedTheme } from '@maka-agent/ui/tokens';

export type CodeTokenKind =
  | 'plain'
  | 'keyword'
  | 'type'
  | 'string'
  | 'number'
  | 'comment'
  | 'operator'
  | 'property';

export type CodeToken = {
  readonly text: string;
  readonly kind: CodeTokenKind;
};

export type CodePalette = Record<CodeTokenKind, string>;

const KEYWORDS = new Set([
  // TS / JS
  'async',
  'await',
  'break',
  'case',
  'catch',
  'class',
  'const',
  'continue',
  'default',
  'delete',
  'do',
  'else',
  'enum',
  'export',
  'extends',
  'false',
  'finally',
  'for',
  'from',
  'function',
  'if',
  'implements',
  'import',
  'in',
  'instanceof',
  'interface',
  'let',
  'new',
  'null',
  'of',
  'private',
  'protected',
  'public',
  'readonly',
  'return',
  'static',
  'super',
  'switch',
  'this',
  'throw',
  'true',
  'try',
  'type',
  'typeof',
  'undefined',
  'var',
  'void',
  'while',
  'yield',
  // Rust
  'as',
  'crate',
  'dyn',
  'fn',
  'impl',
  'loop',
  'match',
  'mod',
  'move',
  'mut',
  'pub',
  'ref',
  'self',
  'Self',
  'struct',
  'trait',
  'unsafe',
  'use',
  'where',
  'Some',
  'None',
  'Ok',
  'Err',
  // Python / Go / SQL
  'and',
  'def',
  'elif',
  'except',
  'False',
  'func',
  'go',
  'defer',
  'chan',
  'select',
  'SELECT',
  'FROM',
  'WHERE',
  'JOIN',
  'LEFT',
  'INNER',
  'GROUP',
  'ORDER',
  'BY',
  'LIMIT',
  'INSERT',
  'UPDATE',
  'DELETE',
  'INTO',
  'VALUES',
  'SET',
  'AND',
  'OR',
  'NOT',
  'NULL',
  'AS',
  'ON',
  'True',
  'lambda',
  'not',
  'or',
  'pass',
  'raise',
  'with',
  'package',
  'range',
  'map',
]);

const BUILTIN_TYPES = new Set([
  'Array',
  'Boolean',
  'Map',
  'Number',
  'Object',
  'Promise',
  'Record',
  'Set',
  'String',
  'Result',
  'Option',
  'Vec',
  'Arc',
  'Mutex',
  'Box',
  'usize',
  'isize',
  'u8',
  'u16',
  'u32',
  'u64',
  'i8',
  'i16',
  'i32',
  'i64',
  'f32',
  'f64',
  'bool',
  'str',
  'int',
  'float',
  'string',
  'number',
  'boolean',
  'unknown',
  'never',
  'any',
]);

function glazeColor(
  hue: number,
  chroma: number,
  lightness: number,
  bgHex: string,
  minRatio: number,
): string {
  const raw = toHex([lightness, chroma, hue]);
  return readable(raw, bgHex, minRatio);
}

/**
 * Resolves a low-chroma printed-glaze syntax palette in OKLCH, contrast-audited
 * against the exact backing code-well background (>= 4.5:1 normal, >= 7.0:1 highContrast).
 */
export function resolveCodePalette(
  theme: ResolvedTheme,
  wellBgHex: string,
  dimmed = false,
): CodePalette {
  const minRatio = theme.highContrast ? 7.0 : 4.5;
  const dark = theme.dark;
  const accentParsed = parseHex(theme.colors.accent);
  const accentHue = accentParsed ? accentParsed[2] : 252;

  if (dimmed) {
    const baseMuted = readable(theme.colors.muted, wellBgHex, minRatio);
    const softAccent = glazeColor(accentHue, 0.045, dark ? 0.68 : 0.44, wellBgHex, minRatio);
    const softWarm = glazeColor(55, 0.04, dark ? 0.68 : 0.44, wellBgHex, minRatio);
    return {
      plain: baseMuted,
      keyword: softAccent,
      type: softAccent,
      string: glazeColor(152, 0.045, dark ? 0.68 : 0.42, wellBgHex, minRatio),
      number: softWarm,
      comment: baseMuted,
      operator: baseMuted,
      property: baseMuted,
    };
  }

  const baseChroma = theme.highContrast ? 0.14 : dark ? 0.105 : 0.115;
  const l = dark ? 0.77 : 0.42;

  return {
    plain: readable(theme.colors.text, wellBgHex, minRatio),
    keyword: glazeColor(285, baseChroma, dark ? 0.78 : 0.43, wellBgHex, minRatio),
    type: glazeColor(accentHue, baseChroma, l, wellBgHex, minRatio),
    string: glazeColor(152, baseChroma * 0.95, dark ? 0.77 : 0.4, wellBgHex, minRatio),
    number: glazeColor(52, baseChroma * 1.05, dark ? 0.78 : 0.44, wellBgHex, minRatio),
    comment: readable(theme.colors.muted, wellBgHex, minRatio),
    operator: readable(theme.colors.secondary, wellBgHex, minRatio),
    property: glazeColor(210, baseChroma * 0.85, dark ? 0.79 : 0.42, wellBgHex, minRatio),
  };
}

function isIdentStart(ch: string): boolean {
  return (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') || ch === '_' || ch === '$';
}

function isIdentPart(ch: string): boolean {
  return isIdentStart(ch) || (ch >= '0' && ch <= '9');
}

function isDigit(ch: string): boolean {
  return ch >= '0' && ch <= '9';
}

/**
 * Lightweight, zero-dependency, deterministic single-line code tokenizer for
 * TS/JS, Rust, Python, Go, SQL, JSON, and shell snippets.
 */
export function tokenizeCodeLine(line: string, language?: string): CodeToken[] {
  if (!line) return [];
  const lang = (language ?? '').toLowerCase();
  const hashComment =
    lang === 'python' || lang === 'py' || lang === 'bash' || lang === 'sh' || lang === 'yaml';
  const sqlComment = lang === 'sql';
  const tokens: CodeToken[] = [];

  const push = (kind: CodeTokenKind, text: string) => {
    if (!text) return;
    const prev = tokens[tokens.length - 1];
    if (prev && prev.kind === kind) {
      tokens[tokens.length - 1] = { kind, text: prev.text + text };
    } else {
      tokens.push({ kind, text });
    }
  };

  let i = 0;
  const len = line.length;
  while (i < len) {
    const ch = line[i]!;
    const next = i + 1 < len ? line[i + 1]! : '';

    // Line comments
    if (
      (ch === '/' && next === '/') ||
      (hashComment && ch === '#') ||
      (sqlComment && ch === '-' && next === '-')
    ) {
      push('comment', line.slice(i));
      break;
    }

    // Block comment fragment on single line
    if (ch === '/' && next === '*') {
      const end = line.indexOf('*/', i + 2);
      if (end === -1) {
        push('comment', line.slice(i));
        break;
      }
      push('comment', line.slice(i, end + 2));
      i = end + 2;
      continue;
    }

    // Strings ('...', "...", `...`)
    if (ch === '"' || ch === "'" || ch === '`') {
      const quote = ch;
      let j = i + 1;
      while (j < len) {
        if (line[j] === '\\' && j + 1 < len) {
          j += 2;
          continue;
        }
        if (line[j] === quote) {
          j += 1;
          break;
        }
        j += 1;
      }
      // JSON property key ("key":)
      let k = j;
      while (k < len && line[k] === ' ') k += 1;
      const isJsonKey = quote === '"' && line[k] === ':';
      push(isJsonKey ? 'property' : 'string', line.slice(i, j));
      i = j;
      continue;
    }

    // Numbers (hex, float, int, duration/unit suffix)
    if (isDigit(ch) || (ch === '.' && isDigit(next))) {
      let j = i + 1;
      if (ch === '0' && (next === 'x' || next === 'X' || next === 'b' || next === 'B')) {
        j += 1;
        while (j < len && /[0-9a-fA-F_]/.test(line[j]!)) j += 1;
      } else {
        while (j < len && /[0-9._eE]/.test(line[j]!)) j += 1;
      }
      push('number', line.slice(i, j));
      i = j;
      continue;
    }

    // Identifiers, keywords, types, properties
    if (isIdentStart(ch)) {
      let j = i + 1;
      while (j < len && isIdentPart(line[j]!)) j += 1;
      const word = line.slice(i, j);
      const prevChar = i > 0 ? line[i - 1]! : '';
      let k = j;
      while (k < len && line[k] === ' ') k += 1;
      const afterChar = k < len ? line[k]! : '';

      if (KEYWORDS.has(word)) {
        push('keyword', word);
      } else if (
        BUILTIN_TYPES.has(word) ||
        (/^[A-Z][a-zA-Z0-9_]*$/.test(word) && word.length > 1)
      ) {
        push('type', word);
      } else if (prevChar === '.' || (afterChar === ':' && line[k + 1] !== ':')) {
        push('property', word);
      } else {
        push('plain', word);
      }
      i = j;
      continue;
    }

    // Operators & punctuation
    if ('=+-*/%<>!&|^~?:'.includes(ch)) {
      push('operator', ch);
      i += 1;
      continue;
    }

    push('plain', ch);
    i += 1;
  }

  return tokens;
}
