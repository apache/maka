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
    await rm(dir, { recursive: true, force: true });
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 60000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});
