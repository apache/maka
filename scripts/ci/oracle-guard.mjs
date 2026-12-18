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

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const defaultRoot = resolve(import.meta.dirname, '../..');
const manifestRelativePath = 'oracles/manifest.json';

function normalizeRepoPath(entry) {
  return entry.replaceAll('\\', '/').replace(/^\.\//, '').replace(/\/$/, '');
}

function parseManifest(raw, sourceLabel) {
  const parsed = JSON.parse(raw);
  if (parsed?.schemaVersion !== 1) {
    throw new Error(
      `Unsupported oracle manifest schemaVersion in ${sourceLabel}: ${parsed?.schemaVersion}`,
    );
  }
  if (!Array.isArray(parsed.protectedPaths) || parsed.protectedPaths.length === 0) {
    throw new Error(`Oracle manifest ${sourceLabel} must declare non-empty protectedPaths`);
  }
  return {
    schemaVersion: 1,
    overrideEnv: parsed.overrideEnv || 'MAKA_ALLOW_ORACLE_CHANGE',
    overrideLabel: parsed.overrideLabel || 'oracle-change',
    protectedPaths: parsed.protectedPaths.map(normalizeRepoPath),
  };
}

export function loadOracleManifest(root = defaultRoot) {
  const fullPath = join(root, manifestRelativePath);
  if (!existsSync(fullPath)) {
    throw new Error(`Missing oracle manifest: ${manifestRelativePath}`);
  }
  return parseManifest(readFileSync(fullPath, 'utf8'), manifestRelativePath);
}

function loadBaseOracleManifest(root, baseRef) {
  try {
    const raw = execFileSync('git', ['show', `${baseRef}:${manifestRelativePath}`], {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    return parseManifest(raw, `${baseRef}:${manifestRelativePath}`);
  } catch {
    // Manifest does not exist on base yet (e.g. initial introduction PR).
    return null;
  }
}

export function mergeEffectiveManifest(headManifest, baseManifest) {
  if (!baseManifest) {
    return headManifest;
  }
  // Base manifest is authoritative for override controls and its protectedPaths
  // cannot be removed by an unapproved PR editing oracles/manifest.json.
  const combined = new Set([...baseManifest.protectedPaths, ...headManifest.protectedPaths]);
  return {
    schemaVersion: 1,
    overrideEnv: baseManifest.overrideEnv,
    overrideLabel: baseManifest.overrideLabel,
    protectedPaths: [...combined],
  };
}

export function verifyOracleManifest(root = defaultRoot) {
  const manifest = loadOracleManifest(root);
  const missing = [];
  const seen = new Set();
  const duplicates = [];

  for (const entry of manifest.protectedPaths) {
    if (!entry || entry.startsWith('/') || entry.split('/').includes('..')) {
      throw new Error(`Invalid protected path in ${manifestRelativePath}: ${entry}`);
    }
    if (seen.has(entry)) duplicates.push(entry);
    seen.add(entry);
    if (!existsSync(join(root, entry))) {
      missing.push(entry);
    }
  }

  return {
    ok: missing.length === 0 && duplicates.length === 0,
    manifest,
    missing,
    duplicates,
  };
}

export function matchesProtectedPath(changedPath, protectedPath) {
  const candidate = normalizeRepoPath(changedPath);
  const protectedNorm = normalizeRepoPath(protectedPath);
  return candidate === protectedNorm || candidate.startsWith(`${protectedNorm}/`);
}

export function evaluateOracleDiff({
  manifest,
  baseManifest = null,
  changedFiles = [],
  env = process.env,
  prLabels = [],
}) {
  const effective = mergeEffectiveManifest(manifest, baseManifest);
  const touched = [];
  for (const file of changedFiles) {
    const normalized = normalizeRepoPath(file);
    const matched = effective.protectedPaths.find((entry) =>
      matchesProtectedPath(normalized, entry),
    );
    if (matched) {
      touched.push({ file: normalized, protectedBy: matched });
    }
  }

  if (touched.length === 0) {
    return { ok: true, authorized: true, touched: [], effectiveManifest: effective };
  }

  const envAuthorized = env?.[effective.overrideEnv] === '1';
  const labelAuthorized = prLabels.includes(effective.overrideLabel);
  const authorized = envAuthorized || labelAuthorized;

  return { ok: authorized, authorized, touched, effectiveManifest: effective };
}

function isCommitPresent(root, rev) {
  try {
    execFileSync('git', ['rev-parse', '--verify', '--quiet', `${rev}^{commit}`], {
      cwd: root,
      stdio: 'ignore',
    });
    return true;
  } catch {
    return false;
  }
}

function resolveDiffBase(root, explicitBase, prContext) {
  if (explicitBase) {
    return explicitBase;
  }
  // On GitHub PR merge commits (refs/pull/<n>/merge), HEAD^1 is the exact current base
  // branch tip, avoiding false positives when main advances between pushes.
  if (prContext.isPullRequest && isCommitPresent(root, 'HEAD^2')) {
    return 'HEAD^1';
  }
  return prContext.baseSha;
}

function readGitChangedFiles(root, baseRef) {
  if (!isCommitPresent(root, baseRef)) {
    return null;
  }
  const output = execFileSync(
    'git',
    ['diff', '--name-only', '--no-renames', '-z', baseRef, 'HEAD', '--'],
    { cwd: root, encoding: 'utf8' },
  );
  return output.split('\0').filter(Boolean);
}

function readPullRequestContext(env = process.env) {
  const isPullRequestEvent =
    typeof env.GITHUB_EVENT_NAME === 'string' && env.GITHUB_EVENT_NAME.startsWith('pull_request');
  const eventPath = env.GITHUB_EVENT_PATH;
  if (!eventPath || !existsSync(eventPath)) {
    return {
      isPullRequest: isPullRequestEvent,
      baseSha: env.MAKA_ORACLE_DIFF_BASE || null,
      labels: [],
    };
  }
  try {
    const payload = JSON.parse(readFileSync(eventPath, 'utf8'));
    const pr = payload?.pull_request;
    if (!pr) {
      return {
        isPullRequest: isPullRequestEvent,
        baseSha: env.MAKA_ORACLE_DIFF_BASE || null,
        labels: [],
      };
    }
    const labels = Array.isArray(pr.labels)
      ? pr.labels.map((label) => (typeof label === 'string' ? label : label?.name)).filter(Boolean)
      : [];
    return {
      isPullRequest: true,
      baseSha: env.MAKA_ORACLE_DIFF_BASE || pr.base?.sha || null,
      labels,
    };
  } catch {
    return {
      isPullRequest: isPullRequestEvent,
      baseSha: env.MAKA_ORACLE_DIFF_BASE || null,
      labels: [],
    };
  }
}

export function checkOracles({ root = defaultRoot, baseRef = null, env = process.env } = {}) {
  const manifestResult = verifyOracleManifest(root);
  if (!manifestResult.ok) {
    const details = [];
    if (manifestResult.missing.length) {
      details.push(`missing protected paths: ${manifestResult.missing.join(', ')}`);
    }
    if (manifestResult.duplicates.length) {
      details.push(`duplicate protected paths: ${manifestResult.duplicates.join(', ')}`);
    }
    throw new Error(`Oracle manifest check failed: ${details.join('; ')}`);
  }

  const prContext = readPullRequestContext(env);
  const mustCheckDiff = Boolean(baseRef || env.MAKA_ORACLE_DIFF_BASE || prContext.isPullRequest);
  const diffBase = resolveDiffBase(root, baseRef, prContext);

  if (!diffBase) {
    if (mustCheckDiff) {
      throw new Error(
        'Oracle guard requires a resolvable base commit in pull_request CI; fetch the PR base SHA before running.',
      );
    }
    return { manifestResult, diffResult: null };
  }

  const changedFiles = readGitChangedFiles(root, diffBase);
  if (changedFiles === null) {
    throw new Error(
      `Oracle guard could not resolve git diff base "${diffBase}"; fetch the base commit (cannot fail open).`,
    );
  }

  const baseManifest = loadBaseOracleManifest(root, diffBase);
  const diffResult = evaluateOracleDiff({
    manifest: manifestResult.manifest,
    baseManifest,
    changedFiles,
    env,
    prLabels: prContext.labels,
  });

  if (!diffResult.ok) {
    const active = diffResult.effectiveManifest;
    const lines = diffResult.touched.map(
      ({ file, protectedBy }) => `  - ${file} (protected by ${protectedBy})`,
    );
    throw new Error(
      [
        'Protected oracle files were modified without explicit authorization:',
        ...lines,
        `Add the "${active.overrideLabel}" PR label after independent review, or set ${active.overrideEnv}=1 for an intentional oracle update.`,
      ].join('\n'),
    );
  }

  return { manifestResult, diffResult };
}

function main(args) {
  const [action = 'check', ...rest] = args;
  if (action !== 'check') {
    throw new Error('Usage: oracle-guard.mjs check [--base <rev>]');
  }
  let baseRef = null;
  for (let i = 0; i < rest.length; i += 1) {
    if (rest[i] === '--base') {
      baseRef = rest[i + 1] ?? null;
      if (!baseRef) {
        throw new Error('Missing value for --base');
      }
      i += 1;
    } else {
      throw new Error(`Unknown argument: ${rest[i]}`);
    }
  }
  const { manifestResult, diffResult } = checkOracles({ baseRef });
  const suffix = diffResult
    ? `, checked diff (${diffResult.touched.length} protected path(s) touched)`
    : '';
  console.log(
    `Oracle guard OK (${manifestResult.manifest.protectedPaths.length} protected path(s)${suffix})`,
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message || error);
    process.exitCode = 1;
  }
}
