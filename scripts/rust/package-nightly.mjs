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

import { execFile, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { constants, existsSync } from 'node:fs';
import {
  appendFile,
  chmod,
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rename,
  rm,
  symlink,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve, win32 as win32Path } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { licenseLines } from '../asf-license-headers.mjs';
import { npmSpawnOptions } from '../npm-spawn.mjs';
import {
  buildCli,
  rustTarget,
  signDesktopBundle,
  signMachO,
  stageDesktopBundle,
} from './build-cli.mjs';
import { buildV8 } from './build-v8.mjs';
import { updaterArchiveMap } from './nightly-manifest.mjs';
import { packV8 } from './v8-prebuilt.mjs';

const run = promisify(execFile);
const repositoryRootDefault = fileURLToPath(new URL('../../', import.meta.url));

export const NIGHTLY_TARGETS = {
  'darwin-arm64': {
    os: 'darwin',
    cpu: 'arm64',
    archiveName: 'Maka-nightly-macos-arm64.tar.gz',
    installerName: 'Maka-nightly-macos-arm64.dmg',
  },
  'linux-x64-gnu': {
    os: 'linux',
    cpu: 'x64',
    libc: ['glibc'],
    archiveName: 'Maka-nightly-linux-x64.tar.gz',
  },
  'linux-arm64-gnu': {
    os: 'linux',
    cpu: 'arm64',
    libc: ['glibc'],
    archiveName: 'Maka-nightly-linux-arm64.tar.gz',
  },
  'win32-x64': {
    os: 'win32',
    cpu: 'x64',
    archiveName: 'Maka-nightly-windows-x64.zip',
    installerName: 'Maka-nightly-windows-x64-setup.exe',
  },
};

const STABLE_SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/u;

export function assertChannel(channel, version) {
  if (channel !== 'nightly' && channel !== 'release') {
    throw new Error('Unsupported distribution channel: ' + channel);
  }
  if (channel === 'release' && !STABLE_SEMVER.test(version ?? '')) {
    throw new Error('Release channel requires a stable X.Y.Z SemVer version; got ' + version);
  }
}

export function artifactNames(target, channel = 'nightly', version = null) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported target: ' + target);
  assertChannel(channel, version);
  if (channel === 'nightly') {
    return { archiveName: info.archiveName, installerName: info.installerName };
  }
  const replace = (name) => name?.replace(/^Maka-nightly-/, 'Maka-' + version + '-');
  return {
    archiveName: replace(info.archiveName),
    installerName: replace(info.installerName),
  };
}

const LEGAL_FILES = ['DISCLAIMER', 'LICENSE', 'NOTICE'];

export function localLinuxInstallScript(channel = 'nightly') {
  const isRelease = channel === 'release';
  return [
    '#!/usr/bin/env sh',
    'set -eu',
    'SRC_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"',
    'INSTALL_DIR="${MAKA_INSTALL_DIR:-$HOME/.local/share/maka}"',
    'APP_DIR="$HOME/.local/share/applications"',
    'ICON_DIR="$HOME/.local/share/icons/hicolor/256x256/apps"',
    'mkdir -p "$(dirname "$INSTALL_DIR")" "$APP_DIR" "$ICON_DIR"',
    'rm -rf "${INSTALL_DIR}.new"',
    'cp -R "$SRC_DIR" "${INSTALL_DIR}.new"',
    'rm -rf "$INSTALL_DIR"',
    'mv "${INSTALL_DIR}.new" "$INSTALL_DIR"',
    'if [ -f "$INSTALL_DIR/maka.png" ]; then cp "$INSTALL_DIR/maka.png" "$ICON_DIR/org.apache.maka.desktop.png"; fi',
    'cat > "$APP_DIR/org.apache.maka.desktop.desktop" <<EOF',
    '[Desktop Entry]',
    'Type=Application',
    'Name=Maka',
    isRelease
      ? 'Comment=Apache Maka (incubating)'
      : 'Comment=Apache Maka (incubating) Nightly developer build',
    'Exec="$INSTALL_DIR/maka-desktop-shell" %u',
    'MimeType=x-scheme-handler/maka;',
    'Icon=org.apache.maka.desktop',
    'Terminal=false',
    'Categories=Development;Utility;',
    'StartupWMClass=org.apache.maka.desktop',
    'EOF',
    'if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true; fi',
    isRelease
      ? 'echo "Installed Apache Maka (incubating) to $INSTALL_DIR"'
      : 'echo "Installed Maka (unofficial nightly build) to $INSTALL_DIR"',
    '"$INSTALL_DIR/maka" install-cli-path',
    '',
  ].join('\n');
}

export function renderInstallScript({
  channel = 'nightly',
  version = null,
  tag = null,
  repo = 'apache/maka',
} = {}) {
  assertChannel(channel, version);
  const isRelease = channel === 'release';
  if (isRelease && !tag?.trim()) {
    throw new Error('Release install script requires a release tag');
  }
  const defaultTag = isRelease ? tag.trim() : 'nightly';
  const linuxX64 = artifactNames('linux-x64-gnu', channel, version).archiveName;
  const linuxArm64 = artifactNames('linux-arm64-gnu', channel, version).archiveName;
  const macArm64 = artifactNames('darwin-arm64', channel, version).archiveName;
  return [
    '#!/usr/bin/env sh',
    ...licenseLines.map((line) => (line ? '# ' + line : '#')),
    '',
    ...(isRelease
      ? [
          '# Installs Apache Maka (incubating) convenience binaries on Linux (x64 / arm64) or macOS (arm64).',
        ]
      : [
          '# Installs the unofficial Apache Maka (incubating) Nightly developer build',
          '# on Linux (x64 / arm64) or macOS (arm64).',
          '# NOT an official Apache Software Foundation release — for developer testing only.',
        ]),
    '',
    'set -eu',
    '',
    'REPO="${MAKA_REPO:-' + repo + '}"',
    'TAG="${MAKA_TAG:-' + defaultTag + '}"',
    'BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"',
    '',
    'OS="$(uname -s)"',
    'ARCH="$(uname -m)"',
    '',
    'case "${OS}:${ARCH}" in',
    '  Linux:x86_64)',
    '    ASSET="' + linuxX64 + '"',
    '    KIND="linux"',
    '    ;;',
    '  Linux:aarch64 | Linux:arm64)',
    '    ASSET="' + linuxArm64 + '"',
    '    KIND="linux"',
    '    ;;',
    '  Darwin:arm64)',
    '    ASSET="' + macArm64 + '"',
    '    KIND="macos"',
    '    ;;',
    '  *)',
    '    echo "Unsupported platform: ${OS} ${ARCH}" >&2',
    '    exit 1',
    '    ;;',
    'esac',
    '',
    ...(isRelease
      ? ['echo "Installing Apache Maka (incubating) (${ASSET})..."']
      : [
          'echo "Installing Apache Maka (incubating) Nightly (${ASSET})..."',
          'echo "NOTE: Unofficial developer nightly build — NOT an Apache Software Foundation release."',
        ]),
    '',
    'TMPDIR_WORK="$(mktemp -d)"',
    'trap \'rm -rf "${TMPDIR_WORK}"\' EXIT INT TERM',
    '',
    'curl -fsSL "${BASE_URL}/${ASSET}" -o "${TMPDIR_WORK}/${ASSET}"',
    'curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMPDIR_WORK}/SHA256SUMS.txt"',
    '',
    'EXPECTED="$(awk -v name="${ASSET}" \'$2 == name { print $1; exit }\' "${TMPDIR_WORK}/SHA256SUMS.txt")"',
    'if [ -z "${EXPECTED}" ]; then',
    '  echo "Failed to find checksum for ${ASSET} in SHA256SUMS.txt" >&2',
    '  exit 1',
    'fi',
    '',
    'if command -v sha256sum >/dev/null 2>&1; then',
    '  ACTUAL="$(sha256sum "${TMPDIR_WORK}/${ASSET}" | awk \'{ print $1 }\')"',
    'elif command -v shasum >/dev/null 2>&1; then',
    '  ACTUAL="$(shasum -a 256 "${TMPDIR_WORK}/${ASSET}" | awk \'{ print $1 }\')"',
    'else',
    '  echo "Neither sha256sum nor shasum found to verify download" >&2',
    '  exit 1',
    'fi',
    '',
    'if [ "${ACTUAL}" != "${EXPECTED}" ]; then',
    '  echo "SHA-256 mismatch for ${ASSET}: expected ${EXPECTED}, got ${ACTUAL}" >&2',
    '  exit 1',
    'fi',
    '',
    'tar -xzf "${TMPDIR_WORK}/${ASSET}" -C "${TMPDIR_WORK}"',
    '',
    'if [ "${KIND}" = "linux" ]; then',
    '  INSTALL_DIR="${MAKA_INSTALL_DIR:-${HOME}/.local/share/maka}"',
    '  APP_DIR="${HOME}/.local/share/applications"',
    '  ICON_DIR="${HOME}/.local/share/icons/hicolor/256x256/apps"',
    '',
    '  mkdir -p "$(dirname "${INSTALL_DIR}")" "${APP_DIR}" "${ICON_DIR}"',
    '  rm -rf "${INSTALL_DIR}.new"',
    '  mv "${TMPDIR_WORK}/maka" "${INSTALL_DIR}.new"',
    '  rm -rf "${INSTALL_DIR}"',
    '  mv "${INSTALL_DIR}.new" "${INSTALL_DIR}"',
    '',
    '  if [ -f "${INSTALL_DIR}/maka.png" ]; then',
    '    cp "${INSTALL_DIR}/maka.png" "${ICON_DIR}/org.apache.maka.desktop.png"',
    '  fi',
    '',
    '  cat > "${APP_DIR}/org.apache.maka.desktop.desktop" <<EOF',
    '[Desktop Entry]',
    'Type=Application',
    'Name=Maka',
    isRelease
      ? 'Comment=Apache Maka (incubating)'
      : 'Comment=Apache Maka (incubating) Nightly developer build',
    'Exec="${INSTALL_DIR}/maka-desktop-shell" %u',
    'MimeType=x-scheme-handler/maka;',
    'Icon=org.apache.maka.desktop',
    'Terminal=false',
    'Categories=Development;Utility;',
    'StartupWMClass=org.apache.maka.desktop',
    'EOF',
    '  if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database "${APP_DIR}" >/dev/null 2>&1 || true; fi',
    '',
    isRelease
      ? '  echo "Installed Apache Maka (incubating) to ${INSTALL_DIR}"'
      : '  echo "Installed Maka to ${INSTALL_DIR}"',
    '  "${INSTALL_DIR}/maka" install-cli-path',
    'else',
    '  DEST_APP="${MAKA_APP_PATH:-/Applications/Maka.app}"',
    '  if [ ! -w "$(dirname "${DEST_APP}")" ]; then',
    '    DEST_APP="${HOME}/Applications/Maka.app"',
    '  fi',
    '  mkdir -p "$(dirname "${DEST_APP}")"',
    '  rm -rf "${DEST_APP}.new"',
    '  mv "${TMPDIR_WORK}/Maka.app" "${DEST_APP}.new"',
    '  rm -rf "${DEST_APP}"',
    '  mv "${DEST_APP}.new" "${DEST_APP}"',
    '',
    isRelease
      ? '  echo "Installed Apache Maka (incubating) to ${DEST_APP}"'
      : '  echo "Installed Maka to ${DEST_APP}"',
    '  "${DEST_APP}/Contents/MacOS/maka" install-cli-path',
    'fi',
    '',
  ].join('\n');
}

