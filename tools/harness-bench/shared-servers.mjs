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

import { execFile, spawn } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import { mkdir, realpath, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { Readable } from 'node:stream';
import { text } from 'node:stream/consumers';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execute = promisify(execFile);
const script = fileURLToPath(import.meta.url);
export const millionTokenWindow = 1_047_576;
const json = JSON.stringify;
const loopbackHosts = ['127.0.0.1', 'localhost', '[::1]'];
const fullAccess = [{ action: '*', resource: '*', effect: 'allow' }];

function scopedBase({ scopedOrigin, runId, sessionId }) {
  const url = new URL(scopedOrigin);
  const path = '/s/' + runId + '/' + sessionId;
  if (
    !loopbackHosts.includes(url.hostname) ||
    !['http:', 'https:'].includes(url.protocol) ||
    url.href !== url.origin + '/' ||
    [runId, sessionId].some((id) => typeof id !== 'string' || !id || /[/\\?#]/.test(id)) ||
    new URL(path, url).pathname !== path
  ) {
    throw new Error('Expected a bare loopback mock origin and raw run/session IDs');
  }
  return url.origin + path;
}

async function privateFile(path, contents) {
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  await writeFile(path, contents, { mode: 0o600 });
}

function makeOpenCodeConfigure(pkg, useBareBase = false) {
  return async function configureOpenCode(dir, env, lanes) {
    const config = join(dir, 'opencode.json');
    Object.assign(env, {
      OPENCODE_CONFIG: config,
      OPENCODE_DISABLE_AUTOUPDATE: '1',
      OPENCODE_DISABLE_MODELS_FETCH: '1',
      OPENCODE_DISABLE_PROJECT_CONFIG: '1',
      OPENCODE_PASSWORD: randomBytes(24).toString('hex'),
    });
    await privateFile(
      config,
      json({
        model: lanes[0].provider + '/' + lanes[0].model,
        permissions: fullAccess,
        providers: Object.fromEntries(
          lanes.map(({ provider, base, apiKey, model }) => [
            provider,
            {
              name: provider,
              package: pkg,
              settings: { baseURL: useBareBase ? base : base + '/v1', apiKey },
              models: { [model]: { name: model, limit: { context: millionTokenWindow } } },
            },
          ]),
        ),
      }),
    );
  };
}

function makeDimConfigure(adapterName, useBareBase = false) {
  return async function configureDim(_dir, env, lanes, command, cwd) {
    const setup = async (args) => {
      const { stderr } = await execute(command, ['provider', ...args], { cwd, env });
      if (stderr) process.stderr.write(stderr);
    };
    for (const { provider, base, apiKey, model } of lanes) {
      await setup([
        'add',
        provider,
        '--adapter',
        adapterName,
        '--base-url',
        useBareBase ? base : base + '/v1',
        '--api-key',
        apiKey,
        '--model',
        model,
      ]);
    }
    await setup(['switch', lanes[0].provider, '--model', lanes[0].model]);
  };
}

function makeDshConfigure(api, useBareBase = false) {
  return async function configureDsh(dir, env, lanes) {
    env.DSH_HOME = join(dir, 'dsh');
    env.DSH_PERMISSION_MODE = 'danger-full-access';
    const providers = Object.fromEntries(
      lanes.map(({ provider, model, base, apiKey }, index) => {
        const apiKeyEnv = 'HARNESS_BENCH_DSH_KEY_' + index;
        env[apiKeyEnv] = apiKey;
        return [
          provider,
          { api, baseURL: useBareBase ? base : base + '/v1', apiKeyEnv, models: [{ id: model }] },
        ];
      }),
    );
    const { provider, model } = lanes[0];
    await privateFile(
      join(env.DSH_HOME, 'cordis.patch.yml'),
      json([
        { id: 'llm-pi-ai', config: { providers } },
        { id: 'acp', config: { provider, model } },
      ]),
    );
  };
}

function makeKimiConfigure(type) {
  return async function configureKimi(dir, env, lanes) {
    env.KIMI_CODE_HOME = join(dir, 'kimi');
    env.KIMI_CODE_NO_AUTO_UPDATE = '1';
    await privateFile(
      join(env.KIMI_CODE_HOME, 'config.toml'),
      [
        'default_model = ' + json(lanes[0].provider),
        'telemetry = false',
        ...lanes.flatMap(({ provider, model, base, apiKey }) => [
          '[providers.' + provider + ']',
          'type = ' + json(type),
          'base_url = ' + json(type === 'anthropic' ? base : base + '/v1'),
          'api_key = ' + json(apiKey),
          '[models.' + provider + ']',
          'provider = ' + json(provider),
          'model = ' + json(model),
          'max_context_size = ' + millionTokenWindow,
        ]),
        '',
      ].join('\n'),
    );
  };
}

function makeZCodeConfigure(apiType) {
  return async function configureZCode(_dir, env, lanes) {
    const home = join(env.HOME, '.zcode', 'v2');
    env.ZCODE_DATA_BASE_DIR = env.HOME;
    env.ZCODE_CREDENTIAL_SECRET_FILE = join(home, 'credential-secret');
    await privateFile(env.ZCODE_CREDENTIAL_SECRET_FILE, randomBytes(32).toString('hex'));
    const selections = lanes.map(zcodeSelection);
    await privateFile(
      join(home, 'provider_config.json'),
      json({
        schemaVersion: 1,
        config: {
          providerConfigRules: {
            providerRules: lanes.map(({ provider, base, apiKey, model }) => ({
              providerId: provider,
              providerName: provider,
              enabled: true,
              config: {
                group: 'standard-personal',
                api: {
                  type: apiType,
                  baseUrl: apiType === 'anthropic-messages' ? base : base + '/v1',
                },
                access: { type: 'api-key', apiKey },
                personalModelIds: [model],
              },
            })),
          },
          modelConfigRules: {
            providerModelRules: selections.map(({ providerId, modelId }) => ({
              providerId,
              modelId,
              config: {
                enabled: true,
                properties: { contextWindow: millionTokenWindow },
                optionSpecs: { reasoningLevel: { values: ['disabled'], map: '{}' } },
              },
            })),
            manualProviderModelRules: [],
          },
          defaultModelSelection: selections[0],
        },
      }),
    );
    await privateFile(
      join(env.HOME, '.zcode', 'cli', 'setting.json'),
      json({
        plugins: { enabled: false },
        features: { mcp: false },
      }),
    );
  };
}

function zcodeSelection(lane) {
  return {
    providerId: lane.provider,
    modelId: lane.model,
    options: { reasoningLevel: 'disabled' },
  };
}

const openDimAcp = (child) =>
  openAcp(child, (lane) => [
    ['model', lane.provider + '/' + lane.model],
    ['permission', 'full-access'],
  ]);
const openDshAcp = (child) =>
  openAcp(child, (lane) => [['model', json([lane.provider, lane.model])]]);
const openKimiAcp = (child) =>
  openAcp(child, (lane) => [
    ['model', lane.provider],
    ['mode', 'yolo'],
  ]);

const drivers = {
  'opencode-serve-api': {
    args: ['serve', '--hostname', '127.0.0.1', '--port', '0'],
    configure: makeOpenCodeConfigure('@opencode/ai/providers/openai-compatible'),
    open: openOpenCode,
  },
  'opencode-serve-api-responses': {
    args: ['serve', '--hostname', '127.0.0.1', '--port', '0'],
    configure: makeOpenCodeConfigure('@opencode/ai/providers/openai-compatible-responses'),
    open: openOpenCode,
  },
  'opencode-serve-api-anthropic': {
    args: ['serve', '--hostname', '127.0.0.1', '--port', '0'],
    configure: makeOpenCodeConfigure('@opencode/ai/providers/anthropic-compatible', true),
    open: openOpenCode,
  },
  'dim-acp': {
    args: ['acp'],
    configure: makeDimConfigure('openai'),
    open: openDimAcp,
  },
  'dim-acp-responses': {
    args: ['acp'],
    configure: makeDimConfigure('openai-responses'),
    open: openDimAcp,
  },
  'dim-acp-anthropic': {
    args: ['acp'],
    configure: makeDimConfigure('anthropic', true),
    open: openDimAcp,
  },
  'dsh-acp': {
    args: ['--profile', 'acp'],
    configure: makeDshConfigure('openai-completions'),
    open: openDshAcp,
  },
  'dsh-acp-responses': {
    args: ['--profile', 'acp'],
    configure: makeDshConfigure('openai-responses'),
    open: openDshAcp,
  },
  'dsh-acp-anthropic': {
    args: ['--profile', 'acp'],
    configure: makeDshConfigure('anthropic-messages', true),
    open: openDshAcp,
  },
  'kimi-acp': {
    args: ['acp'],
    configure: makeKimiConfigure('openai'),
    open: openKimiAcp,
  },
  'kimi-acp-responses': {
    args: ['acp'],
    configure: makeKimiConfigure('openai_responses'),
    open: openKimiAcp,
  },
  'kimi-acp-anthropic': {
    args: ['acp'],
    configure: makeKimiConfigure('anthropic'),
    open: openKimiAcp,
  },
  'zcode-app-server': {
    args: ['app-server'],
    configure: makeZCodeConfigure('openai-chat-completions'),
    open: openZCode,
  },
  'zcode-app-server-responses': {
    args: ['app-server'],
    configure: makeZCodeConfigure('openai-responses'),
    open: openZCode,
  },
  'zcode-app-server-anthropic': {
    args: ['app-server'],
    configure: makeZCodeConfigure('anthropic-messages'),
    open: openZCode,
  },
};

// The adapter supplies the working directory and isolated environment to this invocation.
export function prepareSharedServerBatch(id, ctx, lanes) {
  if (!Object.hasOwn(drivers, id) || lanes.length === 0)
    throw new Error('Invalid shared server batch: ' + id);
  return {
    command: process.execPath,
    args: [script, id],
    reportsDaemon: true,
    stdinText: json({
      command: ctx.command,
      isolatedDir: ctx.isolatedDir,
      lanes: lanes.map((lane, index) => ({
        logicalLane: lane.logicalLane,
        provider: 'bench-' + index,
        base: scopedBase(lane),
        model: lane.model ?? ctx.model,
        apiKey: lane.apiKey,
        workspace: lane.workspace,
        prompt: lane.prompt,
      })),
    }),
  };
}

function startServer(command, args, env) {
  const child = spawn(command, args, { env, stdio: ['pipe', 'pipe', 'pipe'] });
  child.stderr.pipe(process.stderr, { end: false });
  const controller = new AbortController();
  const fail = (error) => controller.abort(error);
  child.on('error', fail);
  child.stdin.on('error', fail);
  const closed = new Promise((resolve) =>
    child.once('close', (code, signal) => {
      fail(new Error('Shared server exited (' + (signal ?? code) + ')'));
      resolve();
    }),
  );
  return {
    child,
    signal: controller.signal,
    async stop() {
      child.stdin.end();
      child.kill('SIGTERM');
      const force = setTimeout(() => child.kill('SIGKILL'), 2_000);
      try {
        await closed;
      } finally {
        clearTimeout(force);
      }
    },
  };
}

function rpcClient({ child, signal }, { envelope, notify, onFailure }) {
  const pending = new Map();
  let nextId = 0;
  let failure;
  function fail(error) {
    if (failure) return;
    failure = error;
    for (const request of pending.values()) request.reject(error);
    pending.clear();
    onFailure?.(error);
  }
  signal.addEventListener('abort', () => fail(signal.reason), { once: true });
  const send = (message) => child.stdin.write(json({ ...envelope, ...message }) + '\n');
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  lines.on('error', fail);
  lines.on('line', (line) => {
    if (failure) return;
    try {
      const { method, params, id, result, error } = JSON.parse(line);
      if (method && id !== undefined) {
        send({ id, error: { code: -32601, message: 'Unexpected server request ' + method } });
      } else if (method) {
        notify(method, params);
      } else {
        const request = pending.get(id);
        if (!request) throw new Error('Unexpected RPC response ID ' + id);
        pending.delete(id);
        if (error) request.reject(new Error(request.method + ': ' + json(error)));
        else request.resolve(result);
      }
    } catch (error) {
      fail(error);
    }
  });
  return (method, params) => {
    if (failure) return Promise.reject(failure);
    const id = ++nextId;
    const request = Promise.withResolvers();
    pending.set(id, { ...request, method });
    send({ id, method, params });
    return request.promise;
  };
}

async function openAcp(server, optionsForLane) {
  const prompts = new Map();
  const rpc = rpcClient(server, {
    envelope: { jsonrpc: '2.0' },
    notify(method, params) {
      if (method !== 'session/update') return;
      const prompt = prompts.get(params.sessionId);
      const { sessionUpdate, content } = params.update;
      if (prompt && sessionUpdate === 'agent_message_chunk' && content.type === 'text') {
        prompt.chunks.push(content.text);
      }
    },
  });
  const { protocolVersion } = await rpc('initialize', {
    protocolVersion: 1,
    clientCapabilities: {},
  });
  if (protocolVersion !== 1) throw new Error('Unsupported ACP version ' + protocolVersion);
  return async (lane) => {
    const { sessionId } = await rpc('session/new', { cwd: lane.workspace, mcpServers: [] });
    for (const [configId, value] of optionsForLane(lane)) {
      const { configOptions } = await rpc('session/set_config_option', {
        sessionId,
        configId,
        value,
      });
      if (configOptions.find((option) => option.id === configId)?.currentValue !== value) {
        throw new Error('ACP did not select ' + configId + ' = ' + value);
      }
    }
    const chunks = [];
    prompts.set(sessionId, { chunks });
    try {
      const { stopReason } = await rpc('session/prompt', {
        sessionId,
        prompt: [{ type: 'text', text: lane.prompt }],
      });
      if (stopReason !== 'end_turn') throw new Error('ACP stopped with ' + stopReason);
      return chunks.join('');
    } finally {
      prompts.delete(sessionId);
    }
  };
}

function failTurns(turns, error) {
  for (const turn of turns.values()) turn.reject(error);
}

function openZCode(server) {
  const turns = new Map();
  const rpc = rpcClient(server, {
    onFailure: (error) => failTurns(turns, error),
    notify(method, params) {
      if (method !== 'session/event') return;
      const turn = turns.get(params.sessionId);
      if (!turn) return;
      if (params.type === 'turn.completed') turn.resolve(params.payload.response);
      if (params.type === 'turn.failed')
        turn.reject(new Error('ZCode turn failed: ' + json(params.payload)));
    },
  });
  return async (lane) => {
    const model = zcodeSelection(lane);
    const sessionId = randomUUID();
    await rpc('session/create', {
      sessionId,
      workspace: { workspacePath: lane.workspace, workspaceKey: lane.workspace },
      model,
      mode: 'yolo',
      titleGenerationEnabled: false,
      mcpServers: [],
    });
    const turn = Promise.withResolvers();
    turns.set(sessionId, turn);
    try {
      const [, answer] = await Promise.all([
        rpc('session/subscribe', { sessionId, deliveryKind: 'desktop-continuous' }).then(() =>
          rpc('session/send', { sessionId, content: lane.prompt, modelSelection: model }),
        ),
        turn.promise,
      ]);
      return answer;
    } finally {
      turns.delete(sessionId);
    }
  };
}

async function openOpenCode({ child, signal }, env) {
  const stdout = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const listening = Promise.withResolvers();
  const exited = () => listening.reject(signal.reason);
  signal.addEventListener('abort', exited, { once: true });
  stdout.on('error', listening.reject);
  stdout.on('line', (line) => {
    const origin = /^server listening on (http:\/\/127\.0\.0\.1:\d+)$/.exec(line)?.[1];
    if (origin) listening.resolve(origin);
  });
  const origin = await listening.promise;
  signal.removeEventListener('abort', exited);
  const events = new AbortController();
  signal = AbortSignal.any([signal, events.signal]);
  const auth = 'Basic ' + Buffer.from('opencode:' + env.OPENCODE_PASSWORD).toString('base64');
  async function request(path, payload) {
    const headers = { authorization: auth };
    const options = { headers, redirect: 'error', signal };
    if (payload !== undefined) {
      headers['content-type'] = 'application/json';
      options.method = 'POST';
      options.body = json(payload);
    }
    const response = await fetch(origin + path, options);
    if (!response.ok)
      throw new Error(
        'OpenCode ' + path + ' returned HTTP ' + response.status + ': ' + (await response.text()),
      );
    return response;
  }

  const connected = Promise.withResolvers();
  const turns = new Map();
  let failure;
  const readEvents = async () => {
    const response = await request('/api/event');
    const lines = createInterface({ input: Readable.fromWeb(response.body), crlfDelay: Infinity });
    const data = [];
    for await (const line of lines) {
      if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
      if (line !== '' || data.length === 0) continue;
      const event = JSON.parse(data.join('\n'));
      data.length = 0;
      if (event.type === 'server.connected') connected.resolve();
      const turn = turns.get(event.data?.sessionID);
      if (!turn) continue;
      if (event.type === 'session.text.ended') {
        const { assistantMessageID, text } = event.data;
        turn.messages.set(assistantMessageID, (turn.messages.get(assistantMessageID) ?? '') + text);
      } else if (event.type === 'session.execution.succeeded') {
        turn.resolve([...turn.messages.values()].at(-1));
      } else if (
        event.type === 'session.execution.failed' ||
        event.type === 'session.execution.interrupted'
      ) {
        turn.reject(new Error('OpenCode ' + event.type + ': ' + json(event.data)));
      }
    }
    throw new Error('OpenCode event stream closed');
  };
  const finished = readEvents().catch((error) => {
    failure = error;
    connected.reject(error);
    failTurns(turns, error);
  });
  try {
    await connected.promise;
  } catch (error) {
    events.abort();
    await finished;
    throw error;
  }
  async function run(lane) {
    const model = { providerID: lane.provider, id: lane.model };
    const created = await request('/api/session', {
      model,
      location: { directory: lane.workspace },
    });
    const { data } = await created.json();
    if (
      data.location.directory !== lane.workspace ||
      data.model?.providerID !== model.providerID ||
      data.model.id !== model.id
    ) {
      throw new Error('OpenCode session resolved to unexpected location or model: ' + json(data));
    }
    if (failure) throw failure;
    const turn = { ...Promise.withResolvers(), messages: new Map() };
    turns.set(data.id, turn);
    try {
      const [, answer] = await Promise.all([
        request('/api/session/' + encodeURIComponent(data.id) + '/prompt', {
          text: lane.prompt,
        }).then((response) => response.json()),
        turn.promise,
      ]);
      return answer;
    } finally {
      turns.delete(data.id);
    }
  }
  return Object.assign(run, {
    async close() {
      events.abort();
      await finished;
    },
  });
}

async function main(id) {
  const { command, isolatedDir, lanes } = JSON.parse(await text(process.stdin));
  const { args, configure, open } = drivers[id];
  const env = { ...process.env };
  const cwd = process.cwd();
  await configure(isolatedDir, env, lanes, command, cwd);
  const server = startServer(command, args, env);
  let run;
  try {
    if (server.child.pid) process.send?.({ daemonPid: server.child.pid });
    run = await open(server, env);
    await Promise.all(
      lanes.map(async (lane) => {
        const start = performance.now();
        let answer = null;
        let error = null;
        try {
          const output = await run({ ...lane, workspace: await realpath(lane.workspace) });
          if (!output?.trim()) throw new Error('Shared server returned an empty answer');
          answer = output;
        } catch (cause) {
          error = cause.message;
        }
        process.stdout.write(
          json({
            logicalLane: lane.logicalLane,
            answer,
            error,
            wallMs: performance.now() - start,
          }) + '\n',
        );
      }),
    );
  } finally {
    await run?.close?.();
    await server.stop();
  }
}

if (process.argv[1] === script) {
  try {
    await main(process.argv[2]);
  } catch (error) {
    process.stderr.write(error.stack + '\n');
    process.exitCode = 1;
  }
}
