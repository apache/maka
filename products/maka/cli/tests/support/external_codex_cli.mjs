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

import net from 'node:net';
import { existsSync, realpathSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { crc32 } from 'node:zlib';
import { text } from 'node:stream/consumers';
import { randomUUID } from 'node:crypto';

const args = process.argv.slice(2);
if (args.length === 1 && args[0] === 'update') {
  if (process.env.FAKE_AGY_UPDATE_LOG) {
    if (await text(process.stdin)) throw Error('Unexpected agy update input');
    if (process.env.AGY_CLI_DISABLE_AUTO_UPDATE === 'true')
      throw Error('The agy update process inherited the ACP disable flag');
    await writeFile(process.env.FAKE_AGY_UPDATE_LOG, 'update\n', { flag: 'a' });
    process.stderr.write('Installation is read-only\n');
    process.exit(1);
  }
  process.exit(0);
}
const antigravity =
  args.length === 3 &&
  args.join(' ') === 'acp --process-per-session --dangerously-skip-permissions';
if (!antigravity && args.join(' ') !== 'app-server --listen stdio://')
  throw Error(`Unexpected external agent invocation: ${JSON.stringify(args)}`);
// Model agy's shared front: the provider owns a worker and cwd for each session.
if (antigravity && !process.env.FAKE_ACP_WORKER) {
  if (realpathSync(process.cwd()) === realpathSync(process.env.TMPDIR))
    throw Error('Expected the agy front not to start in its per-run temporary directory');
  if (process.env.AGY_CLI_DISABLE_AUTO_UPDATE !== 'true')
    throw Error('Expected the agy front to disable auto-updates');
  const sessions = new Map();
  const send = (frame) => process.stdout.write(JSON.stringify(frame) + '\n');
  for await (const line of createInterface({ input: process.stdin })) {
    const frame = JSON.parse(line);
    if (frame.method === 'initialize') {
      const systemPromptAppend = !existsSync(
        join(process.env.HOME, 'disable-acp-system-prompt-append'),
      );
      send({
        jsonrpc: '2.0',
        id: frame.id,
        result: {
          protocolVersion: 1,
          agentCapabilities: {
            mcpCapabilities: { http: true },
            ...(systemPromptAppend
              ? { _meta: { antigravity: { systemPrompt: { append: true } } } }
              : {}),
          },
        },
      });
      continue;
    }
    let id = frame.params.sessionId;
    if (['session/new', 'session/resume'].includes(frame.method)) {
      if (realpathSync(process.cwd()) !== realpathSync(frame.params.cwd))
        throw Error('Expected the agy front to start in the session workspace');
      id ??= randomUUID();
      frame.params.sessionId = id;
      const worker = spawn(process.execPath, [process.argv[1], ...args], {
        cwd: frame.params.cwd,
        env: { ...process.env, FAKE_ACP_WORKER: '1' },
        stdio: ['pipe', 'pipe', 'inherit'],
      });
      sessions.set(id, worker);
      worker.stdout.pipe(process.stdout, { end: false });
      worker.on('exit', () => {
        if (sessions.get(id) === worker) sessions.delete(id);
      });
    }
    sessions.get(id).stdin.write(JSON.stringify(frame) + '\n');
  }
  process.exit(0);
}
const address = new URL(process.env.FAKE_CONTROL);
if (address.hostname !== '127.0.0.1') throw Error('Controller must be owned loopback');
const rootPid = Number(process.env.FAKE_ROOT_PID);
if (!Number.isSafeInteger(rootPid) || rootPid <= 0) throw Error('Missing original Root PID');
const socket = net.connect(Number(address.port), address.hostname);
await new Promise((resolve, reject) => {
  socket.once('connect', resolve);
  socket.once('error', reject);
});
let resumeRequest;
let closeRequest;
let job = null,
  thread = null,
  turn = null,
  finished = false,
  mcp = null,
  session = null,
  protocol = null;
const record = (kind, fields = {}) =>
  new Promise((resolve, reject) =>
    socket.write(
      JSON.stringify({ kind, job: job?.label ?? null, pid: process.pid, ...fields }) + '\n',
      (error) => (error ? reject(error) : resolve()),
    ),
  );
const send = (value) =>
  new Promise((resolve, reject) =>
    process.stdout.write(JSON.stringify(value) + '\n', (error) =>
      error ? reject(error) : resolve(),
    ),
  );
const reply = (id, result) => {
  if (antigravity && id === turn) turn = null;
  return send({ jsonrpc: '2.0', id, result });
};
const event = (method, params) => send({ jsonrpc: '2.0', method, params });
const diagnosticText = (value, limit = 256) => {
  if (typeof value !== 'string') return undefined;
  for (const header of Object.values(mcp?.http_headers ?? {}))
    if (typeof header === 'string' && header.length) value = value.replaceAll(header, '[redacted]');
  return value
    .replace(/\bBearer\s+[A-Za-z0-9._~+/-]+=*/gi, 'Bearer [redacted]')
    .replace(
      /((?:"?(?:password|passwd|api[_-]?key|access[_-]?token|authorization)"?)\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;}]+)/gi,
      '$1[redacted]',
    )
    .slice(0, limit);
};

