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

import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, statSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import canvas from '../../products/maka/mobile-core/app/theme/canvas.json' with { type: 'json' };

const root = fileURLToPath(new URL('../..', import.meta.url));
const MIN_SDK = 26;
const COMPILE_SDK = 35;
const TARGET_SDK = 35;
const APPLICATION_ID = 'org.apache.maka.android';
const ACTIVITY_CLASS = 'org.apache.maka.android.MakaActivity';
const ABI = 'arm64-v8a';
const TRIPLE = 'aarch64-linux-android';

function newestDir(dir, { stableOnly = false } = {}) {
  if (!existsSync(dir)) return null;
  const all = readdirSync(dir)
    .map((name) => join(dir, name))
    .filter((p) => statSync(p).isDirectory());
  if (!all.length) return null;
  const stable = stableOnly ? all.filter((p) => !basename(p).includes('-')) : all;
  const entries = stable.length ? stable : all;
  entries.sort((a, b) => {
    const ka = basename(a)
      .split(/[.-]/)
      .map((n) => Number.parseInt(n, 10) || 0);
    const kb = basename(b)
      .split(/[.-]/)
      .map((n) => Number.parseInt(n, 10) || 0);
    for (let i = 0; i < Math.max(ka.length, kb.length); i++) {
      const diff = (ka[i] ?? 0) - (kb[i] ?? 0);
      if (diff !== 0) return diff;
    }
    return 0;
  });
  return entries.at(-1);
}

export function findAndroidSdkRoot(env = process.env) {
  const candidates = [
    env.ANDROID_HOME,
    env.ANDROID_SDK_ROOT,
    process.platform === 'darwin'
      ? join(homedir(), 'Library/Android/sdk')
      : join(homedir(), 'Android/Sdk'),
  ].filter(Boolean);
  const sdkRoot = candidates.find((p) => existsSync(p));
  if (!sdkRoot) throw new Error('Android SDK not found; set ANDROID_HOME');
  return sdkRoot;
}

export function findAndroidBuildTools(sdkRoot = findAndroidSdkRoot(), env = process.env) {
  if (env.ANDROID_BUILD_TOOLS_DIR) {
    if (!existsSync(env.ANDROID_BUILD_TOOLS_DIR)) {
      throw new Error(`ANDROID_BUILD_TOOLS_DIR not found: ${env.ANDROID_BUILD_TOOLS_DIR}`);
    }
    return env.ANDROID_BUILD_TOOLS_DIR;
  }
  const buildTools = newestDir(join(sdkRoot, 'build-tools'), { stableOnly: true });
  if (!buildTools) throw new Error('Android SDK build-tools not found');
  return buildTools;
}

function findAndroidSdk() {
  const sdkRoot = findAndroidSdkRoot();

  const exactJar = join(sdkRoot, 'platforms', `android-${COMPILE_SDK}`, 'android.jar');
  let androidJar = existsSync(exactJar) ? exactJar : null;
  if (!androidJar) {
    const platformsDir = join(sdkRoot, 'platforms');
    const best = newestDir(platformsDir);
    if (best && existsSync(join(best, 'android.jar'))) androidJar = join(best, 'android.jar');
  }
  if (!androidJar) throw new Error(`android.jar not found under ${join(sdkRoot, 'platforms')}`);

  const buildTools = findAndroidBuildTools(sdkRoot);

  const ndk = process.env.ANDROID_NDK_HOME || newestDir(join(sdkRoot, 'ndk'));
  if (!ndk || !existsSync(ndk)) throw new Error('Android NDK not found under $ANDROID_HOME/ndk');

  const hostTag =
    process.platform === 'darwin'
      ? 'darwin-x86_64'
      : process.platform === 'win32'
        ? 'windows-x86_64'
        : 'linux-x86_64';
  const toolchain = join(ndk, 'toolchains/llvm/prebuilt', hostTag);
  if (!existsSync(toolchain)) throw new Error(`NDK LLVM toolchain not found at ${toolchain}`);

  const adb = join(sdkRoot, 'platform-tools', process.platform === 'win32' ? 'adb.exe' : 'adb');
  return { sdkRoot, androidJar, buildTools, ndk, toolchain, adb };
}

