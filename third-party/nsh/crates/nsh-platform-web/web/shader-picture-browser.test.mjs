// The pictures shaders sample (`sample_content`, `sample_backdrop`), painted by the player in a browser over real
// layout and transforms.
//
// Run: node --test crates/nsh-platform-web/web/shader-picture-browser.test.mjs
// Skipped without a Chromium (`CHROME` names one).
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const chromium = [process.env.CHROME, 'chromium', 'chromium-browser', 'google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'].filter(Boolean).find((name) => {
  try { execFileSync(name, ['--version'], { stdio: 'ignore' }); return true; } catch { return false; }
});

/** Runs `body` (it returns a JSON value) in a page with a player whose `root` is 400 points square, at the window's top left.
 * In real time: the page's animation frames run, and it posts what it got. */
async function inPage(body) {
  const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
  const page = `<!doctype html><style>
      body { margin: 0; } #root, #root * { box-sizing: border-box; }
      #root, #root div { position: absolute; } .nsh-run { position: absolute; white-space: pre; }
    </style><div id="root" style="left:0;top:0;width:400px;height:400px"></div>
    <script type="module">
      import { Player, measureDrawnText, runtimeSheet, KEYFRAMES } from '/nsh.js';
      runtimeSheet('shader-pictures', KEYFRAMES);
      const root = document.querySelector('#root');
      const player = Object.create(Player.prototype);
      Object.assign(player, { root, shaderViews: new Set(), metricsCache: new Map(), size: [400, 400] });
      /** A view in \`parent\`: its frame, more CSS and what it holds. */
      const add = (parent, [x, y, w, h], css = '', html = '') => {
        const el = document.createElement('div');
        el.style.cssText = 'left:' + x + 'px;top:' + y + 'px;width:' + w + 'px;height:' + h + 'px;' + css;
        el.innerHTML = html;
        el._frame = [x, y, w, h];
        parent.append(el);
        return el;
      };
      /** Makes \`el\` a shader's view that reads \`input\` (0 its children, 1 what is behind it). */
      const shader = (el, input) => {
        el._shaderVisible = true;
        el._shader = { layer: { role: input ? 0 : 1, overflow: 0 }, stale: input ? 2 : 1, reads: input ? 2 : 1, pictures: [], fresh: [] };
        player.shaderViews.add(el);
        return el;
      };
      const picture = (el, input) => {
        shader(el, input);
        player.moving = undefined;
        player.paintInputs(el);
        return el._shader.pictures[input];
      };
      /** Mounts \`el\` as the engine does, its shader drawing what it samples: \`role\` 0 a fill, 1 an effect, 3 a screen's; no \`input\`, plain green. */
      const mount = (el, role, input, animated = false) => {
        const plain = input == null;
        const head = '#version 300 es\\nprecision highp float;';
        player.view = () => el;
        player.op_sh(['sh', 1, {
          key: plain ? 'plain' : 'copy' + input, role, overflow: 0, words: [], slots: [], animated, progress: 0,
          pictures: plain ? [] : [['t', input]],
          vs: head + 'out vec2 uv; void main() { vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);'
            + 'uv = vec2(p.x, 1.0 - p.y); gl_Position = vec4(p * 2.0 - 1.0, 0, 1); }',
          fs: head + 'in vec2 uv; out vec4 o;'
            + (plain ? 'void main() { o = vec4(0, 1, 0, 1); }' : 'uniform sampler2D t; void main() { o = texture(t, uv); }'),
        }]);
        return el;
      };
      const frames = async (n) => { for (let i = 0; i < n; i++) await new Promise((r) => requestAnimationFrame(r)); };
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      const data = (c) => c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      /** The largest difference of a channel between two pictures. */
      const differ = (a, b) => {
        const p = data(a), q = data(b);
        if (p.length !== q.length) return 'sizes';
        let most = 0;
        for (let i = 0; i < p.length; i++) most = Math.max(most, Math.abs(p[i] - q[i]));
        return most;
      };
      const pixel = (c, x, y) => {
        const k = devicePixelRatio;
        return Array.from(c.getContext('2d').getImageData(Math.floor(x * k), Math.floor(y * k), 1, 1).data).join();
      };
      /** \`[left, top, right, bottom]\` in points of what a picture shows. */
      const ink = (c) => {
        const p = data(c);
        let l = Infinity, t = Infinity, r = 0, b = 0;
        for (let y = 0; y < c.height; y++) for (let x = 0; x < c.width; x++) {
          if (p[(y * c.width + x) * 4 + 3] < 64) continue;
          l = Math.min(l, x); r = Math.max(r, x + 1); t = Math.min(t, y); b = Math.max(b, y + 1);
        }
        return [l, t, r, b].map((v) => v / devicePixelRatio);
      };
      let got;
      try { got = { value: await (async () => { ${body} })() }; } catch (e) { got = { error: e.stack }; }
      await fetch('/result', { method: 'POST', body: JSON.stringify(got) });
    </script>`;
  const dir = await mkdtemp(join(tmpdir(), 'nsh-shader-picture-'));
  let answer;
  const answered = new Promise((resolve) => { answer = resolve; });
  const server = createServer(async (req, res) => {
    if (req.method === 'POST') {
      let text = '';
      for await (const part of req) text += part;
      res.end();
      answer(JSON.parse(text));
      return;
    }
    const module = req.url === '/nsh.js';
    if (!module && req.url !== '/') { res.writeHead(404).end(); return; }
    res.writeHead(200, { 'content-type': module ? 'text/javascript' : 'text/html; charset=utf-8' });
    res.end(module ? source + '\nexport { Player, measureDrawnText, runtimeSheet, KEYFRAMES };' : page);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const proc = spawn(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage', '--window-size=800,600',
    '--enable-unsafe-swiftshader', '--no-first-run', '--no-default-browser-check', '--user-data-dir=' + join(dir, 'profile'),
    `http://127.0.0.1:${server.address().port}/`], { stdio: 'ignore' });
  const late = setTimeout(() => answer({ error: 'no result' }), 30000);
  try {
    const got = await answered;
    assert.ok(!got.error, got.error);
    return got.value;
  } finally {
    clearTimeout(late);
    const exited = once(proc, 'exit');
    proc.kill('SIGKILL');
    await exited;
    server.closeAllConnections();
    server.close();
    // Its helpers may still write there for a moment.
    await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
}

test("a shader's content is the same picture whatever transforms are above it", { skip: !chromium }, async () => {
  const got = await inPage(`
    const content = '<div style="left:10.5px;top:20px;width:40px;height:30px;background:rgb(255,0,0);border-radius:6px"></div>'
      + '<div style="left:60px;top:10px;width:50px;height:60px;overflow:hidden;border:3px solid rgb(0,0,255)">'
      + '<div style="left:4px;top:30px;width:80px;height:80px;background:rgb(0,128,0)"></div></div>'
      + '<span class="nsh-run" style="left:10px;top:70px;font:20px Arial;color:#000">Hello</span>';
    const under = (css, self = '') => picture(add(add(root, [50, 50, 200, 200], css), [20, 30, 120, 100], self, content), 0);
    const plain = under('');
    // A scroll view between them, scrolled.
    const outer = add(root, [0, 0, 300, 300], 'transform:rotate(15deg);overflow:auto');
    add(outer, [0, 0, 10, 900]);
    outer.scrollTop = 40;
    const scrolled = picture(add(outer, [20, 80, 120, 100], '', content), 0);
    // An animation of the browser's changes no attribute.
    const moved = add(root, [50, 50, 200, 200]);
    const view = add(moved, [20, 30, 120, 100], '', content);
    picture(view, 0);
    moved.animate([{ transform: 'rotate(40deg)' }, { transform: 'rotate(40deg)' }], 100000);
    return {
      ink: ink(plain),
      rotated: differ(plain, under('transform:rotate(30deg)')),
      flipped: differ(plain, under('transform:rotate(180deg)')),
      scaled: differ(plain, under('scale:0.5')),
      tilted: differ(plain, under('transform:perspective(300px) rotateY(35deg) rotateX(20deg)')),
      itself: differ(plain, under('', 'rotate:30deg')),
      scrolled: differ(plain, scrolled),
      animated: differ(plain, picture(view, 0)),
    };
  `);
  const { ink, ...differences } = got;
  assert.deepEqual([ink[0], ink[1], ink[2]].map(Math.round), [10, 10, 110]);
  // Edges at a part of a pixel may round to another level.
  for (const [name, most] of Object.entries(differences)) assert.ok(most <= 2, `${name}: ${most}`);
});

test("a picture draws the transforms of the views in it", { skip: !chromium }, async () => {
  const got = await inPage(`
    const host = add(root, [50, 50, 200, 200]);
    // Upright: 60 by 20 at 20, 40; turned a quarter: 20 by 60 around the same center.
    const bar = add(host, [20, 40, 60, 20], 'background:rgb(255,0,0);transform:rotate(90deg)');
    // Its left end, turned to the top.
    add(bar, [0, 0, 10, 20], 'background:rgb(0,0,255)');
    const half = add(host, [100, 100, 80, 80], 'background:rgb(0,128,0);transform-origin:0 0;scale:0.5;translate:10px 0');
    add(half, [40, 40, 40, 40], 'background:rgb(255,255,0)');
    // The back of a card.
    add(host, [0, 150, 40, 40], 'background:rgb(255,0,255);backface-visibility:hidden;transform:rotateY(180deg)');
    const c = picture(host, 0);
    return [[50, 75], [50, 25], [25, 50], [115, 105], [135, 125], [160, 150], [20, 170]].map(([x, y]) => pixel(c, x, y));
  `);
  assert.deepEqual(got, ['255,0,0,255', '0,0,255,255', '0,0,0,0', '0,128,0,255', '255,255,0,255', '0,0,0,0', '0,0,0,0']);
});

test("a backdrop is what is behind its view, under a transform too", { skip: !chromium }, async () => {
  const got = await inPage(`
    add(root, [100, 100, 50, 50], 'background:rgb(255,0,0)');
    add(root, [150, 100, 50, 50], 'background:rgb(0,0,255)');
    const at = (c, ...points) => points.map(([x, y]) => pixel(c, x, y));
    const plain = add(root, [100, 100, 100, 50]);
    const upright = at(picture(plain, 1), [25, 25], [75, 25]);
    plain.remove();
    // 200 by 100 in a parent at half size: over the same two squares.
    const scaled = add(add(root, [100, 100, 200, 100], 'transform-origin:0 0;transform:scale(0.5)'), [0, 0, 200, 100]);
    const half = at(picture(scaled, 1), [50, 50], [150, 50], [90, 50]);
    scaled.parentElement.remove();
    // Turned half around its center, its left is on the blue one.
    const turned = add(root, [100, 100, 100, 50], 'transform:rotate(180deg)');
    const around = at(picture(turned, 1), [25, 25], [75, 25]);
    turned.remove();
    // The whole surface scaled, as in a scaled page.
    root.style.transform = 'scale(0.5)';
    const whole = at(picture(add(root, [100, 100, 100, 50]), 1), [25, 25], [75, 25]);
    return { upright, half, around, whole };
  `);
  const [red, blue] = ['255,0,0,255', '0,0,255,255'];
  assert.deepEqual(got, { upright: [red, blue], half: [red, blue, red], around: [blue, red], whole: [red, blue] });
});

test("backdrops share a painting as their content scrolls, those under a transform paint their own", { skip: !chromium }, async () => {
  const got = await inPage(`
    const list = add(root, [0, 0, 400, 400], 'overflow:auto');
    for (let i = 0; i < 20; i++) add(list, [0, i * 50, 400, 50], 'background:rgb(' + i * 10 + ',0,0)');
    const views = [add(root, [10, 100, 40, 40]), add(root, [60, 100, 40, 40]), add(root, [110, 100, 40, 40], 'transform:rotate(180deg)')];
    const seen = [];
    player.shaderDraws = () => true;
    let paints = 0;
    const paintHost = player.paintHost;
    player.paintHost = function (...args) { paints++; return paintHost.apply(this, args); };
    for (const top of [0, 100, 230]) {
      list.scrollTop = top;
      for (const el of views) shader(el, 1);
      paints = 0;
      player.shareBackdrops();
      const shared = views.map((el) => !(el._shader.stale & 2));
      for (const el of views) if (el._shader.stale) player.paintInputs(el);
      seen.push([shared, paints, ...views.map((el) => pixel(el._shader.pictures[1], 20, 35))]);
    }
    return seen;
  `);
  const row = (i) => `${i * 10},0,0,255`;
  assert.deepEqual(got, [
    [[true, true, false], 2, row(2), row(2), row(2)],
    [[true, true, false], 2, row(4), row(4), row(4)],
    [[true, true, false], 2, row(7), row(7), row(6)],
  ]);
});

test("a picture draws text in the DOM's font, letter spacing and figures", { skip: !chromium }, async () => {
  const got = await inPage(`
    const run = (text, css) => {
      const host = add(root, [0, 0, 380, 80], '', '<span class="nsh-run" style="left:10px;top:10px;font:40px Arial;color:#000;' + css + '"></span>');
      host.firstChild.textContent = text;
      const c = picture(host, 0);
      const width = host.firstChild.getBoundingClientRect().width;
      const at = host.firstChild._pieces?.at;
      const pieces = at?.map(([piece]) => piece);
      const places = at?.map(([, x]) => x);
      host.remove();
      return { ink: ink(c), width, pieces, places };
    };
    // Arial's figures are tabular already: a font whose are not stands in where the machine has one.
    const own = ['-apple-system', 'Segoe UI', 'Roboto', 'Inter'].find((f) => measureDrawnText('40px ' + f, 'normal', '1') !== measureDrawnText('40px ' + f, 'tabular-nums', '1'));
    const font = own ? 'font-family:' + own + ';' : '';
    return {
      figures: Boolean(own),
      plain: run('H88', font), tabular: run('H88', font + 'font-variant-numeric:tabular-nums'),
      ones: run('1111', font + 'font-variant-numeric:tabular-nums'),
      feature: run('1111', font + 'font-feature-settings:"tnum" 1'),
      tight: run('HHHH', ''), spaced: run('HHHH', 'letter-spacing:10px'),
      both: run('H1H1H', font + 'letter-spacing:10px;font-variant-numeric:tabular-nums'),
      ragged: run('H1 H1 H', font + 'font-variant-numeric:tabular-nums'),
      justified: run('H1 H1 H', font + 'word-spacing:20px;font-variant-numeric:tabular-nums'),
      keycap: run('21\uFE0F\u20E3', 'font-variant-numeric:tabular-nums'),
      bold: run('HHHH', 'font-weight:700;font-variant-numeric:tabular-nums'), heavy: run('HHHH', 'font-weight:700'),
    };
  `);
  const near = (a, b, by, name) => assert.ok(Math.abs(a - b) <= by, `${name}: ${a}, ${b}`);
  const inked = ({ ink }) => ink[2] - ink[0];
  // The same height and place as without a numeric variant, which leaves the browser's `font` empty.
  near(got.tabular.ink[1], got.plain.ink[1], 1, 'top');
  near(got.tabular.ink[3], got.plain.ink[3], 1, 'bottom');
  assert.deepEqual(got.bold.ink, got.heavy.ink);
  // The run fills its box, but for the sides of its first and last glyphs.
  for (const name of ['tabular', 'ones', 'feature']) near(inked(got[name]), got[name].width, 16, name);
  near(inked(got.spaced), inked(got.tight) + 30, 1, 'letter spacing');
  near(inked(got.both), got.both.width - 10, 10, 'both');
  // The spaces of a justified line take its extra width, not the cells of its figures.
  const cell = ({ places }) => places[2] - places[1];
  near(cell(got.justified), cell(got.ragged), 0.5, 'word spacing');
  assert.deepEqual(got.keycap.pieces, ['2', '1\uFE0F\u20E3'], 'a keycap emoji is one piece');
});

test('a picture is taken after the shaders in it drew their frame, once', { skip: !chromium }, async () => {
  const got = await inPage(`
    const outer = add(root, [0, 0, 100, 100]);
    const inner = add(outer, [0, 0, 100, 100]);
    inner._shaderCanvas = document.createElement('canvas');
    inner._shaderCanvas.width = inner._shaderCanvas.height = 100;
    inner._shaderCanvas._shaderOutput = true;
    inner.append(inner._shaderCanvas);
    let color = 'rgb(255,0,0)';
    const drawn = [];
    player.renderShader = (el) => {
      drawn.push(el === outer ? 'outer ' + pixel(outer._shader.pictures[0], 50, 50) : 'inner');
      if (el === inner) {
        const g = inner._shaderCanvas.getContext('2d');
        g.fillStyle = color;
        g.fillRect(0, 0, 100, 100);
      }
      return true;
    };
    player.fitSharedCanvas = () => {};
    player.shaderDraws = () => true;
    let pictures = 0;
    const paintHost = player.paintHost;
    player.paintHost = function (...args) { pictures++; return paintHost.apply(this, args); };
    // Mounted first, as a parent is.
    shader(outer, 0);
    shader(inner, 0);
    for (const c of ['rgb(255,0,0)', 'rgb(0,128,0)']) {
      color = c;
      inner._shader.stale = 0;
      inner._shader.dirty = true;
      outer._shader.stale = 1;
      player.shaderFrame(0);
    }
    return { drawn, pictures };
  `);
  assert.deepEqual(got, { drawn: ['inner', 'outer 255,0,0,255', 'inner', 'outer 0,128,0,255'], pictures: 2 });
});

test('an effect in an effect keeps both pictures whole as their content changes', { skip: !chromium }, async () => {
  const got = await inPage(`
    const outer = add(root, [0, 0, 200, 200]);
    const page = add(outer, [0, 0, 200, 200], 'background:rgb(255,0,0)');
    const inner = add(page, [10, 10, 50, 50]);
    const leaf = add(inner, [0, 0, 50, 50], 'background:rgb(0,0,255)');
    mount(outer, 1, 0);
    mount(inner, 1, 0);
    const seen = [];
    for (let i = 0; i < 3; i++) {
      leaf.style.left = i + 'px';
      await frames(4);
      seen.push([pixel(outer._shaderCanvas, 150, 150), pixel(outer._shaderCanvas, 40, 40), pixel(inner._shaderCanvas, 30, 30)]);
    }
    return seen;
  `);
  const whole = ['255,0,0,255', '0,0,255,255', '0,0,255,255'];
  assert.deepEqual(got, [whole, whole, whole]);
});

test('backdrops in an effect read the surface under it, and one after it reads its output', { skip: !chromium }, async () => {
  const got = await inPage(`
    const effect = add(root, [0, 0, 300, 100]);
    const page = add(effect, [20, 0, 200, 100], 'background:rgb(255,0,0)');
    const a = add(page, [0, 0, 40, 40]), b = add(page, [60, 0, 40, 40]);
    const after = add(root, [160, 0, 40, 40]);
    mount(effect, 1, 0);
    // What it draws is not its content: green over it all.
    const draw = player.drawShader;
    player.drawShader = function (el, t) {
      draw.call(this, el, t);
      if (el !== effect || !effect._green) return;
      const g = el._shaderCanvas.getContext('2d');
      g.globalCompositeOperation = 'source-over';
      g.fillStyle = 'rgb(0,255,0)';
      g.fillRect(0, 0, 900, 900);
    };
    for (const el of [a, b, after]) mount(el, 0, 1);
    const seen = [];
    for (const green of [false, true, true]) {
      effect._green = green;
      page.style.height = 100 + seen.length + 'px';
      await frames(4);
      seen.push([pixel(effect._shader.pictures[0], 150, 50), ...[a, b, after].map((el) => pixel(el._shader.pictures[1], 20, 20))]);
    }
    return seen;
  `);
  const [red, green] = ['255,0,0,255', '0,255,0,255'];
  assert.deepEqual(got, [[red, red, red, red], [red, red, red, green], [red, red, red, green]]);
});

test("a picture taken after a view's transition ended shows it where it ended", { skip: !chromium }, async () => {
  const got = await inPage(`
    const card = add(root, [50, 50, 100, 40], 'background:rgb(255,0,0);transition:transform 150ms linear;transform:scale(0.8)');
    const other = add(root, [300, 300, 5, 5]);
    const glass = mount(add(root, [0, 0, 200, 200]), 0, 1);
    await frames(4);
    const pressed = ink(glass._shader.pictures[1]);
    card.style.transform = 'scale(1)';
    await wait(400);
    other.style.left = '301px';
    await frames(4);
    return { pressed, released: ink(glass._shader.pictures[1]) };
  `);
  assert.deepEqual(got, { pressed: [60, 54, 140, 86], released: [50, 50, 150, 90] });
});

test("a screen effect pictures each frame of an animated shader, whichever mounted first", { skip: !chromium }, async () => {
  const got = await inPage(`
    const rates = [];
    for (const screenFirst of [true, false]) {
      const page = add(root, [0, 0, 400, 400]);
      const fill = add(page, [0, 0, 50, 50]);
      if (screenFirst) mount(page, 3, 0);
      mount(fill, 0, null, true);
      if (!screenFirst) mount(page, 3, 0);
      await frames(5);
      let drawn = 0, pictures = 0;
      const { drawShader, paintHost } = Player.prototype;
      player.drawShader = function (el, t) { if (el === fill) drawn++; return drawShader.call(this, el, t); };
      player.paintHost = function (...args) { pictures++; return paintHost.apply(this, args); };
      await frames(20);
      rates.push([drawn, pictures]);
      delete player.drawShader;
      delete player.paintHost;
      player.dropShader(fill);
      player.dropShader(page);
      page.remove();
    }
    return rates;
  `);
  for (const [drawn, pictures] of got) {
    assert.ok(drawn >= 19, `${drawn} frames drawn`);
    assert.ok(Math.abs(drawn - pictures) <= 1, `${drawn} frames drawn, ${pictures} pictured`);
  }
});

test("each frame shows an effect and the views the engine's frame moved at the same moment", { skip: !chromium }, async () => {
  const got = await inPage(`
    // One that draws all the time: it asked for its frame before the animation starts.
    mount(add(root, [0, 200, 50, 50]), 0, null, true);
    const effect = mount(add(root, [0, 0, 200, 40], '', '<div style="left:0;top:0;width:20px;height:20px;background:rgb(255,0,0)"></div>'), 1, 0);
    const child = effect.firstElementChild;
    await frames(4);
    const { drawShader } = Player.prototype;
    let draws = 0;
    player.drawShader = function (el, t) { if (el === effect) draws++; return drawShader.call(this, el, t); };
    const apart = [], drawn = [];
    let at = 0;
    await new Promise((done) => {
      player.wasm = {
        nsh_frame() {
          at += 10;
          child.style.left = at + 'px';
          // What this frame shows, once all its callbacks ran.
          setTimeout(() => {
            apart.push(ink(effect._shaderCanvas)[0] - at);
            drawn.push(draws);
            draws = 0;
            if (at < 100) player.requestFrame();
            else done();
          }, 0);
        },
      };
      player.requestFrame();
    });
    draws = 0;
    await frames(5);
    return { apart, drawn, rest: draws };
  `);
  assert.deepEqual(got, { apart: Array(10).fill(0), drawn: Array(10).fill(1), rest: 0 });
});

test("the pictures of a frame list the browser's animations once", { skip: !chromium }, async () => {
  const got = await inPage(`
    const list = root.getAnimations.bind(root);
    let lists = 0;
    root.getAnimations = (options) => { lists++; return list(options); };
    const views = [];
    for (let i = 0; i < 5; i++) views.push(mount(add(root, [i * 60, 0, 50, 50], '', '<div style="left:0;top:0;width:9px;height:9px"></div>'), 1, 0));
    await frames(4);
    lists = 0;
    for (const el of views) el.firstChild.style.left = '1px';
    await frames(4);
    return lists;
  `);
  assert.equal(got, 1);
});

test('a fill draws before what it holds pictures its backdrop', { skip: !chromium }, async () => {
  const got = await inPage(`
    const card = add(root, [0, 0, 200, 200]);
    const glass = add(card, [50, 50, 100, 100]);
    mount(card, 0, null);
    mount(glass, 0, 1);
    await frames(3);
    return pixel(glass._shader.pictures[1], 50, 50);
  `);
  assert.equal(got, '0,255,0,255');
});

test('fills and effects in one another draw in the order they paint', { skip: !chromium }, async () => {
  const got = await inPage(`
    const page = add(root, [0, 0, 400, 400]);
    const names = new Map();
    const make = (name, parent, frame) => { const el = add(parent, frame); names.set(el, name); return el; };
    const card = make('card', page, [0, 0, 200, 200]);
    const effect = make('effect', card, [20, 20, 160, 160]);
    const fill = make('fill', effect, [20, 20, 100, 100]);
    const inner = make('inner effect', fill, [10, 10, 60, 60]);
    const glass = make('glass', inner, [10, 10, 40, 40]);
    const after = make('after', page, [220, 0, 50, 50]);
    const over = make('over', page, [100, 100, 50, 50]);
    names.set(page, 'screen');
    const drawn = [];
    const { drawShader } = Player.prototype;
    player.drawShader = function (el, t) { drawn.push(names.get(el)); return drawShader.call(this, el, t); };
    // In no order of theirs.
    mount(page, 3, 0);
    mount(glass, 0, 1);
    mount(over, 0, 1);
    mount(effect, 1, 0);
    mount(after, 0, null);
    mount(card, 0, null);
    mount(inner, 1, 0);
    mount(fill, 0, null);
    await frames(1);
    const first = drawn.slice();
    await frames(3);
    return { first, glass: pixel(glass._shader.pictures[1], 20, 20), inner: pixel(inner._shader.pictures[0], 30, 30),
      effect: pixel(effect._shader.pictures[0], 60, 60), over: pixel(over._shader.pictures[1], 10, 10) };
  `);
  const green = '0,255,0,255';
  assert.deepEqual(got, { first: ['card', 'fill', 'glass', 'inner effect', 'effect', 'after', 'over', 'screen'],
    glass: green, inner: green, effect: green, over: green });
});

test('a picture draws a view with a CSS zoom at the size it shows, and what it holds', { skip: !chromium }, async () => {
  const got = await inPage(`
    // Three times as large and zoomed to a third, or as it shows.
    const image = 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60"><rect width="60" height="60" fill="#00f"/></svg>');
    const content = (k) => {
      const at = (l, t, w, h) => 'left:' + l * k + 'px;top:' + t * k + 'px;width:' + w * k + 'px;height:' + h * k + 'px;';
      return '<div style="' + at(10, 20, 90, 60) + 'background:rgb(255,0,0);border:' + 3 * k + 'px solid rgb(0,128,0);border-radius:' + 12 * k + 'px;overflow:hidden;zoom:' + 1 / k + '">'
        + '<div style="' + at(30, 12, 80, 20) + 'background:rgb(255,255,0)"></div>'
        + '<div style="' + at(10, 36, 20, 10) + 'background:rgb(0,0,0);transform:rotate(90deg)"></div></div>'
        + '<img src="' + image + '" style="position:absolute;left:0;top:0;width:' + 20 * k + 'px;height:' + 20 * k + 'px;object-fit:none;zoom:' + 1 / k + (k === 1 ? ';object-fit:fill' : '') + '">';
    };
    const under = async (k, css) => {
      const el = add(add(root, [50, 50, 200, 200], css), [20, 30, 120, 100], '', content(k));
      await el.querySelector('img').decode();
      const c = picture(el, 0);
      return { c, spots: [[15, 40], [60, 40], [33, 56], [10, 10], [11, 50]].map(([x, y]) => pixel(c, x, y)) };
    };
    const [flat, zoomed, turned] = [await under(1, ''), await under(3, ''), await under(3, 'transform:rotate(30deg)')];
    // A reader in a zoomed view over two squares: 100 by 50 as it shows.
    add(root, [300, 300, 50, 50], 'background:rgb(255,0,0)');
    add(root, [350, 300, 50, 50], 'background:rgb(0,0,255)');
    const reader = add(add(root, [600, 600, 200, 100], 'zoom:0.5'), [0, 0, 200, 100]);
    const behind = picture(reader, 1);
    return { spots: flat.spots, zoomed: zoomed.spots, turned: turned.spots, ink: [flat, zoomed, turned].map(({ c }) => ink(c)),
      behind: [pixel(behind, 50, 50), pixel(behind, 150, 50), pixel(behind, 90, 50)] };
  `);
  // Red, the yellow view, the end of the turned bar, the image, the border.
  assert.deepEqual(got.spots, ['255,0,0,255', '255,255,0,255', '0,0,0,255', '0,0,255,255', '0,128,0,255']);
  assert.deepEqual(got.zoomed, got.spots);
  assert.deepEqual(got.turned, got.spots);
  for (const at of got.ink) assert.deepEqual(at.map(Math.round), [0, 0, 100, 80]);
  assert.deepEqual(got.behind, ['255,0,0,255', '0,0,255,255', '255,0,0,255']);
});

test("a picture taken after a color's transition ended shows it in the text that inherits it", { skip: !chromium }, async () => {
  const got = await inPage(`
    const card = add(root, [0, 0, 100, 40], 'color:rgb(255,0,0);transition:color 200ms linear',
      '<div style="left:0;top:0;width:100px;height:40px"><span class="nsh-run" style="left:0;top:0;font:40px Arial">\u2588\u2588</span></div>');
    const other = add(root, [300, 300, 5, 5]);
    const glass = mount(add(root, [0, 0, 100, 40]), 0, 1);
    await frames(4);
    const seen = [pixel(glass._shader.pictures[1], 20, 20)];
    card.style.color = 'rgb(0,0,255)';
    await wait(100);
    other.style.left = '301px';
    await frames(2);
    seen.push(pixel(glass._shader.pictures[1], 20, 20));
    await wait(300);
    other.style.left = '302px';
    await frames(4);
    seen.push(pixel(glass._shader.pictures[1], 20, 20));
    return seen;
  `);
  assert.equal(got[0], '255,0,0,255');
  assert.ok(!['255,0,0,255', '0,0,255,255'].includes(got[1]), `${got[1]} on the way`);
  assert.equal(got[2], '0,0,255,255');
});

test("a picture is taken again when a transition in it or behind it ends", { skip: !chromium }, async () => {
  const got = await inPage(`
    // An image that fades in as it loads.
    const image = 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#f00"/></svg>');
    const box = add(root, [0, 0, 40, 40], '', '<img src="' + image + '" style="position:absolute;left:0;top:0;width:40px;height:40px;opacity:0">');
    const glass = mount(add(root, [0, 0, 40, 40]), 0, 1);
    const card = add(root, [100, 0, 40, 40], '', '<div style="left:0;top:0;width:40px;height:40px;background:rgb(0,0,255);opacity:0;transition:opacity 150ms linear"></div>');
    const effect = mount(card, 1, 0);
    await frames(4);
    const img = box.firstChild;
    img.style.transition = 'opacity 150ms linear';
    img.style.opacity = '';
    card.firstChild.style.opacity = '1';
    await wait(400);
    return [pixel(glass._shader.pictures[1], 20, 20), pixel(effect._shader.pictures[0], 20, 20)];
  `);
  assert.deepEqual(got, ['255,0,0,255', '0,0,255,255']);
});

test("a transition of what an effect holds takes no pictures at rest", { skip: !chromium }, async () => {
  const got = await inPage(`
    runtimeSheet('hidden', '.nsh-fx > :not(canvas) { opacity: 0 !important; } .nsh-painting, .nsh-painting * { transition: none !important; }');
    const child = '<div style="left:0;top:0;width:40px;height:40px;background:rgb(0,0,255);transition:opacity 50ms linear"></div>';
    // An effect, one with a glass in it, and a glass elsewhere.
    mount(add(root, [0, 0, 40, 40], '', child), 1, 0);
    const outer = add(root, [100, 0, 40, 40], '', child);
    mount(add(outer.firstChild, [0, 0, 20, 20]), 0, 1);
    mount(outer, 1, 0);
    mount(add(root, [200, 0, 40, 40]), 0, 1);
    await wait(500);
    let taken = 0;
    const paint = player.paintHost;
    player.paintHost = function (...a) { taken++; return paint.apply(this, a); };
    await wait(700);
    return [taken, root.querySelectorAll('.nsh-fx').length];
  `);
  assert.deepEqual(got, [0, 2]);
});

test("a canvas icon stays in a shader's picture at rest and redraws after zoom", { skip: !chromium }, async () => {
  const got = await inPage(`
    const scroll = add(root, [0, 0, 50, 50]);
    scroll._behavior = { minZoom: 1, maxZoom: 3 };
    const layer = scroll._layer = add(scroll, [0, 0, 50, 50]);
    player.views = new Map();
    player.op_c(['c', 1, 'canvas']);
    const icon = player.view(1);
    layer.append(icon);
    icon.style.cssText = 'width:16px;height:16px;';
    icon._frame = [0, 0, 16, 16];
    icon._ops = [['=fillStyle', '#f00'], ['fillRect', 0, 0, 16, 16]];
    player.draw(icon);
    const color = () => pixel(picture(layer, 0), 5, 5);
    const first = color();
    while (!icon.querySelector('img')) await wait(20);
    const still = color();
    const released = !icon._canvas.width;
    scroll._zoom = 2;
    player.zoomEnded(scroll, 0, 0);
    player.flushDraws();
    const resolution = icon.querySelector('canvas').width / devicePixelRatio;
    player.op_cv(['cv', 1, [['=fillStyle', '#00f'], ['fillRect', 0, 0, 16, 16]]]);
    return [first, still, released, resolution, color()];
  `);
  assert.deepEqual(got, ['255,0,0,255', '255,0,0,255', true, 32, '0,0,255,255']);
});

test("a picture draws an image where its position puts it", { skip: !chromium }, async () => {
  const got = await inPage(`
    // Red, green, blue thirds; covering the box, a third of it shows.
    const image = 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40"><rect width="40" height="40" fill="#f00"/><rect x="40" width="40" height="40" fill="#0f0"/><rect x="80" width="40" height="40" fill="#00f"/></svg>');
    const spots = [];
    for (const position of ['', 'left', 'right', '100% 0', 'left -40px top 0px', 'right -20px top 0px']) {
      const box = add(root, [0, 0, 40, 40], '', '<img src="' + image + '" style="position:absolute;width:40px;height:40px;object-fit:cover;object-position:' + position + '">');
      await box.firstChild.decode();
      const c = picture(box, 0);
      spots.push([pixel(c, 5, 20), pixel(c, 35, 20)]);
      box.remove();
    }
    return spots;
  `);
  const [red, green, blue] = ['255,0,0,255', '0,255,0,255', '0,0,255,255'];
  assert.deepEqual(got, [[green, green], [red, red], [blue, blue], [blue, blue], [green, green], [green, blue]]);
});

test('a picture shows a scroll, a zoom, a pull and a pan where they are, beside a native animation', { skip: !chromium }, async () => {
  const got = await inPage(`
    // A spinner: the engine wants every frame, and moves nothing here.
    let spins = true;
    player.wasm = { nsh_frame() { if (spins) player.requestFrame(); }, nsh_pull() {}, nsh_scroll() {}, nsh_zoom() {} };
    Object.assign(player, { depth: 0, drive() {}, ownEnd() {}, snapMarkers() {}, scrollEvent() {}, scrolled() {}, updateSpinner() {} });
    player.requestFrame();
    // Lines of 10 points, each its own shade: what is at the top says how far it is scrolled.
    const list = () => {
      const el = add(root, [0, 0, 100, 100], 'overflow:auto');
      for (let i = 0; i < 200; i++) add(el, [0, i * 10, 100, 10], 'background:rgb(' + i + ',0,0)');
      return el;
    };
    const line = (c) => Number(pixel(c, 50, 5).split(',')[0]);
    /** The lines the picture is behind its content by, after each frame of \`start\`'s motion. */
    const behind = async (kind, start, where) => {
      const effect = kind === 'effect' ? add(root, [0, 0, 100, 100]) : null;
      const el = list();
      effect?.append(el);
      const view = effect ? mount(effect, 1, 0) : mount(add(root, [0, 0, 100, 100]), 0, 1);
      await frames(4);
      const apart = [], places = new Set();
      start(el);
      for (let i = 0; i < 12; i++) {
        await new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));
        const at = Math.floor((where(el) + 5) / 10);
        places.add(at);
        apart.push(line(view._shaderCanvas) - at);
      }
      player.endScrollAnimation(el, false);
      player.cancelGlide(el);
      player.stopPanGlide(el);
      player.stopZoom(el);
      player.stopPull(el);
      player.dropShader(view);
      view.remove();
      el.remove();
      await frames(2);
      return { moved: places.size > 5, apart };
    };
    const top = (el) => el.scrollTop;
    const out = {};
    for (const kind of ['effect', 'backdrop']) {
      out[kind + ', animated scroll'] = await behind(kind, (el) => player.animateScroll(el, 0, 900), top);
      out[kind + ', keys'] = await behind(kind, (el) => player.scrollSmoothly(el, 0, 900, true), top);
      out[kind + ', pan'] = await behind(kind, (el) => player.glide(el, 0, 3000), top);
      const moves = (el, at) => { el._at = at; el.scrollTop = at; };
      out[kind + ', pull'] = await behind(kind, (el) => { player.setPull = moves; player.animatePull(el, 900); }, top);
      out[kind + ', zoom'] = await behind(kind, (el) => {
        el._zoom = 1;
        player.contentPoint = () => [0, 0];
        player.zoomContent = moves;
        player.animateZoom(el, 900, 0, 0, 0, 0);
      }, top);
    }
    spins = false;
    return out;
  `);
  for (const [name, { moved, apart }] of Object.entries(got)) {
    assert.ok(moved, `${name} moves`);
    assert.deepEqual(apart, Array(12).fill(0), name);
  }
});

test('a picture shows a view the engine scrolls at once in its frame where it is', { skip: !chromium }, async () => {
  const got = await inPage(`
    Object.assign(player, { depth: 0, drive() {}, ownEnd() {} });
    const out = {};
    for (const kind of ['effect', 'backdrop']) for (const [name, move] of [
      ['scrollBy', (el, by) => player.op_sb(['sb', 1, 0, by])],
      ['scrollTo', (el, by) => player.scrollCommand(el, 0, el.scrollTop + by, false)],
    ]) {
      const host = add(root, [0, 0, 100, 100]);
      const el = add(kind === 'effect' ? host : root, [0, 0, 100, 100], 'overflow:auto');
      el._applied = 0;
      if (kind === 'backdrop') root.append(host);
      for (let i = 0; i < 100; i++) add(el, [0, i * 10, 100, 10], 'background:rgb(' + i + ',0,0)');
      const view = kind === 'effect' ? mount(host, 1, 0) : mount(host, 0, 1);
      await frames(4);
      player.view = () => el;
      const apart = [];
      for (let i = 0; i < 4; i++) {
        player.wasm = { nsh_frame() { move(el, 30); } };
        player.requestFrame();
        await new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));
        apart.push(Number(pixel(view._shaderCanvas, 50, 5).split(',')[0]) - el.scrollTop / 10);
        await frames(3);
      }
      out[kind + ', ' + name] = [el.scrollTop, ...apart];
      player.dropShader(view);
      host.remove();
      el.remove();
    }
    return out;
  `);
  const still = [120, 0, 0, 0, 0];
  assert.deepEqual(got, { 'effect, scrollBy': still, 'effect, scrollTo': still, 'backdrop, scrollBy': still, 'backdrop, scrollTo': still });
});

// What the tests of still pictures share: a view of its own id for each shader, its output, and the wait after which a still picture has no canvas.
const STILL = `
  const mounted = [];
  const show = (el, role, input, animated) => {
    const id = mounted.push(el);
    mount(el, role, input, animated);
    player.view = (n) => mounted[n - 1];
    return id;
  };
  const out = (el, x, y) => pixel(el._shaderCanvas, x, y);
  const canvas = (el, input) => el._shader.pictures[input];
  const still = async () => { await frames(3); await wait(1300); };
  const redraw = async (el) => { player.shaderDirty(el); await frames(3); };
`;
const [RED, BLUE, GREEN, NONE] = ['255,0,0,255', '0,0,255,255', '0,255,0,255', '0,0,0,0'];

test('content that stays the same keeps only its texture, and a change paints it again', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const el = add(root, [0, 0, 100, 60]);
    const child = add(el, [0, 0, 50, 60], 'background:rgb(255,0,0)');
    show(el, 1, 0);
    await frames(3);
    const first = canvas(el, 0);
    const before = [Boolean(first), out(el, 20, 30), out(el, 80, 30)];
    await still();
    const size = first.width * first.height;
    // Uniforms change, the content does not.
    await redraw(el);
    const alone = [canvas(el, 0), size, out(el, 20, 30), out(el, 80, 30)];
    child.style.background = 'rgb(0,0,255)';
    await frames(3);
    const changed = [Boolean(canvas(el, 0)), out(el, 20, 30), out(el, 80, 30)];
    await still();
    await redraw(el);
    const again = [canvas(el, 0), out(el, 20, 30)];
    // A new source, over the same content.
    player.op_sh(['sh', 1, { ...el._shader.layer, key: 'other' }]);
    await still();
    await redraw(el);
    return { before, alone, changed, again, source: [canvas(el, 0), out(el, 20, 30)] };
  `);
  assert.deepEqual(got, {
    before: [true, RED, NONE], alone: [null, 0, RED, NONE], changed: [true, BLUE, NONE], again: [null, BLUE], source: [null, BLUE],
  });
});

test('a view that grows, shrinks or goes out of sight after its picture went shows it at its size', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const el = add(root, [0, 0, 100, 60]);
    add(el, [0, 0, 50, 60], 'background:rgb(255,0,0)');
    show(el, 1, 0);
    const seen = [];
    for (const w of [100, 200, 60]) {
      el._frame = [0, 0, w, 60];
      el.style.width = w + 'px';
      await still();
      await redraw(el);
      // The child ends at 50 whatever the view's width: a stretched picture would move its edge.
      seen.push([canvas(el, 0), el._shaderCanvas.width / devicePixelRatio, out(el, 45, 30), out(el, 55, 30)]);
    }
    // Out of sight while its picture goes, and back.
    el.firstElementChild.style.background = 'rgb(0,0,255)';
    await frames(3);
    root.style.top = '-2000px';
    await still();
    const away = canvas(el, 0);
    root.style.top = '0';
    await frames(4);
    return { seen, away, back: [out(el, 45, 30), out(el, 55, 30)] };
  `);
  assert.deepEqual(got, {
    seen: [[null, 100, RED, NONE], [null, 200, RED, NONE], [null, 60, RED, NONE]], away: null, back: [BLUE, NONE],
  });
});

