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
import { registerHooks } from 'node:module';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
const native = {
  nsh: `export const signal = initial => { let value = initial; const read = () => value; read.set = next => { value = next; }; return read; }; export const computed = fn => fn; export const cleanup = () => {}; export const batch = fn => fn(); export const effect = fn => fn(); export const untracked = fn => fn();`,
  locale: `export const tr = (key, values) => values ? key.replace(/\\{(\\w+)\\}/g, (_, name) => values[name]) : key; export const currentLocale = () => 'en'; export const applyLanguagePreference = () => {}; export const localizedPresentation = (presentation) => presentation;`,
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    let key = specifier;
    if (context.parentURL?.startsWith(appRoot.href) && specifier === './locale') key = 'locale';
    if (key in native)
      return { url: `data:text/javascript,${encodeURIComponent(native[key])}`, shortCircuit: true };
    if (
      specifier.endsWith('.js') &&
      (specifier.includes('/packages/plugin-sdk/src/') ||
        context.parentURL?.includes('/packages/plugin-sdk/src/'))
    )
      return next(`${specifier.slice(0, -3)}.ts`, context);
    if (
      context.parentURL?.startsWith(appRoot.href) &&
      specifier.startsWith('.') &&
      !/\.\w+$/.test(specifier)
    )
      return next(`${specifier}.ts`, context);
    return next(specifier, context);
  },
});
const { createSettingsOperations } = await import(new URL('settingsOperations.ts', appRoot));
const { createGeneralSettings } = await import(new URL('generalSettingsState.ts', appRoot));
const { createMcpSettings } = await import(new URL('mcpSettingsState.ts', appRoot));
const { createPluginSettings } = await import(new URL('pluginSettingsState.ts', appRoot));
const { createNetworkSettings } = await import(new URL('networkSettingsState.ts', appRoot));
const { createWebSearchSettings } = await import(new URL('webSearchSettingsState.ts', appRoot));
const { createRoleSettings } = await import(new URL('roleSettingsState.ts', appRoot));
hooks.deregister();

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));
const operationsFor = (host) => {
  const operations = createSettingsOperations({ pendingSettings: async () => [], ...host });
  operations.pendingKnown.set(true);
  return operations;
};
const exits = () => {
  const ran = [];
  return { ran, to: (name) => () => ran.push(name) };
};

async function general({ instructions = 'Be brief.' } = {}) {
  const host = {
    async query(_, method) {
      if (method === 'assistantPreferences')
        return {
          revision: 1,
          language: 'auto',
          displayName: 'Ada',
          workspaceInstructions: true,
          incognitoActive: false,
          compactionPrompt: 'Summarize the work.',
          defaultCompactionPrompt: 'Summarize the work.',
          shell: { preference: 'auto', executable: '', titles: true },
          predictions: {
            enabled: true,
            ordinarySessionsOnly: false,
            liveSamplePercent: 100,
            catchUpSamplePercent: 50,
            prompt: null,
          },
          defaultPredictionPrompt: 'Predict the next message.',
        };
      if (method === 'globalInstructions')
        return {
          kind: 'available',
          source: 'user',
          revision: instructions === null ? null : 'r1',
          path: '/home/.maka/AGENTS.md',
          exists: instructions !== null,
          content: instructions ?? '',
        };
      throw new Error(`unexpected query ${method}`);
    },
  };
  const owner = createGeneralSettings(host, operationsFor(host), () => true);
  owner.activate();
  await settled();
  return owner;
}

test('general settings ask before leaving an edited preference and keep or drop the draft', async () => {
  const owner = await general();
  const exit = exits();
  owner.open({ request: owner.action(), kind: 'compaction' });
  owner.leave(exit.to('clean'));
  assert.deepEqual(exit.ran, ['clean']);
  assert.equal(owner.discarding.asking(), false);

  owner.editPrompt(owner.action(), 'Keep the decisions.');
  assert.equal(owner.back(), false);
  assert.equal(owner.discarding.asking(), true);
  owner.discarding.keep();
  assert.equal(owner.editor().prompt, 'Keep the decisions.');

  owner.leave(exit.to('kept'));
  owner.discarding.keep();
  owner.leave(exit.to('discarded'));
  assert.deepEqual(exit.ran, ['clean']);
  owner.discarding.discard();
  assert.deepEqual(exit.ran, ['clean', 'discarded']);
  assert.equal(owner.editor(), null);
});

