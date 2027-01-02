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

import { host, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  QuickToolHandle,
  QuickToolInput,
} from '../../../../../../packages/plugin-sdk/src/workbench-views';
import { activate } from '../../../../../../plugins/application/quick-notes/ui';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

function Fixture() {
  installWorkbenchLocaleCatalog();
  const handle = signal<QuickToolHandle | null>(null);
  const waiting = signal(false);
  const original = { id: 'a', title: 'Old', revision: 'r1', tags: [], updatedAt: 0 };
  let current = original;
  let release: () => void;
  let changed: () => void;
  const update = new Promise<void>((resolve) => {
    changed = resolve;
  });
  host.on('edit-note', () => {
    current = { ...original, title: 'New', revision: 'r2' };
    changed();
  });
  host.on('release-old-read', () => release());
  const plugin = activate({
    services: { notes: [{}] },
    application: {
      async subscribe() {
        return {
          async next() {
            if (current !== original) return null;
            await update;
            return { kind: 'changed', id: 'a' };
          },
          async close() {},
        };
      },
      async query(_endpoint: string, method: string) {
        if (method === 'list') return { notes: [current] };
        if (method !== 'read') throw new Error(method);
        if (current !== original) return new Promise(() => {});
        waiting.set(true);
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        return { note: { ...original, content: 'stale body' } };
      },
    },
  } as unknown as Parameters<typeof activate>[0]);
  const tool = plugin.exports!.tool as { render(props: { input: QuickToolInput }): JSX.Element };
  const input = {
    query: () => '',
    visible: () => true,
    attach: (next: QuickToolHandle) => handle.set(next),
  } as QuickToolInput;
  return (
    <View>
      {tool.render({ input })}
      <Text>{() => `title:${handle()?.items()[0]?.title}`}</Text>
      <Text>{() => `preview:${handle()?.preview?.('a')?.text}`}</Text>
      <Text>{() => `waiting:${waiting()}`}</Text>
    </View>
  );
}

mount(Fixture);
