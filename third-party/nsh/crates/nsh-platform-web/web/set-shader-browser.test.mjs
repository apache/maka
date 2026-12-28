// Shaders that only Rust code of an app's own UI set shows, in a TSX entry's web package, end to end: the fixture app
// `tests/web/set-shader`, whose entry shows none, packaged for the web. The main module has no shader gate; the page
// loads it with the part that shows a shader, made by name or imported by a chunk, and before that part's gate runs:
// the first frame draws, and follows its animated uniform. A download that fails shows no part, until a later try.
//
// Run: nsh package tests/web/set-shader --target web -o <dir>, then
//   NSH_SET_SHADER_SITE=<dir>/<the site> node --test crates/nsh-platform-web/web/set-shader-browser.test.mjs
// Skipped without a site or a Chromium, unless `CHROME` names one.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import test from 'node:test';

const chromium = [process.env.CHROME, 'chromium', 'chromium-browser', 'google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'].filter(Boolean).find((name) => {
  try { execFileSync(name, ['--version'], { stdio: 'ignore' }); return true; } catch { return false; }
});
const site = process.env.NSH_SET_SHADER_SITE;

const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm',
  '.json': 'application/json', '.css': 'text/css' };

/** Serves `root` on a free port; `refused(path)` answers 404. */
async function serve(root, refused = () => false) {
  const server = createServer((req, res) => {
    let path = normalize(decodeURIComponent(new URL(req.url, 'http://x').pathname)).replace(/^(\.\.[/\\])+/, '');
    let file = join(root, path);
    if (existsSync(file) && statSync(file).isDirectory()) file = join(file, 'index.html');
    if (!existsSync(file) || refused(path)) { res.writeHead(404); res.end(); return; }
    res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream' });
    res.end(readFileSync(file));
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return server;
}

/** The port `proc` picked, from its profile once it is up: a browser not in the disk cache takes over 10 s on CI. */
async function devToolsPort(proc, profile, timeout = 60000) {
  let failed;
  proc.once('error', (e) => { failed = e.message; });
  proc.once('exit', (code, signal) => { failed = `exited with ${signal ?? code} as it started`; });
  const file = join(profile, 'DevToolsActivePort');
  for (const end = Date.now() + timeout; ;) {
    const lines = existsSync(file) ? readFileSync(file, 'utf8').split('\n') : [];
    if (lines.length > 1) return lines[0];
    if (failed) throw Error(`${chromium} ${failed}`);
    if (Date.now() > end) throw Error(`${chromium} did not start in ${timeout / 1000} s`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

/** A headless Chromium on `url`, driven over the DevTools protocol. */
async function withPage(url, fn) {
  const profile = mkdtempSync(join(tmpdir(), 'nsh-set-shader-'));
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--window-size=800,600', '--enable-unsafe-swiftshader', '--remote-debugging-port=0',
    '--user-data-dir=' + profile, 'about:blank'], { stdio: 'ignore' });
  try {
    const port = await devToolsPort(proc, profile);
    const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
    await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
    let next = 0;
    const waiting = new Map();
    const logs = [];
    const requests = [];
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); }
      else if (d.method === 'Runtime.consoleAPICalled') logs.push(d.params.args.map((a) => a.value ?? a.description).join(' '));
      else if (d.method === 'Network.requestWillBeSent') requests.push(d.params.request.url);
      else if (d.method === 'Runtime.exceptionThrown') logs.push(d.params.exceptionDetails.exception?.description);
    };
    const send = (method, params = {}) => new Promise((r) => {
      const id = ++next;
      waiting.set(id, r);
      ws.send(JSON.stringify({ id, method, params }));
    });
    await send('Runtime.enable');
    await send('Network.enable');
    await send('Page.enable');
    await send('Page.navigate', { url });
    const evaluate = async (expression) => {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (r.result.exceptionDetails) throw Error(r.result.exceptionDetails.exception?.description ?? 'evaluate');
      return r.result.result.value;
    };
    const until = async (expression, what, timeout = 20000) => {
      const end = Date.now() + timeout;
      for (;;) {
        const value = await evaluate(expression);
        if (value) return value;
        if (Date.now() > end) throw Error(`timed out waiting for ${what}; console:\n${logs.join('\n')}`);
        await new Promise((r) => setTimeout(r, 100));
      }
    };
    const press = async (id) => {
      const at = await until(`(() => {
        const r = document.querySelector('[data-testid=${id}]')?.getBoundingClientRect();
        return r?.width ? [r.x + r.width / 2, r.y + r.height / 2] : null;
      })()`, id);
      for (const type of ['mousePressed', 'mouseReleased'])
        await send('Input.dispatchMouseEvent', { type, x: at[0], y: at[1], button: 'left', clickCount: 1 });
    };
    return await fn({ evaluate, until, press, logs, requests });
  } finally {
    proc.kill();
  }
}