test('general settings Back with the prompt open keeps editing, and Cancel drops the draft without asking', async () => {
  const owner = await general();
  owner.open({ request: owner.action(), kind: 'personalization' });
  owner.editName(owner.action(), 'Grace');
  owner.back();
  assert.equal(owner.back(), false);
  assert.equal(owner.discarding.asking(), false);
  assert.equal(owner.editor().displayName, 'Grace');
  owner.cancel(owner.action());
  assert.equal(owner.editor(), null);
  assert.equal(owner.discarding.asking(), false);
});

test('an untouched missing AGENTS.md can be saved but leaving it does not ask', async () => {
  const owner = await general({ instructions: null });
  const exit = exits();
  owner.openGlobal(owner.action());
  await settled();
  assert.equal(owner.dirty(), true);
  owner.leave(exit.to('untouched'));
  assert.deepEqual(exit.ran, ['untouched']);

  owner.editGlobal(owner.action(), 'Prefer small changes.');
  owner.leave(exit.to('edited'));
  assert.deepEqual(exit.ran, ['untouched']);
  assert.equal(owner.discarding.asking(), true);
});

async function mcp() {
  const location = { location: 'user:agents', revision: 'r1', path: '/home/.agents/mcp.json' };
  const host = {
    async query() {
      return {
        locations: [
          {
            ...location,
            servers: [{ name: 'docs', configuration: { url: 'https://example.invalid/mcp' } }],
          },
        ],
      };
    },
  };
  const owner = createMcpSettings(host, operationsFor(host), {
    workspace: () => null,
    busy: () => false,
  });
  owner.activate();
  owner.refresh();
  await settled();
  return owner;
}

test('MCP server editor asks before leaving typed changes, not after opening options', async () => {
  const owner = await mcp();
  const exit = exits();
  owner.open(owner.rows()[0]);
  owner.change('advanced', true);
  owner.leave(exit.to('clean'));
  assert.deepEqual(exit.ran, ['clean']);

  owner.change('url', 'https://example.invalid/updated');
  assert.equal(owner.back(), false);
  owner.discarding.keep();
  assert.equal(owner.editor().url, 'https://example.invalid/updated');
  owner.leave(exit.to('kept'));
  owner.discarding.keep();
  owner.leave(exit.to('discarded'));
  owner.discarding.discard();
  assert.deepEqual(exit.ran, ['clean', 'discarded']);
  assert.equal(owner.editor(), null);
});

test('MCP Cancel drops a new server draft without asking', async () => {
  const owner = await mcp();
  owner.open(null);
  owner.change('name', 'local-docs');
  owner.cancel();
  assert.equal(owner.editor(), null);
  assert.equal(owner.discarding.asking(), false);
});

function plugins() {
  const source = { kind: 'profile', revision: 3 };
  const instance = { id: 'greeter' };
  const field = (key, value) => ({
    key,
    label: key,
    description: '',
    kind: 'text',
    present: value !== undefined,
    required: false,
    nullable: false,
    editable: true,
    options: [],
    ...(value === undefined ? {} : { value }),
  });
  const plugin = {
    instance,
    path: ['greeter'],
    package: { id: 'example.greeter', revision: '1' },
    structural: false,
    disabled: false,
    parentDisabled: false,
  };
  const host = {};
  const owner = createPluginSettings(
    host,
    operationsFor(host),
    () => true,
    {},
    { services: { management: [{}] }, operations: { pending: async () => [] } },
    {
      inventory: { source, instances: [plugin] },
      selected: plugin,
      fields: {
        source,
        instance,
        path: [],
        next: null,
        fields: [field('greeting', { kind: 'text', text: 'Hello' }), field('signature')],
      },
      editor: null,
      query: '',
      interfaceQuery: '',
    },
  );
  owner.activate();
  return owner;
}

test('marketplace recognizes an installed package under a custom instance name', () => {
  const owner = plugins();
  const instance = owner.communityInstance('acme/maka-plugin-greeter', 'example.greeter');
  assert.deepEqual(instance?.path, ['greeter']);
  assert.equal(owner.communityInstance('acme/maka-plugin-greeter', 'example.other'), undefined);
});

