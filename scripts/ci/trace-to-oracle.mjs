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

import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const secretPatterns = [
  [/Bearer\s+[A-Za-z0-9._~+/-]+=*/gi, 'Bearer [REDACTED]'],
  [/\bsk-[A-Za-z0-9_-]{12,}\b/g, 'sk-[REDACTED]'],
  [/\bgh[pousr]_[A-Za-z0-9]{16,}\b/g, 'gh_[REDACTED]'],
  [/\/Users\/[^/\s"']+/g, '/Users/[REDACTED]'],
  [/\/home\/[^/\s"']+/g, '/home/[REDACTED]'],
  [/[A-Za-z]:\\Users\\[^\\\s"']+/g, 'C:\\Users\\[REDACTED]'],
  [/[A-Za-z]:\/Users\/[^/\s"']+/g, 'C:/Users/[REDACTED]'],
];

export function redactText(input) {
  let out = String(input);
  for (const [pattern, replacement] of secretPatterns) {
    out = out.replace(pattern, replacement);
  }
  return out;
}

export function redactValue(value) {
  if (typeof value === 'string') return redactText(value);
  if (Array.isArray(value)) return value.map(redactValue);
  if (value && typeof value === 'object') {
    const out = {};
    for (const [key, entry] of Object.entries(value)) {
      if (
        /^(authorization|x-api-key|anthropic-api-key|x-goog-api-key|api-key|cookie|set-cookie|token|access_token|refresh_token|id_token|secret)$/i.test(
          key,
        )
      ) {
        out[key] = '[REDACTED]';
      } else {
        out[key] = redactValue(entry);
      }
    }
    return out;
  }
  return value;
}

export function classifyViolation(violationKind = '') {
  const kind = String(violationKind).toLowerCase();
  if (kind.startsWith('watchdog::')) {
    return {
      targetLayer: 'layer2-protocol-watchdog',
      targetHint:
        'Reproduce the wire violation in tools/mock-ai/src/watchdog.rs and products/maka/cli/tests/mainline_reopen/micro_chaos.rs.',
    };
  }
  if (kind.startsWith('storage::')) {
    return {
      targetLayer: 'layer2-storage-audit',
      targetHint:
        'Inspect SQLite header/WAL checkpoint recovery in platform/event-log and products/maka/cli/tests/mainline_reopen/micro_chaos.rs.',
    };
  }
  if (kind.startsWith('resources::') || kind.startsWith('processes::')) {
    return {
      targetLayer: 'layer2-runtime-lifecycle',
      targetHint:
        'Inspect Host shutdown, FD/RSS ceiling, or orphan child cleanup in products/maka/cli/tests/mainline_reopen/chaos_soak.rs.',
    };
  }
  if (kind.startsWith('invariant::')) {
    return {
      targetLayer: 'layer2-contract-invariant',
      targetHint:
        'Inspect custom black-box contract assertions in products/maka/cli/tests/mainline_reopen/contracts.rs or micro_chaos.rs.',
    };
  }
  if (
    kind.includes('decode') ||
    /(^|[^a-z])sse([^a-z]|$)/.test(kind) ||
    kind.includes('reconcile') ||
    kind.includes('content') ||
    kind.includes('compression')
  ) {
    return {
      targetLayer: 'layer1-invariant',
      targetHint:
        'Add a proptest invariant under plugins/agent/provider-protocol, platform/event-log, or plugins/agent/engine.',
    };
  }
  if (kind.includes('migration') || kind.includes('upgrade') || kind.includes('capsule')) {
    return {
      targetLayer: 'layer3-time-capsule',
      targetHint:
        'Extend products/maka/cli/tests/upgrade_compat.rs with forward-migration coverage.',
    };
  }
  if (kind.includes('cognitive') || kind.includes('loop') || kind.includes('prompt_drift')) {
    return {
      targetLayer: 'layer4-cognitive-eval',
      targetHint: 'Add a cognitive eval case under products/eval or tools/harness-bench.',
    };
  }
  return {
    targetLayer: 'layer2-micro-chaos',
    targetHint:
      'Add a deterministic fault rule or RuntimeAuditor invariant in tools/mock-ai and products/maka/cli/tests/mainline_reopen/micro_chaos.rs.',
  };
}

function parseBundleJson(jsonText) {
  return JSON.parse(jsonText, (key, value, context) => {
    // Preserve full 64-bit u64 seed precision; JS Number rounds integers above 2^53 - 1.
    if (key === 'seed' && typeof value === 'number' && typeof context?.source === 'string') {
      return context.source;
    }
    return value;
  });
}

export function extractDiagnosticBundles(rawText) {
  const trimmed = rawText.trim();
  if (!trimmed) return [];
  if (trimmed.startsWith('{')) {
    const parsed = parseBundleJson(trimmed);
    if (parsed?.schemaVersion === 1 && parsed?.violationKind) {
      return [parsed];
    }
  }
  const bundles = [];
  const marker = 'MAKA_DIAGNOSTIC_BUNDLE=';
  for (const line of rawText.split(/\r?\n/)) {
    const idx = line.indexOf(marker);
    if (idx !== -1) {
      bundles.push(parseBundleJson(line.slice(idx + marker.length)));
    }
  }
  return bundles;
}

export function buildOracleTriageRecord(bundle) {
  const redacted = redactValue(bundle);
  const routing = classifyViolation(redacted.violationKind);
  const rawSeed = redacted.seed;
  const seed = rawSeed !== null && rawSeed !== undefined ? String(rawSeed) : null;
  const scenario = String(redacted.scenario ?? '');
  const seedPrefix = seed !== null ? `MAKA_CHAOS_SEED=${seed} ` : '';
  let reproCommand;
  if (scenario.startsWith('contract_')) {
    reproCommand =
      'cargo test --locked -p maka-cli --test blackbox mainline_reopen::contracts -- --nocapture';
  } else if (scenario.includes('soak') || scenario.startsWith('codemode_')) {
    reproCommand = `${seedPrefix}cargo test --locked -p maka-cli --test blackbox mainline_reopen::chaos_soak -- --ignored --nocapture`;
  } else if (scenario.startsWith('micro_chaos_') || seed !== null) {
    reproCommand = `${seedPrefix}cargo test --locked -p maka-cli --test blackbox mainline_reopen::micro_chaos -- --nocapture`;
  } else {
    reproCommand = 'cargo test --locked -p maka-cli --test blackbox -- --nocapture';
  }

  return {
    schemaVersion: 1,
    sourceScenario: redacted.scenario ?? 'unknown',
    violationKind: redacted.violationKind ?? 'unknown',
    seed,
    targetLayer: routing.targetLayer,
    targetHint: routing.targetHint,
    reproCommand,
    summary: redacted.summary ?? '',
    shrunkEventSequence: Array.isArray(redacted.shrunkEventSequence)
      ? redacted.shrunkEventSequence.slice(0, 16)
      : [],
    invariantDiff: redacted.invariantDiff ?? null,
  };
}

export function redactCassetteNdjson(rawText) {
  const lines = rawText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  return (
    lines.map((line) => JSON.stringify(redactValue(JSON.parse(line)))).join('\n') +
    (lines.length ? '\n' : '')
  );
}

function main(args) {
  const [mode, inputPath, ...rest] = args;
  let outputPath = null;
  for (let i = 0; i < rest.length; i += 1) {
    if (rest[i] === '--out') {
      outputPath = rest[i + 1] ?? null;
      i += 1;
    }
  }

  if (!mode || !inputPath || !['triage', 'redact-cassette'].includes(mode)) {
    throw new Error(
      'Usage: trace-to-oracle.mjs <triage|redact-cassette> <input-file> [--out <file>]',
    );
  }

  const raw = readFileSync(inputPath, 'utf8');
  let output;
  if (mode === 'triage') {
    const bundles = extractDiagnosticBundles(raw);
    if (bundles.length === 0) {
      throw new Error(`No DiagnosticBundle JSON found in ${inputPath}`);
    }
    const records = bundles.map(buildOracleTriageRecord);
    output = JSON.stringify(records.length === 1 ? records[0] : records, null, 2) + '\n';
  } else {
    output = redactCassetteNdjson(raw);
  }

  if (outputPath) {
    writeFileSync(outputPath, output, 'utf8');
    console.log(`Wrote ${mode} output to ${outputPath}`);
  } else {
    process.stdout.write(output);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message || error);
    process.exitCode = 1;
  }
}
