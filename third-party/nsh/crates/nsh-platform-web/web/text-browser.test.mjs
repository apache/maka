import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

// The first Chromium-based browser found (`CHROME` names one).
const candidates = [
  process.env.CHROME,
  'chromium',
  'chromium-browser',
  'google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
].filter(Boolean);
let chromium;
for (const candidate of candidates) {
  try {
    execFileSync(candidate, ['--version'], { stdio: 'ignore' });
    chromium = candidate;
    break;
  } catch {}
}

test('measurement and caret geometry follow explicit font features and reset them', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-caret-features-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, measureWidth, measureDrawnText, textClusterBoxes };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body><script type="module">
      import { Player, measureWidth, measureDrawnText, textClusterBoxes } from '${module}';
      try {
        const player = Object.create(Player.prototype);
        const field = document.createElement('input');
        field.style.cssText = 'font: 48px Arial; width: 900px; padding:0; border:0';
        field.value = 'AVAVAVAVH';
        document.body.append(field);
        field.setSelectionRange(field.value.length, field.value.length);
        const probe = document.createElement('span');
        probe.style.cssText = 'position:absolute; font:48px Arial; white-space:pre';
        probe.textContent = field.value;
        document.body.append(probe);
        const widths = [];
        for (const features of ['"kern" 0', '"kern" 1', 'normal']) {
          field.style.fontFeatureSettings = probe.style.fontFeatureSettings = features;
          const expected = probe.getBoundingClientRect().width;
          const x = player.caretBounds(field, field)[0] - field.offsetLeft;
          if (Math.abs(x - expected) > 1) throw Error(features + ': caret ' + x + ', width ' + expected);
          widths.push(expected);
        }
        if (Math.abs(widths[0] - widths[1]) < 2) throw Error('font did not change geometry');
        // A plain run's font shorthand resets inherited feature settings.
        // This is also what happens when the mounter swaps a run's class.
        document.body.style.fontFeatureSettings = '"kern" 0';
        probe.style.cssText = 'position:absolute; font:48px Arial; white-space:pre';
        if (getComputedStyle(probe).fontFeatureSettings !== 'normal') throw Error('font did not reset features');
        if (Math.abs(probe.getBoundingClientRect().width - widths[2]) > 0.01) throw Error('reset width mismatch');
        document.body.style.fontFeatureSettings = 'normal';
        // The same for variable font axes.
        document.body.style.fontVariationSettings = '"wdth" 75';
        probe.style.cssText = 'position:absolute; font:48px Arial; white-space:pre';
        if (getComputedStyle(probe).fontVariationSettings !== 'normal') throw Error('font did not reset variations');
        document.body.style.fontVariationSettings = 'normal';
        const canvas = document.createElement('canvas').getContext('2d');
        const systemFont = '400 20px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
        for (const features of ['"tnum" 0', '"tnum" 1', '"liga" 0', 'normal']) {
          for (const text of ['111.11', 'office']) {
            probe.style.cssText = 'position:absolute;white-space:pre;font:' + systemFont + ';font-variant-numeric:tabular-nums;font-feature-settings:' + features;
            probe.textContent = text;
            const measured = measureWidth(canvas, systemFont, text, 'tabular-nums', features);
            if (Math.abs(measured - probe.getBoundingClientRect().width) > 0.01) throw Error(features + ': width mismatch');
          }
        }
        // Arial has no smcp and CSS small-caps synthesizes glyphs even with
        // the OpenType tag off. Explicit smcp overrides omit small-caps from
        // the font shorthand, as css_font does, for measurement and drawing.
        const font = '400 20px Arial';
        probe.style.cssText = 'position:absolute;white-space:pre;font:' + font;
        probe.textContent = 'mmmmmmmm';
        const smallCaps = measureWidth(canvas, 'small-caps ' + font, probe.textContent);
        const explicitCapsOff = measureWidth(canvas, font, probe.textContent, 'normal', '"smcp" 0');
        if (Math.abs(smallCaps - explicitCapsOff) < 1) throw Error('expected synthesized small caps to change width');
        if (Math.abs(explicitCapsOff - probe.getBoundingClientRect().width) > 0.01) throw Error('explicit smcp off differs from plain text');
        // The same hidden span serves width measurements and selection. A
        // feature-bearing range must use its run's shaping and not leave that
        // feature behind for the next plain measurement.
        const kernFont = '400 48px Arial';
        const text = field.value;
        const normal = measureDrawnText(kernFont, 'normal', text);
        const unkerned = measureDrawnText(kernFont, 'normal', text, '"kern" 0');
        const near = (a,b) => { if (Math.abs(a-b)>0.05) throw Error(a+' != '+b); };
        near(normal, widths[2]);
        near(unkerned, widths[0]);
        near(textClusterBoxes(kernFont, '', 0, text, [[0,text.length]], '"kern" 0')[0][1], unkerned);
        near(measureDrawnText(kernFont, 'normal', text), normal);
        near(textClusterBoxes(kernFont, '', 0, text, [[0,text.length]])[0][1], normal);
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

test('tabular digits are measured as wide as the DOM draws them', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureWidth };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><style>body { margin:0; }</style>
    <script type="module">
      import { measureWidth } from '${module}';
      try {
        const font = '400 20px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
        const canvas = document.createElement('canvas').getContext('2d');
        // A run as the mounter draws it: its class's font, then the variant.
        const drawn = (text, family = font, numeric = 'tabular-nums', features = 'normal') => {
          const run = document.createElement('span');
          run.style.cssText = 'position:absolute;white-space:pre;font:' + family + ';font-variant-numeric:' + numeric + ';font-feature-settings:' + features;
          run.textContent = text;
          document.body.append(run);
          const width = run.getBoundingClientRect().width;
          run.remove();
          return width;
        };
        for (const text of ['530.92', '111.11', '1,234.56', 'Price']) {
          const measured = measureWidth(canvas, font, text, 'tabular-nums');
          if (Math.abs(measured - drawn(text)) > 0.01) throw Error(text + ': measured ' + measured + ', drawn ' + drawn(text));
        }
        // Figures are measured character by character (the engine's
        // \`measured_by_char\` and \`figure_width\`), tabular or not: the
        // characters' sum with each adjacent pair's kerning is what the run
        // draws. Arial (Liberation Sans on Linux) has no \`tnum\` and kerns
        // \`11\`.
        for (const family of [font, '400 20px Arial'])
          for (const numeric of ['tabular-nums', 'normal']) {
            const width = (text) => measureWidth(canvas, family, text, numeric);
            for (const text of ['530.92', '1,234.56', '-0.5%', '$1,111.11', '12:30']) {
              const chars = [...text];
              const sum = chars.reduce((w, c, i) => w + (i ? width(chars[i - 1] + c) - width(chars[i - 1]) : width(c)), 0);
              const runWidth = drawn(text, family, numeric);
              if (Math.abs(sum - runWidth) > 0.05) throw Error(family + ' ' + numeric + ' ' + text + ': summed ' + sum + ', drawn ' + runWidth);
            }
          }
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


// On a 2x screen Chrome draws color emoji narrower than canvas measures
// them (14 against 18 px at 14px): text is measured in the DOM.
test('emoji are measured as wide as the DOM draws them on a 2x screen', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-emoji-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureWidth };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { measureWidth } from '${module}';
      try {
        const font = '400 14px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
        const canvas = document.createElement('canvas').getContext('2d');
        const drawn = (text) => {
          const run = document.createElement('span');
          run.style.cssText = 'position:absolute;white-space:pre;font:' + font;
          run.textContent = text;
          document.body.append(run);
          const width = run.getBoundingClientRect().width;
          run.remove();
          return width;
        };
        for (const text of ['🤩'.repeat(22), 'abc🤩def', '👍🏻 1️⃣ ⌚ 🇨🇳 ⭐ ok', 'a👨‍👩‍👧‍👦b ❤️ ☝✌✍⛹ 中文 ไทย']) {
          const measured = measureWidth(canvas, font, text);
          if (Math.abs(measured - drawn(text)) > 0.05) throw Error(text + ': measured ' + measured + ', drawn ' + drawn(text));
        }
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--force-device-scale-factor=2',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

// Canvas measures some text other than as the DOM draws it at the screen's
// pixel ratio: a hinted font rounds its advances to device pixels (NSimSun,
// Chrome's `monospace` on Chinese Windows, at 13px: 6.5 against 7 per
// character at 1.5), and the system font on macOS (optical sizes) draws
// several percent wider or narrower than canvas measures it at 2, depending
// on the sizes measured before. `measureWidth` measures in the DOM. Every string is measured
// before any is drawn, as the engine lays out before it mounts.
for (const ratio of ['1', '1.25', '1.5', '2', '3']) {
  test(`text is measured as wide as the DOM draws it at a pixel ratio of ${ratio}`, { skip: !chromium }, async () => {
    const dir = await mkdtemp(join(tmpdir(), 'nsh-text-ratio-'));
    try {
      const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
      const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureWidth };').toString('base64');
      await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
        import { measureWidth } from '${module}';
        try {
          const canvas = document.createElement('canvas').getContext('2d');
          const system = '-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
          const measured = [];
          for (const family of ['ui-monospace, monospace', 'NSimSun, monospace', 'sans-serif', system])
            for (const size of [11, 12, 13, 14, 15, 16, 17, 18, 20, 24, 28, 32, 34])
              for (const text of ['eymap. On your com', '大家好，这是中文', 'The quick brown fox 0123']) {
                const font = '400 ' + size + 'px ' + family;
                measured.push([font, text, measureWidth(canvas, font, text)]);
              }
          const runs = measured.map(([font, text]) => {
            const run = document.createElement('span');
            run.style.cssText = 'position:absolute;white-space:pre;font:' + font;
            run.textContent = text;
            document.body.append(run);
            return run;
          });
          measured.forEach(([font, text, width], i) => {
            const drawn = runs[i].getBoundingClientRect().width;
            if (Math.abs(width - drawn) > 0.05) throw Error(font + ' ' + text + ': measured ' + width + ', drawn ' + drawn);
          });
          document.body.dataset.result = 'passed';
        } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
      </script>`);
      const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
        '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
        '--force-device-scale-factor=' + ratio,
        '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
        { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
      assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
    } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
  });
}

test('cluster boxes follow bidi reordering and preserve measurement styles', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-bidi-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { textClusterBoxes, measureDrawnText };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { textClusterBoxes, measureDrawnText } from '${module}';
      try {
        const font = '400 20px Arial';
        const near = (a,b) => { if (Math.abs(a-b)>0.05) throw Error(a+' != '+b); };
        const rtl = textClusterBoxes(font, '', 0, 'אב', [[0,1],[1,2]]);
        if (!(rtl[0][0] > rtl[1][0])) throw Error('RTL clusters are reversed: '+JSON.stringify(rtl));
        const mixed = textClusterBoxes(font, '', 0, 'abc אבג xyz', [[0,4],[4,5],[5,7]]);
        if (!(mixed[0][1] < mixed[1][0] && mixed[2][1] <= mixed[1][0] + 0.05)) throw Error('bidi selection must have a gap');
        const before = measureDrawnText(font, 'tabular-nums', '111');
        textClusterBoxes(font, '', 4, 'אב', [[0,1],[1,2]]);
        near(measureDrawnText(font, 'tabular-nums', '111'), before);
        const spaced = textClusterBoxes(font, 'tabular-nums', 3, '123', [[0,1],[1,2],[2,3]]);
        const run = document.createElement('span');
        run.style.cssText = 'position:absolute;white-space:pre;font:'+font+';font-variant-numeric:tabular-nums;letter-spacing:3px';
        run.textContent = '123'; document.body.append(run);
        near(spaced[2][1], run.getBoundingClientRect().width);
        document.body.dataset.result = 'passed';
      } catch(e) { document.body.dataset.result = 'failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a link stays in its run, drawn in its text\'s bidi order', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-link-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { fillRun, KEYFRAMES };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { fillRun, KEYFRAMES } from '${module}';
      try {
        // The runtime's rules: how the a of a link of text looks.
        const style = document.createElement('style');
        style.textContent = KEYFRAMES;
        document.head.append(style);
        const near = (a,b,what) => { if (Math.abs(a-b)>0.5) throw Error(what+': '+a+' != '+b); };
        const run = (parts, address = null) => {
          const el = document.createElement('span');
          el.style.cssText = 'position:absolute;left:0;top:0;white-space:pre;font:400 20px Arial;color:rgb(10, 20, 30)';
          fillRun(el, 'אב גד', parts, [{ node: 3, events: new Set(['onPress']), address }]);
          document.body.append(el);
          return el;
        };
        const box = (el, from, to) => {
          const r = document.createRange();
          r.setStart(el.firstChild, from);
          r.setEnd(el.firstChild, to);
          return r.getBoundingClientRect();
        };
        // The same text without a link, and with its second word one,
        // styled as the rest (one run): a span, or an a where it goes
        // somewhere a browser opens.
        const plain = run(null);
        for (const [tag, address] of [['span', null], ['a', 'https://example.com/guide']]) {
          const linked = run([[3, 5, 0]], address);
          const link = linked.querySelector(tag);
          if (link?._link?.node !== 3 || link.textContent !== 'גד') throw Error(tag + ': the link has no element of its own');
          if (link.getAttribute('href') !== address) throw Error(tag + ': href ' + link.getAttribute('href'));
          near(linked.getBoundingClientRect().width, plain.getBoundingClientRect().width, tag + ' run width');
          near(link.getBoundingClientRect().left, box(plain, 3, 5).left, tag + ' link left');
          near(link.getBoundingClientRect().width, box(plain, 3, 5).width, tag + ' link width');
          // Right to left: the second word is drawn left of the first.
          if (!(link.getBoundingClientRect().right <= box(plain, 0, 2).left + 0.5)) throw Error(tag + ': the words are not right to left');
          // The run's color and decoration, none of the browser's link
          // blue or underline.
          const drawn = getComputedStyle(link);
          if (drawn.color !== 'rgb(10, 20, 30)') throw Error(tag + ': color ' + drawn.color);
          if (drawn.textDecorationLine !== 'none') throw Error(tag + ': decoration ' + drawn.textDecorationLine);
          // With the keyboard focus (\`linkFocus\`) it shows the browser's
          // ring, whatever hides an a's own.
          if (drawn.outlineStyle !== 'none') throw Error(tag + ': outline without the focus ' + drawn.outlineStyle);
          link.classList.add('nsh-link-focus');
          if (getComputedStyle(link).outlineStyle === 'none') throw Error(tag + ': no ring with the focus');
        }
        document.body.dataset.result = 'passed';
      } catch(e) { document.body.dataset.result = 'failed: '+e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 8 * 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); }
});

test('a text of one color transitions it on its element, from the color on screen', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-color-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { setTextColor };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8">
    <style>.t { transition-property: color; transition-duration: 1000ms; transition-timing-function: linear; }</style>
    <body><script type="module">
      import { setTextColor } from '${module}';
      try {
        const el = document.createElement('div');
        el.className = 't';
        // A run as op_t makes it: its class has no color of its own.
        const run = document.createElement('span');
        run.textContent = 'Tab';
        el.append(run);
        document.body.append(el);
        const rgb = () => getComputedStyle(run).color.match(/[\\d.]+/g).slice(0, 3).map(Number);
        const near = (want, what) => {
          const got = rgb();
          if (got.some((v, i) => Math.abs(v - want[i]) > 1)) throw Error(what + ': ' + got + ' != ' + want);
        };
        const transition = () => el.getAnimations().filter((a) => a.transitionProperty === 'color');
        // The first color: at once.
        setTextColor(el, 'rgb(255, 0, 0)');
        near([255, 0, 0], 'first color');
        if (transition().length) throw Error('the first color transitioned');
        // A new one: half-way after half the duration, in the run made before.
        setTextColor(el, 'rgb(0, 0, 255)');
        let [a] = transition();
        if (!a) throw Error('no transition of color');
        a.pause();
        a.currentTime = 500;
        near([128, 0, 128], 'half-way');
        // A run made again mid-way inherits the color on screen.
        const again = document.createElement('span');
        again.textContent = 'Tab';
        run.replaceWith(again);
        if (getComputedStyle(again).color !== getComputedStyle(el).color) throw Error('a new run did not inherit');
        el.replaceChildren(run);
        // Back to red mid-way: from where it is.
        setTextColor(el, 'rgb(255, 0, 0)');
        [a] = transition();
        a.pause();
        a.currentTime = 0;
        near([128, 0, 128], 'reversed');
        // Several colors (the runs carry theirs), then one: at once.
        setTextColor(el, null);
        setTextColor(el, 'rgb(0, 128, 0)');
        if (transition().length) throw Error('a color after several transitioned');
        near([0, 128, 0], 'after several');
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

test('the characters lines broke at stand between the runs, read but never drawn', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-breaks-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8">
    <body><script type="module">
      import { Player } from '${module}';
      try {
        const player = Object.create(Player.prototype);
        player.styleClass = () => '';
        // A text of three lines as fillRun leaves them: one span per run.
        const el = document.createElement('div');
        el.style.cssText = 'position:absolute;left:0;top:0;font:400 20px Arial';
        for (const text of ['it now', 'brings', 'more']) {
          const span = document.createElement('span');
          span.className = 'nsh-run';
          span.style.cssText = 'position:absolute;white-space:pre';
          span.textContent = text;
          el.append(span);
        }
        document.body.append(el);
        // [x, y, text, style, start, parts, after]: a soft break ate a
        // space, a hard break's newline; the last line broke at nothing.
        const runs = [[0, 0, 'it now', 0, 0, null, ' '], [0, 24, 'brings', 0, 7, null, '\\n'], [0, 48, 'more', 0, 14, null, null]];
        const lefts = () => [...el.children].map((s) => s.getBoundingClientRect().left + ',' + s.getBoundingClientRect().top).join(' ');
        if (!player.updateRuns(el, 0, 0, runs, [{}], null, null)) throw Error('the runs were made again');
        const placed = lefts();
        if (el.textContent !== 'it now brings\\nmore') throw Error('textContent: ' + JSON.stringify(el.textContent));
        // Laid out again: the breaks are not added twice.
        player.updateRuns(el, 0, 0, runs, [{}], null, null);
        if (el.textContent !== 'it now brings\\nmore') throw Error('again: ' + JSON.stringify(el.textContent));
        // Nothing moved, and the whitespace takes no room.
        if (lefts() !== placed) throw Error('the runs moved');
        if (el.getBoundingClientRect().height !== 0) throw Error('the breaks take room');
        // A line that no longer breaks drops its character.
        runs[0][6] = null;
        player.updateRuns(el, 0, 0, runs, [{}], null, null);
        if (el.textContent !== 'it nowbrings\\nmore') throw Error('dropped: ' + JSON.stringify(el.textContent));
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

test('a justified line spreads its spaces, and its spans and carets agree', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-justify-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, textClusterBoxes, measureDrawnText };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8">
    <body><script type="module">
      import { Player, textClusterBoxes, measureDrawnText } from '${module}';
      try {
        const near = (a, b, what) => { if (Math.abs(a - b) > 0.1) throw Error(what + ': ' + a + ' is not ' + b); };
        const player = Object.create(Player.prototype);
        player.styleClass = () => '';
        const font = '400 20px Arial';
        const el = document.createElement('div');
        el._animation = {};
        el.style.cssText = 'position:absolute;left:0;top:0;white-space:pre;font:' + font;
        document.body.append(el);
        // [x, y, text, style, start, parts, after, height, rtl, spread]
        const line = (text, rtl, spread) => [[0, 0, text, 0, 0, null, null, null, rtl, spread]];
        const width = () => { const s = el.querySelector('.nsh-run'); s.style.position = 'absolute'; return s.getBoundingClientRect().width; };
        // No-break spaces are widened too, and a run may start with a space.
        for (const text of ['a b\\u00a0c', ' b c', 'אב גד ה']) {
          const plain = measureDrawnText(font, 'normal', text);
          const all = [[0, text.length]];
          player.replaceRuns(el, 0, 0, line(text, false, 15), [{}], null, null);
          near(width(), plain + 30, 'made');
          if (!player.updateRuns(el, 0, 0, line(text, false, 5), [{}], null, null)) throw Error('made again');
          near(width(), plain + 10, 'updated');
          // The last line of a paragraph takes the span of a spread one.
          player.updateRuns(el, 0, 0, line(text), [{}], null, null);
          near(width(), plain, 'no longer spread');
          for (const rtl of [false, true]) {
            const [[left, right]] = textClusterBoxes(font, '', 0, text, all, 'normal', rtl, 15);
            near(right - left, plain + 30, 'measured');
          }
          // Later measurements are not spread, nor letter-spaced ones.
          near(measureDrawnText(font, 'normal', text), plain, 'reset');
          near(textClusterBoxes(font, '', 2, text, all, 'normal', false, 15)[0][1], plain + 30 + 2 * text.length, 'with letterSpacing');
          near(textClusterBoxes(font, '', 0, text, all)[0][1], plain, 'reset');
        }
        // "b" stands after one widened space.
        const [[, a], [b]] = textClusterBoxes(font, '', 0, 'a b c', [[0, 1], [2, 3]], 'normal', false, 15);
        near(b - a, measureDrawnText(font, 'normal', ' ') + 15, 'b');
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

test('a text streamed in keeps the spans and breaks of the lines it already had', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-stream-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8">
    <body><script type="module">
      import { Player } from '${module}';
      try {
        const player = Object.create(Player.prototype);
        player.styleClass = () => '';
        const el = document.createElement('div');
        el._animation = {};
        el.style.cssText = 'position:absolute;left:0;top:0;font:400 20px Arial';
        document.body.append(el);
        // [x, y, text, style, start, parts, after]: one run per line, each
        // line but the last broken at the space it ate.
        const lines = (...texts) => texts.map((text, i) => [0, 24 * i, text, 0, 0, null, i < texts.length - 1 ? ' ' : null]);
        player.replaceRuns(el, 0, 0, lines('one two', 'three'), [{}], null, null);
        const [first, firstBreak] = el.childNodes;
        let added = 0, removed = 0;
        new MutationObserver((records) => {
          for (const r of records) { added += r.addedNodes.length; removed += r.removedNodes.length; }
        }).observe(el, { childList: true });
        const settle = () => new Promise((resolve) => setTimeout(resolve));
        // The last line grows, then a line is added: only the new line's
        // span and the break before it come.
        if (!player.updateRuns(el, 0, 0, lines('one two', 'three four'), [{}], null, null)) throw Error('made again');
        if (!player.updateRuns(el, 0, 0, lines('one two', 'three four', 'five'), [{}], null, null)) throw Error('made again with a line more');
        await settle();
        if (el.textContent !== 'one two three four five') throw Error('textContent: ' + JSON.stringify(el.textContent));
        if (el.childNodes[0] !== first || el.childNodes[1] !== firstBreak) throw Error('the first line was made again');
        if (added !== 2 || removed !== 0) throw Error('nodes added ' + added + ', removed ' + removed);
        const third = el.querySelectorAll(':scope > .nsh-run')[2];
        if (third.style.top !== '48px' || third.className !== 'nsh-run') throw Error('the new line: ' + third.outerHTML);
        // A line less: its span and the break before it go.
        added = removed = 0;
        if (!player.updateRuns(el, 0, 0, lines('one two', 'three four'), [{}], null, null)) throw Error('made again with a line less');
        await settle();
        if (el.textContent !== 'one two three four') throw Error('shrunk: ' + JSON.stringify(el.textContent));
        if (added !== 0 || removed !== 2) throw Error('shrinking added ' + added + ', removed ' + removed);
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

test('a run in a taller line gets a line box that tall around the same baseline', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-line-box-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, defineClass };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><style>body { margin:0; } .nsh-run { position:absolute; white-space:pre; }</style><script type="module">
      import { Player, defineClass } from '${module}';
      try {
        // A run style as the engine writes it: the font with its own line height.
        defineClass('nsh-test-run', 'font: 400 20px / 23px Arial;');
        const player = Object.create(Player.prototype);
        player.styleClass = () => 'nsh-test-run';
        player.metricsCache = new Map();
        player.measure = document.createElement('canvas').getContext('2d');
        const el = document.createElement('div');
        el._animation = {};
        el.style.cssText = 'position:absolute;left:0;top:0';
        document.body.append(el);
        const baseline = (span) => {
          const mark = document.createElement('i');
          mark.style.cssText = 'display:inline-block;width:0;height:0;vertical-align:baseline';
          span.append(mark);
          const y = mark.getBoundingClientRect().top;
          mark.remove();
          return y;
        };
        // [x, y, text, style, start, parts, after, lineHeight]
        player.replaceRuns(el, 0, 0, [[0, 10, 'Hg', 0, 0, null, null]], [{}], null, null);
        let span = el.querySelector('.nsh-run');
        const own = baseline(span), ownHeight = span.getBoundingClientRect().height;
        if (span.style.lineHeight) throw Error('a run of its own height got ' + span.style.lineHeight);
        for (const height of [40, 33.75, 18]) {
          player.replaceRuns(el, 0, 0, [[0, 10, 'Hg', 0, 0, null, null, height]], [{}], null, null);
          span = el.querySelector('.nsh-run');
          if (span.getBoundingClientRect().height !== height) throw Error(height + ': box ' + span.getBoundingClientRect().height);
          if (baseline(span) !== own) throw Error(height + ': baseline ' + baseline(span) + ', not ' + own);
        }
        // Updated in place: back to its own height, then into a taller line.
        if (!player.updateRuns(el, 0, 0, [[0, 10, 'Hg', 0, 0, null, null]], [{}], null, null)) throw Error('made again');
        if (span.style.lineHeight || span.getBoundingClientRect().height !== ownHeight || baseline(span) !== own) throw Error('not its own again: ' + span.outerHTML);
        if (!player.updateRuns(el, 0, 0, [[0, 10, 'Hg', 0, 0, null, null, 40]], [{}], null, null)) throw Error('made again');
        if (span.getBoundingClientRect().height !== 40 || baseline(span) !== own) throw Error('updated: ' + span.outerHTML);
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

test('the line baselines a batch places runs at are measured in one layout, at the font the engine measured', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-line-batch-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, defineClass };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><style>body { margin:0; } .nsh-run { position:absolute; white-space:pre; }</style><script type="module">
      import { Player, defineClass } from '${module}';
      try {
        const player = Object.create(Player.prototype);
        player.styleClass = (name) => name;
        player.metricsCache = new Map();
        player.measure = document.createElement('canvas').getContext('2d');
        // Run styles as the engine writes them: its font, then what the
        // font shorthand cannot say, then a line box as tall as the font.
        const font = '400 20px Arial, sans-serif';
        const [ascent, descent] = player.domMetrics(font);
        defineClass('nsh-test-plain', 'font:' + font + ';line-height:' + (ascent + descent) + 'px;');
        defineClass('nsh-test-tabular', 'font:' + font + ';font-variant-numeric:tabular-nums;line-height:' + (ascent + descent) + 'px;');
        player.metricsCache.clear();
        let probes = 0;
        const probeRuns = player.probeRuns;
        player.probeRuns = function (lines) { probes++; return probeRuns.call(this, lines); };
        const el = document.createElement('div');
        el._animation = {};
        el.style.cssText = 'position:absolute;left:0;top:0';
        document.body.append(el);
        const baseline = (span) => {
          const mark = document.createElement('i');
          mark.style.cssText = 'display:inline-block;width:0;height:0;vertical-align:baseline';
          span.append(mark);
          const y = mark.getBoundingClientRect().top;
          mark.remove();
          return y;
        };
        // [x, y, text, style, start, parts, after, lineHeight]
        const styles = ['nsh-test-plain', 'nsh-test-tabular'];
        const runs = [];
        for (const height of [40, 33.75, 18]) for (const style of [0, 1]) runs.push([0, 10, '12', style, 0, null, null, height]);
        player.measureBatchBaselines([['t', 1, 0, 0, 0, 0, runs, styles]]);
        if (probes !== 1) throw Error('probe layouts: ' + probes);
        // The font's own ascent is the one the engine measured with.
        if (player.metricsCache.get(font)?.[0] !== ascent) throw Error('ascent ' + player.metricsCache.get(font) + ', not ' + ascent);
        player.replaceRuns(el, 0, 0, [[0, 10, '12', 0, 0, null, null]], styles, null, null);
        const own = baseline(el.querySelector('.nsh-run'));
        if (own !== 10 + ascent) throw Error('own baseline ' + own + ', not ' + (10 + ascent));
        for (const run of runs) {
          player.replaceRuns(el, 0, 0, [run], styles, null, null);
          const span = el.querySelector('.nsh-run');
          if (span.getBoundingClientRect().height !== run[7]) throw Error(run[7] + ': box ' + span.getBoundingClientRect().height);
          if (baseline(span) !== own) throw Error(run[7] + '/' + run[3] + ': baseline ' + baseline(span) + ', not ' + own);
        }
        if (probes !== 1) throw Error('placing measured again: ' + probes);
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

test('letter-spacing advances DOM runs once per grapheme cluster', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-cluster-spacing-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureDrawnText, textClusterBoxes };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { measureDrawnText, textClusterBoxes } from '${module}';
      try {
        const font = '400 20px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
        const near = (a, b, what) => { if (Math.abs(a - b) > 0.25) throw Error(what + ': ' + a + ' != ' + b); };
        const domWidth = (text, spacing) => {
          const span = document.createElement('span');
          span.style.cssText = 'position:absolute;left:0;top:0;white-space:pre;font:' + font + ';letter-spacing:' + spacing + 'px';
          span.textContent = text;
          document.body.append(span);
          const w = span.getBoundingClientRect().width;
          span.remove();
          return w;
        };
        const seg = new Intl.Segmenter();
        for (const text of ['👨‍👩‍👧‍👦', '👍🏻', '🇨🇳', 'cafe\\u0301', 'か\\u3099', '…', '👨‍👩‍👧‍👦after']) {
          const clusters = [...seg.segment(text)].length;
          const base = measureDrawnText(font, 'normal', text);
          const spaced = domWidth(text, 10);
          near(spaced - base, clusters * 10, text);
        }
        // A following span shifts by 1 * spacing after a 7-scalar ZWJ emoji, not 7 * spacing.
        const familyBase = measureDrawnText(font, 'normal', '👨‍👩‍👧‍👦');
        const box = textClusterBoxes(font, 'normal', 10, '👨‍👩‍👧‍👦after', [[0, 11], [11, 16]]);
        near(box[1][0], familyBase + 10, 'second span start');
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

test('measureDrawnBatch matches measureDrawnText across CJK, emoji, variants and features', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-batch-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureDrawnText, measureDrawnBatch, textClusterBoxes };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { measureDrawnText, measureDrawnBatch, textClusterBoxes } from '${module}';
      try {
        // Inherited feature settings on body must not leak into plain styles in batch mode.
        document.body.style.fontFeatureSettings = '"kern" 0';
        const sys = '400 16px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
        const styles = [
          [sys, 'normal', 'normal'],
          ['700 20px Arial', 'tabular-nums', 'normal'],
          ['400 48px Arial', 'normal', '"kern" 0'],
          ['400 48px Arial', 'normal', '"kern" 1'],
          ['small-caps 400 20px Arial', 'normal', 'normal'],
        ];
        const samples = [
          [0, '中'], [0, '文'], [0, 'Hello'], [0, '   '], [0, '👨‍👩‍👧‍👦'], [0, 'cafe\\u0301'],
          [1, '111.11'], [1, '530.92'], [1, '$1,234.56'],
          [2, 'AVAVAVAVH'], [3, 'AVAVAVAVH'],
          [4, 'mmmmmmmm'],
        ];
        const texts = samples.map(([, t]) => t);
        const styleIndices = Uint32Array.from(samples.map(([s]) => s));
        const out = new Float32Array(samples.length);
        if (!measureDrawnBatch(styles, texts, styleIndices, out)) throw Error('expected DOM batch');
        for (let i = 0; i < samples.length; i++) {
          const [s, text] = samples[i];
          const [font, numeric, features] = styles[s];
          const expected = measureDrawnText(font, numeric, text, features);
          if (Math.abs(out[i] - expected) > 0.01) {
            throw Error('item ' + i + ' (' + text + '): batch=' + out[i] + ' single=' + expected);
          }
        }
        // Interleaving textClusterBoxes (which sets letterSpacing) and repeated measureDrawnText
        // with the same font must never retain stale letterSpacing.
        const kernFont = '400 48px Arial';
        const plain = measureDrawnText(kernFont, 'normal', 'AVAVAVAVH');
        textClusterBoxes(kernFont, 'normal', 10, 'AVAVAVAVH', [[0, 9]]);
        const after = measureDrawnText(kernFont, 'normal', 'AVAVAVAVH');
        if (Math.abs(after - plain) > 0.01) throw Error('stale letterSpacing: ' + after + ' != ' + plain);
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

const varFontUrl = new URL('../tests/fonts/AdwaitaSans-Var-Subset.ttf', import.meta.url);

test('text is measured with its variable font axes', { skip: !chromium || (!existsSync(varFontUrl) && 'variable font fixture excluded') }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-axes-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { measureDrawnText, measureDrawnBatch };').toString('base64');
    // Adwaita Sans (OFL), subset to H with the wght and opsz axes.
    const font = (await readFile(varFontUrl)).toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { measureDrawnText, measureDrawnBatch } from '${module}';
      try {
        const face = new FontFace('Var', 'url(data:font/ttf;base64,${font})', { weight: '100 900' });
        document.fonts.add(await face.load());
        const css = '400 48px Var';
        const probe = document.createElement('span');
        document.body.append(probe);
        const drawn = (axes) => {
          probe.style.cssText = 'position:absolute;white-space:pre;font:' + css + ';font-variation-settings:' + axes;
          probe.textContent = 'HHHHHHHH';
          return probe.getBoundingClientRect().width;
        };
        const styles = [], widths = [];
        // At 48px the browser itself picks the largest optical size.
        for (const axes of ['normal', '"opsz" 14', '"wght" 900', '"opsz" 14, "wght" 900']) {
          const settings = axes === 'normal' ? 'normal' : 'normal;' + axes;
          styles.push([css, 'normal', settings]);
          widths.push(drawn(axes));
          const measured = measureDrawnText(css, 'normal', 'HHHHHHHH', settings);
          if (Math.abs(measured - widths.at(-1)) > 0.01) throw Error(axes + ': ' + measured + ', drawn ' + widths.at(-1));
        }
        if (new Set(widths.map(Math.round)).size !== 4) throw Error('axes did not change the width: ' + widths);
        const plain = measureDrawnText(css, 'normal', 'HHHHHHHH', 'normal');
        if (Math.abs(plain - widths[0]) > 0.01) throw Error('axes kept: ' + plain + ' != ' + widths[0]);
        const out = new Float32Array(4);
        if (!measureDrawnBatch(styles, Array(4).fill('HHHHHHHH'), Uint32Array.of(0, 1, 2, 3), out)) throw Error('expected DOM batch');
        out.forEach((w, i) => {
          if (Math.abs(w - widths[i]) > 0.01) throw Error('batch ' + i + ': ' + w + ' != ' + widths[i]);
        });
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

test('cursive runs joined with synthetic U+200D match whole-word widths, cluster boxes and clean copy', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-text-cursive-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(
      source + '\nexport { Player, defineClass, measureDrawnText, textClusterBoxes, KEYFRAMES };'
    ).toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><body><script type="module">
      import { Player, defineClass, measureDrawnText, textClusterBoxes, KEYFRAMES } from '${module}';
      try {
        const sheet = document.createElement('style');
        sheet.textContent = KEYFRAMES;
        document.head.append(sheet);
        const font = '400 40px "Segoe UI", Tahoma, Arial, sans-serif';
        defineClass('nsh-c0', 'font:' + font + ';color:rgb(17, 24, 39);');
        defineClass('nsh-c1', 'font:' + font + ';color:rgb(220, 38, 38);');
        const near = (a, b, what) => {
          if (Math.abs(a - b) > 0.1) throw Error(what + ': ' + a + ' != ' + b);
        };

        // Whole word "القطار" vs unjoined "ال" + "قطار" vs joined "ال\\u200d" + "\\u200dقطار".
        const wholeW = measureDrawnText(font, 'normal', 'القطار');
        const unjoinedW = measureDrawnText(font, 'normal', 'ال') + measureDrawnText(font, 'normal', 'قطار');
        if (!(unjoinedW > wholeW + 2)) throw Error('font did not join Arabic cursively: ' + unjoinedW + ' vs ' + wholeW);

        const twoW = measureDrawnText(font, 'normal', 'ال\\u200d') + measureDrawnText(font, 'normal', '\\u200dقطار');
        near(twoW, wholeW, 'two-run joined width');

        const letterPieces = ['ا', 'ل\\u200d', '\\u200dق\\u200d', '\\u200dط\\u200d', '\\u200dا', 'ر'];
        const letterW = letterPieces.reduce((sum, s) => sum + measureDrawnText(font, 'normal', s), 0);
        near(letterW, wholeW, 'letter-by-letter joined width');

        // Per-character cluster boxes across split runs match whole "القطار" to within 0.1px.
        const wholeBoxes = textClusterBoxes(font, '', 0, 'القطار', [[0, 1], [1, 2], [2, 3], [3, 4], [4, 5], [5, 6]], 'normal', true);
        const rightW = measureDrawnText(font, 'normal', '\\u200dقطار');
        const leftBoxes = textClusterBoxes(font, '', 0, 'ال\\u200d', [[0, 1], [1, 2]], 'normal', true)
          .map(([l, r]) => [rightW + l, rightW + r]);
        const rightBoxes = textClusterBoxes(font, '', 0, '\\u200dقطار', [[1, 2], [2, 3], [3, 4], [4, 5]], 'normal', true);
        const splitBoxes = [...leftBoxes, ...rightBoxes];
        wholeBoxes.forEach(([wl, wr], i) => {
          near(splitBoxes[i][0], wl, 'two-run cluster ' + i + ' left');
          near(splitBoxes[i][1], wr, 'two-run cluster ' + i + ' right');
        });

        let x = wholeW;
        letterPieces.forEach((piece, i) => {
          const w = measureDrawnText(font, 'normal', piece);
          x -= w;
          const lead = piece.startsWith('\\u200d') ? 1 : 0;
          const [[l, r]] = textClusterBoxes(font, '', 0, piece, [[lead, lead + 1]], 'normal', true);
          near(x + l, wholeBoxes[i][0], 'letter ' + i + ' left');
          near(x + r, wholeBoxes[i][1], 'letter ' + i + ' right');
        });

        // Right-joining alef ("ا" | "لقطار") must NOT join "ل" backward to "ا":
        // "لقطار" keeps initial lam, whereas "\\u200dلقطار" draws medial lam's right-hand tail.
        const alefSplitW = measureDrawnText(font, 'normal', 'ا') + measureDrawnText(font, 'normal', 'لقطار');
        near(alefSplitW, wholeW, 'unjoined after alef matches whole width');
        const bitmap = (s) => {
          const c = document.createElement('canvas');
          c.width = 160;
          c.height = 80;
          const cx = c.getContext('2d');
          cx.direction = 'rtl';
          cx.font = font;
          cx.fillText(s, 140, 55);
          return cx.getImageData(0, 0, 160, 80).data.join(',');
        };
        if (bitmap('لقطار') === bitmap('\\u200dلقطار')) {
          throw Error('expected medial "\\u200dلقطار" glyph shape to differ from initial "لقطار"');
        }

        // Mounted DOM spans (replaceRuns, updateRuns, link fillRun, and selectedText).
        const player = Object.create(Player.prototype);
        player.styleClass = (c) => c;
        player.textLinkAddress = (href) => href;
        player.root = document.body;
        const el = document.createElement('div');
        el.className = 'nsh-selectable';
        el._animation = {};
        el.style.cssText = 'position:absolute;left:0;top:0';
        document.body.append(el);

        const leftW = measureDrawnText(font, 'normal', 'ال\\u200d');
        const runs = [
          [rightW, 0, 'ال', 0, 0, null, null, null, true, null, 2],
          [0, 0, 'قطار', 1, 2, [[0, 2, 0]], null, null, true, null, 1],
        ];
        player.replaceRuns(el, 0, 0, runs, ['nsh-c0', 'nsh-c1'], null, [[10, ['onPress'], 1, 'https://example.com']]);
        const domSpans = el.querySelectorAll(':scope > .nsh-run');
        near(domSpans[0].getBoundingClientRect().width, leftW, 'DOM span 0 width');
        near(domSpans[1].getBoundingClientRect().width, rightW, 'DOM span 1 width with edge link');

        const sel = getSelection();
        sel.selectAllChildren(el);
        const copied = player.selectedText(el);
        if (copied !== 'القطار') throw Error('copied: ' + JSON.stringify(copied));

        // Plain runs updated via updateRuns preserve user emoji ZWJ while stripping synthetic edge ZWJ.
        const emojiRuns = [
          [rightW, 0, '👨‍👩‍👧‍👦 ال', 0, 0, null, null, null, true, null, 2],
          [0, 0, 'قطار', 1, 15, null, null, null, true, null, 1],
        ];
        player.replaceRuns(el, 0, 0, emojiRuns, ['nsh-c0', 'nsh-c1'], null, null);
        if (!player.updateRuns(el, 0, 0, emojiRuns, ['nsh-c0', 'nsh-c1'], null, null)) throw Error('expected updateRuns');
        sel.selectAllChildren(el);
        const copiedEmoji = player.selectedText(el);
        if (copiedEmoji !== '👨‍👩‍👧‍👦 القطار') throw Error('copiedEmoji: ' + JSON.stringify(copiedEmoji));

        // Canvas copy (paintRun) draws RTL runs with direction = "rtl" and textAlign = "left"
        // so Chromium keeps trailing synthetic U+200D joined at x.
        const runSpan = document.createElement('span');
        runSpan.className = 'nsh-run nsh-rtl nsh-c0';
        runSpan.textContent = 'ال\\u200d';
        document.body.append(runSpan);
        const paintPixels = (fn) => {
          const c = document.createElement('canvas');
          c.width = 120;
          c.height = 80;
          const cx = c.getContext('2d');
          fn(cx);
          return cx.getImageData(0, 0, 120, 80).data.join(',');
        };
        const painted = paintPixels((cx) => {
          player.paintRun(cx, runSpan, { font, color: 'rgb(17, 24, 39)', measured: font }, 10, 10, leftW);
        });
        const expectedJoined = paintPixels((cx) => {
          cx.font = font;
          cx.fillStyle = 'rgb(17, 24, 39)';
          cx.textBaseline = 'alphabetic';
          cx.direction = 'rtl';
          cx.textAlign = 'left';
          const m = cx.measureText('ال\\u200d');
          cx.fillText('ال\\u200d', 10, 10 + (m.fontBoundingBoxAscent ?? m.actualBoundingBoxAscent));
        });
        const unjoinedLtr = paintPixels((cx) => {
          cx.font = font;
          cx.fillStyle = 'rgb(17, 24, 39)';
          cx.textBaseline = 'alphabetic';
          cx.direction = 'ltr';
          cx.textAlign = 'left';
          const m = cx.measureText('ال\\u200d');
          cx.fillText('ال\\u200d', 10, 10 + (m.fontBoundingBoxAscent ?? m.actualBoundingBoxAscent));
        });
        if (painted !== expectedJoined) throw Error('paintRun did not match RTL canvas shaping');
        if (painted === unjoinedLtr) throw Error('paintRun drew unjoined LTR glyphs for RTL run');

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
