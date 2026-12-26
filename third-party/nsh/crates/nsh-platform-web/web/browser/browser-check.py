"""Player lifecycle checks on Chromium, Firefox and WebKit; Chromium interaction checks.

Requires Python Playwright and its browser binaries. Use --wasm with a browser
(or browser-tests) Wasm build. Failures are saved under .nsh/browser-tests.
"""
import argparse
import asyncio
import functools
import http.server
import json
import pathlib
import shutil
import tempfile
import threading
import traceback
from contextlib import contextmanager

from playwright.async_api import Error as PlaywrightError
from playwright.async_api import TimeoutError, async_playwright


async def check_scroll_content(page):
    """A scroll view's contentStyle / contentClass style a container its children go into."""
    warnings = []
    listen = lambda message: warnings.append(message.text)
    page.on("console", listen)
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./scroll.js')")
    await page.locator("[data-testid=first]").wait_for()
    offset = lambda test_id: page.evaluate('''id=>{
      const el=document.querySelector(`[data-testid=${id}]`);
      if(!el) return null;
      const box=el.getBoundingClientRect(), scroll=document.querySelector('[data-testid=scroll]').getBoundingClientRect();
      return [box.left-scroll.left, box.top-scroll.top];
    }''', test_id)
    # Set after its first child was added: that child moves into the container.
    # Waits for the padding to show; without it the assertion below says where the child is.
    try:
        await page.wait_for_function(
            "document.querySelector('[data-testid=first]').getBoundingClientRect().left > 0", timeout=2000)
    except TimeoutError:
        pass
    seen = {"first": await offset("first"), "last": await offset("last")}
    # Added once the container exists, before a child already in it: it goes into the container, in order.
    await page.evaluate("document.querySelector('iframe').contentWindow.toggleExtra()")
    await page.locator("[data-testid=extra]").wait_for()
    seen["extra"] = await offset("extra")
    seen["last (extra shown)"] = await offset("last")
    await page.evaluate("document.querySelector('iframe').contentWindow.toggleExtra()")
    await page.locator("[data-testid=extra]").wait_for(state="detached")
    seen["removed"] = await offset("extra")
    seen["last (extra removed)"] = await offset("last")
    page.remove_listener("console", listen)
    # Padding 30, gap-4 (16) between children 10 high.
    assert seen == {
        "first": [30, 30],
        "last": [30, 56],
        "extra": [30, 56],
        "last (extra shown)": [30, 82],
        "removed": None,
        "last (extra removed)": [30, 56],
    }, seen
    assert not [w for w in warnings if "unsupported prop" in w], warnings
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


APP_SOURCE = '''import {mount,signal,cleanup,host} from 'nsh';
import {element,prop,append,insert} from 'nsh:rt';
const run=parent.harness.active;
mount(()=>{
  const count=signal(0),root=element('view'),label=element('text');
  prop(root,'style',{width:240,height:60});prop(label,'testID','count');
  insert(label,()=>`${run}:${count()}`);append(root,label);
  host.on('ping',()=>{count.update(n=>n+1);parent.harness.events.push(`ping:${run}`);});
  cleanup(()=>parent.harness.events.push(`cleaned:${run}`));
  parent.harness.events.push(`mounted:${run}`);
  return root;
});
'''