function findNdkClangInclude(toolchain) {
  const clangDir = join(toolchain, 'lib/clang');
  if (!existsSync(clangDir)) return null;
  for (const name of readdirSync(clangDir)) {
    const inc = join(clangDir, name, 'include');
    if (existsSync(inc)) return inc;
  }
  return null;
}

function findNdkLibclangDir(toolchain) {
  const libName =
    process.platform === 'darwin'
      ? 'libclang.dylib'
      : process.platform === 'win32'
        ? 'libclang.dll'
        : 'libclang.so';
  for (const sub of ['bin', 'lib', 'lib64']) {
    const dir = join(toolchain, sub);
    if (existsSync(join(dir, libName))) return dir;
  }
  return null;
}

function ndkEnv(sdk) {
  const bin = join(sdk.toolchain, 'bin');
  const clang = join(bin, `${TRIPLE}${MIN_SDK}-clang`);
  const clangxx = join(bin, `${TRIPLE}${MIN_SDK}-clang++`);
  const ar = join(bin, 'llvm-ar');
  const ranlib = join(bin, 'llvm-ranlib');
  const sysroot = join(sdk.toolchain, 'sysroot').replaceAll('\\', '/');
  const envTriple = TRIPLE.replaceAll('-', '_');
  let bindgenArgs = `--target=${TRIPLE}${MIN_SDK} --sysroot="${sysroot}"`;
  const clangInclude = findNdkClangInclude(sdk.toolchain);
  if (clangInclude) {
    bindgenArgs += ` -idirafter "${clangInclude.replaceAll('\\', '/')}"`;
  }
  const env = {
    ...process.env,
    ANDROID_HOME: sdk.sdkRoot,
    ANDROID_NDK_HOME: sdk.ndk,
    [`CC_${envTriple}`]: clang,
    [`CXX_${envTriple}`]: clangxx,
    [`AR_${envTriple}`]: ar,
    [`RANLIB_${envTriple}`]: ranlib,
    [`CARGO_TARGET_${envTriple.toUpperCase()}_LINKER`]: clang,
    [`BINDGEN_EXTRA_CLANG_ARGS_${envTriple}`]: bindgenArgs,
  };
  const libclangDir = findNdkLibclangDir(sdk.toolchain);
  if (!env.LIBCLANG_PATH && libclangDir) env.LIBCLANG_PATH = libclangDir;
  return env;
}

async function buildCdylib(sdk, profile) {
  const args = [
    'build',
    '--locked',
    '-p',
    'maka-android-shell',
    '--target',
    TRIPLE,
    '--message-format=json',
  ];
  if (profile === 'release') args.push('--release');

  const child = spawn('cargo', args, {
    cwd: root,
    env: ndkEnv(sdk),
    stdio: ['inherit', 'pipe', 'inherit'],
  });
  const done = new Promise((resolveRun, reject) => {
    child.once('error', reject);
    child.once('exit', (code, signal) => resolveRun({ code, signal }));
  });
  let cdylibPath = null;
  const [result] = await Promise.all([
    done,
    (async () => {
      for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
        if (!line.startsWith('{')) continue;
        const msg = JSON.parse(line);
        if (msg.reason === 'compiler-message' && msg.message.rendered) {
          process.stderr.write(msg.message.rendered);
        }
        if (
          msg.reason === 'compiler-artifact' &&
          msg.target?.kind?.includes('cdylib') &&
          msg.target?.name === 'nsh'
        ) {
          const so = msg.filenames?.find((f) => f.endsWith('.so'));
          if (so) cdylibPath = resolve(root, so);
        }
      }
    })(),
  ]);
  if (result.code !== 0) {
    throw new Error(`cargo build maka-android-shell failed with code ${result.code}`);
  }
  if (!cdylibPath || !existsSync(cdylibPath)) {
    throw new Error('Could not locate built libnsh.so from cargo output');
  }
  return cdylibPath;
}

