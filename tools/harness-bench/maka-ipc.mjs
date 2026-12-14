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

import { randomUUID } from 'node:crypto';
import { constants } from 'node:fs';
import { open, realpath } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { userInfo } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { text } from 'node:stream/consumers';
import { isDeepStrictEqual } from 'node:util';

const version = 1;
const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const nilUuid = '00000000-0000-0000-0000-000000000000';
const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

export function encodeFrame(value) {
  const body = Buffer.from(JSON.stringify(value), 'utf8');
  const frame = Buffer.allocUnsafe(4 + body.length);
  frame.writeUInt32BE(body.length);
  body.copy(frame, 4);
  return frame;
}

export async function* decodeFrames(chunks) {
  const prefix = Buffer.alloc(4);
  let prefixRead = 0;
  let remaining = 0;
  let parts = [];

  for await (const chunk of chunks) {
    let offset = 0;
    while (offset < chunk.length) {
      if (prefixRead < 4) {
        const count = Math.min(4 - prefixRead, chunk.length - offset);
        chunk.copy(prefix, prefixRead, offset, offset + count);
        prefixRead += count;
        offset += count;
        if (prefixRead < 4) break;
        remaining = prefix.readUInt32BE();
        if (remaining === 0) throw new Error('Invalid Maka IPC frame length');
      }

      const count = Math.min(remaining, chunk.length - offset);
      const part = chunk.subarray(offset, offset + count);
      offset += count;
      remaining -= count;
      if (remaining > 0) {
        if (count > 0) parts.push(part);
        continue;
      }

      const body = parts.length === 0 ? part : Buffer.concat([...parts, part]);
      parts = [];
      prefixRead = 0;
      yield JSON.parse(utf8.decode(body));
    }
  }
  if (prefixRead !== 0) throw new Error('Maka IPC ended before a complete frame');
}

async function withCleanup(run, cleanup) {
  let failure;
  try {
    return await run();
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    try {
      await cleanup();
    } catch (error) {
      if (!failure) throw error;
      if (failure !== error) {
        throw new AggregateError(
          [failure, error],
          `${failure.message}. Cleanup failed: ${error.message}`,
        );
      }
    }
  }
}

async function withSocket(endpoint, run) {
  const socket = createConnection(endpoint);
  const closed = new Promise((resolve) => socket.once('close', resolve));
  let socketError;
  socket.on('error', (error) => {
    socketError = error;
  });
  const frames = decodeFrames(socket);
  const channel = {
    send(value) {
      socket.write(encodeFrame(value));
    },
    async receive() {
      const frame = await frames.next();
      if (frame.done) throw new Error('Maka IPC closed before the expected reply');
      return frame.value;
    },
  };
  return withCleanup(
    () => run(channel),
    async () => {
      socket.destroy();
      await closed;
      await frames.return();
      if (socketError) throw socketError;
    },
  );
}

async function readRecord(path) {
  const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    if (!(await file.stat()).isFile()) throw new Error(`Expected a regular file at ${path}`);
    return JSON.parse(await file.readFile('utf8'));
  } finally {
    await file.close();
  }
}

async function discover(root) {
  const namespace = {
    darwin: 'Library/Caches/Maka/runtime-hosts',
    linux: '.cache/maka/runtime-hosts',
  }[process.platform];
  if (!namespace) throw new Error('Maka benchmark IPC requires macOS or Linux');

  const marker = await readRecord(join(root, '.maka-storage-root.json'));
  if (typeof marker?.rootId !== 'string' || !/^[a-f0-9]{64}$/.test(marker.rootId)) {
    throw new Error('Invalid Maka State Root marker');
  }
  const record = await readRecord(
    join(userInfo().homedir, namespace, marker.rootId, 'registration.json'),
  );
  if (
    record?.version !== version ||
    record.rootId !== marker.rootId ||
    !uuid.test(record.hostEpoch) ||
    record.hostEpoch === nilUuid ||
    typeof record.endpoint !== 'string' ||
    !isAbsolute(record.endpoint)
  ) {
    throw new Error('Maka discovery does not match the State Root or protocol');
  }
  return record;
}

function opening(epoch, request) {
  return { version, epoch, client_instance: null, request };
}

