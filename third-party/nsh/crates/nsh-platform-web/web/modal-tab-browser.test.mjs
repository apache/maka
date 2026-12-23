import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

let chromium;
try { execFileSync('chromium', ['--version'], { stdio: 'ignore' }); chromium = 'chromium'; } catch {}
test('Tab wraps around inside the newest modal', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-modal-tab-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body>
    <script type="module">
      import { Player } from '${module}';
      try {
        const root=document.createElement('div'), screen=document.createElement('div'), modal=document.createElement('div');
        const stop=(parent, name)=>{ const el=document.createElement('div'); el.tabIndex=0; el.id=name; el.textContent=name; parent.append(el); return el; };
        stop(screen,'behind'); const first=stop(modal,'first'), second=stop(modal,'second');
        modal._kind='modal'; root.append(screen, modal); document.body.append(root);
        const player=Object.create(Player.prototype); player.root=root;
        first.focus();
        if (player.trapTab(false, first)) throw Error('Tab inside the modal was taken');
        second.focus();
        if (!player.trapTab(false, second) || document.activeElement!==first) throw Error('Tab did not wrap: '+document.activeElement.id);
        if (!player.trapTab(true, first) || document.activeElement!==second) throw Error('Shift+Tab did not wrap: '+document.activeElement.id);
        document.getElementById('behind').focus();
        if (!player.trapTab(false, document.activeElement) || document.activeElement!==first) throw Error('focus behind not pulled in');
        modal.remove();
        if (player.trapTab(false, document.activeElement)) throw Error('trapped without a modal');
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test("Tab goes through a shown overlay's content right after the view it follows", { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-overlay-tab-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body>
    <script type="module">
      import { Player } from '${module}';
      try {
        const div=(parent)=>{ const el=document.createElement('div'); parent.append(el); return el; };
        const stop=(parent, name)=>{ const el=div(parent); el.tabIndex=0; el.id=name; el.textContent=name; return el; };
        const root=div(document.body), screen=div(root);
        // A popover's trigger between two buttons; its content at the end of the root.
        const before=stop(screen,'before'), trigger=stop(screen,'trigger'), after=stop(screen,'after');
        const overlay=div(root), first=stop(overlay,'first'), second=stop(overlay,'second');
        overlay._tabAfter=6;
        const player=Object.create(Player.prototype);
        player.root=root; player.views=new Map([[6, trigger]]); player.tabAfters=new Set([overlay]);
        const tab=(from, back, moved, to)=>{
          from.focus();
          const took=player.overlayTab(back, document.activeElement);
          const where=(back ? 'Shift+Tab' : 'Tab')+' from '+from.id;
          if (took!==moved) throw Error(where+(moved ? ' was left to the browser' : ' was taken'));
          if (moved && document.activeElement!==to) throw Error(where+' went to '+document.activeElement.id);
        };
        tab(trigger, false, true, first);
        // Where the DOM's order is the same, the browser moves the focus.
        tab(before, false, false);
        tab(first, false, false);
        tab(second, true, false);
        tab(second, false, true, after);
        tab(first, true, true, trigger);
        tab(after, true, true, second);
        tab(trigger, true, false);
        // Out of the page from its last stop: past the overlay, until the
        // browser has moved the focus.
        tab(after, false, false);
        if (!overlay.inert) throw Error('the overlay is not passed over');
        await new Promise((resolve)=>setTimeout(resolve));
        if (overlay.inert) throw Error('the overlay stays inert');
        // In a modal, the focus wraps around in the same order.
        const modal=div(root), top=stop(modal,'top'), opener=stop(modal,'opener'), bottom=stop(modal,'bottom');
        const popup=div(modal), item=stop(popup,'item');
        modal._kind='modal'; popup._tabAfter=7; player.views.set(7, opener); player.tabAfters.add(popup);
        tab(opener, false, true, item);
        tab(bottom, false, true, top);
        tab(top, true, true, bottom);
        tab(item, true, true, opener);
        tab(item, false, true, bottom);
        tab(before, false, true, top);
        modal.remove(); overlay.remove();
        tab(trigger, false, false);
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('Tab keeps the tree order where zIndex moved a view after its sibling (#6276)', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-restack-tab-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body>
    <script type="module">
      import { Player } from '${module}';
      try {
        const views=new Map();
        const div=(parent, id)=>{ const el=document.createElement('div'); parent.append(el); views.set(id, el); return el; };
        const stop=(parent, id, name)=>{ const el=div(parent, id); el.tabIndex=0; el.id=name; el.textContent=name; return el; };
        const root=div(document.body, 1), start=stop(root, 2, 'start'), row=div(root, 3);
        const left=div(row, 4), rail=stop(left, 5, 'rail'), right=div(row, 6), page=stop(right, 7, 'page');
        const player=Object.create(Player.prototype); player.root=root; player.view=(id)=>views.get(id);
        player.topModal=()=>null;
        player.op_tord(['tord', [1, 2, 3, 4, 5, 6, 7]]);
        if (player.restacked) throw Error('restacked in tree order');
        rail.focus();
        if (player.overlayTab(false, rail)) throw Error('Tab taken while the DOM is in tree order');
        // The left column raised: the DOM puts it after its sibling.
        row.append(left);
        player.op_tord(['tord', [1, 2, 3, 4, 5, 6, 7]]);
        if (!player.restacked) throw Error('restack not seen');
        start.focus();
        if (!player.overlayTab(false, start) || document.activeElement!==rail) throw Error('Tab after start: '+document.activeElement.id);
        rail.focus();
        if (!player.overlayTab(false, rail) || document.activeElement!==page) throw Error('Tab after rail: '+document.activeElement.id);
        if (!player.overlayTab(true, page) || document.activeElement!==rail) throw Error('Shift+Tab after page: '+document.activeElement.id);
        if (!player.overlayTab(true, rail) || document.activeElement!==start) throw Error('Shift+Tab after rail: '+document.activeElement.id);
        // Out of the page from the last stop: past rail, which the DOM puts after page.
        page.focus();
        if (player.overlayTab(false, page) || !rail.inert) throw Error('Tab from the last stop did not pass rail');
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});
