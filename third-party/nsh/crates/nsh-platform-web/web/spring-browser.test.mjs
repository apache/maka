import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

const chromium = [process.env.CHROME, 'chromium', 'chromium-browser', 'google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'].filter(Boolean).find((name) => {
  try { execFileSync(name, ['--version'], { stdio: 'ignore' }); return true; } catch { return false; }
});

/** Runs `script` in a page with a `Player` and returns the film it made. */
async function film(script) {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-spring-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:800px; height:600px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const p = new Player(document.querySelector('#app'), { history: false });
      p.size = [800, 600];
      p.root._id = 1;
      p.views.set(1, p.root);
      p.wasm = new Proxy({}, { get: () => () => -1 });
      p.call = (f) => f(p.wasm);
      p.reduceMotion = () => false;
      // Spring::new(280.0): critically damped, 411.5 ms long.
      const [zeta, omega, ms] = [1, 0.02244, 411.5];
      const samples = Array.from({ length: 49 }, (_, i) => {
        const w = omega * ms * i / 48;
        return i === 48 ? 1 : +(1 - (1 + w) * Math.exp(-w)).toFixed(3);
      });
      const easing = 'linear(' + samples + ')';
      const spring = { duration: ms, delay: 0, easing, property: 'opacity', spring: [zeta, omega] };
      const css = (rest) => rest + 'transition-property:background-color,outline-color,color,opacity,transform;/*spring ' +
        [zeta, omega, ms, 0].join(' ') + '*/transition-duration:' + ms + 'ms;transition-delay:0ms;transition-timing-function:' + easing + ';';
      /** What \`show\` reads on each of \`n\` frames, the first \`first\` frames after the running animations' start. */
      const run = (n, show, frames, first = 0) => {
        for (let i = 0; i < n; i++) {
          const ms = (first + i) * 1000 / 60;
          for (const a of document.getAnimations()) {
            a.pause();
            a.currentTime = ms;
          }
          frames.push(+show().toFixed(3));
        }
      };
      /** The frames until an interruption, and those after it, which goes on from the last of them. */
      const interrupted = (show, there, back) => {
        const frames = [];
        there();
        run(6, show, frames);
        back();
        for (const a of document.getAnimations()) {
          if (!(Math.abs(a.startTime - document.timeline.currentTime) < 0.01)) throw Error('it does not start at the last frame: ' + a.startTime);
        }
        run(40, show, frames, 1);
        return frames;
      };
      try {
        const result = (() => { ${script} })();
        document.body.dataset.result = JSON.stringify(result);
      } catch (e) { document.body.dataset.result = 'failed: ' + (e?.stack || e); }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    const result = html.match(/data-result="([^"]*)"/)?.[1].replaceAll('&quot;', '"') ?? 'no result';
    assert.match(result, /^\[/);
    return JSON.parse(result);
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
}

/** Sent back after frame `at`, it slows down and turns: it neither stops dead, nor jumps, and ends on `end`. */
function turns(frames, at, end, what) {
  const speed = (i) => frames[i] - frames[i - 1];
  const before = speed(at);
  const seen = JSON.stringify(frames.slice(at - 3, at + 20));
  assert.ok(before !== 0, `${what}: not moving when sent back: ${seen}`);
  assert.ok(speed(at + 1) / before > 0.15, `${what}: stops dead: ${seen}`);
  assert.ok(speed(at + 1) / before < 1.05, `${what}: jumps: ${seen}`);
  for (let i = at + 2; i < frames.length; i++) {
    const change = Math.abs(speed(i) - speed(i - 1));
    assert.ok(change < Math.abs(before) * 0.8, `${what}: its speed jumps on frame ${i}: ${seen}`);
  }
  assert.ok(Math.abs(frames.at(-1) - end) < 0.01, `${what}: ends at ${frames.at(-1)}`);
}

const FRAME = `
  p.apply([['c', 2, 'view'], ['i', 1, 2, null], ['f', 2, 0, 0, 100, 50]]);
  const el = p.view(2);
  const move = (x, y, w, t = spring) => p.apply([['la', null, t, null], ['f', 2, x, y, w, 50], ['la', null, null, null]]);`;

