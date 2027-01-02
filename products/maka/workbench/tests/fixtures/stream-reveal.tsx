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

import { cleanup, mount, Scroll, signal, Text, View } from 'nsh';

import type { Row } from '../../app/history';
import { AgentLoader, ThinkingPeek, WaitIndicator, type AgentLoaderState } from '../../app/Loading';
import { MarkdownBody } from '../../app/MarkdownBody';
import { SideHeader } from '../../app/SideQuestionCard';
import { StreamText } from '../../app/StreamText';
import { Button, FONT_SIZES, proportionalLineHeight, useResolvedTheme } from '@maka-agent/ui';
const captionTextStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: proportionalLineHeight(FONT_SIZES.secondary, useResolvedTheme().terminal),
});
const codeTextStyle = () => ({
  fontFamily: 'monospace',
  fontSize: FONT_SIZES.code,
  lineHeight: proportionalLineHeight(FONT_SIZES.code, useResolvedTheme().terminal),
});

const ANSWER_CHUNKS = [
  'Streamed answers glide in at a **steady pace**. 中文内容会按单字带闭合标点顺滑出现。\n\n',
  '```ts\nconst target = Math.max(0.4 * speed, backlog / 0.4);\n```\n\n',
  '| Surface | Effect |\n| --- | --- |\n| Chat | Blur in |',
];

function makeRow(
  key: string,
  text: string,
  streaming: boolean,
  field: 'body' | 'thinking' = 'body',
): Row {
  return {
    key,
    messageId: `msg-${key}`,
    role: field === 'thinking' ? 'thinking' : 'assistant',
    field,
    text,
    prefix: true,
    closedAt: streaming ? null : 1,
  };
}