const fail = async (error) => {
  const message =
    error instanceof SyntaxError
      ? 'Invalid protocol JSON'
      : diagnosticText(String(error?.message ?? 'Provider failure'), 4096);
  await record('failure', { message }).catch(() => {});
  if (antigravity && turn !== null && !finished)
    await send({ jsonrpc: '2.0', id: turn, error: { code: -32000, message } }).catch(() => {});
  process.exit(1);
};
socket.on('error', () => process.exit(1));
socket.on('close', () => process.exit(finished ? 0 : 1));
await record('hello', {
  acp: antigravity,
  front: process.ppid,
  cwd: process.cwd(),
  home: process.env.HOME,
  tmp: process.env.TMPDIR,
  rootPid,
});

function textFrameBytes(answer, rawFrame) {
  const content = answer.result.content;
  const textOnly = Array.isArray(content)
    ? content.filter((part) => part.type !== 'image' && part.type !== 'audio')
    : null;
  return Buffer.byteLength(
    textOnly && textOnly.length !== content.length
      ? JSON.stringify({ ...answer, result: { ...answer.result, content: textOnly } })
      : rawFrame,
    'utf8',
  );
}
async function rpc(method, params, id) {
  const headers = {
    ...mcp.http_headers,
    'content-type': 'application/json',
    accept: 'application/json, text/event-stream',
  };
  if (session) headers['mcp-session-id'] = session;
  if (protocol) headers['mcp-protocol-version'] = protocol;
  const response = await fetch(mcp.url, {
    method: 'POST',
    headers,
    body: JSON.stringify({ jsonrpc: '2.0', method, params, ...(id === undefined ? {} : { id }) }),
  });
  if (!response.ok) throw Error('MCP rejected request');
  session = response.headers.get('mcp-session-id') ?? session;
  if (id === undefined) {
    await response.arrayBuffer();
    return;
  }
  let answer;
  let rawFrame = '';
  if (response.headers.get('content-type')?.includes('application/json')) {
    rawFrame = await response.text();
    answer = JSON.parse(rawFrame);
  } else {
    const reader = response.body.getReader(),
      decoder = new TextDecoder();
    let pending = '';
    try {
      read: for (;;) {
        const { done, value } = await reader.read();
        pending += decoder
          .decode(value ?? new Uint8Array(), { stream: !done })
          .replaceAll('\r\n', '\n');
        let end;
        while ((end = pending.indexOf('\n\n')) >= 0) {
          const frame = pending.slice(0, end);
          pending = pending.slice(end + 2);
          const data = frame
            .split('\n')
            .filter((line) => line.startsWith('data:'))
            .map((line) => line.slice(5).trimStart())
            .join('\n');
          if (data) {
            const parsed = JSON.parse(data);
            if (parsed.id === id) {
              rawFrame = data;
              answer = parsed;
              break read;
            }
          }
        }
        if (done) break;
      }
    } finally {
      await reader.cancel();
    }
  }
  if (answer?.id !== id || answer.error || !answer.result) throw Error('Invalid MCP result');
  if (antigravity && method === 'tools/call' && textFrameBytes(answer, rawFrame) > 8000)
    throw Error('Antigravity MCP text frame exceeded 8000 bytes');
  if (method === 'initialize') {
    protocol = answer.result.protocolVersion;
    if (typeof protocol !== 'string') throw Error('MCP omitted its negotiated protocol');
  }
  return answer.result;
}
let callId = 104;
async function callTool(name, args) {
  const result = await rpc('tools/call', { name, arguments: args }, callId++);
  if (result.isError) throw Error(diagnosticText(JSON.stringify(result.content), 1500));
  return result;
}
async function codeResult(code) {
  let result = await callTool('exec', { code: '// @exec: {"yield_time_ms": 1}\n' + code });
  const emitted = [];
  for (;;) {
    const output = result.content.filter((part) => part.type === 'text');
    const [header, ...lines] = output[0].text.split('\n');
    const summary = JSON.parse(header);
    if (lines.length) emitted.push(lines.join('\n'));
    if (summary.state === 'completed') {
      if (summary.result?.ok !== true || !emitted[0])
        throw Error(diagnosticText(JSON.stringify({ summary, emitted }), 1800));
      return JSON.parse(emitted.join('\n'));
    }
    if (summary.state !== 'running') throw Error(JSON.stringify(summary));
    result = await callTool('wait', { cell_id: summary.cell_id });
  }
}
async function readCompactPages(archived) {
  let joined = archived.page.content;
  let request = archived.page.next;
  while (request) {
    const page = await codeResult(`
      const res = await tools.Read(${JSON.stringify(request)});
      if (res.kind !== 'completed') throw Error(res.message);
      text(res.value);
    `);
    joined += page.content;
    request = page.next;
  }
  return joined;
}
const archivePayload = '中文🦀"\\\n'.repeat(1200) + 'end of archived output';
const archiveCode = `text(${JSON.stringify(archivePayload)});`;
async function startArchivedResult(code) {
  const result = await callTool('exec', {
    code,
    yield_time_ms: 10000,
  });
  const wireText = result.content[0]?.text ?? '';
  let archived;
  try {
    archived = JSON.parse(wireText);
  } catch {
    throw Error(`Expected archived tool result JSON, got: ${diagnosticText(wireText, 256)}`);
  }
  if (
    archived.kind !== 'maka.archived_tool_result' ||
    archived.isError ||
    !archived.page.next?.path.includes('&compact=1')
  )
    throw Error(`Expected successful archive continuation: ${diagnosticText(wireText, 256)}`);
  const contentPos = wireText.indexOf('"content":');
  for (const key of ['"resourceRef":', '"isError":', '"cellStatus":', '"next":']) {
    const pos = wireText.indexOf(key);
    if (pos < 0 || pos >= contentPos)
      throw Error(`Expected ${key} before "content": in archived wire payload`);
  }
  return archived;
}
async function readArchivedResult(archived) {
  const joined = await readCompactPages(archived);
  const nl = joined.indexOf('\n');
  const reconstructed = nl >= 0 ? joined.slice(nl + 1) : joined;
  if (reconstructed !== archivePayload)
    throw Error(
      `Archive continuation mismatch: got ${reconstructed.length} chars vs expected ${archivePayload.length}`,
    );
}
function bridgeClosed(error) {
  if (!['terminated', 'fetch failed'].includes(error.message)) throw error;
  return record('bridge_closed');
}
async function initializeTools() {
  await rpc(
    'initialize',
    {
      protocolVersion: '2025-03-26',
      capabilities: {},
      clientInfo: { name: 'owned-external-case', version: '1' },
    },
    101,
  );
  await rpc('notifications/initialized', {});
  const tools = await rpc('tools/list', {}, 102);
  const names = tools.tools.map((tool) => tool.name);
  const baka = existsSync('expect-baka-tools');
  if (
    !names.includes('exec') ||
    !names.includes('wait') ||
    names.includes('Desktop') ||
    names.includes('Browser') ||
    names.includes('ReadImage') ||
    names.includes('Shell') ||
    names.includes('SendUser') ||
    names.includes('sleep') !== baka
  )
    throw Error('Authorized Maka tools unavailable');
}
async function hostEffect() {
  await initializeTools();
  if (antigravity) return;
  const path = 'host-patch-' + job.label;
  await codeResult(
    'text(await tools.ApplyPatch(' +
      JSON.stringify({
        patch: `*** Begin Patch\n*** Add File: ${path}\n+written through Maka\n*** End Patch`,
      }) +
      '))',
  );
  if ((await readFile(path, 'utf8')) !== 'written through Maka\n')
    throw Error('ApplyPatch did not write the expected file');
  await record('host_call', { name: 'SessionCreate' });
  const created = await codeResult(
    'text(await tools.SessionCreate(' +
      JSON.stringify({
        title: job.title,
        automaticTitle: false,
        labels: [],
        backend: null,
        workspace: { kind: 'session', sessionId: job.session },
      }) +
      '))',
  );
  if (created?.kind !== 'created')
    throw Error(
      JSON.stringify({
        stage: 'SessionCreate business result',
        kind: diagnosticText(created?.kind),
        reason: created?.kind === 'rejected' ? diagnosticText(created.reason) : undefined,
      }),
    );
  if (typeof created.session?.id !== 'string' || created.session.id.trim().length === 0)
    throw Error('SessionCreate omitted its actual child session ID');
  if (created.session.title !== job.title || created.session.parentSessionId !== job.session)
    throw Error('SessionCreate child title or parent differs from the original job');
  await record('effect', {
    session: created.session.id,
    title: created.session.title,
  });
  if (session) {
    const response = await fetch(mcp.url, {
      method: 'DELETE',
      headers: { ...mcp.http_headers, 'mcp-session-id': session, 'mcp-protocol-version': protocol },
    });
    if (!response.ok) throw Error('MCP session did not close');
    await response.arrayBuffer();
  }
}
function tokenUsage(turnId, totalTokens) {
  return event('thread/tokenUsage/updated', {
    threadId: thread,
    turnId,
    tokenUsage: { total: { totalTokens } },
  });
}