test('content whose picture went is painted again when the WebGL context comes back', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const el = add(root, [0, 0, 100, 60], '', '<div style="left:0;top:0;width:50px;height:60px;background:rgb(255,0,0)"></div>');
    const behind = add(root, [0, 100, 100, 60], 'background:rgb(0,0,255)');
    const glass = add(root, [0, 100, 100, 60]);
    show(el, 1, 0);
    show(glass, 0, 1);
    await still();
    const gone = [canvas(el, 0), canvas(glass, 1)];
    const lose = player._shaderGl.getExtension('WEBGL_lose_context');
    lose.loseContext();
    await wait(200);
    const lost = [player._shaderLost, el.classList.contains('nsh-fx')];
    lose.restoreContext();
    await wait(300);
    await frames(3);
    const back = [out(el, 20, 30), out(el, 80, 30), out(glass, 20, 30)];
    await still();
    await redraw(el);
    await redraw(glass);
    return { gone, lost, back, after: [canvas(el, 0), canvas(glass, 1), out(el, 20, 30), out(glass, 20, 30)] };
  `);
  assert.deepEqual(got, { gone: [null, null], lost: [true, false], back: [RED, NONE, BLUE], after: [null, null, RED, BLUE] });
});

test('an effect in an effect shows after both pictures went, and when the inner content changes', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const outer = add(root, [0, 0, 120, 80]);
    const inner = add(outer, [20, 20, 60, 40]);
    const child = add(inner, [0, 0, 30, 40], 'background:rgb(255,0,0)');
    show(outer, 1, 0);
    show(inner, 1, 0);
    await still();
    const gone = [canvas(outer, 0), canvas(inner, 0)];
    await redraw(inner);
    await redraw(outer);
    const kept = [out(outer, 30, 40), out(outer, 70, 40)];
    // The outer one is painted again from the inner one's output, whose picture is gone.
    await still();
    add(outer, [100, 0, 20, 80], 'background:rgb(0,255,0)');
    await frames(4);
    const beside = [out(outer, 30, 40), out(outer, 110, 40)];
    await still();
    child.style.background = 'rgb(0,0,255)';
    await frames(4);
    return { gone, kept, beside, changed: [out(outer, 30, 40), out(outer, 110, 40)] };
  `);
  assert.deepEqual(got, { gone: [null, null], kept: [RED, NONE], beside: [RED, GREEN], changed: [BLUE, GREEN] });
});

