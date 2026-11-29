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

import { readFileSync } from 'node:fs';

export const taskHelperConsumers = [
  'maka-cli',
  'maka-agent-native',
  'maka-agent-engine',
  'maka-computer-native',
  'maka-eval',
];
export const taskHelperBinaries = [
  { package: 'maka-cli', binary: 'maka' },
  { package: 'maka-python-runtime', binary: 'maka-python-worker' },
];

export const manifests = {
  root: 'Cargo.toml',
  termina: 'third-party/termina/Cargo.toml',
  nsh: 'third-party/nsh/Cargo.toml',
};

const bundledPackages = Object.values(
  JSON.parse(
    readFileSync(new URL('../../products/maka/bundle/package-inputs.json', import.meta.url)),
  ),
);

const sharedProductContractInputs = [
  'products/maka/bundle',
  'packages/plugin-sdk',
  'plugins/shared',
  'plugins/application/gateway',
];
export const productInputs = [
  ...bundledPackages,
  'products/maka/bundle',
  'packages/plugin-sdk',
  'patches',
  'plugins/shared',
  'scripts/plugins',
  'scripts/rust/product.mjs',
];
const uiProductInputs = productInputs.filter(
  (entry) => !sharedProductContractInputs.includes(entry),
);
const nonWorkbenchProductInputs = productInputs.filter(
  (entry) => entry !== 'products/maka/workbench',
);
const distributionInputs = [
  'scripts/asf-source-release.mjs',
  'scripts/rust/build-v8.mjs',
  'scripts/rust/cargo.mjs',
  'scripts/rust/v8-source.json',
  'scripts/rust/v8-prebuilts.json',
  'scripts/rust/v8-cache.mjs',
  'scripts/rust/v8-prebuilt.mjs',
  'scripts/rust/compile-v8.mjs',
  'scripts/rust/v8-notices.mjs',
  'scripts/rust/license-files.mjs',
  'scripts/rust/license-source.mjs',
  'scripts/rust/notices.mjs',
  'scripts/rust/notices-sources.json',
  'scripts/rust/licenses',
  'scripts/rust/nightly-manifest.mjs',
  'scripts/rust/package-nightly.mjs',
  'scripts/rust/compat-capsule.mjs',
  'scripts/rust/migration-lock.mjs',
  'scripts/rust/migrations.lock.json',
  'scripts/install-nightly.sh',
];
const bundledSkillInputs = [
  'skills/maka-generative-ui',
  'skills/maka-plugin-authoring',
  'skills/maka-theme',
];
const skillInputs = [...bundledSkillInputs, 'platform/computer-use/skills'];
const externalCodexFixture = 'products/maka/cli/tests/support/external_codex_cli.mjs';
const externalAgentFixture = 'products/maka/terminal-shell/tests/support/external-agent-cli.mjs';
const desktopInputs = [
  ...productInputs,
  ...skillInputs,
  externalCodexFixture,
  externalAgentFixture,
];

export const productConsumers = [
  'maka-cli',
  'maka-terminal-shell',
  'maka-workbench',
  'maka-desktop-shell',
  'maka-ui-build',
];
const skillConsumers = [
  'maka-skills',
  'maka-skills-native',
  'maka-cli',
  'maka-terminal-shell',
  'maka-computer-use',
];
const distributionConsumers = [
  'maka-cli',
  'maka-desktop-shell',
  'maka-host-shell',
  'maka-python-runtime',
  'maka-updater',
];

// Device packaging has its own macOS workflow. The Rust crates also run in
// the normal root workspace suite, and the Node test in tooling-tests.
export const iosValidation = {
  scriptTest: 'scripts/rust/package-ios.test.mjs',
  packages: ['maka-remote-client', 'maka-ios-shell'],
  simulator: 'aarch64-apple-ios-sim',
};

