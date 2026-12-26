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
import { constants, existsSync } from 'node:fs';
import { release as osRelease } from 'node:os';
import { parseArgs } from 'node:util';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { basename, delimiter, dirname, join, resolve } from 'node:path';
import {
  chmod,
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  rename,
  rm,
  writeFile,
} from 'node:fs/promises';
import { cargoBuild } from './cargo.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));

async function readBundleLocalizations(repositoryRoot) {
  const manifest = JSON.parse(
    await readFile(join(repositoryRoot, 'locales.manifest.json'), 'utf8'),
  );
  return manifest.locales.map((entry) => entry.appleLocalization);
}

export function rustTarget(platform = process.platform, arch = process.arch) {
  const cpu = { x64: 'x86_64', arm64: 'aarch64' }[arch];
  const os = { darwin: 'apple-darwin', linux: 'unknown-linux-gnu', win32: 'pc-windows-msvc' }[
    platform
  ];
  if (!cpu || !os) throw new Error(`Unsupported Maka target: ${platform}/${arch}`);
  return `${cpu}-${os}`;
}

function developmentFeatures(env, platform, release) {
  const mode = env.MAKA_CUA_BUILD_MODE ?? 'auto';
  if (!['auto', 'native', 'bridge'].includes(mode))
    throw new Error('MAKA_CUA_BUILD_MODE must be auto, native, or bridge');
  const bridge =
    mode === 'bridge' ||
    (mode === 'auto' && platform === 'linux' && release.toLowerCase().includes('microsoft'));
  return bridge ? ['--no-default-features'] : [];
}

const linuxMultiarchDirs = {
  'x86_64-unknown-linux-gnu': '/usr/lib/x86_64-linux-gnu',
  'aarch64-unknown-linux-gnu': '/usr/lib/aarch64-linux-gnu',
};

const LINUX_GLIBC_FLOOR = '2.28';
const MACOS_DEPLOYMENT_FLOOR = '11.0';

export function cargoPortableTargetSpec(triple) {
  if (triple.includes('-linux-')) return `${triple}.${LINUX_GLIBC_FLOOR}`;
  if (triple.includes('-apple-darwin')) return `${triple}.${MACOS_DEPLOYMENT_FLOOR}`;
  if (triple.includes('-pc-windows-msvc')) return triple;
  throw new Error(`Unsupported cargo-portable target: ${triple}`);
}

// cargo-portable links against a glibc 2.28 stub sysroot and excludes host system
// library directories; pass host dirs via `-C link-arg=-L...` (never `-L native=...`)
// so GTK/X11/Vulkan resolve at final link time without entering rustc's archive search
// path ahead of crate OUT_DIRs (where host static libraries like Ubuntu's libsqlite3.a
// silently shadow bundled -sys crates). Pass the glibc stub sysroot itself via
// `-L native=<sysroot>` so rustc emits it ahead of crate-emitted native search paths
// (such as x11's `cargo:rustc-link-search=native=/usr/lib/<multiarch>`) and ahead of
// final link-args; without that, rust-lld would resolve `-lc` against host glibc.
// Host .so files (e.g. Ubuntu's libvulkan.so) internally reference newer host glibc
// symbols, so allow undefined symbols inside external shared libraries while still
// requiring our own binary to satisfy 2.28.
export function linuxSystemLibraryRustflags(
  triple,
  env = {},
  exists = existsSync,
  { sysroot } = {},
) {
  const multiarch = linuxMultiarchDirs[triple];
  const candidates =
    multiarch && exists(multiarch) ? [multiarch, '/usr/lib'] : ['/usr/lib64', '/usr/lib'];
  const dirs = candidates.filter((dir) => exists(dir));
  if (!dirs.length) return {};
  const key = `CARGO_TARGET_${triple.toUpperCase().replace(/-/g, '_')}_RUSTFLAGS`;
  const existing = env[key]?.trim() ?? '';
  const hasFlag = (flag) =>
    new RegExp(`(?:^|\\s)${flag.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?:\\s|$)`).test(existing);
  const sysrootFlag = sysroot ? `-L native=${sysroot}` : null;
  const leading = sysrootFlag && !hasFlag(sysrootFlag) ? [sysrootFlag] : [];
  const trailing = [
    ...dirs.map((dir) => `-C link-arg=-L${dir}`),
    '-C link-arg=-Wl,--allow-shlib-undefined',
  ].filter((flag) => !hasFlag(flag));
  if (!leading.length && !trailing.length) return {};
  return {
    [key]: [...leading, ...(existing ? [existing] : []), ...trailing].join(' '),
  };
}

