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

import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { gzipSync } from 'node:zlib';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const workbenchDir = resolve(scriptDir, '..');
const repoRoot = resolve(workbenchDir, '..', '..', '..');
const dependencyRoot = resolve(repoRoot, process.env.MAKA_JS_DEPS || '.');

const DESKTOP_HTML = [
  '<!doctype html>',
  '<html lang="en">',
  '<head>',
  '  <meta charset="utf-8">',
  '  <meta name="viewport" content="width=device-width, initial-scale=1">',
  '  <link rel="stylesheet" href="./viewer.css">',
  '</head>',
  '<body>',
  '  <div id="viewer-container"><div id="pages"></div></div>',
  '  <script src="./viewer.js"></script>',
  '</body>',
  '</html>',
  '',
].join('\n');

function writeFileIfChanged(path, content) {
  const next = Buffer.isBuffer(content) ? content : Buffer.from(content);
  try {
    const existing = readFileSync(path);
    if (Buffer.compare(existing, next) === 0) return;
  } catch {
    // File does not exist yet.
  }
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, next);
}

function writeOptionalGzip(path) {
  const raw = readFileSync(path);
  const gz = gzipSync(raw, { level: 9 });
  writeFileIfChanged(`${path}.gz`, gz);
}

export async function buildPdfViewerAssets({
  outDir,
  includeHtml = false,
  includeModuleWorker = false,
  includeClassicWorker = false,
  gzip = false,
  inputsOut = null,
}) {
  if (!outDir) throw new Error('Missing --outDir for PDF viewer asset build');
  mkdirSync(outDir, { recursive: true });

  const require = createRequire(join(dependencyRoot, 'package.json'));
  const esbuild = require('esbuild');
  const workerMjsPath = require.resolve('pdfjs-dist/legacy/build/pdf.worker.min.mjs');
  const workerSrcPath = require.resolve('pdfjs-dist/legacy/build/pdf.worker.mjs');
  const viewerEntry = join(workbenchDir, 'app/viewers/pdfViewerClient.ts');
  const viewerCssSrc = join(workbenchDir, 'app/viewers/pdfViewer.css');

  const inputs = new Set([viewerEntry, viewerCssSrc, workerMjsPath, workerSrcPath]);

  const viewerOut = join(outDir, 'viewer.js');
  const viewerResult = await esbuild.build({
    absWorkingDir: repoRoot,
    entryPoints: [viewerEntry],
    outfile: viewerOut,
    bundle: true,
    minify: true,
    format: 'iife',
    platform: 'browser',
    target: ['es2022', 'safari16', 'chrome110'],
    metafile: true,
    legalComments: 'none',
    nodePaths: [join(dependencyRoot, 'node_modules')],
  });
  for (const key of Object.keys(viewerResult.metafile.inputs)) {
    inputs.add(resolve(repoRoot, key));
  }

  const cssOut = join(outDir, 'viewer.css');
  writeFileIfChanged(cssOut, readFileSync(viewerCssSrc));

  const outputs = [viewerOut, cssOut];

  if (includeModuleWorker) {
    const moduleWorkerOut = join(outDir, 'pdf.worker.mjs');
    copyFileSync(workerMjsPath, moduleWorkerOut);
    outputs.push(moduleWorkerOut);
  }

  if (includeClassicWorker) {
    const classicWorkerOut = join(outDir, 'pdf.worker.classic.js');
    const workerResult = await esbuild.build({
      absWorkingDir: repoRoot,
      entryPoints: [workerSrcPath],
      outfile: classicWorkerOut,
      bundle: true,
      minify: true,
      format: 'iife',
      platform: 'browser',
      target: ['es2022', 'safari16', 'chrome110'],
      metafile: true,
      legalComments: 'none',
      nodePaths: [join(dependencyRoot, 'node_modules')],
    });
    for (const key of Object.keys(workerResult.metafile.inputs)) {
      inputs.add(resolve(repoRoot, key));
    }
    outputs.push(classicWorkerOut);
  }

  if (includeHtml) {
    const htmlOut = join(outDir, 'index.html');
    writeFileIfChanged(htmlOut, DESKTOP_HTML);
    outputs.push(htmlOut);
  }

  if (gzip) {
    for (const file of outputs) {
      writeOptionalGzip(file);
    }
  }

  const sortedInputs = [...inputs].sort();
  if (inputsOut) {
    writeFileIfChanged(inputsOut, JSON.stringify(sortedInputs, null, 2) + '\n');
  }
  return { inputs: sortedInputs, outputs };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const args = process.argv.slice(2);
  const flagValue = (name) => {
    const idx = args.indexOf(name);
    return idx >= 0 && args[idx + 1] ? resolve(args[idx + 1]) : null;
  };
  const hasFlag = (name) => args.includes(name);
  await buildPdfViewerAssets({
    outDir: flagValue('--outDir'),
    includeHtml: hasFlag('--includeHtml'),
    includeModuleWorker: hasFlag('--includeModuleWorker'),
    includeClassicWorker: hasFlag('--includeClassicWorker'),
    gzip: hasFlag('--gzip'),
    inputsOut: flagValue('--inputsOut'),
  });
}
