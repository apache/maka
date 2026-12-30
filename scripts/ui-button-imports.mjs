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
import { transformSync } from 'esbuild';

const root = fileURLToPath(new URL('../', import.meta.url));
const SCAN_DIRS = [
  'packages/maka-ui/src',
  'products/maka/workbench/app',
  'products/maka/web-nsh',
  'products/maka/mobile-core/app',
  'plugins',
];
const ALLOWED = new Set([
  'packages/maka-ui/src/components/Button.tsx',
  'products/maka/workbench/app/ui.tsx',
  'products/maka/mobile-core/app/ui/Button.tsx',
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

// With comments stripped, template literals lowered, JSX transformed, and
// verbatimModuleSyntax enabled, esbuild emits real value imports as canonical
// top-level `import ... from "nsh/base";` statements starting at column 0.
const EMITTED_IMPORT_RE =
  /^import\s+(?:[A-Za-z_$][\w$]*\s*,\s*)?\{([^}]*)\}\s*from\s*"nsh\/base";$/gmu;

/** Returns true if the source has a value `import` declaration pulling `Button` from `nsh/base`. */
export function hasBareButtonImport(source, loader = 'tsx') {
  const { code } = transformSync(source, {
    loader,
    format: 'esm',
    jsx: 'transform',
    legalComments: 'none',
    supported: { 'template-literal': false },
    tsconfigRaw: { compilerOptions: { verbatimModuleSyntax: true } },
  });
  for (const match of code.matchAll(EMITTED_IMPORT_RE)) {
    for (const specifier of match[1].split(',')) {
      const imported = specifier
        .trim()
        .split(/\s+as\s+/u)[0]
        ?.trim()
        .replace(/^['"]|['"]$/gu, '');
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
      const source = readFileSync(file, 'utf8');
      const loader = file.endsWith('.tsx') ? 'tsx' : 'ts';
      if (hasBareButtonImport(source, loader)) violations.push(rel);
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
        'Import `Button` from `@maka-agent/ui` (or `products/maka/workbench/app/ui.tsx` / `products/maka/mobile-core/app/ui`).',
      ].join('\n'),
    );
    process.exit(1);
  }
}