export function cargoPortableEnv(
  triple,
  { cwd = root, env = process.env, native = false, exec = execFileSync, exists = existsSync } = {},
) {
  const targetSpec = cargoPortableTargetSpec(triple);
  const isLinux = triple.includes('-linux-');
  const isDarwin = triple.includes('-apple-darwin');
  if (isDarwin && !env.SDKROOT?.trim()) {
    throw new Error(
      `Cross-compiling ${triple} requires SDKROOT (run: cargo-portable fetch-macos-sdk)`,
    );
  }
  const raw = exec(
    'cargo-portable',
    ['env', '--target', targetSpec, '--cmake', '--bindgen', '--json'],
    { cwd, env, encoding: 'utf8' },
  );
  const {
    env: portableVars = {},
    path_prepend: pathPrepend = [],
    path_append: pathAppend = [],
  } = JSON.parse(raw);
  const lower = triple.replace(/-/g, '_');
  const pkgConfigSysrootKey = `PKG_CONFIG_SYSROOT_DIR_${lower}`;
  let sysroot;
  const filteredVars = { ...portableVars };
  const useNativeLinux = native && isLinux;
  if (useNativeLinux) {
    sysroot =
      filteredVars[pkgConfigSysrootKey]?.trim() ||
      exec('cargo-portable', ['sysroot', '--target', targetSpec], {
        cwd,
        env,
        encoding: 'utf8',
      }).trim() ||
      undefined;
    // Native Linux builds link host GTK/GLib/GStreamer/X11/Wayland packages via
    // host pkg-config; drop cargo-portable's empty stub pkg-config overrides so
    // host .pc files remain discoverable while keeping cross builds isolated.
    delete filteredVars[`PKG_CONFIG_${lower}`];
    delete filteredVars[`PKG_CONFIG_LIBDIR_${lower}`];
    delete filteredVars[pkgConfigSysrootKey];
  }
  const merged = {
    ...env,
    ...filteredVars,
    ...(pathPrepend.length || pathAppend.length
      ? {
          PATH: [...pathPrepend, ...(env.PATH ? [env.PATH] : []), ...pathAppend].join(delimiter),
        }
      : {}),
  };
  return useNativeLinux
    ? { ...merged, ...linuxSystemLibraryRustflags(triple, merged, exists, { sysroot }) }
    : merged;
}

