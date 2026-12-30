import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

// Exercise the production player without starting its WebAssembly engine.
const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
const { Player } = await import('data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64'));
const player = Object.create(Player.prototype);
player.idiom = "desktop";
const shown = [];
player.showBar = (el) => shown.push(el);
function scroll(horizontal = false, left = 40, top = 30) {
  return {
    _kind: 'scroll', _indicator: true, _horizontal: horizontal,
    clientWidth: 300, clientHeight: 200, scrollWidth: horizontal ? 1200 : 300,
    scrollHeight: horizontal ? 200 : 800, scrollLeft: 0, scrollTop: 0,
    getBoundingClientRect: () => ({ left, top }),
  };
}

test('content hover leaves visibility and fade timer alone', () => {
  shown.length = 0;
  const el = scroll();
  el._barTimer = 123;
  player.hoverBar(el, { clientX: 150, clientY: 100 });
  assert.equal(shown.length, 0);
  assert.equal(el._barTimer, 123);
  player.hoverBar(el, { clientX: 338, clientY: 35 });
  assert.deepEqual(shown, [el]);
  shown.length = 0;
  player.hoverBar(el, { clientX: 338, clientY: 180 });
  assert.equal(shown.length, 0);
});

test('horizontal and nested scroll views use their own coordinates', () => {
  shown.length = 0;
  const outer = scroll(false, 0, 0);
  const inner = scroll(true, 40, 30);
  const e = { clientX: 45, clientY: 228 };
  for (const el of [inner, outer]) player.hoverBar(el, e);
  assert.deepEqual(shown, [inner]);
});

test('disabled, fitting and phone scroll views do not reveal an overlay', () => {
  shown.length = 0;
  const el = scroll();
  const e = { clientX: 338, clientY: 35 };
  el._behavior = { enabled: false };
  player.hoverBar(el, e);
  el._behavior.enabled = true;
  el.scrollHeight = el.clientHeight;
  player.hoverBar(el, e);
  el.scrollHeight = 800;
  player.idiom = "phone";
  player.hoverBar(el, e);
  player.idiom = "desktop";
  assert.equal(shown.length, 0);
});

test('scrollbar={false} hides the bar on either axis', () => {
  for (const horizontal of [false, true]) {
    const el = scroll(horizontal);
    assert.equal(player.barShown(el), true);
    el._indicator = false;
    assert.equal(player.barShown(el), false);
    // A built-in bar of the app's takes its place.
    el._indicator = true;
    el._replaced = true;
    assert.equal(player.barShown(el), false);
  }
});

test('a scroll reports its current offset without reading layout after painting the thumb', () => {
  const p = Object.create(Player.prototype);
  p.idiom = 'desktop';
  const actions = [];
  p.showBar = () => actions.push('thumb');
  p.schedule = () => {};
  p.wasm = { nsh_scroll: (...args) => actions.push(args) };
  let top = 80;
  const el = {
    _id: 3, _applied: 1, _pull: 2,
    get scrollLeft() { actions.push('left'); return 5; },
    get scrollTop() { actions.push('top'); return top; },
  };
  p.scrolled(el);
  assert.deepEqual(actions, ['left', 'top', 'thumb', [3, 5, 78, 1]]);

  // A notification raised inside an engine call observes the offset and
  // the applied command together when it can enter the engine again.
  actions.length = 0;
  p.call(() => {
    p.scrolled(el);
    top = 100;
    el._applied = 2;
  });
  assert.deepEqual(actions, ['left', 'top', 'thumb', [3, 5, 98, 2]]);

  actions.length = 0;
  p.trapped = true;
  p.scrolled(el);
  assert.deepEqual(actions, ['thumb']);
});

test('scrollbarInset keeps the bar clear of bars floating over the view', () => {
  shown.length = 0;
  const el = scroll();
  el._behavior = { enabled: true, bar: [20, 10, 60, 0] };
  // Its track runs between the top and bottom insets.
  assert.deepEqual(player.barThumb(el).slice(0, 2), [22, 32]);
  el.scrollTop = 600;
  const [start, len] = player.barThumb(el);
  assert.equal(start + len, 200 - 60 - 2);
  el.scrollTop = 0;
  // It runs along the right edge moved in by the right inset.
  assert.equal(player.barEdge(el), 290);
  player.hoverBar(el, { clientX: 40 + 285, clientY: 30 + 30 });
  assert.deepEqual(shown, [el]);
  shown.length = 0;
  player.hoverBar(el, { clientX: 40 + 295, clientY: 30 + 30 });
  player.hoverBar(el, { clientX: 40 + 285, clientY: 30 + 10 });
  assert.equal(shown.length, 0);
  // No room between the insets: no bar.
  el._behavior.bar = [100, 0, 95, 0];
  assert.equal(player.barThumb(el), null);
  // A horizontal one runs between the left and right insets, up by the bottom one.
  const h = scroll(true);
  h._behavior = { enabled: true, bar: [0, 30, 20, 10] };
  assert.equal(player.barThumb(h)[0], 12);
  assert.equal(player.barEdge(h), 180);
});

test('a nested horizontal bar sits on the visible part of its view', () => {
  const outer = {
    clientWidth: 300, clientHeight: 200,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 300, bottom: 200 }),
  };
  const inner = {
    _horizontal: true, clientWidth: 300, clientHeight: 1000,
    parentElement: outer,
    getBoundingClientRect: () => ({ left: 0, top: -80, right: 300, bottom: 920 }),
  };
  const style = { overflow: 'auto', overflowX: 'auto', overflowY: 'auto', zoom: '' };
  const previous = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => style;
  try {
    assert.deepEqual(player.barVisible(inner), { top: 80, left: 0, bottom: 280, right: 300 });
    assert.equal(player.barEdge(inner), 280);
  } finally {
    if (previous) globalThis.getComputedStyle = previous;
    else delete globalThis.getComputedStyle;
  }
});

test('unnested scroll skips layout reads and nested scroll batches reads before writes without querySelectorAll', () => {
  const p = Object.create(Player.prototype);
  p.idiom = 'desktop';
  p.scrolls = new Set();
  p.schedule = () => {};
  p.fadeEdges = () => {};
  p.wasm = { nsh_scroll: () => {} };
  const root = { _id: 0, _clips: false, parentElement: null };
  p.root = root;

  // Unnested scroll view: zero getBoundingClientRect / getComputedStyle / querySelectorAll.
  let styleReads = 0;
  const previous = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => { styleReads++; return { overflow: 'visible', zoom: '' }; };
  try {
    const plainWrap = { _id: 1, _clips: false, parentElement: root };
    const topScroll = {
      _id: 2, _kind: 'scroll', _clips: true, _indicator: true, _applied: 0,
      parentElement: plainWrap, isConnected: true,
      clientWidth: 300, clientHeight: 200, scrollWidth: 300, scrollHeight: 1000,
      scrollLeft: 0, scrollTop: 40,
      getBoundingClientRect() { throw new Error('unnested scroll must not read layout'); },
      querySelectorAll() { throw new Error('scroll must not call querySelectorAll'); },
    };
    p.scrolls.add(topScroll);
    assert.equal(p.barVisible(topScroll), null);
    assert.equal(p.barEdge(topScroll), 300);
    assert.equal(styleReads, 0);

    // Nested scroll inside outer: reads happen before any DOM style writes,
    // and NSH _clips avoids getComputedStyle altogether.
    const ops = [];
    const outerThumb = { style: { display: '', set cssText(v) { ops.push(['write', 'outer', v]); } } };
    const innerThumb = { style: { display: '', set cssText(v) { ops.push(['write', 'inner', v]); } } };
    const builtInCell = { style: { set translate(v) { ops.push(['write', 'builtin', v]); }, get translate() { return ''; } } };
    const inner = {
      _id: 3, _kind: 'scroll', _clips: true, _horizontal: true, _indicator: true, _hasPinned: true,
      isConnected: true, currentCSSZoom: 1,
      clientWidth: 300, clientHeight: 1000, scrollWidth: 900, scrollHeight: 1000,
      scrollLeft: 0, scrollTop: 0,
      _bar: { firstChild: innerThumb },
      children: [{ _pinned: true, _anchor: { firstElementChild: builtInCell } }],
      getBoundingClientRect() {
        ops.push(['read', 'inner']);
        return { left: 0, top: -80, right: 300, bottom: 920 };
      },
    };
    const outer = {
      _id: 4, _kind: 'scroll', _clips: true, _indicator: true, _applied: 0,
      parentElement: root, isConnected: true, currentCSSZoom: 1,
      clientWidth: 300, clientHeight: 200, scrollWidth: 300, scrollHeight: 1000,
      scrollLeft: 0, scrollTop: 80,
      _bar: { firstChild: outerThumb },
      contains: (node) => node === inner,
      getBoundingClientRect() {
        ops.push(['read', 'outer']);
        return { left: 0, top: 0, right: 300, bottom: 200 };
      },
      querySelectorAll() { throw new Error('nested scroll must not call querySelectorAll'); },
    };
    inner.parentElement = outer;
    p.scrolls.add(outer);
    p.scrolls.add(inner);

    p.scrolled(outer);
    clearTimeout(outer._barTimer);
    assert.equal(styleReads, 0);
    const firstWrite = ops.findIndex(([kind]) => kind === 'write');
    const lastRead = ops.findLastIndex(([kind]) => kind === 'read');
    assert.ok(firstWrite > lastRead && lastRead >= 0, `expected all reads before writes: ${JSON.stringify(ops)}`);
    assert.ok(ops.some(([k, t, v]) => k === 'write' && t === 'builtin' && v === '0px -720px'));

    // Completely scrolled out of sight: barEdge is null and built-in bar does not shift.
    inner.getBoundingClientRect = () => ({ left: 0, top: 300, right: 300, bottom: 1300 });
    const hidden = p.barVisible(inner);
    assert.equal(p.barEdge(inner, hidden), null);
    assert.deepEqual(p.builtInBarShift(inner, hidden), [0, 0]);
    assert.equal(p.barHit(inner, { clientX: 20, clientY: 195 }), false);
  } finally {
    if (previous) globalThis.getComputedStyle = previous;
    else delete globalThis.getComputedStyle;
  }
});

