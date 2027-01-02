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

import { host as fixture, mount, signal, Text, View } from 'nsh';
import { appearance } from '../../app/appearance';
import { BakaPanel } from '../../app/BakaPanel';
import { createBakaPanel, type BakaWorkbench } from '../../app/bakaWorkbench';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { ResourcePane } from '../../app/stage/ResourcePane';
import { createResources } from '../../app/stage/resources';
import { C } from '../../app/ui';

const sessionId = 'baka-session';

function Fixture() {
  installWorkbenchLocaleCatalog();
  const sessions = signal([sessionId]);
  const blocked = signal(false);
  const docked = signal(true);

  const host = {
    openBrowser: async () => {},
    openLink: async () => null,
    readFile: async () => ({
      readFile: async () => ({
        kind: 'text' as const,
        rows: {
          length: 1,
          slice: () => ['content'],
          metadata: () => ({ kind: 'text', version: 'v1', digest: 'd1', bytes: 7 }),
        },
        version: 'v1',
        digest: 'd1',
        bytes: 7,
      }),
      close: async () => {},
    }),
    session: (id: string) => ({
      sessionId: id,
      query: async () => ({ items: [] }),
      mutate: async () => ({}),
      subscribe: () => () => {},
    }),
    pathLabel: (path: { bytesBase64?: string }) =>
      path.bytesBase64 ? Buffer.from(path.bytesBase64, 'base64').toString('utf8') : String(path),
  } as unknown as Host;

  const resources = createResources(host, {
    sessions,
    blocked,
    directory: () => '/work/maka',
    report: () => {},
  });

  const panel = createBakaPanel(
    () => ({
      stageShown: resources.shown,
      hide: () => resources.close({ sessionId, instance: resources.instance() }),
      setFullscreen: resources.setFullscreen,
    }),
    docked,
  );
  panel.select('stage');

  const work = {
    panel,
    items: () => [],
    canNewTask: () => true,
    newTask: () => {},
  } as unknown as BakaWorkbench;

  fixture.on('open-file', (title: string) => {
    panel.select('stage');
    resources.openFile({
      sessionId,
      path: { bytesBase64: Buffer.from(title, 'utf8').toString('base64') },
      parent: null,
      title,
    });
  });

  fixture.on('set-docked', (value: boolean) => {
    docked.set(value);
  });

  fixture.on('set-blocked', (value: boolean) => {
    blocked.set(value);
  });

  fixture.on('set-fullscreen', (value: boolean) => {
    resources.setFullscreen(value);
  });

  fixture.on('open-empty-stage', () => {
    panel.select('stage');
    resources.openLaunchpad({ sessionId });
    resources.closeSection({ sessionId, section: 'launchpad' });
  });

  fixture.on(
    'set-appearance',
    (payload: { look: 'default' | 'brutalist'; theme: 'dark' | 'light' }) => {
      appearance.chooseTheme(payload.theme);
      appearance.choosePreset(payload.look);
    },
  );

  return (
    <HostProvider value={host}>
      <View
        style={{
          width: '100%',
          height: '100%',
          backgroundColor: C.panel,
        }}
      >
        <BakaPanel
          work={work}
          docked={docked()}
          fullscreen={resources.fullscreen()}
          newDiscovery={false}
          discovery={(header) => (
            <>
              {header(null)}
              <Text>Discovery</Text>
            </>
          )}
          details={() => <Text>Details</Text>}
        >
          <Each of={resources.scope() ? [resources.scope()!] : []} key={(scope) => scope}>
            {() => (
              <ResourcePane
                resources={resources}
                compact={true}
                hidden={panel.page() !== 'stage'}
                docked={docked()}
              />
            )}
          </Each>
        </BakaPanel>
      </View>
    </HostProvider>
  );
}

mount(() => <Fixture />);