@contextmanager
def serve(wasm):
    with tempfile.TemporaryDirectory(prefix="nsh-browser-") as directory:
        root = pathlib.Path(directory)
        source = pathlib.Path(__file__).resolve().parent.parent
        shutil.copytree(source, root, dirs_exist_ok=True)
        shutil.copyfile(wasm, root / "nsh.wasm")
        (root / "platform.js").write_text('''import {mount,signal} from 'nsh';
import {element,prop,bindProp,append} from 'nsh:rt';
mount(()=>{const root=element('view');const view=element('view');prop(view,'testID','platform');
// A platform object replaces the element's prop, it does not merge with it: each sets the whole style.
const style=backgroundColor=>({width:60,height:20,backgroundColor});
const web=signal({style:style('#00ff00')});window.dropWebStyle=()=>web.set({});
bindProp(view,'web',()=>web());prop(view,'desktop',{accessibilityLabel:'desktop'});
// Set last, so either would override the web's style if it applied.
prop(view,'ios',{style:style('#ff0000'),accessibilityLabel:'ios'});
prop(view,'android',{style:style('#ff0000'),accessibilityLabel:'android'});
append(root,view);return root;});
''')
        (root / "index.html").write_text('''<!doctype html><style>html,body,#app{height:100%;margin:0}</style><div id="app"></div><script type="module">
import {createPlayer} from './nsh.js';
window.errors=[];
window.harness={events:[],gates:{},outcomes:{},expectedReports:[]};
window.player=await createPlayer(document.querySelector('#app'),{wasm:'./nsh.wasm',onError:e=>errors.push(String(e))});
window.ready=true;
</script>''')
        (root / "app.js").write_text(APP_SOURCE)
        (root / "hot.js").write_text('''import "nsh:hot";
import * as nsh from "nsh";
import * as rt from "nsh:rt";
__nsh_hot.define("App.js",function(module,exports,require){
''' + APP_SOURCE.replace(
            "import {mount,signal,cleanup,host} from 'nsh';",
            'const {mount,signal,cleanup,host}=require("nsh");').replace(
            "import {element,prop,append,insert} from 'nsh:rt';",
            'const {element,prop,append,insert}=require("nsh:rt");') + '''
});
__nsh_hot.start("App.js",{"nsh":{...nsh,__esModule:true},"nsh:rt":{...rt,__esModule:true}});
''')
        (root / "brands.js").write_text(APP_SOURCE.replace(
            "cleanup(()=>parent.harness.events.push(`cleaned:${run}`));",
            "cleanup(()=>{parent.harness.events.push(`cleaned:${run}`);parent.result.cleaned++;});") + '''
import {nextTick,View} from 'nsh';
import {Menu} from 'nsh/desktop';
import {InputAccessoryView} from 'nsh/mobile';
import {Buffer} from 'buffer';
const result=parent.result;
host.on('before', value=>result.events.push(value));
try { nextTick(null); } catch(e) { result.errorBrand=e instanceof TypeError; }
result.functionBrand=View instanceof Function && InputAccessoryView instanceof Function;
result.promiseBrand=Menu.popup([]) instanceof Promise;
result.bufferBrand=Buffer.from('abc') instanceof Uint8Array;
result.runs++;
''')
        (root / "idle.js").write_text('''import {mount,signal,setTheme,setFontScale} from 'nsh';
import {Checkbox} from 'nsh/base';
import {setLocale} from 'nsh/i18n';
import {element,prop,append,insert} from 'nsh:rt';
const checked=signal(false);
const writes={
  component:()=>checked.set(true),
  theme:()=>setTheme({cssVars:{light:{primary:'#ff0000'},dark:{primary:'#ff0000'}}}),
  fontScale:()=>setFontScale(2),
  locale:()=>setLocale('ar'),
};
window.writeLater=name=>setTimeout(writes[name],0);
mount(()=>{const root=element('view');
const box=element('view');prop(box,'testID','themed');prop(box,'class','bg-primary');prop(box,'style',{width:20,height:20});append(root,box);
const text=element('text');prop(text,'testID','text');prop(text,'style',{fontSize:10});insert(text,'text');append(root,text);
append(root,Checkbox({get checked(){return checked();},accessibilityLabel:'box'}));
return root;});
''')
        (root / "scroll.js").write_text('''import {mount,signal} from 'nsh';
import {element,prop,append,insert} from 'nsh:rt';
mount(()=>{const root=element('view');const scroll=element('scroll');
prop(scroll,'testID','scroll');prop(scroll,'style',{position:'absolute',left:0,top:0,width:200,height:200});
const first=element('view');prop(first,'testID','first');prop(first,'style',{width:50,height:10});append(scroll,first);
prop(scroll,'contentStyle',{padding:30});prop(scroll,'contentClass','gap-4');
const last=element('view');prop(last,'testID','last');prop(last,'style',{width:50,height:10});append(scroll,last);
const show=signal(false);window.toggleExtra=()=>show.set(!show());
const extra=element('view');prop(extra,'testID','extra');prop(extra,'style',{width:50,height:10});
insert(scroll,()=>show()?extra:null,last);
append(root,scroll);return root;});
''')
        (root / "bad.js").write_text("import './app.js'; throw new Error('fixture startup failed');")
        (root / "slow.js").write_text("import './app.js'; parent.harness.events.push('entered:slow'); await parent.harness.gates.slow.promise;")
        (root / "held.js").write_text(APP_SOURCE)
        (root / "styles.js").write_text('''import {mount} from 'nsh';
import {element,prop,append} from 'nsh:rt';
mount(()=>{const root=element('view');const view=element('view');
prop(view,'testID','styled');prop(view,'onPress',()=>{});
prop(view,'style',{position:'absolute',left:20,top:20,width:100,height:40,backgroundColor:'#0000ff'});
prop(view,'hoverStyle',{backgroundColor:'#ffff00'});prop(view,'activeStyle',{backgroundColor:'#00ff00'});
append(root,view);return root;});
''')
        (root / "slop.js").write_text('''import {mount} from 'nsh';
import {element,prop,append} from 'nsh:rt';
parent.slopEvents=[];
mount(()=>{const root=element('view');const view=element('view');
prop(view,'testID','slop');prop(view,'onPress',()=>{});prop(view,'hitSlop',8);
prop(view,'style',{position:'absolute',left:40,top:40,width:100,height:40,padding:10,backgroundColor:'#0000ff'});
prop(view,'hoverStyle',{backgroundColor:'#ffff00'});
prop(view,'onMouseEnter',()=>parent.slopEvents.push('enter'));prop(view,'onMouseLeave',()=>parent.slopEvents.push('leave'));
const icon=element('view');prop(icon,'testID','slop-icon');prop(icon,'style',{width:20,height:20,backgroundColor:'#ffffff'});
append(view,icon);append(root,view);return root;});
''')
        (root / "states.js").write_text('''import {mount,List} from 'nsh';
import {element,prop,append} from 'nsh:rt';
const box=(id,props)=>{const v=element('view');prop(v,'testID',id);
prop(v,'style',{width:60,height:20,margin:4,backgroundColor:'#0000ff'});
for(const [k,x] of Object.entries(props)) prop(v,k,x);return v;};
const on={backgroundColor:'#00ff00'};
mount(()=>{const root=element('view');
const cleared=box('cleared',{disabled:true,disabledStyle:on});window.clearStyle=()=>prop(cleared,'disabledStyle',undefined);
const within=box('within',{focusWithinStyle:on});append(within,box('inner',{focusable:true,style:{width:20,height:10,backgroundColor:'#ffffff'}}));
for(const v of [
box('disabled',{disabled:true,disabledStyle:on}),
box('selected',{accessibilityState:{selected:true},selectedStyle:on}),
box('checked',{accessibilityState:{checked:true},checkedStyle:on}),
box('mixed',{accessibilityState:{checked:'mixed'},indeterminateStyle:on}),
box('expanded',{accessibilityState:{expanded:true},expandedStyle:on}),
box('pressed',{accessibilityState:{pressed:true},pressedStyle:on}),
box('focus',{focusable:true,focusStyle:on}),
within,cleared]) append(root,v);
const list=List({each:[1],contentClass:'px-[7px]',style:{width:100,height:40},children:()=>box('row',{})});
const holder=element('view');prop(holder,'testID','list');append(holder,list);append(root,holder);
const screen=element('screen');prop(screen,'headerStyle',{backgroundColor:'#ff0000'});prop(screen,'headerClass','bg-red-500');
return root;});
''')
        (root / "tooltip.js").write_text('''import {mount,signal} from 'nsh';
import {element,prop,append,text} from 'nsh:rt';
mount(()=>{const root=element('view');const trigger=element('view');prop(trigger,'testID','trigger');
prop(trigger,'style',{position:'absolute',left:40,top:120,width:120,height:40,backgroundColor:'#cccccc'});
const hint=label=>{const view=element('view');const words=element('text');append(words,text(label));append(view,words);return view;};
const first=hint('first hint'),second=hint('second hint');const shown=signal(first);window.showSecond=()=>shown.set(second);
// A function, as a development bundle gives an app's component (its hot proxy's memo).
prop(trigger,'tooltip',()=>shown());
append(root,trigger);return root;});
''')
        (root / "values.js").write_text('''import {mount,signal} from 'nsh';
import {element,prop,bindProp,append,text} from 'nsh:rt';
mount(()=>{const root=element('view');
const control=(props,says)=>{const v=element('view');prop(v,'focusable',true);prop(v,'style',{width:160,height:24});
for(const [k,x] of Object.entries(props)) prop(v,k,x);
if(says!=null){const words=element('text');append(words,text(says));append(v,words);}append(root,v);return v;};
// A date picker whose trigger doesn't show the date, a select's that shows its choice, and a slider.
const picked=signal('2026/03/04');window.clearDate=()=>picked.set(null);
const picker=control({role:'combobox',accessibilityLabel:'Due'},'Pick a date');
bindProp(picker,'accessibilityValue',()=>picked()?{text:picked()}:undefined);
control({role:'combobox',accessibilityLabel:'Size',accessibilityValue:{text:'Large'}},'Large');
control({role:'combobox',accessibilityLabel:'Hinted',accessibilityHint:'Opens a calendar',accessibilityValue:{text:'2026/07/08'}},'Pick another date');
control({role:'adjustable',accessibilityLabel:'Volume',accessibilityValue:{min:0,max:100,now:40,text:'40 percent'}});
return root;});
''')
        (root / "inputs.js").write_text('''import {mount,signal} from 'nsh';
import {element,prop,bindProp,append,insert,spread} from 'nsh:rt';
import {Command} from 'nsh/base';
mount(()=>{const root=element('view'),label=element('text'),heard=signal(0);
prop(label,'testID','heard');insert(label,()=>String(heard()));append(root,label);
const field=(name,first,change)=>{const value=signal(first),input=element('input');
prop(input,'testID',name);prop(input,'style',{width:200,height:30});bindProp(input,'value',()=>value());
prop(input,'onChange',e=>{heard.update(n=>n+1);change(value,e.value);});append(root,input);return value;};
field('digits','',(value,typed)=>value.set(typed.replace(/[^0-9]/g,'')));
field('short','',(value,typed)=>value.set(typed.slice(0,3)));
const later=field('later','ok',()=>{});window.answer=()=>later.set('ok');
const register=(name,change)=>{const value=signal(''),input=element('input');
spread(input,()=>({testID:name,style:{width:200,height:30},get value(){return value();},get placeholder(){return 'edits: '+heard();},
onChange:e=>{heard.update(n=>n+1);change(value,e.value);}}));append(root,input);};
register('code',(value,typed)=>value.set(typed.replace(/[^0-9]/g,'')));
register('draft',()=>{});
const query=signal('');
append(root,Command({testID:'search',items:[],searchStyle:{width:200,height:30},get query(){return query();},
onQueryChange:e=>{heard.update(n=>n+1);query.set(e.query.replace(/[^0-9]/g,''));}}));
return root;});
''')
        (root / "touch.js").write_text('''import {mount} from 'nsh';
import {element,prop} from 'nsh:rt';
const fields=({pointerType,pressure,tiltX,tiltY})=>[pointerType,pressure,tiltX,tiltY];
parent.touchMoves=[];
mount(()=>{
  const view=element('view');
  prop(view,'testID','touch-area');
  prop(view,'style',{width:240,height:120});
  prop(view,'onTouchMove',e=>parent.touchMoves.push([fields(e),e.touches.map(fields),e.changedTouches.map(fields)]));
  return view;
});
''')
        (root / "context-menu.js").write_text('''import {mount} from 'nsh';
import {element,prop,append} from 'nsh:rt';
parent.menuEvents={};
mount(()=>{
  const root=element('view'), wrapper=element('view'), view=element('view');
  prop(root,'style',{padding:160});
  prop(wrapper,'style',{width:200,height:200,transform:parent.wrapperTransform});
  prop(view,'testID','context-menu-area');
  prop(view,'focusable',true);
  prop(view,'style',{width:200,height:200,transform:parent.menuTransform});
  for(const name of ['onMouseMove','onMouseUp','onContextMenu','onAuxClick']){
    prop(view,name,e=>{
      parent.menuEvents[name]={position:e.position,pagePosition:e.pagePosition,pointerType:e.pointerType,button:e.button,hasNative:'nativeButton' in e};
    });
  }
  append(wrapper,view);append(root,wrapper);return root;
});
''')
        (root / "file-drop.js").write_text('''import {mount} from 'nsh';
import {element,prop} from 'nsh:rt';
parent.fileDrops=[];
mount(()=>{
  const view=element('view');
  prop(view,'testID','drop-area');
  prop(view,'style',{width:240,height:120});
  prop(view,'onFileDragEnter',e=>parent.fileDrops.push({kind:'enter',uris:e.uris,mimeTypes:e.mimeTypes,files:e.files.map(f=>f.name),links:e.links}));
  prop(view,'onFileDragLeave',()=>parent.fileDrops.push({kind:'leave'}));
  prop(view,'onFileDrop',e=>parent.fileDrops.push({kind:'drop',uris:e.uris,mimeTypes:e.mimeTypes,files:e.files.map(f=>f.name),links:e.links,pagePosition:e.pagePosition}));
  return view;
});
''')
        (root / "cleanup.js").write_text(APP_SOURCE.replace(
            "cleanup(()=>parent.harness.events.push(`cleaned:${run}`));",
            "cleanup(()=>{const e=new Error('fixture cleanup failed');parent.harness.expectedReports.push(e.stack??String(e));throw e;});cleanup(()=>parent.harness.events.push(`cleaned:${run}`));"))
        handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=directory)
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        page_origin = f"http://127.0.0.1:{server.server_port}"

        class CorsHandler(http.server.SimpleHTTPRequestHandler):
            def end_headers(self):
                self.send_header("Access-Control-Allow-Origin", page_origin)
                super().end_headers()

        cdn = http.server.ThreadingHTTPServer(("127.0.0.1", 0),
            functools.partial(CorsHandler, directory=directory))
        (root / "cdn.html").write_text((root / "index.html").read_text().replace(
            "from './nsh.js'", f"from 'http://127.0.0.1:{cdn.server_port}/nsh.js'"))
        # The player's page in a frame of another origin (the CDN's port), as a site embeds an app. The app asks
        # for a frame a second after it started, once the browser has judged its hidden realm.
        (root / "embed.html").write_text(
            f'<!doctype html><iframe src="{page_origin}/index.html" style="width:800px;height:600px"></iframe>')
        (root / "cdn-origin").write_text(f"http://127.0.0.1:{cdn.server_port}")
        (root / "frames.js").write_text(APP_SOURCE + '''
setTimeout(()=>requestAnimationFrame(time=>parent.harness.events.push(`frame:${run}:${typeof time}`)),1000);
''')
        servers = [server, cdn]
        threads = [threading.Thread(target=s.serve_forever, daemon=True) for s in servers]
        for thread in threads:
            thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/index.html"
        finally:
            for s, thread in zip(servers, threads, strict=True):
                s.shutdown()
                s.server_close()
                thread.join()


