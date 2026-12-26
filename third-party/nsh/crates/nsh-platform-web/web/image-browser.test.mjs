import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

let chromium;
try { execFileSync('chromium', ['--version'], { stdio: 'ignore' }); chromium = 'chromium'; } catch {}

/** Runs `fn({ evaluate, screenshot })` on `url` in a 400 x 400 page. */
async function withPage(url, dir, fn) {
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu', '--no-first-run',
    '--no-default-browser-check', '--hide-scrollbars', '--force-device-scale-factor=1', '--window-size=400,600',
    '--remote-debugging-pipe', '--user-data-dir=' + join(dir, 'profile'), 'about:blank'],
    { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
  const pending = new Map();
  let next = 1, buf = '';
  const exited = new Promise((resolve) => proc.on('exit', resolve));
  const gone = exited.then(() => { throw new Error('chrome exited'); });
  gone.catch(() => {});
  proc.stdio[4].setEncoding('utf8').on('data', (chunk) => {
    const messages = (buf + chunk).split('\0');
    buf = messages.pop();
    for (const msg of messages.map((m) => JSON.parse(m))) pending.get(msg.id)?.(msg);
  });
  let sessionId;
  const send = async (method, params = {}) => {
    const id = next++;
    const answer = new Promise((resolve) => pending.set(id, resolve));
    proc.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + '\0');
    const { result, error } = await Promise.race([answer, gone]);
    if (error) throw new Error(`${method}: ${error.message}`);
    return result;
  };
  try {
    const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
    ({ sessionId } = await send('Target.attachToTarget', { targetId, flatten: true }));
    // Answered once the page's document is in place.
    await send('Page.navigate', { url });
    const evaluate = async (expression) => {
      const { result, exceptionDetails } = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    };
    return await fn({ evaluate, screenshot: async () => (await send('Page.captureScreenshot', { format: 'png' })).data });
  } finally {
    proc.kill();
    await exited;
  }
}