test('a backdrop that stays the same keeps only its texture, and what moves behind it shows', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const back = add(root, [0, 0, 100, 60], 'background:rgb(255,0,0)');
    // Two that share a painting, and one under a transform that has its own.
    const views = [add(root, [0, 0, 40, 40]), add(root, [50, 0, 40, 40]), add(root, [0, 10, 40, 40], 'transform:rotate(180deg)')];
    for (const el of views) show(el, 0, 1);
    await still();
    const read = async () => {
      for (const el of views) await redraw(el);
      return views.map((el) => [canvas(el, 1), out(el, 20, 20)]);
    };
    const kept = await read();
    back.style.background = 'rgb(0,0,255)';
    await frames(3);
    const changed = views.map((el) => out(el, 20, 20));
    await still();
    return { kept, changed, again: await read() };
  `);
  assert.deepEqual(got, {
    kept: [[null, RED], [null, RED], [null, RED]], changed: [BLUE, BLUE, BLUE], again: [[null, BLUE], [null, BLUE], [null, BLUE]],
  });
});

test("a transition keeps its pictures while it runs, and pictures an effect whose own picture went", { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const page = add(root, [0, 0, 120, 60]);
    const effect = add(page, [0, 0, 60, 60], '', '<div style="left:0;top:0;width:60px;height:60px;background:rgb(255,0,0)"></div>');
    show(effect, 1, 0);
    const other = add(page, [60, 0, 60, 60], 'background:rgb(0,0,255)');
    // Its shader shows what the change starts from.
    const id = show(page, 2, 2);
    await still();
    const gone = canvas(effect, 0);
    player.op_sht(['sht', id, 5000]);
    other.style.background = 'rgb(0,255,0)';
    await still();
    await redraw(page);
    const runs = [Boolean(page._shader.running), Boolean(canvas(page, 2)), out(page, 30, 30), out(page, 90, 30)];
    // A second change while it runs starts from what shows; then it ends.
    player.op_sht(['sht', id, 300]);
    await frames(3);
    const second = [out(page, 30, 30), out(page, 90, 30)];
    await wait(500);
    await redraw(effect);
    return { gone, runs, second, ended: [page._shader.running, canvas(page, 2), page._shader.textures[2], out(effect, 30, 30)] };
  `);
  assert.deepEqual(got, { gone: null, runs: [true, true, RED, BLUE], second: [RED, BLUE], ended: [null, null, null, RED] });
});

