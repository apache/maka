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

import { cleanup, platform, signal, Text, token, View, type ViewRef } from 'nsh';
import { Input } from 'nsh/base';
import type { AgentQuestionItem } from '../bridge';
import { formatCount, tr } from '../locale';
import {
  questionAnswer,
  type QuestionAnswer,
  type QuestionValue,
  type QuestionValues,
} from '../questionAnswer';
import { hapticSelection } from '../state/preferences';
import { spacing, type } from '../theme/tokens';
import { ActionButton } from './ActionButton';
import { Button } from './Button';
import { Icon } from './Icon';
import { GroupDivider, GroupRow } from './InsetGroup';

export function questionDraft(onFocusChange?: (field: symbol, focused: boolean) => void) {
  const answers = signal<QuestionValues>({});
  const composing = signal<ReadonlySet<number>>(new Set());
  return {
    onFocusChange,
    answers,
    answer: (count: number) => questionAnswer(count, answers(), composing()),
    isComposing: (index: number) => composing().has(index),
    endComposition: () => composing.set(new Set()),
    setComposing(index: number, active: boolean) {
      composing.update((previous) => {
        const next = new Set(previous);
        if (active) next.add(index);
        else next.delete(index);
        return next;
      });
    },
    set(index: number, value: QuestionValue) {
      answers.update((previous) => ({ ...previous, [index]: value }));
    },
  };
}

export function QuestionFields(props: {
  headingRef?: (node: ViewRef) => void;
  questions: AgentQuestionItem[];
  busy: boolean;
  draft: ReturnType<typeof questionDraft>;
  surface?: 'grouped';
}) {
  cleanup(props.draft.endComposition);
  const focus = props.draft.onFocusChange;
  const ios = platform.os === 'ios';
  const fieldValue = (index: number) => {
    const answer = props.draft.answers()[index];
    if (typeof answer === 'string') return ios ? '' : answer;
    return answer?.custom ?? '';
  };
  const grouped = () => props.surface === 'grouped';
  const disabled = (index: number) => props.busy || props.draft.isComposing(index);
  const choose = (index: number, value: string | null) => {
    if (disabled(index) || props.draft.answers()[index] === value) return;
    props.draft.set(index, value);
    hapticSelection();
  };
  return (
    <View style={{ paddingHorizontal: grouped() ? spacing.pageX : 0, gap: 12 }}>
      <Each of={props.questions} key={(_, index) => index}>
        {(question, index) => {
          const field = Symbol();
          if (focus) cleanup(() => focus(field, false));
          return (
            <View
              testID="question-fields"
              style={{
                backgroundColor: token(grouped() ? 'surface' : 'inline-card'),
                borderRadius: spacing.groupRadius,
                borderCurve: 'continuous',
                overflow: 'hidden',
              }}
            >
              <View style={{ padding: spacing.pageX, gap: 4 }}>
                <If when={props.questions.length > 1}>
                  <Text style={{ ...type.caption, color: token('glass-muted') }}>
                    {formatCount(index() + 1) + ' / ' + formatCount(props.questions.length)}
                  </Text>
                </If>
                <Text
                  ref={(node) => {
                    if (index() === 0) props.headingRef?.(node);
                  }}
                  role="header"
                  style={{ ...type.headline, color: token('foreground') }}
                >
                  {question().question}
                </Text>
              </View>
              <View style={{ backgroundColor: token(grouped() ? 'surface' : 'inline-command') }}>
                <Each of={question().options} key={(option) => option.label}>
                  {(option) => (
                    <>
                      <GroupDivider inset={spacing.pageX} />
                      <Button
                        accessibilityLabel={option().label}
                        accessibilityHint={option().description}
                        selected={props.draft.answers()[index()] === option().label}
                        disabled={disabled(index())}
                        onPress={() => choose(index(), option().label)}
                        class="active:bg-row-pressed disabled:opacity-45"
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 12,
                          paddingHorizontal: spacing.pageX,
                          paddingVertical: 10,
                          minHeight: spacing.rowMinHeight,
                        }}
                      >
                        <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                          <Text style={{ ...type.body, color: token('foreground') }}>
                            {option().label}
                          </Text>
                          <If when={option().description}>
                            <Text style={{ ...type.footnote, color: token('glass-muted') }}>
                              {option().description}
                            </Text>
                          </If>
                        </View>
                        <View style={{ width: 18 }}>
                          <If when={props.draft.answers()[index()] === option().label}>
                            <Icon name="check" color={token('glass-accent')} size={18} />
                          </If>
                        </View>
                      </Button>
                    </>
                  )}
                </Each>
              </View>
              <GroupDivider inset={spacing.pageX} />
              <View
                style={{
                  paddingHorizontal: spacing.pageX,
                  paddingVertical: 12,
                  gap: 6,
                  ...(ios ? { minHeight: spacing.rowMinHeight, justifyContent: 'center' } : {}),
                }}
              >
                <If when={!ios}>
                  <Text style={{ ...type.footnote, color: token('glass-muted') }}>
                    {tr('Write your own answer')}
                  </Text>
                </If>
                <Input
                  hitSlop={ios ? { top: 12, bottom: 12 } : undefined}
                  placeholder={ios ? tr('Write your own answer') : undefined}
                  accessibilityLabel={question().question + ' · ' + tr('Write your own answer')}
                  value={fieldValue(index())}
                  multiline
                  onFocus={focus ? () => focus(field, true) : undefined}
                  onBlur={focus ? () => focus(field, false) : undefined}
                  disabled={props.busy}
                  onChange={({ value }) => {
                    if (!props.busy) props.draft.set(index(), ios ? { custom: value } : value);
                  }}
                  onCompositionChange={({ composing }) =>
                    props.draft.setComposing(index(), composing)
                  }
                  style={{
                    ...type.body,
                    color: token('foreground'),
                    ...(ios
                      ? {
                          maxHeight: 220,
                          backgroundColor: 'transparent',
                          placeholderColor: token('muted-foreground'),
                        }
                      : {
                          minHeight: spacing.rowMinHeight,
                          backgroundColor: token(grouped() ? 'grouped-bg' : 'inline-command'),
                          borderRadius: 8,
                          paddingHorizontal: 10,
                          paddingVertical: 6,
                        }),
                  }}
                />
              </View>
              <GroupDivider inset={spacing.pageX} />
              <GroupRow
                title={tr('Skip')}
                tone="primary"
                accessibilityLabel={tr('Skip') + ' · ' + question().question}
                disabled={disabled(index())}
                selected={props.draft.answers()[index()] === null}
                trailing={
                  <If when={props.draft.answers()[index()] === null}>
                    <Icon name="check" color={token('glass-accent')} size={18} />
                  </If>
                }
                onPress={() => choose(index(), null)}
              />
            </View>
          );
        }}
      </Each>
    </View>
  );
}