test('a plugin setting asks before leaving a changed value, not the value it opened with', () => {
  const owner = plugins();
  const exit = exits();
  owner.edit({ request: owner.action(), key: 'signature' });
  owner.leave(exit.to('unset'));
  owner.back();
  owner.edit({ request: owner.action(), key: 'greeting' });
  owner.leave(exit.to('clean'));
  assert.deepEqual(exit.ran, ['unset', 'clean']);

  owner.change({ request: owner.action(), value: { kind: 'text', text: 'Hi' } });
  assert.equal(owner.back(), false);
  owner.discarding.keep();
  assert.deepEqual(owner.editor().value, { kind: 'text', text: 'Hi' });
  owner.leave(exit.to('kept'));
  owner.discarding.keep();
  owner.leave(exit.to('discarded'));
  owner.discarding.discard();
  assert.deepEqual(exit.ran, ['unset', 'clean', 'discarded']);
  assert.equal(owner.editor(), null);
});

test('plugin Cancel drops a changed value without asking', () => {
  const owner = plugins();
  owner.edit({ request: owner.action(), key: 'greeting' });
  owner.change({ request: owner.action(), value: { kind: 'text', text: 'Hi' } });
  owner.cancel();
  assert.equal(owner.editor(), null);
  assert.equal(owner.discarding.asking(), false);
});

async function network() {
  const host = {
    async query() {
      return {
        revision: 1,
        proxy: {
          enabled: false,
          protocol: 'http',
          host: '',
          port: 0,
          username: '',
          authEnabled: false,
          bypassList: [],
          autoBypassDomains: [],
        },
        credential: { configured: false },
      };
    },
  };
  const owner = createNetworkSettings(host, operationsFor(host), () => true);
  owner.activate();
  await settled();
  return owner;
}

test('network settings ask before leaving an unsaved proxy and Escape keeps editing', async () => {
  const owner = await network();
  const exit = exits();
  owner.leave(exit.to('clean'));
  assert.deepEqual(exit.ran, ['clean']);

  owner.edit('host', 'proxy.example.invalid');
  owner.leave(exit.to('kept'));
  assert.equal(owner.discarding.asking(), true);
  assert.equal(owner.back(), false);
  assert.equal(owner.discarding.asking(), false);
  assert.equal(owner.draft().proxy.host, 'proxy.example.invalid');
  owner.leave(exit.to('discarded'));
  owner.leave(exit.to('later section'));
  owner.discarding.discard();
  owner.discarding.discard();
  assert.deepEqual(exit.ran, ['clean', 'discarded']);
  assert.equal(owner.dirty(), false);
});

test('the network Discard button reloads without asking', async () => {
  const owner = await network();
  owner.edit('host', 'proxy.example.invalid');
  owner.reload(owner.action());
  await settled();
  assert.equal(owner.dirty(), false);
  assert.equal(owner.discarding.asking(), false);
});

test('discarding web search changes in place restores the saved endpoint and leaves credentials alone', async () => {
  const saved = {
    revision: 7,
    settings: {
      enabled: false,
      source: 'custom',
      backend: {
        kind: 'custom',
        endpoint: {
          url: 'https://search.example.invalid/v1',
          method: 'post',
          query: { name: 'q', location: 'body' },
          urlParameters: { mode: 'news' },
          body: { limit: 7 },
          results: { list: '/items', url: '/url' },
        },
      },
    },
    credential: { configured: true, revision: 3 },
    presets: [],
  };
  const writes = [];
  const host = {
    hasService: async () => true,
    query: async () => structuredClone(saved),
    settingsMutation: (...args) => writes.push(args),
  };
  const operations = operationsFor(host);
  const owner = createWebSearchSettings(host, operations, () => true);
  await owner.load();
  const parameters = owner.parameters();
  owner.secret.set('unsaved fixture value');
  owner.edit('enabled', true);
  owner.edit('source', 'model');
  owner.edit('backend', {
    kind: 'custom',
    endpoint: { ...saved.settings.backend.endpoint, url: 'https://draft.example.invalid/' },
  });
  owner.parameters.set({ url: '{', body: '[' });
  assert.equal(owner.dirty(), true);
  await owner.save();
  assert.match(operations.error(), /valid JSON object/);
  // A page action arriving behind the leave dialog must not consume its draft or exit.
  const exit = exits();
  owner.leave(exit.to('another section'));
  await owner.discard();
  assert.equal(owner.dirty(), true);
  assert.equal(owner.discarding.asking(), true);
  owner.discarding.keep();
  await owner.discard();
  assert.deepEqual(owner.draft(), saved.settings);
  assert.deepEqual(owner.parameters(), parameters);
  assert.equal(owner.secret(), '');
  assert.equal(owner.dirty(), false);
  assert.equal(owner.discarding.asking(), false);
  assert.deepEqual(owner.snapshot().credential, saved.credential);
  assert.equal(operations.error(), '');
  assert.deepEqual(writes, []);
  assert.deepEqual(exit.ran, []);
});