async def check_platform_props(page):
    """Web and desktop props apply; removing a key clears its previous value."""
    await page.evaluate("player.runModule('./platform.js')")
    view = page.locator("[data-testid=platform]")
    await view.wait_for(state="attached")
    seen = {"set": await view.evaluate("el => [getComputedStyle(el).backgroundColor, el.getAttribute('aria-label')]")}
    await page.evaluate("document.querySelector('iframe').contentWindow.dropWebStyle()")
    await page.wait_for_function(
        "getComputedStyle(document.querySelector('[data-testid=platform]')).backgroundColor !== 'rgb(0, 255, 0)'")
    seen["web emptied"] = await view.evaluate("el => [getComputedStyle(el).backgroundColor, el.getAttribute('aria-label')]")
    assert seen == {
        "set": ["rgb(0, 255, 0)", "desktop"],
        "web emptied": ["rgba(0, 0, 0, 0)", "desktop"],
    }, seen


async def check_idle_writes(page):
    """What a browser timer writes shows without waiting for input, though the engine has nothing else to do."""
    # `due`: whether the engine asked to be pumped again.
    await page.evaluate('''()=>{
      const schedule=player.schedule;
      window.due=true;
      player.schedule=function(delay){window.due=delay>=0;return schedule.call(this,delay);};
      return player.runModule('./idle.js');
    }''')
    await page.locator("[data-testid=themed]").wait_for(state="attached")
    shown = {
        "component": "!!document.querySelector('[role=checkbox][aria-checked=true]')",
        "theme": "getComputedStyle(document.querySelector('[data-testid=themed]')).backgroundColor === 'rgb(255, 0, 0)'",
        "fontScale": "[...document.querySelectorAll('[data-testid=text], [data-testid=text] *')]"
                     ".some(el => getComputedStyle(el).fontSize === '20px')",
        "locale": "document.documentElement.lang === 'ar' || !!document.querySelector('[dir=rtl], [lang=ar]')",
    }
    late = []
    for write, visible in shown.items():
        await page.wait_for_function("!due && !player.pumpRequested", timeout=20000)
        assert not await page.evaluate(visible), write
        await page.evaluate("write => document.querySelector('iframe').contentWindow.writeLater(write)", write)
        try:
            await page.wait_for_function(visible, timeout=2000)
        except TimeoutError:
            late.append(write)
            # Input pumps the engine, so the next write starts from an idle one.
            await page.evaluate("player.requestPump()")
    assert not late, f"not shown until the next input: {late}"
    await page.evaluate("player.stop()")


