import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

// The playground client imports CodeMirror and Vite's `import.meta.glob`, so
// `bun test` cannot import it. Exercise the real `pick` from its source with
// stand-ins for the demo loader, the picker, the editor and the address.

const source = readFileSync(new URL('../src/lib/playground-client.ts', import.meta.url), 'utf8');

function extractFunction(signature: string): string {
  const start = source.indexOf(signature);
  if (start < 0) throw new Error(`playground-client.ts no longer declares ${signature}`);
  let depth = 0;
  for (let i = source.indexOf('{', start); i < source.length; i++) {
    if (source[i] === '{') depth++;
    else if (source[i] === '}' && --depth === 0) return source.slice(start, i + 1);
  }
  throw new Error(`playground-client.ts declares ${signature} without a closing brace`);
}

const pickSource = new Bun.Transpiler({ loader: 'ts' }).transformSync(extractFunction('async function pick(value: string)'));
const makePick = new Function('demoSource', 'select', 'replace', 'history', `${pickSource} return pick;`) as (
  demoSource: (name: string) => Promise<string | null>,
  select: { value: string },
  replace: (code: string) => void,
  history: { replaceState: (state: unknown, title: string, url: string) => void },
) => (value: string) => Promise<void>;

// `demoSource` returns promises the test settles by hand, so no test waits.
function stand() {
  const sources = new Map<string, (code: string | null) => void>();
  const demoSource = (name: string) =>
    new Promise<string | null>((resolve) => {
      sources.set(name, resolve);
    });
  const select = { value: 'a' };
  let code: string | null = null;
  let address = '';
  const replace = (next: string) => {
    code = next;
  };
  const history = {
    replaceState: (_state: unknown, _title: string, url: string) => {
      address = url;
    },
  };
  const pick = makePick(demoSource, select, replace, history);
  return {
    select,
    pick,
    resolve: (name: string, value: string | null) => sources.get(name)!(value),
    code: () => code,
    address: () => address,
  };
}

test('a picked example replaces the code and sets the address to its name', async () => {
  const playground = stand();

  const picked = playground.pick('a');
  playground.resolve('a', 'code A');
  await picked;

  expect(playground.code()).toBe('code A');
  expect(playground.address()).toBe('#demo=a');
});

test('the example picked last keeps the code and the address when an earlier one arrives after it', async () => {
  const playground = stand();

  const first = playground.pick('a');
  playground.select.value = 'b';
  const second = playground.pick('b');
  playground.resolve('b', 'code B');
  await second;
  playground.resolve('a', 'code A');
  await first;

  expect(playground.code()).toBe('code B');
  expect(playground.address()).toBe('#demo=b');
});
