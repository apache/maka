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

import { afterKeyword } from '../../shared/quick-search.ts';

const MAX_LENGTH = 256;
const TRIG_ZERO_EPSILON = 1e-15;

const UNITS: Record<string, readonly [dimension: string, factor: number]> = {
  mm: ['length', 0.001],
  cm: ['length', 0.01],
  m: ['length', 1],
  km: ['length', 1000],
  in: ['length', 0.0254],
  ft: ['length', 0.3048],
  mi: ['length', 1609.344],
  mg: ['mass', 0.000001],
  g: ['mass', 0.001],
  kg: ['mass', 1],
  lb: ['mass', 0.45359237],
  ms: ['time', 0.001],
  s: ['time', 1],
  min: ['time', 60],
  h: ['time', 3600],
  day: ['time', 86400],
  b: ['data', 1],
  kb: ['data', 1000],
  mb: ['data', 1e6],
  gb: ['data', 1e9],
  kib: ['data', 1024],
  mib: ['data', 1048576],
  gib: ['data', 1073741824],
};

type TempScale = 'c' | 'f' | 'k';
const TEMP_UNITS: Record<string, TempScale> = {
  c: 'c',
  '°c': 'c',
  celsius: 'c',
  f: 'f',
  '°f': 'f',
  fahrenheit: 'f',
  k: 'k',
  kelvin: 'k',
};
const TEMP_LABELS: Record<TempScale, string> = { c: '°C', f: '°F', k: 'K' };

const RADIX_LITERALS: Record<string, readonly [radix: number, pattern: RegExp]> = {
  '0x': [16, /^[0-9a-f]+$/],
  '0b': [2, /^[01]+$/],
  '0o': [8, /^[0-7]+$/],
};
const RADIX_TARGETS: Record<string, readonly [radix: number, prefix: string]> = {
  hex: [16, '0x'],
  hexadecimal: [16, '0x'],
  bin: [2, '0b'],
  binary: [2, '0b'],
  oct: [8, '0o'],
  octal: [8, '0o'],
  dec: [10, ''],
  decimal: [10, ''],
};

const CONSTANTS: Record<string, number> = { pi: Math.PI, e: Math.E };

const TRIG_SNAP_MAX_X = 1e6;

function trigEpsilon(x: number): number {
  return Math.max(1, Math.abs(x)) * TRIG_ZERO_EPSILON;
}

function snapTrigZero(x: number, result: number): number {
  return Math.abs(x) >= 1 && Math.abs(x) <= TRIG_SNAP_MAX_X && Math.abs(result) < trigEpsilon(x)
    ? 0
    : result;
}

const FUNCTIONS: Record<string, (args: readonly number[]) => number> = {
  sqrt: (a) => (a.length === 1 ? Math.sqrt(a[0]!) : NaN),
  abs: (a) => (a.length === 1 ? Math.abs(a[0]!) : NaN),
  round: (a) => (a.length === 1 ? Math.round(a[0]!) : NaN),
  floor: (a) => (a.length === 1 ? Math.floor(a[0]!) : NaN),
  ceil: (a) => (a.length === 1 ? Math.ceil(a[0]!) : NaN),
  sin: (a) => (a.length === 1 ? snapTrigZero(a[0]!, Math.sin(a[0]!)) : NaN),
  cos: (a) => (a.length === 1 ? snapTrigZero(a[0]!, Math.cos(a[0]!)) : NaN),
  tan: (a) => {
    if (a.length !== 1) return NaN;
    const x = a[0]!;
    if (
      Math.abs(x) >= 1 &&
      Math.abs(x) <= TRIG_SNAP_MAX_X &&
      Math.abs(Math.cos(x)) < trigEpsilon(x)
    ) {
      return NaN;
    }
    return snapTrigZero(x, Math.tan(x));
  },
  log: (a) => (a.length === 1 && a[0]! > 0 ? Math.log10(a[0]!) : NaN),
  ln: (a) => (a.length === 1 && a[0]! > 0 ? Math.log(a[0]!) : NaN),
  pow: (a) => (a.length === 2 ? a[0]! ** a[1]! : NaN),
  min: (a) => (a.length >= 1 ? Math.min(...a) : NaN),
  max: (a) => (a.length >= 1 ? Math.max(...a) : NaN),
};