async def check_state_styles(page):
    """A view's state styles apply as the pointer moves over it and presses it."""
    warnings = []
    listen = lambda message: warnings.append(message.text)
    page.on("console", listen)
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./styles.js')")
    view = page.locator("[data-testid=styled]")
    await view.wait_for()
    handle = await view.element_handle()
    color = lambda: view.evaluate("el => getComputedStyle(el).backgroundColor")

    async def settle(expected):
        # The restyle lands on a later frame; without the fix the assertion below says what it read.
        try:
            await page.wait_for_function(
                "([el, c]) => getComputedStyle(el).backgroundColor === c", arg=[handle, expected], timeout=2000)
        except TimeoutError:
            pass
        return await color()

    box = await view.bounding_box()
    seen = {"rest": await color()}
    await page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    seen["hover"] = await settle("rgb(255, 255, 0)")
    await page.mouse.down()
    seen["press"] = await settle("rgb(0, 255, 0)")
    await page.mouse.up()
    seen["release"] = await settle("rgb(255, 255, 0)")
    await page.mouse.move(0, 0)
    seen["leave"] = await settle("rgb(0, 0, 255)")
    page.remove_listener("console", listen)
    assert seen == {
        "rest": "rgb(0, 0, 255)",
        "hover": "rgb(255, 255, 0)",
        "press": "rgb(0, 255, 0)",
        "release": "rgb(255, 255, 0)",
        "leave": "rgb(0, 0, 255)",
    }, seen
    assert not [w for w in warnings if "unsupported prop" in w], warnings
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_slop_hover(page):
    """A view with hitSlop stays hovered as the pointer moves from its slop onto a child, and hears one enter and one
    leave, on a page that listens to boundary events in the capture phase."""
    # Such a listener (a site's link prefetching has one on its app's container) has Chromium send the slop's
    # `::before` boundary events of its own, as to a child of the view.
    await page.evaluate("""errors.length=0; player.options.onError=e=>errors.push(e);
for (const type of ['pointerenter','pointerleave']) document.querySelector('#app').addEventListener(type,()=>{},true);
player.runModule('./slop.js')""")
    view = page.locator("[data-testid=slop]")
    await view.wait_for()
    handle = await view.element_handle()
    color = lambda: view.evaluate("el => getComputedStyle(el).backgroundColor")

    async def settle(expected):
        try:
            await page.wait_for_function(
                "([el, c]) => getComputedStyle(el).backgroundColor === c", arg=[handle, expected], timeout=2000)
        except TimeoutError:
            pass
        return await color()

    async def holds(expected):
        # Without the fix the hover goes on a later frame: the assertion below says what it read.
        try:
            await page.wait_for_function(
                "([el, c]) => getComputedStyle(el).backgroundColor !== c", arg=[handle, expected], timeout=500)
        except TimeoutError:
            pass
        return await color()

    box = await view.bounding_box()
    icon = await page.locator("[data-testid=slop-icon]").bounding_box()
    await page.mouse.move(box["x"] - 4, box["y"] + box["height"] / 2)
    seen = {"slop": await settle("rgb(255, 255, 0)")}
    await page.mouse.move(icon["x"] + icon["width"] / 2, icon["y"] + icon["height"] / 2)
    seen["child"] = await holds("rgb(255, 255, 0)")
    await page.mouse.move(box["x"] + 4, box["y"] + 4)
    seen["padding"] = await holds("rgb(255, 255, 0)")
    await page.mouse.move(0, 0)
    seen["out"] = await settle("rgb(0, 0, 255)")
    try:
        await page.wait_for_function("slopEvents.at(-1) === 'leave'", timeout=2000)
    except TimeoutError:
        pass
    seen["events"] = await page.evaluate("slopEvents")
    assert seen == {
        "slop": "rgb(255, 255, 0)",
        "child": "rgb(255, 255, 0)",
        "padding": "rgb(255, 255, 0)",
        "out": "rgb(0, 0, 255)",
        "events": ["enter", "leave"],
    }, seen
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_other_states(page):
    """The other state styles and a list's contentClass apply; a page's header styles are accepted."""
    warnings = []
    listen = lambda message: warnings.append(message.text)
    page.on("console", listen)
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./states.js')")
    await page.locator("[data-testid=row]").wait_for()
    green, blue = "rgb(0, 255, 0)", "rgb(0, 0, 255)"
    color = lambda test_id: page.locator(f"[data-testid={test_id}]").evaluate("el => getComputedStyle(el).backgroundColor")

    async def settle(test_id, expected):
        # The restyle lands on a later frame; without the fix the assertion below says what it read.
        try:
            await page.wait_for_function(
                "([id, c]) => getComputedStyle(document.querySelector(`[data-testid=${id}]`)).backgroundColor === c",
                arg=[test_id, expected], timeout=2000)
        except TimeoutError:
            pass
        return await color(test_id)

    seen = {}
    for test_id in ["disabled", "selected", "checked", "mixed", "expanded", "pressed"]:
        seen[test_id] = await settle(test_id, green)
    seen["focus (rest)"] = await color("focus")
    await page.mouse.click(1000, 700)
    await page.keyboard.press("Tab")
    seen["focus"] = await settle("focus", green)
    seen["within (rest)"] = await color("within")
    await page.keyboard.press("Tab")
    seen["within"] = await settle("within", green)
    seen["focus (left)"] = await settle("focus", blue)
    await page.keyboard.press("Tab")
    seen["within (left)"] = await settle("within", blue)
    # Setting a state style to undefined clears it.
    seen["cleared (set)"] = await settle("cleared", green)
    await page.evaluate("document.querySelector('iframe').contentWindow.clearStyle()")
    seen["cleared"] = await settle("cleared", blue)
    seen["row offset"] = await page.evaluate('''()=>{
      const row=document.querySelector('[data-testid=row]').getBoundingClientRect();
      const list=document.querySelector('[data-testid=list]').getBoundingClientRect();
      return row.left-list.left;
    }''')
    page.remove_listener("console", listen)
    assert seen == {
        **{test_id: green for test_id in ["disabled", "selected", "checked", "mixed", "expanded", "pressed"]},
        "focus (rest)": blue,
        "focus": green,
        "within (rest)": blue,
        "within": green,
        "focus (left)": blue,
        "within (left)": blue,
        "cleared (set)": green,
        "cleared": blue,
        # The list's `px-[7px]` content padding plus the row's 4-point margin.
        "row offset": 11,
    }, seen
    assert not [w for w in warnings if "unsupported prop" in w], warnings
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_tooltip_function(page):
    """A tooltip given by a function shows the element it gives and follows it."""
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./tooltip.js')")
    trigger = page.locator("[data-testid=trigger]")
    await trigger.wait_for()

    async def hover(expected):
        # No hint left from before; then a tooltip shows once the pointer has rested on its element for 500 ms.
        await page.mouse.move(1000, 700)
        try:
            await page.wait_for_function("!/(first|second) hint/.test(document.body.innerText)", timeout=3000)
        except TimeoutError:
            shown = await page.evaluate("document.body.innerText")
            raise AssertionError(f"a hint still shows before hovering for {expected!r}: {shown!r}")
        box = await trigger.bounding_box()
        await page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
        # Without the fix no hint shows: the assertion below says so.
        try:
            await page.wait_for_function("t => document.body.innerText.includes(t)", arg=expected, timeout=3000)
        except TimeoutError:
            pass
        shown = await page.evaluate("document.body.innerText")
        return [label for label in ["first hint", "second hint"] if label in shown]

    seen = {"first": await hover("first hint")}
    await page.evaluate("document.querySelector('iframe').contentWindow.showSecond()")
    seen["second"] = await hover("second hint")
    await page.mouse.move(1000, 700)
    assert seen == {"first": ["first hint"], "second": ["second hint"]}, seen
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_value_descriptions(page):
    """A combo box's value is read as its description where its content doesn't show it, never twice; a range
    widget's stays its aria-value*."""
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./values.js')")
    await page.locator("[aria-label=Volume]").wait_for(state="attached")
    cdp = await page.context.new_cdp_session(page)

    async def read():
        nodes = (await cdp.send("Accessibility.getFullAXTree"))["nodes"]
        value = lambda prop: (prop or {}).get("value") or None
        seen = {}
        for name in ["Due", "Size", "Hinted", "Volume"]:
            node = next((n for n in nodes if not n.get("ignored") and value(n.get("name")) == name), None)
            seen[name] = node and {key: value(node.get(key)) for key in ["role", "description", "value"]}
        seen["aria-value*"] = await page.evaluate('''() => [...document.querySelectorAll('[aria-label]')]
          .filter(e => [...e.attributes].some(a => a.name.startsWith('aria-value')))
          .map(e => e.getAttribute('aria-label'))''')
        return seen

    seen = {"picked": await read()}
    node = await page.evaluate("document.querySelector('[aria-label=Due]').getAttribute('aria-describedby')")
    await page.evaluate("document.querySelector('iframe').contentWindow.clearDate()")
    try:
        await page.wait_for_function("!document.querySelector('[aria-label=Due]').hasAttribute('aria-describedby')", timeout=3000)
    except TimeoutError:
        pass
    seen["cleared"] = await read()
    seen["Due's node left"] = await page.evaluate("id => !!id && !!document.getElementById(id)", node)
    # Chromium reads a combo box's content as its value.
    assert seen == {
        "picked": {
            "Due": {"role": "combobox", "description": "2026/03/04", "value": "Pick a date"},
            "Size": {"role": "combobox", "description": None, "value": "Large"},
            "Hinted": {"role": "combobox", "description": "2026/07/08, Opens a calendar", "value": "Pick another date"},
            "Volume": {"role": "slider", "description": None, "value": 40},
            "aria-value*": ["Volume"],
        },
        "cleared": {
            "Due": {"role": "combobox", "description": None, "value": "Pick a date"},
            "Size": {"role": "combobox", "description": None, "value": "Large"},
            "Hinted": {"role": "combobox", "description": "2026/07/08, Opens a calendar", "value": "Pick another date"},
            "Volume": {"role": "slider", "description": None, "value": 40},
            "aria-value*": ["Volume"],
        },
        "Due's node left": False,
    }, seen
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_rejected_typing(page):
    """An input goes back to the value the app writes, the one it held too: with the edit its handler writes it for,
    an input method's once it is done composing, and whenever the app writes it for one the handler left. So does the
    input in a component written in Rust (`search`: a `Command`'s), whose text the app gives as a prop, and one with the
    props a function gives (`code`), which keeps what the user types while only its other props change (`draft`)."""
    await page.evaluate("errors.length=0; player.options.onError=e=>errors.push(e); player.runModule('./inputs.js')")
    field = lambda name: page.locator(f"[data-testid={name}] input")
    await field("later").wait_for()
    cdp = await page.context.new_cdp_session(page)
    seen, heard = {}, 0

    async def shown(name):
        # What an edit's handler changes shows together: its answer has reached the field once its count shows.
        nonlocal heard
        label = "Number(document.querySelector('[data-testid=heard]').textContent)"
        await page.wait_for_function(f"n => {label} > n", arg=heard)
        heard = await page.evaluate(label)
        return await field(name).input_value()

    typing = {"digits": "12a3", "short": "abcd", "search": "12a3", "code": "12a3", "draft": "abc", "later": "x"}
    for name, keys in typing.items():
        await field(name).click()
        seen[name] = []
        for key in keys:
            await page.keyboard.press(key)
            seen[name].append(await shown(name))

    await field("digits").click()
    seen["composing"] = []
    for text in ["n", "ni"]:
        await cdp.send("Input.imeSetComposition", {"text": text, "selectionStart": len(text), "selectionEnd": len(text)})
        seen["composing"].append(await shown("digits"))
    await cdp.send("Input.insertText", {"text": "\u4f60"})
    seen["composed"] = await shown("digits")

    # Nothing else changes with this write. Without the fix the text stays: the assertion below says so.
    await page.evaluate("document.querySelector('iframe').contentWindow.answer()")
    try:
        await page.wait_for_function("document.querySelector('[data-testid=later] input').value === 'ok'", timeout=3000)
    except TimeoutError:
        pass
    seen["answered"] = await field("later").input_value()
    assert seen == {
        "digits": ["1", "12", "12", "123"],
        "short": ["a", "ab", "abc", "abc"],
        "search": ["1", "12", "12", "123"],
        "code": ["1", "12", "12", "123"],
        "draft": ["a", "ab", "abc"],
        "later": ["okx"],
        "composing": ["123n", "123ni"],
        "composed": "123",
        "answered": "ok",
    }, seen
    assert await page.evaluate("errors.length") == 0, await page.evaluate("errors.map(String)")
    await page.evaluate("player.stop()")


