import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

let chromium;
try { execFileSync('chromium', ['--version'], { stdio: 'ignore' }); chromium = 'chromium'; } catch {}

test('entering a sticky track cancels the content-coordinate layout animation', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-scroll-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        for (const horizontal of [false,true]) {
          const list=document.createElement('div'), cell=document.createElement('div');
          list.className='nsh-v nsh-scroll'; cell.className='nsh-v';
          list.style.cssText='left:0;top:0;width:300px;height:200px;';
          list._id=1; list._kind='scroll'; list._horizontal=horizontal;
          list._content=horizontal?[2000,200]:[300,2000];
          cell._id=2; cell._kind='cell'; list.append(cell); document.body.append(list);
          const player=Object.create(Player.prototype); player.views=new Map([[1,list],[2,cell]]);
          const frame=position=>horizontal?[position,0,40,200]:[0,position,300,40];
          player.op_f(['f',2,...frame(400)]);
          player.layoutAnimation={update:{duration:100000,delay:0,easing:'linear'}};
          player.op_f(['f',2,...frame(500)]);
          const animation=cell._frameAnimation;
          if (!animation) throw Error('missing initial animation');
          animation.pause(); animation.currentTime=0;
          player.op_sticky(['sticky',1,[[2,500,1000]]]);
          if (horizontal) list.scrollLeft=600; else list.scrollTop=600;
          const rect=cell.getBoundingClientRect(), position=horizontal?rect.left:rect.top;
          if (Math.abs(position)>0.01) throw Error('sticky position: '+position);
          if (animation.playState!=='idle' || cell._frameAnimation) throw Error('animation still active');
          list.remove();
        }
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

test('a scroll view\'s content takes the reading order it has on screen', { skip: !chromium }, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-reading-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        if (!CSS.supports('reading-flow', 'source-order')) throw Error('unsupported');
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        // A list of its own each way, and a list in its parent's viewport:
        // a plain view whose props say its cells are read in screen order.
        for (const mode of ['vertical','horizontal','page']) {
          const horizontal=mode==='horizontal', page=mode==='page';
          const list=document.createElement('div');
          list.className=page?'nsh-v':'nsh-v nsh-scroll';
          list.style.cssText='left:0;top:0;width:300px;height:200px;';
          list._id=1; list._kind=page?'view':'scroll'; list._horizontal=horizontal; list._events=new Set();
          list._content=horizontal?[2000,200]:[300,2000];
          document.body.append(list);
          const player=Object.create(Player.prototype);
          player.views=new Map([[1,list]]); player.changedStacks=new Set(); player.removals=[];
          player.appearing=[]; player.disappearing=[];
          // Cells made for rows 0 to 3; rows 0 and 1 scrolled away and their
          // cells bound to rows 4 and 5; row 3's cell sticks.
          const rows=[[2,4],[4,5],[6,2],[8,3]];
          const frame=row=>horizontal?[row*40,0,40,200]:[0,row*40,300,40];
          for (const [id] of rows) {
            const cell=document.createElement('div'); cell.className='nsh-v'; cell._id=id; cell._kind='view';
            cell.tabIndex=0; player.views.set(id,cell);
          }
          if (page) player.apply([['vp',1,{pointerEvents:'auto',hitSlop:[0,0,0,0],role:'none',screenOrder:'vertical'}]]);
          player.apply(rows.flatMap(([id,row])=>[['i',1,id,null],['f',id,...frame(row)]]));
          if (list.style.readingFlow!=='source-order') throw Error('reading flow: '+list.style.readingFlow);
          if (!page) player.apply([['sticky',1,[[8,120,400]]]]);
          player.apply([['f',4,...frame(5)]]);
          const order=[...list.children].filter(c=>c._id!==undefined||c._list)
            .sort((a,b)=>Number(a.style.readingOrder)-Number(b.style.readingOrder))
            .map(c=>(c._list?c.firstElementChild:c)._id);
          if (order.join()!=='6,8,2,4' || (!page && !list.querySelector('.nsh-track'))) throw Error('reading order: '+order.join());
          // The DOM, which is the paint order, is left alone.
          const dom=[...list.querySelectorAll('[tabindex]')].map(c=>c._id);
          if (dom.join()!=='2,4,6,8') throw Error('dom order: '+dom.join());
          // Scrolling on binds the cell of row 4 to row 6: the cells that
          // stay keep the order they had, only the rebound one is written.
          const holder=id=>[...list.children].find(c=>(c._list?c.firstElementChild:c)._id===id);
          const kept=[6,8,4].map(id=>holder(id).style.readingOrder);
          player.apply([['f',2,...frame(6)]]);
          const after=[...list.children].filter(c=>c._id!==undefined||c._list)
            .sort((a,b)=>Number(a.style.readingOrder)-Number(b.style.readingOrder))
            .map(c=>(c._list?c.firstElementChild:c)._id);
          if (after.join()!=='6,8,4,2') throw Error('reading order after rebinding: '+after.join());
          if ([6,8,4].some((id,i)=>holder(id).style.readingOrder!==kept[i])) throw Error('kept cells were reordered');
          list.remove();
        }
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    const result = html.match(/data-result="([^"]*)"/)?.[1];
    // A browser without `reading-flow` keeps the DOM's order.
    if (result === 'failed: unsupported') t.skip('no reading-flow in this browser');
    else assert.equal(result, 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('the drawn scroll bar\'s thumb has no fade transition under reduced motion', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-bar-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        // A scroll view with the bar showBar draws, in a root that does and
        // one that doesn't reduce motion.
        const fade=reduce=>{
          const root=document.createElement('div'), list=document.createElement('div');
          const bar=document.createElement('div'), thumb=document.createElement('div');
          root.className=reduce?'nsh-root nsh-desktop nsh-reduce':'nsh-root nsh-desktop';
          list.className='nsh-v nsh-scroll'; bar.className='nsh-bar';
          bar.append(thumb); list.append(bar); root.append(list); document.body.append(root);
          list.style.cssText='transition:opacity 150ms;animation:nsh-pulse 1s infinite';
          const view=getComputedStyle(list);
          if (view.transitionDuration!=='0.15s' || view.animationName!=='nsh-pulse')
            throw Error('view motion overridden');
          const duration=getComputedStyle(thumb).transitionDuration;
          root.remove();
          return duration;
        };
        if (fade(false)!=='0.3s') throw Error('fade without reduced motion: '+fade(false));
        if (fade(true)!=='0s') throw Error('fade under reduced motion: '+fade(true));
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

test('a drawn scroll bar\'s thumb leaves no overflow once its view shrinks', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-bar-shrink-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        // Past the thumb's hold and fade (BAR_HOLD, BAR_FADE), on the page's virtual clock.
        const faded=()=>new Promise(r=>setTimeout(r,1100));
        // A long form scrolled on, its bar shown, then a short notice in a
        // smaller view: once with the bar faded before the view shrinks, once
        // while it still shows (it was drawn for the taller view).
        for (const [horizontal,fadeFirst] of [[false,true],[true,true],[false,false],[true,false]]) {
          const label=(horizontal?'horizontal':'vertical')+(fadeFirst?', faded first':', shown');
          const root=document.createElement('div'), list=document.createElement('div'), spacer=document.createElement('div');
          root.className='nsh-root nsh-desktop'; list.className='nsh-v nsh-scroll ' + (horizontal ? 'nsh-ox' : 'nsh-oy');
          spacer.className='nsh-spacer'; list.append(spacer); list._spacer=spacer;
          list._id=1; list._kind='scroll'; list._horizontal=horizontal; list._indicator=true;
          root.append(list); document.body.append(root);
          const player=Object.create(Player.prototype);
          player.views=new Map([[1,list]]); player.idiom='desktop'; player.root=root;
          const size=(view,content)=>{
            player.op_f(['f',1,0,0,...(horizontal?[view,300]:[300,view])]);
            player.op_scs(['scs',1,...(horizontal?[content,300]:[300,content])]);
          };
          size(600,800);
          if (horizontal) list.scrollLeft=200; else list.scrollTop=200;
          player.showBar(list);
          const thumb=list._bar?.firstChild;
          if (!thumb) throw Error(label+': no bar');
          // The first thumb shows at once.
          if (thumb.getAnimations().length) throw Error(label+': the first thumb fades in');
          let fadedIn=true;
          if (fadeFirst) {
            await faded();
            // Shown again, it comes back, fading in.
            player.showBar(list);
            if (getComputedStyle(thumb).display==='none') throw Error(label+': not shown again');
            // Checked after the scroll range below, which is what fails first without the take-away.
            fadedIn=thumb.getAnimations().length>0;
            await faded();
          }
          size(200,200);
          await faded();
          const [total,offset]=horizontal?[list.scrollWidth,list.scrollLeft]:[list.scrollHeight,list.scrollTop];
          if (total!==200 || offset!==0) throw Error(label+': scroll size '+total+', offset '+offset);
          if (!fadedIn) throw Error(label+': shown again without fading in');
          root.remove();
        }
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=10000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('fading edges mask the content, not the scroll bar, without growing the scrolled area', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-fade-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        for (const [horizontal, rtl] of [[false,false],[true,false],[true,true]]) {
          const label=(horizontal?'horizontal':'vertical')+(rtl?' rtl':'');
          const list=document.createElement('div');
          list.className='nsh-v nsh-scroll'; list.style.cssText='left:0;top:0;width:300px;height:200px;';
          if (rtl) list.dir='rtl';
          list._id=1; list._kind='scroll'; list._events=new Set(); list._applied=0;
          list._spacer=document.createElement('div'); list._spacer.className='nsh-spacer'; list.append(list._spacer);
          document.body.append(list);
          const player=Object.create(Player.prototype);
          player.views=new Map([[1,list]]); player.root={dir:rtl?'rtl':'ltr'};
          player.wasm={nsh_scroll:()=>undefined};
          player.op_sc(['sc',1,horizontal,true,false,false]);
          // Ten 100-point cells, right to left running left from the right edge.
          for (let i=0;i<10;i++) {
            const cell=document.createElement('div'); cell.className='nsh-v'; cell._id=2+i;
            const at=horizontal&&rtl?300-100*(i+1):100*i;
            cell.style.cssText=horizontal?'left:'+at+'px;top:0;width:100px;height:200px':'left:0;top:'+at+'px;width:300px;height:100px';
            list.append(cell);
          }
          player.op_f(['f',1,0,0,300,200]);
          player.op_scs(['scs',1,...(horizontal?[1000,200]:[300,1000])]);
          player.op_sbh(['sbh',1,{enabled:true,snapOffsets:[],minZoom:1,maxZoom:1,fade:[40,40],bar:[0,0,0,0]}]);
          const layer=list._layer;
          if (!layer || layer.parentNode!==list) throw Error(label+': no content layer');
          if (getComputedStyle(list).maskImage!=='none') throw Error(label+': the scroll view itself is masked');
          if (!getComputedStyle(layer).maskImage.includes('gradient')) throw Error(label+': the content is not masked');
          const [total,cross]=horizontal?[list.scrollWidth,list.scrollHeight]:[list.scrollHeight,list.scrollWidth];
          if (total!==1000 || cross>300) throw Error(label+': scrolled area '+total+' x '+cross);
          // The cells stay where their frames put them.
          const first=list.children[[...list.children].indexOf(layer)].firstElementChild.getBoundingClientRect();
          if (first.left!==(horizontal&&rtl?200:0) || first.top!==0) throw Error(label+': a cell moved to '+first.left+','+first.top);
          list.remove();
        }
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