test('web search discard reads the current saved revision after another client updates it', async () => {
  const saved = {
    revision: 1,
    settings: { enabled: true, source: 'model' },
    credential: { configured: false },
    presets: [],
  };
  const host = { hasService: async () => true, query: async () => structuredClone(saved) };
  const owner = createWebSearchSettings(host, operationsFor(host), () => true);
  await owner.load();
  owner.edit('enabled', false);
  saved.revision = 2;
  saved.settings.source = 'custom';
  await owner.discard();
  assert.equal(owner.snapshot().revision, 2);
  assert.deepEqual(owner.draft(), { ...saved.settings, backend: { kind: 'tavily' } });
  assert.equal(owner.dirty(), false);
});

test('opening and cancelling role delete confirmation clears stale and failed errors', async () => {
  const { owner, operations, fail } = await roles();
  operations.error.set('Previous save failed.');
  owner.confirmDelete(owner.editor().original);
  assert.equal(operations.error(), '');
  fail({ kind: 'conflict', actualDigest: 'digest-2' });
  await owner.remove();
  assert.match(operations.error(), /changed on disk/);
  assert.ok(owner.deleting());
  owner.cancelDelete();
  assert.equal(owner.deleting(), null);
  assert.equal(operations.error(), '');
});

async function roles() {
  let saved = {
    summary: {
      slug: 'reviewer',
      location: 'user:maka',
      scope: 'user',
      path: '/home/.maka/agents/reviewer.md',
      name: 'Reviewer',
      description: 'Review code',
      enabled: true,
      backend: {
        kind: 'model',
        connection: 'one',
        modelId: 'model',
        thinkingLevel: 'high',
      },
      backendDisplay: {
        label: 'Model',
        sourceName: 'One',
        thinkingLevel: 'high',
        backend: {
          kind: 'model',
          connectionId: 'one',
          modelId: 'model',
          thinkingLevel: 'high',
        },
      },
      permissions: 'read_only',
      workspace: 'same',
      skills: ['deep-code-review'],
      availability: { kind: 'available' },
      overridden: false,
    },
    instruction: 'Original',
    digest: 'digest-1',
  };
  let revision = 1;
  const writes = [];
  let outcome = null;
  const host = {
    async query(endpoint, method) {
      if (endpoint === 'skills' && method === 'list') {
        return {
          kind: 'page',
          writable: true,
          targets: [],
          preferencesWritable: true,
          preferenceRevision: 1,
          revision: 'skills-1',
          entries: [],
          after: null,
          diagnostics: [],
        };
      }
      if (method === 'roles') {
        return {
          revision,
          roles: [structuredClone(saved.summary)],
          writableLocations: ['user:maka'],
        };
      }
      if (method === 'role') return structuredClone(saved);
      if (method === 'model') return { kind: 'unavailable', message: 'Disconnected' };
      if (method === 'models')
        return { kind: 'ready', revision: 'catalog', next: null, choices: [] };
      throw Error(method);
    },
    async settingsMutation(endpoint, method, input) {
      writes.push({ endpoint, method, input });
      let result = outcome;
      if (!result) {
        if (input.expectedDigest && input.expectedDigest !== saved.digest) {
          result = { kind: 'conflict', actualDigest: saved.digest };
        } else if (method === 'deleteRole') {
          result = { kind: 'deleted', slug: saved.summary.slug, location: saved.summary.location };
        } else {
          revision += 1;
          saved = {
            summary: {
              ...saved.summary,
              name: input.name,
              description: input.description,
              enabled: input.enabled,
              backend: input.backend ?? null,
              permissions: input.permissions,
              workspace: input.workspaceMode,
              skills: input.skills ?? [],
            },
            instruction: input.instruction,
            digest: 'digest-' + revision,
          };
          result = { kind: 'saved', role: structuredClone(saved) };
        }
      }
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: result } },
          },
        },
      };
    },
  };
  const operations = operationsFor(host);
  const owner = createRoleSettings(host, operations);
  await owner.open({ slug: 'reviewer', location: 'user:maka' });
  return {
    owner,
    operations,
    writes,
    host,
    remote: (patch) => {
      revision += 1;
      saved = {
        ...saved,
        summary: { ...saved.summary, ...patch },
        digest: 'digest-' + revision,
      };
    },
    fail: (value) => {
      outcome = value;
    },
  };
}