async def check_touch_pointer_fields(page):
    """Pointer events keep their metadata through Wasm and the realm bootstrap."""
    await page.evaluate("player.runModule('./touch.js')")
    target = page.locator("[data-testid=touch-area]")
    await target.wait_for()
    box = await target.bounding_box()
    x, y = box["x"] + 20, box["y"] + 20
    moved_x = x + 40

    async def read_move():
        await page.wait_for_function("touchMoves.length > 0")
        return await page.evaluate("touchMoves.splice(0).at(-1)")

    await page.mouse.move(x, y)
    await page.mouse.down()
    await page.mouse.move(moved_x, y)
    await page.mouse.up()
    mouse = await read_move()

    cdp = await page.context.new_cdp_session(page)
    for phase, px, button, buttons in [
        ("mousePressed", x, "left", 1),
        ("mouseMoved", moved_x, "none", 1),
        ("mouseReleased", moved_x, "left", 0),
    ]:
        await cdp.send("Input.dispatchMouseEvent", {
            "type": phase, "x": px, "y": y, "pointerType": "pen",
            "button": button, "buttons": buttons, "clickCount": 1,
            "force": 0.25 if buttons else 0, "tiltX": 30, "tiltY": -15,
        })
    pen = await read_move()

    await cdp.send("Emulation.setTouchEmulationEnabled", {"enabled": True})
    await cdp.send("Input.dispatchTouchEvent", {
        "type": "touchStart", "touchPoints": [{"x": x, "y": y, "force": 0.75}],
    })
    await cdp.send("Input.dispatchTouchEvent", {
        "type": "touchMove", "touchPoints": [{"x": moved_x, "y": y, "force": 0.75}],
    })
    await cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
    touch = await read_move()

    for actual, expected in [(mouse, ["mouse", 0.5, 0, 0]),
                             (pen, ["pen", 0.25, 30, -15]),
                             (touch, ["touch", 0.75, 0, 0])]:
        assert actual == [expected, [expected], [expected]], (expected, actual)
    await page.evaluate("player.stop()")


async def check_context_menu_coordinates(page):
    """A right click and a mouse move at the same point use the same local coordinates."""
    await page.evaluate("document.querySelector('#app').style.margin = '20px 0 0 40px'")
    seen, expected = {}, {}
    names = ("onMouseMove", "onMouseUp", "onContextMenu")
    for name, scale, rotate, parent_scale, zoom, local in [
        ("half scale", 0.5, "0deg", 1, 1, (50, 50)),
        ("identity", 1, "0deg", 1, 1, (50, 50)),
        ("double scale", 2, "0deg", 1, 1, (50, 50)),
        ("rotated with nested scale and CSS zoom", 1, "90deg", 2, 1.25, (50, 150)),
    ]:
        await page.evaluate('''async ([scale,rotate,parentScale,zoom]) => {
          window.menuTransform=[{scale},{rotate}];
          window.wrapperTransform=[{scale:parentScale}];
          document.querySelector('#app').style.zoom=zoom;
          await player.runModule('./context-menu.js');
        }''', [scale, rotate, parent_scale, zoom])
        target = page.locator("[data-testid=context-menu-area]")
        await target.wait_for()
        box = await target.bounding_box()
        x, y = box["x"] + box["width"] / 4, box["y"] + box["height"] / 4
        root = await page.locator("#app").bounding_box()
        page_position = {"x": (x - root["x"]) / zoom, "y": (y - root["y"]) / zoom}
        await page.mouse.move(0, 0)
        await page.mouse.move(x, y)
        await page.mouse.click(x, y, button="right")
        await page.wait_for_function("names => names.every(name => menuEvents[name])", arg=names)
        events = await page.evaluate("menuEvents")
        assert "onAuxClick" not in events, (name, events)
        for event in events.values():
            assert event["pagePosition"] == page_position, (name, event)
        assert events["onContextMenu"]["pointerType"] == "mouse", events
        await page.mouse.click(x, y, button="middle")
        await page.wait_for_function("menuEvents.onAuxClick")
        aux = await page.evaluate("menuEvents.onAuxClick")
        assert aux["pagePosition"] == page_position and aux["button"] == "middle" and not aux["hasNative"], (name, aux)
        assert (aux["position"]["x"], aux["position"]["y"]) == local, (name, aux, local)
        seen[name] = {key: (events[key]["position"]["x"], events[key]["position"]["y"]) for key in names}
        expected[name] = dict.fromkeys(names, local)

    await target.focus()
    for direction, key, anchor_x in [("ltr", "Shift+F10", box["x"]),
                                     ("rtl", "ContextMenu", box["x"] + box["width"])]:
        await target.evaluate("(view, dir) => { view.dir = dir; delete menuEvents.onContextMenu; }", direction)
        await page.keyboard.press(key)
        await page.wait_for_function("menuEvents.onContextMenu")
        event = await page.evaluate("menuEvents.onContextMenu")
        assert event == {
            "position": {"x": (anchor_x - box["x"]) / zoom, "y": box["height"] / zoom},
            "pagePosition": {"x": (anchor_x - root["x"]) / zoom, "y": (box["y"] + box["height"] - root["y"]) / zoom},
            "pointerType": None,
            "button": None,
            "hasNative": False,
        }, (direction, event)
    assert seen == expected, seen


