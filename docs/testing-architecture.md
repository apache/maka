<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Maka AI-Native Verification Architecture

Maka is developed and evolved primarily by AI coding agents. Traditional testing heuristics—most notably the human-era xUnit test pyramid (heavy internal mocking, 1:1 white-box unit tests per helper, append-only regression test graveyards, and prose comments as documentation)—break down when code is authored by agents rather than humans:

- **White-box unit tests become tautologies**: an agent writing both implementation and mocked unit tests in the same context can encode the same misunderstanding twice and produce false-green signals.
- **White-box scaffolding blocks refactoring**: coupling tens of thousands of lines of tests to private constructors and internal call sequences turns routine agent rewrites into fixture-churn exercises.
- **Rust CI cost is dominated by compile and link passes**: dozens of separate Rust integration test binaries repeatedly linking V8, SQLite, Tokio, and `maka-mock-ai` turn GitHub Actions into the primary throughput bottleneck for high-velocity agent PRs.
- **Unverified prose rots into context poison**: LLMs weight natural-language comments heavily; stale comments actively mislead future agents into regressing working code.

## Core Principles

1. **Verification Authority Separation (Protected Oracle Surface)**: Truth definitions—core state-machine invariants, `RuntimeAuditor` / `ProtocolWatchdog` rules, `upgrade_compat.rs` time capsules, and `migrations.lock.json`—are declared in [`oracles/manifest.json`](../oracles/manifest.json). Feature-authoring agents treat protected oracles as read-only by default; intentional contract changes require explicit review (`oracle-change` PR label or `MAKA_ALLOW_ORACLE_CHANGE=1`).
2. **Ephemeral Probes vs. Permanent Oracles**: Agents should freely write disposable reproduction scripts, one-off harnesses, or live CUA checks to prove a change locally, then discard them. Only non-gameable system invariants, boundary contracts, or persisted-format checks earn permanent residence in Git.
3. **Test Code Size Is a Cost, Not a Trophy**: Prefer 100 lines of high-leverage invariants or seeded boundary chaos over 5,000 lines of hand-enumerated white-box examples. Replace line-coverage metrics with invariant coverage, fault-injection capture, and build/link latency.
4. **Hazard-Only Comments**: Never narrate what code does or duplicate internal contracts in prose. Keep only surgical warnings for non-local external hazards (OS/AppKit/SQLite quirks, Rust workspace feature unification, `SAFETY` preconditions).

## Five-Layer Verification Stack

| Layer | Purpose | Examples | Where It Runs |
| --- | --- | --- | --- |
| **Layer 0: Static Physics** | Make illegal states and governance drift unrepresentable | Rust types/enums, `rustfmt`, `migrations.lock.json`, `oracle-guard`, `comment-hygiene`, ASF headers, i18n, pure-TS `typecheck-ts`, zero-dep CI script tests | PR CI (zero Rust compile, < 2 min) & local (`just pr-check`) |
| **Layer 1: Pure-Core Invariant Models** | Explore thousands of state transitions and wire splits automatically | 7 `proptest` / invariant suites (`just invariants`): `maka-provider-protocol`, `maka-event-log`, `maka-agent-engine`, `maka-sandbox`, `apply-patch`, `maka-scheduler`, `maka-plugin-core` | Local warm-cache agent loop & post-merge CI |
| **Layer 2: Boundary World Simulation + `RuntimeAuditor`** | Torture the real `maka` binary against a deterministic provider/chaos boundary with full-stack auditing | `tools/mock-ai` (`ProtocolWatchdog`, `RuntimeAuditor`, `DiagnosticBundle`, upstream cassette calibration) + single-binary `blackbox` (`micro_chaos`, `chaos_soak`) | Local agent verification & post-merge CI (`chaos_soak` is `#[ignore]` manual opt-in via `-- --ignored`, not wired into `nightly.yml`) |
| **Layer 3: External Black-Box Contracts** | Guarantee forward upgradeability and real UI behavior independent of internals | `upgrade_compat.rs` time capsules, pixel / CUA real-app checks, iOS shell validation (`check ios`) | Post-merge `compat-post-merge.yml`, pre-release `compat-gate` in `build-release-artifacts.yml` (invoked by `nightly.yml` / `release.yml`), and `ios-ipa.yml` |
| **Layer 4: Cognitive Eval & Trace Flywheel** | Measure real-model friction and feed production failures back into oracles | `products/eval`, `tools/harness-bench`, `scripts/ci/trace-to-oracle.mjs` | Scheduled / manual eval runs |

## CI Topology & Rust Build Economics

- **PR Check (`.github/workflows/pr.yml`) stays strictly zero-Rust-compile**: fast static checks (`node scripts/ci.mjs check pr`) plus pure-TypeScript typechecking (`node scripts/ci.mjs check typecheck-ts`, matching `just pr-check`) keep PR feedback under two minutes regardless of PR volume. Pure `.ts`/`.tsx` edits rely on `typecheck-ts` during PR review; their Rust/NSH rendering regressions (such as `maka-workbench`) are caught by local warm-cache runs and post-merge `ci.yml`.
- **iOS PR & Release Boundary (`.github/workflows/ios-ipa.yml`)**: PRs matching `ios_paths` run `node scripts/ci.mjs check ios` (i18n, iOS JS/TS behavior and packaging tests, host Rust tests, and iOS Simulator `cargo check`) without building or uploading an IPA; `push` to `main` and `workflow_dispatch` build and verify the IPA.
- **Upgrade Compatibility Gate**: `compat-post-merge.yml` replays published historical time capsules on every `push` to `main`; the pre-release `compat-gate` job lives in `.github/workflows/build-release-artifacts.yml` and is invoked by both `nightly.yml` and `release.yml`.
- **Local warm-cache loop**: coding agents run affected Layer-1 invariant suites (`just invariants`, compiling in seconds without V8) and targeted single-binary black-box checks before opening PRs. The longer `mainline_reopen::chaos_soak` test is `#[ignore]` and run manually on demand (`cargo test --locked -p maka-cli --test blackbox mainline_reopen::chaos_soak -- --ignored --nocapture`).
- **Post-merge CI (`.github/workflows/ci.yml`) optimizes link passes**: consolidate multi-binary CLI integration targets into a unified `blackbox` binary + fast core invariant suites, emitting structured JSON `DiagnosticBundle` artifacts on failure so follow-up repair agents receive minimal seeds and shrunk counterexamples directly.