test('a change that starts while one runs never shows the children of the one before', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const page = add(root, [0, 0, 60, 60]);
    const child = add(page, [0, 0, 60, 60], 'background:rgb(255,0,0)');
    // Its shader shows what the change ends at.
    const id = show(page, 2, 3);
    player.op_sht(['sht', id, 5000]);
    await frames(4);
    const first = out(page, 30, 30);
    child.style.background = 'rgb(0,0,255)';
    player.op_sht(['sht', id, 5000]);
    // Drawn as it starts, its children not painted yet: nothing, not the red of before.
    const start = out(page, 30, 30);
    await frames(4);
    return { first, start, then: out(page, 30, 30) };
  `);
  assert.deepEqual(got, { first: RED, start: NONE, then: BLUE });
});

test('content that changes on every frame keeps one canvas, which goes once it rests', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const moving = add(root, [0, 0, 100, 60]);
    const bar = add(moving, [0, 0, 20, 60], 'background:rgb(255,0,0)');
    const calm = add(root, [0, 100, 100, 60], '', '<div style="left:0;top:0;width:50px;height:60px;background:rgb(0,0,255)"></div>');
    show(moving, 1, 0);
    show(calm, 1, 0);
    const canvases = new Set();
    const end = performance.now() + 2600;
    for (let i = 0; performance.now() < end; i++) {
      bar.style.left = i % 80 + 'px';
      await frames(1);
      canvases.add(canvas(moving, 0));
    }
    // The still one beside it went meanwhile.
    const during = [canvases.size, canvases.has(null), canvas(calm, 0)];
    bar.style.left = '40px';
    await still();
    const timer = player.stillPicturesTimer;
    await redraw(moving);
    return { during, rests: [canvas(moving, 0), timer, out(moving, 50, 30), out(moving, 10, 30)] };
  `);
  assert.deepEqual(got, { during: [1, false, null], rests: [null, null, RED, NONE] });
});