async def check_file_drop(page):
    """Web links and files dragged onto a receiver cross Wasm with the per-item rule."""
    await page.evaluate("player.runModule('./file-drop.js')")
    target = page.locator("[data-testid=drop-area]")
    await target.wait_for()
    got = await page.evaluate('''async () => {
      const target = document.querySelector('[data-testid=drop-area]');
      const fire = (type, dt) => {
        const e = new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: dt, clientX: 40, clientY: 50 });
        target.dispatchEvent(e);
        return e.defaultPrevented;
      };
      const uriList = (text) => {
        const dt = new DataTransfer();
        dt.setData('text/uri-list', text);
        return dt;
      };
      const textDt = new DataTransfer();
      textDt.setData('text/plain', 'https://example.com/plain');
      const plainOver = fire('dragover', textDt);
      const plainDrop = fire('drop', textDt);

      const linksText = '# heading\\r\\nhttps://example.com/cat.png\\r\\njavascript:alert(1)\\r\\nhttp://example.org/page\\r\\n';
      const enterPrevented = fire('dragenter', uriList(linksText));
      const overPrevented = fire('dragover', uriList(linksText));
      const linkDropPrevented = fire('drop', uriList(linksText));

      for (const rejected of ['# only a comment\\r\\n\\r\\n', 'javascript:alert(1)', 'ftp://example.com/a']) {
        fire('dragenter', uriList(rejected));
        fire('dragover', uriList(rejected));
        fire('drop', uriList(rejected));
      }
      const unenteredDropPrevented = fire('drop', uriList('javascript:alert(1)'));

      fire('dragenter', uriList('https://example.com/after'));
      fire('drop', uriList('https://example.com/after'));
      const beforeBoth = fileDrops.length;

      const bothDt = new DataTransfer();
      bothDt.items.add(new File(['img'], 'cat.png', { type: 'image/png' }));
      bothDt.setData('text/uri-list', 'https://example.com/cat.png');
      const bothDropPrevented = fire('drop', bothDt);

      for (let i = 0; i < 200 && fileDrops.length < beforeBoth + 1; i++) await new Promise(r => setTimeout(r, 10));
      return { plainOver, plainDrop, enterPrevented, overPrevented, linkDropPrevented, unenteredDropPrevented, bothDropPrevented, events: fileDrops };
    }''')
    assert not got["plainOver"] and not got["plainDrop"], got
    assert got["enterPrevented"] and got["overPrevented"] and got["linkDropPrevented"], got
    assert got["unenteredDropPrevented"] and got["bothDropPrevented"], got
    enter = {"kind": "enter", "uris": [], "mimeTypes": [], "files": [], "links": []}
    leave = {"kind": "leave"}
    assert got["events"] == [
        enter,
        {
            "kind": "drop",
            "uris": [],
            "mimeTypes": [],
            "files": [],
            "links": ["https://example.com/cat.png", "http://example.org/page"],
            "pagePosition": {"x": 40, "y": 50},
        },
        enter,
        leave,
        enter,
        leave,
        enter,
        leave,
        enter,
        {
            "kind": "drop",
            "uris": [],
            "mimeTypes": [],
            "files": [],
            "links": ["https://example.com/after"],
            "pagePosition": {"x": 40, "y": 50},
        },
        {
            "kind": "drop",
            "uris": [],
            "mimeTypes": ["image/png"],
            "files": ["cat.png"],
            "links": [],
            "pagePosition": {"x": 40, "y": 50},
        },
    ], got
    await page.evaluate("player.stop()")


async def begin(page, run, entry="./app.js", *, source=False, options=None):
    # Observe rejection immediately: a cancelled startup can finish while Python
    # is checking its replacement. Never leave a rejected promise unhandled.
    await page.evaluate('''({run,entry,source,options})=>{
      harness.active=run;
      const load=source ? player.runSource(entry) : player.runModule(entry,options);
      load.then(()=>harness.outcomes[run]={status:'resolved'},
        e=>harness.outcomes[run]={status:'rejected',error:String(e),report:e.stack??String(e)});
    }''', {"run": run, "entry": entry, "source": source, "options": options or {}})


async def outcome(page, run, status="resolved", error=None):
    await page.wait_for_function("run => !!harness.outcomes[run]", arg=run)
    result = await page.evaluate("run => harness.outcomes[run]", run)
    assert result["status"] == status, result
    if error:
        assert error in result.get("error", ""), result


async def rendered(page, run, count=0):
    await page.wait_for_function(
        "text => document.querySelector('[data-testid=count]')?.textContent === text",
        arg=f"{run}:{count}")


async def ping(page, run, count=1):
    await page.evaluate("player.hostEvent('ping',null)")
    await rendered(page, run, count)


async def stopped(page, runs):
    await page.evaluate("player.stop();player.stop()")
    assert await page.locator("iframe").count() == 0
    events = await page.evaluate("harness.events")
    for run in runs:
        assert events.count(f"cleaned:{run}") == 1, events


async def start(page, run, entry="./app.js", **options):
    await begin(page, run, entry, **options)
    await outcome(page, run)
    await rendered(page, run)
    await ping(page, run)


async def import_map_order(page):
    scripts = await page.evaluate('''()=>Array.from(
      document.querySelector('iframe').contentDocument.scripts,
      script=>({type:script.type,src:script.src,map:script.type==='importmap'?JSON.parse(script.textContent).imports:null}))''')
    assert [script["type"] for script in scripts] == ["", "importmap", "module"], scripts
    assert scripts[0]["src"].endswith("/browser/bootstrap.js"), scripts
    assert scripts[2]["src"].endswith("/browser/realm.js"), scripts
    assert {"nsh", "nsh:rt", "buffer"} <= scripts[1]["map"].keys(), scripts


async def check_module(page):
    # No nativeExports metadata: the complete catalog still precedes the first
    # module load, including engines that ignore maps inserted afterwards.
    await start(page, "module")
    await import_map_order(page)
    await stopped(page, ["module"])


async def check_source(page):
    await start(page, "module")
    await start(page, "source", APP_SOURCE, source=True)
    assert await page.locator("iframe").count() == 1
    await stopped(page, ["module", "source"])


async def check_native_exports(page):
    await start(page, "native", options={"nativeExports": {
        "nsh": ["mount", "signal", "cleanup", "host"],
        "nsh:rt": ["element", "prop", "append", "insert"],
    }})
    await import_map_order(page)
    await stopped(page, ["native"])


async def check_namespace(page):
    source = APP_SOURCE.replace(
        "import {mount,signal,cleanup,host} from 'nsh';",
        "import * as nsh from 'nsh'; const {mount,signal,cleanup,host}=nsh;")
    await start(page, "namespace", source, source=True)
    await import_map_order(page)
    await stopped(page, ["namespace"])


