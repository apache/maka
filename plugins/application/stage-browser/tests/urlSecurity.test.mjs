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
import {
  deriveTabTitle,
  formatHostLabel,
  isLocalhostHostname,
  MAX_BROWSER_URL_LENGTH,
  normalizeAddressBarUrl,
  validateStrictHttpUrl,
} from '../urlSecurity.ts';

test('normalizeAddressBarUrl accepts valid http and https URLs and preserves path/query/hash', () => {
  const httpsRes = normalizeAddressBarUrl('https://github.com/apache/maka?tab=readme#install');
  assert.equal(httpsRes.ok, true);
  if (httpsRes.ok) {
    assert.equal(httpsRes.url, 'https://github.com/apache/maka?tab=readme#install');
    assert.equal(httpsRes.protocol, 'https:');
    assert.equal(httpsRes.isSecure, true);
    assert.equal(httpsRes.isLocalhost, false);
    assert.equal(httpsRes.host, 'github.com');
  }

  const localRes = normalizeAddressBarUrl('http://localhost:3000/dashboard?view=all');
  assert.equal(localRes.ok, true);
  if (localRes.ok) {
    assert.equal(localRes.url, 'http://localhost:3000/dashboard?view=all');
    assert.equal(localRes.protocol, 'http:');
    assert.equal(localRes.isSecure, false);
    assert.equal(localRes.isLocalhost, true);
  }

  const ipv6Res = normalizeAddressBarUrl('http://[::1]:5173/test');
  assert.equal(ipv6Res.ok, true);
  if (ipv6Res.ok) {
    assert.equal(ipv6Res.isLocalhost, true);
  }
});

test('normalizeAddressBarUrl auto-completes https:// for domains and http:// for localhost/loopback', () => {
  const domain = normalizeAddressBarUrl('docs.apache.org/maka');
  assert.equal(domain.ok, true);
  if (domain.ok) {
    assert.equal(domain.url, 'https://docs.apache.org/maka');
    assert.equal(domain.isSecure, true);
  }

  const localhost = normalizeAddressBarUrl('localhost:3000/app');
  assert.equal(localhost.ok, true);
  if (localhost.ok) {
    assert.equal(localhost.url, 'http://localhost:3000/app');
    assert.equal(localhost.isLocalhost, true);
  }

  const loopback = normalizeAddressBarUrl('127.0.0.1:8080');
  assert.equal(loopback.ok, true);
  if (loopback.ok) {
    assert.equal(loopback.url, 'http://127.0.0.1:8080/');
    assert.equal(loopback.isLocalhost, true);
  }

  const domainPort = normalizeAddressBarUrl('api.example.com:8443/v1');
  assert.equal(domainPort.ok, true);
  if (domainPort.ok) {
    assert.equal(domainPort.url, 'https://api.example.com:8443/v1');
    assert.equal(domainPort.isSecure, true);
  }

  const ipv6 = normalizeAddressBarUrl('[::1]:4000');
  assert.equal(ipv6.ok, true);
  if (ipv6.ok) {
    assert.equal(ipv6.url, 'http://[::1]:4000/');
    assert.equal(ipv6.isLocalhost, true);
  }
});

test('normalizeAddressBarUrl strictly blocks dangerous schemes without rewriting to https://', () => {
  const blocked = [
    'javascript:alert(1)',
    'javascript:123',
    'JAVASCRIPT:void(0)',
    'JavaScript:fetch("https://evil.test")',
    'data:text/html,<script>alert(1)</script>',
    'data:text/plain;base64,SGVsbG8=',
    'vbscript:msgbox(1)',
    'file:///etc/passwd',
    'file://localhost/etc/hosts',
    'blob:https://example.com/uuid',
    'about:blank',
    'chrome://settings',
    'chrome-extension://abcdef/popup.html',
    'view-source:https://example.com',
    'ftp://files.example.com/archive.tar.gz',
    'mailto:user@example.com',
    'tel:+1234567890',
    'ws://localhost:8080',
    'wss://example.com/socket',
    'maka://session/123',
    'note://abc',
  ];

  for (const input of blocked) {
    const result = normalizeAddressBarUrl(input);
    assert.equal(result.ok, false, `Expected blocked URL: ${input}`);
    if (!result.ok) {
      assert.equal(
        result.reason,
        'unsupported_scheme',
        `Wrong reason for ${input}: ${result.reason}`,
      );
    }
  }
});

