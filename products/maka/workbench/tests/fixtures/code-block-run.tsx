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

import { mount, signal, Text, View } from 'nsh';
import type { ResourceUpdate } from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { MarkdownBody } from '../../app/MarkdownBody';
import type { Row } from '../../app/history';
import { Button, captionTextStyle, C } from '../../app/ui';

const sessionId = 'session-run';

const outcome = <T,>(value: T) => ({ kind: 'completed' as const, value });

function makeUpdate(
  ref: string,
  command: string,
  status: ResourceUpdate['result']['status'],
  stdout = '',
  exitCode?: number,
): ResourceUpdate {
  return {
    sessionId,
    ownership: { kind: 'local' },
    correlation: {},
    visibility: 'user',
    initiator: 'user',
    result: {
      kind: 'shell_run',
      ref,
      mode: 'pipes',
      status,
      cwd: '/workspace',
      cmd: command,
      startedAt: 1,
      updatedAt: 2,
      revision: 1,
      ...(exitCode === undefined ? {} : { exitCode }),
      output: {
        mode: 'pipes',
        stdout,
        stderr: '',
        stdoutTruncated: false,
        stderrTruncated: false,
        redacted: false,
      },
    },
  };
}

function stream<T>() {
  const values: T[] = [];
  let receive: ((value: T | null) => void) | undefined;
  return {
    next() {
      if (values.length) return Promise.resolve(values.shift()!);
      return new Promise<T | null>((resolve) => {
        receive = resolve;
      });
    },
    emit(value: T) {
      if (receive) {
        receive(value);
        receive = undefined;
      } else values.push(value);
    },
    async close() {
      receive?.(null);
      receive = undefined;
    },
  };
}

type Watch = ReturnType<typeof stream<object>>;

const watchCount = signal(0);
let nextRef = 0;
let currentRef = '';
let currentCommand = '';
let currentWatch: Watch | null = null;
const updates = new Map<string, ResourceUpdate>();

const host = {
  session() {
    return {
      async terminal(method: string, input: { sessionId: string; command?: string; ref?: string }) {
        let value: unknown;
        if (method === 'start') {
          const ref = `run-${++nextRef}`;
          currentRef = ref;
          currentCommand = input.command ?? '';
          const running = makeUpdate(ref, currentCommand, 'running', 'hello\n');
          updates.set(ref, running);
          value = outcome(running);
        } else if (method === 'stop') {
          const ref = input.ref ?? currentRef;
          const stopped = makeUpdate(ref, currentCommand, 'cancelled', 'hello\n');
          updates.set(ref, stopped);
          value = outcome({ applied: true, resource: stopped });
        } else {
          throw new Error(`Unexpected terminal mutation: ${method}`);
        }
        return {
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: { kind: 'returned', result: { kind: 'success', value } },
            },
          },
        };
      },
    };
  },
  async subscribe(service: string, method: string, input: { sessionId: string; ref: string }) {
    if (service !== 'terminal' || method !== 'watch') {
      throw new Error(`Unexpected subscription: ${service}.${method}`);
    }
    const watch = stream<object>();
    currentWatch = watch;
    watchCount.set(watchCount() + 1);
    const current = updates.get(input.ref);
    if (current) watch.emit(outcome(current));
    return {
      next: () => watch.next(),
      close: () => watch.close(),
    };
  },
} as unknown as Host;

const markdown = [
  'Run this:',
  '',
  '```bash',
  'echo hello',
  '```',
  '',
  'Not a shell:',
  '',
  '```python',
  'print("hi")',
  '```',
].join('\n');

const row: Row = {
  key: 'msg-run',
  messageId: 'msg-run',
  role: 'assistant',
  field: 'body',
  text: markdown,
  prefix: true,
  closedAt: 1,
};

function Harness() {
  const prompt = signal('');
  const finish = () => {
    if (!currentWatch || !currentRef) return;
    const completed = makeUpdate(currentRef, currentCommand, 'completed', 'hello\n', 0);
    updates.set(currentRef, completed);
    currentWatch.emit(outcome(completed));
  };
  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 16, gap: 12, backgroundColor: C.background }}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button accessibilityLabel="Finish run" onPress={finish} style={{ height: 28 }}>
            <Text style={{ ...captionTextStyle, color: C.text }}>Finish run</Text>
          </Button>
        </View>
        <MarkdownBody
          sessionId={sessionId}
          row={() => row}
          sourceId="msg-run"
          openLink={async () => {}}
          userScroll={() => {}}
          runCodeBlocks
          continueCommand={(text) => {
            prompt.set(text);
            return true;
          }}
        />
        <Text testID="watch-count" style={{ ...captionTextStyle, color: C.text }}>
          {`watch-${watchCount()}`}
        </Text>
        <Text testID="run-prompt" style={{ ...captionTextStyle, color: C.text }}>
          {prompt() || 'no prompt'}
        </Text>
      </View>
    </HostProvider>
  );
}

mount(() => <Harness />);
