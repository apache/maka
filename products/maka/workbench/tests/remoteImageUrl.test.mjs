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
import { parseSafeRemoteImageUrl } from '../app/remoteImageUrl.ts';

test('admits strict public HTTPS raster image URLs', () => {
  const cases = [
    [
      'https://cdn.example.com/assets/diagram.png',
      {
        url: 'https://cdn.example.com/assets/diagram.png',
        filename: 'diagram.png',
        hostname: 'cdn.example.com',
      },
    ],
    [
      'https://images.example.org/2026/photo.JPG?w=1200#top',
      {
        url: 'https://images.example.org/2026/photo.JPG?w=1200#top',
        filename: 'photo.JPG',
        hostname: 'images.example.org',
      },
    ],
    [
      'https://cdn.example.net/my%20chart.jpeg',
      {
        url: 'https://cdn.example.net/my%20chart.jpeg',
        filename: 'my chart.jpeg',
        hostname: 'cdn.example.net',
      },
    ],
    [
      'https://static.example.io:443/anim.gif',
      {
        url: 'https://static.example.io/anim.gif',
        filename: 'anim.gif',
        hostname: 'static.example.io',
      },
    ],
    [
      'https://93.184.216.34/banner.webp',
      {
        url: 'https://93.184.216.34/banner.webp',
        filename: 'banner.webp',
        hostname: '93.184.216.34',
      },
    ],
  ];

  for (const [input, expected] of cases) {
    assert.deepEqual(parseSafeRemoteImageUrl(input), expected, input);
  }
});

test('rejects non-HTTPS, non-raster/SVG, credentials, backslashes, and malformed URLs', () => {
  const rejected = [
    '',
    'http://cdn.example.com/a.png',
    'file:///Users/alice/a.png',
    'data:image/png;base64,AAAA',
    'javascript:alert(1)//a.png',
    '//cdn.example.com/a.png',
    'https://cdn.example.com/icon.svg',
    'https://cdn.example.com/icon.SVG?v=1',
    'https://cdn.example.com/icon.svgz',
    'https://cdn.example.com/page.html',
    'https://cdn.example.com/view?file=chart.png',
    'https://cdn.example.com/.png',
    'https://cdn.example.com/',
    'https://cdn.example.com/notapng',
    'https://cdn.example.com/evil_png',
    'https://cdn.example.com/exploit-svg-png',
    'https://cdn.example.com/file_jpg',
    'https://cdn.example.com/foo-jpg',
    'https://cdn.example.com/doc_webp',
    'https://cdn.example.com/bar_webp',
    'https://cdn.example.com/anim_gif',
    'https://static.example.io:8443/anim.gif',
    'https://cdn.example.com:22/a.png',
    'https://cdn.example.com:8080/a.png',
    'https://user:pass@cdn.example.com/a.png',
    'https://user@cdn.example.com/a.png',
    'https://@cdn.example.com/a.png',
    'https://evil.com\\@cdn.example.com/a.png',
    'https://cdn.example.com\\a.png',
    'https://cdn.example.com/a.png ',
    ' https://cdn.example.com/a.png',
    'https://cdn.example.com/a\n.png',
  ];

  for (const input of rejected) {
    assert.equal(parseSafeRemoteImageUrl(input), null, `expected reject: ${input}`);
  }
});

test('rejects localhost, internal domains, private/reserved IPv4, obfuscated IPs, and IPv6 literals', () => {
  const rejected = [
    'https://localhost/a.png',
    'https://LOCALHOST:8443/a.png',
    'https://localhost./a.png',
    'https://api.localhost/a.png',
    'https://printer.local/a.png',
    'https://metadata.google.internal/a.png',
    'https://router.home.arpa/a.png',
    'https://wiki.corp/a.png',
    'https://files.intranet/a.png',
    'https://nas.lan/a.png',
    'https://intranet/a.png',
    'https://cdn.example.com./a.png',
    'https://0.0.0.0/a.png',
    'https://127.0.0.1/a.png',
    'https://127.1/a.png',
    'https://0x7f000001/a.png',
    'https://2130706433/a.png',
    'https://10.0.0.1/a.png',
    'https://100.64.0.1/a.png',
    'https://169.254.169.254/latest/a.png',
    'https://172.16.0.1/a.png',
    'https://172.31.255.254/a.png',
    'https://192.168.1.10/a.png',
    'https://198.18.0.1/a.png',
    'https://224.0.0.1/a.png',
    'https://[::1]/a.png',
    'https://[::ffff:127.0.0.1]/a.png',
    'https://[::ffff:169.254.169.254]/a.png',
    'https://[fe80::1]/a.png',
    'https://[fc00::1]/a.png',
    'https://[2606:2800:220:1:248:1893:25c8:1946]/a.png',
  ];

  for (const input of rejected) {
    assert.equal(parseSafeRemoteImageUrl(input), null, `expected reject: ${input}`);
  }
});
