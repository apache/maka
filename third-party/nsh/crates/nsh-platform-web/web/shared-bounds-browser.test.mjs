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

async function runPageInChrome(url, timeoutMs = 10000) {
  const profile = await mkdtemp(join(tmpdir(), 'nsh-chrome-profile-'));
  const proc = spawn(chromium, [
    '--headless', '--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu',
    '--no-first-run', '--no-default-browser-check',
    '--remote-debugging-pipe',
    '--window-size=640,480',
    '--user-data-dir=' + profile,
    url,
  ], { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'] });

  let stderr = '';
  proc.stderr.on('data', (chunk) => {
    if (stderr.length < 16384) stderr += chunk.toString('utf8');
  });

  let nextId = 1;
  const pending = new Map();
  let buf = Buffer.alloc(0);
  let exited = false;
  let exitInfo = '';

  const rejectAll = (err) => {
    for (const { reject } of pending.values()) reject(err);
    pending.clear();
  };

  proc.on('error', (err) => {
    exited = true;
    exitInfo = err.message;
    rejectAll(err);
  });
  proc.on('exit', (code, signal) => {
    exited = true;
    exitInfo = `code=${code} signal=${signal}`;
    rejectAll(new Error(`chrome exited unexpectedly (${exitInfo})\n${stderr}`));
  });

  proc.stdio[4].on('data', (chunk) => {
    buf = Buffer.concat([buf, chunk]);
    for (let i; (i = buf.indexOf(0)) >= 0;) {
      const raw = buf.subarray(0, i).toString('utf8');
      buf = buf.subarray(i + 1);
      if (!raw) continue;
      const msg = JSON.parse(raw);
      if (msg.id && pending.has(msg.id)) {
        const { resolve, reject } = pending.get(msg.id);
        pending.delete(msg.id);
        msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
      }
    }
  });

  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    if (exited) {
      reject(new Error(`chrome already exited (${exitInfo})\n${stderr}`));
      return;
    }
    const id = nextId++;
    pending.set(id, { resolve, reject });
    const payload = sessionId ? { id, method, params, sessionId } : { id, method, params };
    proc.stdio[3].write(JSON.stringify(payload) + '\0');
  });

  try {
    const deadline = Date.now() + timeoutMs;
    let target;
    while (!target && Date.now() < deadline) {
      const { targetInfos } = await send('Target.getTargets');
      target = targetInfos.find((t) => t.type === 'page' && t.url.startsWith('file://'));
      if (!target) await new Promise((r) => setTimeout(r, 20));
    }
    if (!target) throw new Error(`timed out waiting for page target\n${stderr}`);

    const { sessionId } = await send('Target.attachToTarget', { targetId: target.targetId, flatten: true });
    let result = '';
    while (!result && Date.now() < deadline) {
      const evalResult = await send(
        'Runtime.evaluate',
        { expression: 'document.body?.dataset?.result || ""', returnByValue: true },
        sessionId,
      );
      if (evalResult.exceptionDetails) {
        throw new Error(`Runtime.evaluate exception: ${evalResult.exceptionDetails.text}`);
      }
      result = evalResult.result?.value || '';
      if (!result) await new Promise((r) => setTimeout(r, 25));
    }
    if (!result) throw new Error(`timed out waiting for data-result\n${stderr}`);
    return result;
  } finally {
    if (!exited) {
      await Promise.race([
        send('Browser.close').catch(() => {}),
        new Promise((r) => setTimeout(r, 500)),
      ]);
      if (!exited) proc.kill();
      await Promise.race([
        new Promise((r) => proc.once('exit', r)),
        new Promise((r) => setTimeout(r, 1000)),
      ]);
    }
    // Chrome helpers can still write to the profile right after exit.
    await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
}

test('sharedBounds fade_out finishes without crashing and restacking keeps iframes loaded', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-shared-bounds-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:400px; height:300px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      const tick = (ms = 50) => new Promise((r) => setTimeout(r, ms));
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [400, 300];
        p.root._id = 1;
        p.views.set(1, p.root);
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.reduceMotion = () => false;

        // 1. sharedBounds fade_out batch resets layoutAnimation.delete to null before batch end,
        // and the real 40ms Web Animation finishes and cleans up oldEl and its nested removed child.
        p.apply([
          ['c', 2, 'view'],
          ['c', 3, 'view'],
          ['c', 4, 'view'],
          ['c', 5, 'view'],
          ['i', 1, 2, null],
          ['i', 1, 3, null],
          ['i', 3, 5, null],
          ['i', 1, 4, null],
          ['f', 2, 0, 0, 100, 100],
          ['f', 3, 20, 20, 40, 40],
          ['f', 5, 0, 0, 20, 20],
          ['f', 4, 0, 0, 10, 10],
        ]);
        const oldEl = p.view(3);
        const otherEl = p.view(4);
        const childEl = p.view(5);
        const del = { duration: 40, delay: 0, easing: 'linear', property: 'opacity' };
        const upd = { duration: 40, delay: 0, easing: 'linear', property: 'opacity' };
        p.apply([
          ['la', null, upd, del],
          ['f', 3, 60, 60, 80, 80],
          ['r', 3],
          ['r', 5],
          ['la', null, null, null],
          ['r', 4],
        ]);
        check(otherEl.parentNode === null, 'finishRemovals() did not detach non-animated removal');
        check(oldEl._dying instanceof Animation, 'fade_out view did not start a Web Animation');
        check(oldEl.parentNode === p.root, 'fade_out view detached before animation ended');
        check(childEl.parentNode === oldEl && childEl._leftWith === oldEl, 'nested removed child did not stay with fade_out view');

        const dyingAnim = oldEl._dying;
        await dyingAnim.finished;
        const deadline = performance.now() + 2000;
        while ((oldEl.parentNode !== null || oldEl._dying !== false) && performance.now() < deadline) {
          await tick(10);
        }
        check(oldEl.parentNode === null, 'fade_out view was not removed after natural animation finish');
        check(oldEl._dying === false, 'fade_out view kept _dying after finish');
        check(oldEl.style.pointerEvents === '', 'fade_out view kept pointerEvents: none');
        check(childEl.parentNode === null, 'nested removed child was not removed after finish');
        check(childEl._leftWith === null, 'nested removed child kept _leftWith after finish');

        // 2. Restacking (lift + settle + cross-parent reparenting) with moveBefore keeps WebView & custom-component iframes loaded.
        const token = 'alive-' + Math.random().toString(36).slice(2);
        let webLoads = 0;
        let sceneLoads = 0;
        let resolveWeb, resolveScene;
        const pWeb = new Promise((r) => { resolveWeb = r; });
        const pScene = new Promise((r) => { resolveScene = r; });
        p.registerComponent('test/scene', () => {
          const el = document.createElement('div');
          const iframe = document.createElement('iframe');
          iframe.addEventListener('load', () => { sceneLoads++; resolveScene(); });
          iframe.srcdoc = '<!doctype html><script>window.__stateToken = ' + JSON.stringify(token) + ';<\\/script>';
          el.append(iframe);
          return { element: el };
        });
        p.apply([
          ['c', 10, 'view'],
          ['c', 11, 'view'],
          ['c', 12, 'web'],
          ['c', 13, 'view'],
          ['c', 14, 'view'],
          ['c', 15, 'view'],
          ['i', 1, 10, null],
          ['i', 10, 11, null],
          ['i', 11, 12, null],
          ['i', 10, 13, null],
          ['i', 13, 14, null],
          ['i', 10, 15, null],
        ]);

        const webFrame = p.view(12)._frameEl;
        webFrame.addEventListener('load', () => { webLoads++; resolveWeb(); });
        p.apply([
          ['web', 12, null, '<!doctype html><p>web</p>', null, null, null, true, false],
          ['comp', 14, 'test/scene'],
        ]);
        const sceneFrame = p.view(14).querySelector('iframe');
        check(webFrame && sceneFrame, 'missing test iframes');
        await Promise.all([pWeb, pScene]);
        check(webLoads === 1, 'unexpected initial webLoads: ' + webLoads);
        check(sceneLoads === 1, 'unexpected initial sceneLoads: ' + sceneLoads);
        check(sceneFrame.contentWindow.__stateToken === token, 'missing initial scene state token');

        const host = p.view(10);
        check(typeof host.moveBefore === 'function', 'expected browser moveBefore support');
        const branchWeb = p.view(11);
        const branchScene = p.view(13);
        const sibling = p.view(15);

        // Lift branchWeb to top, settle it back before branchScene, then lift and settle branchScene.
        p.apply([['i', 10, 11, null]]);
        check(host.lastElementChild === branchWeb, 'branchWeb not lifted to top');
        p.apply([['i', 10, 11, 13]]);
        check(branchWeb.nextElementSibling === branchScene, 'branchWeb not settled back');
        p.apply([['i', 10, 13, null]]);
        check(host.lastElementChild === branchScene, 'branchScene not lifted to top');
        p.apply([['i', 10, 13, 15]]);
        check(branchScene.nextElementSibling === sibling, 'branchScene not settled back');

        // Cross-parent reparenting within the document (as in sharedBounds fade_out holder lookup).
        p.apply([['i', 1, 13, null]]);
        check(p.root.lastElementChild === branchScene, 'branchScene not reparented');
        p.apply([['i', 10, 13, 15]]);
        check(branchScene.nextElementSibling === sibling, 'branchScene not restored to host');

        await tick(100);
        check(webLoads === 1, 'moveBefore restack reloaded WebView iframe: ' + webLoads);
        check(sceneLoads === 1, 'moveBefore restack reloaded scene iframe: ' + sceneLoads);
        check(sceneFrame.contentWindow.__stateToken === token, 'moveBefore restack lost scene iframe state');

        // 3. Fallback without moveBefore:
        // 3a: restacking an iframe branch across non-focused, non-iframe siblings preserves both iframes.
        Object.defineProperty(host, 'moveBefore', { value: undefined, configurable: true });
        p.apply([['i', 10, 13, null]]);
        check(host.lastElementChild === branchScene, 'fallback did not lift branchScene');
        p.apply([['i', 10, 13, 15]]);
        check(branchScene.nextElementSibling === sibling, 'fallback did not settle branchScene');
        await tick(100);
        check(webLoads === 1, 'fallback restack reloaded WebView iframe: ' + webLoads);
        check(sceneLoads === 1, 'fallback restack reloaded scene iframe: ' + sceneLoads);
        check(sceneFrame.contentWindow.__stateToken === token, 'fallback restack lost scene iframe state');

        // 3b: focus takes priority over iframes in both conflict directions without moveBefore.
        const input = document.createElement('input');
        sibling.append(input);
        input.focus();
        check(document.activeElement === input, 'input did not take focus in headless Chrome');
        let blurs = 0;
        input.addEventListener('blur', () => { blurs++; });

        // Focused sibling crossing iframe branch.
        p.apply([['i', 10, 15, 13]]);
        check(sibling.nextElementSibling === branchScene, 'focused sibling not moved before branchScene');
        p.apply([['i', 10, 15, null]]);
        check(host.lastElementChild === sibling, 'focused sibling not moved back after branchScene');
        check(document.activeElement === input, 'focused sibling lost activeElement crossing iframe');
        check(blurs === 0, 'focused sibling fired blur crossing iframe: ' + blurs);

        // Iframe branch crossing focused sibling.
        p.apply([['i', 10, 13, null]]);
        check(host.lastElementChild === branchScene, 'iframe branch not moved after focused sibling');
        p.apply([['i', 10, 13, 15]]);
        check(branchScene.nextElementSibling === sibling, 'iframe branch not moved back before focused sibling');
        check(document.activeElement === input, 'focused sibling lost activeElement when iframe crossed it');
        check(blurs === 0, 'focused sibling fired blur when iframe crossed it: ' + blurs);

        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + (e?.stack || e?.message || e); }
    </script>`);
    const result = await runPageInChrome(pathToFileURL(join(dir, 'index.html')).href);
    assert.equal(result, 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a shared element move clips its children, scales them on request, and lets go when it ends', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-shared-resize-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; } #app { width:400px; height:300px; }</style>
    <div id="app"></div>
    <script type="module">
      import { Player } from '${module}';
      const check = (ok, message) => { if (!ok) throw Error(message); };
      const close = (a, b) => Math.abs(a - b) < 0.5;
      // Ends the card's move: its \`finish\` event comes after this turn.
      const settle = async (el) => {
        const a = el._frameAnimation;
        a.finish();
        await a.finished;
        const deadline = performance.now() + 2000;
        while (el._contentRun && performance.now() < deadline) await new Promise((r) => setTimeout(r, 10));
      };
      try {
        const p = new Player(document.querySelector('#app'), { history: false });
        p.size = [400, 300];
        p.root._id = 1;
        p.views.set(1, p.root);
        p.wasm = new Proxy({}, { get: () => () => -1 });
        p.call = (f) => f(p.wasm);
        p.reduceMotion = () => false;
        p.apply([
          ['c', 2, 'view'],
          ['c', 3, 'view'],
          ['i', 1, 2, null],
          ['i', 2, 3, null],
          ['f', 2, 0, 0, 100, 50],
          ['f', 3, 200, 100, 0, 0],
        ]);
        const card = p.view(2);
        const child = p.view(3);
        const t = { duration: 1000, delay: 0, easing: 'linear', property: 'opacity' };
        // Clip: the move clips the children, and no child animates.
        p.apply([
          ['la', null, null, null],
          ['f', 2, 0, 0, 100, 50],
          ['fc', 2, 0, 200, 200],
          ['la', null, t, null],
          ['f', 2, 0, 0, 200, 200],
          ['la', null, null, null],
        ]);
        check(card.classList.contains('nsh-move-clip'), 'the move did not clip');
        check(getComputedStyle(card).overflow === 'clip', 'overflow is ' + getComputedStyle(card).overflow);
        check(child.getAnimations().length === 0, 'a clipping move animated a child');
        await settle(card);
        check(!card.classList.contains('nsh-move-clip'), 'the clip outlived the move');

        // Scale: content laid out at 200 x 200 in bounds growing from 100 x 50.
        p.apply([
          ['la', null, null, null],
          ['f', 2, 0, 0, 100, 50],
          ['f', 3, 200, 100, 0, 0],
          ['fc', 2, 1, 200, 200],
          ['la', null, t, null],
          ['f', 2, 0, 0, 200, 200],
          ['la', null, null, null],
        ]);
        const [a] = child.getAnimations();
        check(a, 'a scaling move did not animate its child');
        a.pause();
        a.currentTime = 0;
        const cs = getComputedStyle(child);
        // At the start: 100 / 200 = 0.5, the content 100 high centered in 50.
        check(close(parseFloat(cs.scale), 0.5), 'scale ' + cs.scale);
        const box = child.getBoundingClientRect();
        const app = card.getBoundingClientRect();
        check(close(box.left - app.left, 100) && close(box.top - app.top, 50 - 25),
          'child at ' + [box.left - app.left, box.top - app.top]);
        await settle(card);
        check(child.getAnimations().length === 0, 'the scale outlived the move');
        check(!card.classList.contains('nsh-move-clip'), 'the clip outlived the scaling move');

        // A frame that does not animate drops what was said for it.
        p.apply([
          ['fc', 2, 1, 200, 200],
          ['f', 2, 0, 0, 120, 120],
        ]);
        check(!card.classList.contains('nsh-move-clip'), 'a frame that does not animate clipped');
        check(p.frameContent === null, 'the pending content outlived its frame');
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + (e?.stack || e?.message || e); }
    </script>`);
    const result = await runPageInChrome(pathToFileURL(join(dir, 'index.html')).href);
    assert.equal(result, 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('an inset shadow inside a border fades in and out, and shows under an effect', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-inset-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const sheet=document.createElement('style'); sheet.textContent=KEYFRAMES; document.head.append(sheet);
        const player=Object.create(Player.prototype);
        player.heldClasses=new Set(); player.classPrefix='nsh-p1-'; player.updateAsleep=()=>{};
        const border='border:5px solid #000;', moves='transition:box-shadow 100s linear;';
        const css={ view:'opacity:1;', plain:border+moves, ring:border+'box-shadow:inset 0 0 0 9px #f00;'+moves,
          still:border, stillRing:border+'box-shadow:inset 0 0 0 9px #f00;' };
        for (const name in css) player.op_css(['css','nsh-t-'+name,css[name]]);
        const el=document.createElement('div'); el.className='nsh-v'; el._kind='view'; el._animation={};
        el.style.cssText='width:100px;height:60px;'; document.body.append(el);
        player.views=new Map([[1,el]]);
        const style=(name)=>{ player.batchCount=(player.batchCount??0)+1; player.op_s(['s',1,'nsh-t-view','nsh-t-'+name,null,null]); };
        const fades=()=>(el._inset?.getAnimations() ?? []).filter((a)=>a.transitionProperty==='box-shadow');
        // The view comes with its shadow: nothing to fade from.
        style('ring');
        if (fades().length) throw Error('the first style faded');
        // It goes: from the whole shadow.
        style('plain');
        let [fade]=fades();
        if (!fade) throw Error('it went at once');
        fade.finish();
        if (getComputedStyle(el._inset).boxShadow.includes('9px')) throw Error('it stays');
        // Without a transition it goes and comes at once.
        style('still');
        if (el._inset) throw Error('its box stays');
        style('stillRing');
        if (fades().length) throw Error('it came with a fade');
        style('still');
        // It comes into a border already shown: from none.
        style('plain'); style('ring');
        [fade]=fades();
        if (!fade) throw Error('it came at once');
        if (fade.effect.getKeyframes()[0].boxShadow!=='none') throw Error('it came from '+fade.effect.getKeyframes()[0].boxShadow);
        // An effect's canvas draws the border, and no shadows.
        el.classList.add('nsh-fx');
        const seen=(box)=>getComputedStyle(box).opacity;
        if (seen(el._inset)+seen(el._border)!=='10') throw Error('under an effect: '+seen(el._inset)+seen(el._border));
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});
