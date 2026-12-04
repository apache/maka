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
 * Lightweight JS/TS lexer that yields identifier, string, and punctuation tokens
 * while skipping comments and template literal bodies.
 */
function tokenize(source) {
  const tokens = [];
  const n = source.length;
  let i = 0;

  function skipQuoted(quote) {
    const start = i + 1;
    i++;
    while (i < n) {
      if (source[i] === '\\') {
        i += 2;
        continue;
      }
      if (source[i] === '\n') {
        return source.slice(start, i);
      }
      if (source[i] === quote) {
        const value = source.slice(start, i);
        i++;
        return value;
      }
      i++;
    }
    return source.slice(start);
  }

  function skipTemplate() {
    i++;
    while (i < n) {
      if (source[i] === '\\') {
        i += 2;
        continue;
      }
      if (source[i] === '`') {
        i++;
        return;
      }
      i++;
    }
  }

  while (i < n) {
    const c = source[i];
    if (c === ' ' || c === '\t' || c === '\r' || c === '\n') {
      i++;
      continue;
    }
    if (c === '/' && source[i + 1] === '/') {
      i += 2;
      while (i < n && source[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && source[i + 1] === '*') {
      i += 2;
      while (i < n && !(source[i] === '*' && source[i + 1] === '/')) i++;
      i += 2;
      continue;
    }
    if (c === "'" || c === '"') {
      tokens.push({ kind: 'string', value: skipQuoted(c) });
      continue;
    }
    if (c === '`') {
      skipTemplate();
      tokens.push({ kind: 'template', value: '' });
      continue;
    }
    if (/[A-Za-z_$]/u.test(c)) {
      const start = i;
      i++;
      while (i < n && /[\w$]/u.test(source[i])) i++;
      tokens.push({ kind: 'ident', value: source.slice(start, i) });
      continue;
    }
    tokens.push({ kind: 'punct', value: c });
    i++;
  }
  return tokens;
}

/** Returns true if the source has a value `import` declaration pulling `Button` from `nsh/base`. */
export function hasBareButtonImport(source) {
  const tokens = tokenize(source);
  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok.kind !== 'ident' || tok.value !== 'import') continue;
    // Ignore member access like `foo.import`.
    if (i > 0 && tokens[i - 1].kind === 'punct' && tokens[i - 1].value === '.') continue;

    let j = i + 1;
    // Skip `import type { ... }`
    if (tokens[j]?.kind === 'ident' && tokens[j].value === 'type') continue;
    // Optional default import before named clause: `import Default, { ... }`
    if (
      tokens[j]?.kind === 'ident' &&
      tokens[j + 1]?.kind === 'punct' &&
      tokens[j + 1].value === ','
    ) {
      j += 2;
    }
    if (tokens[j]?.kind !== 'punct' || tokens[j].value !== '{') continue;
    j++;

    let importsButton = false;
    while (j < tokens.length && !(tokens[j].kind === 'punct' && tokens[j].value === '}')) {
      // Skip `type Foo` specifier
      if (
        tokens[j].kind === 'ident' &&
        tokens[j].value === 'type' &&
        tokens[j + 1]?.kind === 'ident' &&
        tokens[j + 1].value !== 'as'
      ) {
        j += 2;
      } else if (tokens[j].kind === 'ident') {
        if (tokens[j].value === 'Button') importsButton = true;
        j++;
      } else {
        j++;
        continue;
      }
      // Optional `as Alias`
      if (
        tokens[j]?.kind === 'ident' &&
        tokens[j].value === 'as' &&
        tokens[j + 1]?.kind === 'ident'
      ) {
        j += 2;
      }
      if (tokens[j]?.kind === 'punct' && tokens[j].value === ',') j++;
    }
    if (tokens[j]?.kind !== 'punct' || tokens[j].value !== '}') continue;
    j++;
    if (tokens[j]?.kind !== 'ident' || tokens[j].value !== 'from') continue;
    j++;
    if (tokens[j]?.kind === 'string' && tokens[j].value === 'nsh/base' && importsButton) {
      return true;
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