function parseRadixLiteral(token: string): number {
  const spec = RADIX_LITERALS[token.slice(0, 2)];
  const digits = token.slice(2);
  if (!spec || !spec[1].test(digits)) return NaN;
  const value = Number.parseInt(digits, spec[0]);
  return Number.isSafeInteger(value) ? value : NaN;
}

function formatNumber(value: number): string {
  if (Number.isSafeInteger(value)) return String(value === 0 ? 0 : value);
  const rounded = Number(value.toPrecision(12));
  return String(rounded === 0 ? 0 : rounded);
}

function convertTemperature(value: number, from: TempScale, to: TempScale): number {
  if (from === to) return value;
  const celsius = from === 'c' ? value : from === 'f' ? ((value - 32) * 5) / 9 : value - 273.15;
  return to === 'c' ? celsius : to === 'f' ? (celsius * 9) / 5 + 32 : celsius + 273.15;
}

function formatRadix(value: number, [radix, prefix]: readonly [number, string]): string | null {
  if (!Number.isSafeInteger(value)) return null;
  if (value === 0) return `${prefix}0`;
  const sign = value < 0 ? '-' : '';
  const digits = Math.abs(value).toString(radix);
  return `${sign}${prefix}${radix === 16 ? digits.toUpperCase() : digits}`;
}

type Term = { value: number; percent: boolean };
const INVALID: Term = { value: NaN, percent: false };

/** NaN stands for malformed input and carries through every operator. */
function evaluate(source: string): { value: number; active: boolean } {
  const tokens = source.match(/0[xbo][0-9a-z]*|\d+(?:\.\d*)?|\.\d+|[a-z]+|\S/g) ?? [];
  let at = 0;
  let active = false;

  const primary = (): Term => {
    const token = tokens[at++];
    let value = NaN;
    let percent = false;
    if (token === '(') {
      const inner = sum();
      if (tokens[at++] !== ')') return INVALID;
      value = inner.value;
      percent = inner.percent;
    } else if (token !== undefined && /^0[xbo]/.test(token)) {
      value = parseRadixLiteral(token);
      if (Number.isNaN(value)) return INVALID;
      active = true;
    } else if (token !== undefined && /^[\d.]/.test(token)) {
      value = token === '.' ? NaN : Number(token);
    } else if (token !== undefined && /^[a-z]+$/.test(token)) {
      if (tokens[at] === '(' && Object.hasOwn(FUNCTIONS, token)) {
        at++;
        if (tokens[at] === ')') return INVALID;
        const args = [sum().value];
        while (tokens[at] === ',') {
          at++;
          args.push(sum().value);
        }
        if (tokens[at++] !== ')' || args.some((arg) => !Number.isFinite(arg))) return INVALID;
        active = true;
        value = FUNCTIONS[token]!(args);
      } else if (Object.hasOwn(CONSTANTS, token)) {
        value = CONSTANTS[token]!;
      }
    }
    while (tokens[at] === '%') {
      at++;
      active = true;
      value /= 100;
      percent = true;
    }
    return { value, percent };
  };

  const power = (): Term => {
    const base = primary();
    if (tokens[at] !== '^') return base;
    at++;
    active = true;
    return { value: base.value ** unary().value, percent: false };
  };

  const unary = (): Term => {
    const sign = tokens[at];
    if (sign !== '-' && sign !== '+') return power();
    at++;
    const inner = unary();
    return { value: sign === '-' ? -inner.value : inner.value, percent: inner.percent };
  };

  const percentOf = (): Term => {
    let left = unary();
    while (tokens[at] === 'of' && left.percent) {
      at++;
      active = true;
      const right = unary();
      left = { value: left.value * right.value, percent: right.percent };
    }
    return left;
  };

  const product = (): Term => {
    let left = percentOf();
    while (tokens[at] === '*' || tokens[at] === '/') {
      const operator = tokens[at++];
      active = true;
      const right = percentOf();
      left = {
        value:
          operator === '*'
            ? left.value * right.value
            : right.value === 0
              ? NaN
              : left.value / right.value,
        percent: false,
      };
    }
    return left;
  };

  const sum = (): Term => {
    let left = product();
    while (tokens[at] === '+' || tokens[at] === '-') {
      const operator = tokens[at++];
      active = true;
      const right = product();
      if (!left.percent && right.percent) {
        const delta = left.value * right.value;
        left = {
          value: operator === '+' ? left.value + delta : left.value - delta,
          percent: false,
        };
      } else {
        left = {
          value: operator === '+' ? left.value + right.value : left.value - right.value,
          percent: left.percent && right.percent,
        };
      }
    }
    return left;
  };

  const { value } = sum();
  return { value: at === tokens.length ? value : NaN, active };
}

