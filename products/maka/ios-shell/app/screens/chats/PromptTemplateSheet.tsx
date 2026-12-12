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

import { cleanup, computed, Scroll, signal, Text, token, View } from 'nsh';
import { Sheet } from 'nsh/base';
import { hostQuery } from '../../bridge';
import {
  filterTemplates,
  templateLabel,
  templatePreview,
  type Preferences,
  type PromptTemplate,
} from '../../state/promptTemplates';
import { tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, InsetGroup, SearchField } from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import { ListSkeleton } from '../../ui/Skeleton';

export function PromptTemplateSheet(props: {
  rootId: string;
  generation: number;
  canSend: boolean;
  onInsert: (text: string) => void;
  onSend: (text: string) => void;
  onClose: () => void;
}) {
  const layout = sheetInsets();
  const query = signal('');
  const selected = signal<PromptTemplate | null>(null);
  const templates = signal<readonly PromptTemplate[] | 'loading' | 'failed'>('loading');
  let closed = false;
  cleanup(() => {
    closed = true;
  });
  const load = async () => {
    templates.set('loading');
    try {
      const { promptTemplates } = await hostQuery<Preferences>(
        'settings',
        'assistantPreferences',
        {},
        props.rootId,
        props.generation,
      );
      if (!closed) templates.set(promptTemplates);
    } catch {
      if (!closed) templates.set('failed');
    }
  };
  void load();

  const matches = computed(() => {
    const items = templates();
    return typeof items === 'string' ? null : filterTemplates(items, query());
  });
  const rows = (items: () => PromptTemplate[], header?: string) => (
    <If when={items().length}>
      <InsetGroup header={header}>
        <Each of={items()} key={(item) => item.id}>
          {(item, index) => (
            <GroupRow
              title={templateLabel(item())}
              subtitle={templatePreview(item().content)}
              value={
                item().pinAction === 'send'
                  ? tr('Send')
                  : item().pinAction === 'insert'
                    ? tr('Insert')
                    : undefined
              }
              accessibilityLabel={tr('Preview {name}', { name: templateLabel(item()) })}
              chevron
              divider={index() + 1 < items().length}
              onPress={() => selected.set(item())}
            />
          )}
        </Each>
      </InsetGroup>
    </If>
  );
  return (
    <Sheet
      open
      accessibilityLabel={tr('Prompt templates')}
      detents={['medium', 'large']}
      grabber
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        backgroundColor: token('grouped-bg'),
        ...layout.extraGutters(),
        ...layout.keyboardBounds(),
      }}
    >
      <If when={!selected()}>
        <SheetHeader title={tr('Prompt templates')} action={tr('Done')} onPress={props.onClose} />
        <SearchField
          value={query()}
          placeholder={tr('Search prompt templates…')}
          onChange={(value) => query.set(value)}
        />
        <Scroll
          style={{ flex: 1 }}
          contentStyle={{ paddingBottom: layout.bottomPadding() }}
          keyboardShouldPersistTaps="handled"
          keyboardDismissMode="interactive"
        >
          <If when={templates() === 'loading'}>
            <ListSkeleton />
          </If>
          <If when={templates() === 'failed'}>
            <View style={{ marginHorizontal: spacing.pageX }}>
              <BannerNotice
                tone="warning"
                title={tr('Could not load prompt templates.')}
                actionLabel={tr('Retry')}
                onAction={() => void load()}
              />
            </View>
          </If>
          <If when={matches()}>
            {(groups) => (
              <>
                <If when={!groups().pinned.length && !groups().others.length}>
                  <Text
                    style={{
                      ...type.body,
                      color: token('muted-foreground'),
                      marginHorizontal: spacing.pageX,
                    }}
                  >
                    {tr(
                      templates().length
                        ? 'No matching prompt templates.'
                        : 'No prompt templates yet.',
                    )}
                  </Text>
                </If>
                {rows(() => groups().pinned, tr('Pinned'))}
                {rows(() => groups().others)}
              </>
            )}
          </If>
        </Scroll>
      </If>
      <If when={selected()}>
        {(item) => (
          <View style={{ flex: 1 }}>
            <SheetHeader
              title={tr('Prompt templates')}
              action={tr('Back')}
              onPress={() => selected.set(null)}
            />
            <Scroll
              style={{ flex: 1 }}
              contentStyle={{
                paddingHorizontal: spacing.pageX,
                paddingBottom: spacing.pageX,
                gap: 8,
              }}
            >
              <Text role="header" style={{ ...type.headline, color: token('foreground') }}>
                {templateLabel(item())}
              </Text>
              <If when={item().title}>
                <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                  {'/' + item().name}
                </Text>
              </If>
              <Text style={{ ...type.body, color: token('foreground') }}>{item().content}</Text>
            </Scroll>
            <View
              style={{
                paddingHorizontal: spacing.pageX,
                paddingBottom: layout.bottomPadding(),
                gap: 8,
              }}
            >
              <ActionButton
                title={tr('Insert into input')}
                variant={item().pinAction === 'send' ? 'secondary' : 'primary'}
                onPress={() => props.onInsert(item().content)}
              />
              <If when={item().pinAction === 'send'}>
                <ActionButton
                  title={tr('Send template only')}
                  disabled={!props.canSend}
                  onPress={() => props.onSend(item().content)}
                />
              </If>
            </View>
          </View>
        )}
      </If>
    </Sheet>
  );
}
