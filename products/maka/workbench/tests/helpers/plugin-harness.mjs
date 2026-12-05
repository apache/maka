/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { registerHooks } from 'node:module';
import { setImmediate } from 'node:timers/promises';

const appRoot = new URL('../../app/', import.meta.url);
let sequence = 0;

export function createUpdateStream() {
  const queued = [];
  let waiting;
  return {
    next() {
      return queued.length
        ? Promise.resolve(queued.shift())
        : new Promise((resolve) => {
            waiting = resolve;
          });
    },
    push(value) {
      if (waiting) {
        const resolve = waiting;
        waiting = undefined;
        resolve(value);
      } else {
        queued.push(value);
      }
    },
    async close() {
      this.push(null);
    },
  };
}

export function makePluginInstance({
  name,
  packageId = `demo.${name}`,
  revisionChar = 'a',
  revision = 1,
  title = name,
  contributions = { cmd: { kind: 'command', title } },
} = {}) {
  return {
    instance: [name],
    path: [name],
    package: { id: packageId, revision: `sha256-${revisionChar.repeat(64)}` },
    configuration: {},
    module: 'main.tsx',
    definitionBasis: `def-${name}`,
    bindingBasis: `bind-${name}-${revision}`,
    imports: {},
    contributions,
  };
}

export function makeCatalog(revision, instances) {
  return {
    source: { stateDomain: 'domain', deployment: 'main', revision },
    ui: null,
    instances,
  };
}

export async function createPluginRegistryHarness(
  t,
  { shellAvailable = true, initialCatalog, modules, onShellCall, prefix = 'plugin' } = {},
) {
  const id = ++sequence;
  const stream = createUpdateStream();
  const defaultCatalog =
    initialCatalog ??
    makeCatalog(1, [makePluginInstance({ name: 'demo', packageId: 'demo.main' })]);
  const catalogs = new Map([[defaultCatalog.source.revision, defaultCatalog]]);
  const cleanups = [];
  const calls = [];
  const listeners = new Map();
  const contexts = new Map();
  let currentCleanupBucket = cleanups;

  const shell = {
    available: () => shellAvailable,
    params: {},
    call: async (name, data) => {
      calls.push({ name, data });
      return onShellCall ? onShellCall(name, data) : null;
    },
    post: () => {},
    on: (name, fn) => {
      let set = listeners.get(name);
      if (!set) {
        set = new Set();
        listeners.set(name, set);
      }
      set.add(fn);
      return () => {
        set.delete(fn);
      };
    },
    emit(name, payload) {
      for (const fn of [...(listeners.get(name) ?? [])]) fn(payload);
    },
  };

  const moduleMap = {};
  for (const inst of defaultCatalog.instances) {
    const pkgId = inst.package.id;
    moduleMap[pkgId] = modules?.[pkgId] ?? {
      activate: (ctx) => {
        contexts.set(pkgId, ctx);
        return {
          exports: {
            cmd: { kind: 'command', run() {} },
          },
        };
      },
    };
  }
  if (modules) {
    Object.assign(moduleMap, modules);
  }
  const firstModuleKey = Object.keys(moduleMap)[0];

  const fixture = {
    calls,
    listeners,
    contexts,
    shell,
    modules: moduleMap,
    host: {
      restored: null,
      async refresh() {},
      async readUi({ source }) {
        return catalogs.get(source?.revision ?? defaultCatalog.source.revision);
      },
      async subscribe() {
        return stream;
      },
      async bindUi() {
        return {
          imports: {},
          application: () => ({}),
          pending: async () => [],
          recover: async () => null,
          abandon: async () => null,
          close: async () => {},
        };
      },
      async loadUiModule(_moduleId, packageId) {
        return fixture.modules[packageId];
      },
      beginUiReload: async () => {},
      cancelUiReload: () => {},
      reloadUi: () => {},
    },
    registerCleanup(fn) {
      currentCleanupBucket.push(fn);
    },
    withCleanupScope(fn) {
      const scoped = [];
      const prev = currentCleanupBucket;
      currentCleanupBucket = scoped;
      try {
        fn();
      } finally {
        currentCleanupBucket = prev;
      }
      return () => {
        for (const cb of scoped.splice(0).reverse()) cb();
      };
    },
    publish(value) {
      catalogs.set(value.source.revision, value);
      stream.push(value.source);
    },
    dispose() {
      for (const cb of cleanups.splice(0).reverse()) cb();
    },
  };

  globalThis.__pluginHarnessFixtures ??= new Map();
  globalThis.__pluginHarnessFixtures.set(id, fixture);

  const scheme = `fixture://${prefix}-${id}/`;
  const native = {
    nsh: `const fixture = globalThis.__pluginHarnessFixtures.get(${id});
      export const signal = initial => {
        let value = initial;
        const read = () => value;
        read.set = next => { value = next; };
        return read;
      };
      export const computed = read => read;
      export const batch = run => run();
      export const cleanup = fn => fixture.registerCleanup(fn);
      export const importModule = async () => fixture.modules[${JSON.stringify(firstModuleKey)}];
      export const host = fixture.shell;`,
    'maka/host': `export const host = globalThis.__pluginHarnessFixtures.get(${id}).host;`,
    locale: `export const currentLocale = () => 'en';`,
    text: `export class UiError extends Error {}`,
    runtimeView: `export const renderContribution = () => null;
      export const renderEmbeddedView = () => null;`,
  };

  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === 'nsh' || specifier === 'maka/host') {
        return { url: `${scheme}${specifier}`, shortCircuit: true };
      }
      if (context.parentURL?.includes('/plugins/registry.ts')) {
        if (specifier === '../locale') return { url: `${scheme}locale`, shortCircuit: true };
        if (specifier === '../text') return { url: `${scheme}text`, shortCircuit: true };
        if (specifier === './RuntimeView') {
          return { url: `${scheme}runtimeView`, shortCircuit: true };
        }
        if (specifier.endsWith('/shared/value')) {
          return nextResolve(`${specifier}.ts`, context);
        }
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url.startsWith(scheme)) {
        return {
          format: 'module',
          source: native[url.slice(scheme.length)],
          shortCircuit: true,
        };
      }
      return nextLoad(url, context);
    },
  });

  t.after(() => {
    fixture.dispose();
    hooks.deregister();
    globalThis.__pluginHarnessFixtures?.delete(id);
  });

  const { createPlugins } = await import(new URL(`plugins/registry.ts?${prefix}=${id}`, appRoot));
  const plugins = createPlugins(fixture.host);
  await setImmediate();
  await setImmediate();

  async function activateEntry(entry, mod = fixture.modules[entry.instance.package.id]) {
    const loading = plugins.load(entry);
    await setImmediate();
    await setImmediate();
    const dispose = fixture.withCleanupScope(() => {
      plugins.activate(entry, mod);
    });
    await loading;
    return dispose;
  }

  return { plugins, fixture, activateEntry };
}
