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

import { cleanup, signal, Text, token, View, type ViewRef } from 'nsh';
import { Input } from 'nsh/base';
import {
  canSubmitChoice,
  createChoiceDraft,
  formatChoiceResolutionSummary,
  mapBakaChoiceErrorKey,
  setChoiceNote,
  toggleChoiceOption,
} from '../../../workbench/app/bakaChoicesCore';
import { tr } from '../locale';
import { choiceRequest, type Choice } from '../state/bakaChoices';
import { settleBakaChoice } from '../state/sessions';
import { spacing, type } from '../theme/tokens';
import { ActionButton } from './ActionButton';
import type { PendingCardAnchor } from './ApprovalDeck';
import { Button } from './Button';
import { Icon } from './Icon';
import { GroupDivider } from './InsetGroup';

export function BakaChoiceCard(props: {
  rootId: string;
  sessionId: string;
  card: Choice & { generation: number };
  onAnchor?: (anchor: PendingCardAnchor) => void;
  onSettled: (generation: number, title: string, accepted: boolean) => void;
  disabled: boolean;
}) {
  const { rootId, sessionId, onSettled } = props;
  const { generation, choices } = props.card;
  const prompt = () => props.card.choices;
  const draft = signal(createChoiceDraft());
  const busy = signal(false);
  const composing = signal(false);
  const error = signal<ReturnType<typeof mapBakaChoiceErrorKey>>();
  let heading: ViewRef | undefined;
  let mounted = true;
  cleanup(() => {
    mounted = false;
  });
  const disabled = () => !mounted || props.disabled || busy();
  const act = async (action: 'submit' | 'dismiss') => {
    if (disabled() || composing()) return;
    const request = choiceRequest(sessionId, props.card, action === 'dismiss' ? action : draft());
    if (!request) return;
    busy.set(true);
    error.set(undefined);
    try {
      const result = await settleBakaChoice(rootId, generation, request);
      if (!result) return;
      if (result.kind === 'rejected') {
        if (mounted) error.set(mapBakaChoiceErrorKey(result));
        return;
      }
      const { resolution } = result;
      onSettled(
        generation,
        resolution.dismissedBy === 'system'
          ? tr('Expired')
          : resolution.dismissedBy
            ? tr('Request closed')
            : formatChoiceResolutionSummary(resolution, choices),
        !resolution.dismissedBy,
      );
    } catch (cause) {
      if (mounted) error.set(mapBakaChoiceErrorKey(cause));
    } finally {
      if (mounted) busy.set(false);
    }
  };
  return (
    <View
      onLayout={({ bounds }) => props.onAnchor?.({ top: bounds.origin.y, heading: () => heading })}
      style={{
        backgroundColor: token('inline-card'),
        borderRadius: spacing.groupRadius,
        overflow: 'hidden',
      }}
    >
      <View style={{ padding: spacing.pageX, gap: 4 }}>
        <Text style={{ ...type.caption, color: token('glass-muted') }}>
          {prompt().mode === 'multi' ? tr('Multiple choice') : tr('Single choice')}
        </Text>
        <Text ref={heading} role="header" style={{ ...type.headline, color: token('foreground') }}>
          {prompt().prompt}
        </Text>
      </View>
      <View style={{ backgroundColor: token('inline-command') }}>
        <Each of={prompt().options} key={(option) => option.id}>
          {(option) => (
            <>
              <GroupDivider inset={spacing.pageX} />
              <Button
                accessibilityLabel={option().label}
                accessibilityHint={option().description ?? undefined}
                selected={draft().selectedIds.includes(option().id)}
                disabled={disabled()}
                onPress={() => {
                  if (!disabled())
                    draft.update((value) => toggleChoiceOption(prompt(), value, option().id));
                }}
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
                  <Text style={{ ...type.body, color: token('foreground') }}>{option().label}</Text>
                  <If when={option().description}>
                    <Text style={{ ...type.footnote, color: token('glass-muted') }}>
                      {option().description}
                    </Text>
                  </If>
                </View>
                <If when={draft().selectedIds.includes(option().id)}>
                  <Icon name="check" color={token('glass-accent')} size={18} />
                </If>
              </Button>
            </>
          )}
        </Each>
      </View>
      <View style={{ padding: spacing.pageX, gap: 10 }}>
        <If when={prompt().allowOther}>
          <Input
            accessibilityLabel={tr('Write your own answer')}
            placeholder={tr('Write your own answer')}
            value={draft().note}
            multiline
            disabled={disabled()}
            onChange={({ value }) => {
              if (!disabled()) draft.update((prev) => setChoiceNote(prev, value));
            }}
            onCompositionChange={({ composing: active }) => composing.set(active)}
            style={{
              ...type.body,
              minHeight: spacing.rowMinHeight,
              color: token('foreground'),
              backgroundColor: token('inline-command'),
              borderRadius: 8,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          />
        </If>
        <If when={error()}>
          {(key) => (
            <Text style={{ ...type.footnote, color: token('destructive') }}>{tr(key())}</Text>
          )}
        </If>
        <View style={{ flexDirection: 'row', gap: 12 }}>
          <ActionButton
            title={tr('Dismiss')}
            variant="quiet"
            disabled={disabled() || composing()}
            onPress={() => void act('dismiss')}
          />
          <View style={{ flex: 1 }}>
            <ActionButton
              title={tr('Submit Answer')}
              variant="glassPrimary"
              disabled={disabled() || composing() || !canSubmitChoice(prompt(), draft())}
              onPress={() => void act('submit')}
            />
          </View>
        </View>
      </View>
    </View>
  );
}
