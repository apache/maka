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
import {
  createStreamingDictationTracker,
  emptyLiveDictationPreview,
  elapsedDictationSeconds,
  joinDictationSegments,
  parseDictationStreamEvent,
  slicePreviewTailForViewport,
} from '../app/streamingDictationCore.ts';

test('the recording clock advances past two minutes and ten minutes', () => {
  assert.equal(elapsedDictationSeconds(5000, 126999), 121);
  assert.equal(elapsedDictationSeconds(5000, 606000), 601);
});

test('joinDictationSegments applies CJK and punctuation-aware spacing', () => {
  assert.equal(joinDictationSegments(['你好', '世界']), '你好世界');
  assert.equal(joinDictationSegments(['Hello', 'world']), 'Hello world');
  assert.equal(joinDictationSegments(['this', 'is']), 'this is');
  assert.equal(joinDictationSegments(['Hello', 'stream']), 'Hello stream');
  assert.equal(joinDictationSegments(['Hello', '!', 'Next.']), 'Hello! Next.');
  assert.equal(
    joinDictationSegments(['今天天气不错，', '我们出发吧。']),
    '今天天气不错，我们出发吧。',
  );
  assert.equal(joinDictationSegments(['你好', 'Rust', '代码']), '你好 Rust 代码');
  assert.equal(joinDictationSegments(['  ', '	']), '');
});

test('partial convergence separates stable prefix and unstable tail, then endpoint stitches multiple sentences', () => {
  const tracker = createStreamingDictationTracker();
  assert.deepEqual(tracker.snapshot(), emptyLiveDictationPreview());

  const s0 = tracker.applyRaw({
    seq: 1,
    type: 'session_started',
    engineId: 'whisper-base-int8',
    tier: 'fast_cpu',
    vadBackend: 'silero_v5',
    vadFallbackReason: null,
  });
  assert.equal(s0?.streaming, true);
  assert.equal(s0?.vadBackend, 'silero_v5');
  assert.equal(s0?.hasText, false);

  // First partial: all unstable
  const s1 = tracker.applyRaw({
    seq: 2,
    type: 'partial',
    stablePrefix: '',
    unstableTail: '今天天气',
    partialSeq: 1,
  });
  assert.equal(s1?.stableText, '');
  assert.equal(s1?.unstableTail, '今天天气');
  assert.equal(s1?.fullText, '今天天气');
  assert.equal(s1?.hasText, true);

  // Second partial: prefix stabilizes, tail advances
  const s2 = tracker.applyRaw({
    seq: 3,
    type: 'partial',
    stablePrefix: '今天天气',
    unstableTail: '不错',
    partialSeq: 2,
  });
  assert.equal(s2?.stableText, '今天天气');
  assert.equal(s2?.unstableTail, '不错');
  assert.equal(s2?.fullText, '今天天气不错');

  // Out-of-order / duplicate seq is ignored
  const stale = tracker.applyRaw({
    seq: 3,
    type: 'partial',
    stablePrefix: '',
    unstableTail: 'stale',
    partialSeq: 1,
  });
  assert.equal(stale?.fullText, '今天天气不错');

  // Endpoint 1 commits utterance 1 and resets unstable tail
  const s3 = tracker.applyRaw({
    seq: 4,
    type: 'endpoint',
    utteranceId: 1,
    text: '今天天气不错，',
    refined: false,
    startMs: 120,
    endMs: 1850,
  });
  assert.equal(s3?.stableText, '今天天气不错，');
  assert.equal(s3?.unstableTail, '');
  assert.equal(s3?.utteranceCount, 1);

  // Utterance 2 partial appends smoothly after utterance 1
  const s4 = tracker.applyRaw({
    seq: 5,
    type: 'partial',
    stablePrefix: '我们',
    unstableTail: '出发吧',
    partialSeq: 1,
  });
  assert.equal(s4?.stableText, '今天天气不错，我们');
  assert.equal(s4?.unstableTail, '出发吧');
  assert.equal(s4?.fullText, '今天天气不错，我们出发吧');

  // Final replaces preview authoritatively and suppresses late events
  const s5 = tracker.applyRaw({
    seq: 6,
    type: 'final',
    text: '今天天气不错，我们出发吧。',
    refined: false,
  });
  assert.equal(s5?.finalized, true);
  assert.equal(s5?.stableText, '今天天气不错，我们出发吧。');
  assert.equal(s5?.unstableTail, '');

  const postFinal = tracker.applyRaw({
    seq: 7,
    type: 'partial',
    stablePrefix: 'late',
    unstableTail: 'noise',
    partialSeq: 2,
  });
  assert.equal(postFinal?.fullText, '今天天气不错，我们出发吧。');
});