async def check_development(page):
    await start(page, "development", "./hot.js")
    await import_map_order(page)
    assert await page.evaluate("typeof document.querySelector('iframe').contentWindow.__nsh_hot.start") == "function"
    await stopped(page, ["development"])


async def check_repeated(page):
    runs = [f"repeat-{i}" for i in range(3)]
    for run in runs:
        await start(page, run)
        await stopped(page, [run])
    await stopped(page, runs)


async def check_brands(page):
    await page.evaluate("window.result={events:[],runs:0,cleaned:0}")
    for i in range(3):
        await page.evaluate("i => player.hostEvent('before',i)", i)
        await start(page, f"brand-{i}", "./brands.js")
        await stopped(page, [f"brand-{i}"])
    result = await page.evaluate("result")
    assert result["events"] == [0, 1, 2], result
    assert result["runs"] == result["cleaned"] == 3, result
    assert all(result[key] for key in ["errorBrand", "functionBrand", "promiseBrand", "bufferBrand"]), result


async def check_startup_failure(page):
    await begin(page, "bad", "./bad.js")
    await outcome(page, "bad", "rejected", "fixture startup failed")
    await page.evaluate("harness.expectedReports.push(harness.outcomes.bad.report)")
    await stopped(page, ["bad"])
    assert len(await page.evaluate("errors")) == 1
    await start(page, "recovered")
    await stopped(page, ["bad", "recovered"])


async def check_loading(page, replace):
    entered, release, finished = asyncio.Event(), asyncio.Event(), asyncio.Event()
    failures = []

    async def hold(route):
        entered.set()
        await release.wait()
        try:
            await route.fulfill(status=200, content_type="text/javascript", body=APP_SOURCE)
        except PlaywrightError as error:
            # Removing the iframe may cancel its request before the gate opens.
            # Only that cancellation is allowed, not an arbitrary routing error.
            if not route.request.failure:
                failures.append(str(error))
        finally:
            finished.set()

    await page.route("**/held.js", hold)
    try:
        await begin(page, "old", "./held.js")
        await asyncio.wait_for(entered.wait(), 10)
        if replace:
            await start(page, "new")
        else:
            await page.evaluate("player.stop()")
        await outcome(page, "old", "rejected", "disposed")
        if not replace:
            assert await page.locator("iframe").count() == 0
        release.set()
        await asyncio.wait_for(finished.wait(), 10)
        assert not failures, failures
        if not replace:
            await start(page, "new")
        await ping(page, "new", 2)
        await stopped(page, ["new"])
    finally:
        release.set()
        await page.unroute("**/held.js", hold)


async def check_tla(page, replace):
    await page.evaluate('''()=>{
      let release;const promise=new Promise(resolve=>release=resolve);
      harness.gates.slow={promise,release};
    }''')
    try:
        await begin(page, "old", "./slow.js")
        await page.wait_for_function("harness.events.includes('entered:slow')")
        await rendered(page, "old")
        if replace:
            await start(page, "new")
        else:
            await stopped(page, ["old"])
        await outcome(page, "old", "rejected", "disposed")
        await page.evaluate("harness.gates.slow.release()")
        # The detached realm need not resume its continuation. Assert the
        # public cancellation result and that its replacement stays usable.
        if not replace:
            await start(page, "new")
        await ping(page, "new", 2)
        await stopped(page, ["old", "new"])
    finally:
        await page.evaluate("harness.gates.slow.release()")


async def check_facade_failure(page, script):
    pattern = f"**/browser/{script}"
    await page.route(pattern, lambda route: route.abort())
    try:
        await begin(page, "failed")
        reason = "could not load the browser facade" if script == "bootstrap.js" else "could not load the app realm"
        await outcome(page, "failed", "rejected", reason)
        if script == "bootstrap.js":
            assert "bootstrap.js" in await page.evaluate("harness.outcomes.failed.error")
        await page.evaluate("harness.expectedReports.push(harness.outcomes.failed.report)")
        assert await page.locator("iframe").count() == 0
        assert len(await page.evaluate("errors")) == 1
    finally:
        await page.unroute(pattern)
    await start(page, "recovered")
    await stopped(page, ["recovered"])


async def check_facade_not_found(page):
    pattern = "**/browser/bootstrap.js"
    await page.route(pattern, lambda route: route.fulfill(status=404, body=""))
    try:
        await begin(page, "failed")
        await outcome(page, "failed", "rejected", "could not load the browser facade")
        error = await page.evaluate("harness.outcomes.failed.error")
        assert "bootstrap.js" in error, error
        assert "status 404" in error, error
        await page.evaluate("harness.expectedReports.push(harness.outcomes.failed.report)")
        assert await page.locator("iframe").count() == 0
        assert len(await page.evaluate("errors")) == 1
    finally:
        await page.unroute(pattern)
    await start(page, "recovered")
    await stopped(page, ["recovered"])


async def check_bootstrap_execution_failure(page, code, expected_error=None):
    pattern = "**/browser/bootstrap.js"
    origin = await page.evaluate("location.origin")
    await page.route(pattern, lambda route: route.fulfill(
        status=200, content_type="text/javascript", body=code,
        headers={"Access-Control-Allow-Origin": origin}))
    try:
        await begin(page, "failed")
        await outcome(page, "failed", "rejected")
        await page.evaluate("harness.expectedReports.push(harness.outcomes.failed.report)")
        if expected_error is not None:
            assert await page.evaluate("harness.outcomes.failed.error") == expected_error
        assert await page.locator("iframe").count() == 0
        assert len(await page.evaluate("errors")) == 1
    finally:
        await page.unroute(pattern)
    await start(page, "recovered")
    await stopped(page, ["recovered"])


async def check_cdn_bootstrap(page):
    await page.goto(page.url.replace("/index.html", "/cdn.html"))
    await page.wait_for_function("window.ready")
    await start(page, "cdn")
    await import_map_order(page)
    assert await page.evaluate('''()=>Array.from(
      document.querySelector('iframe').contentDocument.scripts).filter(s=>s.src)
      .every(s=>new URL(s.src).origin !== location.origin)''')
    await stopped(page, ["cdn"])
    # A successful cross-origin fetch must also retain execution errors rather
    # than muting them to a generic missing-initialization failure.
    await check_bootstrap_execution_failure(page, "throw 0;", expected_error="0")


async def check_cleanup_failure(page):
    await page.evaluate('''()=>{
      harness.reports=0;
      player.options.onError=e=>{errors.push(String(e));harness.reports++;player.reset();};
    }''')
    await start(page, "cleanup", "./cleanup.js")
    await stopped(page, ["cleanup"])
    assert await page.evaluate("harness.reports") == 1
    await start(page, "recovered")
    await stopped(page, ["cleanup", "recovered"])
    assert await page.evaluate("harness.reports") == 1


async def check_embedded_frames(page):
    # A browser stops the rendering of a hidden frame of another origin than the top page's; the app's realm is one
    # (`delegateFrames`), and its own `requestAnimationFrame` never ran there.
    cdn = await page.evaluate("fetch('/cdn-origin').then(r => r.text())")
    embedder = await page.context.new_page()
    try:
        await embedder.goto(f"{cdn}/embed.html")
        frame = next(f for f in embedder.frames if f != embedder.main_frame)
        await frame.wait_for_function("window.ready")
        await start(frame, "embedded", "./frames.js")
        await frame.wait_for_function("harness.events.includes('frame:embedded:number')", timeout=5000)
        await stopped(frame, ["embedded"])
    finally:
        await embedder.close()


