// Parts made by name from a TSX entry on the web, end to end (#6538): the fixture app `tests/web/by-name` packaged
// for the web, whose entry imports `Shell` only, which makes `Page` (a sibling in its UI set) by name. The packaged
// page has `Page`'s part as a side module of its own, not in the main module, and loads it when `Shell` first makes
// `Page`: what `Page` shows appears, and the side module was fetched.
//
// Run: nsh package tests/web/by-name --target web -o <dir>, then
//   NSH_BY_NAME_SITE=<dir>/<the site> node --test crates/nsh-platform-web/web/by-name-browser.test.mjs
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
const site = process.env.NSH_BY_NAME_SITE;

const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm',
  '.json': 'application/json', '.css': 'text/css' };

/** Serves `root` on a free port. */
async function serve(root) {
  const server = createServer((req, res) => {
    let path = normalize(decodeURIComponent(new URL(req.url, 'http://x').pathname)).replace(/^(\.\.[/\\])+/, '');
    let file = join(root, path);
    if (existsSync(file) && statSync(file).isDirectory()) file = join(file, 'index.html');
    if (!existsSync(file)) { res.writeHead(404); res.end(); return; }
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
  const profile = mkdtempSync(join(tmpdir(), 'nsh-by-name-'));
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--window-size=800,600', '--remote-debugging-port=0',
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
    return await fn({ evaluate, until, logs, requests });
  } finally {
    proc.kill();
  }
}

/** The side module of `Page`'s part (`web::side_file_name` of `nsh_ui_set_fixture_by_name__<part>`). */
const SIDE = /"url":"([^"]*app-fixture-by-name--[^"]*\.wasm)"/i;

test('a TSX entry loads the part of its own UI set that Rust code makes a component of by name, when first made',
  // CI names its Chrome (`CHROME`): the test then runs, or fails without it.
  { skip: !process.env.CHROME && (!chromium || !site) && 'needs NSH_BY_NAME_SITE (a packaged tests/web/by-name) and a Chromium' }, async () => {
    const html = readFileSync(join(site, 'index.html'), 'utf8');
    const side = SIDE.exec(html);
    assert.ok(side, 'no side module for `Page`\'s part in index.html');
    const server = await serve(site);
    try {
      await withPage(`http://127.0.0.1:${server.address().port}/`, async ({ until, logs, requests }) => {
        await until("document.querySelector('[data-testid=page]')?.textContent === 'made by name'", '`Page`, made by name');
        const url = side[1].split('/').pop();
        assert.ok(requests.some((r) => r.endsWith(url)), `${url} was not fetched: ${requests.join(', ')}`);
        assert.ok(!logs.some((l) => /makes by name/.test(l ?? '')), `a warning: ${logs.join('\n')}`);
      });
    } finally {
      server.close();
    }
  });