/** For the pages about letters: `paints` lists where each picture was painted, the GPU or main memory, and when one from there came into use. */
const LETTERS = `
  const kept = (c) => Boolean(c.getContext('2d').getContextAttributes().willReadFrequently);
  const RUN = (left, top = 10) => '<span class="nsh-run" style="left:' + left + 'px;top:' + top + 'px;font:30px Arial;color:#000">Letters</span>';
  const paints = [];
  const paintHost = player.paintHost;
  player.paintHost = function (cx, ...rest) { paints.push(kept(cx.canvas) ? 'memory' : 'gpu'); return paintHost.call(this, cx, ...rest); };
  const drawImage = CanvasRenderingContext2D.prototype.drawImage;
  CanvasRenderingContext2D.prototype.drawImage = function (from, ...rest) { if (from instanceof OffscreenCanvas) paints.push('used'); return drawImage.call(this, from, ...rest); };
  const taken = () => paints.splice(0).join();
  /** Paints the pictures of \`el\` that came to rest. */
  const settle = (el) => {
    for (const c of el._shader.pictures) if (c) c._paintedAt = -1e6;
    // Painted first, then in use.
    player.settleLetters();
    player.settleLetters();
  };
  const WRITE = [['=font', '30px Arial'], ['fillText', 'Letters', 10, 40]];
  /** A \`<Canvas>\` with its drawing, on the page before a shader pictures it. */
  const drawing = (parent, ops = WRITE, box = [0, 0, 160, 60]) => {
    const el = add(parent, box);
    el._canvas = document.createElement('canvas');
    el._canvas.className = 'nsh-fill';
    el.append(el._canvas);
    el._slots = [];
    const view = player.view;
    player.view = () => el;
    player.op_cv(['cv', 1, ops]);
    player.view = view;
    player.flushDraws();
    return el;
  };
`;