test('Latin streaming preserves word boundary space between stablePrefix and unstableTail', () => {
  const tracker = createStreamingDictationTracker();
  tracker.applyRaw({
    seq: 1,
    type: 'partial',
    stablePrefix: 'Ship the',
    unstableTail: 'release',
    partialSeq: 1,
  });
  assert.equal(tracker.snapshot().stableText, 'Ship the');
  assert.equal(tracker.snapshot().unstableTail, ' release');
  assert.equal(tracker.snapshot().fullText, 'Ship the release');

  // Trailing whitespace in stablePrefix must not produce a double space
  const trailingSpaceTracker = createStreamingDictationTracker();
  const snap = trailingSpaceTracker.applyRaw({
    seq: 1,
    type: 'partial',
    stablePrefix: 'hello ',
    unstableTail: 'world',
    partialSeq: 1,
  });
  assert.equal(snap?.stableText, 'hello ');
  assert.equal(snap?.unstableTail, 'world');
  assert.equal(snap?.fullText, 'hello world');
});

test('cancel and rollback clear all preview text and block late events', () => {
  const tracker = createStreamingDictationTracker();
  tracker.applyRaw({
    seq: 1,
    type: 'endpoint',
    utteranceId: 1,
    text: 'First sentence.',
    refined: false,
    startMs: 0,
    endMs: 900,
  });
  tracker.applyRaw({
    seq: 2,
    type: 'partial',
    stablePrefix: 'Second',
    unstableTail: 'draft',
    partialSeq: 1,
  });
  assert.equal(tracker.snapshot().hasText, true);

  const rolled = tracker.rollback();
  assert.equal(rolled.cancelled, true);
  assert.equal(rolled.hasText, false);
  assert.equal(rolled.stableText, '');
  assert.equal(rolled.unstableTail, '');
  assert.equal(rolled.fullText, '');

  // Late partial after rollback must not resurrect cancelled text
  const after = tracker.applyRaw({
    seq: 3,
    type: 'partial',
    stablePrefix: 'ghost',
    unstableTail: 'text',
    partialSeq: 2,
  });
  assert.equal(after?.hasText, false);
  assert.equal(after?.fullText, '');

  // Reset prepares cleanly for the next recording session
  const fresh = tracker.reset();
  assert.deepEqual(fresh, emptyLiveDictationPreview());
});

test('empty silence partials and malformed payloads do not pollute preview state', () => {
  assert.equal(parseDictationStreamEvent(null), null);
  assert.equal(parseDictationStreamEvent({ seq: 0, type: 'partial' }), null);
  assert.equal(parseDictationStreamEvent({ seq: 1, type: 'unknown_event' }), null);

  const tracker = createStreamingDictationTracker();
  assert.equal(tracker.applyRaw(null), null);
  tracker.applyRaw({
    seq: 1,
    type: 'partial',
    stablePrefix: '   ',
    unstableTail: ' 	 ',
    partialSeq: 1,
  });
  assert.equal(tracker.snapshot().hasText, false);
  assert.equal(tracker.snapshot().fullText, '');
});