export async function compileCli({
  release = false,
  profile,
  target,
  timings = false,
  headless = false,
  desktop = !headless,
  repositoryRoot = root,
  env = process.env,
  platform = process.platform,
  arch = process.arch,
  osRelease: releaseName = osRelease(),
} = {}) {
  const host = rustTarget(platform, arch);
  const triple = target ?? host;
  const isRelease = release || (profile !== undefined && profile !== 'dev');
  const linuxRelease = isRelease && target !== undefined && triple.includes('-linux-');
  const macosCross = platform !== 'darwin' && triple.includes('-apple-darwin');
  const windowsCross = platform !== 'win32' && triple.includes('-pc-windows-msvc');
  const useCargoPortable = linuxRelease || macosCross || windowsCross;
  if (linuxRelease && !/^(x86_64|aarch64)-unknown-linux-gnu$/u.test(triple)) {
    throw new Error('Linux releases require an x86_64 or aarch64 GNU target');
  }
  if (macosCross && !/^(x86_64|aarch64)-apple-darwin$/u.test(triple)) {
    throw new Error('macOS cross-compilation requires an x86_64 or aarch64 Darwin target');
  }
  if (windowsCross && !/^(x86_64|aarch64)-pc-windows-msvc$/u.test(triple)) {
    throw new Error('Windows cross-compilation requires an x86_64 or aarch64 MSVC target');
  }
  // Pin Linux glibc and cross-compiled macOS/Windows MSVC toolchains via cargo-portable env
  // so plain Cargo (or Forge on Linux) builds under the standard Rust triple.
  const args = [
    'build',
    '--locked',
    '-p',
    'maka-cli',
    ...(desktop ? ['-p', 'maka-desktop-shell'] : []),
    ...(desktop && triple.includes('-apple-darwin') ? ['-p', 'maka-host-shell'] : []),
    '-p',
    'maka-python-runtime',
  ];
  if (headless) args.push('--no-default-features', '--bin', 'maka', '--bin', 'maka-python-worker');
  else if (desktop && isRelease) {
    args.push('--bin', 'maka', '--bin', 'maka-desktop-shell', '--bin', 'maka-python-worker');
    if (triple.includes('-apple-darwin')) args.push('--bin', 'maka-host-shell');
    if (triple.includes('-windows-')) args.push('--bin', 'maka-service');
  } else if (!isRelease && triple === host)
    args.push(...developmentFeatures(env, platform, releaseName));
  if (profile) args.push('--profile', profile);
  else if (release) args.push('--release');
  if (timings) args.push('--timings');
  if (target) args.push('--target', target);
  const buildEnv = useCargoPortable
    ? cargoPortableEnv(triple, { cwd: repositoryRoot, env, native: triple === host })
    : env;
  const result = await cargoBuild(args, { cwd: repositoryRoot, env: buildEnv });
  const artifact = result.executables.get('maka');
  const binary = artifact?.path;
  if (result.code === 0 && !result.signal && !binary)
    throw new Error('Cargo did not report the Maka executable');
  if (result.code === 0 && !result.signal && !artifact.outDir)
    throw new Error('Cargo did not report the Maka build output directory');
  if (result.code === 0 && !result.signal && useCargoPortable) {
    const builtBinaries = [...result.executables.values()].map((entry) => entry.path);
    execFileSync(
      'cargo-portable',
      ['audit', '--target', cargoPortableTargetSpec(triple), ...builtBinaries],
      { cwd: repositoryRoot, env: buildEnv, stdio: 'inherit' },
    );
  }
  if (
    result.code === 0 &&
    !result.signal &&
    desktop &&
    triple.includes('-apple-darwin') &&
    platform === 'darwin'
  ) {
    const directory = dirname(binary);
    await stageDesktopBundle(
      repositoryRoot,
      join(directory, 'maka-desktop-shell'),
      join(directory, 'Maka.app'),
      [],
      { development: !isRelease },
    );
  }
  return {
    code: result.code,
    signal: result.signal,
    binary,
    bundleInputs: artifact?.outDir && join(artifact.outDir, 'product', 'bundle-inputs.json'),
  };
}

export async function buildCli(options = {}) {
  const { code, signal, binary, bundleInputs } = await compileCli(options);
  if (code !== 0 || signal) throw new Error(`Maka build failed: ${signal ?? code}`);
  return { binary, bundleInputs };
}

/**
 * The desktop shell's path from the directory holding `maka`. macOS shows a
 * process with the name and icon of the bundle its executable is in, so there
 * the shell runs from inside `Maka.app`.
 */
