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

// A text as the mounter draws it: an element of absolutely placed runs, one
// per line, each line's break (`_after`) after its last run. A browser
// hit-tests a point beside the runs to the element, before every run: a
// mouse drag past the end of a line selected back to the text's start, and a
// triple click selected one line (each run is a block of its own).
test('a drag beside a text\'s lines and a triple click select as on a page', { skip: !chromium }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'nsh-selection-browser-'));
  try {
    const source = await readFile(new URL('./nsh.js', import.meta.url), 'utf8');
    const module = 'data:text/javascript;base64,' + Buffer.from(source + '\nexport { Player, textCaretAt, paragraphRuns };').toString('base64');
    await writeFile(join(dir, 'index.html'), `<!doctype html><meta charset="utf-8"><style>
      body { margin:0; font:16px/20px sans-serif; }
      #root, #text { position:absolute; left:0; top:0; width:400px; height:200px; }
      .nsh-run { position:absolute; white-space:pre; user-select:text; }
      .nsh-rtl { direction:rtl; unicode-bidi:bidi-override; }
      #mixed { position:absolute; left:0; top:300px; width:400px; height:30px; }
    </style><div id="root"><div id="text" class="nsh-selectable"></div><div id="mixed" class="nsh-selectable"></div></div>
    <script type="module">
      import { Player, textCaretAt, paragraphRuns } from '${module}';
      try {
        const text = document.querySelector('#text');
        // Two paragraphs: the first wrapped onto two lines, the second one short line.
        const lines = [['Three jobs. Claude takes the', ' '], ['pricing page.', '\\n'], ['Done.', undefined]];
        const runs = lines.map(([s, after], i) => {
          const run = document.createElement('span');
          run.className = 'nsh-run';
          run.style.cssText = 'left:0;top:' + i * 30 + 'px';
          run.textContent = s;
          if (after) run._after = after;
          text.append(run);
          if (after) text.append(after);
          return run;
        });
        const box = (i) => runs[i].getBoundingClientRect();
        const mid = (i) => (box(i).top + box(i).bottom) / 2;
        const same = (got, node, offset, what) => {
          if (!got || got[0] !== node || got[1] !== offset) throw Error(what + ': ' + (got ? got[0].data + '@' + got[1] : got));
        };
        // The browser's own hit beside a line misses that line's end: older
        // Chromium answers the text's element before every run, newer ones the
        // end of another line's run.
        const hit = document.caretPositionFromPoint(box(1).right + 50, mid(1));
        if (hit.offsetNode === runs[1].firstChild && hit.offset === 'pricing page.'.length) throw Error('the browser hit line 2 itself');
        const first = (i) => runs[i].firstChild;
        // Past a line's end: its end; left of it: its start.
        same(textCaretAt(text, box(1).right + 50, mid(1)), first(1), 'pricing page.'.length, 'past the end of line 2');
        same(textCaretAt(text, box(2).right + 200, mid(2)), first(2), 'Done.'.length, 'past the end of the last line');
        same(textCaretAt(text, box(0).left - 5, mid(0)), first(0), 0, 'left of line 1');
        // Below every line: the last line; between two lines: the upper one's.
        same(textCaretAt(text, 399, 190), first(2), 'Done.'.length, 'below the last line');
        same(textCaretAt(text, 399, (box(0).bottom + box(1).top) / 2), first(0), 'Three jobs. Claude takes the'.length, 'between lines 1 and 2');
        // Over a line, in the gap above its glyphs: the character there.
        const at = textCaretAt(text, box(0).left + 1, box(0).top - 2);
        if (!at || at[0] !== first(0) || at[1] > 1) throw Error('over line 1: ' + (at && at[1]));
        // A left-to-right line that starts with a right-to-left run (whose own
        // direction is not the line's): past its right edge is still its end,
        // left of it its start.
        const mixed = document.querySelector('#mixed');
        let left = 20;
        const mixedRuns = ['\u05d0\u05d1 ', 'abc'].map((s, i) => {
          const run = document.createElement('span');
          run.className = i ? 'nsh-run' : 'nsh-run nsh-rtl';
          run.style.cssText = 'top:0;left:' + left + 'px';
          run.textContent = s;
          mixed.append(run);
          left += run.getBoundingClientRect().width;
          return run;
        });
        const row = mixedRuns[1].getBoundingClientRect();
        const rowMiddle = (row.top + row.bottom) / 2;
        same(textCaretAt(mixed, row.right + 50, rowMiddle), mixedRuns[1].firstChild, 3, 'past the end of a mixed line');
        same(textCaretAt(mixed, 5, rowMiddle), mixedRuns[0].firstChild, 0, 'left of a mixed line');
        // A paragraph runs from the run after a hard break to the next hard break.
        const pair = (a, b, what) => {
          const [from, to] = paragraphRuns(runs[a]);
          if (from !== runs[a < 2 ? 0 : 2] || to !== runs[b]) throw Error(what);
        };
        pair(0, 1, 'paragraph of line 1');
        pair(1, 1, 'paragraph of line 2');
        pair(2, 2, 'paragraph of line 3');

        const player = Object.create(Player.prototype);
        player.root = document.querySelector('#root');
        // Copied as a copy gives it (selectedText): each line's break after it.
        const sel = getSelection();
        // A drag from "Claude" to past the end of the last line, as the
        // browser leaves it (its end at the text's start): mended to "Done.".
        const claude = 'Three jobs. '.length;
        sel.setBaseAndExtent(first(0), claude, first(0), 0);
        player.textDrag = { from: [box(0).left + 1, mid(0)], to: [box(2).right + 200, mid(2)] };
        if (!player.mendTextSelection()) throw Error('the drag past the end was not mended');
        if (player.selectedText() !== 'Claude takes the pricing page.\\nDone.') throw Error('the drag copies ' + JSON.stringify(player.selectedText()));
        // Mended already: the selectionchange that made sets nothing again (no loop).
        if (player.mendTextSelection()) throw Error('a mended selection was set again');
        // The same drag ending on a line keeps what the browser selected.
        sel.setBaseAndExtent(first(0), claude, first(1), 7);
        player.textDrag = { from: [box(0).left + 1, mid(0)], to: [box(1).left + 40, mid(1)] };
        player.mendTextSelection();
        if (player.selectedText() !== 'Claude takes the pricing') throw Error('a drag on a line copies ' + JSON.stringify(player.selectedText()));
        // A triple click on the wrapped paragraph's second line: the whole paragraph.
        if (!player.selectParagraph(first(1).parentElement)) throw Error('no paragraph selected');
        if (player.selectedText() !== 'Three jobs. Claude takes the pricing page.') throw Error('the triple click copies ' + JSON.stringify(player.selectedText()));
        document.body.dataset.result = 'passed';
      } catch (e) { document.body.dataset.result = 'failed: ' + e.message; }
    </script>`);
    const html = execFileSync(chromium, ['--headless', '--no-sandbox', '--disable-dev-shm-usage',
      '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--virtual-time-budget=1000',
      '--user-data-dir=' + join(dir, 'profile'), '--dump-dom', pathToFileURL(join(dir, 'index.html')).href],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20000, maxBuffer: 1024 * 1024 });
    assert.equal(html.match(/data-result="([^"]*)"/)?.[1], 'passed');
  } finally { await rm(dir, { recursive: true, force: true }); }
});
