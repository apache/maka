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
import { calculate, calculatorQuery } from './calculate.ts';
import {
  convertCurrency,
  formatCurrencyAmount,
  formatCurrencyDetail,
  parseCurrencyQuery,
} from './currency.ts';

const SAMPLE_RATES = {
  base: 'USD',
  date: '2026-12-13',
  fetchedAt: 1_797_150_000_000,
  rates: {
    USD: 1,
    CNY: 7.254,
    EUR: 0.95,
    GBP: 0.785,
    JPY: 152.3,
    KRW: 1430.5,
    VND: 25400,
  },
};

test('parses natural currency syntax, aliases, symbols, and expression amounts', () => {
  assert.deepEqual(parseCurrencyQuery('100 usd to cny'), { amount: 100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('100 usd in cny'), { amount: 100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('100 USD 转 CNY'), { amount: 100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('100 rmb to jpy'), { amount: 100, from: 'CNY', to: 'JPY' });
  assert.deepEqual(parseCurrencyQuery('100 usd to rmb'), { amount: 100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('100usd to cny'), { amount: 100, from: 'USD', to: 'CNY' });

  assert.deepEqual(parseCurrencyQuery('$100 to cny'), { amount: 100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('€50 to usd'), { amount: 50, from: 'EUR', to: 'USD' });
  assert.deepEqual(parseCurrencyQuery('£20 to jpy'), { amount: 20, from: 'GBP', to: 'JPY' });
  assert.deepEqual(parseCurrencyQuery('₩10000 to cny'), { amount: 10000, from: 'KRW', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('-$100 to cny'), { amount: -100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('−$100 to cny'), { amount: -100, from: 'USD', to: 'CNY' });
  assert.deepEqual(parseCurrencyQuery('$(12.5 + 7.5) to cny'), {
    amount: 20,
    from: 'USD',
    to: 'CNY',
  });

  assert.deepEqual(parseCurrencyQuery('(12.5 + 7.5) usd to cny'), {
    amount: 20,
    from: 'USD',
    to: 'CNY',
  });
  assert.deepEqual(parseCurrencyQuery('20% of 100 usd to cny'), {
    amount: 20,
    from: 'USD',
    to: 'CNY',
  });
  assert.deepEqual(parseCurrencyQuery('（10 + 5） × 2 usd to cny'), {
    amount: 30,
    from: 'USD',
    to: 'CNY',
  });
});

test('never conflicts with existing unit, temperature, radix, or arithmetic calculations', () => {
  assert.equal(calculate('100 in to cm'), '254 cm');
  assert.equal(parseCurrencyQuery('100 in to cm'), null);

  assert.equal(calculate('100 c to f'), '212 °F');
  assert.equal(parseCurrencyQuery('100 c to f'), null);

  assert.equal(calculate('10 km to mi'), '6.21371192237 mi');
  assert.equal(parseCurrencyQuery('10 km to mi'), null);

  assert.equal(calculate('255 to hex'), '0xFF');
  assert.equal(parseCurrencyQuery('255 to hex'), null);

  assert.equal(calculate('20% of 150'), '30');
  assert.equal(parseCurrencyQuery('20% of 150'), null);
});

test('rejects strict negative cases, ambiguous symbols, unknown codes, and invalid expressions', () => {
  assert.equal(parseCurrencyQuery(''), null);
  assert.equal(parseCurrencyQuery('100 usd'), null);
  assert.equal(parseCurrencyQuery('$100'), null);
  assert.equal(parseCurrencyQuery('€50'), null);
  assert.equal(parseCurrencyQuery('¥100 to usd'), null);
  assert.equal(parseCurrencyQuery('100 usd to xyz'), null);
  assert.equal(parseCurrencyQuery('100 abc to usd'), null);
  assert.equal(parseCurrencyQuery('hello ^ 0 usd to cny'), null);
  assert.equal(parseCurrencyQuery('1 / 0 usd to cny'), null);
  assert.equal(parseCurrencyQuery('usd to cny'), null);
  assert.equal(parseCurrencyQuery('hellousd to cny'), null);
  assert.equal(parseCurrencyQuery('0x10cad to usd'), null);
  assert.equal(parseCurrencyQuery('100 usd in eur to cny'), null);
  assert.equal(parseCurrencyQuery('1'.repeat(250) + ' usd to cny'), null);
});

test('converts same-currency queries synchronously without rates and cross-currency via USD', () => {
  const sameUsd = convertCurrency(parseCurrencyQuery('100 usd to usd'), null);
  assert.deepEqual(sameUsd, {
    amount: 100,
    formatted: '100.00 USD',
    detail: '100 USD → USD',
    date: null,
  });

  const sameCny = convertCurrency(parseCurrencyQuery('100 rmb to cny'), null);
  assert.deepEqual(sameCny, {
    amount: 100,
    formatted: '100.00 CNY',
    detail: '100 CNY → CNY',
    date: null,
  });

  const usdToCny = convertCurrency(parseCurrencyQuery('100 usd to cny'), SAMPLE_RATES);
  assert.deepEqual(usdToCny, {
    amount: 725.4,
    formatted: '725.40 CNY',
    detail: '100 USD → CNY · 2026-12-13',
    date: '2026-12-13',
  });

  const eurToJpy = convertCurrency(parseCurrencyQuery('€50 to jpy'), SAMPLE_RATES);
  assert.ok(eurToJpy);
  assert.equal(eurToJpy.formatted, '8016 JPY');
  assert.equal(eurToJpy.detail, '50 EUR → JPY · 2026-12-13');

  // Currency absent from active snapshot returns null gracefully.
  assert.equal(convertCurrency(parseCurrencyQuery('100 usd to chf'), SAMPLE_RATES), null);
});

test('formats decimals, zero-decimal currencies, tiny non-zero amounts, and negative zero cleanly', () => {
  assert.equal(formatCurrencyAmount(725.4, 'CNY'), '725.40');
  assert.equal(formatCurrencyAmount(100, 'USD'), '100.00');
  assert.equal(formatCurrencyAmount(-0, 'USD'), '0.00');
  assert.equal(formatCurrencyAmount(-0, 'JPY'), '0');

  // Zero-decimal currencies round to integers when >= 1, preserve precision when < 1.
  assert.equal(formatCurrencyAmount(15230.4, 'JPY'), '15230');
  assert.equal(formatCurrencyAmount(143050.6, 'KRW'), '143051');
  assert.equal(formatCurrencyAmount(2540000, 'VND'), '2540000');
  assert.equal(formatCurrencyAmount(0.5, 'JPY'), '0.5');

  // Tiny non-zero conversions avoid collapsing to 0.00.
  const oneJpyToUsd = convertCurrency(parseCurrencyQuery('1 jpy to usd'), SAMPLE_RATES);
  assert.ok(oneJpyToUsd);
  assert.notEqual(oneJpyToUsd.formatted, '0.00 USD');
  assert.equal(oneJpyToUsd.formatted, '0.006566 USD');

  const oneVndToUsd = convertCurrency(parseCurrencyQuery('1 vnd to usd'), SAMPLE_RATES);
  assert.ok(oneVndToUsd);
  assert.notEqual(oneVndToUsd.formatted, '0.00 USD');
  assert.equal(oneVndToUsd.formatted, '0.00003937 USD');

  assert.equal(
    formatCurrencyDetail({ amount: -0, from: 'USD', to: 'CNY' }, '2026-12-13'),
    '0 USD → CNY · 2026-12-13',
  );
});

test('integrates with calc scope keyword stripping', () => {
  const query = calculatorQuery('calc $100 to cny', 'calc', ['calc', 'calculator']);
  const parsed = parseCurrencyQuery(query);
  assert.deepEqual(parsed, { amount: 100, from: 'USD', to: 'CNY' });
  const result = convertCurrency(parsed, SAMPLE_RATES);
  assert.equal(result?.formatted, '725.40 CNY');
});