export function QuestionSubmit(props: {
  draft: ReturnType<typeof questionDraft>;
  count: number;
  busy: boolean;
  compact?: boolean;
  submit: (answer: QuestionAnswer) => void;
}) {
  const answer = () => (props.busy ? null : props.draft.answer(props.count));
  return (
    <ActionButton
      title={tr('Submit Answer')}
      variant="glassPrimary"
      compact={props.compact}
      minHeight={props.compact ? spacing.rowMinHeight : spacing.buttonMinHeight}
      disabled={!answer()}
      onPress={() => {
        const payload = answer();
        if (payload) props.submit(payload);
      }}
    />
  );
}

export function QuestionForm(props: {
  headingRef: (node: ViewRef) => void;
  insetSubmit: boolean;
  draft: ReturnType<typeof questionDraft>;
  questions: AgentQuestionItem[];
  busy: boolean;
  submit: (answer: QuestionAnswer) => void;
}) {
  return (
    <View style={{ gap: 12 }}>
      <QuestionFields
        headingRef={props.headingRef}
        questions={props.questions}
        busy={props.busy}
        draft={props.draft}
      />
      <View
        style={
          props.insetSubmit
            ? { paddingHorizontal: spacing.pageX, paddingBottom: spacing.pageX }
            : undefined
        }
      >
        <QuestionSubmit
          draft={props.draft}
          count={props.questions.length}
          busy={props.busy}
          submit={props.submit}
        />
      </View>
    </View>
  );
}
