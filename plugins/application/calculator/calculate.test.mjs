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

const KEYWORDS = ['calc', 'calculator', '计算器', '计算'];

test('direct home calculation continues to work without any prefix', () => {
  assert.equal(calculatorQuery('1+1', null, KEYWORDS), '1+1');
  assert.equal(calculate(calculatorQuery('1+1', null, KEYWORDS)), '2');
  assert.equal(calculate(calculatorQuery('24 * 7', null, KEYWORDS)), '168');
  assert.equal(calculate(calculatorQuery('10 km to m', null, KEYWORDS)), '10000 m');
  assert.equal(calculate(calculatorQuery('10 km 转 m', null, KEYWORDS)), '10000 m');
  assert.equal(calculate(calculatorQuery('calc', null, KEYWORDS)), null);
});

test('scoped calculator strips leading keyword and evaluates expressions inside calc scope', () => {
  assert.equal(calculatorQuery('calc ', 'calc', KEYWORDS), '');
  assert.equal(calculate(calculatorQuery('calc ', 'calc', KEYWORDS)), null);
  assert.equal(calculatorQuery('calc 24 * 7', 'calc', KEYWORDS), '24 * 7');
  assert.equal(calculate(calculatorQuery('calc 24 * 7', 'calc', KEYWORDS)), '168');
  assert.equal(calculatorQuery('计算器 1024 kib to mib', 'calc', KEYWORDS), '1024 kib to mib');
  assert.equal(calculate(calculatorQuery('计算器 1024 kib to mib', 'calc', KEYWORDS)), '1 mib');
  assert.equal(calculate(calculatorQuery('calc 100 C to F', 'calc', KEYWORDS)), '212 °F');
  assert.equal(calculate(calculatorQuery('calc 255 to hex', 'calc', KEYWORDS)), '0xFF');
  assert.equal(calculate(calculatorQuery('calc 20% of 150', 'calc', KEYWORDS)), '30');
});

test('preserves arithmetic precedence, parentheses, exponents, fullwidth symbols, and existing units', () => {
  assert.equal(calculate('2 + 3 * 4'), '14');
  assert.equal(calculate('(2 + 3) * 4'), '20');
  assert.equal(calculate('2^3^2'), '512');
  assert.equal(calculate('-2^2'), '-4');
  assert.equal(calculate('(-2)^2'), '4');
  assert.equal(calculate('2^-3'), '0.125');
  assert.equal(calculate('（10 + 5） × 2 ÷ 3'), '10');
  assert.equal(calculate('0.1 + 0.2'), '0.3');
  assert.equal(calculate('10 in to cm'), '25.4 cm');
  assert.equal(calculate('120 s to min'), '2 min');
  assert.equal(calculate('2 min to s'), '120 s');
  assert.equal(calculate('10 km to kg'), null);
});

test('temperature conversions support C/F/K aliases, degree symbols, negative values, and expressions', () => {
  assert.equal(calculate('100 C to F'), '212 °F');
  assert.equal(calculate('32 F to C'), '0 °C');
  assert.equal(calculate('0 C to K'), '273.15 K');
  assert.equal(calculate('300 K to C'), '26.85 °C');
  assert.equal(calculate('-40 C to F'), '-40 °F');
  assert.equal(calculate('-40 F to C'), '-40 °C');
  assert.equal(calculate('100 °C to °F'), '212 °F');
  assert.equal(calculate('100°C to °F'), '212 °F');
  assert.equal(calculate('100℃ 转 ℉'), '212 °F');
  assert.equal(calculate('98.6 fahrenheit to celsius'), '37 °C');
  assert.equal(calculate('0 celsius in kelvin'), '273.15 K');
  assert.equal(calculate('273.15 kelvin to fahrenheit'), '32 °F');
  assert.equal(calculate('0 K to F'), '-459.67 °F');
  assert.equal(calculate('-273.15 C to K'), '0 K');
  assert.equal(calculate('(20 + 5) C to F'), '77 °F');
  assert.equal(calculate('100 C to C'), '100 °C');
  assert.equal(calculate('100 C to kg'), null);
  assert.equal(calculate('100 km to C'), null);
  assert.equal(calculate('C to F'), null);
});