function StreamRevealHarness() {
  const waiting = signal(false);
  const waitInstant = signal(false);
  const thinkingText = signal('');
  const answerText = signal('');
  const answerStreaming = signal(false);
  const terminalText = signal('');
  const terminalRunning = signal(false);
  const showFirstReply = signal(false);
  const firstReplyText = signal('');
  const firstReplyStreaming = signal(false);
  const showSecondReply = signal(false);
  const secondReplyText = signal('');
  const secondReplyStreaming = signal(false);
  const sideTitle = signal('Side question');
  const loaderState = signal<AgentLoaderState>('thinking');
  const softEdgeMd = signal('');
  const softEdgeStreaming = signal(false);
  const numberLiveText = signal('');
  const numberLiveStreaming = signal(false);
  const numberAppendVisible = signal(false);
  const numberAppendText = signal('');
  const numberAppendStreaming = signal(false);
  const numberHistoryText = signal('');
  const timers: ReturnType<typeof setTimeout>[] = [];

  const clearTimers = () => {
    while (timers.length) clearTimeout(timers.pop()!);
  };
  cleanup(clearTimers);
  const schedule = (ms: number, fn: () => void) => {
    timers.push(setTimeout(fn, ms));
  };

  const startReplay = () => {
    clearTimers();
    waiting.set(true);
    thinkingText.set('');
    answerText.set('');
    answerStreaming.set(true);
    terminalText.set('');
    terminalRunning.set(false);
    schedule(2400, () => {
      waiting.set(false);
      thinkingText.set('Inspecting TextView incremental parser... ');
    });
    schedule(2850, () =>
      thinkingText.set('Inspecting TextView incremental parser... 检查中文单字。'),
    );
    schedule(2700, () => answerText.set(ANSWER_CHUNKS[0]!));
    schedule(3650, () => answerText.set(ANSWER_CHUNKS.slice(0, 2).join('')));
    schedule(4500, () => {
      answerText.set(ANSWER_CHUNKS.join(''));
      answerStreaming.set(false);
    });
    schedule(3200, () => {
      terminalRunning.set(true);
      terminalText.set('$ cargo test\n');
    });
    schedule(4100, () => {
      terminalText.set('$ cargo test\nsettled=true\n');
      terminalRunning.set(false);
    });
  };

  const startFastWait = () => {
    clearTimers();
    waiting.set(true);
    answerText.set('');
    answerStreaming.set(true);
    schedule(120, () => {
      waiting.set(false);
      answerText.set('Instant reply.');
      answerStreaming.set(false);
    });
  };

  const startOwnerHandoff = () => {
    clearTimers();
    showFirstReply.set(true);
    firstReplyText.set('First ');
    firstReplyStreaming.set(true);
    showSecondReply.set(true);
    secondReplyText.set('Start ');
    secondReplyStreaming.set(true);
    schedule(20, () =>
      firstReplyText.set(
        'First reply keeps the shared stream clock subscribed as the initial host owner while streaming.',
      ),
    );
    schedule(80, () =>
      secondReplyText.set(
        'Start remaining content is long enough to still be pacing when the first host unmounts and must finish after owner handoff!',
      ),
    );
    schedule(160, () => secondReplyStreaming.set(false));
    schedule(200, () => showFirstReply.set(false));
  };

  const startCodeFenceLive = () => {
    clearTimers();
    answerStreaming.set(true);
    answerText.set('Intro\n\n');
    schedule(40, () =>
      answerText.set(
        'Intro\n\n```rs\nlet x = 1;\nlet y = x + 2;\n```\n\nAfter fence visible while open',
      ),
    );
  };

  const startLivePauseAndEmoji = () => {
    clearTimers();
    terminalRunning.set(true);
    terminalText.set('booting...\n');
    schedule(80, () => terminalText.set('booting...\nlistening port 8000\n'));
    thinkingText.set('A');
    schedule(80, () => thinkingText.set('ABCDEF🔍!'));
  };

  const startWaitReentry = () => {
    clearTimers();
    waitInstant.set(true);
    schedule(80, () => waitInstant.set(false));
    schedule(160, () => waitInstant.set(true));
  };

  const startSoftEdgeAsync = () => {
    clearTimers();
    softEdgeStreaming.set(true);
    softEdgeMd.set('思考：');
    schedule(40, () =>
      softEdgeMd.set(
        '思考：异步解析验证一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥',
      ),
    );
    schedule(1000, () =>
      softEdgeMd.set(
        '思考：异步解析验证一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥追加尾字',
      ),
    );
  };

  const cycleLoader = () => {
    clearTimers();
    loaderState.set('thinking');
    schedule(150, () => loaderState.set('working'));
    schedule(300, () => loaderState.set('waiting'));
    schedule(450, () => loaderState.set('error'));
    schedule(700, () => loaderState.set('done'));
  };

  const startSingleNumber = () => {
    clearTimers();
    numberHistoryText.set('1');
    numberLiveStreaming.set(true);
    numberLiveText.set('13');
    numberAppendVisible.set(true);
    numberAppendStreaming.set(true);
    numberAppendText.set('');
    schedule(40, () => numberAppendText.set('5'));
    schedule(120, () => {
      numberLiveStreaming.set(false);
      numberAppendStreaming.set(false);
    });
  };

  return (
    <View
      style={{
        flex: 1,
        backgroundColor: useResolvedTheme().colors.background,
        padding: 16,
        gap: 12,
      }}
    >
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button accessibilityLabel="Replay stream" onPress={startReplay}>
          <Text style={captionTextStyle()}>Replay</Text>
        </Button>
        <Button accessibilityLabel="Fast first chunk" onPress={startFastWait}>
          <Text style={captionTextStyle()}>Fast</Text>
        </Button>
        <Button accessibilityLabel="Owner handoff" onPress={startOwnerHandoff}>
          <Text style={captionTextStyle()}>Handoff</Text>
        </Button>
        <Button accessibilityLabel="Live code fence" onPress={startCodeFenceLive}>
          <Text style={captionTextStyle()}>Fence</Text>
        </Button>
        <Button accessibilityLabel="Live pause and emoji" onPress={startLivePauseAndEmoji}>
          <Text style={captionTextStyle()}>PauseEmoji</Text>
        </Button>
        <Button
          accessibilityLabel="Replace side title"
          onPress={() => sideTitle.set('Title changes')}
        >
          <Text style={captionTextStyle()}>SideTitle</Text>
        </Button>
        <Button accessibilityLabel="Wait reentry" onPress={startWaitReentry}>
          <Text style={captionTextStyle()}>WaitReentry</Text>
        </Button>
        <Button accessibilityLabel="SoftEdge async" onPress={startSoftEdgeAsync}>
          <Text style={captionTextStyle()}>SoftAsync</Text>
        </Button>
        <Button accessibilityLabel="Cycle loader" onPress={cycleLoader}>
          <Text style={captionTextStyle()}>CycleLoader</Text>
        </Button>
        <Button accessibilityLabel="Single number" onPress={startSingleNumber}>
          <Text style={captionTextStyle()}>Number</Text>
        </Button>
      </View>

      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 12 }}>
        <WaitIndicator active={waiting} />
        <WaitIndicator active={waitInstant} skipDelayMs={0} label={() => 'Reentry thinking'} />
        <SideHeader title={sideTitle} close={() => {}} />
        <View
          testID="loader-row"
          role="status"
          style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}
        >
          <AgentLoader state={loaderState} size={20} />
          <Text style={captionTextStyle()}>{`Loader: ${loaderState()}`}</Text>
        </View>
        <If when={showFirstReply()}>
          <MarkdownBody
            row={() => makeRow('first', firstReplyText(), firstReplyStreaming())}
            sourceId="first-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={showSecondReply()}>
          <MarkdownBody
            row={() => makeRow('second', secondReplyText(), secondReplyStreaming())}
            sourceId="second-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={softEdgeMd().length > 0}>
          <MarkdownBody
            row={() => makeRow('soft', softEdgeMd(), softEdgeStreaming(), 'thinking')}
            sourceId="soft-source"
            sessionId="demo"
            compact
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={thinkingText().length > 0}>
          <ThinkingPeek text={thinkingText} inset={0} />
        </If>
        <If when={numberHistoryText().length > 0}>
          <MarkdownBody
            row={() => makeRow('number-history', numberHistoryText(), false)}
            sourceId="number-history-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={numberLiveText().length > 0}>
          <MarkdownBody
            row={() => makeRow('number-live', numberLiveText(), numberLiveStreaming())}
            sourceId="number-live-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={numberAppendVisible()}>
          <MarkdownBody
            row={() => makeRow('number-append', numberAppendText(), numberAppendStreaming())}
            sourceId="number-append-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={answerText().length > 0}>
          <MarkdownBody
            row={() => makeRow('answer', answerText(), answerStreaming())}
            sourceId="demo-source"
            sessionId="demo"
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </If>
        <If when={terminalText().length > 0}>
          <StreamText
            text={terminalText}
            active={terminalRunning}
            color={() => useResolvedTheme().colors.text}
            style={{ ...codeTextStyle(), userSelect: 'text' }}
          />
        </If>
      </Scroll>
    </View>
  );
}

mount(() => <StreamRevealHarness />);