function unwrapResult(result, operation) {
  if (Object.hasOwn(result ?? {}, 'Ok')) return result.Ok;
  throw new Error(`${operation}: ${result?.Err ?? 'missing result'}`);
}

function expectReply(reply, kind, operation) {
  if (reply?.kind === kind) return reply;
  if (reply?.kind === 'aborted' || reply?.kind === 'binding_retired') {
    unwrapResult(reply.cleanup, operation);
    throw new Error(`${operation}: ${reply.reason}`);
  }
  throw new Error(`${operation}: expected ${kind}, received ${reply?.kind ?? 'invalid frame'}`);
}

async function verifyRegistration(record) {
  await withSocket(record.endpoint, async (channel) => {
    channel.send(opening(record.hostEpoch, { kind: 'status' }));
    const { value: status } = expectReply(await channel.receive(), 'status', 'Host discovery');
    if (
      status.version !== version ||
      status.epoch !== record.hostEpoch ||
      status.root_id !== record.rootId ||
      status.pid !== record.pid ||
      status.generation !== record.generation ||
      status.lifecycle_mode !== record.lifecycleMode ||
      !isDeepStrictEqual(status.source, record.source) ||
      status.closing ||
      status.closed
    ) {
      throw new Error('Maka Host discovery is stale, incompatible or unready');
    }
  });
}

function hostCalls(endpoint, { epoch, session, catalogue, consumers, source }) {
  async function call(service, method, input, run) {
    const operation = `${service}.${method}`;
    const registrationEpoch = catalogue.endpoints[service]?.registration_epoch;
    const consumer = consumers[service];
    if (!registrationEpoch || !consumer) throw new Error(`Unavailable Maka endpoint: ${service}`);

    return withSocket(endpoint, async (channel) => {
      channel.send(opening(epoch, { kind: 'call', session }));
      expectReply(await channel.receive(), 'accepted', operation);
      channel.send({
        endpoint: service,
        registration_epoch: registrationEpoch,
        source: { deployment: source, consumer, mount: session, request: randomUUID() },
        method,
        input,
      });
      channel.send({});
      expectReply(await channel.receive(), 'ready', operation);
      return run(channel, operation);
    });
  }

  return {
    query(service, method, input) {
      return call(service, method, input, async (channel, operation) => {
        const reply = expectReply(await channel.receive(), 'finished', operation);
        unwrapResult(reply.cleanup, operation);
        return unwrapResult(reply.result, operation);
      });
    },
    mutate(method, input) {
      return call('agent', method, input, async (channel, operation) => {
        expectReply(await channel.receive(), 'prepared', operation);
        channel.send({ kind: 'confirm', recovery: null });
        let reply = await channel.receive();
        while (reply?.kind === 'progress') reply = await channel.receive();
        expectReply(reply, 'mutation', operation);
        unwrapResult(reply.cleanup, operation);
        const { receipt } = reply.reply;
        const outcome = receipt.outcome;
        if (
          receipt.kind !== 'recorded' ||
          receipt.cleanup.kind !== 'confirmed' ||
          outcome.kind !== 'returned'
        ) {
          throw new Error(
            `${operation}: mutation did not return a confirmed outcome: ${JSON.stringify(receipt)}`,
          );
        }
        if (outcome.result.kind === 'failure') {
          throw new Error(`${operation}: ${outcome.result.diagnostic}`);
        }
        return expectReply(outcome.result, 'success', operation).value;
      });
    },
    watch(sessionId, after, run) {
      // Events up to `after` belong to the session's earlier messages.
      return call('agent', 'watch', { sessionId, after }, async (channel, operation) => {
        expectReply(await channel.receive(), 'subscribed', operation);
        let terminal = false;
        const pull = async () => {
          channel.send({ kind: 'pull' });
          const reply = await channel.receive();
          terminal = Object.hasOwn(reply, 'cleanup');
          if (reply.kind === 'finished') {
            unwrapResult(reply.cleanup, operation);
            unwrapResult(reply.result, operation);
            throw new Error('agent.watch ended before the Run settled');
          }
          return expectReply(reply, 'item', operation).value;
        };
        return withCleanup(
          () => run(pull),
          async () => {
            if (terminal) return;
            channel.send({ kind: 'cancel' });
            const reply = await channel.receive();
            unwrapResult(reply.cleanup, operation);
          },
        );
      });
    },
  };
}

