// Loads an app's modules where no import map can be added: a page with an
// opaque origin runs the app in its own document, which has already loaded
// a module (`nsh.js`), and Firefox ignores an import map added after that.
// Each module is fetched and its specifiers are replaced by the URLs the
// import map would give: a native module's facade, a chunk's file, or the
// module made the same way from a relative import. `import()` goes through
// `importName`, a global that loads the same way at run time.

// `from "x"`, `import "x"`; and `import(`, not `.import(` or `import.meta`.
const STATIC = /\b(from|import)(\s*)(["'])([^"'\n]+)\3/g;
const DYNAMIC = /(?<![.\w$])import(\s*)\(/g;
const META = /\bimport\.meta\.url\b/g;

class CycleError extends Error {}

// `map`: the import map's entries. `ready`: URLs used as they are (the
// facades). `importName`: the global that stands for `import()`.
export function createModuleRewriter(map, ready, importName, { fetch: load = globalThis.fetch, owned = [] } = {}) {
  const made = new Map();

  function target(specifier, base) {
    if (Object.hasOwn(map, specifier)) return map[specifier];
    if (!/^(\.{0,2}\/|[a-z][a-z0-9+.-]*:)/i.test(specifier)) return null;
    let url;
    try { url = new URL(specifier, base).href; } catch { return null; }
    return Object.hasOwn(map, url) ? map[url] : url;
  }

  async function rewrite(url, chain) {
    const response = await load(url);
    if (!response.ok) throw new Error(`could not load ${url}: ${response.status}`);
    let source = await response.text();
    const replacements = new Map();
    for (const match of source.matchAll(STATIC)) {
      const specifier = match[4];
      if (replacements.has(specifier)) continue;
      const resolved = target(specifier, url);
      if (resolved == null) continue;
      // A blob URL exists only once its source is final, so a module that
      // imports one on its own import path cannot name it: the file's URL
      // would load a second, unrewritten copy.
      if (chain.includes(resolved) || resolved === url) throw new CycleError(`${url} imports ${resolved}, which imports it back; an app with an import cycle cannot run in a page with an opaque origin`);
      // A file that cannot be loaded keeps its specifier and fails as it would.
      replacements.set(specifier, await module(resolved, [...chain, url]).catch(error => { if (error instanceof CycleError) throw error; return null; }));
    }
    source = source.replace(STATIC, (all, keyword, space, quote, specifier) => {
      const replaced = replacements.get(specifier);
      return replaced ? `${keyword}${space}${JSON.stringify(replaced)}` : all;
    });
    source = source.replace(META, JSON.stringify(url));
    source = source.replace(DYNAMIC, (all, space) => `globalThis[${JSON.stringify(importName)}]${space}(${JSON.stringify(url)},`);
    const blob = URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
    owned.push(blob);
    return blob;
  }

  function module(url, chain = []) {
    if (ready.has(url)) return Promise.resolve(url);
    if (!made.has(url)) made.set(url, rewrite(url, chain));
    return made.get(url);
  }

  return {
    /** The URL to import for the module at `url`. */
    module,
    /** `import(specifier)` as the module at `base` asks for it. */
    async import(base, specifier) {
      const resolved = target(String(specifier), base);
      if (resolved == null) throw new TypeError(`could not resolve "${specifier}"`);
      return import(await module(resolved));
    },
  };
}