/** The result of arithmetic, math functions, or unit/temperature/radix conversion; null for anything else. */
export function calculate(input: string): string | null {
  if (input.length > MAX_LENGTH) return null;
  const source = input
    .trim()
    .toLowerCase()
    .replaceAll('×', '*')
    .replaceAll('÷', '/')
    .replaceAll('−', '-')
    .replaceAll('（', '(')
    .replaceAll('）', ')')
    .replaceAll('，', ',')
    .replaceAll('℃', '°c')
    .replaceAll('℉', '°f')
    .replaceAll('π', 'pi');
  if (source === '') return null;

  const radixConversion = source.match(
    /^(.+?)(?:\s+(?:to|in)\s+|\s*转\s*)(hex|hexadecimal|bin|binary|oct|octal|dec|decimal)$/,
  );
  if (radixConversion) {
    const target = RADIX_TARGETS[radixConversion[2]!];
    return target ? formatRadix(evaluate(radixConversion[1]!).value, target) : null;
  }

  const unitConversion = source.match(/^(.+?)(\s*)([a-z°]+)(?:\s+(?:to|in)\s+|\s*转\s*)([a-z°]+)$/);
  if (unitConversion) {
    const [, lhs, gap, fromUnit, toUnit] = unitConversion;
    // Prevent splitting inside a radix literal (e.g. "0x1c to f") or plain word (e.g. "ec to f", "em to km").
    if (
      gap === '' &&
      /^[a-z]/.test(fromUnit!) &&
      (/(?:^|[^0-9a-z])0[xbo][0-9a-z]*$/.test(lhs!) || /[a-z]$/.test(lhs!))
    ) {
      return null;
    }
    if (Object.hasOwn(TEMP_UNITS, fromUnit!) && Object.hasOwn(TEMP_UNITS, toUnit!)) {
      const { value } = evaluate(lhs!);
      if (!Number.isFinite(value)) return null;
      const toScale = TEMP_UNITS[toUnit!]!;
      const converted = convertTemperature(value, TEMP_UNITS[fromUnit!]!, toScale);
      return Number.isFinite(converted)
        ? `${formatNumber(converted)} ${TEMP_LABELS[toScale]}`
        : null;
    }
    if (Object.hasOwn(UNITS, fromUnit!) && Object.hasOwn(UNITS, toUnit!)) {
      const from = UNITS[fromUnit!]!;
      const to = UNITS[toUnit!]!;
      if (from[0] !== to[0]) return null;
      const converted = (evaluate(lhs!).value * from[1]) / to[1];
      return Number.isFinite(converted) ? `${formatNumber(converted)} ${toUnit}` : null;
    }
    return null;
  }

  const { value, active } = evaluate(source);
  return active && Number.isFinite(value) ? formatNumber(value) : null;
}

/** Strips the leading calculator keyword when inside the `calc` scope; keeps raw input on home. */
export function calculatorQuery(
  rawQuery: string,
  activeEntry: string | null,
  keywords: readonly string[],
): string {
  if (activeEntry === 'calc') {
    return (afterKeyword(rawQuery, keywords) ?? rawQuery).trim();
  }
  return rawQuery.trim();
}