export function desktopShell(platform) {
  if (platform === 'darwin') return join('Maka.app', 'Contents', 'MacOS', 'maka-desktop-shell');
  return platform === 'win32' ? 'maka-desktop-shell.exe' : 'maka-desktop-shell';
}

/** The desktop's identity; the shell gives its window the same application id. */
const desktopApp = {
  id: 'org.apache.maka.desktop',
  name: 'Maka',
  extra: [
    [
      'CFBundleURLTypes',
      [
        {
          CFBundleURLName: 'org.apache.maka.room-invite',
          CFBundleTypeRole: 'Editor',
          CFBundleURLSchemes: ['maka'],
        },
      ],
    ],
    [
      'NSMicrophoneUsageDescription',
      'Maka uses the microphone for dictation and to share your voice when you turn on your microphone in a room.',
    ],
    ['NSCameraUsageDescription', 'Maka shares your video when you turn on your camera in a room.'],
    // macOS ATS treats `*.localhost` (e.g. local plugin sandboxes) outside
    // `NSAllowsLocalNetworking`; allow web content and loopback subdomains
    // without loosening native `URLSession` TLS on public hosts.
    [
      'NSAppTransportSecurity',
      {
        NSAllowsLocalNetworking: true,
        NSAllowsArbitraryLoadsInWebContent: true,
        NSExceptionDomains: {
          localhost: {
            NSIncludesSubdomains: true,
            NSExceptionAllowsInsecureHTTPLoads: true,
          },
        },
      },
    ],
  ],
};

/**
 * The identity the Host runs under on macOS, so privacy grants belong to it
 * (products/maka/cli/src/deployment/host_identity.rs). macOS ties a grant to
 * the bytes of its executable, and an installed helper is replaced only by a
 * higher version: bump `version` only when the helper must change. Every
 * bump makes users allow "Maka Host" again.
 */
const hostApp = { id: 'org.apache.maka.host', name: 'Maka Host', version: '3' };

/** `[workspace.package] version`, which every Maka crate takes. */
export function workspaceVersion(manifest) {
  const section = /^\[workspace\.package\]$([^]*?)(?=^\[|(?![^]))/mu.exec(manifest)?.[1];
  const version = section && /^version\s*=\s*"([^"]+)"\s*$/mu.exec(section)?.[1];
  if (!version) throw new Error('Cargo.toml has no [workspace.package] version');
  return version;
}

/**
 * Stage `Maka.app`: the shell, which carries the workbench, the Info.plist
 * and icon macOS reads, and the Host's helper `Maka Host.app`, built beside
 * the shell.
 */
export async function stageDesktopBundle(
  repositoryRoot,
  shell,
  destination,
  resources = [],
  { executables = [], version: versionOverride, development = false } = {},
) {
  // TCC keys the grant by bundle ID and verifies its stored code requirement.
  // An ad-hoc dev build cannot satisfy the installed release's requirement.
  const app = development
    ? { ...desktopApp, id: 'org.apache.maka.desktop.dev', name: 'Maka Preview' }
    : desktopApp;
  const version =
    versionOverride ?? workspaceVersion(await readFile(join(repositoryRoot, 'Cargo.toml'), 'utf8'));
  const localizations = await readBundleLocalizations(repositoryRoot);
  const icon = icns(await readFile(join(repositoryRoot, 'assets/logo.png')));
  const metadata = await lstat(shell);
  if (!metadata.isFile() || metadata.size === 0) {
    throw new Error(`Desktop shell is not a regular file: ${shell}`);
  }
  // Replace the previous bundle only once the new one is complete.
  const stage = await mkdtemp(join(dirname(destination), '.Maka.app-'));
  try {
    const contents = join(stage, 'Contents');
    await mkdir(join(contents, 'Resources'), { recursive: true });
    await writeFile(join(contents, 'Resources', 'Maka.icns'), icon);
    await writeFile(
      join(contents, 'Info.plist'),
      infoPlist({ ...app, version, localizations, icon: 'Maka' }),
    );
    await mkdir(join(contents, 'MacOS'));
    const executable = join(contents, 'MacOS', 'maka-desktop-shell');
    for (const resource of resources) {
      await copyFile(resource, join(contents, 'Resources', basename(resource)));
    }
    await copyFile(shell, executable, constants.COPYFILE_FICLONE);
    await chmod(executable, 0o755);
    for (const extra of executables) {
      const target = join(contents, 'MacOS', basename(extra));
      await copyFile(extra, target, constants.COPYFILE_FICLONE);
      await chmod(target, 0o755);
    }
    await stageHostBundle(join(dirname(shell), 'maka-host-shell'), contents, localizations, icon);
    await chmod(stage, 0o755);
    await signDesktopBundle(stage, {
      development,
      executables: executables.map((extra) => basename(extra)),
    });
    await rm(destination, { recursive: true, force: true });
    await rename(stage, destination);
  } catch (error) {
    await rm(stage, { recursive: true, force: true });
    throw error;
  }
}