test('role editor preserves long Markdown and empty instructions', async () => {
  const { owner, writes } = await roles();
  const instruction = '# Role\n\n' + 'Keep full instructions.\n'.repeat(5000);
  owner.change('instruction', instruction);
  await owner.save();
  assert.equal(writes[0].method, 'saveRole');
  assert.equal(writes[0].input.expectedDigest, 'digest-1');
  assert.equal(writes[0].input.instruction, instruction);
  await owner.open({ slug: 'reviewer', location: 'user:maka' });
  owner.change('instruction', '');
  await owner.save();
  assert.equal(writes[1].input.expectedDigest, 'digest-2');
  assert.equal(writes[1].input.instruction, '');
});

test('concurrent external file edits preserve role draft until explicit reload or discard', async () => {
  const { owner, operations, remote, writes } = await roles();
  owner.change('description', 'Local draft');
  remote({ name: 'Renamed externally' });
  await owner.save();
  assert.match(operations.error(), /changed on disk/);
  assert.equal(owner.editor().values.description, 'Local draft');
  assert.equal(owner.editor().original.digest, 'digest-1');
  assert.equal(owner.editor().conflictDigest, 'digest-2');
  assert.equal(writes.length, 1);
  await owner.reloadCurrent();
  assert.equal(owner.editor().values.name, 'Renamed externally');
  assert.equal(owner.editor().conflictDigest, null);
});

test('role with offline backend can be disabled and switching models resets thinking level', async () => {
  const { owner, writes } = await roles();
  owner.change('enabled', false);
  await owner.save();
  assert.equal(writes[0].input.enabled, false);
  await owner.open({ slug: 'reviewer', location: 'user:maka' });
  owner.chooseModel({
    selection: { kind: 'model', connectionId: 'two', modelId: 'new' },
    thinkingLevels: [],
    sourceName: 'Two',
    label: 'New',
  });
  await owner.save();
  assert.deepEqual(writes[1].input.backend, {
    kind: 'model',
    connection: 'two',
    modelId: 'new',
  });
});

test('role draft survives UI reload and conflict recovery preserves unsaved changes', async () => {
  const { owner, operations, host, writes } = await roles();
  owner.change('instruction', 'Unsaved');
  const restored = createRoleSettings(host, operations, undefined, owner.snapshot());
  await assert.rejects(
    restored.recovered({ kind: 'conflict', actualDigest: 'digest-2' }),
    /changed on disk/,
  );
  assert.equal(restored.editor().values.instruction, 'Unsaved');
  restored.back();
  assert.equal(restored.discarding.asking(), true);
  assert.equal(writes.length, 0);
  await restored.recovered({
    kind: 'saved',
    role: { summary: { slug: 'reviewer' }, instruction: '', digest: 'digest-3' },
  });
  assert.equal(restored.editor(), null);
});

test('pending role mutation blocks repeat save and recovery dispatches its original receipt', async () => {
  const { owner, operations, writes } = await roles();
  owner.change('name', 'Draft');
  operations.pending.set([{ id: 'pending' }]);
  await owner.save();
  assert.equal(writes.length, 0);
  const operation = { id: 'original', endpoint: 'agent', method: 'saveRole' };
  const recovered = [];
  const recovery = createSettingsOperations({
    pendingSettings: async () => [operation],
    recoverSetting: async (id) => {
      recovered.push(id);
      return {
        receipt: {
          kind: 'recorded',
          outcome: {
            kind: 'returned',
            result: { kind: 'success', value: { kind: 'conflict', actualDigest: 'digest-2' } },
          },
        },
      };
    },
  });
  await recovery.recover((original, value) => {
    assert.equal(original.id, 'original');
    return owner.recovered(value);
  });
  assert.deepEqual(recovered, ['original']);
  assert.equal(owner.editor().values.name, 'Draft');
  assert.match(recovery.error(), /changed on disk/);
});

