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

import { cleanup, mount, Scroll, setColorScheme, signal, Text, View } from 'nsh';

import type { Row } from '../../app/history';
import { AgentLoader, ThinkingPeek, WaitIndicator, type AgentLoaderState } from '../../app/Loading';
import { MarkdownBody } from '../../app/MarkdownBody';
import { SideHeader } from '../../app/SideQuestionCard';
import { StreamText } from '../../app/StreamText';
import { Button, C, captionTextStyle, codeTextStyle, fontWeights, radius } from '../../app/ui';

const THINKING_CHUNKS = [
  'Inspecting TextView incremental parser and pacing buffer... ',
  '检查 CJK 单字切分与闭合标点绑定，确保不拆行也不破坏已有选区。 ',
  'Confirming Soft edge OKLab blend and Decode width-matched stand-ins.',
];

const ANSWER_CHUNKS = [
  'Streamed answers now glide in at a **steady pace** instead of jerking ',
  'between bursts and stalls. 中文内容会按单字带闭合标点顺滑出现，',
  '不会因为短语切分把 `3.14` 或 `1,000` 拆碎。\n\n',
  '```ts\nconst target = Math.max(0.4 * speed, backlog / 0.4);\nrate += (target - rate) * Math.min(1, dt * 5);\n```\n\n',
  '| Surface | Effect | Unit |\n| --- | --- | --- |\n| Chat | Blur in | Word |\n| Thinking | Soft edge | Letter |\n| Terminal | Decode | Letter |',
];

const TERMINAL_CHUNKS = [
  '$ cargo test -p nsh-base text_view\n',
  'running 279 tests ... ok (0.18s)\n',
  'build_id=9f4a7c15 ratio=3.14159 settled=true\n',
];

