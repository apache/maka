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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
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
          if (getComputedStyle(list).readingFlow!=='source-order') throw Error('reading flow: '+getComputedStyle(list).readingFlow);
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    const result = html.match(/data-result="([^"]*)"/)?.[1];
    // A browser without `reading-flow` keeps the DOM's order.
    if (result === 'failed: unsupported') t.skip('no reading-flow in this browser');
    else assert.equal(result, 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a drawn scroll bar\'s thumb leaves no overflow once its view shrinks', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-bar-shrink-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>html, body { margin:0; height:100%; }</style>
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a scroll view\'s border stays on its edges as its content scrolls', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-scroll-border-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }
      .b { border:6px solid blue; border-radius:20px; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        const box=(className,parent)=>{ const e=document.createElement('div'); e.className=className; parent.append(e); return e; };
        for (const desktop of [true,false]) for (const dir of ['ltr','rtl']) for (const axis of ['nsh-ox','nsh-oy','nsh-oxy']) {
          const label=[desktop?'desktop':'phone',dir,axis].join(' ');
          const root=box('nsh-root'+(desktop?' nsh-desktop':''),document.body); root.dir=dir; root.style.height='300px';
          const list=box('nsh-v nsh-scroll '+axis,root), spacer=box('nsh-spacer',list);
          list.dir=dir; list._id=1; list._kind='scroll'; list._spacer=spacer; list._indicator=true;
          list._horizontal=axis==='nsh-ox';
          const cell=box('nsh-v',list); cell._id=2; cell._kind='cell';
          const border=box('nsh-border b',list); list._border=border; list._borderOver=true;
          const player=Object.create(Player.prototype);
          player.views=new Map([[1,list],[2,cell]]); player.idiom=desktop?'desktop':'phone'; player.root=root;
          const size=(w,h,cw,ch)=>{ player.op_f(['f',1,10,20,w,h]); player.op_f(['f',2,0,0,cw,ch]); player.op_scs(['scs',1,cw,ch]); };
          const [cw,ch]=[axis==='nsh-oy'?200:900,axis==='nsh-ox'?100:900];
          const placed=(what)=>{
            // On the view's edges, but for a scroll bar of the browser's.
            const a=list.getBoundingClientRect(), b=border.getBoundingClientRect();
            const want=[a.left+list.clientLeft,a.top+list.clientTop,list.clientWidth,list.clientHeight], is=[b.left,b.top,b.width,b.height];
            if (want.some((v,i)=>Math.abs(v-is[i])>0.01)) throw Error(label+' '+what+': '+is+' is not '+want);
          };
          size(200,100,cw,ch);
          placed('at the start');
          if (list.scrollWidth>Math.max(cw,list.clientWidth) || list.scrollHeight>Math.max(ch,list.clientHeight)) throw Error(label+': the border scrolls');
          for (const by of [130.5,1e6]) {
            list.scrollLeft=by; list.scrollTop=by;
            if (!list.scrollLeft && !list.scrollTop) throw Error(label+': not scrolled');
            placed('scrolled by '+by);
            // Presses on the border reach the content under it.
            if (document.elementFromPoint(100,22)!==cell) throw Error(label+': no press at the edge');
          }
          // Smaller, with nothing to scroll.
          size(120.5,60.5,50,40);
          if (list.scrollLeft || list.scrollTop || list.scrollWidth>121 || list.scrollHeight>61) throw Error(label+': still scrolls');
          root.remove();
        }
        // Over the sticky cells and a pinned bar.
        const list=box('nsh-v nsh-scroll nsh-oy nsh-sticky',document.body);
        for (const z of [5,6]) box('nsh-track',list).style.cssText='left:0;top:0;width:100px;height:100px;z-index:'+z;
        const border=box('nsh-border b',list);
        list.style.cssText='left:0;top:0;width:100px;height:100px'; border.style.pointerEvents='auto';
        if (document.elementFromPoint(50,2)!==border) throw Error('a sticky cell is over the border');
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
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a right-to-left app scrolls and pins what the core placed from the left', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-rtl-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        const root=document.createElement('div'); root.className='nsh-root'; root.dir='rtl'; document.body.append(root);
        for (const horizontal of [false,true]) {
          const label=horizontal?'horizontal':'vertical';
          const list=document.createElement('div'), spacer=document.createElement('div');
          list.className='nsh-v nsh-scroll '+(horizontal?'nsh-ox':'nsh-oy');
          list.style.cssText='left:0;top:0;width:300px;height:200px;';
          list._id=1; list._kind='scroll'; list._horizontal=horizontal; list._events=new Set();
          list._content=horizontal?[1000,200]:[300,1000];
          spacer.className='nsh-spacer';
          spacer.style.cssText='width:'+list._content[0]+'px;height:'+list._content[1]+'px;';
          list.append(spacer); root.append(list);
          const player=Object.create(Player.prototype); player.root=root; player.views=new Map([[1,list]]);
          const cells=[0,1].map((i)=>{
            const cell=document.createElement('div'); cell.className='nsh-v'; cell._id=2+i; cell._kind='view';
            player.views.set(2+i,cell); list.append(cell);
            const at=i?900:0;
            player.op_f(['f',2+i,...(horizontal?[at,0,100,200]:[0,at,300,100])]);
            return cell;
          });
          // The first cell sticks along the whole content.
          player.op_sticky(['sticky',1,[[2,0,900]]]);
          const at=(cell)=>{ const r=cell.getBoundingClientRect(); return r.left+','+r.top; };
          if (at(cells[0])!=='0,0') throw Error(label+': pinned at '+at(cells[0])+' before the scroll');
          // The whole content is in reach, from its left end to its right one.
          list.scrollTo(horizontal?700:0,horizontal?0:800);
          const end=horizontal?'200,0':'0,100';
          if (at(cells[1])!==end) throw Error(label+': the last cell is at '+at(cells[1])+' at the end');
          if (at(cells[0])!=='0,0') throw Error(label+': pinned at '+at(cells[0])+' at the end');
          // What the views hold still has the app's direction.
          for (const cell of cells) if (getComputedStyle(cell).direction!=='rtl') throw Error(label+': a cell is left to right');
          list.remove();
        }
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

test('a horizontal right-to-left list starts at its right and scrolls to the left', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-mirrored-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { Player, KEYFRAMES } from '${module}';
      try {
        const style=document.createElement('style'); style.textContent=KEYFRAMES; document.head.append(style);
        const root=document.createElement('div'); root.className='nsh-root'; root.dir='rtl';
        const make=(id,kind)=>{ const el=document.createElement('div'); el.className='nsh-v'; el._id=id; el._kind=kind; el._events=new Set(); return el; };
        const list=make(1,'scroll'); list.classList.add('nsh-scroll'); root.append(list);
        list._spacer=document.createElement('div'); list._spacer.className='nsh-spacer'; list.append(list._spacer); list._applied=0;
        const cells=[2,3,4,5].map((id)=>make(id,'view'));
        const player=Object.create(Player.prototype); player.root=root; player.removals=[]; player.changedStacks=new Set();
        player.views=new Map([list,...cells].map((el)=>[el._id,el]));
        const reports=[]; player.call=(f)=>f({ nsh_scroll:()=>{}, nsh_scroll_ended:()=>{}, nsh_key_scroll:(id,kind,by)=>reports.push([kind,by]) });
        const run=(...ops)=>{ for (const op of ops) player['op_'+op[0]](op); player.settleMirrors(); };
        const at=(i)=>Math.round(cells[i].getBoundingClientRect().left);
        const expect=(what,got,want)=>{ if (JSON.stringify(got)!==JSON.stringify(want)) throw Error(what+': '+JSON.stringify(got)+' for '+JSON.stringify(want)); };
        // Four cells of 100 points, the first of them sticky, and room for six more; mounted before the list is in the page.
        run(['f',1,0,0,300,50],['sc',1,true,false,true,false],...cells.map((c,i)=>['f',c._id,100*i,0,100,50]),
          ...cells.map((c)=>['i',1,c._id]));
        document.body.append(root);
        run(['scs',1,1000,50]);
        expect('at its start',[at(0),at(1),at(3)],[200,100,-100]);
        run(['cmd',1,'scrollTo',150,0,false]);
        expect('scrolled 150',[at(0),at(1),at(3)],[350,250,50]);
        // Longer content and another width leave it as far from its start.
        run(['scs',1,1200,50]);
        expect('with longer content',[at(0),at(1),at(3)],[350,250,50]);
        run(['f',1,0,0,400,50]);
        expect('in a wider list',[at(0),at(1),at(3)],[450,350,150]);
        run(['sb',1,50,0]);
        expect('moved by 50',[at(0),at(1),at(3)],[500,400,200]);
        expect('its offset',player.offsetX(list),200);
        run(['sticky',1,[[2,0,1000]]]);
        expect('its sticky cell',[at(0),at(1)],[300,400]);
        run(['cmd',1,'scrollToEnd',false]);
        expect('at its end',[list.scrollLeft,player.offsetX(list)],[0,800]);
        expect('its sticky cell at the end',at(0),300);
        run(['sticky',1,[]],['cmd',1,'scrollTo',0,0,false]);
        expect('back at its start',[at(0),at(1)],[300,200]);
        // Left and Right go where they point; the other keys, and a vertical wheel, onward to the left.
        const moves=[]; reports.length=0; player.scrollChain=()=>[list]; player.scrollSmoothly=(_,dx)=>moves.push(dx); player.wheelEvent=()=>null;
        for (const key of ['ArrowLeft','PageDown','Home','End']) player.scrollKey({ key },list);
        player.wheel({ deltaMode:0, deltaX:0, deltaY:30, target:list, preventDefault() {} });
        expect('keys and a wheel',moves,[-40,-350,0,-800,-30]);
        expect('the keys the core hears of',reports,[[0,40],[1,1],[2,0],[3,0]]);
        // The core hears where it is once that is elsewhere from its start,
        // whatever the browser's offset did: 800 to 0 as items at its end go,
        // the same as they come.
        const told=[]; player.call=(f)=>f({ nsh_scroll:(id,x)=>void told.push(x), nsh_scroll_ended:()=>{} });
        const frames=new Map(); window.requestAnimationFrame=(f)=>{ frames.set(frames.size+1,f); return frames.size; }; window.cancelAnimationFrame=(id)=>frames.delete(id);
        const hears=(what,want,...ops)=>{
          const left=list.scrollLeft; told.length=0; run(...ops);
          if (list.scrollLeft!==left) player.scrolled(list); // As the browser's scroll event, before the frame.
          for (const [id,f] of [...frames]) { frames.delete(id); f(); }
          expect(what,told,want);
        };
        hears('longer content at its start',[],['scs',1,1400,50]);
        hears('a wider list at its start',[],['f',1,0,0,300,50]);
        hears('at its end',[1100],['cmd',1,'scrollToEnd',false]);
        hears('items at its end go',[100],['scs',1,400,50]);
        hears('items at its start come',[300],['scs',1,600,50],['sb',1,200,0]);
        hears('items at its end come',[],['scs',1,1200,50]);
        // Cells the core does not show are parked out of reach.
        run(['f',5,-1e6,0,100,50],['cmd',1,'scrollTo',0,0,false]);
        expect('its range',[list.scrollLeft,list.scrollWidth],[900,1200]);
        run(['f',1,0,0,400,50]);
        // Shorter content than the list lies at its right.
        run(['scs',1,250,50]);
        expect('short',[at(0),at(1)],[300,200]);
        run(['sc',1,true,false,false,false]);
        expect('left to right',[at(0),at(1)],[0,100]);
        document.body.dataset.result='passed';
      } catch(e) { document.body.dataset.result='failed: '+e.message.replaceAll('"',''); }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});
