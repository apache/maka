import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

let chromium;
try { execFileSync('chromium', ['--version'], { stdio: 'ignore' }); chromium = 'chromium'; } catch {}

// #4612: the keyboard passes over everything in a disabled view, as the
// core's Tab order and Linux do, not only over a disabled control.
test('Tab and focus() pass over the stops in a disabled view', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-disabled-tab-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body>
    <script type="module">
      import { Player } from '${module}';
      try {
        let ids=10;
        const view=(parent, props={})=>{ const el=document.createElement('div'); el._id=ids++; el._props=props; el._frame=[0,0,100,30]; el.textContent=' '; parent.append(el); return el; };
        const player=Object.create(Player.prototype);
        player.call=()=>{}; player.event=()=>{};
        const root=document.createElement('div'); document.body.append(root); player.root=root;
        const button=(parent)=>{ const el=view(parent); el._pressable=true; el._button=true; player.updateFocusable(el); return el; };
        const input=(parent)=>{ const el=view(parent); el._kind='input'; el._field=document.createElement('input'); el.append(el._field); player.fieldStop(el); return el; };
        const outside=button(root), panel=view(root), inner=button(panel), field=input(panel), web=document.createElement('button'), after=button(root);
        web._id=ids++; web._props={}; web._frame=[0,0,10,10]; panel.append(web);
        const stops=()=>[...root.querySelectorAll('[tabindex="0"], input:not([tabindex]), button:not([tabindex])')];
        const expect=(want, what)=>{ const got=stops(); if (got.length!==want.length || got.some((s,i)=>s!==want[i])) throw Error(what+': '+got.map((s)=>s.outerHTML).join(' ')); };
        expect([outside, inner, field._field, web, after], 'enabled');
        // Disabled with the focus in it: the focus leaves, nothing inside is a stop.
        field._field.focus();
        if (document.activeElement!==field._field) throw Error('the field took no focus');
        panel._props={disabled:true}; player.keysOffChanged(panel);
        expect([outside, after], 'disabled');
        // Read as disabled too: it takes no focus, so the view's aria-disabled
        // no longer reaches it.
        if (inner.getAttribute('aria-disabled')!=='true') throw Error('a button in the disabled view is not read as disabled');
        if (panel.contains(document.activeElement)) throw Error('the focus stayed in the disabled view');
        // focus() (Command::Focus) does not reach in.
        player.focusPressable(inner);
        if (document.activeElement===inner) throw Error('focus() reached a button in the disabled view');
        player.views=new Map([[field._id, field]]);
        player.op_cmd([, field._id, 'focus']);
        if (document.activeElement===field._field) throw Error('focus() reached a field in the disabled view');
        // A stop added to the disabled view is none either.
        player.views.set(panel._id, panel);
        const late=document.createElement('div'); late._id=ids++; late._props={}; late._frame=[0,0,10,10]; late._pressable=true;
        player.updateFocusable(late);
        player.views.set(late._id, late);
        player.placeChild=(host, child, ref)=>host.insertBefore(child, ref); player.showHosted=()=>{}; player.readingChanged=()=>{};
        player.op_i([, panel._id, late._id, null]);
        if (late.tabIndex===0) throw Error('a stop added to the disabled view is one');
        if (late.getAttribute('aria-disabled')!=='true') throw Error('a button added to the disabled view is not read as disabled');
        // Enabled again: all of it is back.
        panel._props={}; player.keysOffChanged(panel);
        expect([outside, inner, field._field, web, late, after], 'enabled again');
        if (inner.hasAttribute('aria-disabled') || late.hasAttribute('aria-disabled')) throw Error('a button in the enabled view is read as disabled');
        player.focusPressable(inner);
        if (document.activeElement!==inner) throw Error('focus() did not reach the enabled button');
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
