# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements.  See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership.  The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License.  You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied.  See the License for the
# specific language governing permissions and limitations
# under the License.

set positional-arguments

# Show recipes grouped by workflow.
default:
    @just --list --unsorted

# Install locked JavaScript dependencies when their inputs or installation changed.
[group('Development')]
setup:
    node scripts/setup.mjs

# Build and run Maka with the local native or bridge capabilities.
[group('Development')]
run *args: setup
    node scripts/rust/run-cli.mjs "$@"

# Launch the standalone Native UI Gallery (pass --capture-dir DIR for 2x AppKit screenshots).
[group('Development')]
gallery *args: setup
    cargo run --locked -p maka-desktop-shell --example design_gallery -- "$@"

# Build Maka, the desktop shell and Python worker (--release / --target / --timings).
[group('Development')]
build *args: setup
    node scripts/rust/build-cli.mjs "$@"

# Create a local macOS code-signing certificate so rebuilds keep privacy grants.
[group('Development')]
setup-dev-signing:
    node scripts/rust/setup-dev-signing.mjs

# Install the Forge backend and shared compiler cache under ~/.forge.
[group('Development')]
setup-forge:
    node scripts/rust/setup-forge.mjs

# Build Maka with Forge (run setup-forge once); shares compiled units across worktrees.
[group('Development')]
build-forge *args: setup
    MAKA_USE_FORGE=1 node scripts/rust/build-cli.mjs "$@"

# Run Maka with Forge (run setup-forge once).
[group('Development')]
run-forge *args: setup
    MAKA_USE_FORGE=1 node scripts/rust/run-cli.mjs "$@"

# Export the selected plugins using the lightweight NSH compiler.
[group('Development')]
product *args: setup
    npm --workspace @maka-agent/product run build -- "$@"

# Check the root workspace, product, tooling and terminal; setup runs once.
[group('Checks')]
check: setup fmt-check typecheck test-js test test-termina licenses migrations i18n oracles comments

# Format Rust, JavaScript, TypeScript and project metadata.
[group('Checks')]
fmt: setup
    cargo fmt --all
    node node_modules/@biomejs/biome/bin/biome format --write .

# Verify protected oracle manifest and diff rules.
[group('Checks')]
oracles:
    node scripts/ci/oracle-guard.mjs check

# Verify comment hygiene across tracked source files.
[group('Checks')]
comments:
    node scripts/ci/comment-hygiene.mjs check

# Verify formatting without rewriting files.
[group('Checks')]
fmt-check: setup
    node scripts/ci.mjs check format

# Verify generated contracts, TypeScript consumers and the workbench UI sources.
[group('Checks')]
typecheck: setup
    node scripts/ci.mjs run contracts

# Run the pure-TypeScript typecheck gate without Rust compilation.
[group('Checks')]
typecheck-ts: setup
    node scripts/ci.mjs check typecheck-ts

# Regenerate checked-in workbench UI TypeScript declarations from Rust bindings.
[group('Development')]
ui-types-generate:
    cargo run --locked -p maka-workbench --example ui_types -- --write

# Run Rust behavior tests; pass nextest filters after the recipe name.
[group('Checks')]
test *args: setup
    node scripts/ci.mjs run root "$@"

# Exercise the workbench in the real desktop renderer; pass nextest filters after the recipe name.
[group('Checks')]
test-desktop *args: setup
    node scripts/ci.mjs run desktop "$@"

# Check the vendored terminal input library with the shared Cargo artifacts.
[group('Checks')]
test-termina:
    node scripts/ci.mjs run termina

# Check tooling and the exported product; native CLI composition is a Rust integration test.
[group('Checks')]
test-js: setup
    node scripts/ci.mjs check tooling-tests
    node scripts/ci.mjs run product

# Verify source headers and the reviewed dependency and notice snapshots.
[group('Checks')]
licenses: setup
    node scripts/ci.mjs check licenses
    node scripts/ci.mjs check notices

# Verify sealed SQLite migrations remain immutable and monotonically ordered.
[group('Checks')]
migrations:
    node scripts/ci.mjs check migrations

# Verify all locale catalogs, ICU placeholders, and localized docs stay synchronized.
[group('Checks')]
i18n:
    node scripts/ci.mjs check i18n

# Run zero-Rust-compile PR checks matching .github/workflows/pr.yml (fast checks + TypeScript typecheck).
[group('Checks')]
pr-check: setup
    node scripts/ci.mjs check pr
    node scripts/ci.mjs check typecheck-ts

# Run fast, zero-V8 Layer-1 pure-core proptest invariant suites locally.
[group('Checks')]
invariants:
    node scripts/ci.mjs check invariants

# Create a reviewed ASF source archive.
[group('Release')]
source version revision="HEAD": setup
    node scripts/asf-source-release.mjs create --version "$1" --revision "$2"

# The website has its own manifest and lockfile.
[group('Website')]
website-setup:
    npm --prefix website ci --no-audit --no-fund

[group('Website')]
website-dev *args:
    npm --prefix website run dev -- "$@"

[group('Website')]
website-check:
    npm --prefix website run test:dist