// Sticky list cells: the few DOM operations their tracks use.
class Node {
  constructor(props) {
    const names = new Set();
    const classList = {
      add: (name) => names.add(name),
      remove: (name) => names.delete(name),
      toggle: (name, on) => (on ? names.add(name) : names.delete(name)),
      contains: (name) => names.has(name),
    };
    Object.assign(this, { parentNode: null, children: [], style: {}, className: '', classList }, props);
  }
  get nextSibling() {
    const siblings = this.parentNode?.children ?? [];
    return siblings[siblings.indexOf(this) + 1] ?? null;
  }
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  contains(node) {
    for (let n = node; n; n = n.parentNode) if (n === this) return true;
    return false;
  }
  matches(selectors) {
    const names = this.className.split(/\s+/);
    return selectors.split(',').some((s) => {
      const name = s.trim().replace(/^\./, '');
      return this.classList.contains(name) || names.includes(name);
    });
  }
  querySelectorAll(selector) {
    const out = [];
    const walk = (node) => {
      for (const child of node.children) {
        if (child.matches(selector)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  insertBefore(child, before) {
    child.remove();
    const at = before ? this.children.indexOf(before) : -1;
    this.children.splice(at < 0 ? this.children.length : at, 0, child);
    child.parentNode = this;
  }
  append(child) {
    this.insertBefore(child, null);
  }
  remove() {
    if (!this.parentNode) return;
    this.parentNode.children.splice(this.parentNode.children.indexOf(this), 1);
    this.parentNode = null;
  }
  replaceWith(other) {
    this.parentNode.insertBefore(other, this);
    this.remove();
  }
}
globalThis.document = { createElement: () => new Node() };
globalThis.getSelection = () => ({ rangeCount: 0 });

/** A list 300 wide with cells 1, 3 and 5 at 0, 40 and 500, 40 tall. */
function list(horizontal = false) {
  const p = Object.create(Player.prototype);
  p.views = new Map();
  const el = new Node({
    _id: 0, _kind: 'scroll', _horizontal: horizontal, _spacer: new Node(), className: 'nsh-v nsh-scroll',
    clientWidth: 300, clientHeight: 200,
    getBoundingClientRect() {
      return { left: 0, top: 0, right: this.clientWidth, bottom: this.clientHeight };
    },
  });
  el.append(el._spacer);
  p.views.set(0, el);
  for (const [id, at] of [[1, 0], [3, 40], [5, 500]]) {
    const cell = new Node({ _id: id });
    p.views.set(id, cell);
    el.append(cell);
    p.op_f(['f', id, ...(horizontal ? [at, 0, 40, 300] : [0, at, 300, 40])]);
  }
  return { p, el, cell: (id) => p.views.get(id) };
}

test('sticky cells stick in tracks along their travel', () => {
  const { p, el, cell } = list();
  p.op_sticky(['sticky', 0, [[1, 0, 460], [5, 500, 1e9]]]);
  p.op_scs(['scs', 0, 300, 1000]);
  const track = cell(1).parentNode;
  assert.equal(track.className, 'nsh-track');
  assert.equal(track.parentNode, el);
  // Their z-index stays inside the list.
  assert.ok(el.classList.contains('nsh-sticky'));
  // Pushed out where the next one's track starts, at 500.
  assert.deepEqual(track.style, { left: '0px', top: '0px', width: '0px', height: '500px' });
  assert.deepEqual(cell(1).style, { left: 'auto', top: '0px', width: '300px', height: '40px' });
  assert.equal(cell(3).parentNode, el);
  // The last one travels to the end of the content, as it grows.
  assert.equal(cell(5).parentNode.style.height, '500px');
  p.op_scs(['scs', 0, 300, 1200]);
  assert.equal(cell(5).parentNode.style.height, '700px');
  // A new frame moves the track, and the cell stays in it.
  const last = cell(5).parentNode;
  p.op_f(['f', 5, 0, 520, 300, 40]);
  p.op_sticky(['sticky', 0, [[1, 0, 480], [5, 520, 1e9]]]);
  assert.equal(cell(5).parentNode, last);
  assert.deepEqual([last.style.top, last.style.height, cell(5).style.top], ['520px', '680px', '0px']);
});

test('the last track ends at its cell until the content size arrives', () => {
  const { p, cell } = list();
  p.op_sticky(['sticky', 0, [[5, 500, 1e9]]]);
  assert.equal(cell(5).parentNode.style.height, '40px');
});

test('cells that stop being sticky go back to their frames', () => {
  const { p, el, cell } = list();
  p.op_sticky(['sticky', 0, [[1, 0, 460], [5, 500, 1e9]]]);
  const track = cell(1).parentNode;
  // Recycled: cell 1 shows a row at 900 now.
  p.op_f(['f', 1, 0, 900, 300, 40]);
  p.op_sticky(['sticky', 0, [[5, 500, 1e9]]]);
  assert.equal(cell(1).parentNode, el);
  assert.equal(el.children.includes(track), false);
  assert.deepEqual(cell(1).style, { left: '0px', top: '900px', width: '300px', height: '40px' });
  // A removed cell takes its track along.
  const last = cell(5).parentNode;
  p.views.delete(5);
  p.op_sticky(['sticky', 0, []]);
  assert.equal(el.children.includes(last), false);
  assert.ok(!el.classList.contains('nsh-sticky'));
});

test('sticky cells of horizontal lists travel along x', () => {
  const { p, cell } = list(true);
  p.op_sticky(['sticky', 0, [[1, 0, 460], [5, 500, 1e9]]]);
  p.op_scs(['scs', 0, 1000, 300]);
  assert.deepEqual(cell(1).parentNode.style, { left: '0px', top: '0px', width: '500px', height: '0px' });
  assert.deepEqual(cell(1).style, { left: '0px', top: 'auto', width: '40px', height: '300px' });
});

test('a pinned bar anchors outside the scrolling layer in both axes', () => {
  const { p, el, cell } = list();
  const bar = cell(1);
  bar.classList.add('nsh-box-none');
  bar.style.pointerEvents = '';
  el._pull = 24;
  p.op_scs(['scs', 0, 300, 1000]);
  p.op_sticky(['sticky', 0, [[1, 0, 0, 1]]]);
  const track = bar.parentNode.parentNode;
  const anchor = bar.parentNode;
  assert.equal(track.parentNode, el);
  assert.equal(track._pinned, true);
  assert.equal(anchor.style.position, 'sticky');
  assert.equal(anchor.style.width, '0px');
  assert.equal(anchor.style.height, '0px');
  assert.equal(anchor.style.marginRight, 'auto');
  // The bar keeps its `pointer-events: box-none` semantics: its width and
  // height are zero across the scroll axis and do not cover the content.
  assert.equal(track.style.pointerEvents, undefined);
  assert.equal(bar.style.pointerEvents, '');
  assert.ok(bar.classList.contains('nsh-box-none'));
  assert.deepEqual(track.style, {
    zIndex: '6', left: '0px', top: '-4096px', width: '0px', height: '5096px',
  });
  assert.deepEqual(bar.style, {
    pointerEvents: '', left: '0px', top: '0px', right: 'auto', bottom: 'auto', width: '300px', height: '40px',
  });
  // Pulling the content into a layer leaves the bar under the scroll view.
  const layer = p.ensureLayer(el);
  assert.equal(track.parentNode, el);
  assert.equal(anchor.parentNode, track);
  assert.equal(bar.parentNode, anchor);
  assert.equal(cell(3).parentNode, layer);
  // Unpinning restores the cell inside the layer, with its own events.
  p.op_sticky(['sticky', 0, []]);
  assert.equal(bar.parentNode, layer);
  assert.equal(bar.style.pointerEvents, '');
});

test('a removed pinned bar does not come back from its track', () => {
  const { p, el, cell } = list();
  p.op_sticky(['sticky', 0, [[1, 0, 0, 1]]]);
  const bar = cell(1);
  const track = bar.parentNode.parentNode;
  // `MountItem::Remove` may already have taken the view out of the DOM.
  bar.remove();
  p.views.delete(1);
  p.op_sticky(['sticky', 0, []]);
  assert.equal(bar.parentNode, null);
  assert.equal(el.children.includes(track), false);
});

test('a pinned horizontal bar stays inside the viewport right to left', () => {
  const { p, el, cell } = list(true);
  p.root = { dir: 'ltr' };
  el._frame = [0, 0, 300, 200];
  el.clientWidth = 300;
  p.op_scs(['scs', 0, 1000, 200]);
  p.op_sticky(['sticky', 0, [[1, 0, 0, 1]]]);
  // Offsets count from the left either way: so does the track.
  for (const rtl of [false, true]) {
    p.op_dir(['dir', rtl]);
    const track = cell(1).parentNode.parentNode;
    assert.equal(track.parentNode, el);
    assert.deepEqual([track.style.left, track.style.width], ['-4096px', '5096px']);
  }
});

test('ordering a selectable scroll view skips its pinned bar', () => {
  const { p, el, cell } = list();
  p.op_scs(['scs', 0, 300, 1000]);
  p.op_sticky(['sticky', 0, [[5, 500, 1e9], [1, 0, 460], [3, 0, 0, 1]]]);
  const normal = [cell(1).parentNode, cell(5).parentNode];
  const pinned = cell(3).parentNode.parentNode;
  el.insertBefore(normal[0], null);
  assert.deepEqual(el.children.filter((n) => n._list), [normal[1], pinned, normal[0]]);
  p.orderSelecting(el, true);
  const order = el.children.filter((n) => n._list).map((n) => (n._pinned ? n._anchor.firstElementChild : n.firstElementChild)._id);
  assert.deepEqual(order, [1, 5, 3]);
});

test('tracks stay with the cells in a content layer', () => {
  // A layer made after the tracks takes them along.
  const before = list();
  before.p.op_sticky(['sticky', 0, [[1, 0, 460]]]);
  const layer = before.p.ensureLayer(before.el);
  assert.equal(before.cell(1).parentNode.parentNode, layer);
  assert.equal(before.cell(3).parentNode, layer);
  // Tracks made after it go into it.
  const after = list();
  after.p.ensureLayer(after.el);
  after.p.op_sticky(['sticky', 0, [[1, 0, 460]]]);
  assert.equal(after.cell(1).parentNode.parentNode, after.el._layer);
});

// Fading edges (`fadingEdgeLength`): the shared math, then the mask.
const { fadingEdges } = await import('data:text/javascript;base64,' + Buffer.from(source + '\nexport { fadingEdges };').toString('base64'));

test('fading edges grow in with the content beyond them, as the core fades them', () => {
  const fade = [12, 20];
  // At the top: nothing above, the whole length below.
  assert.deepEqual(fadingEdges(fade, 100, 300, 0), [[12, 0], [20, 1]]);
  // Six points down: the top fade is half grown in.
  assert.deepEqual(fadingEdges(fade, 100, 300, 6)[0], [12, 0.5]);
  // At the end, and overscrolled past it: nothing below.
  assert.equal(fadingEdges(fade, 100, 300, 200)[1][1], 0);
  assert.equal(fadingEdges(fade, 100, 300, 230)[1][1], 0);
  // Content that fits does not fade.
  assert.deepEqual(fadingEdges([12, 12], 100, 80, 0).map(([, s]) => s), [0, 0]);
  // A length is held to half the viewport.
  assert.deepEqual(fadingEdges([80, 80], 100, 400, 150).map(([l]) => l), [50, 50]);
});

/** A list as `list()` makes it, 300 × 200 over content 1000 tall (or wide),
 * whose browser can draw fading edges. */
function faded(horizontal = false) {
  const made = list(horizontal);
  made.p.fadeMask = 'mask';
  made.p.op_f(['f', 0, 0, 0, 300, 200]);
  made.p.op_scs(['scs', 0, ...(horizontal ? [1000, 200] : [300, 1000])]);
  return made;
}
const behavior = (fade) => ({ enabled: true, snapOffsets: [], minZoom: 1, maxZoom: 1, fade });

test('fading edges mask the content layer, never the scroll bars', () => {
  const { p, el, cell } = faded();
  // nsh's own bar (desktop) and a built-in bar of the app's stay out of the layer.
  const bar = new Node({ className: 'nsh-bar' });
  el.insertBefore(bar, el.children[0]);
  p.op_sticky(['sticky', 0, [[1, 0, 0, 1]]]);
  p.op_sbh(['sbh', 0, behavior([12, 20])]);
  const layer = el._layer;
  assert.equal(layer.parentNode, el);
  assert.equal(cell(3).parentNode, layer);
  assert.equal(bar.parentNode, el);
  assert.equal(cell(1).parentNode.parentNode.parentNode, el);
  // A fade-only layer leaves the wheel the browser's.
  assert.equal(el._layerMoves, undefined);
  assert.equal(el.style.maskImage, undefined);
  // At the top only the bottom fades; the image reaches a content's length
  // (1000 + 200) past the viewport both ways, and across all of it.
  const pad = 1200;
  assert.equal(layer.style.maskImage,
    `linear-gradient(to bottom, rgba(0,0,0,1) ${pad}px, #000 ${pad + 12}px, #000 ${pad + 180}px, rgba(0,0,0,0) ${pad + 200}px)`);
  assert.equal(layer.style.maskSize, `1200px ${200 + 2 * pad}px`);
  assert.equal(layer.style.maskPosition, `-600px ${-pad}px`);
  assert.equal(layer.style.maskRepeat, 'no-repeat');
  // The layer's box takes in the content, its views where they were: back
  // a viewport past its origin (a transparent border), to the content's end.
  assert.deepEqual(['left', 'top', 'borderLeft', 'borderTop', 'width', 'height', 'transformOrigin'].map((k) => layer.style[k]),
    ['-300px', '-200px', '300px solid transparent', '200px solid transparent', '600px', '1200px', '300px 200px']);
  assert.deepEqual([layer.style.maskOrigin, layer.style.maskClip], ['padding-box', 'border-box']);
  // Six down, the top is half grown in, and the mask moves with the viewport.
  p.wasm = { nsh_scroll: () => undefined };
  el.scrollLeft = 0;
  el.scrollTop = 6;
  p.scrolled(el);
  assert.match(layer.style.maskImage, /^linear-gradient\(to bottom, rgba\(0,0,0,0\.5\) 1200px, #000 1212px,/);
  assert.equal(layer.style.maskPosition, `-600px ${6 - pad}px`);
  // Mid-way only the position changes.
  el.scrollTop = 400;
  p.scrolled(el);
  const image = layer.style.maskImage;
  el.scrollTop = 500;
  p.scrolled(el);
  assert.equal(layer.style.maskImage, image);
  assert.equal(layer.style.maskPosition, `-600px ${500 - pad}px`);
  // At the end only the top fades.
  el.scrollTop = 800;
  p.scrolled(el);
  assert.match(layer.style.maskImage, /rgba\(0,0,0,0\) 1200px, .* rgba\(0,0,0,1\) 1400px\)$/);
  // Content that fits: no mask.
  p.op_scs(['scs', 0, 300, 150]);
  assert.equal(layer.style.maskImage, '');
  p.op_scs(['scs', 0, 300, 1000]);
  assert.notEqual(layer.style.maskImage, '');
  // Zero lengths: no mask at all.
  p.op_sbh(['sbh', 0, behavior([0, 0])]);
  for (const k of ['Image', 'Size', 'Position', 'Repeat', 'Origin', 'Clip']) assert.equal(layer.style[`mask${k}`], '');
  for (const k of ['left', 'top', 'width', 'height', 'borderLeft', 'borderTop']) assert.equal(layer.style[k], '');
});

test('fading edges follow a resize, a pull and the browser', () => {
  const { p, el } = faded();
  p.op_sbh(['sbh', 0, behavior([12, 20])]);
  const layer = el._layer;
  // Taller: the viewport and the image grow with it.
  p.op_f(['f', 0, 0, 0, 300, 400]);
  assert.match(layer.style.maskImage, /#000 1780px, rgba\(0,0,0,0\) 1800px\)$/);
  // Pulled to refresh: the layer moves down, the mask in it up.
  el._pull = 30;
  p.placeLayer(el);
  assert.equal(layer.style.maskPosition, `-600px ${-30 - 1400}px`);
  // A browser that cannot draw them shows the content unfaded.
  const plain = faded();
  plain.p.fadeMask = '';
  plain.p.op_sbh(['sbh', 0, behavior([12, 20])]);
  assert.equal(plain.el._layer, undefined);
});

test('a horizontal view fades its left and right, right to left too', () => {
  // The offset counts from the left in both.
  for (const dir of ['ltr', 'rtl']) {
    const { p, el } = faded(true);
    p.root = { dir };
    p.op_sbh(['sbh', 0, behavior([10, 10])]);
    const layer = el._layer;
    // At 0, the right fades.
    assert.match(layer.style.maskImage, /^linear-gradient\(to right, rgba\(0,0,0,1\) 1300px, .* rgba\(0,0,0,0\) 1600px\)$/);
    assert.equal(layer.style.maskPosition, `-1300px -400px`);
    // At the right end, the left.
    p.wasm = { nsh_scroll: () => undefined };
    el.scrollLeft = 700;
    el.scrollTop = 0;
    p.scrolled(el);
    assert.match(layer.style.maskImage, /^linear-gradient\(to right, rgba\(0,0,0,0\) 1300px, .* rgba\(0,0,0,1\) 1600px\)$/);
    assert.equal(layer.style.maskPosition, `${700 - 1300}px -400px`);
  }
});

// Wheel and key glides (`scrollSmoothly`): their animation frames run one
// at a time, a frame apart on the tests' clock (`performance.now`).
const frames = new Map();
let lastFrame = 0;
let clock = 0;
globalThis.requestAnimationFrame = (f) => (frames.set(++lastFrame, f), lastFrame);
globalThis.cancelAnimationFrame = (id) => frames.delete(id);
function runFrames(n = 120) {
  for (let i = 0; i < n && frames.size; i++) {
    clock += 16.7;
    const due = [...frames.values()];
    frames.clear();
    for (const f of due) f(clock);
  }
}

/** A vertical scroll view 300 × 200 with content 5000 tall, at the top, and
 * in it `full`, a scroll view whose content fits: a wheel over it is one the
 * browser would leave on `full`, so nsh scrolls the outer view itself
 * (`wheel`), as the glide tests need. */
function scroller() {
  const p = Object.create(Player.prototype);
  p.root = { parentNode: null };
  p.size = [300, 200];
  p.shaderViews = new Set();
  // A scroll that ends and a scroll key tell the engine (`nsh_scroll_ended`,
  // `nsh_key_scroll`), which these players run without; -1: the engine is
  // not due again (`schedule`).
  p.keyScrolls = [];
  p.wasm = {
    nsh_scroll_ended: () => -1,
    nsh_scroll: () => -1,
    nsh_key_scroll: (id, kind, amount) => (p.keyScrolls.push([id, kind, amount]), -1),
  };
  const el = new Node({
    _id: 1, _kind: 'scroll', _events: new Set(), _applied: 0, parentNode: p.root,
    clientWidth: 300, clientHeight: 200, scrollWidth: 300, scrollHeight: 5000, scrollLeft: 0, scrollTop: 0,
    getBoundingClientRect() {
      return { left: 0, top: 0, right: this.clientWidth, bottom: this.clientHeight };
    },
    scrollTo({ left, top }) {
      this.scrollLeft = Math.min(Math.max(left, 0), this.scrollWidth - this.clientWidth);
      this.scrollTop = Math.min(Math.max(top, 0), this.scrollHeight - this.clientHeight);
    },
  });
  const full = {
    _id: 3, _kind: 'scroll', _events: new Set(), _applied: 0, parentNode: el, isConnected: true,
    clientWidth: 300, clientHeight: 100, scrollWidth: 300, scrollHeight: 100, scrollLeft: 0, scrollTop: 0,
  };
  p.views = new Map([[1, el], [3, full]]);
  return { p, el, full };
}
const wheel = (el, deltaY) => ({ deltaMode: 0, deltaX: 0, deltaY, target: el, preventDefault() {} });
/** A wheel event over `target` that records whether it was prevented. */
function tracked(target, deltaY, deltaMode = 0) {
  const e = { deltaMode, deltaX: 0, deltaY, target, prevented: false };
  e.preventDefault = () => { e.prevented = true; };
  return e;
}

test('scroll commands win over a wheel or key glide', (t) => {
  t.mock.method(performance, 'now', () => clock);
  const commands = [
    [['cmd', 1, 'scrollTo', 0, 0, false], 0],
    [['cmd', 1, 'scrollTo', 0, 0, true], 0],
    [['cmd', 1, 'scrollToEnd', false], 4800],
  ];
  for (const key of [false, true]) {
    for (const [command, end] of commands) {
      const { p, el, full } = scroller();
      if (key) p.scrollKey({ key: 'PageDown', shiftKey: false }, el);
      else p.wheel({ ...wheel(full, 22.5), deltaMode: 1 });
      runFrames(2);
      assert.ok(el._glide && el.scrollTop > 0, 'gliding');
      p.op_cmd(command);
      runFrames();
      assert.equal(el.scrollTop, end, `${command[2]} after a ${key ? 'key' : 'wheel'}`);
      assert.equal(el._glide, null);
      assert.equal(el._driven, 0);
      assert.equal(el._applied, 1);
    }
  }
});

test('a command the ends of the content hold in place reports where the view is', () => {
  const { p, el } = scroller();
  const reports = [];
  p.wasm.nsh_scroll = (...report) => (reports.push(report), -1);
  // Within the content: the browser's scroll event reports a move, and one
  // that leaves the view where it was asked to be changes nothing.
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 40, false]);
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 40, false]);
  runFrames(1);
  assert.deepEqual(reports, []);
  // Content that fits stays at its start, and no scroll event says so.
  el.scrollTop = 0;
  el.scrollHeight = 48;
  el.clientHeight = 48;
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 300, false]);
  runFrames(1);
  assert.deepEqual(reports, [[1, 0, 0, 3]]);
  // An `onScroll` that scrolls there again runs once a frame, not in itself.
  p.wasm.nsh_scroll = (...report) => {
    reports.push(report);
    p.op_cmd(['cmd', 1, 'scrollTo', 0, 300, false]);
    return -1;
  };
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 300, false]);
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 300, false]);
  assert.equal(reports.length, 1);
  runFrames(1);
  assert.equal(reports.length, 2);
  runFrames(1);
  assert.equal(reports.length, 3);
  // A view that is gone reports nothing.
  p.views.delete(1);
  runFrames(1);
  assert.equal(reports.length, 3);
});