function verifyAndStripSo(sdk, sourceSo, destSo, profile) {
  const nmOut = execFileSync(
    join(sdk.toolchain, 'bin/llvm-nm'),
    ['-D', '--defined-only', sourceSo],
    { encoding: 'utf8' },
  );
  for (const sym of [
    'JNI_OnLoad',
    'Java_com_longbridge_nsh_Native_create',
    'Java_com_longbridge_nsh_MakaHostBridge_nativeCreate',
  ]) {
    if (!nmOut.includes(sym)) {
      throw new Error(`Built libnsh.so is missing required JNI export: ${sym}`);
    }
  }
  const objdumpOut = execFileSync(join(sdk.toolchain, 'bin/llvm-objdump'), ['-p', sourceSo], {
    encoding: 'utf8',
  });
  verifyElfProgramHeaders(objdumpOut);
  execFileSync(
    join(sdk.toolchain, 'bin/llvm-strip'),
    [profile === 'release' ? '--strip-unneeded' : '--strip-debug', '-o', destSo, sourceSo],
    { stdio: 'inherit' },
  );
}

export function verifyElfProgramHeaders(objdumpOut) {
  if (!objdumpOut.includes('ANDROID_RELA') && !objdumpOut.includes('ANDROID_REL')) {
    throw new Error('libnsh.so is missing packed Android dynamic relocations');
  }
  const loadLines = objdumpOut.split(/\r?\n/).filter((line) => /^\s*LOAD\b/.test(line));
  if (loadLines.length === 0) {
    throw new Error('libnsh.so has no ELF LOAD program headers');
  }
  for (const line of loadLines) {
    const powMatch = line.match(/\balign\s+2\*\*(\d+)/);
    const hexMatch = line.match(/\balign\s+0x([0-9a-fA-F]+)/);
    const alignBytes = powMatch
      ? 2 ** Number.parseInt(powMatch[1], 10)
      : hexMatch
        ? Number.parseInt(hexMatch[1], 16)
        : 0;
    if (alignBytes < 16384) {
      throw new Error(
        `libnsh.so ELF LOAD segment is not 16 KB page aligned (align=${alignBytes}): ${line.trim()}`,
      );
    }
  }
}

function collectJavaFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) collectJavaFiles(full, out);
    else if (entry.isFile() && entry.name.endsWith('.java')) out.push(full);
  }
  return out;
}

function compileDex(sdk, workDir) {
  const classesDir = join(workDir, 'classes');
  const dexDir = join(workDir, 'dex');
  const sources = [
    ...collectJavaFiles(join(root, 'third-party/nsh/crates/nsh-platform-android/java')),
    ...collectJavaFiles(join(root, 'products/maka/android-shell/java')),
  ].sort();

  const javaTool = (name) =>
    process.env.JAVA_HOME ? join(process.env.JAVA_HOME, 'bin', name) : name;

  execFileSync(
    javaTool('javac'),
    [
      '--release',
      '11',
      '-encoding',
      'UTF-8',
      '-classpath',
      sdk.androidJar,
      '-d',
      classesDir,
      ...sources,
    ],
    { stdio: 'inherit' },
  );

  const classFiles = [];
  const walkClasses = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walkClasses(full);
      else if (entry.isFile() && entry.name.endsWith('.class')) classFiles.push(full);
    }
  };
  walkClasses(classesDir);

  execFileSync(
    join(sdk.buildTools, 'd8'),
    ['--min-api', String(MIN_SDK), '--lib', sdk.androidJar, '--output', dexDir, ...classFiles],
    { stdio: 'inherit' },
  );
  return join(dexDir, 'classes.dex');
}

export function validateVersionCode(raw) {
  const text = String(raw ?? '1').trim();
  if (!/^[1-9]\d*$/.test(text)) {
    throw new Error(`--version-code must be a positive integer (got ${raw})`);
  }
  const num = Number.parseInt(text, 10);
  if (!Number.isSafeInteger(num) || num > 2100000000) {
    throw new Error(`--version-code must be <= 2100000000 (got ${raw})`);
  }
  return text;
}

