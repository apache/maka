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
import { dirname, join, relative, resolve } from 'node:path';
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

/**
 * Ratchet allowlist for Workbench Settings files still awaiting migration off legacy
 * `products/maka/workbench/app/ui.tsx`. Every Settings file across both plugins and
 * workbench must import from `@maka-agent/ui` instead.
 *
 * Wave 1 (PR 5) reduced Settings legacy `ui.tsx` consumers from 31 (9 plugin + 22 workbench)
 * down to 10 workbench-only files.
 * Wave 2 (PR 6) zeroed out the remaining 10 Workbench Settings files (10 -> 0), plus locked
 * 7 Settings companion modules and 4 complete plugin UI packages onto `@maka-agent/ui`.
 * Wave 3 (PR 7) converged shared focus/floating/menu-row/disclosure primitives in `@maka-agent/ui`,
 * migrated 23 Workbench Dialog/Prompt/Theme/Account/Update/Usage modules plus `stage-browser`,
 * and locked 30 Workbench modules and 5 complete plugin UI packages onto `@maka-agent/ui`.
 * Wave 4 (PR 8) converged shared control/selected-row/overlay-motion recipes in `@maka-agent/ui`,
 * migrated 31 Workbench files across complete `viewers/**` (9), complete `floating/**` (3),
 * Media/Image preview (7), Terminals & Find Bars (6), and Startup/Leaf primitives (6), locking
 * 2 complete Workbench subdirectories + 49 Workbench modules + 5 complete plugin UI packages.
 * Wave 5 (PR 9) converged `resolveSheetStyle` in `@maka-agent/ui`, migrated 26 production files
 * across complete `plugins/application/notes/**` (17), complete `products/maka/web-nsh/**` (4),
 * and 5 Workbench leaf primitives (BrandIcon, PluginIcon, ProfileAvatar, SourceText, codeBlockLook),
 * locking 6 complete plugin UI packages + complete `web-nsh/**` + 2 Workbench subdirectories
 * + 54 Workbench modules onto `@maka-agent/ui`.
 * Wave 6 (PR 10) converged `resolveMenuSeparatorStyle`, `resolveFieldBoxStyle`,
 * `resolveReadingTextStyle`, and `resolveComposerFieldStyle` in `@maka-agent/ui`, migrated 27
 * production files across Message Display/Reply Actions/Quotes/Selection (15), Tool Cards/
 * Indicators/Turn Usage (9), and Markdown Reading/Conversation Forwarding (3), locking 6 complete
 * plugin UI packages + 1 plugin dialog + complete `web-nsh/**` + 2 Workbench subdirectories
 * + 80 Workbench modules onto `@maka-agent/ui`.
 * Wave 7 (PR 11) converged `sidebarSelectedUsesSheet`, `resolveSidebarSelectedRowStyle`,
 * `resolveComposerToolbarControlStyle`, `resolveHeaderControlStyle`, `resolveMenuLabelStyle`,
 * `resolveSectionHeaderStyle`, `resolveMenuDetailTextStyle`, `resolveFloatingElevation`,
 * `SearchClearButton`, and `animateDisclosure` in `@maka-agent/ui`, migrated 25 production files
 * across Baka Agent Companion Surfaces (7), Session/Workspace/Composer Controls (14), and complete
 * `stage/**` + Stage Overlays (4), locking 6 complete plugin UI packages + 1 plugin dialog
 * + complete `web-nsh/**` + 3 Workbench subdirectories + 104 Workbench modules onto `@maka-agent/ui`.
 * Wave 8 (PR 12) converged `resolveActionFocusStyle`, `resolveSidebarLabelStyle`,
 * `resolveInputBorderRadius`, `resolveTitleTextStyle`, `resolveSecondaryTextStyle`,
 * `resolveComposerIconSlotStyle`, and `resolveComposerToolbarMetrics` in `@maka-agent/ui`,
 * migrated 28 production files across remaining Baka Companion Surfaces (5), Computer Surfaces +
 * File/Workspace/Session Leaf Menus (11), Room Onboarding/Invites/Plans/Plugins/Schedules (9),
 * and Command Palette/Quick Surfaces (3), locking 6 complete plugin UI packages + 2 plugin
 * conversation UI files + complete `web-nsh/**` + 3 Workbench subdirectories + 131 Workbench
 * modules onto `@maka-agent/ui`.
 * Wave 9 (PR 13) converged composer tray, raised control, control shadow, display text, rich
 * tooltip, chart series, sidebar selected-row interactive, hover reveal, and inspector motion
 * recipes plus `AnimatedOverlay` in `@maka-agent/ui`, extracted `WorkbenchHeader.tsx`, migrated
 * 27 production files across all remaining `Room*.tsx` (6), complete `plugins/agent/composer/**`
 * + Composer companions (8), complete `spec/**` + `SpecView` (3), complete `trajectory/**` +
 * `TrajectoryLedger` (2), and Workbench leaf modules (8) (reducing remaining legacy `ui.tsx`
 * production consumers from 50 to 23), locking 7 complete plugin UI packages + 4 plugin
 * conversation UI files + complete `web-nsh/**` + 5 Workbench subdirectories + 151 Workbench
 * modules onto `@maka-agent/ui`.
 * Wave 10 (PR 14) converged `resolveTopHighlightStyle`, `resolveFeedbackSurfaceRecipe`
 * (with Paper Light dark-sidebar isolation), and `resolveInteractiveSurfaceTextColors` in
 * `@maka-agent/ui`, migrated 13 production files across Code/Diff/PR (4: ChangesStudio,
 * CurrentDiff, CurrentFile, PullRequestTab), Quick/Discovery/Automations/Search (5: Automations,
 * DiscoveryPanel, QuickLauncher, QuickTools, RecallSearch), and Dictation/Feedback/Share (4:
 * InlineDictation, holdDictation, Feedback, ModelShareViews) (reducing remaining legacy `ui.tsx`
 * production consumers from 23 to 10), locking 7 complete plugin UI packages + 4 plugin
 * conversation UI files + complete `web-nsh/**` + 5 Workbench subdirectories + 164 Workbench
 * modules onto `@maka-agent/ui`.
 * Wave 11 (PR 15) completed the 100% repository-wide production zero-legacy-ui migration by
 * migrating the final 10 core Workbench shell and chat engine files (Conversation, SessionSurface,
 * App, Workbench, WorkspaceBrowser, MessageRow, ToolCard, TurnPanel, SessionInspector,
 * InteractionComposer) onto `@maka-agent/ui` (reducing remaining non-test production `ui.tsx`
 * consumers from 10 to 0), pruning 51 dead exports from `ui.tsx`, and locking 100% of all
 * non-test production directories onto `@maka-agent/ui`.
 */
