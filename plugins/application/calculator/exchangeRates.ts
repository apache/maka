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

import { boundedJson } from '../../../products/maka/workbench/app/boundedJson.ts';
import type { ExchangeRatesSnapshot } from './currency.ts';

function utcDate(ms: number): string | undefined {
  if (ms < 0) return;
  const date = new Date(ms);
  if (!Number.isFinite(date.getTime())) return;
  const day = date.toISOString().slice(0, 10);
  return /^\d{4}-\d{2}-\d{2}$/.test(day) ? day : undefined;
}

export function currencyRate(code: unknown, rate: unknown) {
  if (typeof rate !== 'number' || !Number.isFinite(rate) || rate <= 0) return;
  if (typeof code === 'string' && /^[a-zA-Z]{3}$/.test(code.trim()))
    return { code: code.trim().toUpperCase(), rate };
}

function snapshot(
  rates: Record<string, number>,
  date: string | undefined,
  fetchedAt: number,
): ExchangeRatesSnapshot {
  rates.USD = 1;
  if (!date || Object.keys(rates).length <= 1) throw new Error('No usable exchange rates');
  return { base: 'USD', date, fetchedAt, rates };
}

export function openRates(payload: unknown, fetchedAt: number): ExchangeRatesSnapshot {
  if (!payload || typeof payload !== 'object') throw new Error('Invalid open.er-api response');
  const {
    result,
    base_code,
    rates,
    time_last_update_unix: seconds,
    time_last_update_utc: utc,
  } = payload as Record<string, unknown>;
  if (
    result !== 'success' ||
    typeof base_code !== 'string' ||
    base_code.toUpperCase() !== 'USD' ||
    !rates ||
    typeof rates !== 'object' ||
    Array.isArray(rates)
  )
    throw new Error('Expected successful USD rates from open.er-api');
  const date =
    (typeof seconds === 'number' && Number.isInteger(seconds)
      ? utcDate(seconds * 1000)
      : undefined) ??
    (typeof utc === 'string' ? utcDate(Date.parse(utc)) : undefined) ??
    utcDate(fetchedAt);
  const clean: Record<string, number> = Object.create(null);
  for (const [key, rate] of Object.entries(rates)) {
    const valid = currencyRate(key, rate);
    if (valid) clean[valid.code] = valid.rate;
  }
  return snapshot(clean, date, fetchedAt);
}

export function frankfurterRates(payload: unknown, fetchedAt: number): ExchangeRatesSnapshot {
  if (!Array.isArray(payload)) throw new Error('Invalid Frankfurter response');
  const rates: Record<string, number> = Object.create(null);
  let latest: string | undefined;
  for (const row of payload) {
    if (typeof row?.base !== 'string' || row.base.toUpperCase() !== 'USD')
      throw new Error('Expected USD rates from Frankfurter');
    const { quote, rate, date } = row;
    const valid = currencyRate(quote, rate);
    if (
      !valid ||
      valid.code === 'USD' ||
      typeof date !== 'string' ||
      utcDate(Date.parse(date)) !== date
    )
      continue;
    rates[valid.code] = valid.rate;
    if (!latest || date > latest) latest = date;
  }
  return snapshot(rates, latest, fetchedAt);
}

async function getRates(url: string) {
  const response = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(5000) });
  return boundedJson(response, 256 * 1024);
}

export async function fetchExchangeRates(): Promise<ExchangeRatesSnapshot> {
  const now = Date.now();
  try {
    return openRates(await getRates('https://open.er-api.com/v6/latest/USD'), now);
  } catch (primary) {
    try {
      return frankfurterRates(await getRates('https://api.frankfurter.dev/v2/rates?base=USD'), now);
    } catch (secondary) {
      throw new Error(
        'Exchange rates unavailable (open.er-api: ' + primary + ', Frankfurter: ' + secondary + ')',
        { cause: secondary },
      );
    }
  }
}