test('a picture with letters is painted on the GPU while it changes, and once in main memory when it rests', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const el = mount(add(root, [0, 0, 160, 60], '', RUN(10)), 1, 0);
    const turning = [];
    const box = add(el, [0, 50, 5, 5], 'background:rgb(255,0,0)');
    for (const end = performance.now() + 600; performance.now() < end;) {
      box.style.left = turning.length + 'px';
      await frames(1);
      turning.push(taken());
    }
    await frames(2);
    turning.push(taken());
    await wait(500);
    const rested = taken();
    await wait(500);
    const still = taken();
    box.style.left = '0px';
    await frames(3);
    const changed = taken();
    await wait(500);
    return { frames: turning.length > 5, turning: [...new Set(turning.filter(Boolean))], rested, still, changed, again: taken() };
  `);
  assert.deepEqual(got, { frames: true, turning: ['gpu'], rested: 'memory,used', still: '', changed: 'gpu', again: 'memory,used' });
});

test('only letters inside a picture have it painted again', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const host = (html) => add(root, [0, 0, 160, 60], '', html);
    const written = host(''), filled = host(''), far = host('');
    drawing(written);
    drawing(filled, [['fillRect', 10, 10, 50, 30]]);
    drawing(far, WRITE, [300, 0, 160, 60]);
    return [host(RUN(10)), host(RUN(500)), host('<div style="width:50px;height:60px;background:rgb(255,0,0)"></div>'), written, filled, far].map((el) => {
      picture(el, 0);
      taken();
      settle(el);
      return taken();
    });
  `);
  assert.deepEqual(got, ['memory,used', '', '', 'memory,used', '', '']);
});