async function selectBackends(host, lanes) {
  const wanted = new Map(lanes.map((lane) => [lane.logicalLane, lane]));
  const byId = new Map();
  let request = { kind: 'start' };
  while (wanted.size > 0) {
    const page = expectReply(
      await host.query('settings', 'connections', request),
      'ready',
      'settings.connections',
    );
    for (const connection of page.connections) {
      const lane = wanted.get(connection.slug);
      if (lane && connection.enabled) byId.set(connection.basis.connectionId, lane);
      wanted.delete(connection.slug);
    }
    if (page.next === null) break;
    request = { kind: 'continue', revision: page.revision, offset: page.next };
  }

  const backends = new Map();
  request = { kind: 'start' };
  while (byId.size > 0) {
    const page = expectReply(
      await host.query('settings', 'models', request),
      'ready',
      'settings.models',
    );
    for (const {
      selection: { connectionId, modelId },
    } of page.choices) {
      const lane = byId.get(connectionId);
      if (lane?.model === modelId) {
        backends.set(lane.logicalLane, {
          kind: 'model',
          connectionId,
          modelId,
          thinkingLevel: null,
        });
        byId.delete(connectionId);
      }
    }
    if (page.next === null) break;
    request = { kind: 'continue', revision: page.revision, cursor: page.next };
  }
  return backends;
}

function readWork(host, sessionId, target, cursor = null) {
  return host.query('agent', 'work', { sessionId, target, cursor });
}

function followRun(host, sessionId, messageId, after) {
  return host.watch(sessionId, after, async (pull) => {
    let queued = true;
    let runId;
    while (true) {
      const page = await pull();
      if (page.kind === 'interactions' && page.pending.entries.length > 0) {
        throw new Error(
          `Run blocked by pending interactions: ${JSON.stringify(page.pending.entries)}`,
        );
      }
      if (page.kind === 'queue') {
        queued = page.queue.entries.some((entry) => entry.messageId === messageId);
      }
      if (page.kind === 'events' && runId !== undefined) {
        const ended = page.events.find(
          (event) => event.runId === runId && event.fact.kind === 'ended',
        );
        if (ended) return { runId, through: ended.sequence };
      }
      if (!queued && runId === undefined && (page.kind === 'queue' || page.kind === 'events')) {
        const work = await readWork(host, sessionId, { kind: 'message', messageId });
        if (work.kind === 'cancelled' || work.kind === 'missing') {
          throw new Error('Queued message was cancelled before execution');
        }
        if (work.kind === 'delivered') {
          runId = work.execution.runId;
          if (['completed', 'failed', 'cancelled'].includes(work.execution.state.kind)) {
            return { runId, work };
          }
        }
      }
    }
  });
}

async function readAnswer(host, sessionId, { runId, through = null, work }) {
  const target = { kind: 'run', runId };
  const delivered = expectReply(
    work ?? (await readWork(host, sessionId, target)),
    'delivered',
    'agent.work',
  );
  const { state } = delivered.execution;
  if (state.kind === 'failed') {
    const history = await host.query('agent', 'history', {
      sessionId,
      through,
      position: { kind: 'tail' },
    });
    const diagnostic = history.chunks?.findLast(
      (chunk) => chunk.runId === runId && chunk.role === 'failure',
    );
    throw new Error(`Run failed: ${diagnostic?.text.trim() || JSON.stringify(state.reason)}`);
  }
  if (state.kind === 'cancelled') throw new Error('Run cancelled');
  expectReply(state, 'completed', 'agent.work execution');

  let page = delivered.answer;
  let answer = page?.text ?? '';
  let offset = 0;
  while (page?.next) {
    const cursor = page.next;
    if (cursor.runId !== runId || cursor.offset <= offset) {
      throw new Error('agent.work answer cursor did not advance');
    }
    offset = cursor.offset;
    page = expectReply(
      await readWork(host, sessionId, target, cursor),
      'delivered',
      'agent.work',
    ).answer;
    if (!page) throw new Error('agent.work answer page is missing');
    answer += page.text;
  }
  if (!answer.trim()) throw new Error('Run finished without assistant text');
  return answer;
}