test('scroll keys tell the engine, End as End', (t) => {
  t.mock.method(performance, 'now', () => clock);
  const { p, el } = scroller();
  p.scrollKey({ key: 'End', shiftKey: false }, el);
  p.scrollKey({ key: 'PageUp', shiftKey: false }, el);
  runFrames();
  // The key's own move (3: to the end, 1: by pages): a list follows its
  // end from End on; Page Up leaves it.
  assert.deepEqual(p.keyScrolls, [[1, 3, 0], [1, 1, -1]]);
});

test('a glide moves with the content the core keeps in place', (t) => {
  t.mock.method(performance, 'now', () => clock);
  const { p, el, full } = scroller();
  p.wheel({ ...wheel(full, 22.5), deltaMode: 1 });
  runFrames(2);
  const at = el.scrollTop;
  p.op_sb(['sb', 1, 0, 100]);
  assert.equal(el.scrollTop, at + 100);
  runFrames();
  assert.equal(el.scrollTop, 1000);
  assert.equal(el._applied, 1);
  // A touchpad's scroll goes on from there too.
  const pad = scroller();
  pad.p.wheel(wheel(pad.full, 20));
  pad.p.op_sb(['sb', 1, 0, 100]);
  pad.p.wheel(wheel(pad.full, 20));
  assert.equal(pad.el.scrollTop, 140);
});

