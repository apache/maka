import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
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

// #7700: a data table's hit layer covers the inputs in its cells and passes
// presses on to them, as `focus` and then `setSelectionAt`.
test('a press passed on to a covered input places its caret', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-press-caret-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><body style="margin:0"><script type="module">
      import { Player } from '${module}';
      try {
        const player = Object.create(Player.prototype);
        player.views = new Map();
        player.call = () => {}; player.event = () => {}; player.setState = () => {};
        let ids = 10;
        // An input of 5 px of padding under two layers, in a body that takes no pointer.
        const input = (tag, value, config = {}) => {
          const cell = document.createElement('div');
          cell.style.cssText = 'position:relative; width:200px; height:80px; pointer-events:none';
          const el = document.createElement('div');
          el._id = ids++; el._events = new Set(); el._config = config; el._count = 0;
          el.style.cssText = 'position:absolute; inset:0';
          const field = el._field = document.createElement(tag);
          field.style.cssText = 'position:absolute; left:5px; top:5px; width:190px; height:70px; border:0; padding:0; outline:0; resize:none; font:20px/20px monospace';
          field.value = value;
          el.append(field); cell.append(el);
          const layers = [0, 1].map(() => {
            const layer = document.createElement('div');
            layer.style.cssText = 'position:absolute; inset:0; pointer-events:auto';
            cell.append(layer);
            return layer;
          });
          document.body.append(cell);
          player.views.set(el._id, el);
          player.wireInput(el, field);
          return { cell, el, field, layers };
        };
        const probe = document.createElement('span');
        probe.style.cssText = 'position:absolute; visibility:hidden; font:20px/20px monospace';
        probe.textContent = '0'.repeat(10);
        document.body.append(probe);
        const char = probe.getBoundingClientRect().width / 10;
        const press = ({ el }, x, y) => {
          player.op_cmd([, el._id, 'focus']);
          player.op_cmd([, el._id, 'setSelectionAt', x, y]);
        };
        const expect = ({ field }, start, end, what) => {
          if (field.selectionStart !== start || field.selectionEnd !== end)
            throw Error(what + ': ' + field.selectionStart + '..' + field.selectionEnd);
        };

        const line = input('input', '12345');
        player.op_cmd([, line.el._id, 'setSelectionAt', 5 + 2 * char, 40]);
        if (document.activeElement === line.field) throw Error('it took the focus');
        press(line, 5 + 2 * char, 40);
        expect(line, 2, 2, 'the press that focuses');
        press(line, 5 + char, 40);
        expect(line, 1, 1, 'a press on the focused input');
        press(line, 180, 40);
        expect(line, 5, 5, 'past the text');
        press(line, 1, 1);
        expect(line, 0, 0, 'on the padding');
        for (const layer of line.layers)
          if (layer.style.pointerEvents !== 'auto' || layer.style.getPropertyPriority('pointer-events'))
            throw Error('a layer lets pointers through');
        if (line.field.style.pointerEvents) throw Error('the field takes pointers');

        line.cell.style.transform = 'scale(0.5)';
        press(line, 5 + 3 * char, 40);
        expect(line, 3, 3, 'scaled');

        const area = input('textarea', 'abc\\ndefgh');
        press(area, 5 + 2 * char, 5 + 30);
        expect(area, 6, 6, 'the second line');

        const select = input('input', '12345', { selectTextOnFocus: true });
        press(select, 5 + 2 * char, 40);
        expect(select, 0, 5, 'selectTextOnFocus');
        press(select, 5 + 2 * char, 40);
        expect(select, 2, 2, 'selectTextOnFocus, focused');
        // Focused otherwise and typed in: nothing is selected any more.
        const typed = input('input', '12345', { selectTextOnFocus: true });
        player.op_cmd([, typed.el._id, 'focus']);
        typed.field.setSelectionRange(5, 5);
        press(typed, 5 + char, 40);
        expect(typed, 1, 1, 'selectTextOnFocus, typed in');
        document.body.dataset.result = 'pass';
      } catch (error) { document.body.dataset.result = 'fail'; document.body.dataset.error = String(error.stack || error); }
    </script>`);
    const output = execFileSync(chromium, [
      '--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--no-first-run',
      '--virtual-time-budget=10000', '--dump-dom', pathToFileURL(join(dir, 'index.html')).href,
    ], { encoding: 'utf8', timeout: 60000, maxBuffer: 8 * 1024 * 1024 });
    assert.match(output, /data-result="pass"/, output.match(/data-error="([^"]*)"/)?.[1] ?? output.slice(0, 500));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
