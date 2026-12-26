import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

let chromium;
try { execFileSync('chromium', ['--version'], { stdio: 'ignore' }); chromium = 'chromium'; } catch {}
test('alert and action sheet buttons keep 4.5:1 text contrast with the desktop and phone idioms, light and dark, at rest and focused', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-dialog-contrast-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body style="margin:0">
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const sheet=new CSSStyleSheet(); sheet.replaceSync(KEYFRAMES); document.adoptedStyleSheets=[sheet];
        // An rgba() as [r, g, b, a], channels 0-255.
        const rgba=(css)=>{ const m=css.match(/[\\d.]+/g).map(Number); return [m[0], m[1], m[2], m.length>3 ? m[3] : 1]; };
        const over=(top, under)=>top.slice(0, 3).map((c, i)=>c*top[3]+under[i]*(1-top[3])).concat(1);
        const lum=(c)=>{ const [r, g, b]=c.slice(0, 3).map((v)=>{ v/=255; return v<=0.04045 ? v/12.92 : ((v+0.055)/1.055)**2.4; }); return 0.2126*r+0.7152*g+0.0722*b; };
        const ratio=(a, b)=>{ const [x, y]=[lum(a), lum(b)].sort((p, q)=>q-p); return (x+0.05)/(y+0.05); };
        // What a button's text is drawn on: every background from the opaque root up, composited.
        const fill=(el)=>{ const chain=[]; for (let n=el; n && n!==document.body; n=n.parentElement) chain.unshift(n); return chain.reduce((under, n)=>over(rgba(getComputedStyle(n).backgroundColor), under), [0, 0, 0, 0]); };
        const failures=[];
        for (const idiom of ['desktop', 'phone']) for (const dark of [false, true]) for (const sheet of [false, true]) {
          // The page under the dimmed backdrop: white in light, black in dark.
          const root=document.createElement('div');
          root.className='nsh-root';
          root.style.cssText='position:fixed;inset:0;background:'+(dark ? '#000' : '#fff');
          document.body.append(root);
          const player=Object.create(Player.prototype);
          Object.assign(player, { root, idiom, classPrefix: 'nsh-', appearance: dark ? 2 : 1, reducedMotion: null, dialogs: [],
            scopeFocus() {}, releaseFrame() {}, event() {} });
          player.updateRootClasses();
          player.dialog(1, 'Delete this item?', 'This cannot be undone.', ['Cancel', 'Keep', 'Delete'], ['cancel', 'default', 'destructive'], true, sheet);
          const where=idiom+(dark ? ' dark' : ' light')+(sheet ? ' sheet' : ' alert');
          const buttons=root.querySelectorAll('button');
          if (buttons.length!==3) throw Error(where+' drew '+buttons.length+' buttons');
          for (const b of buttons) for (const focused of [false, true]) {
            if (focused) b.focus(); else b.blur();
            if (b.matches(':focus-visible')!==focused) throw Error(where+' '+b.textContent+(focused ? ' not' : '')+' focus-visible');
            const ink=rgba(getComputedStyle(b).color);
            const under=fill(b);
            const r=ratio(over(ink, under), under);
            if (r < 4.5) failures.push(where+' '+b.textContent+(focused ? ' focused' : '')+': '+r.toFixed(2));
          }
          root.remove();
        }
        document.body.dataset.result=failures.length ? 'failed: '+failures.join('; ') : 'passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});