test('radix literals and conversions support hex, bin, oct, dec, negatives, and safe integer bounds', () => {
  assert.equal(calculate('0xFF'), '255');
  assert.equal(calculate('0b1010'), '10');
  assert.equal(calculate('0o77'), '63');
  assert.equal(calculate('-0x10'), '-16');
  assert.equal(calculate('0xFF + 1'), '256');
  assert.equal(calculate('0b1010 + 0o77'), '73');
  assert.equal(calculate('0x10 * 2'), '32');
  assert.equal(calculate('255 to hex'), '0xFF');
  assert.equal(calculate('0xFF to bin'), '0b11111111');
  assert.equal(calculate('0b1010 to dec'), '10');
  assert.equal(calculate('64 to oct'), '0o100');
  assert.equal(calculate('255 in hexadecimal'), '0xFF');
  assert.equal(calculate('10 转 binary'), '0b1010');
  assert.equal(calculate('(0xFF + 1) to hex'), '0x100');
  assert.equal(calculate('0 to hex'), '0x0');
  assert.equal(calculate('0 to bin'), '0b0');
  assert.equal(calculate('0 to oct'), '0o0');
  assert.equal(calculate('0 to dec'), '0');
  assert.equal(calculate('-255 to hex'), '-0xFF');
  assert.equal(calculate('-10 to bin'), '-0b1010');
  assert.equal(calculate('-64 to oct'), '-0o100');
  assert.equal(calculate('-0xFF to dec'), '-255');
  assert.equal(calculate('2^53 - 1 to hex'), '0x1FFFFFFFFFFFFF');
  assert.equal(calculate('0x1FFFFFFFFFFFFF'), '9007199254740991');
  assert.equal(calculate('-(2^53 - 1) to hex'), '-0x1FFFFFFFFFFFFF');

  // Safe integer overflow, non-integers, and malformed radix literals must return null.
  assert.equal(calculate('2^53 to hex'), null);
  assert.equal(calculate('-2^53 to hex'), null);
  assert.equal(calculate('10^20 to hex'), null);
  assert.equal(calculate('0x20000000000000'), null);
  assert.equal(calculate('0xFFFFFFFFFFFFFFFF'), null);
  assert.equal(calculate('3.5 to hex'), null);
  assert.equal(calculate('10 / 3 to bin'), null);
  assert.equal(calculate('3.5 to oct'), null);
  assert.equal(calculate('3.5 to dec'), null);
  assert.equal(calculate('0x'), null);
  assert.equal(calculate('0b102'), null);
  assert.equal(calculate('0o89'), null);
  assert.equal(calculate('0xGG'), null);
  assert.equal(calculate('0x1.5'), null);
  assert.equal(calculate('0x1c to f'), null);
  assert.equal(calculate('0x1b to kb'), null);
});

