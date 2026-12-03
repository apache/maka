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

import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const webDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(webDir, '../../..');
const depsRoot = process.env.MAKA_JS_DEPS ? resolve(process.env.MAKA_JS_DEPS) : repoRoot;
const depsNodeModules = resolve(depsRoot, 'node_modules');
const depsRequire = createRequire(resolve(depsRoot, 'package.json'));

const { values } = parseArgs({
  options: {
    outDir: { type: 'string' },
    inputsOut: { type: 'string' },
  },
});
const outDir = resolve(values.outDir ?? resolve(webDir, 'dist'));
const inputsOut = values.inputsOut ?? process.env.MAKA_WEB_INPUTS_OUT ?? null;

const { build } = await import(pathToFileURL(depsRequire.resolve('vite')).href);
const { default: react } = await import(
  pathToFileURL(depsRequire.resolve('@vitejs/plugin-react')).href
);
const { default: tailwindcss } = await import(
  pathToFileURL(depsRequire.resolve('@tailwindcss/vite')).href
);

function resolveExternalDepsPlugin() {
  if (depsRoot === repoRoot) return null;
  const dummyImporter = resolve(depsRoot, '__maka_web_deps__.js');
  return {
    name: 'maka-resolve-js-deps',
    enforce: 'pre',
    async resolveId(source, importer, options) {
      if (
        !source ||
        source.startsWith('.') ||
        source.startsWith('/') ||
        source.startsWith('\0') ||
        source.startsWith('@shared/') ||
        source.startsWith('@sdk/') ||
        source.startsWith('node:')
      ) {
        return null;
      }
      if (importer && importer.includes(depsNodeModules)) return null;
      return this.resolve(source, dummyImporter, { ...options, skipSelf: true });
    },
  };
}

function recordBundleInputsPlugin() {
  return {
    name: 'maka-record-bundle-inputs',
    generateBundle() {
      if (!inputsOut) return;
      const inputs = [...this.getModuleIds()]
        .filter((id) => !id.startsWith('\0'))
        .map((id) => id.split('?')[0])
        .sort();
      writeFileSync(inputsOut, JSON.stringify([...new Set(inputs)], null, 2) + '\n');
    },
  };
}

const extraResolve = resolveExternalDepsPlugin();

await build({
  configFile: false,
  root: webDir,
  plugins: [extraResolve, react(), tailwindcss(), recordBundleInputsPlugin()].filter(Boolean),
  resolve: {
    alias: {
      '@shared': resolve(repoRoot, 'plugins/shared'),
      '@sdk': resolve(repoRoot, 'packages/plugin-sdk/src/generated'),
      ...(depsRoot !== repoRoot
        ? { tailwindcss: resolve(depsNodeModules, 'tailwindcss/index.css') }
        : {}),
    },
  },
  build: {
    outDir,
    emptyOutDir: true,
    target: 'es2022',
    sourcemap: false,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: 'react', test: /node_modules[\/](react|react-dom|scheduler)[\/]/ },
            {
              name: 'markdown',
              test: /node_modules[\/](react-markdown|remark-|unified|mdast-|micromark|hast-|highlight.js)[\/]/,
            },
          ],
        },
      },
    },
  },
});
