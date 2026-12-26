import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

const chromium = [process.env.CHROME, 'chromium', 'chromium-browser', 'google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'].filter(Boolean).find((name) => {
  try { execFileSync(name, ['--version'], { stdio: 'ignore' }); return true; } catch { return false; }
});

// Runs the page at `url` in real time (fades run) until it has a result; presses Tab when it asks for it.
async function runPage(url, profile) {
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu', '--no-first-run',
    '--no-default-browser-check', '--remote-debugging-pipe', '--window-size=640,480', '--user-data-dir=' + profile, url],
  { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
  const exit = new Promise((resolve) => proc.once('exit', resolve));
  const pending = new Map();
  let nextId = 1, buf = Buffer.alloc(0);
  exit.then(() => { for (const { reject } of pending.values()) reject(Error('chrome exited')); });
  proc.stdio[4].on('data', (chunk) => {
    buf = Buffer.concat([buf, chunk]);
    for (let i; (i = buf.indexOf(0)) >= 0; buf = buf.subarray(i + 1)) {
      const message = JSON.parse(buf.subarray(0, i).toString('utf8'));
      // A crashed page answers nothing more.
      if (message.method === 'Inspector.targetCrashed') for (const { reject } of pending.values()) reject(Error('the page crashed'));
      const call = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) call?.reject(Error(message.error.message));
      else call?.resolve(message.result);
    }
  });
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    pending.set(nextId, { resolve, reject });
    proc.stdio[3].write(JSON.stringify({ id: nextId++, method, params, sessionId }) + '\0');
  });
  try {
    const deadline = Date.now() + 15000;
    let session;
    while (Date.now() < deadline) {
      if (!session) {
        const page = (await send('Target.getTargets')).targetInfos.find((t) => t.type === 'page' && t.url.startsWith('file://'));
        if (page) {
          session = (await send('Target.attachToTarget', { targetId: page.targetId, flatten: true })).sessionId;
          await send('Inspector.enable', {}, session);
        }
      } else {
        const expression = '[document.body?.dataset.result ?? "", document.body?.dataset.press ?? ""].join("|")';
        const [result, press] = (await send('Runtime.evaluate', { expression }, session)).result.value.split('|');
        if (result) return result;
        if (press) {
          const key = { key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 };
          await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...key }, session);
          await send('Input.dispatchKeyEvent', { type: 'keyUp', ...key }, session);
          await send('Runtime.evaluate', { expression: 'delete document.body.dataset.press' }, session);
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    throw Error('timed out');
  } finally {
    proc.kill();
    await exit;
  }
}

