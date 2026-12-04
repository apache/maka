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

import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join, relative } from 'node:path';

const root = fileURLToPath(new URL('../', import.meta.url));
const SCAN_DIRS = [
  'products/maka/workbench/app',
  'products/maka/web-nsh/src',
  'products/maka/ios-shell/app',
  'plugins',
];
const ALLOWED = new Set([
  'products/maka/workbench/app/ui.tsx',
  'products/maka/ios-shell/app/ui/Button.tsx',
  // Cross-shell shared components receive theme tokens from either workbench or ios-shell.
  'plugins/shared/MirrorBrowser.tsx',
  'plugins/shared/ServerEnrollmentForm.tsx',
]);

function walk(dir, files = []) {
  if (!existsSync(dir)) return files;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (['node_modules', 'dist', 'target', 'tests', 'fixtures'].includes(entry.name)) continue;
      walk(full, files);
    } else if (entry.isFile() && (entry.name.endsWith('.tsx') || entry.name.endsWith('.ts'))) {
      files.push(full);
    }
  }
  return files;
}

const IMPORT_RE = /import\s*\{([^}]*)\}\s*from\s*['"]nsh\/base['"]/gu;
const violations = [];

for (const dir of SCAN_DIRS) {
  for (const file of walk(join(root, dir))) {
    const rel = relative(root, file).replace(/\\/gu, '/');
    if (ALLOWED.has(rel)) continue;
    const source = readFileSync(file, 'utf8');
    IMPORT_RE.lastIndex = 0;
    for (const match of source.matchAll(IMPORT_RE)) {
      const names = match[1]
        .split(',')
        .map((part) =>
          part
            .trim()
            .split(/\s+as\s+/u)[0]
            ?.trim(),
        )
        .filter(Boolean);
      if (names.includes('Button')) violations.push(rel);
    }
  }
}

if (violations.length > 0) {
  console.error(
    [
      "Direct `Button` imports from `nsh/base` bypass Maka's default interaction feedback:",
      ...violations.map((file) => `  - ${file}`),
      'Import `Button` (or `ActionButton`) from `products/maka/workbench/app/ui.tsx` (or `products/maka/ios-shell/app/ui` on iOS).',
    ].join('\n'),
  );
  process.exit(1);
}
