// Makes the link kit of the Linux release runner (#1644): the objects and
// static libraries its link reads, rustc's metadata taken out of each rlib,
// glibc's start files and `libc_nonshared.a`, and `link.rsp`, the `ld.lld`
// arguments with `${KIT}` for the kit's directory, so that `nsh package`
// links the runner again with `rust-lld -flavor gnu` alone, on a machine
// with no C toolchain or `-dev` packages (crates/nsh-cli/src/runner_link.rs).
//
//   cargo rustc --release -p nsh-linux-app --bin nsh-linux-app \
//     -- -C save-temps --print link-args=linkargs.txt
//   node link-kit.js linkargs.txt <kit-dir>
//
// `cc` must be the compiler rustc linked with: it prints the linker command
// it would run (`-###`). Shared libraries are named by their runtime file
// (`-l:libgtk-4.so.1`, the library's SONAME), which every machine that runs
// the app has, never by the `libgtk-4.so` link of a `-dev` package.
const fs = require('fs'), path = require('path'), { spawnSync } = require('child_process');
const [cmdFile, kit] = process.argv.slice(2);

// Shell words: rustc prints `NAME="value" ... "cc" "arg" ...`.
const words = line => {
  const out = [];
  let cur = null, quoted = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (quoted) {
      if (c === '\\' && i + 1 < line.length) cur += line[++i];
      else if (c === '"') quoted = false;
      else cur += c;
    } else if (c === '"') { quoted = true; cur = cur ?? ''; }
    else if (/\s/.test(c)) { if (cur !== null) out.push(cur); cur = null; }
    else cur = (cur ?? '') + c;
  }
  if (cur !== null) out.push(cur);
  return out;
};

const line = fs.readFileSync(cmdFile, 'utf8').split('\n').find(l => l.trim());
let cc = words(line);
while (cc.length && /^[A-Z_]+=/.test(cc[0])) cc.shift();
const [compiler, ...ccArgs] = cc;
fs.rmSync(kit, { recursive: true, force: true });
const lib = path.join(kit, 'lib');
fs.mkdirSync(lib, { recursive: true });
const hash = spawnSync(compiler, ['-###', ...ccArgs], { encoding: 'utf8', maxBuffer: 1 << 28 });
const ldLine = hash.stderr.split('\n').find(l => /(collect2|ld(\.\w+)?)"? /.test(l) && l.includes('-dynamic-linker'));
if (!ldLine) { console.error(hash.stderr); process.exit(1); }
const args = words(ldLine).slice(1);

const names = new Set();
let size = 0;
const take = src => {
  let name = path.basename(src).replace(/\.rlib$/, '.a');
  for (let n = 1; names.has(name); n++) name = name.replace(/^(.*?)(-\d+)?(\.[^.]+)$/, `$1-${n}$3`);
  names.add(name);
  const out = path.join(lib, name);
  fs.copyFileSync(src, out);
  if (src.endsWith('.rlib')) {
    const list = spawnSync('ar', ['t', out], { encoding: 'utf8' });
    if (list.status) { console.error(src, list.stderr); process.exit(1); }
    if (list.stdout.split(/\r?\n/).includes('lib.rmeta')) {
      const r = spawnSync('ar', ['d', out, 'lib.rmeta'], { encoding: 'utf8' });
      if (r.status) { console.error(src, r.stderr); process.exit(1); }
    }
  }
  size += fs.statSync(out).size;
  return '${KIT}/lib/' + name;
};
const isElf = file => {
  const b = Buffer.alloc(4);
  const fd = fs.openSync(file, 'r');
  fs.readSync(fd, b, 0, 4, 0);
  fs.closeSync(fd);
  return b.toString('latin1') === '\x7fELF';
};
const soname = file => {
  const r = spawnSync('readelf', ['-d', file], { encoding: 'utf8' });
  const m = /\(SONAME\)\s+Library soname: \[(.+)\]/.exec(r.stdout);
  return m ? m[1] : path.basename(fs.realpathSync(file));
};
// A shared library by its runtime file; a linker script (`libc.so`) by the
// files it names, the static ones in the kit.
const shared = file => {
  if (isElf(file)) return [`-l:${soname(file)}`];
  const script = fs.readFileSync(file, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  return [...script.matchAll(/[^\s()]+\.(so(\.\d+)*|a)\b/g)].map(m => m[0])
    .flatMap(f => f.endsWith('.a') ? [take(f)] : [`-l:${path.basename(f)}`]);
};

const dirs = [];
const out = [];
let dynamic = true;
for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === '-o' || a === '-plugin') { i++; continue; }
  if (a.startsWith('-plugin-opt') || a.startsWith('--sysroot') || a.startsWith('-fuse-ld')) continue;
  if (a.startsWith('-L')) { dirs.push(a.slice(2)); continue; }
  if (a === '-Bstatic' || a === '-Bdynamic') dynamic = a === '-Bdynamic';
  if (a.startsWith('-l')) {
    const name = a.slice(2);
    const want = name.startsWith(':') ? [name.slice(1)]
      : dynamic ? [`lib${name}.so`, `lib${name}.a`] : [`lib${name}.a`];
    const found = want.flatMap(w => dirs.map(d => path.join(d, w))).find(f => fs.existsSync(f));
    if (!found) { console.error('not found:', a); process.exit(1); }
    out.push(...(/\.a$/.test(found) ? [take(found)] : shared(found)));
    continue;
  }
  if (!a.startsWith('-') && /\.(o|a|rlib)$/.test(a) && fs.existsSync(a)) { out.push(take(a)); continue; }
  out.push(a);
}
// The runner shipped is stripped; so is the one linked again.
out.push('--strip-all');
fs.writeFileSync(path.join(kit, 'link.rsp'), out.map(a => `"${a.replace(/"/g, '\\"')}"`).join('\n') + '\n');
console.log(`${names.size} files, ${(size / 1048576).toFixed(1)} MB in ${kit}`);