test('cancel and discard restore the role list after UI reload', async () => {
  for (const action of ['cancel', 'discard']) {
    const { owner, operations, host } = await roles();
    owner.change('instruction', 'Restored draft');
    const restored = createRoleSettings(host, operations, undefined, owner.snapshot());
    restored.activate();
    await settled();
    if (action === 'cancel') restored.cancel();
    else {
      restored.back();
      restored.discarding.discard();
    }
    await settled();
    assert.equal(restored.editor(), null);
    assert.equal(restored.rows()?.[0].slug, 'reviewer');
  }
});

test('obsolete model search failures do not overwrite current settings errors', async () => {
  const { owner, host, operations } = await roles();
  const pending = [];
  const query = host.query;
  host.query = (_, method, input) =>
    ['models', 'model'].includes(method)
      ? new Promise((resolve, reject) => pending.push({ resolve, reject }))
      : query(_, method, input);
  owner.searchModels('old');
  owner.searchModels('new');
  pending[1].resolve({ kind: 'ready', revision: 'new', next: null, choices: [] });
  await settled();
  pending[0].reject(new Error('obsolete'));
  await settled();
  assert.equal(operations.error(), '');
  owner.deactivate();
  owner.searchModels('current');
  pending.at(-1).reject(new Error('current failure'));
  await settled();
  assert.notEqual(operations.error(), '');
});

test('role skill picker loads scoped skills, hides shadowed duplicates, supports custom names, and flags out-of-scope skills', async () => {
  const skillQueries = [];
  const projectSkill = {
    bundled: false,
    location: 'project:maka',
    path: '/repo/.maka/skills/repo-lint/SKILL.md',
    installation: null,
    preference: { enabled: true, pinned: false },
    reference: 'project:1:maka:repo-lint',
    source: 'project',
    name: 'repo-lint',
    description: 'Check repo rules',
    valid: true,
    shadowedBy: null,
    issues: [],
  };
  const userSkill = {
    bundled: false,
    location: 'user:agents',
    path: '/home/.agents/skills/deep-code-review/SKILL.md',
    installation: null,
    preference: { enabled: false, pinned: false },
    reference: 'user:agents:deep-code-review',
    source: 'user',
    name: 'deep-code-review',
    description: 'Deep review',
    valid: true,
    shadowedBy: null,
    issues: [],
  };
  const bundledSkill = {
    bundled: true,
    location: null,
    path: 'bundled/maka-theme/SKILL.md',
    installation: null,
    preference: { enabled: true, pinned: false },
    reference: 'bundled:maka-theme',
    source: 'bundled',
    name: 'maka-theme',
    description: 'Make a theme',
    valid: true,
    shadowedBy: null,
    issues: [],
  };
  const shadowedDuplicate = {
    ...userSkill,
    bundled: true,
    location: null,
    reference: 'bundled:deep-code-review',
    shadowedBy: 'user:agents:deep-code-review',
  };
  const writes = [];
  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'skills' && method === 'list') {
        skillQueries.push(input.workspace);
        const entries = input.workspace
          ? [bundledSkill, userSkill, projectSkill, shadowedDuplicate]
          : [bundledSkill, userSkill, shadowedDuplicate];
        return {
          kind: 'page',
          writable: true,
          targets: [],
          preferencesWritable: true,
          preferenceRevision: 1,
          revision: 'skills-1',
          entries,
          after: null,
          diagnostics: [],
        };
      }
      if (method === 'roles') {
        return { revision: 1, roles: [], writableLocations: ['project:maka', 'user:maka'] };
      }
      if (method === 'models') {
        return { kind: 'ready', revision: 'catalog', next: null, choices: [] };
      }
      throw Error(endpoint + ':' + method);
    },
    async settingsMutation(endpoint, method, input) {
      writes.push({ endpoint, method, input });
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'saved',
                  role: {
                    summary: {
                      slug: input.slug,
                      location: input.location,
                      scope: input.location.startsWith('project:') ? 'project' : 'user',
                      path: '/tmp/role.md',
                      name: input.name,
                      description: input.description,
                      enabled: input.enabled,
                      backend: null,
                      backendDisplay: null,
                      permissions: input.permissions,
                      workspace: input.workspaceMode,
                      skills: input.skills,
                      availability: { kind: 'available' },
                      overridden: false,
                    },
                    instruction: input.instruction,
                    digest: 'd1',
                  },
                },
              },
            },
          },
        },
      };
    },
  };
  const box = (initial) => {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    return read;
  };
  const projectWorkspace = { path: '/repo', projectId: 'proj-1' };
  const scope = { workspace: box(projectWorkspace) };
  const operations = operationsFor(host);
  const owner = createRoleSettings(host, operations, scope);
  owner.activate();
  await settled();
  await owner.open(null);
  await settled();
  // skills.list expects AgentWorkspace (no WorkspaceSelection.kind discriminator).
  assert.deepEqual(skillQueries, [projectWorkspace]);
  assert.equal('kind' in skillQueries[0], false);
  assert.deepEqual(
    owner.availableSkills().map((entry) => entry.name),
    ['repo-lint', 'deep-code-review', 'maka-theme'],
  );

  // Full reference search matches the installed skill row instead of dead-ending.
  owner.skillQuery.set('project:1:maka:repo-lint');
  assert.deepEqual(
    owner.availableSkills().map((entry) => entry.name),
    ['repo-lint'],
  );
  assert.equal(owner.canAddCustomSkill(), null);
  owner.skillQuery.set('');

  owner.toggleSkill(projectSkill);
  owner.toggleSkill(userSkill);
  owner.skillQuery.set('team-playbook');
  assert.equal(owner.canAddCustomSkill(), 'team-playbook');
  owner.submitSkillQuery();
  assert.equal(owner.skillQuery(), '');
  assert.deepEqual(owner.editor().values.skills, [
    'repo-lint',
    'deep-code-review',
    'team-playbook',
  ]);
  assert.equal(owner.skillStatus('repo-lint'), 'active');
  assert.equal(owner.skillStatus('deep-code-review'), 'disabled');
  assert.equal(owner.skillStatus('team-playbook'), 'missing');

  // Switching to personal scope reloads with workspace=null and flags the project skill unavailable without dropping it.
  owner.change('location', 'user:maka');
  await settled();
  assert.deepEqual(skillQueries, [projectWorkspace, null]);
  assert.deepEqual(
    owner.availableSkills().map((entry) => entry.name),
    ['deep-code-review', 'maka-theme'],
  );
  assert.equal(owner.skillStatus('repo-lint'), 'missing');
  owner.removeSkill('repo-lint');
  owner.change('name', 'Reviewer');
  await owner.save();
  assert.deepEqual(writes[0].input.workspace, {
    kind: 'project',
    projectId: 'proj-1',
    path: '/repo',
  });
  assert.deepEqual(writes[0].input.skills, ['deep-code-review', 'team-playbook']);
});