function StreamRevealDemo() {
  const dark = signal(false);
  const waiting = signal(false);
  const thinkingText = signal('');
  const answerText = signal('');
  const answerStreaming = signal(false);
  const terminalText = signal('');
  const terminalRunning = signal(false);
  const titleText = signal('');
  const suggestionText = signal('');
  const showFirstReply = signal(false);
  const firstReplyText = signal('');
  const firstReplyStreaming = signal(false);
  const showSecondReply = signal(false);
  const secondReplyText = signal('');
  const secondReplyStreaming = signal(false);
  const sideTitle = signal('Side question');
  const waitInstant = signal(false);
  const loaderState = signal<AgentLoaderState>('thinking');
  const softEdgeMd = signal('');
  const softEdgeStreaming = signal(false);
  const timers: ReturnType<typeof setTimeout>[] = [];

  const clearTimers = () => {
    while (timers.length) clearTimeout(timers.pop()!);
  };
  cleanup(clearTimers);

  const schedule = (ms: number, fn: () => void) => {
    timers.push(setTimeout(fn, ms));
  };

  const startFullReplay = () => {
    clearTimers();
    waiting.set(true);
    thinkingText.set('');
    answerText.set('');
    answerStreaming.set(true);
    terminalText.set('');
    terminalRunning.set(false);
    titleText.set('');
    suggestionText.set('');

    // First chunk arrives after 2.4s so the wait figure stays visible well past the 300ms skip threshold.
    schedule(2400, () => {
      waiting.set(false);
      thinkingText.set(THINKING_CHUNKS[0]!);
    });
    schedule(2850, () => thinkingText.set(THINKING_CHUNKS[0]! + THINKING_CHUNKS[1]!));
    schedule(3300, () => thinkingText.set(THINKING_CHUNKS.join('')));

    // Uneven bursty chunks for main Markdown answer.
    schedule(2700, () => answerText.set(ANSWER_CHUNKS[0]!));
    schedule(3350, () => answerText.set(ANSWER_CHUNKS.slice(0, 2).join('')));
    schedule(3650, () => answerText.set(ANSWER_CHUNKS.slice(0, 3).join('')));
    schedule(4400, () => answerText.set(ANSWER_CHUNKS.slice(0, 4).join('')));
    schedule(5100, () => {
      answerText.set(ANSWER_CHUNKS.join(''));
      answerStreaming.set(false);
    });

    // Terminal pipes output with Decode / Letter.
    schedule(3200, () => {
      terminalRunning.set(true);
      terminalText.set(TERMINAL_CHUNKS[0]!);
    });
    schedule(3900, () => terminalText.set(TERMINAL_CHUNKS.slice(0, 2).join('')));
    schedule(4600, () => {
      terminalText.set(TERMINAL_CHUNKS.join(''));
      terminalRunning.set(false);
    });

    // Generated title and suggested reply with Rise / Phrase.
    schedule(5400, () => {
      titleText.set('Smooth Paced AI Streaming');
      suggestionText.set('Show how reduced motion behaves on this answer.');
    });
  };

  const startFastWaitTest = () => {
    clearTimers();
    waiting.set(true);
    answerText.set('');
    answerStreaming.set(true);
    // First chunk lands within 120ms (< 300ms threshold): wait figure must be skipped.
    schedule(120, () => {
      waiting.set(false);
      answerText.set('Instant reply.');
      answerStreaming.set(false);
    });
  };

  const toggleTheme = () => {
    const next = !dark();
    dark.set(next);
    setColorScheme(next ? 'dark' : 'light');
  };

  const startOwnerHandoffTest = () => {
    clearTimers();
    showFirstReply.set(true);
    firstReplyText.set('First reply streaming body');
    firstReplyStreaming.set(true);
    showSecondReply.set(true);
    secondReplyText.set('Start ');
    secondReplyStreaming.set(true);
    schedule(80, () => {
      secondReplyText.set('Start remaining content should finish after owner handoff!');
    });
    schedule(160, () => {
      secondReplyStreaming.set(false);
    });
    schedule(200, () => {
      showFirstReply.set(false);
    });
  };

  const startCodeFenceLiveTest = () => {
    clearTimers();
    answerStreaming.set(true);
    answerText.set('Intro\n\n```rs\nlet x = 1;\n```\n\nAfter fence visible while open');
  };

  const startLivePauseAndEmojiTest = () => {
    clearTimers();
    terminalRunning.set(true);
    terminalText.set('booting...\n');
    schedule(80, () => terminalText.set('booting...\nlistening port 8000\n'));
    thinkingText.set('A');
    schedule(80, () => thinkingText.set('ABCDEF🔍!'));
  };

  const triggerSideTitleReplace = () => {
    sideTitle.set('Title changes');
  };

  const startWaitReentryTest = () => {
    clearTimers();
    waitInstant.set(true);
    schedule(80, () => waitInstant.set(false));
    schedule(160, () => waitInstant.set(true));
  };

  const startSoftEdgeAsyncTest = () => {
    clearTimers();
    softEdgeStreaming.set(true);
    softEdgeMd.set(
      '思考异步解析验证一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥',
    );
    schedule(900, () => {
      softEdgeMd.set(
        '思考异步解析验证一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥追加尾字',
      );
    });
  };

  const cycleLoaderStates = () => {
    clearTimers();
    loaderState.set('thinking');
    schedule(150, () => loaderState.set('working'));
    schedule(300, () => loaderState.set('waiting'));
    schedule(450, () => loaderState.set('error'));
    schedule(700, () => loaderState.set('done'));
  };

  const softEdgeRow = (): Row => ({
    key: 'soft-edge-thinking',
    messageId: 'soft-edge-msg',
    role: 'thinking',
    field: 'thinking',
    text: softEdgeMd(),
    prefix: true,
    closedAt: softEdgeStreaming() ? null : 1,
  });

  const firstRow = (): Row => ({
    key: 'first-reply',
    messageId: 'first-msg',
    role: 'assistant',
    field: 'body',
    text: firstReplyText(),
    prefix: true,
    closedAt: firstReplyStreaming() ? null : 1,
  });

  const secondRow = (): Row => ({
    key: 'second-reply',
    messageId: 'second-msg',
    role: 'assistant',
    field: 'body',
    text: secondReplyText(),
    prefix: true,
    closedAt: secondReplyStreaming() ? null : 1,
  });

  const row = (): Row => ({
    key: 'demo-answer',
    messageId: 'demo-msg',
    role: 'assistant',
    field: 'body',
    text: answerText(),
    prefix: true,
    closedAt: answerStreaming() ? null : 1,
  });

  return (
    <View style={{ flex: 1, backgroundColor: C.panel, padding: 24, gap: 16 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
        }}
      >
        <View style={{ flex: 1, minWidth: 0 }}>
          <StreamText
            text={() => titleText() || 'Maka Streaming Text'}
            effect="rise"
            unit="phrase"
            fontSize={16}
            color={() => C.text}
            style={{ fontSize: 16, lineHeight: 22, fontWeight: fontWeights.semibold }}
          />
        </View>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button
            accessibilityLabel="Replay stream"
            onPress={startFullReplay}
            style={{
              paddingHorizontal: 10,
              paddingVertical: 6,
              borderRadius: radius(8),
              backgroundColor: C.card,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>Replay</Text>
          </Button>
          <Button
            accessibilityLabel="Fast first chunk"
            onPress={startFastWaitTest}
            style={{
              paddingHorizontal: 10,
              paddingVertical: 6,
              borderRadius: radius(8),
              backgroundColor: C.card,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>Fast</Text>
          </Button>
          <Button
            accessibilityLabel="Toggle dark mode"
            onPress={toggleTheme}
            style={{
              paddingHorizontal: 10,
              paddingVertical: 6,
              borderRadius: radius(8),
              backgroundColor: C.card,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>{dark() ? 'Light' : 'Dark'}</Text>
          </Button>
          <Button accessibilityLabel="Owner handoff" onPress={startOwnerHandoffTest}>
            <Text style={captionTextStyle}>Handoff</Text>
          </Button>
          <Button accessibilityLabel="Live code fence" onPress={startCodeFenceLiveTest}>
            <Text style={captionTextStyle}>Fence</Text>
          </Button>
          <Button accessibilityLabel="Live pause and emoji" onPress={startLivePauseAndEmojiTest}>
            <Text style={captionTextStyle}>PauseEmoji</Text>
          </Button>
          <Button accessibilityLabel="Replace side title" onPress={triggerSideTitleReplace}>
            <Text style={captionTextStyle}>SideTitle</Text>
          </Button>
          <Button accessibilityLabel="Wait reentry" onPress={startWaitReentryTest}>
            <Text style={captionTextStyle}>WaitReentry</Text>
          </Button>
          <Button accessibilityLabel="SoftEdge async" onPress={startSoftEdgeAsyncTest}>
            <Text style={captionTextStyle}>SoftAsync</Text>
          </Button>
          <Button accessibilityLabel="Cycle loader" onPress={cycleLoaderStates}>
            <Text style={captionTextStyle}>CycleLoader</Text>
          </Button>
        </View>
      </View>

      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 16 }}>
        <WaitIndicator active={waiting} />
        <WaitIndicator active={waitInstant} skipDelayMs={0} label={() => 'Reentry thinking'} />
        <View role="status" style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <AgentLoader state={loaderState} size={20} />
          <Text style={captionTextStyle}>{`Loader: ${loaderState()}`}</Text>
        </View>
        <If when={softEdgeMd().length > 0}>
          <MarkdownBody
            row={softEdgeRow}
            sourceId="soft-edge-source"
            sessionId="demo-session"
            compact
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <SideHeader title={sideTitle} close={() => {}} />
        <If when={showFirstReply()}>
          <MarkdownBody
            row={firstRow}
            sourceId="first-source"
            sessionId="demo-session"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={showSecondReply()}>
          <MarkdownBody
            row={secondRow}
            sourceId="second-source"
            sessionId="demo-session"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>

        <If when={thinkingText().length > 0}>
          <View style={{ padding: 12, borderRadius: radius(10), backgroundColor: C.card, gap: 4 }}>
            <Text
              style={{ ...captionTextStyle, color: C.secondary, fontWeight: fontWeights.medium }}
            >
              Thinking · Soft edge / Letter
            </Text>
            <ThinkingPeek text={thinkingText} inset={0} />
          </View>
        </If>

        <If when={answerText().length > 0}>
          <View style={{ gap: 6 }}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>Assistant · Blur in / Word</Text>
            <MarkdownBody
              row={row}
              sourceId="demo-source"
              sessionId="demo-session"
              openLink={async () => {}}
              userScroll={() => {}}
            />
          </View>
        </If>

        <If when={terminalText().length > 0}>
          <View style={{ padding: 12, borderRadius: radius(10), backgroundColor: C.card, gap: 6 }}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>Terminal · Decode / Letter</Text>
            <StreamText
              text={terminalText}
              active={terminalRunning}
              effect="decode"
              unit="letter"
              color={() => C.text}
              style={{ ...codeTextStyle, userSelect: 'text' }}
            />
          </View>
        </If>

        <If when={suggestionText().length > 0}>
          <View style={{ padding: 10, borderRadius: radius(10), backgroundColor: C.card, gap: 4 }}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              Suggested follow-up · Rise / Phrase
            </Text>
            <StreamText
              text={suggestionText}
              effect="rise"
              unit="phrase"
              color={() => C.secondary}
              style={captionTextStyle}
            />
          </View>
        </If>
      </Scroll>
    </View>
  );
}

mount(() => <StreamRevealDemo />);