test('a <Canvas> with letters is drawn again for the picture at rest alone, its own canvas stays', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const host = add(root, [0, 0, 160, 60]);
    const view = drawing(host);
    const own = view._canvas;
    const drawn = [];
    const draw = player.draw;
    player.draw = function (el, ...rest) { draw.call(this, el, ...rest); drawn.push(kept(rest[0] ?? el._canvas) ? 'memory' : 'gpu'); };
    const first = ink(picture(host, 0));
    const moving = drawn.splice(0).join();
    settle(host);
    const picked = ink(host._shader.pictures[0]);
    return { moving, resting: drawn.join(), same: first.every((v, i) => Math.abs(v - picked[i]) <= 1) && picked[2] > 0,
      own: [view._canvas === own, own.isConnected, view.children.length, own.width > 0, kept(own)] };
  `);
  assert.deepEqual(got, { moving: '', resting: 'memory', same: true, own: [true, true, 1, true, false] });
});

test('a drawing tainted since the last frame stays out of the picture at rest', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const image = new Image();
    image.src = 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"/>');
    await image.decode();
    const host = add(root, [0, 0, 160, 60]);
    Object.assign(player, { images: new Map(), asset: (uri) => uri, canvasImage: () => null });
    const view = drawing(host, [...WRITE, ['drawImage', 'x.svg', null, 0, 0, 20, 20]]);
    const before = ink(picture(host, 0))[2] > 0;
    // Its image is there by the time the picture rests, from another origin.
    player.canvasImage = () => image;
    player.paintable = () => false;
    settle(host);
    return [before, ink(host._shader.pictures[0])[2] > 0, Boolean(view._canvas._tainted)];
  `);
  assert.deepEqual(got, [true, false, false]);
});

