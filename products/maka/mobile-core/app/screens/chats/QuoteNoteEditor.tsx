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

import { signal, Text, token, View } from 'nsh';
import { Input } from 'nsh/base';
import type { QuoteRef } from '../../bridge';
import { trimHostWhitespace } from '../../hostText';
import { tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { ActionButton } from '../../ui';
import { ChatSheet } from './ChatSheet';

export function QuoteNoteEditor(props: {
  reference: QuoteRef;
  required?: boolean;
  onSave: (note: string) => void;
  onCancel: () => void;
}) {
  const note = signal(props.reference.note ?? '');
  return (
    <ChatSheet
      title={tr('Comment')}
      scrollId="quote-comment-scroll"
      ownHeader
      onClose={props.onCancel}
    >
      <View style={{ gap: 12, paddingBottom: 16 }}>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}
        >
          <ActionButton
            title={tr('Cancel')}
            variant="glassQuiet"
            compact
            minHeight={44}
            onPress={props.onCancel}
          />
          <ActionButton
            title={tr('Save')}
            variant="glassPrimary"
            compact
            minHeight={44}
            disabled={props.required && !trimHostWhitespace(note())}
            onPress={() => props.onSave(note())}
          />
        </View>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <View style={{ width: 3, borderRadius: 2, backgroundColor: token('glass-accent') }} />
          <View style={{ flex: 1, gap: 3 }}>
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>
              {props.reference.label || tr('Quote')}
            </Text>
            <Text
              style={{
                ...type.footnote,
                color: token('foreground'),
                numberOfLines: 4,
                textOverflow: 'ellipsis',
              }}
            >
              {props.reference.text}
            </Text>
          </View>
        </View>
        <Input
          testID="quote-comment-input"
          accessibilityLabel={tr('Comment')}
          value={note()}
          multiline
          onChange={({ value }) => note.set(value)}
          style={{
            ...type.body,
            minHeight: spacing.rowMinHeight * 2,
            maxHeight: spacing.rowMinHeight * 4,
            backgroundColor: token('surface'),
            color: token('foreground'),
            borderRadius: spacing.controlRadius,
            paddingHorizontal: 12,
            paddingVertical: 10,
          }}
        />
        <If when={props.reference.note}>
          <View style={{ alignSelf: 'flex-start', maxWidth: '100%' }}>
            <ActionButton
              title={tr('Remove comment')}
              variant="glassDestructive"
              compact
              minHeight={44}
              onPress={() => props.onSave('')}
            />
          </View>
        </If>
      </View>
    </ChatSheet>
  );
}
