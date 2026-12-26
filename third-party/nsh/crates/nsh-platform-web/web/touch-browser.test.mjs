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

test('animated commands move through intermediate offsets on a snapping scroll view', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-scroll-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><div id="app" style="width:320px;height:160px"></div>
      <script type="module">
        import { Player } from '${module}';
        const check = (ok, message) => { if (!ok) throw Error(message); };
        try {
          const player = new Player(document.querySelector('#app'), { history: false });
          player.call = () => {};
          player.op_c(['c', 2, 'scroll']);
          const track = player.view(2);
          player.root.append(track);
          player.op_f(['f', 2, 0, 0, 320, 160]);
          player.op_sc(['sc', 2, true, false, null, false]);
          player.op_sbh(['sbh', 2, { paging: false, snapInterval: 320, snapOffsets: [], snapAlignment: 'start',
            enabled: true, bounces: false, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1 }]);
          player.op_scs(['scs', 2, 1280, 160]);
          const snaps = () => getComputedStyle(track).scrollSnapType === 'x mandatory';
          const end = () => player.stepScroll(track, track._smooth, track._smooth.start + 1000);
          check(snaps(), 'track must start with mandatory snapping');
          player.scrollCommand(track, 320, 0, true);
          player.stepScroll(track, track._smooth, track._smooth.start + 80);
          const middle = track.scrollLeft;
          check(middle > 0 && middle < 320, 'first frame landed at ' + middle);
          player.scrollCommand(track, 640, 0, true);
          check(track.scrollLeft === middle, 'retargeting moved the track');
          player.stepScroll(track, track._smooth, track._smooth.start + 80);
          const retargeted = track.scrollLeft;
          check(retargeted > middle && retargeted < 640 && retargeted % 320 !== 0, 'retargeted frame landed at ' + retargeted);
          end();
          check(track.scrollLeft === 640 && snaps(), 'completion did not restore snapping at the target');
          player.scrollCommand(track, 960, 0, true);
          player.stepScroll(track, track._smooth, track._smooth.start - 5);
          check(track.scrollLeft === 640, 'a frame timestamp before the start moved the track backward');
          track.dispatchEvent(new Event('pointerdown'));
          check(!track._smooth && snaps(), 'pointer interruption did not restore snapping');
          player.scrollCommand(track, 960, 0, true);
          player.scrollCommand(track, 320, 0, false);
          check(!track._smooth && track.scrollLeft === 320 && snaps(), 'instant command did not restore snapping');
          document.body.dataset.result = 'passed';
          document.body.dataset.offsets = [middle, retargeted, track.scrollLeft].join(',');
        } catch (error) {
          document.body.dataset.result = 'failed: ' + error.message;
        }
      </script>`);
    const html = execFileSync(chromium, ['--headless', '--disable-gpu', '--disable-dev-shm-usage', '--no-sandbox',
      '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
    { encoding: 'utf8', timeout: 45000, stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 4 * 1024 * 1024 });
    assert.equal(html.match(/<body data-result="([^"]+)"/)?.[1], 'passed');
    const offsets = html.match(/data-offsets="([^"]+)"/)?.[1];
    assert.ok(offsets);
    console.log(`Chromium scroll offsets: ${offsets}`);
  } finally {
    await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
});

test('a zoomable view hands the touch drag it cannot take to the pager around it', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      const near = (a, b) => Math.abs(a - b) < 1;
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.event = () => {};
        p.installInput();
        const behavior = (b) => ({ paging: false, snapInterval: 0, snapOffsets: [], snapAlignment: 'start', enabled: true,
          bounces: true, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1, bouncesZoom: true, pinch: true, centerContent: false,
          refreshIndicator: null, ...b });
        // An image viewer: a horizontal pager of three zoomable views, 300 wide.
        p.op_c(['c', 2, 'scroll']);
        const pager = p.view(2);
        p.root.append(pager);
        p.op_f(['f', 2, 0, 0, 300, 200]);
        p.op_sc(['sc', 2, true, false, null, false]);
        p.op_sbh(['sbh', 2, behavior({ paging: true })]);
        p.op_scs(['scs', 2, 900, 200]);
        for (const n of [0, 1, 2]) {
          const id = 4 + 2 * n;
          p.op_c(['c', id, 'scroll']);
          p.op_i(['i', 2, id, null]);
          p.op_f(['f', id, 300 * n, 0, 300, 200]);
          p.op_sc(['sc', id, false, false, null, false]);
          p.op_sbh(['sbh', id, behavior({ maxZoom: 4 })]);
          p.op_scs(['scs', id, 300, 200]);
          p.op_c(['c', id + 1, 'view']);
          p.op_i(['i', id, id + 1, null]);
          p.op_f(['f', id + 1, 0, 0, 300, 200]);
        }
        const image = p.view(4), photo = p.view(5);
        // Where a release settles, there at once and ended: smooth scrolls and their ends hardly come in virtual time.
        const settles = [];
        pager.scrollTo = (o) => {
          settles.push(o.left);
          Element.prototype.scrollTo.call(pager, { ...o, behavior: 'instant' });
          setTimeout(() => pager.dispatchEvent(new Event('scrollend')));
        };
        // Moves dispatched at once: no speed at the release, which settles on the nearest page.
        const touch = (type, x) => photo.dispatchEvent(new PointerEvent(type,
          { bubbles: true, cancelable: true, pointerId: 1, isPrimary: true, pointerType: 'touch', button: 0, buttons: 1, clientX: x, clientY: 100 }));
        const drag = (from, to) => { for (let x = from; x !== to; x += Math.sign(to - from) * 10) touch('pointermove', x); touch('pointermove', to); };
        const settled = async () => {
          for (let i = 0; i < 100 && (pager.style.scrollSnapType || pager.scrollLeft % 300); i++) await new Promise((r) => setTimeout(r, 20));
        };

        // Not zoomed in, a swipe pages.
        touch('pointerdown', 250);
        drag(250, 70);
        check(near(pager.scrollLeft, 180) && image.scrollLeft === 0, 'not zoomed: pager ' + pager.scrollLeft + ', image ' + image.scrollLeft);
        touch('pointerup', 70);
        await settled();
        check(settles.join() === '300' && pager.scrollLeft === 300 && pager.style.scrollSnapType === '',
          'not zoomed: settled at ' + settles + ', now ' + pager.scrollLeft);

        // Zoomed in, a swipe pans the image; at its edge the rest moves the pager, which goes back first.
        pager.scrollLeft = 0;
        p.zoomContent(image, 2, 150, 100, 150, 100);
        check(near(image.scrollLeft, 150), 'zoom: ' + image.scrollLeft);
        touch('pointerdown', 250);
        drag(250, 150);
        check(near(image.scrollLeft, 250) && pager.scrollLeft === 0, 'zoomed: pager ' + pager.scrollLeft + ', image ' + image.scrollLeft);
        drag(150, -100);
        check(near(image.scrollLeft, 300) && near(pager.scrollLeft, 200), 'at the edge: pager ' + pager.scrollLeft + ', image ' + image.scrollLeft);
        drag(-100, 0);
        check(near(image.scrollLeft, 300) && near(pager.scrollLeft, 100), 'back: pager ' + pager.scrollLeft + ', image ' + image.scrollLeft);
        touch('pointerup', 0);
        await settled();
        check(settles.join() === '300,0' && pager.scrollLeft === 0 && pager.style.scrollSnapType === '' && near(image.scrollLeft, 300),
          'released: settled at ' + settles + ', pager ' + pager.scrollLeft + ', image ' + image.scrollLeft);
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a one-axis scroll view leaves swipes across it to the scroll view around it', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.event = () => {};
        p.installInput();
        const behavior = { paging: false, snapInterval: 0, snapOffsets: [], snapAlignment: 'start', enabled: true,
          bounces: true, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1, bouncesZoom: true, pinch: true, centerContent: false,
          refreshIndicator: null };
        // A code editor: long lines scroll sideways inside the vertical scroll of all the lines.
        p.op_c(['c', 2, 'scroll']);
        const page = p.view(2);
        p.root.append(page);
        p.op_f(['f', 2, 0, 0, 300, 200]);
        p.op_sc(['sc', 2, false, false, null, false]);
        p.op_sbh(['sbh', 2, behavior]);
        p.op_scs(['scs', 2, 300, 2000]);
        p.op_c(['c', 4, 'scroll']);
        p.op_i(['i', 2, 4, null]);
        p.op_f(['f', 4, 0, 0, 300, 2000]);
        p.op_sc(['sc', 4, true, false, null, false]);
        p.op_sbh(['sbh', 4, behavior]);
        p.op_scs(['scs', 4, 900, 2000]);
        const style = (el) => getComputedStyle(el);
        // Each contains its own axis (no chaining past it, no pull-to-refresh) and passes the other on: the
        // vertical swipe that starts over the lines is the page's.
        check(style(p.view(4)).overscrollBehaviorX === 'contain' && style(p.view(4)).overscrollBehaviorY === 'auto',
          'horizontal: ' + style(p.view(4)).overscrollBehavior);
        check(style(page).overscrollBehaviorY === 'contain' && style(page).overscrollBehaviorX === 'auto',
          'vertical: ' + style(page).overscrollBehavior);
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a scroll view with nothing to scroll leaves the swipe to the scroll view around it', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.event = () => {};
        p.installInput();
        const behavior = (b) => ({ paging: false, snapInterval: 0, snapOffsets: [], snapAlignment: 'start', enabled: true,
          bounces: true, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1, bouncesZoom: true, pinch: true, centerContent: false,
          refreshIndicator: null, ...b });
        // A chat: a long transcript scrolls, and a reply's short command output is a scroll view of its own.
        p.op_c(['c', 2, 'scroll']);
        const page = p.view(2);
        p.root.append(page);
        p.op_f(['f', 2, 0, 0, 300, 200]);
        p.op_sc(['sc', 2, false, false, null, false]);
        p.op_sbh(['sbh', 2, behavior()]);
        p.op_scs(['scs', 2, 300, 2000]);
        p.op_c(['c', 4, 'scroll']);
        p.op_i(['i', 2, 4, null]);
        p.op_f(['f', 4, 0, 40, 300, 120]);
        p.op_sc(['sc', 4, false, false, null, false]);
        p.op_sbh(['sbh', 4, behavior()]);
        p.op_scs(['scs', 4, 300, 100]);
        const output = p.view(4);
        const y = (el) => getComputedStyle(el).overscrollBehaviorY;
        // Its content fits: a vertical swipe on it is the transcript's.
        check(y(output) === 'auto', 'fitting: ' + y(output));
        check(y(page) === 'contain', 'transcript: ' + y(page));
        // Once it has more than it shows, it keeps its own axis again; and lets go when its frame grows to fit.
        p.op_scs(['scs', 4, 300, 400]);
        check(y(output) === 'contain', 'overflowing: ' + y(output));
        p.op_f(['f', 4, 0, 40, 300, 400]);
        check(y(output) === 'auto', 'grown: ' + y(output));
        // Sideways the same: a short line in a horizontal one passes a sideways swipe on.
        p.op_c(['c', 6, 'scroll']);
        p.op_i(['i', 2, 6, null]);
        p.op_f(['f', 6, 0, 500, 300, 60]);
        p.op_sc(['sc', 6, true, false, null, false]);
        p.op_sbh(['sbh', 6, behavior()]);
        p.op_scs(['scs', 6, 200, 60]);
        check(getComputedStyle(p.view(6)).overscrollBehaviorX === 'auto', 'short line: ' + getComputedStyle(p.view(6)).overscrollBehaviorX);
        // A zoomable view keeps its own, fitting or not.
        p.op_sbh(['sbh', 6, behavior({ maxZoom: 3 })]);
        check(getComputedStyle(p.view(6)).overscrollBehaviorX === 'contain', 'zoomable: ' + getComputedStyle(p.view(6)).overscrollBehaviorX);
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a press on a text field or around it reaches its input after the focus a tap gives it', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        const heard = [];
        p.event = (id, name) => { if (name === 'onPress' || name === 'onFocus') heard.push(id + ' ' + name); };
        p.installInput();
        // A pressable row holding an input that opens a list on a press.
        p.op_c(['c', 2, 'view']);
        p.root.append(p.view(2));
        p.op_f(['f', 2, 0, 0, 300, 200]);
        p.op_e(['e', 2, ['onPress']]);
        p.op_c(['c', 3, 'view']);
        p.op_i(['i', 2, 3, null]);
        p.op_f(['f', 3, 10, 10, 200, 40]);
        p.op_in(['in', 3, { multiline: false, placeholder: '', editable: true, autoCapitalize: 'none' }, null]);
        p.op_e(['e', 3, ['onPress']]);
        const field = p.view(3)._field;
        const pointer = (type, pointerType) => field.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true,
          pointerId: 1, isPrimary: true, pointerType, button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: 50, clientY: 30 }));
        const tap = (pointerType) => { heard.length = 0; pointer('pointerdown', pointerType); pointer('pointerup', pointerType); };
        // The browser's click of a tap or a mouse press counts its clicks (detail 1).
        const click = () => field.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1, clientX: 50, clientY: 30 }));

        // A tap on the unfocused field: the browser focuses it from the mouse events it makes once the finger
        // lifts, and the press comes after that focus, once (not again with the click that follows).
        tap('touch');
        check(heard.join() === '', 'before the focus: ' + heard);
        field.dispatchEvent(new FocusEvent('focus'));
        click();
        check(heard.join() === '3 onFocus,3 onPress', 'tap: ' + heard);

        // A tap whose focus does not come is pressed by its click.
        tap('touch');
        click();
        check(heard.join() === '3 onPress', 'tap without a focus: ' + heard);

        // A click on the focused field is pressed as it ends; the row around it hears no press.
        field.focus();
        check(document.activeElement === field, 'focused: ' + document.activeElement?.tagName);
        tap('mouse');
        check(heard.join() === '3 onPress', 'click: ' + heard);

        // A tap whose focus does not come is forgotten once the mouse events of the tap are over (a key, a click
        // elsewhere, a short wait): a focus that comes later another way reports no press.
        const unfocused = (end) => async () => {
          field.blur();
          tap('touch');
          await end();
          field.dispatchEvent(new FocusEvent('focus'));
          check(heard.join() === '3 onFocus', 'stale press: ' + heard);
        };
        await unfocused(() => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab' })))();
        await unfocused(() => p.view(2).dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })))();
        await unfocused(() => new Promise((resolve) => setTimeout(resolve, 1100)))();

        // The input's padding around its field is the field's too: a press there focuses the field and is the
        // input's press, as on its text, and the row around it hears none.
        p.op_ic(['ic', 3, 10, 5, 180, 30]);
        const input = p.view(3);
        const around = (type, pointerType) => input.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true,
          pointerId: 1, isPrimary: true, pointerType, button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: 12, clientY: 12 }));
        const mouse = (type) => input.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, detail: 1,
          buttons: type === 'mousedown' ? 1 : 0, clientX: 12, clientY: 12 }));
        check(document.elementFromPoint(12, 12) === input, 'padding: ' + document.elementFromPoint(12, 12)?.className);
        // A click: the focus as it goes down, the press as it ends.
        field.blur();
        heard.length = 0;
        around('pointerdown', 'mouse');
        mouse('mousedown');
        check(document.activeElement === field, 'click around: ' + document.activeElement?.tagName);
        around('pointerup', 'mouse');
        mouse('mouseup');
        mouse('click');
        check(heard.join() === '3 onFocus,3 onPress', 'click around: ' + heard);
        // A tap: the focus with the mouse events once the finger lifts, the press after it.
        field.blur();
        heard.length = 0;
        around('pointerdown', 'touch');
        around('pointerup', 'touch');
        check(heard.join() === '', 'tap around, before the focus: ' + heard);
        mouse('mousedown');
        mouse('mouseup');
        mouse('click');
        check(document.activeElement === field, 'tap around: ' + document.activeElement?.tagName);
        check(heard.join() === '3 onFocus,3 onPress', 'tap around: ' + heard);

        // An input that does not listen leaves the press to no one, and a press around its field still focuses it.
        p.op_e(['e', 3, []]);
        tap('mouse');
        tap('touch');
        click();
        check(heard.join() === '', 'not listening: ' + heard);
        field.blur();
        around('pointerdown', 'mouse');
        mouse('mousedown');
        around('pointerup', 'mouse');
        mouse('click');
        check(document.activeElement === field, 'not listening, around: ' + document.activeElement?.tagName);
        check(heard.join() === '3 onFocus', 'not listening, around: ' + heard);
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('quick taps of a finger count up in its presses, and a pen counts as a mouse', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:300px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 300];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        let heard = [];
        p.event = (id, name, payload) => { if (name === 'onPress' || name === 'onLongPress') heard.push(name + ' ' + payload.clicks); };
        p.installInput();
        // Two pressable views, 100 high each, over 100 of nothing pressable.
        for (const [id, y] of [[2, 0], [3, 100]]) {
          p.op_c(['c', id, 'view']);
          p.root.append(p.view(id));
          p.op_f(['f', id, 0, y, 300, 100]);
          p.op_e(['e', id, ['onPress', 'onLongPress']]);
        }
        const pointer = (type, pointerType, x, y, pointerId = 1) => (document.elementFromPoint(x, y) ?? window).dispatchEvent(
          new PointerEvent(type, { bubbles: true, cancelable: true, pointerId, isPrimary: pointerId === 1, pointerType, button: 0,
            buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y }));
        const press = (pointerType, x, y) => { pointer('pointerdown', pointerType, x, y); pointer('pointerup', pointerType, x, y); };
        const tap = (x, y) => press('touch', x, y);
        // What the presses of steps report, each after a pause that ends the run before it.
        const run = async (steps) => { await sleep(600); heard = []; await steps(); return heard.join(); };
        const expect = async (what, steps, want) => { const got = await run(steps); check(got === want, what + ': ' + got); };

        // A finger lands beside its last tap, never on it.
        await expect('three taps', () => { tap(50, 50); tap(66, 60); tap(50, 50); }, 'onPress 1,onPress 2,onPress 3');
        await expect('a pause', async () => { tap(50, 50); await sleep(600); tap(50, 50); }, 'onPress 1,onPress 1');
        await expect('another place', () => { tap(50, 50); tap(80, 50); }, 'onPress 1,onPress 1');
        await expect('another view', () => { tap(50, 95); tap(50, 105); }, 'onPress 1,onPress 1');
        await expect('nothing pressable between', () => { tap(50, 50); tap(50, 250); tap(50, 50); }, 'onPress 1,onPress 1');
        await expect('a drag between', () => {
          tap(50, 50);
          pointer('pointerdown', 'touch', 50, 50);
          pointer('pointermove', 'touch', 50, 80);
          pointer('pointerup', 'touch', 50, 80);
          tap(50, 50);
        }, 'onPress 1,onPress 1');
        await expect('a cancelled press between', () => {
          tap(50, 50);
          pointer('pointerdown', 'touch', 50, 50);
          pointer('pointercancel', 'touch', 50, 50);
          tap(50, 50);
        }, 'onPress 1,onPress 1');
        await expect('a long press between', async () => {
          pointer('pointerdown', 'touch', 50, 50);
          await sleep(550);
          pointer('pointerup', 'touch', 50, 50);
          tap(50, 50);
        }, 'onLongPress 1,onPress 1');
        await expect('two fingers together', () => {
          pointer('pointerdown', 'touch', 50, 50);
          pointer('pointerdown', 'touch', 60, 50, 2);
          pointer('pointerup', 'touch', 50, 50);
          pointer('pointerup', 'touch', 60, 50, 2);
        }, 'onPress 1,onPress 1');
        // A pen is as precise as a mouse and counts as one.
        for (const type of ['mouse', 'pen']) {
          await expect(type, () => { press(type, 50, 50); press(type, 52, 50); press(type, 62, 50); }, 'onPress 1,onPress 2,onPress 1');
        }
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=20000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a tap on selectable text keeps the focus its press gave a field', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.updateRuns = () => true;
        // A terminal: a pressable box of selectable rows, whose press focuses the input that takes its keys.
        p.event = (id, name) => { if (id === 2 && name === 'onPress') p.op_cmd(['cmd', 3, 'focus']); };
        p.installInput();
        p.op_c(['c', 2, 'view']);
        p.root.append(p.view(2));
        p.op_f(['f', 2, 0, 0, 300, 200]);
        p.op_e(['e', 2, ['onPress']]);
        p.op_c(['c', 4, 'view']);
        p.op_i(['i', 2, 4, null]);
        p.op_f(['f', 4, 0, 0, 300, 18]);
        p.op_t(['t', 4, 0, 0, 0, 0, [[0, 0, 'user@host ~ %', 0, 0]], [], true, null]);
        p.op_c(['c', 3, 'view']);
        p.op_i(['i', 2, 3, null]);
        p.op_f(['f', 3, 120, 0, 1, 18]);
        p.op_in(['in', 3, { multiline: false, placeholder: '', editable: true, autoCapitalize: 'none' }, null]);
        const row = p.view(4), field = p.view(3)._field;
        check(row.classList.contains('nsh-selectable'), 'selectable: ' + row.className);
        const pointer = (type) => row.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true,
          pointerId: 1, isPrimary: true, pointerType: 'touch', button: 0, buttons: type === 'pointerup' ? 0 : 1,
          clientX: 40, clientY: 9 }));
        const mouse = (type) => row.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, detail: 1,
          buttons: type === 'mousedown' ? 1 : 0, clientX: 40, clientY: 9 }));

        // The finger lifts: the press focuses the input.
        pointer('pointerdown');
        pointer('pointerup');
        mouse('click');
        check(document.activeElement === field, 'focused by the press: ' + document.activeElement?.tagName);
        // The mousedown the browser makes of the tap keeps that focus, though the row is selectable.
        check(!mouse('mousedown'), 'the mousedown of the tap moves the focus');

        // A mouse press on the row is the browser's: it starts a selection there.
        pointer('pointerdown');
        p.lastPointer = 'mouse';
        check(mouse('mousedown'), 'a click on selectable text keeps its default');
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a view takes presses in its hit slop, outside its parent and under the views over it, cut where an ancestor clips', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:300px; height:200px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [300, 200];
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        const heard = [];
        p.event = (id, name) => { if (name === 'onPress') heard.push(id); };
        p.installInput();
        const view = (id, parent, frame, press) => {
          p.op_c(['c', id, 'view']);
          if (parent) p.op_i(['i', parent, id, null]);
          else p.root.append(p.view(id));
          p.op_f(['f', id, ...frame]);
          if (press) p.op_e(['e', id, ['onPress']]);
        };
        const slop = (id, edges) => p.op_vp(['vp', id, { pointerEvents: 'auto', hitSlop: edges, role: 'none' }]);
        const at = (x, y) => p.viewOf(document.elementFromPoint(x, y))?._id ?? null;
        // Under the row: a key the row's key reaches over with its slop.
        view(5, null, [100, 0, 30, 40], true);
        // A row 40 high holding a 20 × 20 key with 15 around it, reaching past the row's bottom.
        view(2, null, [0, 0, 300, 40], false);
        view(3, 2, [140, 10, 20, 20], true);
        slop(3, [15, 15, 15, 15]);
        // Over the row: a key the slop runs under.
        view(4, null, [170, 0, 30, 40], true);
        // A box that clips its overflow, holding the same key.
        p.op_css(['css', 'clip', 'overflow:hidden']);
        view(6, null, [0, 100, 300, 40], false);
        p.op_s(['s', 6, 'clip', null, null, null]);
        view(7, 6, [140, 10, 20, 20], true);
        slop(7, [15, 15, 15, 15]);

        check(at(150, 20) === 3 && at(150, 7) === 3, 'in the slop: ' + at(150, 7));
        check(at(150, 43) === 3, 'outside its parent: ' + at(150, 43));
        check(at(150, 48) !== 3, 'past the slop: ' + at(150, 48));
        check(at(127, 20) === 3, 'over the view under it: ' + at(127, 20));
        check(at(172, 20) === 4, 'under the view over it: ' + at(172, 20));
        check(at(150, 105) === 7, 'inside the clipping box: ' + at(150, 105));
        check(at(150, 97) !== 7, 'cut by the clipping box: ' + at(150, 97));

        const target = document.elementFromPoint(150, 43);
        const pointer = (type) => target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1,
          isPrimary: true, pointerType: 'touch', button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: 150, clientY: 43 }));
        pointer('pointerdown');
        pointer('pointerup');
        check(heard.join() === '3', 'press in the slop: ' + heard);

        slop(3, [0, 0, 0, 0]);
        check(at(150, 7) !== 3 && at(150, 15) === 3, 'slop removed: ' + at(150, 7));
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a panning view yields touch drags to an inner scroll view that can scroll that way', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-touch-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:360px; height:300px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [360, 300];
        const pans = [];
        p.wasm = new Proxy({}, {
          get: (_t, prop) => prop === 'nsh_pan'
            ? (id, phase, tx, ty) => { pans.push([id, phase, tx, ty]); return 0; }
            : () => -1,
        });
        p.call = (f) => f(p.wasm);
        p.event = () => {};
        p.installInput();
        const behavior = { paging: false, snapInterval: 0, snapOffsets: [], snapAlignment: 'start', enabled: true,
          bounces: true, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1, bouncesZoom: true, pinch: false, centerContent: false,
          refreshIndicator: null };

        // A drawer (id 2) that opens on a right swipe, wrapping a horizontal table scroll view (id 4).
        p.op_c(['c', 2, 'view']);
        p.root.append(p.view(2));
        p.op_f(['f', 2, 0, 0, 360, 300]);
        p.op_e(['e', 2, ['onPanStart', 'onPanEnd']]);
        p.op_vp(['vp', 2, { pointerEvents: 'auto', hitSlop: [0, 0, 0, 0], role: 'none', panActivation: [null, null, null, null, 'right', null] }]);

        p.op_c(['c', 4, 'scroll']);
        p.op_i(['i', 2, 4, null]);
        p.op_f(['f', 4, 0, 0, 360, 120]);
        p.op_sc(['sc', 4, true, false, null, false]);
        p.op_sbh(['sbh', 4, behavior]);
        p.op_scs(['scs', 4, 900, 120]);
        p.op_c(['c', 5, 'view']);
        p.op_i(['i', 4, 5, null]);
        p.op_f(['f', 5, 0, 0, 900, 120]);

        // A vertical sheet pan (id 6, no panActivation) wrapping a vertical scroll view (id 7).
        p.op_c(['c', 6, 'view']);
        p.root.append(p.view(6));
        p.op_f(['f', 6, 0, 140, 360, 160]);
        p.op_e(['e', 6, ['onPanStart', 'onPanEnd']]);

        p.op_c(['c', 7, 'scroll']);
        p.op_i(['i', 6, 7, null]);
        p.op_f(['f', 7, 0, 0, 360, 160]);
        p.op_sc(['sc', 7, false, false, null, false]);
        p.op_sbh(['sbh', 7, behavior]);
        p.op_scs(['scs', 7, 360, 600]);
        p.op_c(['c', 8, 'view']);
        p.op_i(['i', 7, 8, null]);
        p.op_f(['f', 8, 0, 0, 360, 600]);

        // A swipeable card (id 9) inside the vertical scroll view (id 7): the scroll is outside the card.
        p.op_c(['c', 9, 'view']);
        p.op_i(['i', 8, 9, null]);
        p.op_f(['f', 9, 0, 0, 360, 60]);
        p.op_e(['e', 9, ['onPanStart', 'onPanEnd']]);

        const swipe = (target, pointerType, x1, y1, x2, y2) => {
          pans.length = 0;
          let movePrevented = false;
          const send = (type, x, y) => {
            const ev = new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, isPrimary: true,
              pointerType, button: 0, buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y });
            target.dispatchEvent(ev);
            if (type === 'pointermove' && ev.defaultPrevented) movePrevented = true;
          };
          send('pointerdown', x1, y1);
          for (let i = 1; i <= 5; i++) send('pointermove', x1 + (x2 - x1) * i / 5, y1 + (y2 - y1) * i / 5);
          send('pointerup', x2, y2);
          return { pans: [...pans], movePrevented };
        };

        const table = p.view(4), cell = p.view(5);
        // 1. Table scrolled right: swiping right yields to the table so it can scroll back left.
        table.scrollLeft = 200;
        const r1 = swipe(cell, 'touch', 40, 60, 120, 60);
        check(r1.pans.length === 0 && !r1.movePrevented, 'scrolled table must take right swipe: ' + JSON.stringify(r1));

        // 2. Table at its left edge: swiping right opens the drawer.
        table.scrollLeft = 0;
        const r2 = swipe(cell, 'touch', 40, 60, 120, 60);
        check(r2.pans.some(([id, phase]) => id === 2 && phase === 0), 'at left edge drawer must pan: ' + JSON.stringify(r2));

        // 3. Mouse drag never scrolls, so even with scrollLeft > 0 the pan takes it.
        table.scrollLeft = 200;
        const r3 = swipe(cell, 'mouse', 40, 60, 120, 60);
        check(r3.pans.some(([id, phase]) => id === 2 && phase === 0), 'mouse drag must still pan: ' + JSON.stringify(r3));

        // 4. Vertical list inside a panning sheet: yields while scrolled down, pans at top.
        const list = p.view(7), row = p.view(8);
        list.scrollTop = 120;
        const r4 = swipe(row, 'touch', 100, 180, 100, 260);
        check(r4.pans.length === 0, 'scrolled list must take down swipe: ' + JSON.stringify(r4));
        list.scrollTop = 0;
        const r5 = swipe(row, 'touch', 100, 180, 100, 260);
        check(r5.pans.some(([id, phase]) => id === 6 && phase === 0), 'at top sheet must pan: ' + JSON.stringify(r5));

        // 5. A panning card inside a scroll view is unaffected by the scroll view around it.
        list.scrollTop = 120;
        const r6 = swipe(p.view(9), 'touch', 100, 160, 100, 220);
        check(r6.pans.some(([id, phase]) => id === 9 && phase === 0), 'inner card must still pan: ' + JSON.stringify(r6));

        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=5000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

/** Opens the page at `url` in a headless Chromium with a touch screen, driven over the DevTools protocol: its touches
 * are the browser's own, which scroll as a finger's do. `fn` gets `evaluate`, `swipe` and `trace`; a browser that takes
 * longer than `patience` ms to answer fails it. */
async function withTouchScreen(dir, url, fn, patience = 15000) {
  const profile = join(dir, 'profile');
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--disable-extensions',
    '--window-size=800,600', '--remote-debugging-port=0', '--user-data-dir=' + profile, 'about:blank'], { stdio: 'ignore' });
  const closed = new Promise((r) => { proc.once('exit', r); proc.once('error', r); });
  let ws;
  try {
    const pause = (ms) => new Promise((r) => setTimeout(r, ms));
    const answer = (promise, what) => {
      let timer;
      const late = new Promise((_, j) => { timer = setTimeout(() => j(Error(`the browser did not answer ${what} in ${patience} ms`)), patience); });
      return Promise.race([promise, late]).finally(() => clearTimeout(timer));
    };
    let port;
    for (const end = Date.now() + 60000; !port; await pause(50)) {
      const lines = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split('\n');
      if (lines.length > 1) port = lines[0];
      else if (proc.exitCode != null || Date.now() > end) throw Error(`${chromium} did not start`);
    }
    const targets = await answer(fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json()), 'its targets');
    ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
    await answer(new Promise((r, j) => { ws.onopen = r; ws.onerror = j; }), 'the connection');
    let next = 0;
    const waiting = new Map();
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      waiting.get(d.id)?.(d);
      waiting.delete(d.id);
    };
    const send = async (method, params = {}) => {
      const id = ++next;
      const reply = new Promise((r) => waiting.set(id, r));
      ws.send(JSON.stringify({ id, method, params }));
      const d = await answer(reply, method);
      if (d.error) throw Error(`${method}: ${d.error.message}`);
      return d.result;
    };
    const evaluate = async (expression) => {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description ?? 'evaluate');
      return r.result.value;
    };
    await send('Emulation.setDeviceMetricsOverride', { width: 360, height: 600, deviceScaleFactor: 1, mobile: true });
    await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 2 });
    await send('Page.enable');
    await send('Page.navigate', { url });
    for (const end = Date.now() + 20000; !(await evaluate('document.body?.dataset.ready ?? ""')); await pause(50)) {
      if (Date.now() > end) throw Error('the page did not get ready');
    }
    // A finger from the first point to each of the others in one move, held at the end so that nothing glides on.
    const trace = async (first, ...points) => {
      const touch = (type, at) => send('Input.dispatchTouchEvent', { type, touchPoints: at ? [{ x: at[0], y: at[1] }] : [] });
      await touch('touchStart', first);
      for (const at of points) {
        await touch('touchMove', at);
        await pause(16);
      }
      await pause(120);
      await touch('touchEnd');
      await pause(120);
    };
    // The same in eight moves from each point to the next.
    const swipe = (...points) => trace(points[0], ...points.slice(1).flatMap((b, i) => Array.from({ length: 8 },
      (_, k) => [0, 1].map((axis) => points[i][axis] + (b[axis] - points[i][axis]) * (k + 1) / 8))));
    await fn({ evaluate, swipe, trace });
  } finally {
    ws?.close();
    proc.kill();
    const stuck = setTimeout(() => proc.kill('SIGKILL'), 5000);
    await closed;
    clearTimeout(stuck);
  }
}

/** A page with a player `p` in `#app` (360 × 300) of options `options`, `box(id, parent, [x, y, w, h])` and
 * `scroll(id, parent, frame, horizontal, content)` to fill it, and the calls of `nsh_pan` in `pans`. */
const panPage = (module, options, scene) => `<!doctype html><meta name="viewport" content="width=device-width">
  <style>body { margin:0; } #app { width:360px; height:300px; }</style><div id="app"></div>
  <script type="module">
    import { Player } from '${module}';
    const p = new Player(document.querySelector('#app'), { history: false, ...${JSON.stringify(options)} });
    p.size = [360, 300];
    const pans = [];
    p.wasm = new Proxy({}, { get: (_t, name) => name === 'nsh_pan'
      ? (id, phase, tx, ty) => { pans.push([id, phase, Math.round(tx), Math.round(ty)]); return 0; } : () => -1 });
    p.call = (f) => f(p.wasm);
    p.withStrings = () => {}; // no engine to send touches to
    p.event = () => {};
    p.installInput();
    const box = (id, parent, frame, kind = 'view') => {
      p.op_c(['c', id, kind]);
      if (parent) p.op_i(['i', parent, id, null]);
      else p.root.append(p.view(id));
      p.op_f(['f', id, ...frame]);
    };
    const scroll = (id, parent, frame, horizontal, content) => {
      box(id, parent, frame, 'scroll');
      p.op_sc(['sc', id, horizontal, false, null, false]);
      p.op_sbh(['sbh', id, { paging: false, snapInterval: 0, snapOffsets: [], snapAlignment: 'start', enabled: true,
        bounces: true, inset: [0, 0, 0, 0], minZoom: 1, maxZoom: 1, bouncesZoom: true, pinch: false, centerContent: false,
        refreshIndicator: null }]);
      p.op_scs(['scs', id, ...content]);
    };
    const activation = (id, panActivation) => p.op_vp(['vp', id,
      { pointerEvents: 'auto', hitSlop: [0, 0, 0, 0], role: 'none', ...(panActivation && { panActivation }) }]);
    ${scene}
    // The views that started a pan, how the last ended (2 released, 3 cancelled) and every scroll offset, all reset.
    window.take = (...ids) => {
      const out = { started: pans.filter((c) => c[1] === 0).map((c) => c[0]), ended: pans.at(-1)?.[1] ?? null,
        moved: pans.filter((c) => c[1] === 1).at(-1)?.slice(2) ?? null, scrolled: {} };
      for (const id of ids) {
        const el = id ? p.view(id) : document.scrollingElement;
        out.scrolled[id] = [Math.round(el.scrollLeft), Math.round(el.scrollTop)];
        el.scrollTo({ left: 0, top: 0, behavior: 'instant' });
      }
      pans.length = 0;
      return out;
    };
    window.pointer = (pointerType, type, id, [clientX, clientY]) => p.view(id).dispatchEvent(new PointerEvent(type,
      { bubbles: true, cancelable: true, pointerId: 1, isPrimary: true, pointerType, button: 0,
        buttons: type === 'pointerup' ? 0 : 1, clientX, clientY }));
    // A mouse drag from the first point through the others.
    window.mouse = (id, ...points) => points.concat([points.at(-1)]).forEach((at, i) =>
      pointer('mouse', i === 0 ? 'pointerdown' : i === points.length ? 'pointerup' : 'pointermove', id, at));
    Object.assign(window, { p, box, activation });
    document.body.dataset.ready = '1';
  </script>`;

async function withPanPage(options, scene, fn) {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-pan-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), panPage(module, options, scene));
    await withTouchScreen(dir, pathToFileURL(join(dir, 'index.html')).href, fn);
  } finally {
    await rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

// The axes of a bound pan, as `op_g` has them.
const X = 1, Y = 2;

test('a browser that stops answering fails its test', { skip: !chromium, timeout: 60000 }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-pan-browser-'));
  try {
    const page = join(dir, 'index.html');
    await writeFile(page, '<!doctype html><body data-ready="1">');
    await assert.rejects(withTouchScreen(dir, pathToFileURL(page).href,
      ({ evaluate }) => evaluate('new Promise(() => {})'), 3000), /did not answer Runtime.evaluate/);
  } finally {
    await rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});

test('a finger scrolls the list across the axis a pan is bound along', { skip: !chromium, timeout: 120000 }, async (t) => {
  await withPanPage({ embedded: false }, `
    scroll(2, null, [0, 0, 360, 300], false, [360, 1200]);
    box(3, 2, [0, 0, 360, 1200]);
    box(10, 3, [0, 0, 360, 100]);
    p.op_g(['g', 10, ${X}, false, false]);
    // A pager with a card that pans down in it.
    scroll(20, 3, [0, 100, 360, 100], true, [1080, 100]);
    box(21, 20, [0, 0, 1080, 100]);
    box(22, 21, [0, 0, 1080, 100]);
    p.op_g(['g', 22, ${Y}, false, false]);`, async ({ evaluate, swipe, trace }) => {
    const bind = (...args) => evaluate(`p.op_g(['g', ${args.join(', ')}])`);
    const up = [[180, 80], [180, 20]], left = [[250, 50], [130, 52]];
    const after = async (path, ...ids) => { await swipe(...path); return evaluate(`take(${ids.join(', ')})`); };
    const still = { 2: [0, 0] };

    await t.test('bound along x, a swipe up scrolls and a swipe left pans', async () => {
      const scrolled = await after(up, 2);
      assert.deepEqual(scrolled.started, []);
      assert.ok(scrolled.scrolled[2][1] > 30, `scrolled ${scrolled.scrolled[2]}`);
      const panned = await after(left, 2);
      assert.deepEqual(panned, { started: [10], ended: 2, moved: [-120, 2], scrolled: still });
    });

    await t.test('a pan that started stays when the finger turns', async () => {
      const turned = await after([[250, 80], [210, 80], [205, 10]], 2);
      assert.deepEqual(turned, { started: [10], ended: 2, moved: [-45, -70], scrolled: still });
    });

    await t.test('a swipe left that starts a little up pans, unless the browser scrolls first', async () => {
      const from = [250, 80];
      await trace(from, ...[[5, 6], [13, 9], [30, 12], [50, 14], [80, 16], [120, 18]].map(([x, y]) => [from[0] - x, from[1] - y]));
      assert.deepEqual(await evaluate('take(2)'), { started: [10], ended: 2, moved: [-120, -18], scrolled: still });
      const scrolled = await after([[250, 90], [250, 20], [130, 20]], 2);
      assert.deepEqual(scrolled.started, []);
      assert.ok(scrolled.scrolled[2][1] > 30, `scrolled ${scrolled.scrolled[2]}`);
    });

    await t.test('with nothing to scroll, a swipe that turns pans near where it started and not far from it', async () => {
      // The browser has no part in it, so no scroll of its own ends the drag.
      await evaluate("p.view(2).style.overflow = 'hidden'; p.view(10).style.touchAction = 'none'");
      const turn = (y) => [[250, 20], ...[7, y, y].map((dy) => [250, 20 + dy]), ...[10, 30, 60, 120].map((dx) => [250 - dx, 20 + y])];
      await trace(...turn(8));
      const near = await evaluate('take(2)');
      assert.deepEqual([near.started, near.ended, near.moved], [[10], 2, [-120, 8]]);
      await trace(...turn(40));
      assert.deepEqual(await evaluate('take(2)'), { started: [], ended: null, moved: null, scrolled: still });
      await evaluate("p.view(2).style.overflow = ''; p.view(10).style.touchAction = ''");
    });

    // DevTools sends no pen: whether the browser is kept from the touches a pen has on a phone or a tablet.
    await t.test('a pan that a pen or a finger started keeps the touches from the browser', async () => {
      for (const type of ['pen', 'touch']) {
        const kept = await evaluate(`(() => {
          const kept = () => !p.view(10).dispatchEvent(new Event('touchmove', { bubbles: true, cancelable: true }));
          pointer('${type}', 'pointerdown', 10, [250, 50]);
          const before = kept();
          pointer('${type}', 'pointermove', 10, [230, 50]);
          const during = kept();
          pointer('${type}', 'pointerup', 10, [230, 50]);
          return [before, during, kept(), take(2).started];
        })()`);
        assert.deepEqual(kept, [false, true, false, [10]], type);
      }
    });

    await t.test('a mouse drags it whichever way it starts', async () => {
      const dragged = await evaluate('mouse(10, [180, 20], [180, 40], [180, 60]), take(2)');
      assert.deepEqual(dragged, { started: [10], ended: 2, moved: [0, 40], scrolled: still });
    });

    await t.test('the value taken away, bound along y and along both', async () => {
      await bind(10, 0, false, false);
      const off = await after(up, 2);
      assert.deepEqual(off.started, []);
      assert.ok(off.scrolled[2][1] > 30);
      for (const axes of [Y, X | Y]) {
        await bind(10, axes, false, false);
        const panned = await after(up, 2);
        assert.deepEqual([panned.started, panned.ended, panned.scrolled], [[10], 2, still]);
      }
      await bind(10, X, false, false);
      assert.ok((await after(up, 2)).scrolled[2][1] > 30);
    });

    await t.test('a pinch or a rotation keeps every touch', async () => {
      for (const [pinch, rotation] of [[true, false], [false, true]]) {
        await bind(10, X, pinch, rotation);
        assert.deepEqual((await after(up, 2)).scrolled, still);
      }
      await bind(10, X, false, false);
    });

    await t.test('an activation decides instead of the axes, while there is a pan', async () => {
      await evaluate('activation(10, [null, 10, null, null, null, null])');
      const panned = await after(up, 2);
      assert.deepEqual([panned.started, panned.scrolled], [[10], still]);
      await bind(10, 0, false, false);
      assert.ok((await after(up, 2)).scrolled[2][1] > 30);
      // Nor does the activation left behind end the press of what the view holds.
      const presses = await evaluate(`(() => {
        activation(10, [null, 4, null, null, null, null]);
        box(11, 10, [0, 0, 100, 100]);
        p.op_e(['e', 11, ['onPress']]);
        const ended = [], { pressOut } = p;
        p.pressOut = (pointer, inside) => { ended.push(inside); return pressOut.call(p, pointer, inside); };
        mouse(11, [50, 50], [50, 57]);
        p.pressOut = pressOut;
        p.op_d(['d', 11]);
        return ended;
      })()`);
      assert.deepEqual(presses, [true]);
      await evaluate('activation(10, null)');
      await bind(10, X, false, false);
    });

    await t.test('a responder on the same view', async () => {
      await evaluate(`p.op_e(['e', 10, ['onTouch']])`);
      assert.ok((await after(up, 2)).scrolled[2][1] > 30);
      assert.deepEqual((await after(left, 2)).started, [10]);
      // One that keeps the touches from native scrolling.
      await evaluate('p.responderBlocks = true');
      assert.deepEqual((await after(up, 2)).scrolled, still);
      await evaluate(`p.responderBlocks = false; p.op_e(['e', 10, []])`);
    });

    await t.test('bound along y in a pager, a swipe left pages and a swipe up pans', async () => {
      const paged = await after([[250, 150], [130, 152]], 2, 20);
      assert.deepEqual([paged.started, paged.scrolled[2]], [[], [0, 0]]);
      assert.ok(paged.scrolled[20][0] > 60, `paged ${paged.scrolled[20]}`);
      const panned = await after([[180, 180], [180, 120]], 2, 20);
      assert.deepEqual([panned.started, panned.ended, panned.scrolled], [[22], 2, { 2: [0, 0], 20: [0, 0] }]);
      // Along x, neither scroll view gets the swipe left, and the list keeps the one up.
      await bind(22, X, false, false);
      const across = await after([[250, 150], [130, 152]], 2, 20);
      assert.deepEqual([across.started, across.scrolled], [[22], { 2: [0, 0], 20: [0, 0] }]);
      assert.ok((await after([[180, 180], [180, 120]], 2, 20)).scrolled[2][1] > 30);
    });
  });
});

test('a swipe across a pan reaches the pan around it, and the page around an embedded player', { skip: !chromium, timeout: 120000 }, async (t) => {
  const scene = `
    document.body.style.height = '2000px';
    box(5, null, [0, 0, 360, 300]);
    box(6, 5, [0, 0, 360, 100]);
    p.op_g(['g', 6, ${X}, false, false]);`;
  const up = [[180, 80], [180, 20]], left = [[250, 50], [130, 52]];
  await t.test('embedded, the page scrolls', () => withPanPage({ embedded: true }, scene, async ({ evaluate, swipe }) => {
    await swipe(...up);
    const scrolled = await evaluate('take(0)');
    assert.deepEqual(scrolled.started, []);
    assert.ok(scrolled.scrolled[0][1] > 30, `scrolled ${scrolled.scrolled[0]}`);
    await swipe(...left);
    const panned = await evaluate('take(0)');
    assert.deepEqual([panned.started, panned.ended, panned.scrolled], [[6], 2, { 0: [0, 0] }]);
  }));
  await t.test('a sheet that pans down takes it, and the page of an app of its own never scrolls', () => withPanPage({ embedded: false }, scene, async ({ evaluate, swipe }) => {
    await swipe(...up);
    assert.deepEqual(await evaluate('take(0)'), { started: [], ended: null, moved: null, scrolled: { 0: [0, 0] } });
    await evaluate(`p.op_g(['g', 5, ${Y}, false, false])`);
    await swipe(...up);
    const sheet = await evaluate('take(0)');
    assert.deepEqual([sheet.started, sheet.ended, sheet.scrolled], [[5], 2, { 0: [0, 0] }]);
    await swipe(...left);
    assert.deepEqual((await evaluate('take(0)')).started, [6]);
    // A pan unbound since the finger went down leaves the drag to the one around it.
    for (const inner of [null, [10, null, null, 8, null, null]]) {
      const unbound = await evaluate(`(() => {
        activation(6, ${JSON.stringify(inner)});
        p.op_g(['g', 5, ${X | Y}, false, false]);
        pointer('touch', 'pointerdown', 6, [250, 50]);
        p.op_g(['g', 6, 0, false, false]);
        pointer('touch', 'pointermove', 6, [220, 50]);
        pointer('touch', 'pointerup', 6, [220, 50]);
        p.op_g(['g', 6, ${X}, false, false]);
        p.op_g(['g', 5, ${Y}, false, false]);
        return take(0);
      })()`);
      assert.deepEqual([unbound.started, unbound.ended], [[5], 2]);
    }
    // So does one that fails the inner pan's activation; a mouse only ever drags the nearest pan.
    await evaluate('activation(6, [10, null, null, 8, null, null])');
    await swipe(...up);
    assert.deepEqual((await evaluate('take(0)')).started, [5]);
    assert.deepEqual((await evaluate('mouse(6, [180, 80], [180, 50], [180, 20]), take(0)')).started, []);
  }));
});

test('a finger or a pen scrolls the list in a view that pans, which takes what the list cannot', { skip: !chromium, timeout: 120000 }, async (t) => {
  // A sheet around a list, a card around a pager and a view that only listens around a list.
  const scene = `
    box(1, null, [0, 0, 360, 300]);
    box(5, 1, [0, 0, 360, 100]);
    p.op_g(['g', 5, ${Y}, false, false]);
    activation(5, [null, null, null, null, 'down', null]);
    scroll(6, 5, [0, 0, 360, 100], false, [360, 600]);
    box(7, 6, [0, 0, 360, 600]);
    box(15, 1, [0, 100, 360, 100]);
    p.op_g(['g', 15, ${X}, false, false]);
    scroll(16, 15, [0, 0, 360, 100], true, [1080, 100]);
    box(17, 16, [0, 0, 1080, 100]);
    box(25, 1, [0, 200, 360, 100]);
    p.op_e(['e', 25, ['onPanStart']]);
    scroll(26, 25, [0, 0, 360, 100], false, [360, 600]);
    box(27, 26, [0, 0, 360, 600]);`;
  await withPanPage({ embedded: false }, scene, async ({ evaluate, swipe }) => {
    for (const type of ['touch', 'pen']) {
      await t.test(type, async () => {
        // DevTools sends no pen: its touches say they are one's.
        await evaluate(`void Object.defineProperty(PointerEvent.prototype, 'pointerType', { configurable: true, get: () => '${type}' })`);
        const down = [[180, 20], [180, 90]];
        await evaluate('p.view(6).scrollTop = 300');
        await swipe(...down);
        const list = await evaluate('take(6)');
        assert.deepEqual(list.started, []);
        assert.ok(list.scrolled[6][1] < 270, `scrolled ${list.scrolled[6]}`);
        // At its top the list has nothing more: the sheet moves.
        await swipe(...down);
        const sheet = await evaluate('take(6)');
        assert.deepEqual([sheet.started, sheet.ended, sheet.scrolled], [[5], 2, { 6: [0, 0] }]);
        await swipe([250, 150], [130, 152]);
        const pager = await evaluate('take(16)');
        assert.deepEqual(pager.started, []);
        assert.ok(pager.scrolled[16][0] > 60, `scrolled ${pager.scrolled[16]}`);
        await swipe([180, 290], [180, 220]);
        const listens = await evaluate('take(26)');
        assert.deepEqual(listens.started, []);
        assert.ok(listens.scrolled[26][1] > 30, `scrolled ${listens.scrolled[26]}`);
      });
    }
  });
});

test('a card in a sheet that waits for its distance still takes the drag that turns its way', { skip: !chromium, timeout: 60000 }, async () => {
  await withPanPage({ embedded: false }, `
    box(5, null, [0, 0, 360, 300]);
    p.op_g(['g', 5, ${Y}, false, false]);
    activation(5, [null, 20, null, null, null, null]);
    box(6, 5, [0, 0, 360, 100]);
    p.op_g(['g', 6, ${X}, false, false]);`, async ({ evaluate, trace }) => {
    await trace([250, 80], [250, 73], [235, 73], [200, 73], [130, 73]);
    assert.deepEqual(await evaluate('take(5)'), { started: [6], ended: 2, moved: [-120, -7], scrolled: { 5: [0, 0] } });
    await trace([250, 80], [250, 73], [250, 50], [250, 20]);
    assert.deepEqual(await evaluate('take(5)'), { started: [5], ended: 2, moved: [0, -60], scrolled: { 5: [0, 0] } });
  });
});
