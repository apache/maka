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

import { platform, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import {
  buildChoiceRespondInput,
  canSubmitChoice,
  createChoiceDraft,
  formatChoiceResolutionSummary,
  mapBotChoiceErrorKey,
  setChoiceNote,
  toggleChoiceOption,
  type BotChoiceDraft,
  type BotChoicePromptLike,
  type BotChoiceRespondInput,
  type BotChoiceRespondResultLike,
} from './botChoicesCore';
import { ChoiceIndicator } from './ChoiceIndicator';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  actionFocusStyle,
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  cardFocusStyle,
  controlStyle,
  fontWeights,
  inputBorderRadius,
  inputTextStyle,
  layered,
  lineWidth,
  radius,
} from './ui';

export type BotChoiceSubmitHandler = (
  input: BotChoiceRespondInput,
) => Promise<BotChoiceRespondResultLike>;

export function BotChoiceCard(props: {
  sessionId?: string;
  sequence: number;
  choices: () => BotChoicePromptLike;
  onSubmit?: BotChoiceSubmitHandler;
}) {
  const draft = signal<BotChoiceDraft>(createChoiceDraft());
  const submitting = signal(false);
  const errorKey = signal<ReturnType<typeof mapBotChoiceErrorKey> | null>(null);

  const isTerminal = () => platform.idiom === 'terminal';
  const resolution = () => props.choices().resolution ?? null;
  const readOnly = () => !props.sessionId || !props.onSubmit;
  const controlsDisabled = () => submitting() || readOnly();
  const modeLabel = () =>
    props.choices().mode === 'single' ? tr('Single choice') : tr('Multiple choice');

  const canConfirm = () =>
    Boolean(!controlsDisabled() && canSubmitChoice(props.choices(), draft()));

  const onToggleOption = (optionId: string) => {
    if (controlsDisabled() || resolution()) return;
    errorKey.set(null);
    draft.set(toggleChoiceOption(props.choices(), draft(), optionId));
  };

  const onConfirm = async () => {
    if (submitting() || !props.sessionId || !props.onSubmit) return;
    const payload = buildChoiceRespondInput(
      props.sessionId,
      props.sequence,
      props.choices(),
      draft(),
    );
    if (!payload) return;
    submitting.set(true);
    errorKey.set(null);
    try {
      const result = await props.onSubmit(payload);
      if (result.kind === 'rejected') {
        errorKey.set(mapBotChoiceErrorKey(result.reason));
      }
    } catch (reason) {
      errorKey.set(mapBotChoiceErrorKey(reason));
    } finally {
      submitting.set(false);
    }
  };

  return (
    <If
      when={resolution()}
      else={
        <View
          style={{
            alignSelf: 'stretch',
            backgroundColor: C.card,
            borderWidth: lineWidth(),
            borderColor: C.line,
            borderRadius: radius(8),
            padding: isTerminal() ? 8 : 12,
            gap: isTerminal() ? 6 : 10,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'flex-start',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <Text
              style={{
                ...bodyTextStyle,
                color: C.text,
                fontWeight: fontWeights.semibold,
                flex: 1,
                flexShrink: 1,
              }}
            >
              {props.choices().prompt}
            </Text>
            <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
              {`#${props.choices().id} · ${modeLabel()}`}
            </Text>
          </View>

          <View style={{ gap: isTerminal() ? 4 : 6 }}>
            <Each of={props.choices().options} key={(option) => option.id}>
              {(option) => {
                const selected = () => draft().selectedIds.includes(option().id);
                return (
                  <Button
                    accessibilityLabel={option().label}
                    selected={selected()}
                    disabled={controlsDisabled()}
                    onPress={() => onToggleOption(option().id)}
                    style={{
                      alignSelf: 'stretch',
                      flexDirection: 'row',
                      alignItems: 'flex-start',
                      gap: 10,
                      paddingHorizontal: isTerminal() ? 6 : 10,
                      paddingVertical: isTerminal() ? 4 : 8,
                      borderRadius: radius(6),
                      borderWidth: lineWidth(),
                      borderColor: selected() ? C.accent : C.line,
                      backgroundColor: selected() ? layered(C.card, 'selected') : C.background,
                    }}
                    surface="filled"
                    fill={selected() ? layered(C.card, 'selected') : C.background}
                    focusVisibleStyle={cardFocusStyle()}
                  >
                    <View style={{ paddingTop: isTerminal() ? 0 : 2 }}>
                      <ChoiceIndicator
                        kind={props.choices().mode === 'single' ? 'radio' : 'checkbox'}
                        checked={selected()}
                        disabled={controlsDisabled()}
                      />
                    </View>
                    <View style={{ flex: 1, flexShrink: 1, gap: 2 }}>
                      <Text style={{ ...bodyTextStyle, color: C.text }}>{option().label}</Text>
                      <If when={Boolean(option().description?.trim())}>
                        <Text style={{ ...captionTextStyle, color: C.secondary }}>
                          {option().description!}
                        </Text>
                      </If>
                    </View>
                  </Button>
                );
              }}
            </Each>
          </View>

          <If when={Boolean(props.choices().allowOther) && !readOnly()}>
            <Input
              value={draft().note}
              placeholder={tr('Add a note (optional)')}
              disabled={controlsDisabled()}
              readonly={controlsDisabled()}
              onChange={({ value }) => {
                if (controlsDisabled()) return;
                errorKey.set(null);
                draft.set(setChoiceNote(draft(), value));
              }}
              onSubmit={() => {
                if (canConfirm()) void onConfirm();
              }}
              style={{
                ...inputTextStyle,
                alignSelf: 'stretch',
                minHeight: isTerminal() ? 24 : 32,
                paddingHorizontal: 10,
                paddingVertical: isTerminal() ? 2 : 6,
                borderRadius: inputBorderRadius(),
                borderWidth: lineWidth(),
                borderColor: C.line,
                backgroundColor: C.background,
                color: C.text,
              }}
            />
          </If>

          <If when={!readOnly()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <View style={{ flex: 1, flexShrink: 1 }}>
                <If when={errorKey() !== null}>
                  <Text style={{ ...captionTextStyle, color: C.danger }}>{tr(errorKey()!)}</Text>
                </If>
              </View>
              <Button
                accessibilityLabel={tr('Submit decision')}
                disabled={!canConfirm()}
                onPress={() => void onConfirm()}
                style={{
                  ...controlStyle(),
                  paddingHorizontal: 12,
                  backgroundColor: canConfirm() ? C.action : C.card,
                  borderWidth: lineWidth(),
                  borderColor: canConfirm() ? C.action : C.line,
                }}
                surface={canConfirm() ? 'action' : 'filled'}
                fill={canConfirm() ? C.action : C.card}
                focusVisibleStyle={canConfirm() ? actionFocusStyle() : cardFocusStyle()}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    fontWeight: fontWeights.semibold,
                    color: canConfirm() ? C.onAction : C.muted,
                  }}
                >
                  {submitting() ? tr('Submitting…') : tr('Confirm')}
                </Text>
              </Button>
            </View>
          </If>
        </View>
      }
    >
      {() => {
        const settled = resolution()!;
        const hasSelectedLabels = settled.selectedLabels.some((label) => label.trim().length > 0);
        const summary = formatChoiceResolutionSummary(settled);
        const note = settled.note?.trim() ?? '';
        return (
          <View
            style={{
              alignSelf: 'stretch',
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.line,
              borderRadius: radius(8),
              paddingHorizontal: isTerminal() ? 8 : 12,
              paddingVertical: isTerminal() ? 6 : 10,
              gap: 4,
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  flex: 1,
                  flexShrink: 1,
                }}
              >
                <Icon name="check" color={C.accentText} />
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.secondary,
                    fontWeight: fontWeights.medium,
                    flexShrink: 1,
                  }}
                >
                  {props.choices().prompt}
                </Text>
              </View>
              <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                {`#${props.choices().id} · ${tr('Decided')}`}
              </Text>
            </View>
            <If when={hasSelectedLabels}>
              <Text style={{ ...bodyTextStyle, color: C.text }}>
                {`${tr('Selected')}: ${summary}`}
              </Text>
            </If>
            <If when={note.length > 0}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {`${tr('Note')}: ${note}`}
              </Text>
            </If>
          </View>
        );
      }}
    </If>
  );
}