test('pending or failed skill catalog loads do not block role saving and scope switches clear stale rows', async () => {
  const { operations, host, writes } = await roles();
  const pendingSkills = [];
  const baseQuery = host.query;
  host.query = (endpoint, method, input) => {
    if (endpoint === 'skills' && method === 'list') {
      return new Promise((resolve, reject) => pendingSkills.push({ input, resolve, reject }));
    }
    if (endpoint === 'agent' && method === 'roles') {
      return Promise.resolve({
        revision: 1,
        roles: [],
        writableLocations: ['project:maka', 'user:maka'],
      });
    }
    return baseQuery(endpoint, method, input);
  };
  const projectWs = { path: '/repo', projectId: 'proj-1' };
  const scope = { workspace: () => projectWs };
  const owner = createRoleSettings(host, operations, scope);
  owner.activate();
  await settled();

  await owner.open({ slug: 'reviewer', location: 'user:maka' });
  // Editor is immediately interactive and saveable while skills.list is still in flight.
  assert.equal(owner.loading(), false);
  assert.equal(owner.skillsLoading(), true);
  assert.equal(owner.skillStatus('deep-code-review'), null);
  owner.change('description', 'Edited while skills load');
  await owner.save();
  assert.equal(writes[0].input.description, 'Edited while skills load');
  assert.deepEqual(writes[0].input.skills, ['deep-code-review']);

  // Open a new project role, populate project catalog, then switch to personal while personal query is pending.
  await owner.open(null);
  assert.equal(owner.editor().values.location, 'project:maka');
  assert.deepEqual(pendingSkills.at(-1).input.workspace, projectWs);
  pendingSkills.at(-1).resolve({
    kind: 'page',
    writable: true,
    targets: [],
    preferencesWritable: true,
    preferenceRevision: 1,
    revision: 's1',
    entries: [
      {
        bundled: false,
        location: 'project:maka',
        path: '/repo/.maka/skills/project-only/SKILL.md',
        installation: null,
        preference: { enabled: true, pinned: false },
        reference: 'project:1:maka:project-only',
        source: 'project',
        name: 'project-only',
        description: 'Only in project',
        valid: true,
        shadowedBy: null,
        issues: [],
      },
    ],
    after: null,
    diagnostics: [],
  });
  await settled();
  assert.deepEqual(
    owner.availableSkills().map((entry) => entry.name),
    ['project-only'],
  );

  // Switching to personal scope immediately clears stale project-only rows before the personal query settles.
  owner.change('location', 'user:maka');
  assert.equal(pendingSkills.at(-1).input.workspace, null);
  assert.deepEqual(owner.availableSkills(), []);
  assert.equal(owner.skillsLoading(), true);

  // Rejecting skills.list keeps operations.error clear and does not mark existing skills missing.
  owner.addCustomSkill('existing-skill');
  pendingSkills.at(-1).reject(new Error('skills offline'));
  await settled();
  assert.equal(operations.error(), '');
  assert.notEqual(owner.skillsError(), '');
  assert.equal(owner.skillsLoaded(), false);
  assert.equal(owner.skillStatus('existing-skill'), null);
});