def lifecycle_cases():
    return [
        ("module", check_module, ()),
        ("cdn-bootstrap", check_cdn_bootstrap, ()),
        ("source-replaces-module", check_source, ()),
        ("native-exports", check_native_exports, ()),
        ("namespace-import", check_namespace, ()),
        ("development-factory", check_development, ()),
        ("repeated-start-stop", check_repeated, ()),
        ("host-queue-and-brands", check_brands, ()),
        ("startup-failure", check_startup_failure, ()),
        *[(f"loading-{action}", functools.partial(check_loading, replace=action == "replace"), ("/held.js",))
          for action in ("stop", "replace")],
        *[(f"tla-{action}", functools.partial(check_tla, replace=action == "replace"), ())
          for action in ("stop", "replace")],
        *[(f"failed-{script[:-3]}", functools.partial(check_facade_failure, script=script),
           (f"/browser/{script}",)) for script in ("bootstrap.js", "realm.js")],
        ("failed-bootstrap-404", check_facade_not_found, ("/browser/bootstrap.js",)),
        *[(f"bootstrap-{name}", functools.partial(check_bootstrap_execution_failure, code=code), ())
          for name, code in [("syntax-error", "const = ;"),
                             ("throw", "throw new Error('fixture bootstrap failed');"),
                             ("missing-callback", "void 0;")]],
        ("bootstrap-falsy-throw", functools.partial(check_bootstrap_execution_failure,
                                                  code="throw 0;", expected_error="0"), ()),
        ("cleanup-failure", check_cleanup_failure, ()),
        ("embedded-frames", check_embedded_frames, ()),
    ]


def unexpected(log, reports, failed_paths):
    errors = []
    for message in log:
        text = message.get("text", "")
        url = message.get("url", "")
        if message["kind"] == "requestfailed":
            if not any(url.endswith(path) for path in failed_paths):
                errors.append(message)
        elif message["kind"] == "pageerror" or message.get("type") == "error":
            if message["kind"] == "console" and text in [f"[nsh] {report}" for report in reports]:
                continue
            # Browser resource diagnostics differ; only the deliberately failed
            # request's own URL is allowed, not every error in a negative case.
            if message["kind"] == "console" and any(url.endswith(path) for path in failed_paths):
                continue
            errors.append(message)
        elif message.get("type") == "warning" and "unsupported prop" in text:
            errors.append(message)
    return errors


async def run_case(browser, url, directory, name, test, failed_paths):
    directory = directory / name
    directory.mkdir(parents=True, exist_ok=True)
    for artifact in ("trace.zip", "failure.png"):
        (directory / artifact).unlink(missing_ok=True)
    context, page, tracing = None, None, False
    log = []
    result = {"case": name, "stage": "context-setup", "status": "failed", "log": log}
    try:
        async with asyncio.timeout(45):
            context = await browser.new_context(viewport={"width": 1280, "height": 720})
            result["stage"] = "trace-setup"
            await context.tracing.start(screenshots=True, snapshots=True, sources=True)
            tracing = True
            result["stage"] = "page-setup"
            page = await context.new_page()
            page.set_default_timeout(10000)
            page.on("console", lambda m: log.append({"kind": "console", "type": m.type, "text": m.text, "url": m.location.get("url", "")}))
            page.on("pageerror", lambda e: log.append({"kind": "pageerror", "text": str(e)}))
            page.on("requestfailed", lambda r: log.append({"kind": "requestfailed", "url": r.url, "text": r.failure}))
            result["stage"] = "page-startup"
            await page.goto(url)
            await page.wait_for_function("window.ready")
            result["stage"] = "check"
            await test(page)
            result["stage"] = "stop"
            await page.evaluate("player.stop()")
            assert await page.locator("iframe").count() == 0
            result["stage"] = "errors"
            reported, expected = await page.evaluate("[errors,harness.expectedReports]")
            # WebKit's Error.stack omits the message. Compare the exact stack
            # observed at the deliberate throw/rejection, not its formatting.
            assert reported == expected, {"reported": reported, "expected": expected}
            assert not unexpected(log, expected, failed_paths), unexpected(log, expected, failed_paths)
            result.update(status="passed", stage="done")
    except Exception:
        result["error"] = traceback.format_exc()
    finally:
        if page:
            try:
                async with asyncio.timeout(10):
                    result["fixture"] = await page.evaluate("({events:window.harness?.events,outcomes:window.harness?.outcomes,errors:window.errors,frames:document.querySelectorAll('iframe').length})")
                    if result["status"] != "passed":
                        await page.screenshot(path=str(directory / "failure.png"), full_page=True, timeout=5000)
            except Exception as error:
                result["diagnostic_error"] = str(error)
            try:
                async with asyncio.timeout(5):
                    await page.evaluate("window.player?.stop()")
            except Exception as error:
                result.update(status="failed", stop_error=str(error))
        if tracing and context:
            try:
                await asyncio.wait_for(context.tracing.stop(
                    **({"path": str(directory / "trace.zip")} if result["status"] != "passed" else {})), 10)
            except Exception as error:
                result.update(status="failed", trace_error=str(error))
        if context:
            try:
                await asyncio.wait_for(context.close(), 10)
            except Exception as error:
                result.update(status="failed", close_error=str(error))
        (directory / "result.json").write_text(json.dumps(result, indent=2))
    print(f"{browser.browser_type.name} {name}: {result['status']} ({result['stage']})", flush=True)
    if result["status"] != "passed":
        print(result.get("error", result), flush=True)
    return result["status"] == "passed"


async def check(wasm, chrome, browser_name, suite, artifacts):
    directory = pathlib.Path(artifacts) / browser_name
    directory.mkdir(parents=True, exist_ok=True)
    summary = {"browser": browser_name, "suite": suite, "status": "failed"}
    try:
        with serve(wasm) as url:
            async with async_playwright() as playwright:
                options: dict = {"timeout": 20000}
                if browser_name == "chromium":
                    options["args"] = ["--no-sandbox"]
                if chrome:
                    options["executable_path"] = chrome
                browser = await getattr(playwright, browser_name).launch(**options)
                summary["version"] = browser.version
                try:
                    cases = lifecycle_cases() if suite in ("all", "lifecycle") else []
                    if suite in ("all", "interaction"):
                        cases += [(name, test, ()) for name, test in [
                            ("platform-props", check_platform_props),
                            ("idle-writes", check_idle_writes),
                            ("pointer-styles", check_state_styles),
                            ("slop-hover", check_slop_hover),
                            ("touch-pointer-fields", check_touch_pointer_fields),
                            ("context-menu-coordinates", check_context_menu_coordinates),
                            ("file-drop", check_file_drop),
                            ("state-styles", check_other_states),
                            ("tooltip", check_tooltip_function),
                            ("scroll-content", check_scroll_content),
                            ("value-descriptions", check_value_descriptions),
                            ("rejected-typing", check_rejected_typing),
                        ]]
                    passed = [await run_case(browser, url, directory, *case) for case in cases]
                    summary.update(passed=sum(passed), total=len(passed), status="passed" if all(passed) else "failed")
                finally:
                    await asyncio.wait_for(browser.close(), 10)
    except Exception:
        summary["status"] = "failed"
        summary["error"] = traceback.format_exc()
        print(summary["error"], flush=True)
    finally:
        (directory / "result.json").write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary), flush=True)
    return summary["status"] == "passed"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wasm", required=True)
    parser.add_argument("--chrome", help="override the Chromium executable only")
    parser.add_argument("--browser", choices=["chromium", "firefox", "webkit"], default="chromium")
    parser.add_argument("--suite", choices=["lifecycle", "interaction", "all"], default="all")
    parser.add_argument("--artifacts", default=".nsh/browser-tests")
    args = parser.parse_args()
    if args.chrome and args.browser != "chromium":
        parser.error("--chrome requires --browser chromium")
    if args.browser != "chromium" and args.suite != "lifecycle":
        parser.error("Firefox and WebKit currently require --suite lifecycle")
    raise SystemExit(0 if asyncio.run(check(args.wasm, args.chrome, args.browser, args.suite, args.artifacts)) else 1)
