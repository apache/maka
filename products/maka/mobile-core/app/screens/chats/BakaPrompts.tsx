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

import { cleanup, effect, Scroll, signal, Text, token, View, windowSize } from 'nsh';
import { MenuButton } from 'nsh/base';
import { pinnedPromptTemplates } from '../../../../workbench/app/promptTemplatesCore';
import { tr } from '../../locale';
import { onPromptTemplatesChanged } from '../../state/settings/promptTemplates';
import { type PromptTemplate, templateLabel, templatePreview } from '../../state/promptTemplates';
import { spacing, type } from '../../theme/tokens';
import { Icon } from '../../ui';
import { loadPromptTemplates, PromptTemplateSheet } from './PromptTemplateSheet';

export function BakaPrompts(props: {
  rootId: string;
  generation: number | undefined;
  visible: boolean;
  canSend: boolean;
  onInsert: (text: string) => void;
  onSend: (text: string) => void;
}) {
  return (
    <Each
      of={
        props.generation === undefined
          ? []
          : [{ rootId: props.rootId, generation: props.generation }]
      }
      key={({ rootId, generation }) => JSON.stringify([rootId, generation])}
    >
      {(target) => {
        const { rootId, generation } = target();
        const pinned = signal<readonly PromptTemplate[]>([]);
        const preview = signal<PromptTemplate | null>(null);
        let disposed = false;
        let state: 'idle' | 'reading' | 'ready' = 'idle';
        const publish = (items: PromptTemplate[]) => {
          state = 'ready';
          pinned.set(pinnedPromptTemplates(items));
        };
        cleanup(
          onPromptTemplatesChanged((root, connection, items) => {
            if (root !== rootId || connection !== generation) return;
            preview.set(null);
            publish(items);
          }),
        );
        cleanup(() => {
          disposed = true;
        });
        const current = () =>
          !disposed && props.visible && props.rootId === rootId && props.generation === generation;
        effect(() => {
          if (!props.visible) {
            preview.set(null);
            return;
          }
          if (state !== 'idle') return;
          state = 'reading';
          void loadPromptTemplates(rootId, generation).then(
            (items) => {
              if (!disposed && state === 'reading') publish(items);
            },
            (cause) => {
              if (disposed || state !== 'reading') return;
              state = 'idle';
              console.warn('Could not load pinned prompts', rootId, generation, cause);
            },
          );
        });
        const insert = (text: string) => {
          if (!current()) return;
          preview.set(null);
          props.onInsert(text);
        };
        return (
          <If when={props.visible && pinned().length > 0}>
            <Scroll
              horizontal
              scrollbar={false}
              scrollsToTop={false}
              style={{ flexGrow: 0, flexShrink: 0 }}
              contentStyle={{ paddingHorizontal: spacing.pageX }}
            >
              <View style={{ flexDirection: 'row', gap: 8 }}>
                <Each of={pinned()} key={(item) => item.id}>
                  {(item) => (
                    <MenuButton
                      accessibilityLabel={templateLabel(item())}
                      title={templateLabel(item())}
                      items={[
                        { id: 'insert', label: tr('Insert into input'), icon: 'text.badge.plus' },
                        {
                          id: 'preview',
                          label: tr('Preview {name}', { name: templateLabel(item()) }),
                          subtitle: templatePreview(item().content),
                          icon: 'eye',
                        },
                      ]}
                      onSelect={({ id }) => {
                        if (!current()) return;
                        if (id === 'insert') insert(item().content);
                        else if (id === 'preview') preview.set(item());
                      }}
                    >
                      <View style={{ minHeight: spacing.rowMinHeight, justifyContent: 'center' }}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            paddingHorizontal: 12,
                            paddingVertical: 6,
                            borderRadius: spacing.pillRadius,
                            backgroundColor: token('surface-muted'),
                            maxWidth: windowSize().width * 0.7,
                          }}
                        >
                          <Icon name="pin" size={13} color={token('muted-foreground')} />
                          <Text
                            style={{
                              ...type.subheadlineMedium,
                              flexShrink: 1,
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                              color: token('foreground'),
                            }}
                          >
                            {templateLabel(item())}
                          </Text>
                        </View>
                      </View>
                    </MenuButton>
                  )}
                </Each>
              </View>
            </Scroll>
            <If when={preview()}>
              {(item) => (
                <PromptTemplateSheet
                  preview={item()}
                  rootId={rootId}
                  generation={generation}
                  canSend={props.canSend}
                  onInsert={insert}
                  onSend={(text) => {
                    if (!current() || !props.canSend || preview() !== item()) return;
                    preview.set(null);
                    props.onSend(text);
                  }}
                  onClose={() => preview.set(null)}
                />
              )}
            </If>
          </If>
        );
      }}
    </Each>
  );
}