test('a scroll a command stops ends once, with or without moving', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // Each from `start`, scrolled 40 down.
  const commands = [
    [['cmd', 1, 'scrollTo', 0, 40, false], 0, 40],
    [['cmd', 1, 'scrollTo', 0, 40, true], 0, 40],
    [['cmd', 1, 'scrollToEnd', false], 4760, 4800],
    [['cmd', 1, 'scrollTo', 0, 0, false], 0, 0],
  ];
  for (const [command, start, end] of commands) {
    const { p, el, full } = scroller();
    el.scrollTop = start;
    const ends = [];
    el._events.add('onScrollEnd');
    p.event = (id, name, e) => ends.push(e.y);
    // A touchpad moves the view at once; its end waits for it to settle,
    // and the browser's `scrollend` meanwhile is not the end.
    p.wheel(wheel(full, 20));
    p.wheel(wheel(full, 20));
    p.scrollEnded(el);
    const at = el.scrollTop;
    p.op_cmd(command);
    // An animated command runs out its own frames (`animateScroll`).
    runFrames();
    t.mock.timers.tick(200);
    // The browser's `scrollend` follows a scroll that moved, only then.
    if (el.scrollTop !== at) p.scrollEnded(el);
    assert.deepEqual(ends, [end], command.slice(2).join(' '));
    assert.equal(el._driven, 0);
  }
});