// Two screens stacked in place, the second at opacity 0 with no pointer events, asleep: view 2 is shown, view 3 is
// hidden and holds the views a case adds.
async function run(body) {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-sleep-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      const drawn = async () => { for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame); };
      const tab = async () => { document.body.dataset.press = 'Tab'; while (document.body.dataset.press) await wait(10); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.event = () => {};
        p.installInput();
        const SHOWN = ['css', 'nsh-shown', 'opacity:1;'], FADED = ['css', 'nsh-faded', 'opacity:0;'];
        const FADE_IN = ['css', 'nsh-in', 'opacity:1;transition-property:opacity;transition-duration:100ms;'];
        const FADE_OUT = ['css', 'nsh-out', 'opacity:0;transition-property:opacity;transition-duration:100ms;'];
        const add = (id, parent, kind = 'view') => {
          p.apply([['c', id, kind]]);
          (parent ? p.view(parent) : p.root).append(p.view(id));
          p.apply([['f', id, 0, 0, 300, 200]]);
          return p.view(id);
        };
        const show = (id) => p.apply([SHOWN, ['s', id, 'nsh-shown', null, null, null], ['vp', id, {}]]);
        const hide = (id) => p.apply([FADED, ['s', id, 'nsh-faded', null, null, null], ['vp', id, { pointerEvents: 'none' }]]);
        const stop = (id, parent) => { const el = add(id, parent); el.tabIndex = 0; return el; };
        // Whether the browser skips what is in \`el\`.
        const skipped = (el) => !el.checkVisibility({ contentVisibilityAuto: true });
        const screen = add(2), hidden = add(3), page = add(4, 3);
        show(2);
        hide(3);
        ${body}
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    assert.equal(await runPage(pathToFileURL(join(dir, 'index.html')).href, join(dir, 'profile')), 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
}

test('the browser skips what a sleeping view holds, until it is shown', { skip: !chromium }, () => run(`
  const child = add(5, 4);
  await drawn();
  check(skipped(child), 'drawn while its screen is hidden');
  show(3);
  check(!skipped(child), 'skipped in the batch that shows it');
  // A fade out is drawn to its end.
  p.apply([FADE_OUT, ['s', 3, 'nsh-out', null, null, null], ['vp', 3, { pointerEvents: 'none' }]]);
  await wait(20);
  check(!skipped(child), 'skipped while it fades out');
  await wait(200);
  await drawn();
  check(skipped(child), 'drawn after it faded out');
`));

test('a view in a sleeping one takes the focus and keeps it', { skip: !chromium }, () => run(`
  const input = document.createElement('input');
  add(5, 4).append(input);
  await drawn();
  check(skipped(input), 'not asleep');
  // A focus command, or \`autoFocus\`, for an input of a screen shown later.
  input.focus();
  check(document.activeElement === input, 'a hidden input did not take the focus');
  await drawn();
  check(document.activeElement === input && !skipped(input), 'the focus was dropped');
  show(3);
  check(document.activeElement === input, 'showing the screen dropped the focus');
  // The screen fades out around the focused input.
  input.value = 'typed';
  p.apply([FADE_OUT, ['s', 3, 'nsh-out', null, null, null], ['vp', 3, { pointerEvents: 'none' }]]);
  await wait(200);
  await drawn();
  check(hidden.classList.contains('nsh-asleep'), 'not asleep again');
  check(document.activeElement === input && input.value === 'typed', 'the fade dropped the focus');
  // Once the focus and the caret leave, the browser skips it again.
  input.blur();
  getSelection().removeAllRanges();
  await drawn();
  check(skipped(input), 'drawn with the focus gone');
`));

test('Tab reaches controls in a sleeping view', { skip: !chromium }, () => run(`
  // A row's actions, shown while the focus is within them.
  const before = stop(5, 2), actions = add(6, 2), group = add(7, 6), action = stop(8, 7), after = stop(9, 2);
  hide(6);
  await drawn();
  check(skipped(action), 'not asleep');
  before.focus();
  await tab();
  check(document.activeElement === action, 'Tab passed the hidden control');
  show(6);
  check(document.activeElement === action, 'showing it dropped the focus');
  await tab();
  check(document.activeElement === after, 'Tab did not go on');
`));

test('Tab in a modal wraps around past stops in a sleeping step', { skip: !chromium }, () => run(`
  const modal = add(6);
  modal._kind = 'modal';
  const step = add(7, 6), inStep = add(8, 7), first = stop(9, 8), last = stop(10, 6);
  hide(7);
  await drawn();
  check(skipped(first), 'not asleep');
  last.focus();
  check(p.trapTab(false, last), 'Tab was not taken');
  check(document.activeElement === first, 'stuck on the last stop');
  check(p.trapTab(true, first) && document.activeElement === last, 'Shift+Tab did not wrap');
`));

test('a scroll view in a sleeping view keeps its offset', { skip: !chromium }, () => run(`
  const scroll = add(5, 3, 'scroll'), row = add(6, 5), area = document.createElement('textarea');
  area.value = 'line\\n'.repeat(200);
  area.style.cssText = 'position:absolute;width:100px;height:60px';
  hidden.append(area);
  p.apply([['f', 6, 0, 0, 300, 2000], ['scs', 5, 300, 2000]]);
  show(3);
  scroll.scrollTop = 700;
  area.scrollTop = 300;
  await drawn();
  hide(3);
  await drawn();
  check(scroll.scrollTop === 700 && area.scrollTop === 300, 'offset lost asleep: ' + scroll.scrollTop + ' ' + area.scrollTop);
  scroll.scrollTop = 900;
  await drawn();
  show(3);
  await drawn();
  check(scroll.scrollTop === 900 && area.scrollTop === 300, 'offset lost awake: ' + scroll.scrollTop + ' ' + area.scrollTop);
`));

// Chromium crashes the page over a `reading-flow` in content it skips from its first layout on.
test('a scroll view made in a sleeping view is read on screen order once shown', { skip: !chromium }, () => run(`
  const flow = (el) => getComputedStyle(el).readingFlow;
  if (CSS.supports('reading-flow', 'source-order')) {
    // Three rows, their DOM order not their order on screen.
    const rows = (scroll, parent) => {
      add(scroll, parent, 'scroll');
      for (const [i, y] of [200, 0, 100].entries()) {
        stop(scroll + 1 + i, scroll);
        p.apply([['f', scroll + 1 + i, 0, y, 300, 100]]);
      }
      return p.view(scroll + 1).parentNode.closest('.nsh-reading');
    };
    const order = (...ids) => ids.map((id) => p.view(id));
    const tabs = async (...ids) => {
      for (const el of order(...ids)) {
        await tab();
        check(document.activeElement === el, 'Tab went to ' + document.activeElement?._id + ', not ' + el._id);
      }
      document.activeElement.blur();
    };
    const before = stop(9, 2);
    const host = rows(10, 4);
    await drawn();
    check(skipped(p.view(11)) && flow(host) === 'normal', 'reading flow asleep: ' + flow(host));
    // A second sleeping view in the first, and a row more.
    const inner = add(20, 4);
    hide(20);
    rows(30, 20);
    stop(14, 10);
    p.apply([['f', 14, 0, 50, 300, 50]]);
    await drawn();
    // All of it can be reached, in the DOM's order.
    before.focus();
    await tabs(11, 12, 13, 14);
    show(3);
    await drawn();
    check(flow(host) === 'source-order' && flow(p.view(31).parentNode.closest('.nsh-reading')) === 'normal', 'the inner view woke');
    before.focus();
    await tabs(12, 14, 13, 11);
    show(20);
    await drawn();
    p.view(11).focus();
    await tabs(32, 33, 31);
    hide(3);
    await drawn();
    check(flow(host) === 'normal', 'reading flow asleep again: ' + flow(host));
    show(3);
    await drawn();
    before.focus();
    await tabs(12, 14, 13, 11);
  }
`));

// Chromium checks each element with `content-visibility: auto` against the viewport every frame.
test('a sleeping view costs one check a frame, however many rows it holds', { skip: !chromium }, () => run(`
  add(5, 3, 'scroll');
  for (let id = 100; id < 400; id++) add(id, id % 2 ? 3 : 5);
  await drawn();
  check(hidden.classList.contains('nsh-asleep'), 'not asleep');
  const auto = [...p.root.querySelectorAll('*')].filter((el) => getComputedStyle(el).contentVisibility === 'auto');
  check(auto.length === 1 && auto[0] === hidden, auto.length + ' elements are checked');
`));

test('a clipped view that slept is shown in its own clip at once', { skip: !chromium }, () => run(`
  const clip = (name, opacity) => ['css', name, 'opacity:' + opacity + ';clip-path:inset(10px);transition-property:clip-path;transition-duration:300ms;'];
  const style = (css) => [css, ['s', 3, css[1], null, null, null]];
  p.apply([...style(clip('nsh-clip-off', 0)), ['vp', 3, { pointerEvents: 'none' }]]);
  await wait(400);
  check(hidden.classList.contains('nsh-asleep'), 'not asleep');
  p.apply([...style(clip('nsh-clip-on', 1)), ['vp', 3, {}]]);
  check(getComputedStyle(hidden).clipPath === 'inset(10px)', 'wiped in: ' + getComputedStyle(hidden).clipPath);
`));

test('a style changed while its screen slept does not transition when the screen is shown', { skip: !chromium }, () => run(`
  const color = (name, value) => ['css', name, 'background-color:' + value + ';transition-property:background-color;transition-duration:300ms;'];
  const WHITE = color('nsh-white', 'rgb(255,255,255)'), BLACK = color('nsh-black', 'rgb(0,0,0)');
  const before = add(5, 4), during = add(6, 4);
  const paint = (id, css) => [css, ['s', id, css[1], null, null, null]];
  p.apply([...paint(5, WHITE), ...paint(6, WHITE), FADE_IN, ['s', 3, 'nsh-in', null, null, null], ['vp', 3, {}]]);
  await wait(400);
  p.apply([FADE_OUT, ['s', 3, 'nsh-out', null, null, null], ['vp', 3, { pointerEvents: 'none' }]]);
  await wait(200);
  await drawn();
  p.apply(paint(5, BLACK));
  await wait(500);
  // The batch that shows the screen changes one more view first.
  p.apply([...paint(6, BLACK), FADE_IN, ['s', 3, 'nsh-in', null, null, null], ['vp', 3, {}]]);
  const running = (el) => el.getAnimations().map((a) => a.transitionProperty).join();
  check(running(before) === '', 'an old change transitions in sight');
  check(getComputedStyle(before).backgroundColor === 'rgb(0, 0, 0)', 'an old color: ' + getComputedStyle(before).backgroundColor);
  check(running(during) === 'background-color', 'a change of the batch does not transition');
  check(running(hidden) === 'opacity', 'the screen does not fade in');
  // Styled again while hidden: asleep still.
  hide(3);
  await drawn();
  p.apply([['s', 3, 'nsh-faded', null, null, null], ['vp', 3, { pointerEvents: 'none' }]]);
  await drawn();
  check(skipped(before), 'awake after a style that shows nothing');
`));