export const suites = {
  tooling: { always: true },
  root: {
    workspace: 'root',
    packages: 'workspace',
    cargoArgs: ['--locked', '--workspace'],
    profile: 'ci',
    extraInputPackages: [
      {
        inputs: sharedProductContractInputs,
        packages: [
          ...productConsumers,
          'maka-i18n',
          'maka-agent-facts',
          'maka-computer-use',
          'maka-agent-native',
          'maka-skills',
          'maka-skills-native',
        ],
      },
      { inputs: uiProductInputs, packages: productConsumers },
      {
        inputs: [
          'packages/plugin-sdk',
          'scripts/rust/package-ios.mjs',
          'plugins/agent/conversations/navigationTriggers.ts',
          'plugins/agent/composer/ui/composerCompletionSyntax.ts',
          'products/maka/workbench/app/composerCommands.ts',
        ],
        packages: ['maka-ios-shell'],
      },
      { inputs: skillInputs, packages: skillConsumers },
      { inputs: distributionInputs, packages: distributionConsumers },
      {
        inputs: ['products/maka/workbench/tests/fonts'],
        packages: ['maka-workbench', 'maka-terminal-shell', 'maka-cli'],
      },
      { inputs: [externalCodexFixture], packages: ['maka-cli'] },
      { inputs: [externalAgentFixture], packages: ['maka-terminal-shell'] },
    ],
    affectedFilter: true,
  },
  bridge: {
    workspace: 'root',
    packages: ['maka-cli', 'maka-computer-use'],
    cargoArgs: [
      '--locked',
      '-p',
      'maka-computer-use',
      '--no-default-features',
      '--lib',
      '--test',
      'integration',
    ],
    extraInputs: ['platform/computer-use/skills'],
  },
  desktop: {
    workspace: 'root',
    packages: ['maka-cli'],
    cargoArgs: [
      '--locked',
      '-p',
      'maka-cli',
      '--features',
      'desktop-tests',
      '--test',
      'native-desktop',
    ],
    targetArgs: ['--test', 'native-desktop'],
    filter: 'binary_id(=maka-cli::native-desktop) & test(terminal::desktop_new_session)',
    extraInputs: desktopInputs,
  },
  'native-build': {
    workspace: 'root',
    packages: ['maka-cli', 'maka-desktop-shell', 'maka-host-shell', 'maka-python-runtime'],
    extraInputs: [
      ...productInputs,
      ...skillInputs,
      ...distributionInputs,
      'scripts/rust/build-cli.mjs',
    ],
  },
  contracts: {
    workspace: 'root',
    packages: ['maka-schema', 'maka-workbench'],
    extraInputs: [
      ...productInputs,
      'products/maka/ios-shell/app',
      'products/maka/ios-shell/locales',
      'products/maka/terminal-shell/tests/real_host',
      'skills/maka-plugin-authoring/assets',
    ],
  },
  product: {
    workspace: 'root',
    packages: [
      'maka-ui-build',
      'maka-cli',
      'maka-desktop-shell',
      'maka-host-shell',
      'maka-python-runtime',
    ],
    extraInputs: [...productInputs, ...distributionInputs],
  },
  termina: {
    workspace: 'termina',
    packages: ['termina'],
    cargoArgs: ['--locked', '--manifest-path', manifests.termina, '--lib'],
    profile: 'default',
  },
  nsh: {
    workspace: 'nsh',
    packages: [
      'nsh-core',
      'nsh-macros',
      'nsh-i18n',
      'nsh-updater',
      'nsh-base',
      'nsh-engine',
      'nsh-js',
      'nsh-testing',
      'nsh-platform-tui',
      'nsh-tui-host',
      'nsh-terminal',
      'nsh-cli',
      'nsh-dev',
      'nsh-bundler',
      'nsh-package',
      'nsh-platform-web',
    ],
    cargoArgs: [
      '--locked',
      '--manifest-path',
      manifests.nsh,
      '-p',
      'nsh-core',
      '-p',
      'nsh-macros',
      '-p',
      'nsh-i18n',
      '-p',
      'nsh-updater',
      '-p',
      'nsh-base',
      '-p',
      'nsh-engine',
      '-p',
      'nsh-js',
      '-p',
      'nsh-testing',
      '-p',
      'nsh-platform-tui',
      '-p',
      'nsh-tui-host',
      '-p',
      'nsh-terminal',
      '-p',
      'nsh-cli',
      '-p',
      'nsh-dev',
      '-p',
      'nsh-bundler',
      '-p',
      'nsh-package',
      '--features',
      'nsh-testing/agent,nsh-dev/client,nsh-dev/server',
    ],
    extraInputs: ['third-party/nsh/crates/nsh-platform-web/web'],
  },
  pixels: {
    workspace: 'root',
    packages: ['maka-terminal-shell'],
    cargoArgs: ['--locked', '-p', 'maka-terminal-shell', '--test', 'native-pixels'],
    targetArgs: ['--test', 'native-pixels'],
    filter: 'binary_id(=maka-terminal-shell::native-pixels)',
    extraInputs: [...productInputs, externalAgentFixture],
  },
  'linux-nsh': {
    workspace: 'nsh',
    packages: ['nsh-platform-linux'],
    cargoArgs: ['--locked', '--manifest-path', manifests.nsh, '-p', 'nsh-platform-linux', '--lib'],
  },
  'macos-nsh': {
    workspace: 'nsh',
    packages: ['nsh-platform-apple', 'nsh-platform-macos', 'nsh-cli'],
    cargoArgs: [
      '--locked',
      '--manifest-path',
      manifests.nsh,
      '-p',
      'nsh-platform-apple',
      '-p',
      'nsh-platform-macos',
      '--features',
      'nsh-platform-macos/terminal',
      '--lib',
    ],
  },
  'macos-surface': {
    workspace: 'nsh',
    packages: ['nsh-platform-macos'],
    cargoArgs: [
      '--locked',
      '--manifest-path',
      manifests.nsh,
      '-p',
      'nsh-platform-macos',
      '--features',
      'terminal',
      '--test',
      'terminal_native',
    ],
  },
  'linux-desktop': {
    workspace: 'root',
    packages: ['maka-desktop-shell'],
    cargoArgs: [
      '--locked',
      '--workspace',
      '--bin',
      'maka-desktop-shell',
      '--test',
      'open_directly',
    ],
    filter: 'package(=maka-desktop-shell)',
    extraInputs: productInputs,
  },
  'macos-desktop': {
    workspace: 'root',
    packages: ['maka-desktop-shell'],
    cargoArgs: ['--locked', '-p', 'maka-desktop-shell'],
    targetArgs: ['--bin', 'maka-desktop-shell', '--test', 'open_directly'],
    filter: 'package(=maka-desktop-shell)',
    extraInputs: [...productInputs, 'products/maka/cli/src/application/command_line.rs'],
  },
  'windows-desktop': {
    workspace: 'root',
    packages: ['maka-desktop-shell', 'maka-workbench', 'maka-cli'],
    cargoArgs: [
      '--locked',
      '-p',
      'maka-desktop-shell',
      '-p',
      'maka-workbench',
      '-p',
      'maka-cli',
      '--lib',
      '--bin',
      'maka-desktop-shell',
      '--bin',
      'maka',
      '--test',
      'open_directly',
    ],
    targetArgs: [
      '--lib',
      '--bin',
      'maka-desktop-shell',
      '--bin',
      'maka',
      '--test',
      'open_directly',
    ],
    filter:
      '(binary_id(=maka-cli::bin/maka) & test(=windows::tests::desktop_releases_only_its_private_console)) | ' +
      'package(=maka-desktop-shell) | (package(=maka-workbench) & (test(=bindings::quick_tools::windows_history::tests::isolated_windows_history_round_trip) | test(~bindings::quick_tools::start_menu::tests::)))',
    extraInputs: productInputs,
  },
  'windows-skills': {
    workspace: 'root',
    packages: ['maka-skills-native'],
    cargoArgs: ['--locked', '-p', 'maka-skills-native', '--lib'],
    targetArgs: ['--lib'],
    filter: 'package(=maka-skills-native) & kind(lib)',
    extraInputs: [...bundledSkillInputs, ...sharedProductContractInputs],
  },
  'windows-ci': {
    workspace: 'root',
    packages: [],
    cargoArgs: [],
    extraInputs: ['scripts/ci', 'scripts/ci.mjs', 'scripts/ci.test.mjs'],
  },
  'windows-nsh': {
    workspace: 'nsh',
    packages: ['nsh-platform-windows', 'nsh-windows-app', 'nsh-windows-host', 'gallery-native'],
    cargoArgs: [
      '--locked',
      '--manifest-path',
      manifests.nsh,
      '-p',
      'nsh-platform-windows',
      '--features',
      'terminal',
      '--lib',
    ],
    extraInputs: ['third-party/nsh/crates/nsh-cli/src/templates/rust/main.rs'],
  },
  'macos-host': {
    workspace: 'root',
    packages: ['maka-cli', 'maka-host-shell'],
    cargoArgs: ['--locked', '-p', 'maka-cli', '--bin', 'maka', '--test', 'integration'],
    targetArgs: ['--bin', 'maka', '--test', 'integration'],
    filter:
      '(binary_id(=maka-cli::bin/maka) & test(deployment::host_identity::tests::)) | ' +
      '(binary_id(=maka-cli::integration) & (test(terminal_shell::) | test(remote_transport::)))',
    extraInputs: [
      ...distributionInputs,
      'scripts/rust/build-cli.mjs',
      'scripts/rust/build-cli.test.mjs',
      'scripts/rust/run-cli.mjs',
      'scripts/rust/run-cli.test.mjs',
    ],
  },
  'agent-execution': {
    workspace: 'root',
    packages: ['maka-cli'],
    cargoArgs: ['--locked', '-p', 'maka-cli', '--test', 'external_jobs'],
    targetArgs: ['--test', 'external_jobs'],
    filter: 'binary_id(=maka-cli::external_jobs)',
    extraInputs: [...nonWorkbenchProductInputs, ...skillInputs, externalCodexFixture],
  },
  'windows-shell': {
    workspace: 'root',
    packages: [
      'maka-cli',
      'maka-agent-native',
      'maka-process',
      'maka-processes-native',
      'maka-settings-native',
      'maka-host-runtime',
      'maka-sandbox',
      'maka-external-agent',
      'maka-fs-tools',
    ],
    cargoArgs: [
      '--locked',
      '-p',
      'maka-cli',
      '-p',
      'maka-agent-native',
      '-p',
      'maka-processes-native',
      '-p',
      'maka-process',
      '-p',
      'maka-settings-native',
      '-p',
      'maka-host-runtime',
      '-p',
      'maka-sandbox',
      '-p',
      'maka-external-agent',
      '-p',
      'maka-fs-tools',
    ],
    targetArgs: ['--lib', '--test', 'integration'],
    filter: [
      '(binary_id(=maka-cli::integration) & test(sandbox::isolated::))',
      '(package(=maka-agent-native) & test(transcript_uses_the_windows_launch_directory_spelling))',
      '(package(=maka-process) & test(drained_job_with_failed_cleanup_keeps_local_resources_open))',
      '(package(=maka-processes-native) & test(managed_worktree_shell_keeps_writes_inside_its_workspace))',
      '(package(=maka-sandbox) & kind(lib) & (test(resolved_path_projection) | test(target_identity_survives_rename_and_does_not_adopt_a_replacement_or_deleted_id)))',
      '(package(=maka-process) & test(git_bash))',
      '(package(=maka-settings-native) & test(shell_setting_rejects_invalid_bash_and_persists_valid_host_choice))',
      'binary_id(=maka-process::integration)',
      '(package(=maka-process) & test(isolated::windows_tests::))',
      '(package(=maka-external-agent) & test(install::archive::tests::))',
      '(package(=maka-fs-tools) & test(write_target::windows::tests::))',
      '(package(=maka-host-runtime) & (test(sandbox::windows::guards::tests::) | test(sandbox::windows::policy::tests::)))',
      '(package(=maka-sandbox) & kind(lib) & test(native_task_namespace_can_be_denied_by_policy))',
    ].join(' | '),
  },
  native: {
    workspace: 'root',
    packages: ['maka-computer-use'],
    cargoArgs: ['--locked', '-p', 'maka-computer-use', '--lib', '--features', 'native-desktop'],
    targetArgs: ['--lib'],
    filter:
      'package(=maka-computer-use) & kind(lib) & (' +
      [
        'test(macos::controller::tests::)',
        'test(macos::tcc::tests::)',
        'test(system_permission::process::tests::)',
        'test(desktop::worker::macos::tests::)',
      ].join(' | ') +
      ')',
  },
};