test('fractional scroll commands end once at the browser destination', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // Commands that do not animate are the browser's scroll; animated ones
  // run their own frames and end on the last of them, below.
  for (const destination of [40, 40.5]) {
    const { p, el, full } = scroller();
    const ends = [];
    el._events.add('onScrollEnd');
    p.event = (id, name, e) => ends.push(e.y);
    p.wheel(wheel(full, 20));
    p.wheel(wheel(full, 20));
    // Model a browser that rounds to physical pixels, including a
    // destination that rounds back to the current position.
    el.scrollTo = () => { el.scrollTop = destination; };
    p.op_cmd(['cmd', 1, 'scrollTo', 0, 40.4, false]);
    assert.deepEqual(ends, []);
    if (destination !== 40) p.scrollEnded(el);
    t.mock.timers.tick(200);
    assert.deepEqual(ends, [destination]);
    if (destination === 40) {
      p.scrollEnded(el);
      assert.deepEqual(ends, [destination]);
    }
  }
});

test('an animated command lands in its own time, whatever the distance', (t) => {
  t.mock.method(performance, 'now', () => clock);
  const { p, el } = scroller();
  p.call = () => {};
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  el.scrollTop = 2500;
  const started = clock;
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 0, true]);
  // It moves on its frames, not by handing the scroll to the browser.
  assert.equal(el.scrollTop, 2500);
  assert.equal(el._driven, 1);
  runFrames(1);
  assert.ok(el.scrollTop < 2500 && el.scrollTop > 2000, `moved to ${el.scrollTop}`);
  runFrames();
  assert.equal(el.scrollTop, 0);
  assert.deepEqual(ends, [0]);
  assert.equal(el._driven, 0);
  // 300 ms, as the core's own scroll animation takes on the other
  // platforms, and a frame to pass 1.
  assert.ok(clock - started < 320, `took ${clock - started} ms`);
  // The browser's `scrollend` for the frames it drew is not another end.
  p.scrollEnded(el);
  assert.deepEqual(ends, [0]);
});

test('an animated command whose frames stop ends where it was going', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  p.call = () => {};
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  el.scrollTop = 2500;
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 0, true]);
  runFrames(2);
  // A hidden tab stops asking for frames.
  frames.clear();
  t.mock.timers.tick(600);
  assert.equal(el.scrollTop, 0);
  assert.deepEqual(ends, [0]);
  assert.equal(el._driven, 0);
});

test('the user takes over an animated command', (t) => {
  t.mock.method(performance, 'now', () => clock);
  const { p, el } = scroller();
  p.call = () => {};
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  el.scrollTop = 2500;
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 0, true]);
  runFrames(2);
  const at = el.scrollTop;
  // `op_c` listens for these on the view; the player under test has none,
  // so take over as they do.
  p.endScrollAnimation(el, false);
  runFrames();
  assert.equal(el.scrollTop, at, 'left where the user took it over');
  assert.equal(el._driven, 0);
  assert.deepEqual(ends, [], 'the scroll goes on as the user scrolls it');
});

test('the anchoring scroll of a list does not stop the animation beside it', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  p.call = () => {};
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  el.scrollTop = 2000;
  // The commit that loads a page of rows above an inverted list: it keeps
  // what shows in place, then scrolls to one of the rows it loaded.
  p.op_sb(['sb', 1, 0, 1200]);
  assert.equal(el.scrollTop, 3200);
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 0, true]);
  // The browser's `scrollend` for the anchoring scroll arrives once the
  // animation beside it is under way: not its end.
  p.scrollEnded(el);
  runFrames(2);
  assert.ok(el._smooth, 'still animating');
  const at = el.scrollTop;
  // The next commit's anchoring moves the content and the animation with
  // it, so it goes on from the content it was on.
  p.op_sb(['sb', 1, 0, 400]);
  assert.equal(el.scrollTop, at + 400);
  assert.equal(el._smooth.y, 400);
  runFrames();
  assert.equal(el.scrollTop, 400);
  assert.deepEqual(ends, [400]);
});

test('a glide whose frames stop ends where it was going, once', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el, full } = scroller();
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  p.call = () => {};
  p.wheel({ ...wheel(full, 22.5), deltaMode: 1 });
  runFrames(2);
  assert.ok(el._glide && el.scrollTop < 900, 'gliding');
  // No more frames (a hidden tab): its frame stays queued.
  t.mock.timers.tick(200);
  assert.deepEqual(ends, [], 'its frames have not stopped for long yet');
  clock += 400;
  t.mock.timers.tick(200);
  assert.equal(el.scrollTop, 900);
  assert.deepEqual(ends, [900]);
  assert.equal(el._glide, null);
  assert.equal(el._driven, 0);
  frames.clear();
  t.mock.timers.tick(1000);
  assert.deepEqual(ends, [900]);
});

test('a glide interrupted by direct input continues from its displayed position', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  p.scrollSmoothly(el, 0, 900, true);
  runFrames(2);
  const at = el.scrollTop;
  p.scrollSmoothly(el, 0, 0.25, false);
  assert.equal(el.scrollTop, at + 0.25, 'no accumulated destination is applied');
  runFrames();
  assert.equal(el.scrollTop, at + 0.25, 'cancelled frames cannot catch up');
  t.mock.timers.tick(200);
  assert.equal(el._driven, 0);
});