export function validateVersionName(raw) {
  const text = String(raw ?? '').trim();
  if (!text || /[<>&"'\r\n\t]/.test(text)) {
    throw new Error(`Invalid --version-name: ${raw}`);
  }
  return text;
}

export function androidManifestXml(debuggable, { versionCode = '1', versionName = '0.4.0' } = {}) {
  const safeCode = validateVersionCode(versionCode);
  const safeName = validateVersionName(versionName);
  const cleartext = debuggable ? '\n        android:usesCleartextTraffic="true"' : '';
  return `<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="${APPLICATION_ID}"
    android:versionCode="${safeCode}"
    android:versionName="${safeName}">
    <uses-sdk android:minSdkVersion="${MIN_SDK}" android:targetSdkVersion="${TARGET_SDK}" />
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
    <uses-permission android:name="android.permission.RECORD_AUDIO" />
    <queries>
        <intent>
            <action android:name="android.intent.action.PROCESS_TEXT" />
            <data android:mimeType="text/plain" />
        </intent>
        <intent>
            <action android:name="android.media.action.IMAGE_CAPTURE" />
        </intent>
        <intent>
            <action android:name="android.speech.RecognitionService" />
        </intent>
    </queries>
    <application
        android:label="Maka"
        android:icon="@mipmap/ic_launcher"
        android:allowBackup="false"
        android:extractNativeLibs="false"
        android:enableOnBackInvokedCallback="true"${cleartext}
        android:supportsRtl="true"
        android:theme="@style/MakaTheme">
        <provider
            android:name="com.longbridge.nsh.FilesProvider"
            android:authorities="${APPLICATION_ID}.files"
            android:exported="false"
            android:grantUriPermissions="true" />
        <activity
            android:name="${ACTIVITY_CLASS}"
            android:exported="true"
            android:launchMode="singleTop"
            android:windowSoftInputMode="adjustResize"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|uiMode|density|fontScale|fontWeightAdjustment|locale|layoutDirection">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="maka" />
            </intent-filter>
        </activity>
    </application>
</manifest>
`;
}

function themeXml(bgHex, dark) {
  const parent = dark
    ? 'android:Theme.DeviceDefault.NoActionBar'
    : 'android:Theme.DeviceDefault.Light.NoActionBar';
  return `<?xml version="1.0" encoding="utf-8"?>
<resources>
    <style name="MakaTheme" parent="${parent}">
        <item name="android:windowBackground">${bgHex}</item>
    </style>
</resources>
`;
}

function ensureDebugKeystore() {
  const ksDir = join(homedir(), '.android');
  const ksPath = join(ksDir, 'debug.keystore');
  if (existsSync(ksPath)) return ksPath;
  mkdirSync(ksDir, { recursive: true });
  const keytool = process.env.JAVA_HOME ? join(process.env.JAVA_HOME, 'bin/keytool') : 'keytool';
  execFileSync(
    keytool,
    [
      '-genkeypair',
      '-v',
      '-keystore',
      ksPath,
      '-storepass',
      'android',
      '-alias',
      'androiddebugkey',
      '-keypass',
      'android',
      '-keyalg',
      'RSA',
      '-keysize',
      '2048',
      '-validity',
      '10000',
      '-dname',
      'CN=Android Debug,O=Android,C=US',
    ],
    { stdio: 'inherit' },
  );
  return ksPath;
}

export function resolveSigning(
  profile,
  values,
  { env = process.env, ensureDebug = ensureDebugKeystore, fileExists = existsSync } = {},
) {
  const unsigned = Boolean(values.unsigned);
  const signApk = Boolean(values['sign-apk']);
  const keystore = values.keystore ?? env.ANDROID_KEYSTORE_PATH;
  const alias = values['key-alias'] ?? env.ANDROID_KEY_ALIAS;
  const ksPass = values['ks-pass'] ?? env.ANDROID_KEYSTORE_PASSWORD;
  const keyPass = values['key-pass'] ?? env.ANDROID_KEY_PASSWORD ?? ksPass;
  const hasExplicitCred = Boolean(
    values.keystore ||
      values['key-alias'] ||
      values['ks-pass'] ||
      values['key-pass'] ||
      env.ANDROID_KEYSTORE_PATH ||
      env.ANDROID_KEY_ALIAS ||
      env.ANDROID_KEYSTORE_PASSWORD ||
      env.ANDROID_KEY_PASSWORD,
  );

  if (unsigned) {
    if (signApk) {
      throw new Error('--unsigned cannot be combined with --sign-apk');
    }
    if (hasExplicitCred) {
      throw new Error('--unsigned cannot be combined with explicit signing credentials');
    }
    return null;
  }

  if (!signApk && profile !== 'release' && !hasExplicitCred) {
    return {
      keystore: ensureDebug(),
      alias: 'androiddebugkey',
      ksPass: 'android',
      keyPass: 'android',
      debug: true,
    };
  }

  if (!keystore || !alias || !ksPass || !keyPass) {
    throw new Error(
      'Release Android builds require explicit signing credentials (--keystore/--key-alias/--ks-pass/--key-pass or ANDROID_KEYSTORE_PATH/ANDROID_KEY_ALIAS/ANDROID_KEYSTORE_PASSWORD/ANDROID_KEY_PASSWORD); refusing to sign with debug.keystore',
    );
  }
  if (!fileExists(keystore)) {
    throw new Error(`Android signing keystore not found: ${keystore}`);
  }
  return { keystore, alias, ksPass, keyPass, debug: false };
}

function verifyAlignedAndSigned(buildTools, apkPath, { signed }) {
  execFileSync(join(buildTools, 'zipalign'), ['-c', '-P', '16', '4', apkPath], {
    stdio: 'inherit',
  });
  if (signed) {
    execFileSync(join(buildTools, 'apksigner'), ['verify', '--verbose', apkPath], {
      stdio: 'inherit',
    });
  }
}

function signAlignedApk(buildTools, alignedApk, outApk, signing) {
  execFileSync(
    join(buildTools, 'apksigner'),
    [
      'sign',
      '--ks',
      signing.keystore,
      '--ks-key-alias',
      signing.alias,
      '--ks-pass',
      'env:MAKA_ANDROID_KS_PASS',
      '--key-pass',
      'env:MAKA_ANDROID_KEY_PASS',
      '--out',
      outApk,
      alignedApk,
    ],
    {
      stdio: 'inherit',
      env: {
        ...process.env,
        MAKA_ANDROID_KS_PASS: signing.ksPass,
        MAKA_ANDROID_KEY_PASS: signing.keyPass,
      },
    },
  );
}

async function writeApkSha256(outApk) {
  const digest = createHash('sha256')
    .update(await readFile(outApk))
    .digest('hex');
  await writeFile(`${outApk}.sha256`, `${digest}  ${basename(outApk)}\n`);
  return digest;
}

async function assembleApk(
  sdk,
  workDir,
  dexPath,
  strippedSoPath,
  outApk,
  debuggable,
  signing,
  versionInfo,
) {
  const resDir = join(workDir, 'res');
  const compiledDir = join(workDir, 'compiled-res');
  await mkdir(join(resDir, 'mipmap-xxxhdpi'), { recursive: true });
  await mkdir(join(resDir, 'values'), { recursive: true });
  await mkdir(join(resDir, 'values-night'), { recursive: true });
  await mkdir(compiledDir, { recursive: true });

  await copyFile(join(root, 'assets/logo.png'), join(resDir, 'mipmap-xxxhdpi/ic_launcher.png'));
  await writeFile(join(resDir, 'values/styles.xml'), themeXml(canvas.light, false));
  await writeFile(join(resDir, 'values-night/styles.xml'), themeXml(canvas.dark, true));

  const manifestPath = join(workDir, 'AndroidManifest.xml');
  await writeFile(manifestPath, androidManifestXml(debuggable, versionInfo));

  const aapt2 = join(sdk.buildTools, 'aapt2');
  const flatZip = join(compiledDir, 'res.zip');
  execFileSync(aapt2, ['compile', '--dir', resDir, '-o', flatZip], { stdio: 'inherit' });

  const unalignedApk = join(workDir, 'unaligned.apk');
  const linkArgs = [
    'link',
    '-I',
    sdk.androidJar,
    '--manifest',
    manifestPath,
    '--min-sdk-version',
    String(MIN_SDK),
    '--target-sdk-version',
    String(TARGET_SDK),
    '-o',
    unalignedApk,
    flatZip,
  ];
  if (debuggable) linkArgs.push('--debug-mode');
  execFileSync(aapt2, linkArgs, { stdio: 'inherit' });

  // Append classes.dex (deflated), legal notices under assets/, and lib/arm64-v8a/libnsh.so (stored uncompressed for mmap).
  execFileSync(
    'python3',
    [
      '-c',
      `import sys, zipfile
apk, dex, so, abi, lic, notice, katex = sys.argv[1:]
with zipfile.ZipFile(apk, 'a') as zf:
    zf.write(dex, 'classes.dex', compress_type=zipfile.ZIP_DEFLATED)
    zf.write(lic, 'assets/LICENSE', compress_type=zipfile.ZIP_DEFLATED)
    zf.write(notice, 'assets/NOTICE', compress_type=zipfile.ZIP_DEFLATED)
    zf.write(katex, 'assets/katex.LICENSE.txt', compress_type=zipfile.ZIP_DEFLATED)
    zf.write(so, f'lib/{abi}/libnsh.so', compress_type=zipfile.ZIP_STORED)
`,
      unalignedApk,
      dexPath,
      strippedSoPath,
      ABI,
      join(root, 'LICENSE'),
      join(root, 'NOTICE'),
      join(root, 'third-party/nsh/crates/nsh-base/fonts/katex.LICENSE.txt'),
    ],
    { stdio: 'inherit' },
  );

  const alignedApk = join(workDir, 'aligned.apk');
  execFileSync(
    join(sdk.buildTools, 'zipalign'),
    ['-f', '-P', '16', '4', unalignedApk, alignedApk],
    { stdio: 'inherit' },
  );

  if (signing) {
    signAlignedApk(sdk.buildTools, alignedApk, outApk, signing);
    verifyAlignedAndSigned(sdk.buildTools, outApk, { signed: true });
  } else {
    await copyFile(alignedApk, outApk);
    verifyAlignedAndSigned(sdk.buildTools, outApk, { signed: false });
  }

  await writeApkSha256(outApk);
  return outApk;
}

async function signExistingApk(buildTools, workDir, inputApk, outApk, signing) {
  if (!existsSync(inputApk)) {
    throw new Error(`APK to sign not found: ${inputApk}`);
  }
  const strippedApk = join(workDir, 'stripped.apk');
  // Validate required entries (and uncompressed libnsh.so for 16 KB mmap) and strip any old META-INF signatures.
  execFileSync(
    'python3',
    [
      '-c',
      `import sys, zipfile
src, dst, abi = sys.argv[1:]
required = {
    'AndroidManifest.xml',
    'classes.dex',
    f'lib/{abi}/libnsh.so',
    'assets/LICENSE',
    'assets/NOTICE',
    'assets/katex.LICENSE.txt',
}
seen = set()
with zipfile.ZipFile(src, 'r') as zin, zipfile.ZipFile(dst, 'w') as zout:
    for info in zin.infolist():
        name = info.filename
        if name.startswith('META-INF/') and (
            name == 'META-INF/MANIFEST.MF'
            or name.endswith(('.SF', '.RSA', '.DSA', '.EC'))
        ):
            continue
        seen.add(name)
        if name == f'lib/{abi}/libnsh.so' and info.compress_type != zipfile.ZIP_STORED:
            raise SystemExit(f'{name} must be stored uncompressed (ZIP_STORED)')
        out_info = zipfile.ZipInfo(name, date_time=info.date_time)
        out_info.compress_type = info.compress_type
        out_info.external_attr = info.external_attr
        zout.writestr(out_info, zin.read(name))
missing = sorted(required - seen)
if missing:
    raise SystemExit(f'Input APK is missing required entries: {", ".join(missing)}')
`,
      inputApk,
      strippedApk,
      ABI,
    ],
    { stdio: 'inherit' },
  );

  const alignedApk = join(workDir, 'aligned.apk');
  execFileSync(join(buildTools, 'zipalign'), ['-f', '-P', '16', '4', strippedApk, alignedApk], {
    stdio: 'inherit',
  });
  signAlignedApk(buildTools, alignedApk, outApk, signing);
  verifyAlignedAndSigned(buildTools, outApk, { signed: true });
  await writeApkSha256(outApk);
  return outApk;
}

function runOnDevice(sdk, apkPath, { serial, reversePorts, pairUri }) {
  const adbArgs = serial ? ['-s', serial] : [];
  const adb = (args) => execFileSync(sdk.adb, [...adbArgs, ...args], { stdio: 'inherit' });
  for (const port of reversePorts) {
    adb(['reverse', `tcp:${port}`, `tcp:${port}`]);
  }
  adb(['install', '-r', apkPath]);
  const startArgs = ['shell', 'am', 'start', '-W', '-n', `${APPLICATION_ID}/${ACTIVITY_CLASS}`];
  if (pairUri) startArgs.push('--es', 'MAKA_PAIR_URI', pairUri);
  adb(startArgs);
}

export async function main(argv = process.argv.slice(2)) {
  const { values } = parseArgs({
    args: argv,
    options: {
      profile: { type: 'string', default: 'dev' },
      out: { type: 'string', default: join(root, 'dist/android') },
      'out-name': { type: 'string' },
      'version-name': { type: 'string' },
      'version-code': { type: 'string', default: '1' },
      unsigned: { type: 'boolean', default: false },
      'sign-apk': { type: 'string' },
      run: { type: 'boolean', default: false },
      serial: { type: 'string' },
      reverse: { type: 'string', multiple: true, default: [] },
      'pair-uri': { type: 'string' },
      keystore: { type: 'string' },
      'key-alias': { type: 'string' },
      'ks-pass': { type: 'string' },
      'key-pass': { type: 'string' },
    },
  });
  if (!['dev', 'release'].includes(values.profile)) {
    throw new Error(`--profile must be dev or release (got ${values.profile})`);
  }
  if (values['sign-apk'] && values.run) {
    throw new Error('--sign-apk cannot be combined with --run');
  }
  const signing = resolveSigning(values.profile, values);

  const outDir = resolve(values.out);
  await mkdir(outDir, { recursive: true });
  const workDir = await mkdtemp(join(tmpdir(), 'maka-android-pkg-'));

  try {
    if (values['sign-apk']) {
      const inputApk = resolve(values['sign-apk']);
      const outName = values['out-name'] ?? basename(inputApk);
      const outApk = join(outDir, outName);
      if (resolve(outApk) === inputApk) {
        throw new Error('--sign-apk output path must differ from input APK path');
      }
      const buildTools = findAndroidBuildTools();
      console.log(`[android] Signing existing APK ${inputApk} -> ${outApk}...`);
      await signExistingApk(buildTools, workDir, inputApk, outApk, signing);
      console.log(`[android] Done: ${outApk}`);
      return;
    }

    const pkgVersion = JSON.parse(await readFile(join(root, 'package.json'), 'utf8')).version;
    const versionInfo = {
      versionCode: validateVersionCode(values['version-code']),
      versionName: validateVersionName(values['version-name'] ?? pkgVersion),
    };

    const sdk = findAndroidSdk();
    await mkdir(join(workDir, 'classes'), { recursive: true });
    await mkdir(join(workDir, 'dex'), { recursive: true });

    console.log(`[android] Building libnsh.so (${TRIPLE}, ${values.profile})...`);
    const rawSo = await buildCdylib(sdk, values.profile);
    const strippedSo = join(workDir, 'libnsh.so');
    verifyAndStripSo(sdk, rawSo, strippedSo, values.profile);

    console.log('[android] Compiling Java runtime + MakaActivity to classes.dex...');
    const dexPath = compileDex(sdk, workDir);

    const outName = values['out-name'] ?? `Maka-android-${ABI}.apk`;
    const outApk = join(outDir, outName);
    console.log(
      `[android] Assembling ${signing ? '& signing ' : '(unsigned) '}APK -> ${outApk}...`,
    );
    await assembleApk(
      sdk,
      workDir,
      dexPath,
      strippedSo,
      outApk,
      values.profile !== 'release',
      signing,
      versionInfo,
    );
    console.log(`[android] Done: ${outApk}`);

    if (values.run) {
      if (!signing) {
        throw new Error('Cannot install an --unsigned APK on a device with --run');
      }
      runOnDevice(sdk, outApk, {
        serial: values.serial,
        reversePorts: values.reverse,
        pairUri: values['pair-uri'],
      });
    }
  } finally {
    await rm(workDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch((err) => {
    console.error(err?.stack || String(err));
    process.exit(1);
  });
}