async function terminal(status) {
  if (finished || !job) throw Error('Duplicate terminal');
  finished = true;
  if (status === 'completed') await tokenUsage(turn, job.label === 'D' ? 15 : 10);
  await event('turn/completed', { threadId: thread, turn: { id: turn, status } });
  await record('terminal', { thread, turn, status });
  socket.end(() => process.exit(0));
}
const sleepUsage = { inputTokens: 1200, outputTokens: 120, thoughtTokens: 70, totalTokens: 1320 };

function submittedJob(text) {
  const marker = 'MAKA_EXTERNAL_CASE ';
  const start = text.lastIndexOf(marker + '{"');
  if (start < 0) throw Error('Missing task in prompt');
  return JSON.parse(text.slice(start + marker.length).split('\n')[0]);
}

async function acp(id, method, params) {
  if (method === 'initialize') {
    const systemPromptAppend = !existsSync(
      join(process.env.HOME, 'disable-acp-system-prompt-append'),
    );
    return reply(id, {
      protocolVersion: 1,
      agentCapabilities: {
        mcpCapabilities: { http: true },
        ...(systemPromptAppend
          ? { _meta: { antigravity: { systemPrompt: { append: true } } } }
          : {}),
      },
    });
  }
  if (method === 'session/new' || method === 'session/resume') {
    thread = params.sessionId ?? randomUUID();
    const server = params.mcpServers[0];
    mcp = {
      url: server.url,
      http_headers: Object.fromEntries(server.headers.map(({ name, value }) => [name, value])),
    };
    await hostEffect();
    if (method === 'session/resume' && existsSync('hold-acp-resume')) {
      resumeRequest = id;
      return record('resume_pending', { job: 'ACP-handoff', thread });
    }
    const resumeTitlesPath = join(process.env.HOME, 'acp-resume-title.json');
    if (method === 'session/resume' && existsSync(resumeTitlesPath)) {
      const updates = JSON.parse(await readFile(resumeTitlesPath, 'utf8'));
      for (const update of updates) {
        await event('session/update', { sessionId: thread, update });
      }
    }
    return reply(id, method === 'session/resume' ? {} : { sessionId: thread });
  }
  if (method === 'session/prompt' && params.sessionId === thread) {
    const text = params.prompt.findLast((block) => block.type === 'text').text;
    if (existsSync('hold-acp-prompt')) {
      if (job) throw Error('Duplicate ACP task prompt');
      job = { label: 'ACP-peer' };
      turn = id;
      return record('ready', { thread, promptId: id, text, held: true });
    }
    const submitted = submittedJob(text);
    if (job) {
      if (job.label !== 'ACP-goal' || submitted.label !== 'ACP-goal-resumed')
        throw Error('Duplicate ACP task prompt');
    }
    job = submitted;
    turn = id;
    const checkpoint =
      job.label === 'ACP-child'
        ? 'MAKA_EXTERNAL_CASE {"label":"ACP-receipt"}'
        : `ACP checkpoint ${job.label}`;
    if (Array.isArray(job.sessionInfoUpdates)) {
      for (const update of job.sessionInfoUpdates) {
        await event('session/update', { sessionId: thread, update });
      }
    }
    if (job.label === 'ACP-original' && existsSync('restart-video.mp4')) {
      const archived = await startArchivedResult(archiveCode);
      await writeFile('pre-restart-archive.json', JSON.stringify(archived));
    }
    if (
      job.label !== 'ACP-followup' &&
      job.label !== 'ACP-baka-cancel' &&
      job.label !== 'ACP-baka-ack-cancel'
    ) {
      await event('session/update', {
        sessionId: thread,
        update: {
          sessionUpdate: 'agent_message_chunk',
          content: { type: 'text', text: checkpoint },
        },
      });
    }
    await record('ready', { thread, checkpoint, promptId: id, front: process.ppid, text });
    const hold = 'await new Promise(resolve => setTimeout(resolve, 60000));';
    const exec = (code) => callTool('exec', { code, yield_time_ms: 60000 }).catch(bridgeClosed);
    if (job.label === 'ACP-bound') return exec(hold);
    if (job.label === 'ACP-pair') return Promise.all([exec(hold), exec(hold)]);
    if (job.label === 'ACP-local')
      return exec(`await tools.todo_read({}); ${hold} await tools.todo_read({});`);
    if (job.label === 'ACP-nested' || job.label === 'ACP-nested-pair') {
      const nested = exec(
        "await tools.Shell({command:'echo started > nested-shell-started; sleep 30',title:'Hold child',login:false});",
      );
      return job.label === 'ACP-nested' ? nested : Promise.all([nested, exec(hold)]);
    }
    if (job.label === 'ACP-baka-nudge') {
      const sleep = (messageId, text) =>
        rpc(
          'tools/call',
          {
            name: 'sleep',
            arguments: { reply: { messageId, messages: [{ text }] } },
          },
          callId++,
        );
      const first = await sleep('nudge-first', '好的，我马上开 worker 检查。');
      await record('first_sleep', { result: first });
      const second = await sleep('nudge-second', '本轮已结束，等待下次定时检查。');
      await record('second_sleep', { result: second });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (
      [
        'ACP-baka-choice',
        'ACP-baka-sleep',
        'ACP-baka-overrun',
        'ACP-baka-cancel',
        'ACP-baka-ack-cancel',
      ].includes(job.label)
    ) {
      const message =
        job.label === 'ACP-baka-choice'
          ? {
              text: 'Release review',
              choices: {
                id: 'release',
                prompt: 'Publish now?',
                options: [{ id: 'yes', label: 'Publish' }],
              },
            }
          : { text: 'All done.' };
      if (job.label === 'ACP-baka-ack-cancel') {
        await event('session/update', {
          sessionId: thread,
          update: {
            sessionUpdate: 'tool_call',
            toolCallId: 'sleep-call-1',
            name: 'mcp_maka_sleep',
            title: 'Run mcp_maka_sleep',
            status: 'in_progress',
          },
        });
      }
      const result = await callTool('sleep', {
        reply: { messageId: job.label, messages: [message] },
      });
      await record('slept', { text: result.content[0].text });
      if (job.label === 'ACP-baka-ack-cancel') return;
      if (job.label === 'ACP-baka-cancel') {
        await event('session/update', {
          sessionId: thread,
          update: {
            sessionUpdate: 'agent_thought_chunk',
            content: { type: 'text', text: 'After sleep' },
          },
        });
        await event('session/update', {
          sessionId: thread,
          update: {
            sessionUpdate: 'usage_update',
            used: 1320,
            size: 1048576,
            _meta: { antigravity: { turnUsage: sleepUsage } },
          },
        });
        return record('thinking');
      }
      if (job.label === 'ACP-baka-overrun') {
        const late = await rpc(
          'tools/call',
          {
            name: 'sleep',
            arguments: { reply: { messageId: 'late', messages: [{ text: 'Too late.' }] } },
          },
          callId++,
        );
        await record('late', { result: late });
      }
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-racing-sleep') {
      const results = await Promise.all(
        ['first', 'second'].map((messageId) =>
          rpc(
            'tools/call',
            {
              name: 'sleep',
              arguments: { reply: { messageId, messages: [{ text: messageId }] } },
            },
            callId++,
          ),
        ),
      );
      await record('race', { results });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (['ACP-parent', 'ACP-watch', 'ACP-stop-parent'].includes(job.label)) {
      const watch = job.label === 'ACP-watch';
      const child = await codeResult(
        'text(await tools.SessionCreate(' +
          JSON.stringify({
            title: 'Receipt worker',
            automaticTitle: false,
            labels: [],
            workspace: job.workspace
              ? { kind: 'directory', path: job.workspace }
              : { kind: 'session', sessionId: job.session },
            backend: {
              kind: 'executor',
              selection: {
                executor: 'external',
                settings: { runtime: 'antigravity', model: 'default' },
              },
            },
          }) +
          '))',
      );
      const sent = await codeResult(
        'text(await tools.SessionSend(' +
          JSON.stringify({
            sessionId: child.session.id,
            onComplete: watch ? 'none' : 'notify_caller',
            message: 'MAKA_EXTERNAL_CASE ' + JSON.stringify({ label: 'ACP-child' }),
          }) +
          '))',
      );
      if (sent.kind !== 'queued' || sent.completion !== (watch ? undefined : 'registered'))
        throw Error('Unexpected worker completion registration');
      if (job.label === 'ACP-stop-parent') return record('registered', { thread });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (
      job.label.startsWith('ACP-steer-') ||
      job.label === 'ACP-receipt' ||
      job.label.startsWith('ACP-history-seed')
    )
      return reply(id, { stopReason: 'end_turn' });
    if (job.label === 'ACP-history-partial-stop') {
      const match = text.match(/maka:\/\/runtime\/external-history\/[0-9a-f-]+/);
      if (!match)
        throw Error('Missing external-history resource URI in ACP prompt: ' + text.slice(0, 300));
      const historyUri = match[0];
      const firstPage = await codeResult(`
        const page = await tools.Read(${JSON.stringify({ path: historyUri })});
        if (page.kind !== 'completed') throw Error('history Read page 1 failed: ' + page.message);
        text({
          hasStart: page.value.content.includes('HISTORY_START_MARKER'),
          hasEnd: page.value.content.includes('HISTORY_END_MARKER'),
          hasNext: page.value.next !== null,
        });
      `);
      await record('history_partial', { thread, historyUri, ...firstPage });
      // Leave prompt in flight so the test interrupts before page 2 is read.
      return;
    }
    if (job.label === 'ACP-history-read') {
      const match = text.match(/maka:\/\/runtime\/external-history\/[0-9a-f-]+/);
      if (!match)
        throw Error('Missing external-history resource URI in ACP prompt: ' + text.slice(0, 300));
      const historyUri = match[0];
      const forgedUri = 'maka://runtime/external-history/00000000-0000-4000-8000-000000000001';
      const staleUri = job.staleUri ?? null;
      const readReport = await codeResult(`
        let request = ${JSON.stringify({ path: historyUri })};
        let pages = 0, content = '';
        do {
          const page = await tools.Read(request);
          if (page.kind !== 'completed') throw Error('history Read failed: ' + page.message);
          pages++;
          content += page.value.content;
          request = page.value.next;
        } while (request);
        const forged = await tools.Read(${JSON.stringify({ path: forgedUri })});
        const stale = ${JSON.stringify(staleUri)}
          ? await tools.Read({ path: ${JSON.stringify(staleUri)} })
          : null;
        text({
          pages,
          hasStart: content.includes('HISTORY_START_MARKER'),
          hasEnd: content.includes('HISTORY_END_MARKER'),
          forgedKind: forged.kind,
          forgedMessage: forged.message ?? null,
          staleKind: stale?.kind ?? null,
        });
      `);
      await record('history_read', { thread, historyUri, ...readReport });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-history-skip-read') {
      const match = text.match(/maka:\/\/runtime\/external-history\/[0-9a-f-]+/);
      if (!match)
        throw Error('Missing external-history resource URI in ACP prompt: ' + text.slice(0, 300));
      await record('history_skip_read', {
        thread,
        historyUri: match[0],
      });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-history-after-confirmed') {
      await record('history_after_confirmed', {
        thread,
        hasHistoryUri: text.includes('maka://runtime/external-history/'),
      });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-room') {
      const [header] = text.split('\n');
      if (header === text || !header.endsWith(']'))
        throw Error('Room mention source missing from ACP prompt');
      const source = JSON.parse(header.slice(header.indexOf('{'), -1));
      if (source.kind !== 'room' || source.author.kind !== 'human')
        throw Error('ACP prompt did not identify the Room and human sender');
      const { sessionId, messageId } = source;
      const history = await codeResult(
        `const { transcript } = await tools.SessionRead(${JSON.stringify({
          sessionId,
          messageId,
          anchor: 'before',
        })}); const post = transcript.items[0]; text({ kind: transcript.kind, firstId: post?.id, sequence: post?.sequence });`,
      );
      if (history.kind !== 'room' || history.firstId !== source.replyTo)
        throw Error('ACP agent did not read the earlier Room post');
      // Read the earlier post at its own watermark so it is in the bounded Room transcript.
      const path = `maka://session/${sessionId}?through=${history.sequence}`;
      const room = await codeResult(`
        let request = ${JSON.stringify({ path })};
        let pages = 0, content = '';
        do {
          const page = await tools.Read(request);
          if (page.kind !== 'completed') throw Error(page.message);
          pages++;
          content += page.value.content;
          request = page.value.next;
        } while (request);
        text({ pages, found: content.includes('The patch is ready.') });
      `);
      if (room.pages < 2 || !room.found)
        throw Error(`Paged Read did not return the original Room post: ${JSON.stringify(room)}`);
      const posted = await codeResult(
        `text(await tools.SessionSend(${JSON.stringify({
          sessionId,
          replyTo: messageId,
          message: 'ACP reply in the Room',
        })}));`,
      );
      if (posted.kind !== 'posted') throw Error('ACP agent did not reply in the Room');
      await record('room_replied');
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-schedule') {
      const task = await codeResult(
        'text(await tools.ScheduledTask(' +
          JSON.stringify({
            request: {
              mode: 'create',
              title: 'ACP wake-up',
              intentBody: `MAKA_EXTERNAL_CASE ${JSON.stringify({ label: 'ACP-wake', session: job.session })}`,
              timezone: 'UTC',
              schedule: { kind: 'once', runAt: Date.now() + 4000 },
            },
          }) +
          '))',
      );
      if (!task.taskId) throw Error('ScheduledTask omitted the automation ID');
      await record('scheduled', { thread, taskId: task.taskId, promptId: id });
      return;
    }
    if (job.label === 'ACP-goal') {
      const goal = await codeResult(
        'text(await tools.CreateGoal(' +
          JSON.stringify({
            objective: `MAKA_EXTERNAL_CASE ${JSON.stringify({ label: 'ACP-goal-resumed' })}`,
          }) +
          '))',
      );
      if (goal.current?.status !== 'active') throw Error('CreateGoal did not arm the current run');
      await record('goal_created', { thread, goalId: goal.current.id });
      return;
    }
    if (job.label === 'ACP-goal-resumed') {
      await codeResult(
        'text(await tools.GoalStatus(' +
          JSON.stringify({ status: 'achieved', note: 'The resumed ACP turn completed the Goal.' }) +
          '))',
      );
      await record('goal_achieved', { thread });
      return reply(id, { stopReason: 'end_turn' });
    }
    if (job.label === 'ACP-followup') {
      if (existsSync('restart-video.mp4')) {
        await readArchivedResult(JSON.parse(await readFile('pre-restart-archive.json', 'utf8')));
        const video = `data:video/mp4;base64,${await readFile('restart-video.mp4', 'base64')}`;
        const archived = await startArchivedResult(
          archiveCode + `video(${JSON.stringify(video)});`,
        );
        const parts = JSON.parse(await readCompactPages(archived));
        if (
          !parts.some((part) => part.text.endsWith(archivePayload)) ||
          !parts.some((part) =>
            /^\[Artifact ".+" \(video\/mp4\) is stored in this Session\.\]$/.test(part.text),
          )
        )
          throw Error('Mixed video archive did not retain the complete text and video reference');
        await record('restart_archives_verified');
      } else {
        await readArchivedResult(await startArchivedResult(archiveCode));
      }
      const png =
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=';
      const smallPngBuf = Buffer.from(png, 'base64');
      await writeFile('read-fixture.png', smallPngBuf);
      const padData = Buffer.concat([Buffer.from('pad\0'), Buffer.alloc(16000, 0x41)]);
      const padChunk = Buffer.alloc(12 + padData.length);
      padChunk.writeUInt32BE(padData.length, 0);
      padChunk.write('tEXt', 4, 'ascii');
      padData.copy(padChunk, 8);
      padChunk.writeUInt32BE(
        crc32(padChunk.subarray(4, 8 + padData.length)) >>> 0,
        8 + padData.length,
      );
      const bigPngBuf = Buffer.concat([
        smallPngBuf.subarray(0, smallPngBuf.length - 12),
        padChunk,
        smallPngBuf.subarray(smallPngBuf.length - 12),
      ]);
      const bigPng = bigPngBuf.toString('base64');
      await writeFile('big-fixture.png', bigPngBuf);
      for (const [body, images] of [
        ["'short media output'", [['big-fixture.png', bigPng]]],
        [
          "'m'.repeat(12000)",
          [
            ['read-fixture.png', png],
            ['big-fixture.png', bigPng],
          ],
        ],
      ]) {
        const result = await callTool('exec', {
          code:
            `text(${body});` +
            images
              .map(([path]) => `image(await tools.Read({ path: ${JSON.stringify(path)} }));`)
              .join(''),
          yield_time_ms: 10000,
        });
        const actual = result.content.filter((part) => part.type === 'image');
        if (
          actual.length !== images.length ||
          actual.some(
            (part, index) => part.mimeType !== 'image/png' || part.data !== images[index][1],
          )
        )
          throw Error('Read did not preserve the original PNG bytes');
        const text = result.content[0]?.text;
        if (images.length === 1) {
          const inline = result.content
            .filter((part) => part.type === 'text')
            .map((part) => part.text)
            .join('\n');
          if (
            !inline.includes('short media output') ||
            inline.includes('maka.archived_tool_result')
          )
            throw Error(
              `Expected short text with the native image inline: ${diagnosticText(inline)}`,
            );
        } else {
          const archived = JSON.parse(text);
          if (archived.kind !== 'maka.archived_tool_result' || !archived.page.next)
            throw Error('Expected an archived continuation for oversized mixed output');
          if ((await readCompactPages(archived)).match(/\[Artifact /g)?.length !== images.length)
            throw Error('Expected media artifact references in the archived output');
        }
      }
      await event('session/update', {
        sessionId: thread,
        update: {
          sessionUpdate: 'agent_message_chunk',
          content: { type: 'text', text: 'ACP follow-up final reply' },
        },
      });
    }
    if (job.label === 'ACP-followup' || job.label === 'ACP-wake')
      return reply(id, { stopReason: 'end_turn' });
    return;
  }
  if (method === 'session/cancel' && params.sessionId === thread) {
    if (['ACP-handoff', 'ACP-manual'].includes(job.label))
      return record('cancel_pending', { thread });
    if (job.label === 'ACP-baka-cancel' || job.label === 'ACP-baka-ack-cancel') {
      await record('cancel');
      return reply(turn, { stopReason: 'cancelled', usage: sleepUsage });
    }
    return reply(turn, { stopReason: 'cancelled' });
  }
  if (method === 'session/close' && params.sessionId === thread) {
    if (job?.label === 'ACP-stuck-close') return record('close_pending');
    if (job?.label?.startsWith('ACP-delayed-close')) {
      closeRequest = id;
      return record('close_pending');
    }
    await reply(id, {});
    finished = true;
    socket.end(() => process.exit(0));
    return;
  }
  throw Error(`Unexpected ACP request ${method}`);
}

let requests = Promise.resolve();
createInterface({ input: process.stdin }).on('line', (line) => {
  requests = requests
    .then(async () => {
      const { id, method, params = {} } = JSON.parse(line);
      await record('method', { method });
      if (antigravity) return acp(id, method, params);
      if (method === 'initialize') return reply(id, { userAgent: 'owned-codex-upstream' });
      if (method === 'initialized') return;
      const stateDir =
        process.env.FAKE_STATE_DIR ??
        process.env.HOME ??
        process.env.USERPROFILE ??
        process.env.TMPDIR;
      if (method === 'thread/start' || method === 'thread/resume') {
        if (thread) throw Error('Second thread');
        if (
          method === 'thread/resume' &&
          stateDir &&
          existsSync(join(stateDir, 'lock-thread-' + params.threadId))
        ) {
          return send({
            jsonrpc: '2.0',
            id,
            error: {
              code: -32600,
              message: `thread ${params.threadId} already has an active writer`,
            },
          });
        }
        thread = method === 'thread/resume' ? params.threadId : randomUUID();
        mcp = params.config.mcp_servers.maka;
        await reply(id, {
          thread: { id: thread },
          model: params.model,
          approvalPolicy: 'never',
          sandbox: { type: 'dangerFullAccess' },
        });
        if (method === 'thread/resume') await tokenUsage('previous-turn', 10);
        return;
      }
      if (method === 'thread/name/set') {
        if (params.threadId !== thread || typeof params.name !== 'string')
          throw Error('Invalid thread/name/set');
        await record('thread_name_set', { thread, name: params.name });
        return reply(id, {});
      }
      if (method === 'threadSection/list') {
        const sectionsPath = stateDir ? join(stateDir, 'fake-codex-sections.json') : null;
        let data = [];
        if (sectionsPath && existsSync(sectionsPath)) {
          try {
            data = JSON.parse(await readFile(sectionsPath, 'utf8'));
          } catch {
            data = [];
          }
        }
        return reply(id, { data, nextCursor: null });
      }
      if (method === 'threadSection/create') {
        if (typeof params.name !== 'string' || !params.name)
          throw Error('Invalid threadSection/create');
        const delayMs = Number(process.env.FAKE_SECTION_CREATE_DELAY_MS ?? '0');
        if (delayMs > 0) await new Promise((resolve) => setTimeout(resolve, delayMs));
        const sectionsPath = stateDir ? join(stateDir, 'fake-codex-sections.json') : null;
        let data = [];
        if (sectionsPath && existsSync(sectionsPath)) {
          try {
            data = JSON.parse(await readFile(sectionsPath, 'utf8'));
          } catch {
            data = [];
          }
        }
        const section = { id: randomUUID(), name: params.name, appearance: null };
        data.push(section);
        if (sectionsPath) await writeFile(sectionsPath, JSON.stringify(data));
        await record('thread_section_create', { sectionId: section.id, name: section.name });
        return reply(id, { section });
      }
      if (method === 'thread/section/move') {
        if (params.threadId !== thread || typeof params.sectionId !== 'string')
          throw Error('Invalid thread/section/move');
        await record('thread_section_move', { thread, sectionId: params.sectionId });
        return reply(id, {});
      }
      if (method === 'thread/inject_items') {
        if (params.threadId !== thread) throw Error('Wrong instruction thread');
        return reply(id, {});
      }
      if (method === 'turn/start') {
        if (turn || params.threadId !== thread) throw Error('Duplicate or wrong turn');
        const text = params.input.find((part) => part.type === 'text').text;
        job = submittedJob(text);
        if (
          !['A', 'B', 'C', 'D', 'E', 'F', 'lost-wait', 'Baka-sleep', 'Baka-sleep-empty'].includes(
            job.label,
          )
        )
          throw Error('Unknown test scenario');
        turn = randomUUID();
        await reply(id, { turn: { id: turn } });
        await record('started', { thread, turn });
        if (job.label === 'lost-wait') {
          await initializeTools();
          const result = await callTool('exec', {
            code: 'await new Promise(resolve => setTimeout(resolve, 60000));',
            yield_time_ms: 50,
          });
          const { cell_id } = JSON.parse(result.content[0].text.split('\n')[0]);
          await record('ready', { thread, turn, cell_id });
          return callTool('wait', { cell_id, yield_time_ms: 60000 }).catch(bridgeClosed);
        }
        if (job.effect) await hostEffect();
        await writeFile('direct-write-' + job.label, job.label);
        const checkpoint = 'bound:' + thread + ':' + turn;
        await event('item/completed', {
          threadId: thread,
          turnId: turn,
          item: { type: 'agentMessage', id: 'answer-' + turn, text: checkpoint },
        });
        await record('ready', { thread, turn, checkpoint, text });
        if (job.label === 'Baka-sleep') {
          await initializeTools();
          const result = await callTool('sleep', {
            reply: { messageId: 'baka-codex-sleep', messages: [{ text: 'All done.' }] },
          });
          await record('slept', { text: result.content[0].text });
          return terminal('completed');
        }
        if (job.label === 'Baka-sleep-empty') {
          await initializeTools();
          const result = await callTool('sleep', {
            reply: { messageId: 'baka-codex-sleep-empty', messages: [{ text: 'All done.' }] },
          });
          await record('slept', { text: result.content[0].text });
          await event('item/started', {
            threadId: thread,
            turnId: turn,
            item: { type: 'agentMessage', id: 'msg-empty-' + turn, text: '' },
          });
          return;
        }
        return;
      }
      if (method === 'turn/interrupt') {
        if (params.threadId !== thread || params.turnId !== turn)
          throw Error('Interrupt crossed job boundary');
        await record('interrupt', { thread, turn });
        await reply(id, {});
        return terminal('interrupted');
      }
      throw Error('Unsupported method or duplicate submission');
    })
    .catch(fail);
});
let controls = Promise.resolve();
createInterface({ input: socket }).on('line', (line) => {
  controls = controls
    .then(async () => {
      const command = JSON.parse(line);
      if (command.action === 'exit') {
        finished = true;
        socket.end(() => process.exit(0));
        return;
      }
      if (
        command.action === 'root_reaped' &&
        ['C', 'ACP-original', 'lost-wait'].includes(job?.label) &&
        command.pid === rootPid &&
        !finished
      ) {
        finished = true;
        await record('root_gone', { thread, turn });
        if (antigravity) process.kill(process.pid, 'SIGKILL');
        socket.end(() => process.exit(0));
        return;
      }
      if (command.action === 'release_resume' && resumeRequest !== undefined)
        return reply(resumeRequest, {});
      if (command.action === 'release_close' && closeRequest !== undefined) {
        const id = closeRequest;
        closeRequest = undefined;
        await record('close_released');
        await reply(id, {});
        finished = true;
        socket.end(() => process.exit(0));
        return;
      }
      if (command.action === 'release_cancel' && ['ACP-handoff', 'ACP-manual'].includes(job?.label))
        return reply(turn, { stopReason: 'cancelled' });
      if (command.action === 'ack_sleep' && job?.label === 'ACP-baka-ack-cancel') {
        return event('session/update', {
          sessionId: thread,
          update: {
            sessionUpdate: 'tool_call_update',
            toolCallId: 'sleep-call-1',
            status: 'completed',
          },
        });
      }
      if (command.action === 'challenge' && job && !finished)
        return record('challenge', { nonce: command.nonce, thread, turn });
      if (
        command.action === 'complete' &&
        (['ACP-schedule', 'ACP-peer', 'ACP-child'].includes(job?.label) ||
          job?.label?.startsWith('ACP-delayed-close'))
      )
        return reply(command.promptId, { stopReason: 'end_turn' });
      if (command.action === 'complete' && ['B', 'D', 'E'].includes(job?.label))
        return terminal('completed');
      throw Error('Invalid controller action');
    })
    .catch(fail);
});
// Root EOF deliberately does not close native stdin. The held controller may
// notify this fake of its exact Root's reaped death, never publish a Domain ACK.
