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

test('a click with no pointer presses the view it lands on; the click of a press and an alert button press nothing more', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-click-browser-'));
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
        p.event = (id, kind) => heard.push(id + ' ' + kind);
        p.installInput();
        p.op_c(['c', 2, 'view']);
        p.root.append(p.view(2));
        p.op_f(['f', 2, 0, 0, 120, 40]);
        p.op_e(['e', 2, ['onPress']]);
        const button = p.view(2);

        // The browser's click() has no pointer (detail 0): it presses, once per call.
        button.click();
        check(heard.join() === '2 onPress', 'click(): ' + heard);
        heard.length = 0;
        button.click();
        button.click();
        check(heard.join() === '2 onPress,2 onPress', 'two click() calls: ' + heard);

        // The click that ends a pointer's press counts its clicks: the pointer pressed, the click adds nothing.
        heard.length = 0;
        button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
        check(heard.join() === '', 'the click of a press: ' + heard);

        // An alert's button answers its click() itself and takes the alert off the page before the click reaches
        // the root: the root, though it listens to presses, hears the answer only.
        p.op_e(['e', 1, ['onPress']]);
        p.dialog(7, 'Title', 'Message', ['OK'], ['default'], true, false);
        const ok = p.root.querySelector('[role="alertdialog"] button');
        check(ok, 'no alert button');
        heard.length = 0;
        ok.click();
        check(heard.join() === '1 onDialog', 'alert button: ' + heard);
        check(!p.root.querySelector('[role="alertdialog"]'), 'the alert stayed');
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});