export const LEGACY_SETTINGS_UI_ALLOWED = new Set([]);

const LEGACY_UI_CANONICAL_PATH = 'products/maka/workbench/app/ui';
const GUARDED_PRODUCTION_ROOT_RE =
  /^(?:packages\/maka-ui\/src|products\/maka\/workbench\/app|products\/maka\/web-nsh|products\/maka\/mobile-core\/app|plugins)\/.+\.tsx?$/u;
/** Returns true if relPath is any non-test production source file forbidden from importing legacy ui.tsx. */
export function isLegacyUiGuardedFile(relPath) {
  const normalized = relPath.replace(/\\/gu, '/');
  if (normalized === LEGACY_UI_CANONICAL_PATH + '.tsx') return false;
  if (/(?:^|\/)(?:tests|fixtures)\//u.test(normalized)) return false;
  return GUARDED_PRODUCTION_ROOT_RE.test(normalized);
}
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

// Matches any emitted top-level import or re-export statement (named, default, namespace, star, or side-effect).
const EMITTED_STATIC_MODULE_RE = /^(?:import|export)\s+(?:[^;]+?\s+from\s+)?"([^"]+)";$/gmu;

const REGEX_PRECEDING_KEYWORDS = new Set([
  'return',
  'throw',
  'case',
  'in',
  'of',
  'typeof',
  'void',
  'delete',
  'new',
  'yield',
  'await',
  'else',
  'do',
]);

/**
 * Extracts string-literal specifiers from dynamic `import("...")` expressions in esbuild-lowered
 * ESM code (comments, JSX, and template literals already stripped/lowered), skipping string and
 * regex literals so strings like `"import('./ui')"` never produce false positives.
 */
function extractDynamicImportSpecifiers(code) {
  const specifiers = [];
  const len = code.length;
  let i = 0;
  let canStartRegex = true;

  const isIdentStart = (ch) => /[A-Za-z_$]/.test(ch);
  const isIdentPart = (ch) => /[A-Za-z0-9_$]/.test(ch);

  while (i < len) {
    const ch = code[i];
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const quote = ch;
      i += 1;
      while (i < len) {
        if (code[i] === '\\') {
          i += 2;
        } else if (code[i] === quote) {
          i += 1;
          break;
        } else {
          i += 1;
        }
      }
      canStartRegex = false;
      continue;
    }
    if (ch === '/' && canStartRegex) {
      i += 1;
      let inClass = false;
      while (i < len) {
        if (code[i] === '\\') {
          i += 2;
        } else if (code[i] === '[') {
          inClass = true;
          i += 1;
        } else if (code[i] === ']') {
          inClass = false;
          i += 1;
        } else if (code[i] === '/' && !inClass) {
          i += 1;
          while (i < len && /[a-z]/i.test(code[i])) i += 1;
          break;
        } else {
          i += 1;
        }
      }
      canStartRegex = false;
      continue;
    }
    if (isIdentStart(ch)) {
      const start = i;
      i += 1;
      while (i < len && isIdentPart(code[i])) i += 1;
      const ident = code.slice(start, i);
      if (ident === 'import') {
        let j = i;
        while (j < len && /\s/.test(code[j])) j += 1;
        if (code[j] === '(') {
          j += 1;
          while (j < len && /\s/.test(code[j])) j += 1;
          const quote = code[j];
          if (quote === '"' || quote === "'") {
            j += 1;
            const specStart = j;
            while (j < len && code[j] !== quote) {
              if (code[j] === '\\') j += 2;
              else j += 1;
            }
            if (j < len && code[j] === quote) {
              specifiers.push(code.slice(specStart, j));
            }
          }
        }
      }
      canStartRegex = REGEX_PRECEDING_KEYWORDS.has(ident);
      continue;
    }
    if (/[0-9]/.test(ch)) {
      while (i < len && /[0-9a-zA-Z._]/.test(code[i])) i += 1;
      canStartRegex = false;
      continue;
    }
    canStartRegex = ch !== ')' && ch !== ']' && ch !== '}';
    i += 1;
  }
  return specifiers;
}