export function renderInnoSetupScript({
  sourceDir,
  outputDir,
  setupBaseName,
  version,
  iconPath,
  wizardSmallImagePath = null,
  channel = 'nightly',
}) {
  assertChannel(channel, version);
  const isRelease = channel === 'release';
  const esc = (value) => String(value).replaceAll('{', '{{').replaceAll('"', '""');
  const numericVersion = /^[0-9]+\.[0-9]+\.[0-9]+/u.exec(version)?.[0] ?? '0.0.0';
  return [
    isRelease
      ? '; Apache Maka (incubating) per-user installer (Inno Setup 6).'
      : '; Apache Maka (incubating) Nightly per-user installer (Inno Setup 6).',
    '[Setup]',
    'AppId=org.apache.maka.desktop',
    'AppName=Maka',
    'AppVersion=' + esc(version),
    'VersionInfoVersion=' + numericVersion,
    isRelease
      ? 'AppVerName=Maka ' + esc(version) + ' (incubating)'
      : 'AppVerName=Maka ' + esc(version) + ' (Nightly - Unofficial Developer Build)',
    'DefaultDirName={localappdata}\\Programs\\Maka',
    'UninstallFilesDir={localappdata}\\Programs\\Maka-Uninstall',
    'DefaultGroupName=Maka',
    'DisableProgramGroupPage=yes',
    'DisableDirPage=auto',
    'PrivilegesRequired=lowest',
    'ArchitecturesAllowed=x64compatible',
    'ArchitecturesInstallIn64BitMode=x64compatible',
    'MinVersion=10.0.17763',
    'OutputDir=' + esc(outputDir),
    'OutputBaseFilename=' + esc(setupBaseName),
    'Compression=lzma2',
    'SolidCompression=yes',
    'WizardStyle=modern dynamic',
    'CloseApplications=force',
    'ChangesEnvironment=yes',
    'UninstallDisplayIcon={app}\\maka-desktop-shell.exe',
    isRelease ? 'UninstallDisplayName=Maka' : 'UninstallDisplayName=Maka (Nightly)',
    ...(iconPath ? ['SetupIconFile=' + esc(iconPath)] : []),
    ...(wizardSmallImagePath
      ? [
          'WizardSmallImageFile=' + esc(wizardSmallImagePath),
          'WizardSmallImageFileDynamicDark=' + esc(wizardSmallImagePath),
          'WizardSmallImageBackColor=clNone',
          'WizardSmallImageBackColorDynamicDark=clNone',
        ]
      : []),
    '',
    '[Tasks]',
    'Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked',
    'Name: "addtopath"; Description: "Add maka CLI to user PATH"; GroupDescription: "Command Line:"; Flags: checkedonce',
    '',
    '[Files]',
    'Source: "' +
      esc(sourceDir) +
      '\\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs',
    '',
    '[Icons]',
    'Name: "{autoprograms}\\Maka"; Filename: "{app}\\maka-desktop-shell.exe"; AppUserModelID: "org.apache.maka.desktop"',
    'Name: "{autodesktop}\\Maka"; Filename: "{app}\\maka-desktop-shell.exe"; AppUserModelID: "org.apache.maka.desktop"; Tasks: desktopicon',
    '',
    '[Run]',
    'Filename: "{app}\\maka-desktop-shell.exe"; Description: "{cm:LaunchProgram,Maka}"; Flags: nowait postinstall skipifsilent',
    '',
    '[Code]',
    "const EnvKey = 'Environment';",
    '',
    'procedure AddDirToUserPath(Dir: String);',
    'var Paths: String;',
    'begin',
    "  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths) then Paths := '';",
    "  if Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0 then Exit;",
    "  if (Length(Paths) > 0) and (Paths[Length(Paths)] <> ';') then Paths := Paths + ';';",
    '  Paths := Paths + Dir;',
    "  RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths);",
    'end;',
    '',
    'procedure RemoveDirFromUserPath(Dir: String);',
    'var Paths, UpperPaths, UpperDir: String; P: Integer;',
    'begin',
    "  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths) then Exit;",
    "  UpperPaths := ';' + Uppercase(Paths) + ';';",
    "  UpperDir := ';' + Uppercase(Dir) + ';';",
    '  P := Pos(UpperDir, UpperPaths);',
    '  if P = 0 then Exit;',
    '  Delete(Paths, P, Length(Dir));',
    "  StringChangeEx(Paths, ';;', ';', True);",
    "  if (Length(Paths) > 0) and (Paths[1] = ';') then Delete(Paths, 1, 1);",
    "  if (Length(Paths) > 0) and (Paths[Length(Paths)] = ';') then Delete(Paths, Length(Paths), 1);",
    "  RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths);",
    'end;',
    '',
    'procedure InitializeWizard();',
    'var ExtraOffset: Integer;',
    'begin',
    '  { TNewCheckListBox derives checkbox indent from the unscaled 13px OBM_CHECKBOXES bitmap,',
    '    while native UXTheme paints DPI-scaled checkboxes; compensate Offset at >100% DPI. }',
    '  ExtraOffset := ScaleX(13) - 13;',
    '  if ExtraOffset > 0 then begin',
    '    WizardForm.TasksList.Offset := WizardForm.TasksList.Offset + ExtraOffset;',
    '    WizardForm.RunList.Offset := WizardForm.RunList.Offset + ExtraOffset;',
    '  end;',
    'end;',
    '',
    'procedure CurStepChanged(CurStep: TSetupStep);',
    'begin',
    "  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then",
    "    AddDirToUserPath(ExpandConstant('{app}'));",
    'end;',
    '',
    'procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);',
    'begin',
    '  if CurUninstallStep = usPostUninstall then',
    "    RemoveDirFromUserPath(ExpandConstant('{app}'));",
    'end;',
    '',
  ].join('\r\n');
}