/**
 * `Contents/Helpers/Maka Host.app` has no build-specific values and carries
 * a complete bundle signature: the linker signature does not bind its plist
 * or seal its resources, and carries a build-derived identifier.
 */
export async function signDesktopBundle(
  bundle,
  { identity, development = false, executables = ['maka', 'maka-python-worker'] } = {},
) {
  const app = development
    ? { ...desktopApp, id: 'org.apache.maka.desktop.dev', name: 'Maka Preview' }
    : desktopApp;
  const effectiveIdentity = identity ?? resolveCodesignIdentity();
  if (
    effectiveIdentity === '-' &&
    process.platform === 'darwin' &&
    !process.env.CI &&
    !process.env.MAKA_CODESIGN_IDENTITY?.trim() &&
    process.stderr.isTTY
  ) {
    console.error(
      "tip: run 'just setup-dev-signing' once to keep macOS TCC grants across rebuilds",
    );
  }
  const contents = join(bundle, 'Contents');
  const executable = join(contents, 'MacOS', 'maka-desktop-shell');
  const hostBundle = join(contents, 'Helpers', `${hostApp.name}.app`);
  const signingFiles = await mkdtemp(join(dirname(bundle), '.maka-entitlements-'));
  try {
    const jit = join(signingFiles, 'jit.plist');
    const desktop = join(signingFiles, 'desktop.plist');
    await writeFile(jit, jitEntitlementsPlist());
    await writeFile(desktop, jitEntitlementsPlist({ media: true }));
    for (const name of executables) {
      const target = join(contents, 'MacOS', name);
      signMachO(target, `${app.id}.${name}`, {
        identity: effectiveIdentity,
        entitlements: name === 'maka' ? jit : undefined,
      });
    }
    signBundle(hostBundle, hostApp.id, { identity: effectiveIdentity });
    signBundle(bundle, app.id, { identity: effectiveIdentity, entitlements: desktop });
    if (developerId(effectiveIdentity)) {
      const signed = execFileSync(
        '/usr/bin/codesign',
        ['-d', '--entitlements', '-', '--xml', executable],
        { stdio: ['ignore', 'pipe', 'pipe'] },
      );
      const json = execFileSync('/usr/bin/plutil', ['-convert', 'json', '-o', '-', '-'], {
        input: signed,
        encoding: 'utf8',
      });
      const rights = JSON.parse(json);
      for (const device of ['audio-input', 'camera']) {
        if (rights[`com.apple.security.device.${device}`] !== true) {
          throw new Error(`Signed desktop shell requires ${device}`);
        }
      }
    }
  } finally {
    await rm(signingFiles, { recursive: true, force: true });
  }
}