test('pixel-mode inertia crosses 40 without starting or cancelling a glide', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el, full } = scroller();
  let total = 0;
  for (const d of [120, 80, 40, 39, 20, 5, 1, 0.25]) {
    p.wheel(wheel(full, d));
    total += d;
    assert.equal(el.scrollTop, total);
    assert.equal(el._glide.frame, 0, 'the device already supplies inertia');
    runFrames(2);
  }
  t.mock.timers.tick(200);
  assert.equal(el._driven, 0);
});

test('a view listening to onWheel inside a scroll view takes the wheel', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  const sent = [];
  p.event = (id, name, payload) => sent.push([id, name, payload]);
  p.point = (e) => [e.clientX, e.clientY];
  const canvas = {
    _id: 2, _kind: 'view', _events: new Set(['onWheel']), parentNode: el,
    getBoundingClientRect: () => ({ left: 10, top: 20 }),
  };
  p.views.set(2, canvas);
  p.wheelTracked = new Set([2]);
  let prevented = false;
  const e = { deltaMode: 1, deltaX: 0, deltaY: -3, clientX: 15, clientY: 30, ctrlKey: true, target: canvas, preventDefault() { prevented = true; } };
  p.wheel(e);
  assert.equal(el.scrollTop, 0, 'the scroll view around does not scroll');
  assert.ok(prevented);
  assert.deepEqual(sent, [[2, 'onWheel', {
    position: { x: 5, y: 10 }, pagePosition: { x: 15, y: 30 }, delta: { x: 0, y: -3 }, deltaMode: 'lines',
    modifiers: { control: true, alt: undefined, shift: undefined, platform: undefined },
  }]]);
  // The scroll view itself listening only observes: it still scrolls (the
  // browser does).
  sent.length = 0;
  canvas._events = new Set();
  el._events = new Set(['onWheel']);
  el.getBoundingClientRect = () => ({ left: 0, top: 0 });
  const own = { ...tracked(el, 20), clientX: 0, clientY: 0 };
  p.wheel(own);
  assert.equal(sent.length, 1);
  assert.equal(own.prevented, false);
  assert.equal(p.wheelLock.el, el);
});

test('one scroll stays on the view that took it, and a scroll going on is only observed', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  const sent = [];
  p.event = (id, name, payload) => sent.push([id, name, payload]);
  p.point = (e) => [e.clientX, e.clientY];
  const canvas = {
    _id: 2, _kind: 'view', _events: new Set(['onWheel']), parentNode: el, isConnected: true,
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
  };
  p.views.set(2, canvas);
  p.wheelTracked = new Set([2]);
  const notch = (target, dy) => ({ deltaMode: 1, deltaX: 0, deltaY: dy, clientX: 0, clientY: 0, target, preventDefault() {} });
  // A notch over the canvas: it takes it.
  p.wheel(notch(canvas, 3));
  assert.equal(sent.at(-1)[0], 2);
  assert.equal(el.scrollTop, 0);
  // The next one comes over the scroll view itself: still the canvas's.
  clock += 50;
  p.wheel(notch(el, 3));
  assert.equal(sent.length, 2);
  assert.equal(sent.at(-1)[0], 2);
  assert.equal(el.scrollTop, 0, 'the scroll view did not take over');
  // After a pause a touchpad scrolls the scroll view; when the canvas
  // comes under the pointer while that scroll goes on, it only observes it.
  el.isConnected = true;
  clock += 300;
  const pad = tracked(el, 20);
  p.wheel(pad);
  assert.equal(pad.prevented, false, 'the browser scrolls it');
  assert.equal(p.wheelLock.el, el);
  clock += 50;
  const over = tracked(canvas, 20);
  p.wheel(over);
  assert.equal(sent.at(-1)[0], 2);
  assert.equal(over.prevented, false, 'the scroll view kept scrolling');
});

test('a wheel the browser would scroll the same way is its own', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  for (const scrollend of [true, false]) {
    const { p, el } = scroller();
    const ends = [];
    el._events.add('onScrollEnd');
    p.event = (id, name, e) => ends.push(e.y);
    // A mouse notch as Chrome and Safari send it: pixels.
    const e = tracked(el, 4);
    p.wheel(e);
    assert.equal(e.prevented, false, 'the browser scrolls it, with its own glide');
    assert.equal(el._glide ?? null, null);
    assert.equal(el._driven ?? 0, 0);
    // Its frames move the view; each keeps the end waiting. A second notch
    // soon after, with the browser's `scrollend` for the first between
    // them, is the same scroll.
    for (const y of [1, 2, 4]) {
      t.mock.timers.tick(50);
      el.scrollTop = y;
      p.scrolled(el);
      if (y === 2) {
        p.scrollEnded(el);
        p.wheel(tracked(el, 2));
      }
    }
    assert.deepEqual(ends, []);
    clock += 300;
    if (scrollend) p.scrollEnded(el);
    else t.mock.timers.tick(200);
    assert.deepEqual(ends, [4], scrollend ? 'the browser\'s scrollend' : 'no scrollend: 200 ms after the last move');
    // Neither the fallback after the browser's end nor a late `scrollend`
    // after the fallback's is another.
    t.mock.timers.tick(1000);
    if (!scrollend) p.scrollEnded(el);
    assert.deepEqual(ends, [4], 'once');
  }
});

test('a key glide a browser wheel interrupts stops where it is', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  p.call = () => {};
  const ends = [];
  el._events.add('onScrollEnd');
  p.event = (id, name, e) => ends.push(e.y);
  p.scrollKey({ key: 'PageDown', shiftKey: false }, el);
  runFrames(2);
  const at = el.scrollTop;
  assert.ok(el._glide && at > 0, 'gliding');
  p.wheel(tracked(el, 4));
  assert.equal(el._glide, null);
  assert.equal(el._driven, 0);
  runFrames();
  assert.equal(el.scrollTop, at, 'its frames do not put the view back');
  assert.deepEqual(ends, [], 'the wheel goes on from there');
  clock += 200;
  t.mock.timers.tick(200);
  assert.deepEqual(ends, [at]);
});

test('nsh scrolls the wheels the browser would not scroll the same way', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // An outer view, past an inner one at its end.
  const outer = scroller();
  const e = tracked(outer.full, 40);
  outer.p.wheel(e);
  assert.ok(e.prevented);
  assert.equal(outer.el.scrollTop, 40);
  // A snapping view: one snap point per scroll.
  const snapping = scroller();
  snapping.el._snapPoints = [0, 200, 400];
  let stepped = 0;
  snapping.p.snapStep = () => stepped++;
  const s = tracked(snapping.el, 40);
  snapping.p.wheel(s);
  assert.ok(s.prevented);
  assert.equal(stepped, 1);
  // A content layer (zoom, pull to refresh): its offsets are nsh's.
  const layered = scroller();
  layered.el.append(layered.el._spacer = new Node());
  layered.p.ensureLayer(layered.el);
  const l = tracked(layered.el, 40);
  layered.p.wheel(l);
  assert.ok(l.prevented);
  assert.equal(layered.el.scrollTop, 40);
  // A layer that only fades the edges leaves the offsets the browser's.
  const faded = scroller();
  faded.el.append(faded.el._spacer = new Node());
  faded.p.ensureLayer(faded.el, false);
  const f = tracked(faded.el, 40);
  faded.p.wheel(f);
  assert.equal(f.prevented, false);
  // A vertical wheel on a horizontal view no vertical one takes.
  const sideways = scroller();
  Object.assign(sideways.el, { _horizontal: true, scrollWidth: 5000, scrollHeight: 200 });
  sideways.p.views.delete(3);
  const h = tracked(sideways.el, 40);
  sideways.p.wheel(h);
  assert.ok(h.prevented);
  assert.equal(sideways.el.scrollLeft, 40);
});