test('normalizeAddressBarUrl rejects control chars, whitespace, credentials, and obfuscated prefixes', () => {
  const controlCases = [
    'https://example.com\x00/a',
    'javascript\n:alert(1)',
    'https://example.com\r\nInjected: 1',
    '\thttps://example.com',
  ];
  for (const input of controlCases) {
    const res = normalizeAddressBarUrl(input);
    assert.equal(res.ok, false);
    if (!res.ok) assert.equal(res.reason, 'control_chars');
  }

  const whitespaceRes = normalizeAddressBarUrl('https://example.com/hello world');
  assert.equal(whitespaceRes.ok, false);
  if (!whitespaceRes.ok) assert.equal(whitespaceRes.reason, 'whitespace');

  const credCases = [
    'https://user:pass@evil.example.com',
    'https://trusted.com@evil.example.com',
    'user:pass@example.com',
  ];
  for (const input of credCases) {
    const res = normalizeAddressBarUrl(input);
    assert.equal(res.ok, false, `Expected credentials blocked: ${input}`);
    if (!res.ok) assert.equal(res.reason, 'credentials_disallowed');
  }

  const malformedCases = [
    '//evil.com/path',
    '\\\\evil.com/path',
    'https:\\\\evil.com',
    'https:///evil.com',
    'http:example.com',
    ':8080',
    'singleword',
    'http://.example.com',
    'https://example..com',
  ];
  for (const input of malformedCases) {
    const res = normalizeAddressBarUrl(input);
    assert.equal(res.ok, false, `Expected invalid URL: ${input}`);
  }

  const emptyRes = normalizeAddressBarUrl('   ');
  assert.equal(emptyRes.ok, false);
  if (!emptyRes.ok) assert.equal(emptyRes.reason, 'empty');

  const longUrl = `https://example.com/${'a'.repeat(MAX_BROWSER_URL_LENGTH)}`;
  const tooLongRes = normalizeAddressBarUrl(longUrl);
  assert.equal(tooLongRes.ok, false);
  if (!tooLongRes.ok) assert.equal(tooLongRes.reason, 'too_long');
});

test('validateStrictHttpUrl requires explicit http:// or https:// scheme', () => {
  assert.equal(validateStrictHttpUrl('https://apache.org').ok, true);
  assert.equal(validateStrictHttpUrl('http://localhost:5173').ok, true);

  const bareDomain = validateStrictHttpUrl('apache.org');
  assert.equal(bareDomain.ok, false);
  if (!bareDomain.ok) assert.equal(bareDomain.reason, 'unsupported_scheme');

  const bareLocal = validateStrictHttpUrl('localhost:3000');
  assert.equal(bareLocal.ok, false);
  if (!bareLocal.ok) assert.equal(bareLocal.reason, 'unsupported_scheme');

  const jsUrl = validateStrictHttpUrl('javascript:alert(1)');
  assert.equal(jsUrl.ok, false);
  if (!jsUrl.ok) assert.equal(jsUrl.reason, 'unsupported_scheme');
});

test('host and tab title helpers format clean labels', () => {
  assert.equal(isLocalhostHostname('localhost'), true);
  assert.equal(isLocalhostHostname('app.localhost'), true);
  assert.equal(isLocalhostHostname('127.0.0.1'), true);
  assert.equal(isLocalhostHostname('example.com'), false);

  assert.equal(formatHostLabel('https://www.apache.org/docs'), 'apache.org');
  assert.equal(formatHostLabel('http://localhost:3000/home'), 'localhost:3000');

  assert.equal(deriveTabTitle(null, undefined, 'New Tab'), 'New Tab');
  assert.equal(deriveTabTitle('https://www.apache.org/', undefined, 'New Tab'), 'apache.org');
  assert.equal(
    deriveTabTitle('https://www.apache.org/', 'Apache Software Foundation', 'New Tab'),
    'Apache Software Foundation',
  );
});
