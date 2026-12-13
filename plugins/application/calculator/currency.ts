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

import { evaluateNumericExpression } from './calculate.ts';

const MAX_LENGTH = 256;

/** Active ISO 4217 3-letter currency codes (plus common territory codes served by open.er-api). */
export const ISO_4217_CODES: ReadonlySet<string> = new Set([
  'AED',
  'AFN',
  'ALL',
  'AMD',
  'ANG',
  'AOA',
  'ARS',
  'AUD',
  'AWG',
  'AZN',
  'BAM',
  'BBD',
  'BDT',
  'BGN',
  'BHD',
  'BIF',
  'BMD',
  'BND',
  'BOB',
  'BRL',
  'BSD',
  'BTN',
  'BWP',
  'BYN',
  'BZD',
  'CAD',
  'CDF',
  'CHF',
  'CLP',
  'CNY',
  'COP',
  'CRC',
  'CUP',
  'CVE',
  'CZK',
  'DJF',
  'DKK',
  'DOP',
  'DZD',
  'EGP',
  'ERN',
  'ETB',
  'EUR',
  'FJD',
  'FKP',
  'FOK',
  'GBP',
  'GEL',
  'GGP',
  'GHS',
  'GIP',
  'GMD',
  'GNF',
  'GTQ',
  'GYD',
  'HKD',
  'HNL',
  'HRK',
  'HTG',
  'HUF',
  'IDR',
  'ILS',
  'IMP',
  'INR',
  'IQD',
  'IRR',
  'ISK',
  'JEP',
  'JMD',
  'JOD',
  'JPY',
  'KES',
  'KGS',
  'KHR',
  'KID',
  'KMF',
  'KRW',
  'KWD',
  'KYD',
  'KZT',
  'LAK',
  'LBP',
  'LKR',
  'LRD',
  'LSL',
  'LYD',
  'MAD',
  'MDL',
  'MGA',
  'MKD',
  'MMK',
  'MNT',
  'MOP',
  'MRU',
  'MUR',
  'MVR',
  'MWK',
  'MXN',
  'MYR',
  'MZN',
  'NAD',
  'NGN',
  'NIO',
  'NOK',
  'NPR',
  'NZD',
  'OMR',
  'PAB',
  'PEN',
  'PGK',
  'PHP',
  'PKR',
  'PLN',
  'PYG',
  'QAR',
  'RON',
  'RSD',
  'RUB',
  'RWF',
  'SAR',
  'SBD',
  'SCR',
  'SDG',
  'SEK',
  'SGD',
  'SHP',
  'SLE',
  'SLL',
  'SOS',
  'SRD',
  'SSP',
  'STN',
  'SYP',
  'SZL',
  'THB',
  'TJS',
  'TMT',
  'TND',
  'TOP',
  'TRY',
  'TTD',
  'TVD',
  'TWD',
  'TZS',
  'UAH',
  'UGX',
  'USD',
  'UYU',
  'UZS',
  'VES',
  'VND',
  'VUV',
  'WST',
  'XAF',
  'XCD',
  'XCG',
  'XDR',
  'XOF',
  'XPF',
  'YER',
  'ZAR',
  'ZMW',
  'ZWG',
  'ZWL',
]);

/** ISO 4217 currencies with 0 minor-unit decimal places. */
const ZERO_DECIMAL_CURRENCIES: ReadonlySet<string> = new Set([
  'BIF',
  'CLP',
  'DJF',
  'GNF',
  'ISK',
  'JPY',
  'KMF',
  'KRW',
  'PYG',
  'RWF',
  'UGX',
  'VND',
  'VUV',
  'XAF',
  'XOF',
  'XPF',
]);

const CURRENCY_ALIASES: Readonly<Record<string, string>> = {
  rmb: 'CNY',
};

/** Unambiguous prefix currency symbols ('¥' is intentionally excluded because CNY and JPY share it). */
const PREFIX_SYMBOLS: Readonly<Record<string, string>> = {
  $: 'USD',
  '€': 'EUR',
  '£': 'GBP',
  '₩': 'KRW',
};

export interface ExchangeRatesSnapshot {
  readonly base: 'USD';
  readonly date: string;
  readonly fetchedAt: number;
  readonly rates: Readonly<Record<string, number>>;
}

export interface CurrencyQuery {
  readonly amount: number;
  readonly from: string;
  readonly to: string;
}

export interface CurrencyConversion {
  readonly amount: number;
  readonly formatted: string;
  readonly detail: string;
  readonly date: string | null;
}

function normalizeZero(value: number): number {
  return value === 0 ? 0 : value;
}

export function resolveCurrencyCode(raw: string): string | null {
  const lower = raw.trim().toLowerCase();
  if (Object.hasOwn(CURRENCY_ALIASES, lower)) {
    return CURRENCY_ALIASES[lower]!;
  }
  const upper = lower.toUpperCase();
  return ISO_4217_CODES.has(upper) ? upper : null;
}