/** Resolve Windows's built-in bsdtar so Git Bash's GNU tar cannot shadow it on PATH. */
export function windowsTarExecutable(env = process.env) {
  const systemRoot = env.SystemRoot || env.SYSTEMROOT || env.WINDIR || env.windir || 'C:\\Windows';
  return win32Path.join(systemRoot, 'System32', 'tar.exe');
}

function findIscc() {
  const candidates = [
    process.env.ISCC,
    'C:\\Program Files (x86)\\Inno Setup 6\\ISCC.exe',
    'C:\\Program Files\\Inno Setup 6\\ISCC.exe',
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

async function copyLegal(repositoryRoot, noticesPath, destDir) {
  for (const name of LEGAL_FILES) {
    await copyFile(join(repositoryRoot, name), join(destDir, name));
  }
  await copyFile(resolve(noticesPath), join(destDir, 'THIRD_PARTY_NOTICES.txt'));
}

const DMG_BLOCK_BYTES = 4096;
const DMG_HEADROOM_MIN_MIB = 128;
const DMG_HEADROOM_RATIO = 1.25;

async function directoryAllocatedBytes(rootDir) {
  let total = DMG_BLOCK_BYTES;
  const entries = await readdir(rootDir);
  for (const name of entries) {
    const entryPath = join(rootDir, name);
    const info = await lstat(entryPath);
    if (info.isSymbolicLink()) {
      total += DMG_BLOCK_BYTES;
    } else if (info.isDirectory()) {
      total += await directoryAllocatedBytes(entryPath);
    } else {
      total += Math.max(DMG_BLOCK_BYTES, Math.ceil(info.size / DMG_BLOCK_BYTES) * DMG_BLOCK_BYTES);
    }
  }
  return total;
}

export async function macDmgSizeMiB(rootDir) {
  const bytes = await directoryAllocatedBytes(rootDir);
  const contentMiB = Math.ceil(bytes / (1024 * 1024));
  return Math.max(contentMiB + DMG_HEADROOM_MIN_MIB, Math.ceil(contentMiB * DMG_HEADROOM_RATIO));
}

export async function createMacDmg(
  appBundlePath,
  dmgPath,
  volumeName = 'Maka Nightly',
  { exec = execFileSync } = {},
) {
  const staging = await mkdtemp(join(tmpdir(), 'maka-dmg-'));
  try {
    exec('/usr/bin/ditto', [appBundlePath, join(staging, 'Maka.app')], {
      stdio: 'inherit',
    });
    await symlink('/Applications', join(staging, 'Applications'));
    // Pass an explicit -size so hdiutil never underestimates APFS/HFS+ metadata
    // overhead on larger app bundles ("No space left on device"); UDZO compresses
    // unused blocks so the final .dmg stays compact.
    const sizeMiB = await macDmgSizeMiB(staging);
    await rm(dmgPath, { force: true });
    exec(
      '/usr/bin/hdiutil',
      [
        'create',
        '-volname',
        volumeName,
        '-size',
        `${sizeMiB}m`,
        '-srcfolder',
        staging,
        '-ov',
        '-format',
        'UDZO',
        dmgPath,
      ],
      {
        stdio: 'inherit',
      },
    );
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
}

function signMacDmg(dmgPath, identity) {
  execFileSync(
    '/usr/bin/codesign',
    [
      '--force',
      '--sign',
      identity,
      '--timestamp',
      '--identifier',
      'org.apache.maka.desktop.dmg',
      dmgPath,
    ],
    { stdio: 'inherit' },
  );
  execFileSync('/usr/bin/codesign', ['--verify', '--strict', dmgPath], { stdio: 'inherit' });
}

function notarizeAndStapleMac(dmgPath, appBundlePath, env = process.env) {
  const key = env.APPLE_API_KEY;
  const keyId = env.APPLE_API_KEY_ID;
  const issuer = env.APPLE_API_ISSUER;
  const identity = env.MAKA_CODESIGN_IDENTITY;
  if (!key || !keyId || !issuer || !identity || identity === '-') {
    return false;
  }
  execFileSync(
    '/usr/bin/xcrun',
    [
      'notarytool',
      'submit',
      dmgPath,
      '--key',
      key,
      '--key-id',
      keyId,
      '--issuer',
      issuer,
      '--wait',
    ],
    {
      stdio: 'inherit',
    },
  );
  execFileSync('/usr/bin/xcrun', ['stapler', 'staple', dmgPath], { stdio: 'inherit' });
  // Notarizing the DMG notarizes the enclosed Maka.app as well; stapling the app
  // ensures the updater .tar.gz carries an offline notarization ticket too.
  execFileSync('/usr/bin/xcrun', ['stapler', 'staple', appBundlePath], { stdio: 'inherit' });
  return true;
}

export async function signMacReleaseArtifacts({
  directory,
  version,
  channel = 'release',
  target = 'darwin-arm64',
  requireNotarization = false,
  signBundle = signDesktopBundle,
  createDmg = createMacDmg,
  signDmg = signMacDmg,
  notarize = notarizeAndStapleMac,
  env = process.env,
  platform = process.platform,
} = {}) {
  if (platform !== 'darwin') {
    throw new Error('macOS release signing requires macOS (darwin)');
  }
  assertChannel(channel, version);
  const info = NIGHTLY_TARGETS[target];
  if (!info || info.os !== 'darwin') {
    throw new Error('Unsupported macOS target: ' + target);
  }
  const identity = env.MAKA_CODESIGN_IDENTITY?.trim();
  if (!identity || !/Developer ID/u.test(identity)) {
    throw new Error('MAKA_CODESIGN_IDENTITY must be a Developer ID signing identity');
  }
  const notaryVars = [
    env.APPLE_API_KEY?.trim(),
    env.APPLE_API_KEY_ID?.trim(),
    env.APPLE_API_ISSUER?.trim(),
  ];
  const hasAnyNotary = notaryVars.some(Boolean);
  const hasAllNotary = notaryVars.every(Boolean);
  if ((requireNotarization || hasAnyNotary) && !hasAllNotary) {
    throw new Error(
      'Notarization requires all three of APPLE_API_KEY, APPLE_API_KEY_ID, and APPLE_API_ISSUER',
    );
  }

  const outDir = resolve(directory);
  const { archiveName, installerName } = artifactNames(target, channel, version);
  const tarPath = join(outDir, archiveName);
  const dmgPath = join(outDir, installerName);
  if (!existsSync(tarPath)) {
    throw new Error('Missing macOS archive to sign: ' + tarPath);
  }

  const stage = await mkdtemp(join(outDir, '.maka-mac-sign-'));
  try {
    execFileSync('/usr/bin/tar', ['-xzf', tarPath, '-C', stage], { stdio: 'inherit' });
    const appPath = join(stage, 'Maka.app');
    if (!existsSync(appPath)) {
      throw new Error('Expected Maka.app inside ' + tarPath);
    }

    await signBundle(appPath, {
      identity,
      executables: ['maka', 'maka-python-worker'],
    });

    const stagedDmg = join(stage, installerName);
    const volumeName = channel === 'release' ? 'Maka ' + version : 'Maka Nightly';
    await createDmg(appPath, stagedDmg, volumeName);
    await signDmg(stagedDmg, identity);
    const notarized = hasAllNotary ? notarize(stagedDmg, appPath, env) : false;
    if (requireNotarization && !notarized) {
      throw new Error('macOS notarization did not complete');
    }

    const stagedTar = join(stage, archiveName);
    execFileSync('/usr/bin/tar', ['-czf', stagedTar, '-C', stage, 'Maka.app'], {
      env: { ...env, COPYFILE_DISABLE: '1' },
      stdio: 'inherit',
    });

    await rename(stagedDmg, dmgPath);
    await rename(stagedTar, tarPath);
    return { archivePath: tarPath, installerPath: dmgPath, notarized };
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

export async function packageNightly({
  target,
  version,
  binary,
  notices,
  output,
  channel = 'nightly',
  repositoryRoot = repositoryRootDefault,
  skipDmg = false,
  smoke = false,
}) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported target: ' + target);
  const { archiveName, installerName } = artifactNames(target, channel, version);
  const binDir = dirname(resolve(binary));
  const outDir = resolve(output);
  await mkdir(outDir, { recursive: true });
  const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-stage-'));
  const produced = [];

  try {
    if (info.os === 'darwin') {
      const legalStage = join(stage, 'legal');
      await mkdir(legalStage);
      await copyLegal(repositoryRoot, notices, legalStage);
      const resources = [...LEGAL_FILES, 'THIRD_PARTY_NOTICES.txt'].map((name) =>
        join(legalStage, name),
      );
      const appPath = join(stage, 'Maka.app');
      await stageDesktopBundle(
        repositoryRoot,
        join(binDir, 'maka-desktop-shell'),
        appPath,
        resources,
        {
          executables: [resolve(binary), join(binDir, 'maka-python-worker')],
          version,
        },
      );
      if (smoke) {
        await smokeTestBuiltBinaries({
          binary: join(appPath, 'Contents/MacOS/maka'),
          shell: join(appPath, 'Contents/MacOS/maka-desktop-shell'),
          worker: join(appPath, 'Contents/MacOS/maka-python-worker'),
        });
      }
      if (!skipDmg) {
        const dmgPath = join(outDir, installerName);
        const volumeName = channel === 'release' ? 'Maka ' + version : 'Maka Nightly';
        await createMacDmg(appPath, dmgPath, volumeName);
        const dmgIdentity = process.env.MAKA_CODESIGN_IDENTITY?.trim();
        if (dmgIdentity && /Developer ID/u.test(dmgIdentity)) {
          signMacDmg(dmgPath, dmgIdentity);
        }
        notarizeAndStapleMac(dmgPath, appPath);
        produced.push(dmgPath);
      }
      const tarPath = join(outDir, archiveName);
      execFileSync('/usr/bin/tar', ['-czf', tarPath, '-C', stage, 'Maka.app'], {
        env: { ...process.env, COPYFILE_DISABLE: '1' },
        stdio: 'inherit',
      });
      produced.push(tarPath);
    } else if (info.os === 'linux') {
      const dir = join(stage, 'maka');
      await mkdir(dir, { recursive: true });
      for (const name of ['maka', 'maka-desktop-shell', 'maka-python-worker']) {
        const src = name === 'maka' ? resolve(binary) : join(binDir, name);
        const dst = join(dir, name);
        await copyFile(src, dst, constants.COPYFILE_FICLONE);
        await chmod(dst, 0o755);
      }
      await copyFile(join(repositoryRoot, 'assets/logo.png'), join(dir, 'maka.png'));
      await copyLegal(repositoryRoot, notices, dir);
      if (smoke) {
        await smokeTestBuiltBinaries({
          binary: join(dir, 'maka'),
          shell: join(dir, 'maka-desktop-shell'),
          worker: join(dir, 'maka-python-worker'),
        });
      }
      const installScript = join(dir, 'install.sh');
      await writeFile(installScript, localLinuxInstallScript(channel), 'utf8');
      await chmod(installScript, 0o755);
      const tarPath = join(outDir, archiveName);
      execFileSync('tar', ['-czf', tarPath, '-C', stage, 'maka'], { stdio: 'inherit' });
      produced.push(tarPath);
    } else if (info.os === 'win32') {
      const dir = join(stage, 'Maka');
      await mkdir(dir, { recursive: true });
      for (const name of [
        'maka.exe',
        'maka-desktop-shell.exe',
        'maka-python-worker.exe',
        'maka-service.exe',
      ]) {
        const src = name === 'maka.exe' ? resolve(binary) : join(binDir, name);
        await copyFile(src, join(dir, name));
      }
      await copyLegal(repositoryRoot, notices, dir);
      if (smoke) {
        await smokeTestBuiltBinaries({
          binary: join(dir, 'maka.exe'),
          shell: join(dir, 'maka-desktop-shell.exe'),
          worker: join(dir, 'maka-python-worker.exe'),
        });
      }
      const zipPath = join(outDir, archiveName);
      if (process.platform === 'win32') {
        execFileSync(windowsTarExecutable(), ['-a', '-cf', zipPath, '-C', stage, 'Maka'], {
          stdio: 'inherit',
        });
      } else {
        execFileSync('zip', ['-rq', zipPath, 'Maka'], { cwd: stage, stdio: 'inherit' });
      }
      produced.push(zipPath);

      const issPath = join(stage, 'Maka.iss');
      const iconPath = join(repositoryRoot, 'products/maka/desktop-shell/maka.ico');
      const wizardSmallImagePath = join(repositoryRoot, 'assets/logo.png');
      const setupBaseName = installerName.replace(/\.exe$/iu, '');
      await writeFile(
        issPath,
        renderInnoSetupScript({
          sourceDir: dir,
          outputDir: outDir,
          setupBaseName,
          version,
          iconPath: existsSync(iconPath) ? iconPath : null,
          wizardSmallImagePath,
          channel,
        }),
        'utf8',
      );
      if (process.platform === 'win32') {
        const iscc = findIscc();
        if (!iscc) {
          throw new Error('Inno Setup compiler (ISCC.exe) not found on Windows build host');
        }
        execFileSync(iscc, ['/Qp', issPath], { stdio: 'inherit' });
        produced.push(join(outDir, installerName));
      }
    }
    const releaseNoticesPath = join(outDir, `THIRD_PARTY_NOTICES-${target}.txt`);
    await copyFile(resolve(notices), releaseNoticesPath);
    produced.push(releaseNoticesPath);
    return produced;
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

export async function packNightlyNpmPlatform({
  target,
  version,
  binary,
  notices,
  output,
  channel = 'nightly',
  tag,
  repositoryRoot = repositoryRootDefault,
}) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported npm target: ' + target);
  assertChannel(channel, version);
  const distTag = tag ?? (channel === 'release' ? 'latest' : 'nightly');
  const binDir = dirname(resolve(binary));
  const outDir = resolve(output);
  await mkdir(outDir, { recursive: true });
  const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-npm-'));
  try {
    const pkgDir = join(stage, 'package');
    const pkgBin = join(pkgDir, 'bin');
    await mkdir(pkgBin, { recursive: true });
    const exeName = info.os === 'win32' ? 'maka.exe' : 'maka';
    await copyFile(resolve(binary), join(pkgBin, exeName));
    await chmod(join(pkgBin, exeName), 0o755);

    const workerName = info.os === 'win32' ? 'maka-python-worker.exe' : 'maka-python-worker';
    await copyFile(join(binDir, workerName), join(pkgBin, workerName));
    await chmod(join(pkgBin, workerName), 0o755);

    if (info.os === 'win32') {
      await copyFile(join(binDir, 'maka-service.exe'), join(pkgBin, 'maka-service.exe'));
    }

    await copyLegal(repositoryRoot, notices, pkgDir);
    const disclaimer = await readFile(join(pkgDir, 'DISCLAIMER'), 'utf8');
    const readme =
      channel === 'release'
        ? [
            '# `@maka-agent/cli-' + target + '`',
            '',
            'Pre-built convenience native binary for Apache Maka (incubating) (' + target + ').',
            'The official ASF release is the signed source archive at https://maka.apache.org/en/downloads/.',
            '',
            disclaimer.trim(),
            '',
          ].join('\n')
        : [
            '# `@maka-agent/cli-' + target + '`',
            '',
            '> **Unofficial Developer Nightly Build — Not an Apache Software Foundation Release.**',
            '> Provided strictly for developer testing. Not approved by an ASF release vote.',
            '',
            disclaimer.trim(),
            '',
          ].join('\n');
    await writeFile(join(pkgDir, 'README.md'), readme, 'utf8');

    if (info.os === 'darwin') {
      if (process.platform === 'darwin') {
        for (const name of ['maka', 'maka-python-worker']) {
          signMachO(join(pkgBin, name), 'org.apache.maka.desktop.' + name);
        }
      }
      const resources = [...LEGAL_FILES, 'THIRD_PARTY_NOTICES.txt'].map((name) =>
        join(pkgDir, name),
      );
      await stageDesktopBundle(
        repositoryRoot,
        join(binDir, 'maka-desktop-shell'),
        join(pkgBin, 'Maka.app'),
        resources,
        { version },
      );
    } else {
      const shellName = info.os === 'win32' ? 'maka-desktop-shell.exe' : 'maka-desktop-shell';
      await copyFile(join(binDir, shellName), join(pkgBin, shellName));
      await chmod(join(pkgBin, shellName), 0o755);
    }

    const name = '@maka-agent/cli-' + target;
    await writeFile(
      join(pkgDir, 'package.json'),
      JSON.stringify(
        {
          name,
          version,
          description:
            channel === 'release'
              ? 'Native CLI convenience binary for Apache Maka (incubating) (' + target + ')'
              : 'Unofficial developer nightly build of Apache Maka (incubating) for ' +
                target +
                '; NOT an ASF release',
          license: 'Apache-2.0',
          repository: { type: 'git', url: 'https://github.com/apache/maka.git' },
          os: [info.os],
          cpu: [info.cpu],
          ...(info.libc ? { libc: info.libc } : {}),
          bin: { maka: 'bin/' + exeName },
          files: ['bin', 'DISCLAIMER', 'LICENSE', 'NOTICE', 'THIRD_PARTY_NOTICES.txt', 'README.md'],
          publishConfig: {
            access: 'public',
            registry: 'https://registry.npmjs.org/',
            tag: distTag,
          },
        },
        null,
        2,
      ) + '\n',
      'utf8',
    );

    const packed = await run(
      'npm',
      ['pack', '--json', '--ignore-scripts', '--offline'],
      npmSpawnOptions({ cwd: pkgDir, encoding: 'utf8', maxBuffer: 1024 * 1024, timeout: 180_000 }),
    );
    const [{ filename }] = Object.values(JSON.parse(packed.stdout));
    const archivePath = join(outDir, filename);
    await copyFile(join(pkgDir, filename), archivePath);
    return { name, target, version, archive: archivePath };
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

export async function packNightlyNpmLaunchers({
  version,
  output,
  targets = Object.keys(NIGHTLY_TARGETS),
  channel = 'nightly',
  tag,
  repositoryRoot = repositoryRootDefault,
}) {
  assertChannel(channel, version);
  const distTag = tag ?? (channel === 'release' ? 'latest' : 'nightly');
  const outDir = resolve(output);
  await mkdir(outDir, { recursive: true });
  const disclaimer = await readFile(join(repositoryRoot, 'DISCLAIMER'), 'utf8');
  const produced = [];

  // 1. @maka-agent/cli launcher
  {
    const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-cli-'));
    try {
      const pkgDir = join(stage, 'package');
      await mkdir(join(pkgDir, 'bin'), { recursive: true });
      await copyFile(
        join(repositoryRoot, 'packages/cli/bin/maka.mjs'),
        join(pkgDir, 'bin/maka.mjs'),
      );
      await chmod(join(pkgDir, 'bin/maka.mjs'), 0o755);
      for (const name of LEGAL_FILES) {
        await copyFile(join(repositoryRoot, name), join(pkgDir, name));
      }
      for (const name of ['README.md', 'README.zh-CN.md']) {
        await copyFile(join(repositoryRoot, 'packages/cli', name), join(pkgDir, name));
        await appendFile(join(pkgDir, name), '\n\n' + disclaimer);
      }
      const optionalDependencies = Object.fromEntries(
        targets.map((target) => ['@maka-agent/cli-' + target, version]),
      );
      await writeFile(
        join(pkgDir, 'package.json'),
        JSON.stringify(
          {
            name: '@maka-agent/cli',
            version,
            description:
              channel === 'release'
                ? 'Platform launcher for Apache Maka (incubating) CLI'
                : 'Unofficial developer nightly build of Apache Maka (incubating); NOT an ASF release',
            license: 'Apache-2.0',
            type: 'module',
            engines: { node: '>=24.0.0' },
            bin: { maka: 'bin/maka.mjs' },
            optionalDependencies,
            files: ['bin', 'DISCLAIMER', 'LICENSE', 'NOTICE', 'README.md', 'README.zh-CN.md'],
            repository: { type: 'git', url: 'https://github.com/apache/maka.git' },
            publishConfig: {
              access: 'public',
              registry: 'https://registry.npmjs.org/',
              tag: distTag,
            },
          },
          null,
          2,
        ) + '\n',
        'utf8',
      );
      const packed = await run(
        'npm',
        ['pack', '--json', '--ignore-scripts', '--offline'],
        npmSpawnOptions({
          cwd: pkgDir,
          encoding: 'utf8',
          maxBuffer: 1024 * 1024,
          timeout: 180_000,
        }),
      );
      const [{ filename }] = Object.values(JSON.parse(packed.stdout));
      const archivePath = join(outDir, filename);
      await copyFile(join(pkgDir, filename), archivePath);
      produced.push({ name: '@maka-agent/cli', version, archive: archivePath });
    } finally {
      await rm(stage, { recursive: true, force: true });
    }
  }

  // 2. maka-agent alias package -> exact-version @maka-agent/cli
  {
    const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-alias-'));
    try {
      const pkgDir = join(stage, 'package');
      await mkdir(join(pkgDir, 'bin'), { recursive: true });
      await copyFile(
        join(repositoryRoot, 'packages/maka-agent/bin/maka.mjs'),
        join(pkgDir, 'bin/maka.mjs'),
      );
      await chmod(join(pkgDir, 'bin/maka.mjs'), 0o755);
      for (const name of LEGAL_FILES) {
        await copyFile(join(repositoryRoot, name), join(pkgDir, name));
      }
      await copyFile(
        join(repositoryRoot, 'packages/maka-agent/README.md'),
        join(pkgDir, 'README.md'),
      );
      await appendFile(join(pkgDir, 'README.md'), '\n\n' + disclaimer);
      await writeFile(
        join(pkgDir, 'package.json'),
        JSON.stringify(
          {
            name: 'maka-agent',
            version,
            description:
              channel === 'release'
                ? 'CLI alias for @maka-agent/cli (Apache Maka, incubating)'
                : 'Alias for @maka-agent/cli (unofficial developer nightly build; NOT an ASF release)',
            license: 'Apache-2.0',
            type: 'module',
            engines: { node: '>=24.0.0' },
            bin: { maka: 'bin/maka.mjs' },
            dependencies: { '@maka-agent/cli': version },
            files: ['bin', 'DISCLAIMER', 'LICENSE', 'NOTICE', 'README.md'],
            repository: { type: 'git', url: 'https://github.com/apache/maka.git' },
            publishConfig: {
              access: 'public',
              registry: 'https://registry.npmjs.org/',
              tag: distTag,
            },
          },
          null,
          2,
        ) + '\n',
        'utf8',
      );
      const packed = await run(
        'npm',
        ['pack', '--json', '--ignore-scripts', '--offline'],
        npmSpawnOptions({
          cwd: pkgDir,
          encoding: 'utf8',
          maxBuffer: 1024 * 1024,
          timeout: 180_000,
        }),
      );
      const [{ filename }] = Object.values(JSON.parse(packed.stdout));
      const archivePath = join(outDir, filename);
      await copyFile(join(pkgDir, filename), archivePath);
      produced.push({ name: 'maka-agent', version, archive: archivePath });
    } finally {
      await rm(stage, { recursive: true, force: true });
    }
  }

  return produced;
}

export async function smokeTestBuiltBinaries({ binary, shell, worker }) {
  for (const exe of [binary, ...(shell ? [shell] : []), worker]) {
    await run(exe, ['--version'], { timeout: 15_000, windowsHide: true });
  }
  const stage = await mkdtemp(join(tmpdir(), 'maka-smoke-'));
  try {
    const rootDir = join(stage, 'root');
    const stdout = await new Promise((resolveOut, reject) => {
      const child = execFile(
        binary,
        ['code', '--root', rootDir, '--dangerously-bypass-approvals-and-sandbox'],
        { encoding: 'utf8', timeout: 30_000, maxBuffer: 1024 * 1024, windowsHide: true },
        (error, out) => (error ? reject(error) : resolveOut(out)),
      );
      child.stdin.end(
        'if (Math.cos(0) !== 1 || Temporal.PlainDate.from("2026-11-21").year !== 2026) throw new Error("smoke failed"); text("smoke-ok");',
      );
      child.stdin.on('error', reject);
    });
    const parsed = JSON.parse(stdout);
    const hasMarker =
      Array.isArray(parsed.output?.content) &&
      parsed.output.content.some((item) => item?.kind === 'text' && item?.text === 'smoke-ok');
    if (
      parsed.error !== null ||
      parsed.output?.state !== 'completed' ||
      parsed.output?.result?.ok !== true ||
      !hasMarker
    ) {
      throw new Error('Built maka binary failed V8 code smoke test: ' + stdout);
    }
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

async function stageHeadlessLinux(binary, stage) {
  const dir = join(stage, 'maka');
  await mkdir(dir, { recursive: true });
  // The desktop Cargo build uses the same output names in the shared target directory.
  for (const [src, name] of [
    [binary, 'maka'],
    [join(dirname(binary), 'maka-python-worker'), 'maka-python-worker'],
  ]) {
    const dst = join(dir, name);
    await copyFile(src, dst, constants.COPYFILE_FICLONE);
    await chmod(dst, 0o755);
  }
}

async function packageHeadlessLinux({ stage, archiveName, notices, output, repositoryRoot }) {
  const dir = join(stage, 'maka');
  const cli = join(dir, 'maka');
  const worker = join(dir, 'maka-python-worker');
  for (const dst of [cli, worker]) {
    const { stdout } = await run('readelf', ['-d', dst], {
      env: { ...process.env, LC_ALL: 'C' },
    });
    const needed = Array.from(stdout.matchAll(/\(NEEDED\)[^\n]*\[([^\]]+)\]/gu), ([, lib]) => lib);
    console.log(`${dst} DT_NEEDED: ${needed.join(', ')}`);
    const baseline =
      /^(?:lib(?:c|m|pthread|rt|dl|util|resolv|gcc_s|stdc\+\+)|ld-linux-(?:x86-64|aarch64))\.so\.\d+$/u;
    for (const soname of needed) {
      if (!baseline.test(soname)) {
        throw new Error(`Headless Linux runtime ${dst} requires ${soname}`);
      }
    }
  }
  await copyLegal(repositoryRoot, notices, dir);
  await run(cli, ['host', 'init', '--root', join(stage, 'root')], { timeout: 30_000 });
  await run(cli, ['terminal-shell', '--help'], { timeout: 15_000 });
  await smokeTestBuiltBinaries({ binary: cli, worker });
  const outDir = resolve(output);
  await mkdir(outDir, { recursive: true });
  const archive = join(outDir, archiveName);
  await run('tar', ['-czf', archive, '-C', stage, 'maka']);
  return archive;
}

async function assembleNotices(repositoryRoot, v8NoticesText, outPath) {
  const baseNotices = await readFile(
    join(repositoryRoot, 'products/maka/cli/THIRD_PARTY_NOTICES.txt'),
    'utf8',
  );
  const sysroot = (
    await run('rustc', ['--print', 'sysroot'], { cwd: repositoryRoot })
  ).stdout.trim();
  const rustNotices = await readFile(
    join(sysroot, 'share/doc/rust/COPYRIGHT-library.html'),
    'utf8',
  );
  await writeFile(outPath, [baseNotices, v8NoticesText, rustNotices].join('\n\n'), 'utf8');
}

export function releaseBuildEnv({
  baseEnv = process.env,
  v8Env = {},
  channel = 'nightly',
  version,
}) {
  assertChannel(channel, version);
  return {
    ...baseEnv,
    ...v8Env,
    MAKA_UPDATE_CHANNEL: channel,
    MAKA_BUILD_VERSION: version,
    MAKA_NATIVE_PACKAGE_VERSION: version,
    ...(baseEnv.MAKA_UPDATE_PUBLIC_KEY
      ? { MAKA_UPDATE_PUBLIC_KEY: baseEnv.MAKA_UPDATE_PUBLIC_KEY }
      : {}),
    ...(baseEnv.MAKA_UPDATE_REPO ? { MAKA_UPDATE_REPO: baseEnv.MAKA_UPDATE_REPO } : {}),
  };
}

export function distributionBinaries(target) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported distribution target: ' + target);
  if (info.os === 'darwin') {
    return ['maka', 'maka-desktop-shell', 'maka-host-shell', 'maka-python-worker'];
  }
  if (info.os === 'win32') {
    return ['maka.exe', 'maka-desktop-shell.exe', 'maka-python-worker.exe', 'maka-service.exe'];
  }
  return ['maka', 'maka-desktop-shell', 'maka-python-worker'];
}

async function packUnpinnedV8({ repositoryRoot, v8CacheDir, triple, v8Output }) {
  if (!v8Output || !process.env.V8_CACHE_KEY) return;
  const pins = JSON.parse(
    await readFile(join(repositoryRoot, 'scripts/rust/v8-prebuilts.json'), 'utf8'),
  );
  if (!Object.hasOwn(pins, process.env.V8_CACHE_KEY)) {
    await packV8({
      directory: v8CacheDir,
      key: process.env.V8_CACHE_KEY,
      target: triple,
      output: v8Output,
      verifiedBy: process.env.GITHUB_SHA
        ? {
            commit: process.env.GITHUB_SHA,
            run:
              'https://github.com/' +
              process.env.GITHUB_REPOSITORY +
              '/actions/runs/' +
              process.env.GITHUB_RUN_ID,
          }
        : undefined,
    });
  }
}

function v8MetadataInfo(metadata) {
  const pkg = metadata.packages.find((entry) => entry.name === 'v8');
  if (!pkg) throw new Error('Cargo metadata does not contain v8');
  const node = metadata.resolve.nodes.find((entry) => entry.id === pkg.id);
  const features = (node?.features ?? []).filter((name) => name !== 'default');
  return { version: pkg.version, features };
}

export function v8FeaturesSuffix(features) {
  const set = new Set(features);
  let suffix = '';
  if (set.has('v8_enable_pointer_compression')) suffix += '_ptrcomp';
  if (set.has('v8_enable_sandbox')) suffix += '_sandbox';
  if (set.has('simdutf')) suffix += '_simdutf';
  return suffix;
}

export async function stageV8Mirror({ mirrorDir, version, entries }) {
  const versionDir = join(mirrorDir, 'v' + version);
  await mkdir(versionDir, { recursive: true });
  for (const { target, features, archive, binding } of entries) {
    const suffix = v8FeaturesSuffix(features);
    const isWindows = target.includes('windows');
    const libName = isWindows
      ? `rusty_v8${suffix}_release_${target}.lib.gz`
      : `librusty_v8${suffix}_release_${target}.a.gz`;
    const bindingName = `src_binding${suffix}_release_${target}.rs`;
    await copyFile(archive, join(versionDir, libName), constants.COPYFILE_FICLONE);
    await copyFile(binding, join(versionDir, bindingName), constants.COPYFILE_FICLONE);
  }
  return { RUSTY_V8_MIRROR: mirrorDir };
}

async function cargoMetadataForTarget(repositoryRoot, triple) {
  return JSON.parse(
    (
      await run(
        'cargo',
        ['metadata', '--locked', '--format-version', '1', '--filter-platform', triple],
        { cwd: repositoryRoot, maxBuffer: 16 * 1024 * 1024, timeout: 600_000 },
      )
    ).stdout,
  );
}

export async function compileDistributionBinaries({
  target,
  version,
  output,
  channel = 'nightly',
  v8Output,
  repositoryRoot = repositoryRootDefault,
  hostTarget = rustTarget(),
  baseEnv = process.env,
  loadMetadata = cargoMetadataForTarget,
  buildV8Fn = buildV8,
  assembleNoticesFn = assembleNotices,
  buildCliFn = buildCli,
}) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported distribution target: ' + target);
  assertChannel(channel, version);
  const triple = rustTarget(info.os, info.cpu);
  const outDir = resolve(output);
  await mkdir(outDir, { recursive: true });
  const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-compile-'));
  try {
    const targetMetadata = await loadMetadata(repositoryRoot, triple);
    const v8CacheDir = resolve(baseEnv.CARGO_TARGET_DIR || 'target', 'v8');
    const targetV8 = await buildV8Fn({
      root: repositoryRoot,
      directory: join(stage, 'v8-target'),
      cache: v8CacheDir,
      target: triple,
      env: baseEnv,
      metadata: targetMetadata,
    });
    let v8Env = targetV8.environment;
    let effectiveBaseEnv = baseEnv;
    if (triple !== hostTarget) {
      // Host build-dependencies (e.g. maka-js-runtime) also link v8; global
      // RUSTY_V8_ARCHIVE would hand the target Mach-O archive to the Linux host linker.
      const hostMetadata = await loadMetadata(repositoryRoot, hostTarget);
      const hostV8 = await buildV8Fn({
        root: repositoryRoot,
        directory: join(stage, 'v8-host'),
        cache: v8CacheDir,
        target: hostTarget,
        env: baseEnv,
        metadata: hostMetadata,
      });
      const targetV8Meta = v8MetadataInfo(targetMetadata);
      const hostV8Meta = v8MetadataInfo(hostMetadata);
      if (targetV8Meta.version !== hostV8Meta.version) {
        throw new Error(
          `Target v8 (${targetV8Meta.version}) differs from host v8 (${hostV8Meta.version})`,
        );
      }
      v8Env = await stageV8Mirror({
        mirrorDir: join(stage, 'v8-mirror'),
        version: targetV8Meta.version,
        entries: [
          {
            target: triple,
            features: targetV8Meta.features,
            archive: targetV8.environment.RUSTY_V8_ARCHIVE,
            binding: targetV8.environment.RUSTY_V8_SRC_BINDING_PATH,
          },
          {
            target: hostTarget,
            features: hostV8Meta.features,
            archive: hostV8.environment.RUSTY_V8_ARCHIVE,
            binding: hostV8.environment.RUSTY_V8_SRC_BINDING_PATH,
          },
        ],
      });
      effectiveBaseEnv = { ...baseEnv };
      delete effectiveBaseEnv.RUSTY_V8_ARCHIVE;
      delete effectiveBaseEnv.RUSTY_V8_SRC_BINDING_PATH;
    }
    const buildEnv = releaseBuildEnv({
      baseEnv: effectiveBaseEnv,
      v8Env,
      channel,
      version,
    });
    const noticesPath = join(outDir, 'THIRD_PARTY_NOTICES.txt');
    await assembleNoticesFn(repositoryRoot, targetV8.notices, noticesPath);
    const { binary } = await buildCliFn({
      profile: 'dist',
      target: triple,
      repositoryRoot,
      env: buildEnv,
    });
    const binDir = dirname(resolve(binary));
    const names = distributionBinaries(target);
    const binaries = [];
    for (const name of names) {
      const src = name === 'maka' || name === 'maka.exe' ? resolve(binary) : join(binDir, name);
      const dst = join(outDir, name);
      await copyFile(src, dst, constants.COPYFILE_FICLONE);
      if (info.os !== 'win32') await chmod(dst, 0o755);
      binaries.push(dst);
    }
    await packUnpinnedV8({ repositoryRoot, v8CacheDir, triple, v8Output });
    return { target, triple, output: outDir, binaries, notices: noticesPath };
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

export async function packagePrebuiltDistribution({
  target,
  version,
  prebuiltDir,
  output,
  channel = 'nightly',
  npmOutput,
  repositoryRoot = repositoryRootDefault,
  smoke = true,
  packageFn = packageNightly,
  packNpmFn = packNightlyNpmPlatform,
}) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported distribution target: ' + target);
  assertChannel(channel, version);
  const srcDir = resolve(prebuiltDir);
  const names = distributionBinaries(target);
  for (const name of [...names, 'THIRD_PARTY_NOTICES.txt']) {
    const filePath = join(srcDir, name);
    let statInfo;
    try {
      statInfo = await lstat(filePath);
    } catch {
      throw new Error('Missing prebuilt distribution file: ' + filePath);
    }
    if (!statInfo.isFile() || statInfo.size === 0) {
      throw new Error('Invalid prebuilt distribution file: ' + filePath);
    }
    if (info.os !== 'win32' && name !== 'THIRD_PARTY_NOTICES.txt') {
      await chmod(filePath, 0o755);
    }
  }
  const binary = join(srcDir, info.os === 'win32' ? 'maka.exe' : 'maka');
  const notices = join(srcDir, 'THIRD_PARTY_NOTICES.txt');
  const produced = await packageFn({
    target,
    version,
    binary,
    notices,
    output,
    channel,
    repositoryRoot,
    smoke,
  });
  let npmPackage = null;
  if (npmOutput) {
    npmPackage = await packNpmFn({
      target,
      version,
      binary,
      notices,
      output: npmOutput,
      channel,
      repositoryRoot,
    });
  }
  return { produced, npmPackage };
}

export async function buildAndPackageNightly({
  target,
  version,
  output,
  channel = 'nightly',
  variant = 'all',
  npmOutput,
  v8Output,
  repositoryRoot = repositoryRootDefault,
}) {
  const info = NIGHTLY_TARGETS[target];
  if (!info) throw new Error('Unsupported distribution target: ' + target);
  assertChannel(channel, version);
  if (!['all', 'desktop', 'headless'].includes(variant)) {
    throw new Error('Unsupported distribution variant: ' + variant);
  }
  if (variant === 'headless' && (info.os !== 'linux' || npmOutput || v8Output)) {
    throw new Error('Headless builds only produce a Linux runtime archive');
  }
  const triple = rustTarget(info.os, info.cpu);
  const stage = await mkdtemp(join(tmpdir(), 'maka-nightly-build-'));
  try {
    const metadata = JSON.parse(
      (
        await run(
          'cargo',
          ['metadata', '--locked', '--format-version', '1', '--filter-platform', triple],
          { cwd: repositoryRoot, maxBuffer: 16 * 1024 * 1024, timeout: 600_000 },
        )
      ).stdout,
    );
    const v8CacheDir = resolve(process.env.CARGO_TARGET_DIR || 'target', 'v8');
    const v8 = await buildV8({
      root: repositoryRoot,
      directory: join(stage, 'v8'),
      cache: v8CacheDir,
      target: triple,
      env: process.env,
      metadata,
    });

    const buildEnv = releaseBuildEnv({
      baseEnv: process.env,
      v8Env: v8.environment,
      channel,
      version,
    });

    const buildOptions = {
      profile: 'dist',
      target: triple,
      repositoryRoot,
      env: buildEnv,
    };

    const noticesPath = join(stage, 'THIRD_PARTY_NOTICES.txt');
    await assembleNotices(repositoryRoot, v8.notices, noticesPath);
    let headlessArchive;
    let binary;
    if (info.os === 'linux' && variant !== 'desktop') {
      const headless = await buildCli({ ...buildOptions, headless: true });
      const headlessStage = join(stage, 'headless');
      await stageHeadlessLinux(headless.binary, headlessStage);
      const platform = `linux-${triple.split('-')[0]}-headless`;
      const headlessPackage = packageHeadlessLinux({
        stage: headlessStage,
        archiveName: updaterArchiveMap(channel, version)[platform],
        notices: noticesPath,
        output,
        repositoryRoot,
      });
      if (variant === 'headless') return { produced: [await headlessPackage], npmPackage: null };
      const [desktop, archive] = await Promise.allSettled([
        buildCli(buildOptions),
        headlessPackage,
      ]);
      if (desktop.status === 'rejected' && archive.status === 'rejected') {
        throw new AggregateError(
          [desktop.reason, archive.reason],
          'Linux distribution build failed',
        );
      }
      if (desktop.status === 'rejected') throw desktop.reason;
      if (archive.status === 'rejected') throw archive.reason;
      binary = desktop.value.binary;
      headlessArchive = archive.value;
    } else {
      ({ binary } = await buildCli(buildOptions));
    }

    const produced = await packageNightly({
      target,
      version,
      binary,
      notices: noticesPath,
      output,
      channel,
      repositoryRoot,
      smoke: true,
    });
    if (headlessArchive) produced.push(headlessArchive);

    let npmPackage = null;
    if (npmOutput) {
      npmPackage = await packNightlyNpmPlatform({
        target,
        version,
        binary,
        notices: noticesPath,
        output: npmOutput,
        channel,
        repositoryRoot,
      });
    }

    await packUnpinnedV8({ repositoryRoot, v8CacheDir, triple, v8Output });

    return { produced, npmPackage };
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

export async function tarballIntegrity(filePath) {
  const bytes = await readFile(filePath);
  return 'sha512-' + createHash('sha512').update(bytes).digest('base64');
}

function isNpmNotFoundError(error) {
  const combined = [error?.stdout, error?.stderr, error?.message]
    .filter(Boolean)
    .map((part) => String(part))
    .join('\n');
  return /\bE404\b/u.test(combined);
}

// npm 12 wraps `npm view ... --json` output in a single-element array while
// npm 11 returns the bare scalar/object. Unwrap single-element arrays strictly
// and reject unexpected multi-entry responses.
function parseSingleNpmViewJson(raw, label) {
  const parsed = JSON.parse(raw);
  if (Array.isArray(parsed)) {
    if (parsed.length === 0) return null;
    if (parsed.length !== 1) {
      throw new Error('Unexpected multi-entry npm view response for ' + label + ': ' + raw);
    }
    return parsed[0];
  }
  return parsed;
}

export async function publishNightlyNpm({
  directory,
  version,
  tag = 'nightly',
  provenance = false,
  runNpm,
}) {
  const execNpm =
    runNpm ?? ((args, options) => execFileSync('npm', args, npmSpawnOptions(options)));
  const dir = resolve(directory);
  const files = (await readdir(dir)).filter((f) => f.endsWith('.tgz'));
  const platformPackages = Object.keys(NIGHTLY_TARGETS)
    .map((target) => 'maka-agent-cli-' + target + '-' + version + '.tgz')
    .filter((name) => files.includes(name));
  const launcher = 'maka-agent-cli-' + version + '.tgz';
  const alias = 'maka-agent-' + version + '.tgz';
  if (!files.includes(launcher) || !files.includes(alias)) {
    throw new Error('Missing launcher or maka-agent alias tarball in ' + dir);
  }
  const ordered = [...platformPackages, launcher, alias];
  for (const file of ordered) {
    const pkgName = file.startsWith('maka-agent-cli-')
      ? '@maka-agent/cli' + file.slice('maka-agent-cli'.length, -('-' + version + '.tgz').length)
      : 'maka-agent';
    const tarballPath = join(dir, file);
    const localIntegrity = await tarballIntegrity(tarballPath);
    let publishedIntegrity = null;
    try {
      const raw = String(
        execNpm(['view', pkgName + '@' + version, 'dist.integrity', '--json'], {
          encoding: 'utf8',
          stdio: ['ignore', 'pipe', 'pipe'],
        }) ?? '',
      ).trim();
      if (raw) {
        const value = parseSingleNpmViewJson(raw, pkgName + '@' + version + ' dist.integrity');
        if (value !== null) {
          if (typeof value !== 'string' || !value) {
            throw new Error(
              'Unexpected npm dist.integrity response for ' + pkgName + '@' + version + ': ' + raw,
            );
          }
          publishedIntegrity = value;
        }
      }
    } catch (error) {
      if (!isNpmNotFoundError(error)) {
        throw error;
      }
    }
    if (publishedIntegrity !== null) {
      if (publishedIntegrity !== localIntegrity) {
        throw new Error(
          'Already published ' +
            pkgName +
            '@' +
            version +
            ' has integrity ' +
            publishedIntegrity +
            ', expected ' +
            localIntegrity +
            '; refusing to skip mismatched artifact',
        );
      }
      const rawTags = String(
        execNpm(['view', pkgName, 'dist-tags', '--json'], {
          encoding: 'utf8',
          stdio: ['ignore', 'pipe', 'pipe'],
        }) ?? '',
      ).trim();
      const parsedTags = rawTags ? parseSingleNpmViewJson(rawTags, pkgName + ' dist-tags') : {};
      if (!parsedTags || typeof parsedTags !== 'object' || Array.isArray(parsedTags)) {
        throw new Error('Unexpected npm dist-tags response for ' + pkgName + ': ' + rawTags);
      }
      if (parsedTags[tag] !== version) {
        throw new Error(
          'Already published ' +
            pkgName +
            '@' +
            version +
            ' matches integrity, but dist-tag "' +
            tag +
            '" points to "' +
            (parsedTags[tag] ?? '<unset>') +
            '" instead of "' +
            version +
            '"',
        );
      }
      console.log(
        'Skipping already published ' +
          pkgName +
          '@' +
          version +
          ' (verified integrity and dist-tag ' +
          tag +
          ')',
      );
      continue;
    }
    const args = ['publish', tarballPath, '--access', 'public', '--tag', tag];
    if (provenance) args.push('--provenance');
    execNpm(args, { stdio: 'inherit' });
  }
  return ordered;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [command, ...rest] = process.argv.slice(2);
  if (command === 'build') {
    const { values } = parseArgs({
      args: rest,
      options: {
        target: { type: 'string' },
        version: { type: 'string' },
        output: { type: 'string' },
        channel: { type: 'string' },
        'npm-output': { type: 'string' },
        'v8-output': { type: 'string' },
        variant: { type: 'string' },
      },
    });
    if (!values.target || !values.version || !values.output) {
      throw new Error('usage: package-nightly.mjs build --target <t> --version <v> --output <dir>');
    }
    const result = await buildAndPackageNightly({
      target: values.target,
      version: values.version,
      output: values.output,
      channel: values.channel ?? 'nightly',
      npmOutput: values['npm-output'],
      v8Output: values['v8-output'],
      variant: values.variant,
    });
    console.log(JSON.stringify(result, null, 2));
  } else if (command === 'compile') {
    const { values } = parseArgs({
      args: rest,
      options: {
        target: { type: 'string' },
        version: { type: 'string' },
        output: { type: 'string' },
        channel: { type: 'string' },
        'v8-output': { type: 'string' },
      },
    });
    if (!values.target || !values.version || !values.output) {
      throw new Error(
        'usage: package-nightly.mjs compile --target <t> --version <v> --output <dir>',
      );
    }
    const result = await compileDistributionBinaries({
      target: values.target,
      version: values.version,
      output: values.output,
      channel: values.channel ?? 'nightly',
      v8Output: values['v8-output'],
    });
    console.log(JSON.stringify(result, null, 2));
  } else if (command === 'package') {
    const { values } = parseArgs({
      args: rest,
      options: {
        target: { type: 'string' },
        version: { type: 'string' },
        'prebuilt-dir': { type: 'string' },
        output: { type: 'string' },
        channel: { type: 'string' },
        'npm-output': { type: 'string' },
      },
    });
    if (!values.target || !values.version || !values['prebuilt-dir'] || !values.output) {
      throw new Error(
        'usage: package-nightly.mjs package --target <t> --version <v> --prebuilt-dir <dir> --output <dir>',
      );
    }
    const result = await packagePrebuiltDistribution({
      target: values.target,
      version: values.version,
      prebuiltDir: values['prebuilt-dir'],
      output: values.output,
      channel: values.channel ?? 'nightly',
      npmOutput: values['npm-output'],
    });
    console.log(JSON.stringify(result, null, 2));
  } else if (command === 'pack-npm-launchers') {
    const { values } = parseArgs({
      args: rest,
      options: {
        version: { type: 'string' },
        output: { type: 'string' },
        channel: { type: 'string' },
        tag: { type: 'string' },
      },
    });
    if (!values.version || !values.output) {
      throw new Error('usage: package-nightly.mjs pack-npm-launchers --version <v> --output <dir>');
    }
    const files = await readdir(resolve(values.output));
    const presentTargets = Object.keys(NIGHTLY_TARGETS).filter((t) =>
      files.includes('maka-agent-cli-' + t + '-' + values.version + '.tgz'),
    );
    if (presentTargets.length === 0) {
      throw new Error('No platform npm tarballs found for version ' + values.version);
    }
    const channel = values.channel ?? 'nightly';
    const result = await packNightlyNpmLaunchers({
      version: values.version,
      output: values.output,
      targets: presentTargets,
      channel,
      tag: values.tag,
    });
    console.log(JSON.stringify(result, null, 2));
  } else if (command === 'publish-npm') {
    const { values } = parseArgs({
      args: rest,
      options: {
        dir: { type: 'string' },
        version: { type: 'string' },
        tag: { type: 'string' },
        provenance: { type: 'boolean' },
      },
    });
    if (!values.dir || !values.version) {
      throw new Error('usage: package-nightly.mjs publish-npm --dir <dir> --version <v>');
    }
    const published = await publishNightlyNpm({
      directory: values.dir,
      version: values.version,
      tag: values.tag ?? 'nightly',
      provenance: Boolean(values.provenance),
    });
    console.log(JSON.stringify(published, null, 2));
  } else if (command === 'render-install-script') {
    const { values } = parseArgs({
      args: rest,
      options: {
        channel: { type: 'string' },
        version: { type: 'string' },
        tag: { type: 'string' },
        repo: { type: 'string' },
        output: { type: 'string' },
      },
    });
    if (!values.output) {
      throw new Error(
        'usage: package-nightly.mjs render-install-script --output <file> [--channel <nightly|release> --version <v> --tag <t>]',
      );
    }
    const outPath = resolve(values.output);
    await mkdir(dirname(outPath), { recursive: true });
    const script = renderInstallScript({
      channel: values.channel ?? 'nightly',
      version: values.version ?? null,
      tag: values.tag ?? null,
      repo: values.repo ?? 'apache/maka',
    });
    await writeFile(outPath, script, 'utf8');
    await chmod(outPath, 0o755);
  } else if (command === 'sign-macos') {
    const { values } = parseArgs({
      args: rest,
      options: {
        dir: { type: 'string' },
        version: { type: 'string' },
        channel: { type: 'string' },
        target: { type: 'string' },
        'require-notarization': { type: 'boolean' },
      },
    });
    if (!values.dir || !values.version) {
      throw new Error(
        'usage: package-nightly.mjs sign-macos --dir <dir> --version <v> [--channel <release|nightly>] [--require-notarization]',
      );
    }
    const result = await signMacReleaseArtifacts({
      directory: values.dir,
      version: values.version,
      channel: values.channel ?? 'release',
      target: values.target ?? 'darwin-arm64',
      requireNotarization: Boolean(values['require-notarization']),
    });
    console.log(JSON.stringify(result, null, 2));
  } else {
    throw new Error(
      'usage: package-nightly.mjs <build|compile|package|pack-npm-launchers|publish-npm|render-install-script|sign-macos> ...',
    );
  }
}