test('maxChars ceiling clamps long transcripts from the oldest prefix while keeping live tail visible', () => {
  const tracker = createStreamingDictationTracker({ maxChars: 24 });
  tracker.applyRaw({
    seq: 1,
    type: 'endpoint',
    utteranceId: 1,
    text: 'This is a very long opening sentence',
    refined: false,
    startMs: 0,
    endMs: 2000,
  });
  const snap = tracker.applyRaw({
    seq: 2,
    type: 'partial',
    stablePrefix: 'still going',
    unstableTail: 'live tail',
    partialSeq: 1,
  });
  assert.equal(snap?.truncated, true);
  assert.ok(snap?.stableText.startsWith('…'));
  assert.equal(snap?.unstableTail, ' live tail');
  assert.ok((snap?.stableText.length ?? 0) + (snap?.unstableTail.length ?? 0) <= 24);
});

test('slicePreviewTailForViewport keeps live CJK and Latin unstableTail visible by trimming head', () => {
  const short = slicePreviewTailForViewport('今天天气', '不错', {
    widthPx: 396,
    fontSizePx: 13,
    maxLines: 2,
  });
  assert.equal(short.headTrimmed, false);
  assert.equal(short.stableText, '今天天气');
  assert.equal(short.unstableTail, '不错');

  // >60 CJK chars inside 396px × 2 lines capsule: trims oldest head, keeps live tail intact
  const longCjkStable =
    '这是一段非常长的连续中文口述内容，用于验证在用户持续说话超过六十个汉字之后，预览容器会从最旧的头部开始裁剪，绝不会把末尾正在实时识别的新词截断。';
  const liveCjkTail = '正在识别的最新结尾';
  const slicedCjk = slicePreviewTailForViewport(longCjkStable, liveCjkTail, {
    widthPx: 396,
    fontSizePx: 13,
    maxLines: 2,
  });
  assert.equal(slicedCjk.headTrimmed, true);
  assert.ok(slicedCjk.stableText.startsWith('…'));
  assert.ok(!slicedCjk.stableText.startsWith('……'));
  assert.equal(slicedCjk.unstableTail, liveCjkTail);
  assert.ok(slicedCjk.stableText.length < longCjkStable.length);

  // Long Latin transcript trims on word boundary and keeps unstableTail intact
  const longLatinStable =
    'We need to ensure that continuous live streaming dictation always keeps the latest spoken words anchored in view even when someone dictates multiple sentences in a single turn';
  const liveLatinTail = ' right now';
  const slicedLatin = slicePreviewTailForViewport(longLatinStable, liveLatinTail, {
    widthPx: 396,
    fontSizePx: 13,
    maxLines: 2,
  });
  assert.equal(slicedLatin.headTrimmed, true);
  assert.ok(slicedLatin.stableText.startsWith('…'));
  assert.equal(slicedLatin.unstableTail, liveLatinTail);
  assert.ok(slicedLatin.stableText.length < longLatinStable.length);

  // Word-boundary head trimming must advance to whitespace, never split on literal letter 's'
  const wordsWithS = 'alpha beta gamma delta epsilon six seven eight nine ten eleven twelve';
  const slicedS = slicePreviewTailForViewport(wordsWithS, ' tail', {
    widthPx: 200,
    fontSizePx: 13,
    maxLines: 2,
  });
  assert.equal(slicedS.headTrimmed, true);
  assert.ok(slicedS.stableText.startsWith('…'));
  assert.equal(slicedS.unstableTail, ' tail');
  const firstToken = slicedS.stableText.slice(1).split(' ')[0];
  assert.ok(
    wordsWithS.split(' ').includes(firstToken),
    `expected whole word after ellipsis, got "${firstToken}" in "${slicedS.stableText}"`,
  );
  assert.ok(!slicedS.stableText.startsWith('…ilon'));
  assert.ok(!slicedS.stableText.startsWith('…ix'));
});
