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

import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { transformSync } from 'esbuild';

test('preview forwards image events before the ref and only analyzes a mounted image', () => {
  const source = readFileSync(
    new URL('../app/screens/chats/PreviewImage.tsx', import.meta.url),
    'utf8',
  );
  const { code } = transformSync(source, {
    loader: 'tsx',
    format: 'cjs',
    jsxFactory: 'render',
  });
  const analyzed: unknown[] = [];
  const modules = {
    nsh: { Image: 'Image' },
    'maka/host': {
      iosAttachments: { liveText: (view: unknown) => analyzed.push(view) },
    },
  };
  const { PreviewImage } = runInNewContext(code + '\nmodule.exports', {
    module: {},
    require: (name: keyof typeof modules) => modules[name],
    render: (_type: string, props: unknown) => props,
  });
  const events: unknown[] = [];
  const image = PreviewImage({
    ref: (view: unknown) => events.push(view),
    onLoad: (event: unknown) => events.push(['load', event]),
    onLayout: (event: unknown) => events.push(['layout', event]),
  });
  const view = Symbol('view');
  image.onLoad(1);
  image.onLayout(2);
  assert.deepEqual(analyzed, []);
  image.ref(view);
  image.onLayout(3);
  image.onLoad(4);
  assert.deepEqual(events, [['load', 1], ['layout', 2], view, ['layout', 3], ['load', 4]]);
  assert.deepEqual(analyzed, [view, view]);
});