async function stageHostBundle(hostShell, contents, localizations, icon) {
  const metadata = await lstat(hostShell);
  if (!metadata.isFile() || metadata.size === 0) {
    throw new Error(`Host shell is not a regular file: ${hostShell}`);
  }
  const host = join(contents, 'Helpers', `${hostApp.name}.app`, 'Contents');
  await mkdir(join(host, 'Resources'), { recursive: true });
  await writeFile(join(host, 'Resources', 'Maka.icns'), icon);
  await mkdir(join(host, 'MacOS'), { recursive: true });
  await writeFile(
    join(host, 'Info.plist'),
    infoPlist({
      ...hostApp,
      localizations,
      executable: 'maka-host-shell',
      icon: 'Maka',
      extra: [
        ['LSUIElement', true],
        [
          'NSAccessibilityUsageDescription',
          'Maka Host controls apps on your behalf when you use Computer Use.',
        ],
      ],
    }),
  );
  const executable = join(host, 'MacOS', 'maka-host-shell');
  await copyFile(hostShell, executable, constants.COPYFILE_FICLONE);
  await chmod(executable, 0o755);
}

export const LOCAL_DEV_CODESIGN_IDENTITY = 'Maka Local Dev';

export function parseCodesignIdentity(output, name = LOCAL_DEV_CODESIGN_IDENTITY) {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/gu, '\\$&');
  const pattern = new RegExp(
    `^\\s*\\d+\\)\\s+([0-9A-Fa-f]{40})\\s+"${escaped}"(?:\\s+\\(([^)]*)\\))?\\s*$`,
    'gmu',
  );
  let untrusted;
  for (const match of String(output).matchAll(pattern)) {
    const [, sha1, flags = ''] = match;
    if (/EXPIRED|REVOKED/u.test(flags)) continue;
    if (!flags) return sha1;
    untrusted ??= sha1;
  }
  return untrusted ?? null;
}

// Ad-hoc signatures change with every build, so macOS forgets privacy grants;
// prefer an explicit MAKA_CODESIGN_IDENTITY, then a local "Maka Local Dev"
// certificate if installed, and fall back to ad-hoc ('-').
export function resolveCodesignIdentity({
  env = process.env,
  platform = process.platform,
  exec = execFileSync,
} = {}) {
  const configured = env.MAKA_CODESIGN_IDENTITY?.trim();
  if (configured) return configured;
  if (platform !== 'darwin') return '-';
  try {
    const output = exec('/usr/bin/security', ['find-identity', '-p', 'codesigning'], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    return parseCodesignIdentity(output) ?? '-';
  } catch {
    return '-';
  }
}

function jitEntitlementsPlist({ media = false } = {}) {
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    '<dict>',
    '  <key>com.apple.security.cs.allow-jit</key>',
    '  <true/>',
    ...(media
      ? [
          '  <key>com.apple.security.device.audio-input</key>',
          '  <true/>',
          '  <key>com.apple.security.device.camera</key>',
          '  <true/>',
        ]
      : []),
    '</dict>',
    '</plist>',
    '',
  ].join('\n');
}

const developerId = (identity) => /Developer ID/u.test(identity ?? '');

function codesignArgs(identity, id, { entitlements } = {}) {
  // Real Developer ID signatures need hardened runtime and a secure timestamp for notarization;
  // V8 on Apple Silicon needs MAP_JIT (allow-jit) under hardened runtime.
  const hardened = developerId(identity);
  return [
    '--force',
    '--sign',
    identity,
    '--identifier',
    id,
    ...(hardened
      ? [
          '--options',
          'runtime',
          '--timestamp',
          ...(entitlements ? ['--entitlements', entitlements] : []),
        ]
      : ['--timestamp=none']),
  ];
}

export function signMachO(binary, id, options = {}) {
  const identity = options.identity ?? resolveCodesignIdentity();
  execFileSync('/usr/bin/codesign', [...codesignArgs(identity, id, options), binary], {
    stdio: 'pipe',
  });
}

