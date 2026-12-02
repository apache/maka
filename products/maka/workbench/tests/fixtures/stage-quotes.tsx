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

import { mount, signal, Text, View, type JSX } from 'nsh';
import { Button } from 'nsh/base';
import type { ComposerSession } from '../../../../../packages/plugin-sdk/src/composer-view.js';
import type { QuoteRef } from '../../../../../packages/plugin-sdk/src/index.js';
import { StageFloatingComposer } from '../../app/StageFloatingComposer';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

mount(() => {
  installWorkbenchLocaleCatalog();
  const quotes = signal<QuoteRef[]>([
    { text: 'First selected passage' },
    { text: 'Second selected passage' },
  ]);
  const focusedQuote = signal<number | null>(null);
  const rejectNotes = signal(false);
  const canAskSide = signal(false);
  const sent = signal('');
  const session = {
    draft: () => '',
    editable: () => true,
    run: () => null,
    sendBlock: () => null,
    attachments: { files: () => [] },
    quotes,
    focusedQuote,
    focusQuote: (index: number | null) => focusedQuote.set(index),
    askSideWithQuotes: () => {},
    canAskSideWithQuotes: () => canAskSide(),
    removeQuote: (index: number) => {
      quotes.set(quotes().filter((_, i) => i !== index));
      if (focusedQuote() === index) focusedQuote.set(null);
    },
    setQuoteNote: (index: number, note: string | null) => {
      if (rejectNotes()) return false;
      quotes.set(
        quotes().map((item, i) => {
          if (i !== index) return item;
          const next = { ...item };
          if (note && note.trim()) next.note = note;
          else delete next.note;
          return next;
        }),
      );
      return true;
    },
    submit: ({ text }: { text: string }) => {
      sent.set(
        text +
          quotes()
            .map((quote) => (quote.note ? `${quote.text} [${quote.note}]` : quote.text))
            .join(', '),
      );
      quotes.set([]);
      focusedQuote.set(null);
    },
  };
  return (
    <View>
      <StageFloatingComposer
        title={() => 'Investigation'}
        session={() => session as unknown as ComposerSession<JSX.Element>}
        stop={() => {}}
        exitFullscreen={() => {}}
        transcript={() => null}
      />
      <Button
        accessibilityLabel="Toggle reject notes"
        onPress={() => rejectNotes.set(!rejectNotes())}
      >
        <Text>Reject</Text>
      </Button>
      <Button accessibilityLabel="Toggle ask beside" onPress={() => canAskSide.set(!canAskSide())}>
        <Text>Anchor</Text>
      </Button>
      <Text>Sent {sent()}</Text>
    </View>
  );
});
