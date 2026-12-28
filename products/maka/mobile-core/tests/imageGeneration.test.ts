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
import { imageGenerationMenu } from '../app/state/settings/imageGeneration.ts';
import { choiceMenuItems } from '../app/state/modelMenu.ts';

const labels = { automatic: 'Automatic', off: 'Off', unavailable: 'Unavailable' };
const choice = { connectionId: 'a', modelId: 'img/v1', connectionName: 'Lab', label: 'Image' };
const preferences = {
  imageGenerationChoices: [choice, { ...choice, connectionId: 'b', connectionName: 'Home' }],
  imageGenerationResolved: choice,
};

test('automatic shows the resolved image model without pinning it; off is always available', () => {
  const { options, selected } = imageGenerationMenu(
    { ...preferences, imageGeneration: { mode: 'auto' } },
    labels,
  );
  const items = choiceMenuItems(options, selected);
  assert.equal(items[0].label, 'Automatic · Image (Lab)');
  assert.equal(items[0].checked, true);
  assert.deepEqual(options[0].policy, { mode: 'auto' });
  const empty = imageGenerationMenu(
    { imageGenerationChoices: [], imageGeneration: { mode: 'disabled' } },
    labels,
  );
  assert.deepEqual(empty.options.find((o) => o.id === empty.selected)?.policy, {
    mode: 'disabled',
  });
  assert.equal(empty.options.length, 2);
});

test('same model on different connections routes to the exact target; stale remote targets stay unavailable', () => {
  const target = { mode: 'target', connectionId: 'b', modelId: choice.modelId } as const;
  const { options, selected } = imageGenerationMenu(
    { ...preferences, imageGeneration: target },
    labels,
  );
  const items = choiceMenuItems(options, selected);
  assert.equal(items[0].label, 'Automatic');
  assert.equal(items[2].items?.[0].checked, false);
  assert.equal(items[3].items?.[0].checked, true);
  assert.deepEqual(options.find((o) => o.id === selected)?.policy, target);
  const remote = imageGenerationMenu(
    { ...preferences, imageGeneration: { ...target, hostRootId: 'other' } },
    labels,
  );
  assert.equal(remote.options.find((o) => o.id === remote.selected)?.label, 'img/v1 · Unavailable');
});