const GATE = 'nsh_feature_shader';
const SHADERS = /nsh-shader\.[^/]*\.wasm$/;
// CI names its Chrome (`CHROME`): the tests then run, or fail without it.
const options = {
  skip: !process.env.CHROME && (!chromium || !site) && 'needs NSH_SET_SHADER_SITE (a packaged tests/web/set-shader) and a Chromium',
};

/** The colour in the middle of the shader in the view `id`, `[r, g, b, a]`; null while it has no canvas. */
const colour = (id) => `(() => {
  const from = document.querySelector('[data-testid=${id}] canvas');
  if (!from?.width) return null;
  const to = document.createElement('canvas').getContext('2d');
  to.drawImage(from, from.width >> 1, from.height >> 1, 1, 1, 0, 0, 1, 1);
  return [...to.getImageData(0, 0, 1, 1).data];
})()`;

/** Waits for the fill in the view `id`: drawn (its green and `blue`), and its red moving with the uniform. */
async function draws({ until }, id, blue) {
  await until(`document.querySelector('[data-testid=${id}]')?.textContent === 'drawn'`, `the first frame of ${id}`);
  const [red, ...rest] = await until(`(() => { const c = ${colour(id)}; return c?.[3] ? c : null; })()`, `the picture of ${id}`);
  assert.deepEqual(rest, [255, blue, 255], `the picture of ${id}`);
  await until(`${colour(id)}[0] !== ${red}`, `the animated uniform of ${id}`);
}

test('the entry of an app whose shaders its UI set shows later has none in its main module', options, async () => {
  const html = readFileSync(join(site, 'index.html'), 'utf8');
  const main = /"wasm":"(nsh\.[^"]*\.wasm)"/.exec(html);
  assert.ok(main, 'no main module in index.html');
  const module = await WebAssembly.compile(readFileSync(join(site, main[1])));
  const exported = WebAssembly.Module.exports(module).map((e) => e.name);
  assert.ok(exported.includes('nsh_feature_app_parts') && !exported.includes(GATE));
});

for (const [id, blue, how] of [['named', 0, 'Rust code makes by name'], ['later', 255, 'a chunk imports']])
  test(`shaders load with, and before, a part ${how}`, options, async () => {
    const server = await serve(site);
    try {
      await withPage(`http://127.0.0.1:${server.address().port}/`, async (page) => {
        await page.until("document.querySelector('[data-testid=open-later]')", 'the entry');
        assert.ok(!page.requests.some((r) => SHADERS.test(r)), `the entry loads shaders: ${page.requests.join(', ')}`);
        await page.press(`open-${id}`);
        await draws(page, id, blue);
        assert.equal(page.requests.filter((r) => SHADERS.test(r)).length, 1);
        assert.deepEqual(page.logs, []);
      });
    } finally {
      server.close();
    }
  });

test('a part whose shaders fail to download shows once they load', options, async () => {
  let failing = true;
  const server = await serve(site, (path) => failing && SHADERS.test(path));
  try {
    await withPage(`http://127.0.0.1:${server.address().port}/`, async (page) => {
      await page.press('open-named');
      for (let i = 0; i < 100 && !page.logs.length; i++) await new Promise((r) => setTimeout(r, 50));
      // The part does not run without them; the rest of the page does.
      assert.ok(page.requests.some((r) => SHADERS.test(r)) && page.logs.length, 'the failure is not reported');
      assert.equal(await page.evaluate("document.querySelector('[data-testid=named]')"), null);
      failing = false;
      await page.evaluate("dispatchEvent(new Event('online')), 0");
      await draws(page, 'named', 0);
    });
  } finally {
    server.close();
  }
});
