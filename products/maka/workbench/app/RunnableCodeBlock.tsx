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

import { computed, effect, platform, Scroll, signal, Text, View } from 'nsh';
import {
  TextView,
  type TextViewCodeAction,
  type TextViewCodeActionEvent,
  type TextViewCodeBlock,
} from 'nsh/base';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import {
  codeBlockRunStore,
  codeRunActive,
  codeRunKey,
  formatCodeRunContinuation,
  isRunnableShellLanguage,
  type CodeRunStatus,
  type CodeRunTransport,
  type CodeRunView,
} from './codeBlockRun';
import { terminalMutation, type Host } from './host';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlDisabledStyle,
  fontWeights,
  lineWidth,
  quietFocusStyle,
  radius,
} from './ui';

function completedOutcome<T>(
  outcome: { kind: 'completed'; value: T } | { kind: 'failed'; message: string },
): T {
  if (outcome.kind === 'failed') throw new Error(outcome.message);
  return outcome.value;
}

function terminalTransport(host: Host, sessionId: string): CodeRunTransport {
  return {
    async start(command: string) {
      const scope = host.session(sessionId);
      const outcome = await terminalMutation(scope, 'start', { sessionId, command });
      return completedOutcome(outcome);
    },
    async watch(ref: string) {
      const opened = await host.subscribe('terminal', 'watch', { sessionId, ref });
      return {
        async next() {
          const outcome = await opened.next();
          if (!outcome) return null;
          if (outcome.kind === 'failed') return { kind: 'failed', message: outcome.message };
          return { kind: 'update', value: outcome.value };
        },
        close: () => opened.close(),
      };
    },
    async stop(ref: string) {
      const scope = host.session(sessionId);
      const outcome = await terminalMutation(scope, 'stop', { sessionId, ref });
      return completedOutcome(outcome).resource;
    },
  };
}

function statusLabel(status: CodeRunStatus): string {
  switch (status) {
    case 'starting':
      return tr('Starting');
    case 'running':
      return tr('Running');
    case 'completed':
      return tr('Completed');
    case 'failed':
      return tr('Failed');
    case 'timed_out':
      return tr('Timed out');
    case 'cancelled':
      return tr('Stopped');
    case 'orphaned':
      return tr('Outcome unknown');
    case 'error':
      return tr('Failed');
  }
}

function statusColor(view: CodeRunView): string {
  if (view.status === 'error' || view.status === 'failed' || view.status === 'timed_out')
    return C.danger;
  if (view.status === 'orphaned') return C.warning;
  if (view.status === 'cancelled') return C.warning;
  if (view.status === 'completed' && view.exitCode !== null && view.exitCode !== 0) return C.danger;
  if (view.status === 'completed') return C.success;
  return C.secondary;
}

function statusDetail(view: CodeRunView): string {
  const parts = [];
  if (view.exitCode !== null) parts.push(tr('Exit {code}', { code: String(view.exitCode) }));
  if (view.failure) parts.push(view.failure);
  if (view.error) parts.push(view.error);
  return parts.join(' · ');
}

const compactButtonStyle = () =>
  ({
    height: 24,
    minHeight: 24,
    paddingHorizontal: 8,
    paddingVertical: 0,
    borderRadius: radius(6),
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    flexShrink: 0,
  }) as const;

function OutputText(props: { text(): string; color(): string; userScroll(): void }) {
  return (
    <Scroll style={{ maxHeight: 220, minWidth: 0 }} onScrollIntent={() => props.userScroll()}>
      <Text style={[{ ...codeTextStyle, color: props.color() }, { userSelect: 'text' }]}>
        {props.text()}
      </Text>
    </Scroll>
  );
}