/** Parses natural currency conversion queries like `100 usd to cny`, `$100 to cny`, `(12.5 + 7.5) rmb in jpy`. */
export function parseCurrencyQuery(input: string): CurrencyQuery | null {
  if (input.length > MAX_LENGTH) return null;
  const trimmed = input.trim();
  if (trimmed === '') return null;

  const prefixMatch = trimmed.match(
    /^([+\-−]?\s*)([$€£₩])\s*(.+?)(?:\s+(?:to|in)\s+|\s*转\s*)([a-z]+)$/i,
  );
  if (prefixMatch) {
    const [, sign, symbol, rawExpr, rawTo] = prefixMatch;
    const from = PREFIX_SYMBOLS[symbol!];
    const to = resolveCurrencyCode(rawTo!);
    if (!from || !to) return null;
    const normalizedSign = (sign ?? '').replaceAll('−', '-');
    const amount = evaluateNumericExpression(`${normalizedSign}${rawExpr!}`);
    if (amount === null) return null;
    return { amount: normalizeZero(amount), from, to };
  }

  const suffixMatch = trimmed.match(/^(.+?)(\s*)([a-z]+)(?:\s+(?:to|in)\s+|\s*转\s*)([a-z]+)$/i);
  if (!suffixMatch) return null;
  const [, lhs, gap, rawFrom, rawTo] = suffixMatch;
  // Prevent splitting inside a radix literal (e.g. "0x10cad to usd") or plain word (e.g. "hellousd to cny").
  if (gap === '' && (/(?:^|[^0-9a-z])0[xbo][0-9a-z]*$/i.test(lhs!) || /[a-z]$/i.test(lhs!))) {
    return null;
  }
  const from = resolveCurrencyCode(rawFrom!);
  const to = resolveCurrencyCode(rawTo!);
  if (!from || !to) return null;
  const amount = evaluateNumericExpression(lhs!);
  if (amount === null) return null;
  return { amount: normalizeZero(amount), from, to };
}

function formatSmallNonZero(value: number): string {
  const abs = Math.abs(value);
  const magnitude = Math.floor(Math.log10(abs));
  const decimals = Math.min(8, Math.max(2, -magnitude + 3));
  const trimmed = value
    .toFixed(decimals)
    .replace(/(\.\d*?[1-9])0+$/, '$1')
    .replace(/\.0+$/, '');
  if (trimmed === '0' || trimmed === '-0') {
    return String(Number(value.toPrecision(4)));
  }
  return trimmed;
}

/** Formats a numeric amount according to the target currency's decimal conventions. */
export function formatCurrencyAmount(value: number, currency: string): string {
  const normalized = normalizeZero(value);
  const abs = Math.abs(normalized);
  const zeroDecimal = ZERO_DECIMAL_CURRENCIES.has(currency);

  if (abs === 0) {
    return zeroDecimal ? '0' : '0.00';
  }
  if (zeroDecimal) {
    if (abs >= 1) {
      const rounded = Math.round(normalized);
      return String(normalizeZero(rounded));
    }
    return formatSmallNonZero(normalized);
  }
  if (abs >= 0.01) {
    const fixed = normalized.toFixed(2);
    return fixed === '-0.00' ? '0.00' : fixed;
  }
  return formatSmallNonZero(normalized);
}

function formatSourceAmount(amount: number): string {
  const normalized = normalizeZero(amount);
  if (Number.isSafeInteger(normalized)) return String(normalized);
  return String(Number(normalized.toPrecision(12)));
}

/** Builds a clean subtitle such as `100 USD → CNY · 2026-12-13` or `100 USD → USD`. */
export function formatCurrencyDetail(query: CurrencyQuery, date?: string | null): string {
  const base = `${formatSourceAmount(query.amount)} ${query.from} → ${query.to}`;
  return date ? `${base} · ${date}` : base;
}

/** Converts a parsed currency query; same-currency queries succeed synchronously without rates. */
export function convertCurrency(
  query: CurrencyQuery,
  snapshot: ExchangeRatesSnapshot | null,
): CurrencyConversion | null {
  if (query.from === query.to) {
    const amount = normalizeZero(query.amount);
    return {
      amount,
      formatted: `${formatCurrencyAmount(amount, query.to)} ${query.to}`,
      detail: formatCurrencyDetail(query),
      date: null,
    };
  }
  if (!snapshot) return null;
  if (!Object.hasOwn(snapshot.rates, query.from) || !Object.hasOwn(snapshot.rates, query.to)) {
    return null;
  }
  const fromRate = snapshot.rates[query.from];
  const toRate = snapshot.rates[query.to];
  if (
    typeof fromRate !== 'number' ||
    typeof toRate !== 'number' ||
    !Number.isFinite(fromRate) ||
    !Number.isFinite(toRate) ||
    fromRate <= 0 ||
    toRate <= 0
  ) {
    return null;
  }
  const converted = (query.amount / fromRate) * toRate;
  if (!Number.isFinite(converted)) return null;
  const amount = normalizeZero(converted);
  return {
    amount,
    formatted: `${formatCurrencyAmount(amount, query.to)} ${query.to}`,
    detail: formatCurrencyDetail(query, snapshot.date),
    date: snapshot.date,
  };
}