test('an @3x file is drawn at a third of its pixels by none and scale-down', { skip: !chromium, timeout: 30000 }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-image-browser-'));
  // Name: its place in the picture, the red (or tinted) part of a 100 x 60 cell.
  const centered = [30, 15, 40, 30];
  const expected = {
    '3x none': centered, '3x scale-down': centered, '3x scale-down, small box': [0, 0, 20, 15],
    '3x lengths': [10, 5, 40, 30], '3x percentages': [60, 30, 40, 30], '3x tint': centered,
    '1.5x none': centered, '1x none': centered, 'svg none': centered, '3x cover': [0, 0, 100, 60],
    '3x placeholder': centered, '3x to 1x': centered, 'cover to none': centered, 'canvas picture': centered,
    '3x from the end': [50, 25, 40, 30], 'picture of lengths': [10, 5, 40, 30], 'picture of percentages': [60, 30, 40, 30],
    'picture from the end': [50, 25, 40, 30], 'contain at the bottom': [0, 30, 40, 30],
    'picture at the bottom': [0, 30, 40, 30], 'picture of none': centered, 'picture of scale-down': centered,
    'picture of a placeholder': centered,
  };
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin: 0; }
      .cell { position: absolute; width: 100px; height: 60px; overflow: hidden; }
      .nsh-fill { position: absolute; left: 0; top: 0; width: 100%; height: 100%; }
      .nsh-hidden { visibility: hidden; } .nsh-fit-none { object-fit: none; } .nsh-fit-cover { object-fit: cover; }
      .nsh-fit-scale-down { object-fit: scale-down; } .nsh-fit-contain { object-fit: contain; }</style>
    <script>
      // A failure of the page's own script ends the test, which waits for \`loads\`.
      addEventListener('error', (e) => { window.loads = String(e.error?.stack ?? e.message); });
      addEventListener('unhandledrejection', (e) => { window.loads = String(e.reason?.stack ?? e.reason); });
    </script>
    <script type="module">
      import { Player } from '${module}';
      const png = (w, h) => new Promise((done) => {
        const c = document.createElement('canvas'); c.width = w; c.height = h;
        const g = c.getContext('2d'); g.fillStyle = '#f00'; g.fillRect(0, 0, w, h);
        c.toBlob((b) => done(URL.createObjectURL(b)));
      });
      const player = Object.create(Player.prototype);
      player.inlineImages = new Map(); player.svgTexts = new Map(); player.coloredSvgs = new Map();
      player.assets = { 'a@3x.png': await png(120, 90), 'a@1.5x.png': await png(60, 45), 'a.png': await png(40, 30),
        'a@3x.svg': URL.createObjectURL(new Blob(["<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'><rect width='40' height='30' fill='#f00'/></svg>"], { type: 'image/svg+xml' })) };
      const loads = []; player.event = (id, name, e) => { if (name === 'onLoad') loads.push(id + ':' + e.width + 'x' + e.height); };
      const views = new Map(); player.view = (id) => views.get(id);
      let n = 0;
      const cell = (tag, w = 100, h = 60) => {
        const el = document.createElement(tag); el.className = 'cell';
        el.style.left = (n % 4) * 100 + 'px'; el.style.top = Math.floor(n / 4) * 60 + 'px';
        el.style.width = w + 'px'; el.style.height = h + 'px';
        document.body.append(el); el._id = n++; views.set(el._id, el); return el;
      };
      const show = (el, name, fit, position = '', placeholder = null) =>
        player.op_img([, el._id, name && 'asset:/' + name, fit, placeholder && 'asset:/' + placeholder, 0, 0, position, null, false]);
      const mount = (name, fit, { w, h, position, tint, placeholder } = {}) => {
        const el = cell('div', w, h); el._events = new Set(['onLoad']); el._tint = tint;
        const img = el._img = document.createElement('img'); el.append(img);
        img.addEventListener('load', () => player.imageLoaded(el, img));
        show(el, name, fit, position, placeholder); return el;
      };
      const big = 'a@3x.png';
      mount(big, 'none');
      mount(big, 'scale-down');
      mount(big, 'scale-down', { w: 20, h: 15 });
      mount(big, 'none', { position: 'left 10px top 5px' });
      mount(big, 'none', { position: 'left 100% top 100%' });
      mount(big, 'none', { tint: 'rgb(255, 0, 0)' });
      mount('a@1.5x.png', 'none');
      mount('a.png', 'none');
      mount('a@3x.svg', 'none');
      mount(big, 'cover');
      mount(null, 'none', { placeholder: big });
      const file = mount(big, 'none'), fit = mount(big, 'cover');
      const canvas = cell('canvas'); canvas.width = 100; canvas.height = 60;
      const end = mount(big, 'none', { position: 'right 10px bottom 5px' });
      const pictures = [views.get(3), views.get(4), end].map((el) => [el, cell('canvas')]);
      const tall = mount(big, 'contain', { w: 40, position: 'center bottom' });
      for (const el of [tall, views.get(0), views.get(1), views.get(10)]) pictures.push([el, cell('canvas')]);
      // As an effect around the view samples it: through its layout and the zoom of its class.
      Object.assign(player, { root: document.body, shaderViews: new Set(), metricsCache: new Map(), size: [400, 600] });
      const picture = (el) => {
        el._shaderVisible = true;
        el._frame = [0, 0, el.clientWidth, el.clientHeight];
        el._shader = { layer: { role: 1, overflow: 0 }, stale: 1, reads: 1, pictures: [], fresh: [] };
        player.shaderViews.add(el);
        player.paintInputs(el);
        return el._shader.pictures[0];
      };
      await new Promise((r) => setTimeout(r, 100));
      for (const [el, c] of pictures) {
        c.width = 100; c.height = 60;
        c.getContext('2d').drawImage(picture(el), 0, 0);
      }
      show(file, 'a.png', 'none'); show(fit, big, 'none');
      player.paintImage(canvas.getContext('2d'), fit._img, { objectFit: 'none' }, 0, 0, 100, 60, 0);
      await new Promise((r) => setTimeout(r, 100));
      window.loads = loads.sort().join(' ');
    </script>`);
    const { loads, places } = await withPage(pathToFileURL(join(dir, 'index.html')).href, dir, async ({ evaluate, screenshot }) => {
      const loads = await evaluate(`new Promise((done) => {
        const poll = () => window.loads ? done(window.loads) : setTimeout(poll, 20); poll(); })`);
      const shot = await screenshot();
      const places = await evaluate(`(async () => {
        const img = new Image(); img.src = 'data:image/png;base64,${shot}'; await img.decode();
        const c = document.createElement('canvas'); c.width = 400; c.height = 600; const g = c.getContext('2d'); g.drawImage(img, 0, 0);
        return Array.from({ length: ${Object.keys(expected).length} }, (_, i) => {
          const { data } = g.getImageData((i % 4) * 100, Math.floor(i / 4) * 60, 100, 60);
          let l = 100, t = 60, r = 0, b = 0;
          for (let y = 0; y < 60; y++) for (let x = 0; x < 100; x++) {
            const at = (y * 100 + x) * 4;
            if (data[at] > 200 && data[at + 1] < 100) { l = Math.min(l, x); t = Math.min(t, y); r = Math.max(r, x + 1); b = Math.max(b, y + 1); }
          }
          return [l, t, r - l, b - t];
        });
      })()`);
      return { loads, places };
    });
    // `onLoad` reports the file's pixels, and a source loads once per change of it.
    assert.equal(loads,
      '0:120x90 11:120x90 11:40x30 12:120x90 14:120x90 18:120x90 1:120x90 2:120x90 3:120x90 4:120x90 5:120x90 6:60x45 7:40x30 8:40x30 9:120x90');
    assert.deepEqual(Object.fromEntries(Object.keys(expected).map((name, i) => [name, places[i]])), expected);
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});
