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
import { specComponentDefinitions } from '../app/spec/catalog.ts';
import { repairContext, repairSpec, validateRepair } from '../app/spec/repair.ts';
import { SpecSession, splitSpecMarkdown } from '../app/spec/session.ts';

const text = { type: 'Text', props: { text: 'done' }, children: [] };
const json = JSON.stringify({ root: 'x', elements: { x: text } });
const root = '{"op":"add","path":"/root","value":"x"}';
const element = JSON.stringify({ op: 'add', path: '/elements/x', value: text });
const patches = [root, element].join('\n');

test('streaming defers errors until completion and tracks the first malformed patch across chunks', () => {
  const session = new SpecSession();
  const prefix = [root, '', '// comment', 'broken', ''].join('\n');
  assert.equal(session.ingest(prefix, true).kind, 'loading');
  const continued = prefix + element + '\nbad tail';
  assert.equal(session.ingest(continued, true).kind, 'ready');
  assert.match(session.ingest(continued, false).reason, /line 4\b/);
  assert.match(session.ingest(patches + '\nbad tail', false).reason, /line 3\b/);
  assert.equal(session.ingest(patches, false).kind, 'ready');
  const unknown = json.replace('Text', 'Unknown');
  assert.equal(session.ingest(unknown, true).kind, 'loading');
  assert.match(session.ingest(unknown, false).reason, /Unknown/);
});

test('completed frames require referenced children and slots but accept the entire catalog', () => {
  const session = new SpecSession();
  for (const [type, { example }] of Object.entries(specComponentDefinitions)) {
    const frame = session.ingest(
      JSON.stringify({ root: 'x', elements: { x: { type, props: example, children: [] } } }),
      false,
    );
    assert.equal(frame.kind, 'ready', type);
    validateRepair(frame.spec);
  }
  for (const refs of [{ children: ['absent'] }, { slots: { footer: ['absent'] } }]) {
    const incomplete = JSON.stringify({
      root: 'x',
      elements: { x: { type: 'Card', props: {}, ...refs } },
    });
    assert.equal(session.ingest(incomplete, true).kind, 'ready');
    assert.match(session.ingest(incomplete, false).reason, /absent/);
  }
});

function list() {
  return {
    root: 'card',
    state: { rows: [{ n: 1 }] },
    elements: {
      card: {
        type: 'Card',
        props: {},
        children: ['row'],
        repeat: { statePath: '/rows' },
        slots: { header: ['title'] },
      },
      title: {
        type: 'Text',
        props: {
          text: {
            $cond: { $state: '/formValidation/valid' },
            $then: { $state: '/optional' },
            $else: 'Enter a value',
          },
        },
      },
      row: { type: 'Card', props: {}, slots: { footer: ['slider'] } },
      slider: { type: 'Slider', props: { value: { $bindItem: 'n' } } },
    },
  };
}

test('repeat scope flows through descendants, including their slots, but excludes the container and its own slots', () => {
  const spec = list();
  const frame = new SpecSession().ingest(JSON.stringify(spec), false);
  assert.equal(frame.kind, 'ready');
  validateRepair(frame.spec);
  spec.elements.card.slots.footer = ['slider'];
  assert.throws(() => validateRepair(spec), /repeat/i);
  const container = list();
  container.elements.card.props.title = { $bindItem: 'n' };
  assert.throws(() => validateRepair(container), /repeat/i);
  const sibling = list();
  sibling.root = 'stack';
  sibling.elements.stack = { type: 'Stack', props: {}, children: ['card', 'slider'] };
  assert.throws(() => validateRepair(sibling), /repeat/i);
});