test('backdrops that share a painting come to rest one by one, the first painted first, each painted before it is used', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    add(root, [0, 0, 400, 100], '', RUN(10) + RUN(200));
    const glass = [0, 100, 200].map((x) => shader(add(root, [x, 0, 80, 60]), 1));
    player.shaderDraws = () => true;
    player.shaderDirty = () => {};
    const share = () => { player.moving = undefined; player.shareBackdrops(); return taken(); };
    const waits = () => glass.map((el) => Number(Boolean(el._shader.loose & 2))).join('');
    const together = share();
    glass.forEach((el, i) => { el._shader.pictures[1]._paintedAt = [-1e6, -3e6, -2e6][i]; });
    const steps = [];
    for (let i = 0; i < 7; i++) {
      player.settleLetters();
      steps.push([taken(), waits()].join(' '));
    }
    const shown = glass.map((el) => ink(el._shader.pictures[1])[2] > 0).join();
    // One that changes when its painting is ready gives that up.
    glass[0]._shader.pictures[1] = null;
    glass[0]._shader.stale = 2;
    player.paintInputs(glass[0]);
    glass[0]._shader.pictures[1]._paintedAt = -1e6;
    taken();
    player.settleLetters();
    const ready = player._settled.canvas;
    const beside = [taken(), ready.width > 0, waits()];
    glass[0]._shader.stale = 2;
    player.settleLetters();
    return { together, steps, shown, beside, given: [ready.width, player._settled, taken(), waits()] };
  `);
  assert.deepEqual(got, {
    together: 'gpu',
    steps: ['memory 111', 'used 101', 'memory 101', 'used 100', 'memory 100', 'used 000', ' 000'],
    shown: 'true,true,true',
    beside: ['memory', true, '100'],
    given: [0, null, '', '100'],
  });
});

test('a picture whose view was out of sight when it came to rest is painted in main memory when it is back', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const el = mount(add(root, [0, 0, 160, 60], '', RUN(10)), 1, 0);
    await frames(3);
    const first = taken();
    el._shaderVisible = false;
    await wait(400);
    const away = taken();
    el._shaderVisible = true;
    player.shaderDirty(el);
    await wait(500);
    return [first, away, taken()];
  `);
  assert.deepEqual(got, ['gpu', '', 'memory,used']);
});

test('letters at rest are where they were, whatever the page says about its text', { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const html = document.documentElement;
    const pixels = (c) => c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    /** How many pixels of the picture differ once it rested, and whether it has any. */
    const moved = (content, css = '') => {
      const host = add(root, [0, 0, 300, 60], css);
      content(host);
      const before = pixels(picture(host, 0));
      settle(host);
      const after = pixels(host._shader.pictures[0]);
      let n = 0, ink = 0;
      for (let i = 3; i < before.length; i += 4) { n += Math.abs(before[i] - after[i]) > 40; ink += before[i] > 40; }
      host.remove();
      return n + (ink ? '' : ' empty');
    };
    const canvas = (host) => drawing(host, [['=font', '30px sans-serif'], ['fillText', 'AV to\u9aa8\u76f4?', 150, 40]], [0, 0, 300, 60]);
    const text = (host) => { host.innerHTML = '<span class="nsh-run" style="left:100px;top:10px;font:30px sans-serif;color:#000">AV to\u9aa8\u76f4?</span>'; };
    const out = {};
    const both = (name, css) => { out[name] = [moved(canvas, css), moved(text, css)].join(); };
    both('plain');
    root.dir = 'rtl';
    both('app from right to left');
    root.dir = 'ltr';
    html.dir = 'rtl';
    both('page from right to left');
    html.dir = '';
    html.lang = 'ja';
    both('Japanese page');
    html.lang = '';
    root.lang = 'ja';
    both('Japanese app');
    root.lang = '';
    both('letters apart', 'letter-spacing:5px');
    both('words apart', 'word-spacing:9px');
    both('smoothing', '-webkit-font-smoothing:antialiased');
    both('ligatures', 'font-variant-ligatures:none');
    both('features', 'font-feature-settings:"kern" 0');
    return out;
  `);
  for (const [name, n] of Object.entries(got)) assert.equal(n, '0,0', name);
});

test("a transition's pictures stay on the GPU", { skip: !chromium }, async () => {
  const got = await inPage(LETTERS + `
    const page = add(root, [0, 0, 200, 100], '', RUN(10, 50));
    drawing(page);
    mount(page, 2, 2);
    player.view = () => page;
    player.op_sht(['sht', 1, 1500]);
    await wait(700);
    return [taken(), [2, 3].map((n) => kept(page._shader.pictures[n])).join()];
  `);
  assert.deepEqual(got, ['gpu,gpu', 'false,false']);
});

test('a tinted image under a shader effect keeps its shape and clear corners', { skip: !chromium }, async () => {
  const got = await inPage(STILL + `
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="80">'
      + '<circle cx="40" cy="40" r="24" fill="#ffffff"/></svg>';
    const src = 'data:image/svg+xml,' + encodeURIComponent(svg);
    const host = add(root, [0, 0, 80, 80]);
    const view = add(host, [0, 0, 80, 80]);
    const img = document.createElement('img');
    img.src = src;
    view.append(img);
    await img.decode();
    Object.assign(view, {
      _kind: 'image', _img: img, _src: src, _tint: '#3355ff', _fit: 'contain', _position: '', _loaded: true,
    });
    player.applyTint(view);
    show(host, 1, 0);
    await frames(4);
    return { corner: out(host, 6, 6), center: out(host, 40, 40) };
  `);
  assert.deepEqual(got, { corner: NONE, center: '51,85,255,255' });
});
