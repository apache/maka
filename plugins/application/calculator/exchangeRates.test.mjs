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

import assert from 'node:assert/strict';
import test from 'node:test';
import { boundedJson } from '../../../products/maka/workbench/app/boundedJson.ts';
import { frankfurterRates, openRates } from './exchangeRates.ts';

test('open.er-api admits only positive USD quotes and preserves the provider date', () => {
  const response = {
    result: 'success',
    base_code: 'USD',
    time_last_update_unix: 1734048151,
    time_last_update_utc: 'Thu, 29 Feb 2024 00:00:01 +0000',
    rates: { USD: 7, ' eur ': 0.95, BAD: -1, JPY: 0, STR: '42', NAN: NaN, INF: Infinity, EURO: 2 },
  };
  const result = openRates(response, 0);
  assert.deepEqual(
    { ...result, rates: { ...result.rates } },
    { base: 'USD', date: '2024-12-13', fetchedAt: 0, rates: { USD: 1, EUR: 0.95 } },
  );
  assert.equal(openRates({ ...response, time_last_update_unix: null }, 0).date, '2024-02-29');
  for (const invalid of [{ result: 'error' }, { base_code: 'EUR' }, { rates: { USD: 1 } }]) {
    assert.throws(() => openRates({ ...response, ...invalid }, 0), /USD|usable/);
  }
});

test('USD snapshots accept only provider dates from 1970 through 9999', () => {
  const response = { result: 'success', base_code: 'USD', rates: { JPY: 150 } };
  const dated = (seconds) =>
    openRates({ ...response, time_last_update_unix: seconds }, Date.UTC(2024, 1, 29)).date;
  assert.equal(dated(-1), '2024-02-29');
  assert.equal(dated(0), '1970-01-01');
  assert.equal(dated(253402300799), '9999-12-31');
  assert.equal(dated(253402300800), '2024-02-29');
  assert.throws(
    () => frankfurterRates([{ base: 'USD', quote: 'EUR', rate: 0.92, date: '1969-12-31' }], 0),
    /usable/,
  );
});

test('Frankfurter rejects mixed bases and derives the date only from usable quotes', () => {
  const rows = [
    { date: '2024-02-29', base: 'USD', quote: 'jpy', rate: 150 },
    { date: '2024-02-28', base: 'USD', quote: 'EUR', rate: 0.94 },
    { date: '2025-02-29', base: 'USD', quote: 'CNY', rate: 7 },
    { date: '2026-01-01', base: 'USD', quote: 'USD', rate: 2 },
    { date: '2026-01-01', base: 'USD', quote: 'AUD', rate: 0 },
  ];
  const result = frankfurterRates(rows, 123);
  assert.equal(result.date, '2024-02-29');
  assert.deepEqual({ ...result.rates }, { USD: 1, JPY: 150, EUR: 0.94 });
  assert.throws(() => frankfurterRates([...rows, { base: 'EUR' }], 0), /USD/);
  assert.throws(() => frankfurterRates(rows.slice(2), 0), /usable/);
});

test('streaming JSON caps actual response bytes across chunks and refuses redirects', async () => {
  const bytes = new TextEncoder().encode('{"name":"元"}');
  const response = () =>
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(bytes.slice(0, 10));
          controller.enqueue(bytes.slice(10));
          controller.close();
        },
      }),
    );
  assert.deepEqual(await boundedJson(response(), 14), { name: '元' });
  await assert.rejects(boundedJson(response(), 13), /exceeded 13 bytes/);
  await assert.rejects(
    boundedJson(new Response('{}', { headers: { 'content-length': '262145' } }), 262144),
    /exceeded/,
  );
  await assert.rejects(boundedJson(Response.redirect('https://example.org'), 100), /302/);
});