test('role snapshot restore migrates legacy skillsText drafts and preserves project workspace across reload', async () => {
  const skillQueries = [];
  const projectWorkspace = { path: '/repo', projectId: 'proj-1' };
  const writes = [];
  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'skills' && method === 'list') {
        skillQueries.push(input.workspace);
        return {
          kind: 'page',
          writable: true,
          targets: [],
          preferencesWritable: true,
          preferenceRevision: 1,
          revision: 's1',
          entries: [],
          after: null,
          diagnostics: [],
        };
      }
      if (method === 'roles') {
        return { revision: 1, roles: [], writableLocations: ['project:maka', 'user:maka'] };
      }
      if (method === 'models') {
        return { kind: 'ready', revision: 'm1', next: null, choices: [] };
      }
      throw Error(endpoint + ':' + method);
    },
    async settingsMutation(endpoint, method, input) {
      writes.push({ endpoint, method, input });
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'saved',
                  role: {
                    summary: {
                      slug: input.slug,
                      location: input.location,
                      scope: 'project',
                      path: '/repo/.maka/agents/reviewer.md',
                      name: input.name,
                      description: input.description,
                      enabled: input.enabled,
                      backend: null,
                      backendDisplay: null,
                      permissions: input.permissions,
                      workspace: input.workspaceMode,
                      skills: input.skills,
                      availability: { kind: 'available' },
                      overridden: false,
                    },
                    instruction: input.instruction,
                    digest: 'd2',
                  },
                },
              },
            },
          },
        },
      };
    },
  };

  // 1) Legacy snapshot carrying skillsText instead of skills[] migrates at restore boundary.
  const legacyValues = {
    slug: 'reviewer',
    location: 'project:maka',
    name: 'Reviewer',
    description: 'Old draft',
    instruction: 'Check',
    backend: null,
    permissions: 'inherit',
    workspaceMode: 'same',
    skillsText: 'deep-code-review, simplify-audit',
    enabled: true,
  };
  let scopeVal = null;
  const freshScope = {
    workspace: Object.assign(() => scopeVal, {
      set: (next) => {
        scopeVal = next;
      },
    }),
  };
  const operations = operationsFor(host);
  const restored = createRoleSettings(host, operations, freshScope, {
    editor: {
      original: null,
      values: { ...legacyValues, description: 'Edited before reload' },
      slugTouched: true,
      conflictDigest: null,
    },
    opened: legacyValues,
    workspace: projectWorkspace,
  });
  restored.activate();
  await settled();
  assert.deepEqual(freshScope.workspace(), projectWorkspace);
  assert.deepEqual(restored.writableLocations(), ['project:maka', 'user:maka']);
  assert.deepEqual(skillQueries, [projectWorkspace]);
  assert.deepEqual(restored.editor().values.skills, ['deep-code-review', 'simplify-audit']);
  restored.addCustomSkill('extra-skill');
  assert.deepEqual(restored.editor().values.skills, [
    'deep-code-review',
    'simplify-audit',
    'extra-skill',
  ]);
  await restored.save();
  assert.deepEqual(writes[0].input.workspace, {
    kind: 'project',
    projectId: 'proj-1',
    path: '/repo',
  });
  assert.deepEqual(writes[0].input.skills, ['deep-code-review', 'simplify-audit', 'extra-skill']);
});