export const workers = [
  {
    id: 'linux-checks',
    suites: ['contracts', 'product', 'native-build', 'native', 'linux-desktop', 'bridge'],
    runner: 'ubuntu-latest',
    workspace: 'root',
    dependencies: 'headless',
    javascript: true,
    compile: true,
    cacheRole: 'root',
    saveCache: false,
  },
  {
    id: 'termina',
    suites: ['termina'],
    runner: 'ubuntu-latest',
    workspace: 'termina',
    dependencies: '',
    javascript: false,
    compile: true,
    saveCache: true,
  },
  {
    id: 'nsh',
    suites: ['nsh', 'linux-nsh'],
    runner: 'ubuntu-latest',
    workspace: 'nsh',
    dependencies: 'headless',
    javascript: false,
    compile: true,
    saveCache: true,
  },
  {
    id: 'macos-nsh',
    suites: ['macos-nsh', 'macos-surface'],
    runner: 'macos-latest',
    workspace: 'nsh',
    dependencies: '',
    javascript: false,
    compile: true,
    saveCache: true,
  },
  {
    id: 'windows-nsh',
    suites: ['windows-nsh'],
    runner: 'windows-latest',
    workspace: 'nsh',
    dependencies: '',
    javascript: false,
    compile: true,
    saveCache: true,
  },
  {
    id: 'native-macos',
    suites: ['native', 'macos-host', 'macos-desktop', 'agent-execution', 'desktop', 'pixels'],
    cargoScope: [
      '--locked',
      '-p',
      'maka-cli',
      '-p',
      'maka-desktop-shell',
      '-p',
      'maka-terminal-shell',
      '-p',
      'maka-computer-use',
      '-p',
      'maka-python-runtime',
      '--features',
      'maka-cli/desktop-tests',
    ],
    runner: 'macos-latest',
    workspace: 'root',
    dependencies: '',
    javascript: true,
    compile: true,
    saveCache: true,
  },
  {
    id: 'native-windows',
    suites: [
      'native',
      'windows-shell',
      'agent-execution',
      'windows-desktop',
      'windows-skills',
      'windows-ci',
      'desktop',
      'pixels',
    ],
    cargoScope: [
      '--locked',
      '-p',
      'maka-processes-native',
      '-p',
      'maka-cli',
      '-p',
      'maka-agent-native',
      '-p',
      'maka-desktop-shell',
      '-p',
      'maka-terminal-shell',
      '-p',
      'maka-computer-use',
      '-p',
      'maka-python-runtime',
      '-p',
      'maka-process',
      '-p',
      'maka-settings-native',
      '-p',
      'maka-host-runtime',
      '-p',
      'maka-sandbox',
      '-p',
      'maka-external-agent',
      '-p',
      'maka-fs-tools',
      '-p',
      'maka-skills-native',
      '-p',
      'maka-workbench',
      '--features',
      'maka-cli/desktop-tests',
    ],
    runner: 'windows-latest',
    workspace: 'root',
    dependencies: '',
    javascript: true,
    compile: true,
    saveCache: true,
  },
];
