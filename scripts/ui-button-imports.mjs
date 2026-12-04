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
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join, relative, resolve } from 'node:path';

const root = fileURLToPath(new URL('../', import.meta.url));
const SCAN_DIRS = [
  'products/maka/workbench/app',
  'products/maka/web-nsh',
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
      if (['node_modules', 'dist', 'target', 'tests', 'fixtures', 'scripts'].includes(entry.name))
        continue;
      walk(full, files);
    } else if (entry.isFile() && (entry.name.endsWith('.tsx') || entry.name.endsWith('.ts'))) {
      files.push(full);
    }
  }
  return files;
}

/**
 * Strip JS/TS comments while preserving quoted strings (single/double) and
 * masking template-literal text so commented or quoted snippets never look like imports.
 */
function stripCommentsAndTemplates(source) {
  let out = '';
  let i = 0;
  const n = source.length;
  while (i < n) {
    const c = source[i];
    if (c === '/' && source[i + 1] === '/') {
      i += 2;
      while (i < n && source[i] !== '\n') i++;
      out += ' ';
      continue;
    }
    if (c === '/' && source[i + 1] === '*') {
      i += 2;
      while (i < n && !(source[i] === '*' && source[i + 1] === '/')) i++;
      i += 2;
      out += ' ';
      continue;
    }
    if (c === "'" || c === '"') {
      const start = i;
      i++;
      while (i < n) {
        if (source[i] === '\\') {
          i += 2;
          continue;
        }
        if (source[i] === c) {
          i++;
          break;
        }
        i++;
      }
      out += source.slice(start, i);
      continue;
    }
    if (c === '`') {
      i++;
      out += '""';
      while (i < n) {
        if (source[i] === '\\') {
          i += 2;
          continue;
        }
        if (source[i] === '`') {
          i++;
          break;
        }
        i++;
      }
      continue;
    }
    out += c;
    i++;
  }
  return out;
}

const IMPORT_RE =
  /\bimport\s*(?!type\b)(?:[A-Za-z_$][\w$]*\s*,\s*)?\{([^}]*)\}\s*from\s*['"]nsh\/base['"]/gu;

/** Returns true if the source imports value binding `Button` directly from `nsh/base`. */
export function hasBareButtonImport(source) {
  const cleaned = stripCommentsAndTemplates(source);
  IMPORT_RE.lastIndex = 0;
  for (const match of cleaned.matchAll(IMPORT_RE)) {
    const specifiers = match[1].split(',');
    for (const raw of specifiers) {
      const trimmed = raw.trim();
      if (!trimmed || /^type\s+/u.test(trimmed)) continue;
      const imported = trimmed.split(/\s+as\s+/u)[0]?.trim();
      if (imported === 'Button') return true;
    }
  }
  return false;
}

export function findViolations(repoRoot = root) {
  const violations = [];
  for (const dir of SCAN_DIRS) {
    for (const file of walk(join(repoRoot, dir))) {
      const rel = relative(repoRoot, file).replace(/\\/gu, '/');
      if (ALLOWED.has(rel)) continue;
      if (hasBareButtonImport(readFileSync(file, 'utf8'))) violations.push(rel);
    }
  }
  return violations;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const violations = findViolations();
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
}