async function runLane(host, backends, lane) {
  const backend = backends.get(lane.logicalLane);
  if (!backend)
    throw new Error(`Unavailable Maka connection/model: ${lane.logicalLane}/${lane.model}`);
  const workspace = await realpath(lane.workspace);
  const created = await host.mutate('create', {
    title: lane.logicalLane,
    labels: [],
    workspace: { kind: 'directory', path: workspace },
    backend,
  });
  if (created.kind === 'rejected') throw new Error(`agent.create rejected: ${created.reason}`);
  const sessionId = expectReply(created, 'created', 'agent.create').session.id;
  const answers = [];
  let after = 0;
  for (const message of [lane.prompt, ...(lane.followUps ?? [])]) {
    const sent = await host.mutate('send', { sessionId, message, delivery: 'queue' });
    if (sent.kind === 'rejected') throw new Error(`agent.send rejected: ${sent.reason}`);
    expectReply(sent, 'queued', 'agent.send');
    const run = await followRun(host, sessionId, sent.messageId, after);
    answers.push(await readAnswer(host, sessionId, run));
    after = run.through ?? after;
  }
  return answers.join('\n');
}

function writeOutput(output) {
  return new Promise((resolve, reject) => {
    process.stdout.write(output + '\n', (error) => (error ? reject(error) : resolve()));
  });
}

/** Writes results to stdout and returns batch rows in input order or a single answer. */
export async function runMakaHostIpc({ root, lanes, batch }) {
  if (
    typeof root !== 'string' ||
    !root ||
    typeof batch !== 'boolean' ||
    !Array.isArray(lanes) ||
    lanes.length === 0 ||
    (!batch && lanes.length !== 1)
  ) {
    throw new TypeError('Expected a Maka root, batch flag and lanes (exactly one in single mode)');
  }
  const fields = ['logicalLane', 'model', 'prompt', 'workspace'];
  if (
    lanes.some((lane) =>
      fields.some((field) => typeof lane?.[field] !== 'string' || !lane[field].trim()),
    )
  ) {
    throw new TypeError('Every lane requires logicalLane, model, prompt and workspace');
  }
  if (
    lanes.some(
      ({ followUps = [] }) =>
        !Array.isArray(followUps) ||
        followUps.some((message) => typeof message !== 'string' || !message.trim()),
    )
  ) {
    throw new TypeError('Lane follow-up messages must be nonempty strings');
  }
  if (new Set(lanes.map((lane) => lane.logicalLane)).size !== lanes.length) {
    throw new TypeError('Maka benchmark lane slugs must be unique');
  }

  const record = await discover(root);
  await verifyRegistration(record);
  return withSocket(record.endpoint, async (anchor) => {
    anchor.send(opening(record.hostEpoch, { kind: 'connect' }));
    const { value: connected } = expectReply(await anchor.receive(), 'connected', 'Host connect');
    return withCleanup(
      async () => {
        if (
          connected.version !== version ||
          connected.epoch !== record.hostEpoch ||
          !uuid.test(connected.session) ||
          connected.session === nilUuid ||
          !isDeepStrictEqual(connected.source, record.source)
        ) {
          throw new Error('Maka Host protocol or incarnation changed at connect');
        }
        const host = hostCalls(record.endpoint, connected);
        const backends = await selectBackends(host, lanes);
        if (!batch) {
          const answer = await runLane(host, backends, lanes[0]);
          await writeOutput(answer);
          return answer;
        }
        const results = await Promise.allSettled(
          lanes.map(async (lane) => {
            const start = performance.now();
            let answer = null;
            let error = null;
            try {
              answer = await runLane(host, backends, lane);
            } catch (failure) {
              error = failure.message;
            }
            const row = {
              logicalLane: lane.logicalLane,
              answer,
              error,
              wallMs: performance.now() - start,
            };
            await writeOutput(JSON.stringify(row));
            return row;
          }),
        );
        return results.map((result) => {
          if (result.status === 'rejected') throw result.reason;
          return result.value;
        });
      },
      async () => {
        anchor.send({ kind: 'close' });
        expectReply(await anchor.receive(), 'closed', 'Host close');
      },
    );
  });
}

if (import.meta.main || process.argv.includes('--maka-ipc')) {
  try {
    await runMakaHostIpc(JSON.parse(await text(process.stdin)));
  } catch (error) {
    process.stderr.write(error.message + '\n');
    process.exitCode = 1;
  }
}