test('a frame sent back on its way keeps the speed of each of its numbers', { skip: !chromium }, async () => {
  for (const [read, end] of [['left', 0], ['width', 100]]) {
    const frames = await film(`${FRAME}
      return interrupted(() => el.getBoundingClientRect().${read}, () => move(300, 0, 200), () => move(0, 0, 100));`);
    turns(frames, 5, end, read);
  }
});

test('a frame sent back the way it came takes one curve, one sent elsewhere the speed of each number', { skip: !chromium }, async () => {
  const keyframes = await film(`${FRAME}
    const counts = [];
    const sent = (x, y, w) => () => {
      move(x, y, w);
      counts.push(el.getAnimations()[0].effect.getKeyframes().length);
    };
    interrupted(() => 0, () => move(300, 40, 200), sent(0, 0, 100));
    p.apply([['f', 2, 0, 0, 100, 50]]);
    interrupted(() => 0, () => move(300, 40, 200), sent(300, 0, 100));
    return counts;`);
  assert.equal(keyframes[0], 2);
  assert.ok(keyframes[1] > 40, `${keyframes[1]}`);
});

test('a frame that keeps its place moves on as it was when another number changes', { skip: !chromium }, async () => {
  const [once, again] = await film(`${FRAME}
    const x = () => el.getBoundingClientRect().left;
    const again = interrupted(x, () => move(300, 0, 100), () => move(300, 40, 100));
    p.apply([['f', 2, 0, 0, 100, 50]]);
    const once = [];
    move(300, 0, 100);
    run(46, x, once);
    return [once, again];`);
  for (const [i, x] of once.entries()) assert.ok(Math.abs(x - again[i]) < 0.5, `frame ${i}: ${x} and ${again[i]}`);
});

test('a view that takes the place of one on its way goes on from where it shows', { skip: !chromium }, async () => {
  // Views 2 and 5, in cells 400 apart, and what is at the right edge of each: 5 takes the place of 2 as that goes from
  // 0 to 300 and from 100 to 200 wide.
  const frames = (read) => film(`
    p.apply([['c', 3, 'view'], ['i', 1, 3, null], ['f', 3, 0, 0, 400, 600], ['c', 4, 'view'], ['i', 1, 4, null],
      ['f', 4, 400, 0, 400, 600], ['c', 2, 'view'], ['i', 3, 2, null], ['f', 2, 0, 0, 100, 50]]);
    let el = p.view(2);
    const at = () => { const r = el.getBoundingClientRect(); return ${read}; };
    return interrupted(at, () => p.apply([['la', null, spring, null], ['f', 2, 300, 0, 200, 50], ['la', null, null, null]]),
      () => {
        p.apply([['ff', 5, 2, 0, 1, 1, 1, 1], ['ff', 6, 2, 1, 1, 0, 0, 0], ['r', 2], ['d', 2],
          ['c', 5, 'view'], ['i', 4, 5, null], ['c', 6, 'view'], ['i', 5, 6, null],
          ['la', null, null, null], ['f', 5, -100, 0, 200, 50], ['f', 6, 180, 0, 20, 20],
          ['la', null, spring, null], ['f', 5, -400, 0, 100, 50], ['f', 6, 80, 0, 20, 20], ['la', null, null, null]]);
        el = p.view(5);
      });`);
  turns(await frames('r.left'), 5, 0, 'left');
  turns(await frames('r.width'), 5, 100, 'width');
  // Its content stays at its right edge.
  const gaps = await frames('p.view(6) ? r.right - p.view(6).getBoundingClientRect().right : 0');
  for (const [i, gap] of gaps.entries()) assert.ok(Math.abs(gap) < 0.01, `frame ${i}: ${gap}`);
});

test('a curve, and a spring with a delay, start from rest', { skip: !chromium }, async () => {
  for (const t of ["{ ...spring, spring: null, easing: 'linear' }", '{ ...spring, delay: 50 }']) {
    const [sent, first] = await film(`${FRAME}
      const x = () => el.getBoundingClientRect().left;
      const frames = [];
      move(300, 0, 100);
      run(6, x, frames);
      move(0, 0, 100, ${t});
      run(1, x, frames);
      return frames.slice(-2);`);
    assert.ok(Math.abs(sent - first) < 0.01, `${t}: ${sent}, then ${first}`);
  }
});