test('browser touch sends intent after drag start only when pulling past a clamped edge', () => {
  for (const [top, dy, expected] of [
    [0, 16, -16], [600, -12, 12], [0, -16, null], [200, 12, null],
    [0.5, 16, -16], [599.5, -12, 12], [0.6, 16, null], [599.4, -12, null],
  ]) {
    const { p, el } = scroller();
    el._events = new Set(['onScrollDragStart', 'onScrollIntent']);
    el.scrollHeight = 800;
    el.scrollTop = top;
    const sent = [];
    p.touchEndListener = () => {};
    p.event = (_, name, payload) => sent.push([name, payload.delta]);
    const pointer = { startX: 0, startY: 50, x: 0, y: 50 + dy, scrolls: [el] };
    p.touchScroll(pointer);
    p.touchScroll(pointer);
    const events = [['onScrollDragStart', undefined]];
    if (expected !== null) events.push(['onScrollIntent', expected]);
    assert.deepEqual(sent, events);
  }
});

test('native wheel reports directional onScrollIntent on the receiving scroll view, including at edges', (t) => {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el } = scroller();
  el._events = new Set(['onScrollIntent']);
  el.scrollTop = 200;
  const sent = [];
  p.event = (id, name, payload) => sent.push([id, name, payload]);
  const mid = tracked(el, -12);
  p.wheel(mid);
  assert.ok(!mid.prevented, 'native wheel stays browser-driven');
  // Single-screen list at top edge: upward wheel still reports scroll intent without taking over browser scroll.
  clock += 500;
  el.scrollHeight = el.clientHeight;
  el.scrollTop = 0;
  const topEdge = tracked(el, -12);
  p.wheel(topEdge);
  assert.ok(!topEdge.prevented);
  // Already at bottom edge: new downward wheel gesture still reports scroll intent.
  clock += 500;
  el.scrollHeight = 5000;
  el.scrollTop = 4800;
  const bottomEdge = tracked(el, 16);
  p.wheel(bottomEdge);
  assert.ok(!bottomEdge.prevented);
  assert.deepEqual(sent, [
    [el._id, 'onScrollIntent', { intent: 'scroll', delta: -12 }],
    [el._id, 'onScrollIntent', { intent: 'scroll', delta: -12 }],
    [el._id, 'onScrollIntent', { intent: 'scroll', delta: 16 }],
  ]);
});

test('onPinch hears a Safari touchpad pinch from its start to its end', (t) => {
  const { p, el } = scroller();
  const sent = [];
  p.event = (id, name, payload) => sent.push([id, name, payload]);
  p.point = (e) => [e.clientX, e.clientY];
  const canvas = {
    _id: 2, _kind: 'view', _events: new Set(['onPinch']), parentNode: el, isConnected: true,
    getBoundingClientRect: () => ({ left: 10, top: 20 }),
  };
  const other = { _id: 4, _kind: 'view', _events: new Set(), parentNode: el, isConnected: true };
  p.views.set(2, canvas);
  p.views.set(4, other);
  let prevented = 0;
  const gesture = (target, scale) => ({ target, scale, clientX: 15, clientY: 30, preventDefault() { prevented++; } });
  assert.ok(p.pinchEvent(gesture(canvas, 1), 0), 'the canvas takes the pinch');
  assert.ok(p.pinchEvent(gesture(other, 1.5), 1), 'it stays on the canvas');
  assert.ok(p.pinchEvent(gesture(other, 1.2), 2));
  assert.equal(prevented, 3);
  assert.deepEqual(sent.map(([id, name, e]) => [id, name, e.phase, Math.round(e.delta * 100) / 100]), [
    [2, 'onPinch', 'start', 0], [2, 'onPinch', 'move', 0.5], [2, 'onPinch', 'end', 0],
  ]);
  assert.deepEqual(sent[1][2].position, { x: 5, y: 10 });
  // Over no listener the scroll view's own zoom handles it.
  assert.ok(!p.pinchEvent(gesture(other, 1), 0));
});

test('a refreshable scroll view pulls only touches that go down, leaving sideways swipes to the browser', () => {
  const { p, el } = scroller();
  const listeners = new Map();
  Object.assign(el, {
    _events: new Set(['onRefresh']), _pull: 0, _pulling: false, _refreshing: false,
    addEventListener: (type, fn) => listeners.set(type, fn),
  });
  p.ensureLayer = () => {};
  p.placeLayer = () => {};
  p.updateSpinner = () => {};
  p.scrolled = () => {};
  p.call = () => {};
  p.animatePull = () => {};
  const sent = [];
  p.event = (id, name) => sent.push([id, name]);
  globalThis.cancelAnimationFrame = () => {};
  p.installPull(el);
  let prevented = 0;
  const touch = (type, points) => listeners.get(type)({
    touches: points.map(([clientX, clientY]) => ({ clientX, clientY })), cancelable: true,
    preventDefault() { prevented++; },
  });
  const swipe = (moves) => {
    touch('touchstart', [[100, 100]]);
    for (const [x, y] of moves) touch('touchmove', [[x, y]]);
    touch('touchend', []);
  };

  // At the top, a swipe a little down but mostly sideways (over a horizontal scroll view inside) stays the
  // browser's from its first move to its last: nothing is prevented, nothing pulls.
  swipe([[103, 101], [108, 103], [140, 110], [200, 125], [260, 140]]);
  assert.equal(prevented, 0);
  assert.equal(el._pull, 0);
  assert.equal(el._pulling, false);
  assert.deepEqual(sent, []);

  // A drag down pulls once past the slop, from where the touch started (a horizontal scroll view inside too:
  // its touches reach this one), and refreshes past 64 points.
  swipe([[101, 103], [102, 110], [104, 180], [106, 260]]);
  assert.equal(prevented, 3, 'moves within the slop are left alone');
  assert.equal(el._pull, 80);
  assert.deepEqual(sent, [[1, 'onRefresh']]);
  assert.equal(el._refreshing, true);

  // Once pulling, the drag keeps the axis it took, even turning sideways.
  el._refreshing = false;
  el._pull = 0;
  sent.length = 0;
  prevented = 0;
  swipe([[100, 120], [300, 140]]);
  assert.equal(prevented, 2);
  assert.equal(el._pull, 20);

  // Neither does a second finger pull.
  el._pull = 0;
  prevented = 0;
  touch('touchstart', [[100, 100], [200, 100]]);
  touch('touchmove', [[100, 200], [200, 200]]);
  touch('touchend', []);
  assert.equal(prevented, 0);
  assert.equal(el._pull, 0);
});

test('refresh spinner keeps turning while fading out on dismiss and clears on new pull', () => {
  const { p, el } = scroller();
  const classList = () => {
    const set = new Set();
    return {
      add: (...c) => c.forEach((v) => set.add(v)),
      remove: (...c) => c.forEach((v) => set.delete(v)),
      toggle: (v, on) => { if (on) set.add(v); else set.delete(v); },
      has: (v) => set.has(v),
    };
  };
  const node = () => ({ classList: classList(), style: {}, children: [] });
  const spinner = node();
  for (let i = 0; i < 8; i++) spinner.children.push(node());
  const listeners = new Map();
  Object.assign(el, {
    _id: 1, _events: new Set(['onRefresh']), _pull: 56, _pulling: false, _refreshing: true,
    _spinner: spinner, _layer: { style: {} }, _spacer: { style: {} }, _content: [300, 800],
    addEventListener: (type, fn) => listeners.set(type, fn),
  });
  p.views.set(1, el);
  p.ensureLayer = () => {};
  p.placeLayer = () => {};
  p.scrolled = () => {};
  p.call = () => {};
  let animatedTo = null;
  p.animatePull = (_el, target) => { animatedTo = target; };
  globalThis.cancelAnimationFrame = () => {};

  p.op_ref([0, 1, false]);
  assert.equal(el._refreshDismissing, true);
  assert.equal(animatedTo, 0);
  assert.ok(spinner.classList.has('spin') && spinner.classList.has('full'));
  assert.equal(spinner.style.opacity, '1');

  p.setPull(el, 28);
  assert.equal(el._refreshDismissing, true);
  assert.ok(spinner.classList.has('spin') && spinner.classList.has('full'));
  assert.equal(spinner.style.opacity, '0.5');

  // Starting a fresh touch pull clears dismissing and returns to pull progress.
  p.installPull(el);
  listeners.get('touchstart')({ touches: [{ clientX: 50, clientY: 100 }] });
  listeners.get('touchmove')({ touches: [{ clientX: 50, clientY: 164 }], cancelable: true, preventDefault() {} });
  assert.equal(el._refreshDismissing, false);
  assert.ok(!spinner.classList.has('spin'));
  assert.equal(spinner.style.opacity, '');

  // Settling pull back to 0 hides the spinner and resets classes/opacity.
  el._refreshDismissing = true;
  p.setPull(el, 0);
  assert.equal(el._refreshDismissing, false);
  assert.ok(spinner.classList.has('nsh-gone') && !spinner.classList.has('spin'));
  assert.equal(spinner.style.opacity, '');
});

