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

import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cleanupHandlers = [];
globalThis.__makaTestNsh = {
  signal(initial) {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    read.update = (fn) => {
      value = fn(value);
    };
    return read;
  },
  computed(fn) {
    return () => fn();
  },
  batch(fn) {
    return fn();
  },
  Clipboard: {
    writeText() {
      return Promise.resolve('copied');
    },
  },
  cleanup(fn) {
    cleanupHandlers.push(fn);
  },
  effect(fn) {
    fn();
  },
  untracked(fn) {
    return fn();
  },
  platform: { os: 'macos', desktop: true, idiom: 'desktop' },
  host: {
    call() {
      return Promise.resolve(null);
    },
  },
  openUrl() {
    return Promise.resolve();
  },
};
globalThis.__makaTestDesktop = {
  isAvailable: true,
  FileDialog: {
    openFile() {
      return Promise.resolve(null);
    },
  },
};

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === 'nsh') return { url: 'maka-test:///nsh', shortCircuit: true };
    if (specifier === 'nsh/desktop') return { url: 'maka-test:///nsh-desktop', shortCircuit: true };
    if (specifier === 'maka/host') return { url: 'maka-test:///maka-host', shortCircuit: true };
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
      try {
        return nextResolve(specifier, context);
      } catch {
        const base = new URL(specifier, context.parentURL);
        const tsPath = specifier.endsWith('.js')
          ? fileURLToPath(base).replace(/\.js$/, '.ts')
          : `${fileURLToPath(base)}.ts`;
        if (existsSync(tsPath)) return { url: pathToFileURL(tsPath).href, shortCircuit: true };
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === 'maka-test:///nsh') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaTestNsh; export const { signal, computed, batch, Clipboard, cleanup, effect, untracked, openUrl, platform, Storage, host } = api;',
      };
    }
    if (url === 'maka-test:///nsh-desktop') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaTestDesktop; export const FileDialog = api.FileDialog; export const isAvailable = api.isAvailable;',
      };
    }
    if (url === 'maka-test:///maka-host') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = { systemLocale: "en" };',
      };
    }
    return nextLoad(url, context);
  },
});

export function drainCleanups() {
  while (cleanupHandlers.length > 0) cleanupHandlers.pop()();
}
