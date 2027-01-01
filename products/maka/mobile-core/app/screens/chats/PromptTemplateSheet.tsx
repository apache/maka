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

import { cleanup, computed, platform, reduceMotion, Scroll, signal, Text, token, View } from 'nsh';
import { createNavStack, Dialog, NavPage, NavStack, Sheet } from 'nsh/base';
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
import {
  ActionButton,
  BannerNotice,
  CatalogSearch,
  GroupRow,
  InsetGroup,
  SearchField,
} from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import { ListSkeleton } from '../../ui/Skeleton';

export async function loadPromptTemplates(rootId: string, generation: number) {
  const { promptTemplates } = await hostQuery<Preferences>(
    'settings',
    'assistantPreferences',
    {},
    rootId,
    generation,
  );
  return promptTemplates;
}

export function PromptTemplateSheet(props: {
  preview?: PromptTemplate;
  rootId: string;
  generation: number;
  canSend: boolean;
  onInsert: (text: string) => void;
  onSend: (text: string) => void;
  onClose: () => void;
}) {
  const layout = sheetInsets();
  const query = signal('');
  const ios = platform.os === 'ios';
  const nav = createNavStack<'list' | PromptTemplate>([props.preview ?? 'list']);
  const templates = signal<readonly PromptTemplate[] | 'loading' | Error>('loading');
  let closed = false;
  cleanup(() => {
    closed = true;
  });
  const load = async () => {
    templates.set('loading');
    try {
      const items = await loadPromptTemplates(props.rootId, props.generation);
      if (!closed) templates.set(items);
    } catch (cause) {
      if (!closed) templates.set(cause instanceof Error ? cause : new Error(String(cause)));
    }
  };
  if (!props.preview) void load();

  const matches = computed(() => {
    const items = templates();
    return items === 'loading' || items instanceof Error
      ? null
      : { ...filterTemplates(items, query()), total: items.length };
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
              onPress={() => nav.push(item())}
            />
          )}
        </Each>
      </InsetGroup>
    </If>
  );
  const list = () => (
    <Scroll
      style={{ flex: 1 }}
      contentStyle={{
        paddingTop: ios ? 12 : 0,
        paddingBottom: ios ? 'env(safe-area-inset-bottom)' : layout.bottomPadding(),
      }}
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="interactive"
    >
      <If when={templates() === 'loading'}>
        <ListSkeleton />
      </If>
      <If when={templates() instanceof Error}>
        <View style={{ marginHorizontal: spacing.pageX }}>
          <BannerNotice
            tone="warning"
            title={tr('Could not load prompt templates.')}
            detail={String(templates())}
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
                {tr(groups().total ? 'No matching prompt templates.' : 'No prompt templates yet.')}
              </Text>
            </If>
            {rows(() => groups().pinned, tr('Pinned'))}
            {rows(() => groups().others)}
          </>
        )}
      </If>
    </Scroll>
  );
  const preview = (item: PromptTemplate) => (
    <>
      <Scroll
        style={{ flex: 1 }}
        contentStyle={{
          paddingHorizontal: spacing.pageX,
          paddingBottom: spacing.pageX,
          paddingTop: ios ? 12 : 0,
          gap: 8,
        }}
      >
        <If when={!ios}>
          <Text role="header" style={{ ...type.headline, color: token('foreground') }}>
            {templateLabel(item)}
          </Text>
        </If>
        <If when={item.title}>
          <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
            {'/' + item.name}
          </Text>
        </If>
        <Text style={{ ...type.body, color: token('foreground') }}>{item.content}</Text>
      </Scroll>
      <View
        style={{
          paddingHorizontal: spacing.pageX,
          paddingBottom: ios ? 'calc(env(safe-area-inset-bottom) + 12px)' : layout.bottomPadding(),
          gap: 8,
        }}
      >
        <ActionButton
          title={tr('Insert into input')}
          variant={item.pinAction === 'send' ? 'secondary' : 'primary'}
          onPress={() => props.onInsert(item.content)}
        />
        <If when={item.pinAction === 'send'}>
          <ActionButton
            title={tr('Send template only')}
            disabled={!props.canSend}
            onPress={() => {
              if (props.canSend) props.onSend(item.content);
            }}
          />
        </If>
      </View>
    </>
  );
  if (ios) {
    return (
      <Dialog
        open
        presentation="pageSheet"
        detents={['large']}
        animation={reduceMotion() ? 'none' : 'slide'}
        accessibilityLabel={tr('Prompt templates')}
        onOpenChange={({ open }) => {
          if (!open) props.onClose();
        }}
        style={{ flex: 1 }}
      >
        <NavStack state={nav} style={{ flex: 1 }}>
          {(route) => (
            <NavPage
              title={route === 'list' ? tr('Prompt templates') : templateLabel(route)}
              style={{
                flex: 1,
                backgroundColor: token('grouped-bg'),
                paddingBottom: route === 'list' ? 'env(keyboard-inset-height)' : undefined,
              }}
              ios={{
                headerRightItems: [
                  { key: 'done', systemItem: 'done', label: tr('Done'), onPress: props.onClose },
                ],
              }}
            >
              {route === 'list' ? (
                <>
                  <CatalogSearch
                    style={{ position: 'absolute', width: 0, height: 0 }}
                    placeholder={tr('Search prompt templates…')}
                    onQuery={({ value }) => query.set(value)}
                  />
                  {list()}
                </>
              ) : (
                preview(route)
              )}
            </NavPage>
          )}
        </NavStack>
      </Dialog>
    );
  }
  const selected = () => {
    const current = nav.routes().at(-1);
    return current === 'list' ? undefined : current;
  };
  return (
    <Sheet
      open
      accessibilityLabel={tr('Prompt templates')}
      detents={['large']}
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
        {list()}
      </If>
      <If when={selected()}>
        {(item) => (
          <View style={{ flex: 1 }}>
            <SheetHeader
              title={tr('Prompt templates')}
              action={props.preview ? tr('Cancel') : tr('Back')}
              onPress={() => (props.preview ? props.onClose() : nav.pop())}
            />
            {preview(item())}
          </View>
        )}
      </If>
    </Sheet>
  );
}