test('math functions and constants support nesting and reject domain or arity errors', () => {
  assert.equal(calculate('sqrt(16)'), '4');
  assert.equal(calculate('abs(-42.5)'), '42.5');
  assert.equal(calculate('round(3.5)'), '4');
  assert.equal(calculate('round(-0.1)'), '0');
  assert.equal(calculate('floor(3.9)'), '3');
  assert.equal(calculate('floor(-3.1)'), '-4');
  assert.equal(calculate('ceil(3.1)'), '4');
  assert.equal(calculate('ceil(-3.9)'), '-3');
  assert.equal(calculate('sin(0)'), '0');
  assert.equal(calculate('sin(pi / 2)'), '1');
  assert.equal(calculate('sin(pi)'), '0');
  assert.equal(calculate('sin(10 * pi)'), '0');
  assert.equal(calculate('cos(0)'), '1');
  assert.equal(calculate('cos(pi)'), '-1');
  assert.equal(calculate('cos(pi / 2)'), '0');
  assert.equal(calculate('cos(11 * pi / 2)'), '0');
  assert.equal(calculate('tan(0)'), '0');
  assert.equal(calculate('tan(pi / 4)'), '1');
  assert.equal(calculate('tan(pi)'), '0');
  assert.equal(calculate('tan(10 * pi)'), '0');
  assert.equal(calculate('tan(pi / 2)'), null);
  assert.equal(calculate('tan(11 * pi / 2)'), null);
  assert.equal(calculate('log(1000)'), '3');
  assert.equal(calculate('ln(e)'), '1');
  assert.equal(calculate('ln(1)'), '0');
  assert.equal(calculate('pow(2, 10)'), '1024');
  assert.equal(calculate('pow(2， 8)'), '256');
  assert.equal(calculate('min(3, 1, 2)'), '1');
  assert.equal(calculate('max(3, 1, 9, 2)'), '9');
  assert.equal(calculate('2 * pi'), '6.28318530718');
  assert.equal(calculate('2 * π'), '6.28318530718');
  assert.equal(calculate('e ^ 2'), '7.38905609893');
  assert.equal(calculate('sqrt(pow(3, 2) + pow(4, 2))'), '5');
  assert.equal(calculate('max(1, min(5, 3), abs(-4))'), '4');
  assert.equal(calculate('min(120, 180) s to min'), '2 min');
  assert.equal(calculate('pow(2, 8) - 1 to hex'), '0xFF');

  // Domain errors, NaN/Infinity, and invalid arity/syntax must return null.
  assert.equal(calculate('1 / 0'), null);
  assert.equal(calculate('10^400'), null);
  assert.equal(calculate('sqrt(-1)'), null);
  assert.equal(calculate('log(0)'), null);
  assert.equal(calculate('log(-10)'), null);
  assert.equal(calculate('ln(0)'), null);
  assert.equal(calculate('ln(-1)'), null);
  assert.equal(calculate('max(1, log(0))'), null);
  assert.equal(calculate('max(1, ln(0))'), null);
  assert.equal(calculate('min(1, 1 / 0)'), null);
  assert.equal(calculate('min(1, 10^400)'), null);
  assert.equal(calculate('1 / log(0)'), null);
  assert.equal(calculate('1 / (1 / 0)'), null);
  assert.equal(calculate('1 / (10^400)'), null);
  assert.equal(calculate('1 / pow(10, 400)'), null);
  assert.equal(calculate('1 / (0 ^ -1)'), null);
  assert.equal(calculate('1 / pow(0, -1)'), null);
  assert.equal(calculate('1 / (10^200 * 10^200)'), null);
  assert.equal(calculate('1 / (10^308 + 10^308)'), null);
  assert.equal(calculate('1 / (10^200 / 10^-200)'), null);
  assert.equal(calculate('2 ^ -(10^400)'), null);
  assert.equal(calculate('pow(2, log(0))'), null);
  assert.equal(calculate('pow(sqrt(-1), 0)'), null);
  assert.equal(calculate('pow(-2, 0.5)'), null);
  assert.equal(calculate('hello ^ 0'), null);
  assert.equal(calculate('1 + foo ^ 0'), null);
  assert.equal(calculate('$ ^ 0'), null);
  assert.equal(calculate('0xGG ^ 0'), null);
  assert.equal(calculate('sqrt(-1) ^ 0'), null);
  assert.equal(calculate('(1 / 0) ^ 0'), null);
  assert.equal(calculate('hello ^ 0 km to m'), null);
  assert.equal(calculate('foo ^ 0 to hex'), null);
  assert.equal(calculate('sqrt()'), null);
  assert.equal(calculate('sqrt(4, 9)'), null);
  assert.equal(calculate('pow(2)'), null);
  assert.equal(calculate('pow(2, 3, 4)'), null);
  assert.equal(calculate('min()'), null);
  assert.equal(calculate('max(1,)'), null);
  assert.equal(calculate('min(,1)'), null);
  assert.equal(calculate('foo(1)'), null);
  assert.equal(calculate('toString()'), null);
  assert.equal(calculate('constructor()'), null);
});