test('literal examples are content, malformed expressions remain errors', () => {
  const literal = 'echo ${HOME} {{name}}';
  for (const [type, props] of Object.entries({
    Markdown: { content: literal },
    Text: { text: literal },
    Callout: { content: literal },
    Table: { columns: ['Example'], rows: [[literal]] },
  })) {
    validateRepair({ root: 'x', elements: { x: { type, props } } });
  }
  for (const value of [{ $bindState: 'n' }, { $math: 'multiply', a: 1 }, { $template: 123 }]) {
    assert.throws(() =>
      validateRepair({ root: 'x', elements: { x: { type: 'Metric', props: { value } } } }),
    );
  }
});

test('repair uses only the request and adjacent text, including a custom block inside Markdown', () => {
  const before = 'a'.repeat(900) + 'near';
  const after = 'then' + 'b'.repeat(900);
  const segments = splitSpecMarkdown([before, '```spec', 'bad', '```', after].join('\n'));
  const request = 'c'.repeat(2200);
  assert.deepEqual(repairContext(segments, 's:0', request), {
    request: request.slice(0, 2000),
    before: (before + '\n').slice(-800).trim(),
    after: after.slice(0, 800),
  });
  const nested = splitSpecMarkdown('Intro\n> ```spec\n> broken\n> ```\nAfter');
  assert.deepEqual(repairContext(nested, 'm:0', 'Ask', 'broken\n'), {
    request: 'Ask',
    before: 'Intro',
    after: 'After',
  });
});

function finished(text, cleanupError = null) {
  const result = { kind: 'success', value: { text, finishReason: 'stop' } };
  const reply = { receipt: { kind: 'recorded', outcome: { kind: 'returned', result } } };
  return { kind: 'finished', reply, cleanupError };
}

function sample(beginSample, signal = new AbortController().signal) {
  return repairSpec({ beginSample }, 'session', 'broken', 'invalid', undefined, signal);
}

test('repair accepts one raw or fenced JSON/JSONL response with surrounding prose', async () => {
  const read = (response) => sample(async () => ({ next: async () => finished(response) }));
  assert.equal(await read(json), json);
  assert.equal(await read('Here is the result:\n' + json + '\nDone.'), json);
  assert.equal(await read(patches), patches);
  assert.equal(await read('Here:\n' + patches + '\nDone.'), patches);
  assert.equal(await read('~~~jsonl\r\n' + patches + '\r\n~~~'), patches);
  const truncated = patches + '\n{"op":';
  assert.equal(new SpecSession().ingest(await read(truncated), false).kind, 'error');
  for (const lang of ['spec', 'JSON', 'jsonl', '']) {
    const body = lang === 'jsonl' ? patches : json;
    assert.equal(await read(['Here:', '```' + lang, body, '```', 'Done.'].join('\n')), body);
  }
  await assert.rejects(read(['```json', json, '```', '```spec', json, '```'].join('\n')));
  await assert.rejects(read('```json\n' + json));
});

test('cancellation drains progress and discards even a successful terminal result', async () => {
  const controller = new AbortController();
  const cancelled = Promise.withResolvers();
  const terminal = Promise.withResolvers();
  const readingTerminal = Promise.withResolvers();
  let progress = true;
  const pending = sample(
    async () => ({
      cancel: cancelled.resolve,
      async next() {
        if (progress) {
          progress = false;
          await cancelled.promise;
          return { kind: 'progress', value: null };
        }
        readingTerminal.resolve();
        return terminal.promise;
      },
    }),
    controller.signal,
  );
  await Promise.resolve();
  controller.abort();
  await Promise.race([
    readingTerminal.promise,
    pending.then(() => assert.fail('returned before terminal')),
  ]);
  terminal.resolve(finished(json));
  assert.equal(await pending, null);
});

test('an abort while dispatch is pending still observes terminal cleanup failures', async () => {
  const controller = new AbortController();
  const cancelled = Promise.withResolvers();
  const pending = sample(
    async () => ({
      cancel: cancelled.resolve,
      async next() {
        await cancelled.promise;
        return finished(json, 'cleanup failed');
      },
    }),
    controller.signal,
  );
  controller.abort();
  await assert.rejects(pending, /cleanup failed/);
});
