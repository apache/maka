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

import { cleanup, keymap, mount, signal, Text, View } from 'nsh';
import type { DeploymentRef, ManagedInstance } from '../../../../../packages/plugin-sdk/src/index';
import type { SettingsPageNavigation } from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import library from '../../../../../plugins/application/quick-library/package';
import notes from '../../../../../plugins/application/quick-notes/package';
import { createQuickTools, QuickToolsSettings, type QuickTools } from '../../app/QuickTools';

/** Settings › Quick tools over the shipped manifests, which decide who gets a row. */
function Fixture() {
  const shipped = { 'quick-library-ui': library, 'quick-notes-ui': notes };
  const disabled = signal<ReadonlySet<string>>(new Set());
  let revision = 1;
  const source = (): DeploymentRef => ({
    stateDomain: 'fixture',
    deployment: 'quick-tool-rows',
    revision,
  });
  const instances = Object.entries(shipped).map(([path, definition]) => ({
    instance: [path],
    path: [path],
    package: { id: definition.id, revision: `sha256-${path}` },
    presentation: { displayName: definition.displayName, description: '' },
    usePackage: 'ui' as const,
    structural: false,
    parentDisabled: false,
    desktopCapabilities: [],
    contributions: definition.application!.ui!.contributions as ManagedInstance['contributions'],
  }));
  const active = () =>
    instances
      .filter((instance) => !disabled().has(instance.path[0]!))
      .flatMap((instance) =>
        Object.entries(instance.contributions ?? {}).map(
          ([id, declaration]) =>
            ({
              key: `${instance.path[0]}/${id}`,
              id,
              declaration,
              instance,
            }) as unknown as UiContributionRef,
        ),
      );
  const runtime = {
    contributions: active,
    settings: () => active().filter((item) => item.declaration.kind === 'settings'),
    render: (item: UiContributionRef) => <Text>{`page:${item.id}`}</Text>,
  } as unknown as QuickTools['runtime'];
  const base = createQuickTools(runtime, {
    instances: async () => ({
      source: source(),
      instances: instances.map((instance) => ({
        ...instance,
        disabled: disabled().has(instance.path[0]!),
      })),
    }),
    setEnabled: async (input) => {
      const next = new Set(disabled());
      for (const target of [input.instance, ...(input.related ?? [])])
        if (input.enabled) next.delete(target[0]!);
        else next.add(target[0]!);
      disabled.set(next);
      revision += 1;
      return { status: 'committed', value: source() };
    },
  });
  const quick: QuickTools = { ...base, enabled: () => true };
  let page: SettingsPageNavigation;
  cleanup(keymap.bind('escape', () => void page.back(), { when: 'always' }));
  return (
    <View style={{ flex: 1 }}>
      <QuickToolsSettings
        quick={quick}
        input={{
          settings: {
            attach(value) {
              page = value;
              return () => {};
            },
          },
        }}
      />
      <Text>{() => `disabled:${[...disabled()].join(',')}`}</Text>
    </View>
  );
}

mount(() => <Fixture />);