// The test agent's `animating` answer: a dev build's engine whose graph runs no native animation, and the motion
// nsh.js drives itself.
function moving(t) {
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { p, el, full } = scroller();
  // A test step calls into the engine as any call does (`call`).
  Object.assign(p, { shaderViews: new Set(), call(f) { f(this.wasm); }, withStrings: (_strings, f) => f(0, 0), str: () => '{"done":false}' });
  Object.assign(p.wasm, { nsh_test_answer: () => 0, nsh_test_answer_ptr: () => 0 });
  p.root.getAnimations = () => [];
  const animating = () => p.testStep({ query: { query: 'animating' } }).value;
  return { p, el, full, animating };
}

test('an animated scrollTo moves until it ends, a retargeted one until its last target', (t) => {
  const { p, el, animating } = moving(t);
  assert.equal(animating(), false);
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 400, true]);
  assert.equal(animating(), true, 'started');
  runFrames(8);
  assert.equal(animating(), true, 'moving');
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 1200, true]);
  runFrames(12);
  assert.equal(animating(), true, 'retargeted, not there yet');
  runFrames();
  assert.equal(el.scrollTop, 1200);
  assert.equal(animating(), false, 'there');
});

test('a scroll animation taken over or stopped no longer moves', (t) => {
  const { p, el, animating } = moving(t);
  // A command that doesn't animate takes it over.
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 400, true]);
  runFrames(4);
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 0, false]);
  assert.equal(animating(), false, 'taken over');
  // Its frames stopped (a hidden tab): it ends where it was going.
  p.op_cmd(['cmd', 1, 'scrollTo', 0, 300, true]);
  frames.clear();
  t.mock.timers.tick(1000);
  assert.equal(el.scrollTop, 300);
  assert.equal(animating(), false, 'its watchdog');
});

test('an endless CSS animation and the app\'s own frame loop never count as motion', (t) => {
  const { p, animating } = moving(t);
  const loop = { playState: 'running', effect: { getComputedTiming: () => ({ endTime: Infinity }) } };
  p.root.getAnimations = () => [loop];
  let ticks = 0;
  const appLoop = () => { ticks++; requestAnimationFrame(appLoop); };
  requestAnimationFrame(appLoop);
  runFrames(5);
  assert.ok(ticks >= 5);
  assert.equal(animating(), false);
  frames.clear();
});

test('a glide moves while its frames run, not while it waits for more of the person\'s input', (t) => {
  const { p, el, animating } = moving(t);
  p.scrollSmoothly(el, 0, 300, true);
  assert.equal(animating(), true, 'gliding');
  runFrames();
  assert.ok(el._glide, 'waiting for more input');
  assert.equal(animating(), false, 'at its target');
  t.mock.timers.tick(200);
  assert.equal(el._glide, null);
  // A browser wheel takes a glide over.
  p.scrollSmoothly(el, 0, 600, true);
  p.wheelNatively(el);
  assert.equal(animating(), false, 'taken by the wheel');
});

test('the browser\'s momentum and a snap move while their scroll events come', (t) => {
  const { p, el, animating } = moving(t);
  clock += 1000;
  el._released = clock;
  p.scrolled(el);
  assert.equal(animating(), true, 'momentum');
  clock += 200;
  p.scrolled(el);
  clock += 200;
  assert.equal(animating(), true, 'its events still come');
  clock += 100;
  assert.equal(animating(), false, 'no event for 300 ms: still, though no scrollend came');
  for (let i = 0; i < 30; i++) { clock += 200; p.scrolled(el); }
  assert.equal(animating(), false, 'past 5 s');
  p.scrollEnded(el);
  el._snapPoints = [0, 300];
  el.scrollTo = () => {};
  assert.equal(p.snapTo(el, 300), true);
  assert.equal(animating(), true, 'snapping');
  p.scrollEnded(el);
  assert.equal(animating(), false, 'snapped');
});

test('a zoom, a pull and a pan\'s momentum move until they end, are stopped or throw', (t) => {
  const { p, el, animating } = moving(t);
  el._zoom = 1;
  p.contentPoint = () => [0, 0];
  p.zoomContent = (target, scale) => { target._zoom = scale; };
  p.animateZoom(el, 2, 0, 0, 0, 0);
  assert.equal(animating(), true, 'zooming');
  runFrames();
  assert.equal(animating(), false, 'zoomed');
  p.animateZoom(el, 3, 0, 0, 0, 0);
  p.stopZoom(el);
  assert.equal(animating(), false, 'stopped');
  p.zoomContent = () => { throw new Error('drawn wrong'); };
  p.animateZoom(el, 1, 0, 0, 0, 0);
  assert.throws(() => runFrames(1), /drawn wrong/);
  assert.equal(animating(), false, 'a frame that throws ends it');
  frames.clear();
  el._pull = 0;
  p.setPull = (target, pull) => { target._pull = pull; };
  p.animatePull(el, 60);
  assert.equal(animating(), true, 'pulling');
  runFrames();
  assert.equal(animating(), false, 'pulled');
  p.snapMarkers = () => {};
  p.drive(el, 1);
  p.glide(el, 0, 2000);
  assert.equal(animating(), true, 'a pan\'s momentum');
  runFrames(1000);
  assert.equal(animating(), false, 'slowed to a stop');
});

test('a field\'s smooth scroll moves until its scrollend, a second one taking the time on', (t) => {
  const { p, animating } = moving(t);
  let ended;
  let listeners = 0;
  const field = { scrollTo() {}, addEventListener: (name, f) => { if (name === 'scrollend') { ended = f; listeners++; } } };
  p.views.set(5, { _id: 5, _field: field });
  p.op_cmd(['cmd', 5, 'scrollTo', 0, 40, true]);
  assert.equal(animating(), true, 'scrolling');
  clock += 400;
  p.op_cmd(['cmd', 5, 'scrollTo', 0, 80, true]);
  clock += 200;
  assert.equal(animating(), true, 'the second one still runs past the first one\'s time');
  ended();
  assert.equal(animating(), false, 'its scrollend');
  assert.equal(listeners, 1, 'one listener a field');
  p.op_cmd(['cmd', 5, 'scrollTo', 0, 120, true]);
  clock += 600;
  assert.equal(animating(), false, 'no scrollend: its time');
});

test('scrollTakes checks whether an inner scroll view can move along a touch drag', () => {
  const { p } = scroller();
  const h = scroll(true);
  h.scrollLeft = 0;
  assert.equal(p.scrollTakes([h], -20, 0), true, 'horizontal scroll can scroll right from start');
  assert.equal(p.scrollTakes([h], 20, 0), false, 'horizontal scroll at left edge yields right drag');
  assert.equal(p.scrollTakes([h], 0, 20), false, 'horizontal scroll ignores vertical drag');
  h.scrollLeft = 100;
  assert.equal(p.scrollTakes([h], 20, 0), true, 'scrolled horizontal view takes right drag back left');
  h.scrollLeft = 900;
  assert.equal(p.scrollTakes([h], -20, 0), false, 'horizontal scroll at right edge yields left drag');
  h._behavior = { enabled: false };
  h.scrollLeft = 100;
  assert.equal(p.scrollTakes([h], 20, 0), false, 'disabled scroll view yields');

  const v = scroll(false);
  v.scrollTop = 0;
  assert.equal(p.scrollTakes([v], 0, -20), true, 'vertical scroll can scroll down from top');
  assert.equal(p.scrollTakes([v], 0, 20), false, 'vertical scroll at top yields downward drag');
  v.scrollTop = 80;
  assert.equal(p.scrollTakes([v], 0, 20), true, 'scrolled vertical view takes downward drag');
  assert.equal(p.scrollTakes([v], 20, 0), false, 'vertical scroll ignores horizontal drag');
});