test('natural percentage expressions evaluate % of, relative +/-, and preserve standard % arithmetic', () => {
  assert.equal(calculate('20% of 150'), '30');
  assert.equal(calculate('12.5% of 80'), '10');
  assert.equal(calculate('150 + 20%'), '180');
  assert.equal(calculate('150 - 20%'), '120');
  assert.equal(calculate('100 + 10% - 10%'), '99');
  assert.equal(calculate('10 + 20% of 150'), '40');
  assert.equal(calculate('20% of (100 + 50)'), '30');
  assert.equal(calculate('(10 + 10)% of 150'), '30');
  assert.equal(calculate('(20%) of 150'), '30');
  assert.equal(calculate('(10% + 10%) of 150'), '30');
  assert.equal(calculate('100 + (20%)'), '120');
  assert.equal(calculate('2 * 20% of 100'), '40');
  assert.equal(calculate('100 / 20% of 50'), '10');
  assert.equal(calculate('50% of 20% of 100'), '10');
  assert.equal(calculate('100 + 50% of 20%'), '110');
  assert.equal(calculate('100 + 15% to hex'), '0x73');
  assert.equal(calculate('50% + 25%'), '0.75');
  assert.equal(calculate('50% - 25%'), '0.25');
  assert.equal(calculate('50%'), '0.5');
  assert.equal(calculate('20%%'), '0.002');
  assert.equal(calculate('10% + 20%%'), '0.102');
  assert.equal(calculate('200 * 50%'), '100');
  assert.equal(calculate('200 / 50%'), '400');
  assert.equal(calculate('ceil(55% of 100)'), '55');
  assert.equal(calculate('floor(29% of 100)'), '29');
  assert.equal(calculate('floor(100 - 55%)'), '45');
  assert.equal(calculate('55% of 100 to hex'), '0x37');
  assert.equal(calculate('100 * 55% to hex'), '0x37');
  assert.equal(calculate('55 / 55% to hex'), '0x64');
  for (let p = 1; p <= 100; p++) {
    assert.equal(calculate(`${p}% of 100 to hex`), `0x${p.toString(16).toUpperCase()}`);
    assert.equal(calculate(`100 - ${p}% to hex`), `0x${(100 - p).toString(16).toUpperCase()}`);
  }

  // Guard against plain English phrases around "of" and "%".
  assert.equal(calculate('20 of 150'), null);
  assert.equal(calculate('20% off 150'), null);
  assert.equal(calculate('20% of'), null);
  assert.equal(calculate('of 150'), null);
});

test('plain English words, bare numbers/constants, and malformed text are never matched', () => {
  const negatives = [
    '',
    '   ',
    '42',
    '-42',
    '3.14',
    '(42)',
    'pi',
    'e',
    'email',
    'e-mail',
    'settings',
    'in',
    'sin',
    'cos',
    'log',
    'ln',
    'min',
    'max',
    'abs',
    'sqrt',
    'sin 0',
    'log in',
    'sign in',
    'round table',
    'floor plan',
    'ec to f',
    'pic to f',
    'em to km',
    'go to settings',
    'meeting in dec',
    '100% cotton',
    '10 +',
    '()',
    '(1, 2)',
    '1e6',
  ];
  for (const query of negatives) {
    assert.equal(calculate(query), null, `expected null for ${JSON.stringify(query)}`);
  }

  // Exercise MAX_LENGTH (256) with valid arithmetic expressions at the exact boundary.
  const validAtLimit = `10${'+1'.repeat(127)}`;
  const validOverLimit = `1${'+1'.repeat(128)}`;
  assert.equal(validAtLimit.length, 256);
  assert.equal(validOverLimit.length, 257);
  assert.equal(calculate(validAtLimit), '137');
  assert.equal(calculate(validOverLimit), null);
});
