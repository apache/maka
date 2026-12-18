// Makes the link kit of the macOS release runner (#1644): the objects and
// libraries its link reads, rustc's metadata taken out of each rlib;
// `sdk/`, stubs (`.tbd`) of the system libraries the runner imports, with
// only the symbols it imports and no Apple SDK files; and `link.rsp`, the
// `ld64` arguments with `${KIT}` for the kit's directory, so that `nsh
// package` links the runner again with `rust-lld -flavor darwin` alone,
// without Xcode (crates/nsh-cli/src/runner_link.rs).
//
//   cargo rustc --release -p nsh-macos-app --bin nsh-macos-app \
//     -- -C save-temps --print link-args=linkargs.txt
//   node link-kit.js linkargs.txt <runner> <kit-dir>
//
// The LLVM tools (`llvm-ar`, `llvm-nm`, `llvm-objdump`) are the Rust
// toolchain's (`rustup component add llvm-tools`), or those in LLVM_BIN.
const fs = require('fs'), path = require('path'), { execFileSync } = require('child_process');
const [cmdFile, runner, kit] = process.argv.slice(2);
if (!kit) { console.error('usage: node link-kit.js <linkargs.txt> <runner> <kit-dir>'); process.exit(2); }

const llvmBin = process.env.LLVM_BIN || (() => {
  const sysroot = execFileSync('rustc', ['--print', 'sysroot'], { encoding: 'utf8' }).trim();
  const host = /host: (\S+)/.exec(execFileSync('rustc', ['-vV'], { encoding: 'utf8' }))[1];
  return path.join(sysroot, 'lib/rustlib', host, 'bin');
})();
const llvm = (tool, args) => execFileSync(path.join(llvmBin, tool), args, { encoding: 'utf8', maxBuffer: 1 << 28 });