for (const [what, a, b, read, end] of [
  ['transform', ['', 'translateX(0px)'], ['', 'translateX(300px)'], 'el.getBoundingClientRect().left', 0],
  ['opacity', ['opacity:1;', ''], ['opacity:0;', ''], '+getComputedStyle(el).opacity * 100', 100],
  ['fill from nothing', ['background-color:transparent;', ''], ['background-color:rgb(255,255,255);', ''],
    '+(getComputedStyle(el).backgroundColor.match(/[\\d.]+/g)[3] ?? 1) * 100', 0],
  ['turn from nothing', ['', ''], ['', 'rotate(170deg)'],
    '(() => { const m = new DOMMatrix(getComputedStyle(el).transform); return Math.atan2(m.b, m.a) * 180 / Math.PI; })()', 0],
  ['background', ['background-color:rgb(0,0,0);', ''], ['background-color:rgb(250,250,250);', ''],
    '+getComputedStyle(el).backgroundColor.match(/[\\d.]+/)[0]', 0],
]) {
  test(`a style transition of the ${what} sent back on its way keeps its speed`, { skip: !chromium }, async () => {
    const frames = await film(`
      p.apply([['c', 2, 'view'], ['i', 1, 2, null], ['f', 2, 0, 0, 100, 50],
        ['css', 'ca', css('${a[0]}')], ['css', 'cb', css('${b[0]}')], ['s', 2, 'ca', null, null, '${a[1]}']]);
      const el = p.view(2);
      void getComputedStyle(el).opacity;
      return interrupted(() => ${read}, () => p.apply([['s', 2, 'cb', null, null, '${b[1]}']]),
        () => p.apply([['s', 2, 'ca', null, null, '${a[1]}']]));`);
    turns(frames, 5, end, what);
  });
}

test('a style transition sent there, back and there again moves as a frame does', { skip: !chromium }, async () => {
  const [frame, style] = await film(`${FRAME}
    p.apply([['c', 3, 'view'], ['i', 1, 3, null], ['f', 3, 0, 100, 100, 50],
      ['css', 'ca', css('')], ['css', 'cb', css('')], ['s', 3, 'ca', null, null, '']]);
    void getComputedStyle(p.view(3)).opacity;
    const go = (x, name, transform) => { move(x, 0, 100); p.apply([['s', 3, name, null, null, transform]]); };
    const frames = [[], []];
    const both = (n, first) => {
      const styles = [];
      run(n, () => { styles.push(p.view(3).getBoundingClientRect().left); return el.getBoundingClientRect().left; }, frames[0], first);
      frames[1].push(...styles);
    };
    go(300, 'cb', 'translateX(300px)');
    both(6, 0);
    go(0, 'ca', '');
    both(5, 1);
    go(300, 'cb', 'translateX(300px)');
    both(40, 1);
    return frames;`);
  for (const [i, x] of frame.entries()) assert.ok(Math.abs(x - style[i]) < 1, `frame ${i}: ${x} and ${style[i]}`);
});

test('sent back twice before a frame it keeps its speed', { skip: !chromium }, async () => {
  const frames = await film(`${FRAME}
    p.apply([['css', 'ca', css('')], ['css', 'cb', css('')], ['s', 2, 'ca', null, null, 'translateY(0px)']]);
    void getComputedStyle(el).opacity;
    const go = (x, name, y) => { move(x, 0, 100); p.apply([['s', 2, name, null, null, 'translateY(' + y + 'px)']]); };
    const both = () => el.getBoundingClientRect().left + el.getBoundingClientRect().top;
    return interrupted(both, () => go(300, 'cb', 300), () => { go(200, 'ca', 200); go(0, 'cb', 0); });`);
  turns(frames, 5, 0, 'twice');
});

test('a text that comes with a spring transition shows its color at once', { skip: !chromium }, async () => {
  const [shown] = await film(`
    p.root.style.color = 'rgb(0, 0, 0)';
    p.apply([['c', 2, 'text'], ['i', 1, 2, null], ['f', 2, 0, 0, 100, 50], ['css', 'ca', css('')], ['s', 2, 'ca', null, null, null],
      ['t', 2, 0, 0, null, null, [], [], null, null, 'rgb(255, 255, 255)', [], [], null, null]]);
    return [getComputedStyle(p.view(2)).color + document.getAnimations().length];`);
  assert.equal(shown, 'rgb(255, 255, 255)0');
});