function CodeRunPanel(props: {
  view(): CodeRunView;
  sent(): boolean;
  stop(): void;
  continueRun(): void;
  canContinue(): boolean;
  userScroll(): void;
}) {
  const current = () => props.view();
  const active = () => codeRunActive(current().status);
  const detail = () => statusDetail(current());
  return (
    <View
      style={{
        borderTopWidth: lineWidth(),
        borderColor: C.line,
        paddingHorizontal: 12,
        paddingVertical: 10,
        gap: 8,
        backgroundColor: C.card,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Text
            style={{
              ...captionTextStyle,
              color: statusColor(current()),
              fontWeight: fontWeights.medium,
              userSelect: 'none',
              flexShrink: 0,
            }}
          >
            {statusLabel(current().status)}
          </Text>
          <If when={detail() !== ''}>
            <Text
              style={[
                { ...captionTextStyle, color: C.muted, userSelect: 'none' },
                { minWidth: 0, flexShrink: 1 },
              ]}
            >
              {detail()}
            </Text>
          </If>
        </View>
        <If when={active()}>
          <Button
            accessibilityLabel={tr('Stop')}
            disabled={!current().ref || current().stopping}
            onPress={() => props.stop()}
            surface="subtle"
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
            style={compactButtonStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Stop')}
            </Text>
          </Button>
        </If>
        <If when={!active() && props.canContinue()}>
          <Button
            accessibilityLabel={tr('Continue')}
            disabled={props.sent()}
            onPress={() => props.continueRun()}
            surface="subtle"
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
            style={compactButtonStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Continue')}
            </Text>
          </Button>
        </If>
      </View>
      <If when={current().stdout !== ''}>
        <View style={{ gap: 4, minWidth: 0 }}>
          <Text style={{ ...captionTextStyle, color: C.muted, userSelect: 'none' }}>
            {tr('Stdout')}
          </Text>
          <OutputText
            text={() => current().stdout}
            color={() => C.secondary}
            userScroll={props.userScroll}
          />
        </View>
      </If>
      <If when={current().stderr !== ''}>
        <View style={{ gap: 4, minWidth: 0 }}>
          <Text style={{ ...captionTextStyle, color: C.muted, userSelect: 'none' }}>
            {tr('Stderr')}
          </Text>
          <OutputText
            text={() => current().stderr}
            color={() => C.warning}
            userScroll={props.userScroll}
          />
        </View>
      </If>
      <If
        when={
          !active() &&
          current().status !== 'error' &&
          current().stdout === '' &&
          current().stderr === ''
        }
      >
        <Text style={{ ...captionTextStyle, color: C.muted, userSelect: 'none' }}>
          {tr('No output recorded.')}
        </Text>
      </If>
      <If when={current().stdoutTruncated || current().stderrTruncated}>
        <Text style={{ ...captionTextStyle, color: C.warning, userSelect: 'none' }}>
          {tr('The recorded process output is truncated.')}
        </Text>
      </If>
      <If when={current().redacted}>
        <Text style={{ ...captionTextStyle, color: C.warning, userSelect: 'none' }}>
          {tr('The Host redacted parts of this recorded output.')}
        </Text>
      </If>
    </View>
  );
}

export function RunnableCodeBlock(props: {
  block(): TextViewCodeBlock;
  sessionId: string;
  host: Host | null;
  scope: string;
  color(): string;
  corner: number;
  selectable: boolean;
  userScroll(): void;
  continueCommand?(prompt: string): boolean;
}) {
  const key = computed(() => {
    const block = props.block();
    return codeRunKey(props.scope, block.language, block.code);
  });
  const view = signal<CodeRunView | null>(codeBlockRunStore.get(key()));
  const sent = signal(false);

  effect(() => {
    const currentKey = key();
    view.set(codeBlockRunStore.get(currentKey));
    sent.set(false);
    return codeBlockRunStore.subscribe(currentKey, () =>
      view.set(codeBlockRunStore.get(currentKey)),
    );
  });

  const executable = () =>
    props.host !== null &&
    platform.idiom !== 'terminal' &&
    platform.os !== 'web' &&
    props.block().code.trim() !== '' &&
    isRunnableShellLanguage(props.block().language);

  const fullStyles = () => codeBlockStyles(props.color(), props.corner);
  const nestedStyles = () => {
    const styles = codeBlockStyles(props.color(), props.corner);
    return {
      ...styles,
      codeBlock: {
        ...styles.codeBlock,
        borderWidth: 0,
        borderRadius: 0,
        backgroundColor: 'transparent',
      },
    };
  };

  const start = () => {
    const host = props.host;
    if (!host || !executable()) return;
    const block = props.block();
    if (!isRunnableShellLanguage(block.language)) return;
    const currentKey = key();
    if (
      codeBlockRunStore.run(currentKey, {
        command: block.code,
        language: block.language,
        transport: terminalTransport(host, props.sessionId),
      })
    )
      sent.set(false);
  };

  const action = (event: TextViewCodeActionEvent) => {
    if (event.id === 'run') start();
  };

  const canContinue = () => Boolean(props.continueCommand) && view() !== null;
  const continueRun = () => {
    const current = view();
    if (!current || codeRunActive(current.status) || !props.continueCommand || sent()) return;
    if (props.continueCommand(formatCodeRunContinuation(current))) sent.set(true);
  };

  const blockView = (wrapped: boolean) => (
    <TextView
      document={{
        blocks: [
          {
            type: 'codeBlock',
            language: props.block().language,
            meta: props.block().meta,
            code: props.block().code,
            wrap: props.block().wrap,
          },
        ],
      }}
      selectable={props.selectable}
      labels={{ copied: tr('Copied') }}
      renderCodeBlockAction={(item: TextViewCodeAction) => <CodeBlockAction action={item} />}
      codeBlockActions={codeBlockActions({ run: wrapped && executable() })}
      onCodeBlockAction={action}
      styles={wrapped ? nestedStyles() : fullStyles()}
    />
  );

  return (
    <If when={executable()} else={blockView(false)}>
      <View
        style={{
          borderRadius: radius(props.corner),
          borderWidth: lineWidth(),
          borderColor: C.line,
          backgroundColor: C.card,
          overflow: 'hidden',
          minWidth: 0,
        }}
      >
        {blockView(true)}
        <If when={view() !== null}>
          <CodeRunPanel
            view={() => view()!}
            sent={sent}
            stop={() => codeBlockRunStore.stop(key())}
            continueRun={continueRun}
            canContinue={canContinue}
            userScroll={props.userScroll}
          />
        </If>
      </View>
    </If>
  );
}