// The `cc` command rustc ran, one quoted argument at a time.
const quoted = line => [...line.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(m => m[1].replace(/\\"/g, '"').replace(/\\\\/g, '\\'));
const all = quoted(fs.readFileSync(cmdFile, 'utf8'));
const cc = all.findIndex(a => a === 'cc' || a.endsWith('/cc') || a.endsWith('/clang'));
if (cc < 0) { console.error('no cc command in', cmdFile); process.exit(1); }
const ccArgs = all.slice(cc + 1);

// The deployment target and SDK version the runner was linked with: the
// app's runner is linked the same, so the system treats it alike.
const build = llvm('llvm-objdump', ['--macho', '--private-headers', runner]);
const minos = /\bminos (\S+)/.exec(build), sdkVersion = /\bsdk (\S+)/.exec(build);
if (!minos || !sdkVersion) { console.error('no LC_BUILD_VERSION in', runner); process.exit(1); }

fs.rmSync(kit, { recursive: true, force: true });
const lib = path.join(kit, 'lib');
fs.mkdirSync(lib, { recursive: true });
const names = new Set();
let size = 0;
const take = src => {
  let name = path.basename(src).replace(/\.rlib$/, '.a');
  for (let n = 1; names.has(name); n++) name = name.replace(/^(.*?)(-\d+)?(\.[^.]+)$/, `$1-${n}$3`);
  names.add(name);
  const out = path.join(lib, name);
  fs.copyFileSync(src, out);
  if (src.endsWith('.rlib')) {
    // Fails when the rlib has no metadata member: nothing to take out.
    try { llvm('llvm-ar', ['d', out, 'lib.rmeta']); } catch (_) { }
  }
  size += fs.statSync(out).size;
  return '${KIT}/lib/' + name;
};

// The driver's arguments as ld64's: what `cc` passes on to `ld`, and what
// it adds itself (the platform, the SDK, libSystem).
const ld = ['-arch', 'arm64', '-platform_version', 'macos', minos[1], sdkVersion[1],
  '-syslibroot', '${KIT}/sdk', '-lSystem', '-S', '-x'];
const dirs = [];
for (let i = 0; i < ccArgs.length; i++) {
  const a = ccArgs[i];
  if (a === '-o' || a === '-arch' || a === '-isysroot' || a === '-target') { i++; continue; }
  if (/^-m(macosx|macos)-version-min=/.test(a) || a === '-nodefaultlibs' || a.startsWith('-fuse-ld')) continue;
  if (a === '-L') { dirs.push(ccArgs[++i]); continue; }
  if (a.startsWith('-L')) { dirs.push(a.slice(2)); continue; }
  if (a.startsWith('-Wl,')) {
    const flags = a.slice(4).split(',');
    // A file an `ld` flag names (an exported symbols list): the kit's copy.
    for (let j = 0; j < flags.length; j++) {
      if (flags[j].startsWith('/') && fs.existsSync(flags[j])) {
        const copy = path.join(kit, path.basename(flags[j]));
        fs.copyFileSync(flags[j], copy);
        flags[j] = '${KIT}/' + path.basename(flags[j]);
      }
    }
    ld.push(...flags);
    continue;
  }
  if (a === '-framework') { ld.push(a, ccArgs[++i]); continue; }
  if (a.startsWith('-l')) {
    // A static library found through -L: the kit has its own copy. The
    // others are the system's, which the stubs stand for.
    const found = dirs.map(d => path.join(d, `lib${a.slice(2)}.a`)).find(f => fs.existsSync(f));
    ld.push(found ? take(found) : a);
    continue;
  }
  if (/\.(o|a|rlib)$/.test(a) && !a.startsWith('-') && fs.existsSync(a)) { ld.push(take(a)); continue; }
  if (a.startsWith('-')) { console.error('an option the kit does not know:', a); process.exit(1); }
  ld.push(a);
}
fs.writeFileSync(path.join(kit, 'link.rsp'), ld.map(a => `"${a.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`).join('\n') + '\n');

// The stubs: each system library the runner loads, with the symbols it
// imports from it, as rust-lld's `-syslibroot`. Apple's SDK is not
// redistributable; these name only what the runner imports.
const sdk = path.join(kit, 'sdk');
const used = llvm('llvm-objdump', ['--macho', '--dylibs-used', runner]).split('\n').slice(1)
  .map(l => /^\s*(\S.*?) \(compatibility version ([\d.]+), current version ([\d.]+)\)/.exec(l)).filter(Boolean);
const dylibs = used.map(m => m[1]);
// The versions the runner records, which the app's runner records too.
const versions = new Map(used.map(m => [m[1], `current-version: ${m[3]}\ncompatibility-version: ${m[2]}\n`]));
// The name `nm -m` gives a library ("from AppKit", "from libSystem").
const short = n => {
  const fw = /\/([^/]+)\.framework\//.exec(n);
  if (fw) return fw[1];
  return path.basename(n).replace(/\.dylib$/, '').replace(/\.[A-Z0-9]+$/, '').replace(/\.\d+(\.\d+)*$/, '');
};
const syms = new Map(dylibs.map(d => [short(d), new Set()]));
for (const l of llvm('llvm-nm', ['-m', '-u', runner]).split('\n')) {
  const m = /\(undefined\)(?: weak)? external (\S+) \(from ([^)]+)\)/.exec(l);
  if (!m) continue;
  if (!syms.has(m[2])) { console.error('a symbol from a library the runner does not load:', m[1], m[2]); process.exit(1); }
  syms.get(m[2]).add(m[1]);
}
// Re-exports the link names only through their parent library.
const REEXPORTS = { Carbon: ['CoreServices'] };
let symbols = 0;
for (const d of dylibs) {
  const s = [...syms.get(short(d))].sort();
  symbols += s.length;
  const fw = /^(.*\/([^/]+)\.framework)\//.exec(d);
  const re = (REEXPORTS[short(d)] || []).map(c => dylibs.find(x => short(x) === c)).filter(Boolean);
  const file = fw ? path.join(sdk, fw[1], fw[2] + '.tbd')
    : path.join(sdk, path.dirname(d), path.basename(d).replace(/(\.[A-Z])?(\.\d+)*\.dylib$/, '') + '.tbd');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const list = s.map(x => `'${x}'`).join(', ');
  fs.writeFileSync(file, `--- !tapi-tbd\ntbd-version: 4\ntargets: [ arm64-macos ]\ninstall-name: '${d}'\n${versions.get(d)}` +
    (re.length ? `reexported-libraries:\n  - targets: [ arm64-macos ]\n    libraries: [ ${re.map(x => `'${x}'`).join(', ')} ]\n` : '') +
    (s.length ? `exports:\n  - targets: [ arm64-macos ]\n    symbols: [ ${list} ]\n` : '') + '...\n');
  // At its install name too: where the linker looks for a re-exported one.
  if (d.startsWith('/System/')) {
    const at = path.join(sdk, d + '.tbd');
    fs.mkdirSync(path.dirname(at), { recursive: true });
    fs.copyFileSync(file, at);
  }
}
// -lc and -lm name libSystem, as in the SDK.
for (const l of ['libc', 'libm']) fs.copyFileSync(path.join(sdk, 'usr/lib/libSystem.tbd'), path.join(sdk, `usr/lib/${l}.tbd`));
console.log(`${names.size} files, ${(size / 1048576).toFixed(1)} MB; stubs of ${dylibs.length} libraries, ${symbols} symbols; in ${kit}`);
