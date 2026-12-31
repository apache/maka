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

import {
  cleanup,
  computed,
  Keyboard,
  keyboardFrame,
  platform,
  signal,
  Text,
  token,
  View,
  type ViewRef,
} from 'nsh';
import { AlertDialog, Input } from 'nsh/base';
import { InputAccessoryView } from 'nsh/mobile';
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

// The same choice can be mounted in both Baka home and the chat stack.
let nextAccessoryId = 0;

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
  const ios = platform.os === 'ios';
  const accessory = 'baka-choice-' + ++nextAccessoryId;
  const draft = signal(createChoiceDraft());
  const expanded = signal(true);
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
    if (disabled() || composing() || !expanded()) return;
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
  const selected = (id: string) => draft().selectedIds.includes(id);
  const options = () => (
    <Each of={prompt().options} key={(option) => option.id}>
      {(option, index) => (
        <>
          <If when={!ios || index() > 0}>
            <GroupDivider inset={ios ? spacing.pageX + 34 : spacing.pageX} />
          </If>
          <Button
            accessibilityLabel={option().label}
            role={ios ? (prompt().mode === 'multi' ? 'checkbox' : 'radio') : 'button'}
            accessibilityState={ios ? { checked: selected(option().id) } : undefined}
            accessibilityHint={option().description ?? undefined}
            selected={!ios && selected(option().id)}
            class={ios ? undefined : 'active:bg-row-pressed disabled:opacity-45'}
            disabled={disabled()}
            onPress={() => {
              if (!disabled())
                draft.update((value) => toggleChoiceOption(prompt(), value, option().id));
            }}
            style={{
              flexDirection: 'row',
              alignItems: ios ? 'flex-start' : 'center',
              backgroundColor: ios && selected(option().id) ? token('primary-tint') : undefined,
              gap: 12,
              paddingHorizontal: spacing.pageX,
              paddingVertical: 10,
              minHeight: spacing.rowMinHeight,
            }}
          >
            <If when={ios}>
              <View
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: prompt().mode === 'multi' ? 6 : 11,
                  borderWidth: 1.5,
                  borderColor: token(selected(option().id) ? 'glass-accent' : 'separator'),
                  backgroundColor: selected(option().id) ? token('glass-accent') : undefined,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <If when={selected(option().id)}>
                  <Icon
                    name="check"
                    color={token('glass-primary-fg')}
                    size={16}
                    strokeWidth={2.5}
                  />
                </If>
              </View>
            </If>
            <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
              <Text
                style={{
                  ...(ios ? type.bodyMedium : type.body),
                  color: token('foreground'),
                }}
              >
                {option().label}
              </Text>
              <If when={option().description}>
                <Text style={{ ...type.footnote, color: token('glass-muted') }}>
                  {option().description}
                </Text>
              </If>
            </View>
            <If when={!ios && selected(option().id)}>
              <Icon name="check" color={token('glass-accent')} size={18} />
            </If>
          </Button>
        </>
      )}
    </Each>
  );
  const supplement = () => ios && draft().selectedIds.length > 0;
  const noteLabel = () =>
    supplement() ? tr('Additional note (optional)') : tr('Write your own answer');
  const editor = signal<'idle' | 'opening' | 'focused'>('idle');
  const other = () => {
    if (ios)
      cleanup(() => {
        editor.set('idle');
        composing.set(false);
      });
    return (
      <Input
        accessibilityLabel={noteLabel()}
        placeholder={ios && prompt().options.length ? undefined : noteLabel()}
        autoFocus={editor() === 'opening'}
        onFocus={ios ? () => editor.set('focused') : undefined}
        onBlur={ios ? () => editor.set('idle') : undefined}
        value={draft().note}
        ios={ios ? { inputAccessoryViewID: accessory } : undefined}
        multiline
        submitBehavior="newline"
        disabled={disabled()}
        onChange={({ value }) => {
          if (!disabled()) draft.update((prev) => setChoiceNote(prev, value));
        }}
        onCompositionChange={({ composing: active }) => composing.set(active)}
        style={{
          ...type.body,
          minHeight: spacing.rowMinHeight,
          color: token('foreground'),
          maxHeight: ios ? spacing.rowMinHeight * 3 : undefined,
          backgroundColor: token(ios ? 'surface-elevated' : 'inline-command'),
          borderWidth: ios ? 1 : undefined,
          borderColor: ios
            ? editor() === 'focused'
              ? token('glass-accent')
              : 'transparent'
            : undefined,
          borderRadius: ios ? spacing.groupRadius : 8,
          paddingLeft: ios ? spacing.pageX : 10,
          paddingRight: ios ? (draft().note ? spacing.rowMinHeight : spacing.pageX) : 10,
          paddingVertical: ios ? 10 : 6,
        }}
      />
    );
  };
  const failure = () => (
    <If when={error()}>
      {(key) => (
        <Text
          style={{
            ...type.footnote,
            color: token('destructive'),
            paddingHorizontal: ios ? spacing.pageX : 0,
          }}
        >
          {tr(key())}
        </Text>
      )}
    </If>
  );
  if (ios) {
    const preview = computed(() => {
      if (expanded()) return '';
      const selected = new Set(draft().selectedIds);
      return [
        ...prompt()
          .options.filter((option) => selected.has(option.id))
          .map((option) => option.label),
        draft().note.trim(),
      ]
        .filter(Boolean)
        .join(' · ')
        .replace(/\s+/g, ' ');
    });
    const skip = async () => {
      const { action } = await AlertDialog.show({
        title: prompt().prompt,
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'skip', label: tr('Skip'), role: 'destructive' },
        ],
      });
      if (action === 'skip') await act('dismiss');
    };
    const submitDisabled = computed(
      () => disabled() || composing() || !canSubmitChoice(prompt(), draft()),
    );
    const entryLabel = () => (supplement() ? tr('Add a note…') : tr('Enter another answer…'));
    const showEditor = () =>
      !prompt().options.length || editor() !== 'idle' || !!draft().note || composing();
    // An attached hardware keyboard can leave the accessory visible with no keyboard inset.
    const submitInAccessory = computed(() => editor() === 'focused' && keyboardFrame().height > 0);
    const submit = () => (
      <ActionButton
        title={tr('Submit Answer')}
        compact
        pill
        fitTitle
        minHeight={spacing.rowMinHeight}
        variant="glassPrimary"
        disabled={submitDisabled()}
        onPress={() => void act('submit')}
      />
    );
    return (
      <View
        onLayout={({ bounds }) =>
          props.onAnchor?.({ top: bounds.origin.y, heading: () => heading })
        }
        style={{
          backgroundColor: token('inline-card'),
          borderRadius: expanded() ? spacing.panelRadius : spacing.groupRadius,
          borderCurve: 'continuous',
          borderWidth: spacing.hairline,
          borderColor: token('border'),
          overflow: 'hidden',
        }}
      >
        <Button
          ref={heading}
          expanded={expanded()}
          accessibilityLabel={[prompt().prompt, preview()].filter(Boolean).join(' · ')}
          accessibilityHint={expanded() ? tr('Hide') : undefined}
          disabled={busy()}
          onPress={() => expanded.set(!expanded())}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 12,
            paddingHorizontal: spacing.pageX,
            paddingVertical: expanded() ? 12 : 8,
            minHeight: spacing.rowMinHeight,
          }}
        >
          <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
            <If when={expanded() && prompt().mode === 'multi'}>
              <Text style={{ ...type.caption, color: token('glass-accent') }}>
                {tr('Multiple choice') +
                  ' · ' +
                  tr('{count} selected', { count: draft().selectedIds.length })}
              </Text>
            </If>
            <Text
              style={{
                ...(expanded() ? type.headline : type.bodyMedium),
                color: token('foreground'),
                numberOfLines: expanded() ? undefined : 1,
                textOverflow: 'ellipsis',
              }}
            >
              {prompt().prompt}
            </Text>
            <If when={preview()}>
              {(value) => (
                <Text
                  style={{
                    ...type.footnote,
                    color: token('glass-muted'),
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {value()}
                </Text>
              )}
            </If>
          </View>
          <Icon
            name={expanded() ? 'chevronDown' : 'chevronRight'}
            size={20}
            color={token('glass-muted')}
          />
        </Button>
        <If when={expanded()}>
          <If when={prompt().options.length > 0}>
            <GroupDivider inset={0} />
            {options()}
          </If>
          <If when={prompt().allowOther}>
            <GroupDivider inset={0} />
            <If
              when={showEditor()}
              else={
                <Button
                  accessibilityLabel={entryLabel()}
                  disabled={disabled()}
                  onPress={() => editor.set('opening')}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    paddingHorizontal: spacing.pageX,
                    gap: 12,
                    minHeight: spacing.rowMinHeight,
                  }}
                >
                  <View style={{ width: 22, alignItems: 'center' }}>
                    <Icon name="compose" size={16} color={token('glass-muted')} />
                  </View>
                  <Text style={{ ...type.subheadline, color: token('glass-muted'), flex: 1 }}>
                    {entryLabel()}
                  </Text>
                </Button>
              }
            >
              <View style={{ paddingHorizontal: 10, paddingVertical: 10, gap: 6 }}>
                <If when={prompt().options.length > 0}>
                  <Text
                    style={{ ...type.caption, color: token('glass-accent'), paddingHorizontal: 6 }}
                  >
                    {noteLabel()}
                  </Text>
                </If>
                <View>
                  {other()}
                  <If when={!!draft().note && !composing()}>
                    <Button
                      accessibilityLabel={tr('Clear')}
                      disabled={disabled()}
                      onPress={() => draft.update((prev) => setChoiceNote(prev, ''))}
                      style={{
                        position: 'absolute',
                        right: 0,
                        top: 0,
                        width: spacing.rowMinHeight,
                        height: spacing.rowMinHeight,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Icon name="close" size={16} color={token('glass-muted')} />
                    </Button>
                  </If>
                </View>
              </View>
            </If>
            <InputAccessoryView
              nativeID={accessory}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                backgroundColor: token('inline-card'),
                paddingHorizontal: spacing.pageX,
                paddingVertical: 4,
                gap: 8,
              }}
            >
              <Button
                accessibilityLabel={tr('Dismiss keyboard')}
                onPress={() => Keyboard.dismiss()}
                style={{
                  minHeight: spacing.rowMinHeight,
                  minWidth: spacing.rowMinHeight,
                  flexShrink: 1,
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...type.subheadlineMedium,
                    color: token('glass-muted'),
                  }}
                >
                  {tr('Dismiss keyboard')}
                </Text>
              </Button>
              <If when={submitInAccessory()}>{submit()}</If>
            </InputAccessoryView>
          </If>
          {failure()}
          <If when={!submitInAccessory()}>
            <GroupDivider inset={0} />
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                paddingHorizontal: spacing.pageX,
                paddingVertical: 4,
                gap: 8,
              }}
            >
              <Button
                accessibilityLabel={tr('Skip') + ' · ' + prompt().prompt}
                disabled={disabled() || composing()}
                onPress={() => void skip()}
                style={{
                  minHeight: spacing.rowMinHeight,
                  minWidth: spacing.rowMinHeight,
                  flexShrink: 1,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...type.bodyMedium, color: token('glass-muted') }}>
                  {tr('Skip')}
                </Text>
              </Button>
              {submit()}
            </View>
          </If>
        </If>
      </View>
    );
  }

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
      <View style={{ backgroundColor: token('inline-command') }}>{options()}</View>
      <View style={{ padding: spacing.pageX, gap: 10 }}>
        <If when={prompt().allowOther}>{other()}</If>
        {failure()}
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
