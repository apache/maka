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
import { join, resolve } from 'node:path';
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

function newestDir(dir) {
  if (!existsSync(dir)) return null;
  const entries = readdirSync(dir)
    .map((name) => join(dir, name))
    .filter((p) => statSync(p).isDirectory());
  if (!entries.length) return null;
  entries.sort((a, b) => {
    const ka = a
      .split('/')
      .pop()
      .split(/[.-]/)
      .map((n) => Number.parseInt(n, 10) || 0);
    const kb = b
      .split('/')
      .pop()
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

function findAndroidSdk() {
  const candidates = [
    process.env.ANDROID_HOME,
    process.env.ANDROID_SDK_ROOT,
    process.platform === 'darwin'
      ? join(homedir(), 'Library/Android/sdk')
      : join(homedir(), 'Android/Sdk'),
  ].filter(Boolean);
  const sdkRoot = candidates.find((p) => existsSync(p));
  if (!sdkRoot) throw new Error('Android SDK not found; set ANDROID_HOME');

  const exactJar = join(sdkRoot, 'platforms', `android-${COMPILE_SDK}`, 'android.jar');
  let androidJar = existsSync(exactJar) ? exactJar : null;
  if (!androidJar) {
    const platformsDir = join(sdkRoot, 'platforms');
    const best = newestDir(platformsDir);
    if (best && existsSync(join(best, 'android.jar'))) androidJar = join(best, 'android.jar');
  }
  if (!androidJar) throw new Error(`android.jar not found under ${join(sdkRoot, 'platforms')}`);

  const buildTools = newestDir(join(sdkRoot, 'build-tools'));
  if (!buildTools) throw new Error('Android SDK build-tools not found');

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
  for (const sub of ['bin', 'lib']) {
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
  if (libclangDir) env.LIBCLANG_PATH = libclangDir;
  return env;
}

async function buildCdylib(sdk, profile) {
  const args = ['build', '-p', 'maka-android-shell', '--target', TRIPLE, '--message-format=json'];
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
  if (!objdumpOut.includes('ANDROID_RELA') && !objdumpOut.includes('ANDROID_REL')) {
    throw new Error('libnsh.so is missing packed Android dynamic relocations');
  }
  execFileSync(
    join(sdk.toolchain, 'bin/llvm-strip'),
    [profile === 'release' ? '--strip-unneeded' : '--strip-debug', '-o', destSo, sourceSo],
    { stdio: 'inherit' },
  );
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

function androidManifestXml(debuggable) {
  const cleartext = debuggable ? '\n        android:usesCleartextTraffic="true"' : '';
  return `<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="${APPLICATION_ID}"
    android:versionCode="1"
    android:versionName="0.4.0">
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

function resolveSigning(profile, values) {
  if (profile !== 'release') {
    return {
      keystore: ensureDebugKeystore(),
      alias: 'androiddebugkey',
      ksPass: 'android',
      keyPass: 'android',
    };
  }
  const keystore = values.keystore ?? process.env.ANDROID_KEYSTORE_PATH;
  const alias = values['key-alias'] ?? process.env.ANDROID_KEY_ALIAS;
  const ksPass = values['ks-pass'] ?? process.env.ANDROID_KEYSTORE_PASSWORD;
  const keyPass = values['key-pass'] ?? process.env.ANDROID_KEY_PASSWORD ?? ksPass;
  if (!keystore || !alias || !ksPass || !keyPass) {
    throw new Error(
      'Release Android builds require explicit signing credentials (--keystore/--key-alias/--ks-pass/--key-pass or ANDROID_KEYSTORE_PATH/ANDROID_KEY_ALIAS/ANDROID_KEYSTORE_PASSWORD/ANDROID_KEY_PASSWORD); refusing to sign with debug.keystore',
    );
  }
  if (!existsSync(keystore)) {
    throw new Error(`Android signing keystore not found: ${keystore}`);
  }
  return { keystore, alias, ksPass, keyPass };
}

async function assembleApk(sdk, workDir, dexPath, strippedSoPath, outApk, debuggable, signing) {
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
  await writeFile(manifestPath, androidManifestXml(debuggable));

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

  execFileSync(
    join(sdk.buildTools, 'apksigner'),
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

  const digest = createHash('sha256')
    .update(await readFile(outApk))
    .digest('hex');
  await writeFile(`${outApk}.sha256`, `${digest}  ${outApk.split('/').pop()}\n`);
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
  const signing = resolveSigning(values.profile, values);

  const sdk = findAndroidSdk();
  const outDir = resolve(values.out);
  await mkdir(outDir, { recursive: true });
  const workDir = await mkdtemp(join(tmpdir(), 'maka-android-pkg-'));
  await mkdir(join(workDir, 'classes'), { recursive: true });
  await mkdir(join(workDir, 'dex'), { recursive: true });

  try {
    console.log(`[android] Building libnsh.so (${TRIPLE}, ${values.profile})...`);
    const rawSo = await buildCdylib(sdk, values.profile);
    const strippedSo = join(workDir, 'libnsh.so');
    verifyAndStripSo(sdk, rawSo, strippedSo, values.profile);

    console.log('[android] Compiling Java runtime + MakaActivity to classes.dex...');
    const dexPath = compileDex(sdk, workDir);

    const outApk = join(outDir, `Maka-android-${ABI}.apk`);
    console.log(`[android] Assembling & signing APK -> ${outApk}...`);
    await assembleApk(
      sdk,
      workDir,
      dexPath,
      strippedSo,
      outApk,
      values.profile !== 'release',
      signing,
    );
    console.log(`[android] Done: ${outApk}`);

    if (values.run) {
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