function transformImports(source, loader = 'tsx') {
  return transformSync(source, {
    loader,
    format: 'esm',
    jsx: 'transform',
    legalComments: 'none',
    supported: { 'template-literal': false },
    tsconfigRaw: { compilerOptions: { verbatimModuleSyntax: true } },
  }).code;
}

/** Returns true if the source has a value `import` declaration pulling `Button` from `nsh/base`. */
export function hasBareButtonImport(source, loader = 'tsx') {
  const code = transformImports(source, loader);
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

/** Returns true if `source` at `relPath` imports, re-exports, or dynamically imports legacy `products/maka/workbench/app/ui(.tsx)`. */
export function hasLegacyWorkbenchUiImport(source, relPath, loader = 'tsx') {
  const code = transformImports(source, loader);
  const fileDir = dirname(resolve('/', relPath));
  const specifiers = [
    ...Array.from(code.matchAll(EMITTED_STATIC_MODULE_RE), (match) => match[1]),
    ...extractDynamicImportSpecifiers(code),
  ];
  for (const specifier of specifiers) {
    if (!specifier.startsWith('.')) continue;
    const resolved = relative('/', resolve(fileDir, specifier))
      .replace(/\\/gu, '/')
      .replace(/\.(?:tsx|ts|jsx|js)$/u, '');
    if (resolved === LEGACY_UI_CANONICAL_PATH) return true;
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

export function findLegacyUiViolations(repoRoot = root) {
  const violations = [];
  for (const dir of SCAN_DIRS) {
    for (const file of walk(join(repoRoot, dir))) {
      const rel = relative(repoRoot, file).replace(/\\/gu, '/');
      if (!isLegacyUiGuardedFile(rel) || LEGACY_SETTINGS_UI_ALLOWED.has(rel)) continue;
      const source = readFileSync(file, 'utf8');
      const loader = file.endsWith('.tsx') ? 'tsx' : 'ts';
      if (hasLegacyWorkbenchUiImport(source, rel, loader)) violations.push(rel);
    }
  }
  return violations;
}

/** Returns allowlisted files that no longer import legacy `ui.tsx` (or no longer exist) so the ratchet tightens. */
export function findStaleLegacyAllowlistEntries(repoRoot = root) {
  const stale = [];
  for (const rel of LEGACY_SETTINGS_UI_ALLOWED) {
    const full = join(repoRoot, rel);
    if (!existsSync(full)) {
      stale.push(rel);
      continue;
    }
    const source = readFileSync(full, 'utf8');
    const loader = rel.endsWith('.tsx') ? 'tsx' : 'ts';
    if (!hasLegacyWorkbenchUiImport(source, rel, loader)) stale.push(rel);
  }
  return stale;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const violations = findViolations();
  const legacyViolations = findLegacyUiViolations();
  const staleEntries = findStaleLegacyAllowlistEntries();
  if (violations.length > 0) {
    console.error(
      [
        "Direct `Button` imports from `nsh/base` bypass Maka's default interaction feedback:",
        ...violations.map((file) => `  - ${file}`),
        'Import `Button` from `@maka-agent/ui` (or `products/maka/workbench/app/ui.tsx` / `products/maka/mobile-core/app/ui`).',
      ].join('\n'),
    );
  }
  if (legacyViolations.length > 0) {
    console.error(
      [
        'Legacy `products/maka/workbench/app/ui.tsx` imports are forbidden in all non-test production files:',
        ...legacyViolations.map((file) => `  - ${file}`),
        'Import primitives, patterns, and theme hooks (`useResolvedTheme`, `Button`, `IconButton`, `Menu`, `Popover`, `Pill`, etc.) from `@maka-agent/ui` (see `skills/maka-design/SKILL.md`).',
      ].join('\n'),
    );
  }
  if (staleEntries.length > 0) {
    console.error(
      [
        'Stale entries in `LEGACY_SETTINGS_UI_ALLOWED` no longer import legacy `ui.tsx` — remove them to tighten the migration ratchet:',
        ...staleEntries.map((file) => `  - ${file}`),
      ].join('\n'),
    );
  }
  if (violations.length > 0 || legacyViolations.length > 0 || staleEntries.length > 0) {
    process.exit(1);
  }
}
