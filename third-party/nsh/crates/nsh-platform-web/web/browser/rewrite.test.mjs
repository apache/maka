import assert from 'node:assert/strict';
import test from 'node:test';
import { createModuleRewriter } from './rewrite.js';

// The modules a page with an opaque origin loads: no import map applies, so
// the specifiers the map names are replaced in the source.
function files(entries) {
  return async (url) => {
    const text = entries[url];
    return text == null ? { ok: false, status: 404 } : { ok: true, text: async () => text };
  };
}

async function source(url) {
  return (await fetch(url)).text();
}

test('bare, chunk and relative specifiers become the URLs the import map gives', async () => {
  const facade = URL.createObjectURL(new Blob(['export const Text = 1;'], { type: 'text/javascript' }));
  const map = { nsh: facade, 'https://site/chunk-a.js': 'https://cdn/chunk-a.1.js' };
  const fetch = files({
    'https://site/app.js': 'import { Text } from "nsh";\nimport "./chunk-a.js";\nexport * from \'./util.js\';\nconst m = import("nsh");\nhost.import("x");\nconsole.log(import.meta.url);',
    'https://cdn/chunk-a.1.js': 'import { Text } from "nsh"; export const a = Text;',
    'https://site/util.js': 'export const u = 1;',
  });
  const owned = [];
  const rewriter = createModuleRewriter(map, new Set([facade]), '__load', { fetch, owned });
  const app = await source(await rewriter.module('https://site/app.js'));
  assert.match(app, new RegExp(`from ${JSON.stringify(facade)}`));
  assert.doesNotMatch(app, /"\.\/chunk-a\.js"|'\.\/util\.js'/);
  assert.match(app, /globalThis\["__load"\]\("https:\/\/site\/app\.js","nsh"\)/);
  assert.match(app, /host\.import\("x"\)/);
  assert.match(app, /console\.log\("https:\/\/site\/app\.js"\)/);
  const chunk = app.match(/import "(blob:[^"]+)"/)[1];
  assert.match(await source(chunk), new RegExp(`from ${JSON.stringify(facade)}`));
  assert.equal(owned.length, 3);
});

test('an import cycle fails with an error that names it', async () => {
  const fetch = files({
    'https://site/app.js': 'import "./a.js";',
    'https://site/a.js': 'import "./b.js"; export const a = 1;',
    'https://site/b.js': 'import { a } from "./a.js";',
  });
  const rewriter = createModuleRewriter({}, new Set(), '__load', { fetch });
  await assert.rejects(rewriter.module('https://site/app.js'), /b\.js imports https:\/\/site\/a\.js, which imports it back/);
});

test('an unknown bare specifier and a missing file are left as they are', async () => {
  const rewriter = createModuleRewriter({}, new Set(), '__load', { fetch: files({ 'https://site/a.js': 'import "lodash"; import "./gone.js";' }) });
  const a = await source(await rewriter.module('https://site/a.js'));
  assert.match(a, /import "lodash"; import "\.\/gone\.js";/);
});
