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

import { keyboardFrame, reduceMotion, signal, Text, token, View } from 'nsh';
import { Dialog, Input, MenuButton } from 'nsh/base';
import type { QuoteRef } from '../../bridge';
import { trimHostWhitespace } from '../../hostText';
import { tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Icon } from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';

export function QuoteNoteEditor(props: {
  reference: QuoteRef;
  onSave: (note: string) => void;
  onCancel: () => void;
}) {
  const initial = props.reference.note ?? '';
  const note = signal(initial);
  const composing = signal(false);
  const dirty = () => note() !== initial;
  const cancel = async () => {
    if (!dirty() || (await confirmDiscard())) props.onCancel();
  };
  return (
    <Dialog
      open
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Comment')}
      detents={['medium', 'large']}
      grabber
      closeOnSwipe={!dirty()}
      closeOnEscape={!dirty()}
      closeOnBackdropPress={!dirty()}
      onOpenChange={({ open }) => {
        if (!open) props.onCancel();
      }}
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: token('grouped-bg'),
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        paddingBottom:
          keyboardFrame().height > 0
            ? 'calc(env(keyboard-inset-height) + 12px)'
            : 'calc(env(safe-area-inset-bottom) + 12px)',
        paddingHorizontal: spacing.pageX,
        gap: 12,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <ActionButton
          title={tr('Cancel')}
          variant="quiet"
          compact
          minHeight={44}
          onPress={() => void cancel()}
        />
        <Text
          role="header"
          style={{ ...type.headline, flex: 1, textAlign: 'center', color: token('foreground') }}
        >
          {tr('Comment')}
        </Text>
        <ActionButton
          title={tr('Save')}
          variant="glassPrimary"
          compact
          pill
          minHeight={44}
          disabled={composing() || !trimHostWhitespace(note()) || !dirty()}
          onPress={() => props.onSave(note())}
        />
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <View
          style={{
            width: 3,
            alignSelf: 'stretch',
            backgroundColor: token('primary'),
            borderRadius: 2,
          }}
        />
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <Text
            style={{
              ...type.caption,
              color: token('primary'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {props.reference.label || tr('Quote')}
          </Text>
          <Text
            style={{
              ...type.footnote,
              color: token('muted-foreground'),
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {props.reference.text}
          </Text>
        </View>
        <If when={initial}>
          <MenuButton
            accessibilityLabel={tr('More')}
            items={[
              { id: 'remove', label: tr('Remove comment'), icon: 'trash', destructive: true },
            ]}
            onSelect={() => props.onSave('')}
            style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
          >
            <Icon name="more" size={20} color={token('primary')} />
          </MenuButton>
        </If>
      </View>
      <Input
        testID="quote-comment-input"
        accessibilityLabel={tr('Comment')}
        placeholder={tr('Add comment')}
        value={note()}
        multiline
        autoFocus
        onChange={({ value }) => note.set(value)}
        onCompositionChange={({ composing: active }) => composing.set(active)}
        style={{
          ...type.body,
          flex: 1,
          minHeight: spacing.rowMinHeight,
          backgroundColor: token('surface'),
          color: token('foreground'),
          borderRadius: spacing.controlRadius,
          paddingHorizontal: 12,
          paddingVertical: 10,
        }}
      />
    </Dialog>
  );
}
