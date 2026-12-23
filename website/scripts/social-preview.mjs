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

/** Render the social preview images from the built, localized pages. */
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { extname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { chromium } from '@playwright/test';

import { headlineText, heroText } from './hero-text.mjs';

const dist = fileURLToPath(new URL('../dist/', import.meta.url));
const social = fileURLToPath(new URL('../src/assets/', import.meta.url));
const types = {
  '.html': 'text/html',
  '.css': 'text/css',
  '.js': 'text/javascript',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.webp': 'image/webp',
  '.mp4': 'video/mp4',
  '.svg': 'image/svg+xml',
};

// The built pages reference /_astro/... absolutely, so serve dist over HTTP.
const server = http.createServer((request, response) => {
  let path = join(dist, decodeURIComponent(new URL(request.url, 'http://x').pathname));
  if (existsSync(path) && statSync(path).isDirectory()) path = join(path, 'index.html');
  if (!existsSync(path)) {
    response.writeHead(404);
    response.end();
    return;
  }
  response.writeHead(200, { 'content-type': types[extname(path)] ?? 'application/octet-stream' });
  response.end(readFileSync(path));
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const origin = `http://127.0.0.1:${server.address().port}`;

// Social preview frame (1200x630): dark canvas with brand, display headline,
// and the top slice of the live desktop workbench screenshot.
const socialOnly = `
  .eyebrow, .lede, .cta, .fine, .stage-bar, .cinema-caption-bar, .cinema-tabs, .hero ~ *, footer { display: none !important; }
  .nav-shell { position: static !important; border-bottom: 0 !important; background: transparent !important; }
  .nav { height: 54px !important; justify-content: center !important; }
  .nav > :not(.brand) { display: none !important; }
  .nav .brand { margin-right: 0 !important; }
  html, body { overflow: hidden !important; height: 630px !important; }
  .hero {
    padding: 12px 0 0 !important;
    gap: 0 !important;
  }
  .display {
    font-size: 46px !important;
    max-width: 24ch !important;
    line-height: 1.08 !important;
  }
  .hero-stage {
    margin-top: 24px !important;
    max-width: 980px !important;
  }
  .shot-frame, .cinema-frame {
    border-radius: 16px 16px 0 0 !important;
  }
  .cinema-video::-webkit-media-controls {
    display: none !important;
  }
`;

const executable = (() => {
  try {
    return chromium.executablePath();
  } catch {
    return undefined;
  }
})();
if (!executable || !existsSync(executable)) {
  execFileSync(
    process.platform === 'win32' ? 'npx.cmd' : 'npx',
    ['playwright', 'install', 'chromium'],
    {
      stdio: 'inherit',
    },
  );
}

const manifest = {};
const headlines = {};
const browser = await chromium.launch();
try {
  for (const locale of ['en', 'zh-CN']) {
    const html = readFileSync(join(dist, locale, 'index.html'), 'utf8');
    manifest[locale] = heroText(html);
    headlines[locale] = headlineText(html);
    const page = await browser.newPage({
      viewport: { width: 1200, height: 630 },
      deviceScaleFactor: 2,
      colorScheme: 'dark',
      reducedMotion: 'reduce',
    });
    await page.goto(`${origin}/${locale}/`);
    await page.addStyleTag({ content: socialOnly });
    await page.evaluate(async () => {
      await document.fonts.ready;
      const video = document.querySelector('.cinema-panel[data-active="true"] video');
      const poster = video?.getAttribute('poster');
      if (video && poster) {
        const img = document.createElement('img');
        img.src = poster;
        img.alt = '';
        img.className = 'cinema-video';
        await new Promise((resolve) => {
          img.onload = resolve;
          img.onerror = resolve;
        });
        video.replaceWith(img);
      }
    });
    const path = join(social, `social.${locale}.png`);
    await page.screenshot({ path });
    console.log(path);
    await page.close();
  }
  manifest.headline = headlines;
  const path = join(social, 'social-preview.json');
  writeFileSync(path, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(path);
} finally {
  await browser.close();
  server.close();
}