function signBundle(bundle, id, options = {}) {
  const identity = options.identity ?? resolveCodesignIdentity();
  execFileSync('/usr/bin/codesign', [...codesignArgs(identity, id, options), bundle], {
    stdio: 'pipe',
  });
  execFileSync(
    '/usr/bin/codesign',
    ['--verify', '--strict', '--test-requirement', `=identifier "${id}"`, bundle],
    { stdio: 'pipe' },
  );
}

function infoPlist({
  id,
  name,
  version,
  executable = 'maka-desktop-shell',
  icon = null,
  localizations = ['en'],
  extra = [],
}) {
  // `CFBundleVersion` takes up to three integers, so a pre-release or build
  // suffix stays in the short version only.
  const build = /^[0-9]+\.[0-9]+\.[0-9]+/u.exec(version)?.[0] ?? version;
  const escape = (value) =>
    value
      .replaceAll('&', '&amp;')
      .replaceAll('<', '&lt;')
      .replaceAll('>', '&gt;')
      .replaceAll('"', '&quot;');
  const plistValue = (value, indent) => {
    if (typeof value === 'boolean') return `${indent}<${value}/>`;
    if (typeof value === 'string') return `${indent}<string>${escape(value)}</string>`;
    if (Array.isArray(value)) {
      return [
        `${indent}<array>`,
        ...value.map((item) => plistValue(item, `${indent}  `)),
        `${indent}</array>`,
      ].join('\n');
    }
    if (value && typeof value === 'object') {
      return [
        `${indent}<dict>`,
        ...Object.entries(value).map(([k, v]) => plistEntry(k, v, `${indent}  `)),
        `${indent}</dict>`,
      ].join('\n');
    }
    throw new TypeError(`Unsupported Info.plist value: ${typeof value}`);
  };
  const plistEntry = (key, value, indent) =>
    `${indent}<key>${escape(key)}</key>\n${plistValue(value, indent)}`;
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    '<dict>',
    ...[
      ['CFBundleDevelopmentRegion', 'en'],
      ['CFBundleDisplayName', name],
      ['CFBundleExecutable', executable],
      ...(icon ? [['CFBundleIconFile', icon]] : []),
      ['CFBundleIdentifier', id],
      ['CFBundleInfoDictionaryVersion', '6.0'],
      ['CFBundleName', name],
      ['CFBundlePackageType', 'APPL'],
      ['CFBundleShortVersionString', version],
      ['CFBundleVersion', build],
      ['LSMinimumSystemVersion', '11.0'],
    ].map(([key, value]) => `  <key>${key}</key>\n  <string>${escape(value)}</string>`),
    plistEntry('CFBundleLocalizations', localizations, '  '),
    '  <key>NSHighResolutionCapable</key>',
    '  <true/>',
    ...extra.map(([key, value]) => plistEntry(key, value, '  ')),
    '</dict>',
    '</plist>',
    '',
  ].join('\n');
}

/** One 1024-pixel PNG entry; macOS scales it to the smaller sizes. */
function icns(png) {
  if (
    png.length < 24 ||
    png.toString('latin1', 0, 8) !== '\x89PNG\r\n\x1a\n' ||
    png.toString('latin1', 12, 16) !== 'IHDR' ||
    png.readUInt32BE(16) !== 1024 ||
    png.readUInt32BE(20) !== 1024
  ) {
    throw new Error('assets/logo.png must be a 1024x1024 PNG');
  }
  const header = Buffer.alloc(16);
  header.write('icns', 0, 'latin1');
  header.writeUInt32BE(header.length + png.length, 4);
  header.write('ic10', 8, 'latin1');
  header.writeUInt32BE(8 + png.length, 12);
  return Buffer.concat([header, png]);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { values } = parseArgs({
    options: {
      release: { type: 'boolean' },
      profile: { type: 'string' },
      target: { type: 'string' },
      timings: { type: 'boolean' },
    },
  });
  console.log((await buildCli(values)).binary);
}
