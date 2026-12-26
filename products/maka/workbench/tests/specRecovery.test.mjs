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
import {
  buildSpecRetryFollowUp,
  createSpecRetryState,
  SpecSession,
  specReplyExcerpt,
  splitSpecMarkdown,
  summarizeSpecErrorReason,
} from '../app/spec/session.ts';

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
  assert.equal(session.ingest('   ', true).kind, 'loading');
  assert.equal(session.ingest('   ', false).reason, 'Empty spec block');
});

test('completed frames require referenced children and slots and accept the entire catalog', () => {
  const session = new SpecSession();
  for (const [type, { example }] of Object.entries(specComponentDefinitions)) {
    const frame = session.ingest(
      JSON.stringify({ root: 'x', elements: { x: { type, props: example, children: [] } } }),
      false,
    );
    assert.equal(frame.kind, 'ready', type);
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

test('buildSpecRetryFollowUp sanitizes diagnostics to plain text and disambiguates multi-card replies', () => {
  const noisy =
    'Invalid visible condition: {"path":"/x","eq":1,"schema":{"type":"object"}}\nSecond line with details';
  assert.equal(summarizeSpecErrorReason(noisy), 'Invalid visible condition');

  const markdownInjection =
    'Unknown component "[click](https://evil.example) `Chart`" on element "x"\nSee https://docs.example';
  assert.equal(
    summarizeSpecErrorReason(markdownInjection),
    'Unknown component "click Chart" on element "x"',
  );
  const prompt = buildSpecRetryFollowUp(markdownInjection);
  assert.doesNotMatch(prompt, /https?:\/\//);
  assert.doesNotMatch(prompt, /\[.*\]\(/);
  assert.doesNotMatch(prompt, /```/);

  const huge = 'invalid line: ' + 'x'.repeat(2000);
  const capped = summarizeSpecErrorReason(huge);
  assert.equal(capped.length <= 160, true);
  assert.equal(capped.endsWith('…'), true);

  assert.equal(
    buildSpecRetryFollowUp('   '),
    'The previous interface failed to render. Please regenerate it as a valid `spec` block.',
  );
  assert.equal(
    buildSpecRetryFollowUp('Missing /root', { format: (summary) => `ERR:${summary}` }),
    'ERR:Missing /root',
  );

  // Two broken spec cards in one reply produce distinct target prompts, and excerpt skips spec JSON.
  const multiReply = [
    'Q4 revenue summary [details](https://example.com)',
    '```spec',
    '{"broken": 1}',
    '```',
    '```spec',
    '{"broken": 2}',
    '```',
  ].join('\n');
  const specSegments = splitSpecMarkdown(multiReply).filter((s) => s.kind === 'spec');
  assert.equal(specSegments.length, 2);
  const firstPrompt = buildSpecRetryFollowUp('Malformed spec patch at line 1', {
    target: { index: specSegments[0].slot + 1, count: specSegments.length },
  });
  const secondPrompt = buildSpecRetryFollowUp('Malformed spec patch at line 1', {
    target: { index: specSegments[1].slot + 1, count: specSegments.length },
  });
  assert.notEqual(firstPrompt, secondPrompt);
  assert.match(firstPrompt, /#1 of 2/);
  assert.match(secondPrompt, /#2 of 2/);

  assert.equal(specReplyExcerpt(multiReply, 'fallback'), 'Q4 revenue summary details');
  assert.equal(specReplyExcerpt('```spec\n{"broken":1}\n```', 'fallback'), 'fallback');
});

test('createSpecRetryState hides retry when unavailable and blocks duplicate in-flight sends', async () => {
  const readOnly = createSpecRetryState({ reason: () => 'Missing /root' });
  assert.equal(readOnly.canRetry(), false);
  assert.equal(await readOnly.trigger(), false);

  let writable = false;
  let externalBusy = false;
  const sent = [];
  const busyStates = [];
  let pending = null;

  const retry = createSpecRetryState({
    reason: () => 'Malformed spec patch at line 2',
    retrySpec: {
      canSend: () => writable,
      busy: () => externalBusy,
      send(prompt) {
        sent.push(prompt);
        pending = Promise.withResolvers();
        return pending.promise;
      },
    },
    onSubmittingChange: (submitting) => busyStates.push(submitting),
  });

  // Archived or disconnected session hides the action and ignores triggers.
  assert.equal(retry.canRetry(), false);
  assert.equal(await retry.trigger(), false);
  assert.deepEqual(sent, []);

  // Writable live session sends a single follow-up and blocks concurrent double-clicks.
  writable = true;
  assert.equal(retry.canRetry(), true);
  const first = retry.trigger();
  assert.equal(retry.busy(), true);
  assert.equal(await retry.trigger(), false);
  assert.equal(sent.length, 1);
  assert.match(sent[0], /Malformed spec patch at line 2/);

  pending.resolve(true);
  assert.equal(await first, true);
  assert.equal(retry.busy(), false);
  assert.deepEqual(busyStates, [true, false]);

  // External send-in-flight state also disables triggering until settled.
  externalBusy = true;
  assert.equal(retry.busy(), true);
  assert.equal(await retry.trigger(), false);
  assert.equal(sent.length, 1);
});

test('createSpecRetryState clears submitting state if send throws', async () => {
  const busyStates = [];
  const retry = createSpecRetryState({
    reason: () => 'Missing /root',
    retrySpec: {
      canSend: () => true,
      send: async () => {
        throw new Error('send failed');
      },
    },
    onSubmittingChange: (submitting) => busyStates.push(submitting),
  });

  await assert.rejects(retry.trigger(), /send failed/);
  assert.equal(retry.busy(), false);
  assert.deepEqual(busyStates, [true, false]);
});
